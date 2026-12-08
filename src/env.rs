//! 输入环境：探测 + 中和。
//!
//! # 为什么这是独立一层
//!
//! 这四件事——CapsLock 检测、IME 检测、控制台判断、Unicode 被拒回退——看起来各管一摊，
//! 但它们其实是**同一件事**：
//!
//! > 目标窗口的输入环境会**改写**我送进去的键。
//!
//! 实测过的四种改写：
//!
//! | 环境 | 后果 |
//! |---|---|
//! | CapsLock 开 | 字母大小写**反转**（`Hello` → `hELLO`） |
//! | 中文输入法 | 字母进拼音缓冲、**空格被当选词吃掉**、标点变全角（`>` → `)`、`\` → `、`） |
//! | 控制台 | **不接受 Unicode 直注**（`SendInput` 的 `KEYEVENTF_UNICODE` 被忽略） |
//! | 全角符号模式（`0x0400`） | 标点被替换成全角 |
//!
//! 把这些探测集中成 [`InputEnv`]，交付方式的选择（`deliver::plan`）就变成一张纯函数表。
//!
//! # 中和
//!
//! IME 可以**临时切成英文再恢复**（[`ImeLease`]）。但注意：**大多数情况下不需要中和**——
//! 用 Unicode 直注或剪贴板粘贴本来就不经过输入法。中和只留给"必须用按键"的场景。

use crate::input::win;

/// IME 处于"本地语言（中文）"模式的标志位。
pub const IME_CMODE_NATIVE: u32 = win::IME_CMODE_NATIVE;

/// 某个窗口的输入环境快照。
#[derive(Debug, Clone)]
pub struct InputEnv {
    /// 窗口句柄
    pub hwnd: i64,
    pub title: String,
    pub class: String,
    /// 是不是控制台（cmd / PowerShell 宿主）
    pub is_console: bool,
    /// IME 转换模式；`None` = 检测不到（游戏、自绘控件）
    pub ime_mode: Option<u32>,
    /// 大写锁定是否开着
    pub caps_lock: bool,
    /// 是不是本程序自己的窗口
    pub is_self: bool,
}

impl InputEnv {
    /// 探测某个窗口的输入环境。
    ///
    /// 任何一项探测失败都不算错误——返回 `None`/`false` 并让上层按"未知"处理。
    /// 探测失败就报错会让流程在自绘控件上无法运行，而那种窗口本来就该走别的路径。
    pub fn probe(hwnd: i64) -> Self {
        let fg = win::foreground();
        let is_self = fg.hwnd == hwnd && fg.is_self;
        Self {
            hwnd,
            title: win::window_title(hwnd as isize),
            class: win::window_class(hwnd as isize),
            is_console: win::is_console_window(hwnd),
            ime_mode: win::ime_mode(hwnd),
            caps_lock: win::caps_lock_on(),
            is_self,
        }
    }

    /// IME 是否处于中文（本地语言）模式。检测不到时返回 `false`（按"未知"保守处理）。
    pub fn ime_is_native(&self) -> bool {
        self.ime_mode
            .map(|m| m & IME_CMODE_NATIVE != 0)
            .unwrap_or(false)
    }

    /// IME 是否处于全角符号模式。
    pub fn ime_full_width(&self) -> bool {
        self.ime_mode.map(|m| m & 0x0400 != 0).unwrap_or(false)
    }

    /// 按键是否会被这个环境**改写**。
    ///
    /// 只要这一项为真，"按键注入"就不可信——必须改走 Unicode 直注或剪贴板粘贴。
    pub fn rewrites_keystrokes(&self) -> bool {
        self.ime_is_native() || self.caps_lock
    }

    /// 给人看的一行描述（日志/CLI 输出用）。
    pub fn describe(&self) -> String {
        let ime = match self.ime_mode {
            Some(m) => format!("0x{m:04X}{}", if self.ime_is_native() { " 中文" } else { " 英文" }),
            None => "检测不到".to_string(),
        };
        format!(
            "hwnd={} class={} title={:?} 控制台={} IME={} CapsLock={}",
            self.hwnd,
            if self.class.is_empty() { "?" } else { &self.class },
            self.title,
            if self.is_console { "是" } else { "否" },
            ime,
            if self.caps_lock { "开" } else { "关" },
        )
    }
}

