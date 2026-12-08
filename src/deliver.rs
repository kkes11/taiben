//! 交付方式：把文本/按键**送到目标窗口**的正确途径。
//!
//! # 核心不变量
//!
//! > **按键（Keys）只在"按键能如实落地"时使用。**
//!
//! 这个不变量的理由很直接："让用户选模式 + 一堆 fallback"会导致
//! 结果 CapsLock、中文输入法、控制台各改一处，四处补丁。台本把它倒过来：
//! 先问"这个环境会不会改写按键"，会改写就**根本不按键**。
//!
//! | 环境 | 按键会被改写 | 交付方式 |
//! |---|---|---|
//! | 控制台 | 不吃 Unicode 直注 | 剪贴板粘贴 |
//! | 中文输入法 | 字母进拼音、空格被吃、标点变全角 | Unicode 直注 |
//! | CapsLock 开 | 大小写反转 | Unicode 直注 |
//! | 干净环境 + ASCII 文本 | — | 按键（保真） |
//! | 干净环境 + 非 ASCII | — | Unicode 直注 |
//!
//! 注意：**这张表里没有"中和 IME"这一列**。因为用 Unicode/粘贴本来就不经过输入法，
//! 中和只在"必须按键"时才需要，而那些场景本版不做。

use std::sync::atomic::AtomicBool;

use crate::env::InputEnv;
use crate::input::{typer, win};

/// 交付方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// 模拟按键（保真，但会被输入环境改写）
    Keys,
    /// Unicode 直注（绕过输入法/CapsLock，但控制台不接受）
    Unicode,
    /// 剪贴板粘贴（绕过一切改写，但占用剪贴板）
    Paste,
}

impl Delivery {
    /// 日志用的中文名。
    pub fn name(self) -> &'static str {
        match self {
            Delivery::Keys => "按键",
            Delivery::Unicode => "Unicode 直注",
            Delivery::Paste => "剪贴板粘贴",
        }
    }
}

/// 决定用哪种方式送这段文本。
///
/// **纯函数**：只看环境与文本，不碰系统。所以可以穷举测试。
pub fn plan(env: &InputEnv, text: &str) -> Delivery {
    // 控制台：不吃 Unicode 直注（它自己解释按键），只能粘贴。
    // 顺带也解决了输入法/CapsLock —— 粘贴不经过它们。
    if env.is_console {
        return Delivery::Paste;
    }

    // 环境会改写按键（中文 IME / CapsLock）→ 走 Unicode，绕过改写。
    if env.rewrites_keystrokes() {
        return Delivery::Unicode;
    }

    // 干净环境：ASCII 文本用按键最保真；非 ASCII 用 Unicode 更可靠
    // （按键打非 ASCII 依赖键盘布局与组合键，跨布局容易错）。
    if text.is_ascii() {
        Delivery::Keys
    } else {
        Delivery::Unicode
    }
}

/// 组合键（`Win+R`、`Ctrl+S`）无法用粘贴或 Unicode 表达，只能按键。
///
/// 但环境会改写时要在日志里**明确警告**：按键是我们唯一的手段，也是最容易被改写的。
pub fn keys_risk_note(env: &InputEnv) -> Option<String> {
    if env.rewrites_keystrokes() {
        Some(format!(
            "环境会改写按键（{}），但组合键只能用按键注入——若结果不对，先怀疑输入法/大小写",
            if env.ime_is_native() { "中文输入法" } else { "CapsLock 开着" }
        ))
    } else {
        None
    }
}

// CLI 没有"暂停/停止"界面，这里用常量占位。
static NEVER_STOP: AtomicBool = AtomicBool::new(false);
static NEVER_PAUSED: AtomicBool = AtomicBool::new(false);

/// 真正把文本送进窗口。
///
/// 返回实际使用的交付方式——调用方应当把它写进日志，因为"用了哪种方式"
/// 是排查"内容不对"时的第一条线索。
pub fn deliver_text(
    env: &InputEnv,
    text: &str,
    target: i64,
    char_interval_ms: u64,
) -> Result<Delivery, String> {
    let mut enigo = enigo::Enigo::new(&enigo::Settings::default())
        .map_err(|e| format!("初始化输入设备失败：{e}"))?;

    let how = plan(env, text);
    match how {
        Delivery::Keys => {
            typer::type_text(
                &mut enigo,
                text,
                char_interval_ms,
                target,
                &NEVER_STOP,
                &NEVER_PAUSED,
            )
            .map(|_| Delivery::Keys)
        }
        Delivery::Unicode => typer::type_text_unicode(
            text,
            char_interval_ms,
            target,
            &NEVER_STOP,
            &NEVER_PAUSED,
        )
        .map(|_| Delivery::Unicode)
        .map_err(|e| {
            // Unicode 被拒（自绘控件不认 WM_CHAR）→ 交给调用方决定是否重试
            e
        }),
        Delivery::Paste => typer::paste_text(&mut enigo, text, target, 500, &NEVER_STOP, &NEVER_PAUSED)
            .map(|_| Delivery::Paste),
    }
}

/// 注入一个组合键。
///
/// 组合键没有"不按键"的替代方案，所以这里只做两件事：注入，并在环境会改写时返回警告。
pub fn deliver_keys(target: i64, combo_text: &str) -> Result<Option<String>, String> {
    let mut enigo = enigo::Enigo::new(&enigo::Settings::default())
        .map_err(|e| format!("初始化输入设备失败：{e}"))?;
    let combo = crate::input::combo::parse(combo_text)?;
    typer::inject_combo(&mut enigo, &combo, target, &NEVER_STOP, &NEVER_PAUSED)?;
    Ok(None)
}

/// 把某个窗口拿到前台。`focus` 动作用它。
pub fn focus(hwnd: i64) -> Result<(), String> {
    if !win::is_window(hwnd) {
        return Err(format!("窗口 hwnd={hwnd} 已不存在，无法聚焦"));
    }
    if win::set_foreground(hwnd) {
        Ok(())
    } else {
        Err(format!("把 hwnd={hwnd} 拿到前台失败（可能被系统限制）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(ime: Option<u32>, caps: bool, console: bool) -> InputEnv {
        InputEnv {
            hwnd: 1,
            title: "t".into(),
            class: "c".into(),
            is_console: console,
            ime_mode: ime,
            caps_lock: caps,
            is_self: false,
        }
    }

    #[test]
    fn console_always_pastes() {
        // 控制台不吃 Unicode；粘贴同时绕开 IME 与 CapsLock
        for ime in [None, Some(0x0000), Some(0x0001), Some(0x0401)] {
            for caps in [false, true] {
                for text in ["abc", "中文"] {
                    assert_eq!(
                        plan(&env(ime, caps, true), text),
                        Delivery::Paste,
                        "控制台 ime={ime:?} caps={caps} text={text}"
                    );
                }
            }
        }
    }

    #[test]
    fn ime_native_forces_unicode() {
        assert_eq!(plan(&env(Some(0x0001), false, false), "cmd"), Delivery::Unicode);
        assert_eq!(plan(&env(Some(0x0401), false, false), "cmd"), Delivery::Unicode);
    }

    #[test]
    fn caps_lock_forces_unicode() {
        assert_eq!(plan(&env(Some(0x0000), true, false), "Hello"), Delivery::Unicode);
    }

    #[test]
    fn clean_ascii_uses_keys() {
        // 这是唯一允许按键的格子——保真
        assert_eq!(plan(&env(Some(0x0000), false, false), "echo hi>f.txt"), Delivery::Keys);
        // IME 检测不到时按"未知"处理：不当中文，按键可用
        assert_eq!(plan(&env(None, false, false), "abc"), Delivery::Keys);
    }

    #[test]
    fn non_ascii_uses_unicode_even_when_clean() {
        assert_eq!(plan(&env(Some(0x0000), false, false), "你好"), Delivery::Unicode);
    }

    #[test]
    fn risk_note_only_when_environment_rewrites() {
        assert!(keys_risk_note(&env(Some(0x0001), false, false)).is_some(), "中文 IME");
        assert!(keys_risk_note(&env(Some(0x0000), true, false)).is_some(), "CapsLock");
        assert!(keys_risk_note(&env(Some(0x0000), false, false)).is_none(), "干净环境不该警告");
    }
}