/// 一次"临时把 IME 切成英文"的租约；`drop` 或 [`ImeLease::restore`] 时恢复。
///
/// # 为什么要做成租约而不是两个函数
///
/// `set_english()` / `restore()` 这种配对，只要中间有一条 `?` 提前返回就会漏掉恢复，
/// 用户的输入法就停在英文。用 RAII 让"恢复"跟着作用域走，漏不掉。
///
/// # 为什么大多数场景用不到它
///
/// Unicode 直注和剪贴板粘贴都**不经过**输入法，本来就不会被改写。
/// 只有在"必须用按键"（例如控制台、或要求按键保真的游戏）时才需要中和。
pub struct ImeLease {
    hwnd: i64,
    saved: u32,
}

impl ImeLease {
    /// 把窗口 IME 临时切到英文/半角。
    ///
    /// - 返回 `Ok(None)`：本来就是英文，无需改动
    /// - 返回 `Err`：切不动（没有 IME 窗口 / 消息发不出去），调用方应改走别的交付方式
    ///
    /// # 为什么必须回读确认
    ///
    /// `IMC_SETCONVERSIONMODE` 的返回值**不可信**：实测返回 0（像失败）但模式确实改了。
    /// 所以发完消息要等一下再读一次，读回来才作数。
    pub fn take(hwnd: i64) -> Result<Option<Self>, String> {
        let before = win::ime_mode(hwnd)
            .ok_or_else(|| format!("探测不到 hwnd={hwnd} 的输入法模式"))?;
        if before & IME_CMODE_NATIVE == 0 {
            return Ok(None); // 已经是英文
        }

        win::ime_set_mode(hwnd, 0);
        // IME 处理消息需要一点时间，立刻回读会读到旧值
        std::thread::sleep(std::time::Duration::from_millis(40));

        match win::ime_mode(hwnd) {
            Some(m) if m & IME_CMODE_NATIVE == 0 => Ok(Some(Self { hwnd, saved: before })),
            Some(m) => Err(format!(
                "切英文没生效（回读 0x{m:04X}，仍含中文位）"
            )),
            None => Err("切英文后探测不到输入法模式".to_string()),
        }
    }

    /// 恢复原来的 IME 模式。重复调用无副作用。
    pub fn restore(self) {
        win::ime_set_mode(self.hwnd, self.saved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个只用于判断逻辑的假环境（不碰 Win32）
    fn fake(ime: Option<u32>, caps: bool, console: bool) -> InputEnv {
        InputEnv {
            hwnd: 0,
            title: "t".into(),
            class: "c".into(),
            is_console: console,
            ime_mode: ime,
            caps_lock: caps,
            is_self: false,
        }
    }

    #[test]
    fn native_bit_detected() {
        assert!(fake(Some(0x0401), false, false).ime_is_native(), "0x0401 = 中文+全角");
        assert!(!fake(Some(0x0000), false, false).ime_is_native());
        assert!(!fake(None, false, false).ime_is_native(), "检测不到不能当中文");
    }

    #[test]
    fn full_width_detected() {
        assert!(fake(Some(0x0401), false, false).ime_full_width());
        assert!(!fake(Some(0x0001), false, false).ime_full_width(), "0x0001 只有中文位");
    }

    #[test]
    fn keystrokes_rewritten_when_ime_native_or_caps() {
        assert!(fake(Some(0x0001), false, false).rewrites_keystrokes(), "中文 IME");
        assert!(fake(Some(0x0000), true, false).rewrites_keystrokes(), "CapsLock");
        assert!(
            !fake(Some(0x0000), false, false).rewrites_keystrokes(),
            "英文 + 无 CapsLock → 按键可信"
        );
    }

    #[test]
    fn describe_mentions_key_facts() {
        let d = fake(Some(0x0401), true, true).describe();
        assert!(d.contains("控制台=是"));
        assert!(d.contains("中文"));
        assert!(d.contains("CapsLock=开"));
    }
}
