//! 真正执行注入的地方。
//!
//! 三种动作：
//! 1. [`type_text`]  —— 逐字输入（模拟按键，会经过输入法）
//! 2. [`type_text_unicode`] —— 逐字输入（Unicode 直注，绕过输入法）
//! 3. [`paste_text`] —— 整段输入（走剪贴板粘贴，并还原原剪贴板）
//! 4. [`inject_combo`] —— 注入一个组合键整体
//!
//! # 三种"前台窗口"情况（这是最关键的设计）
//!
//! 光判断"前台是不是目标窗口"是不够的，必须区分三种情况：
//!
//! | 前台窗口 | 处理 |
//! |---|---|
//! | 目标窗口 | 正常注入 |
//! | **本程序自己的窗口** | **暂停等待**，不中止（焦点回来后继续） |
//! | 其它程序 | 立即返回 `target_lost`，停止整轮执行 |
//!
//! 第二种容易被忽略：如果把它当成"目标丢失"，本程序一旦自己弹出窗口
//! （例如错误提示），就会把自己当成"目标丢失"，流程永远无法继续。

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use enigo::{Direction, Enigo, Keyboard};

use super::combo::Combo;
use super::{clipboard, win, InputError, ERR_STOPPED};

/// 等目标窗口重新成为前台。
///
/// - 停止被请求 → 返回 `ERR_STOPPED`
/// - 本程序获得焦点 → 每 50ms 重试（暂停而非中止），并把 `paused` 置 true
/// - 其它程序成为前台 → 返回 `target_lost`
///
/// 暂停期间不做任何注入，所以绝不会把内容打进自己的界面里。
///
/// 返回 `Ok(())` 表示目标已在前台，可以继续注入。
///
/// # 为什么需要 `paused` 标志
/// `SendInput` 只能把按键发给"当前拥有焦点的窗口"，没有任何 API 能指定目标。
/// 所以在"检查焦点 → 发出按键"之间存在一个无法消除的微秒级窗口，
/// 焦点在这期间切换时，在途的那个字符会送错地方或被丢弃。
/// 我们无法阻止它发生，但可以**如实告诉用户**：这一步骤期间发生过窗口切换，
/// 字符可能不完整。`paused` 就是用来把这个事实传出去的。
fn wait_for_target(target: i64, stop: &AtomicBool, paused: &AtomicBool) -> Result<(), InputError> {
    let mut has_paused = false;
    let follow = win::is_follow_focus(target);
    // 跟随模式下允许"短暂拿不到前台"，但不能无限等：
    // 超过这个时长还拿不到任何前台窗口，就当出错，否则会静默卡死。
    let mut follow_deadline: Option<std::time::Instant> = None;

    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(ERR_STOPPED.to_string());
        }

        let fg = win::foreground();

        // ---- 跟随焦点模式 ----
        // 不要求"必须是同一个窗口"：这个模式就是为了跨窗口（Win+R 的运行框 → cmd 窗口）。
        // 只保留两条保护：① 本程序自己抢了焦点就暂停等；② 长时间拿不到前台就报错。
        if follow {
            if fg.hwnd != 0 && !fg.is_self {
                return Ok(());
            }
            if fg.is_self && !has_paused {
                has_paused = true;
                paused.store(true, Ordering::SeqCst);
            }
            let now = std::time::Instant::now();
            let deadline = *follow_deadline.get_or_insert(now + Duration::from_secs(5));
            if now >= deadline {
                return Err("5 秒内没有拿到任何前台窗口，已中止（跟随焦点模式）".to_string());
            }
            sleep(Duration::from_millis(50));
            continue;
        }

        if fg.hwnd == target {
            return Ok(());
        }

        if fg.is_self {
            // 本程序自己的窗口在前台：暂停等待。
            // 不能让这里 abort —— 焦点回到本程序时不应中断流程。
            if !has_paused {
                has_paused = true;
                paused.store(true, Ordering::SeqCst);
            }
            sleep(Duration::from_millis(50));
            continue;
        }

        // 别的程序抢了前台 → 这才是真正的"目标丢失"
        return Err(super::target_lost(if fg.title.is_empty() { "无标题窗口" } else { &fg.title }));
    }
}

/// 逐字输入一段文本（模拟真实按键）。
///
/// # 参数
/// - `interval_ms`：相邻两个字符之间的等待毫秒数
/// - `target`：开始执行时锁定的前台窗口句柄
/// - `stop`：停止标志。每个字符前检查，保证"点停止后最多再打一个字"
///
/// # 为什么不用 enigo 的 `Key::Unicode`
/// enigo 0.6.1 会把 `VkKeyScanExW` 返回的高字节（修饰键状态）也当成虚拟键码的一部分，
/// 导致**所有需要 Shift 的字符**（括号、冒号、下划线、大写字母…）发出去是无效键码，
/// 目标窗口一个字都收不到。详见 [`super::unicode::send_char_keys`]。
/// 所以这里统一走我们自己的实现。
pub fn type_text(
    _enigo: &mut Enigo,
    text: &str,
    interval_ms: u64,
    target: i64,
    stop: &AtomicBool,
    paused: &AtomicBool,
) -> Result<usize, InputError> {
    let mut typed = 0usize;
    let interval = Duration::from_millis(interval_ms);

    for ch in text.chars() {
        wait_for_target(target, stop, paused)?;

        // 控制字符必须翻译成**按键**：编辑框不会因为"收到换行字符"而换行
        match ch {
            '\n' | '\r' => super::unicode::send_virtual_key(super::unicode::VK_RETURN)
                .map_err(|e| format!("注入换行失败：{e}"))?,
            '\t' => super::unicode::send_virtual_key(super::unicode::VK_TAB)
                .map_err(|e| format!("注入 Tab 失败：{e}"))?,
            _ => super::unicode::send_char_keys(ch)
                .map_err(|e| format!("注入字符 '{ch}' 失败：{e}"))?,
        }
        typed += 1;

        if interval_ms > 0 {
            // 间隔也要能被停止打断，否则设了 5 秒间隔就点不动了
            if !sleep_interruptible(interval, stop) {
                return Err(ERR_STOPPED.to_string());
            }
        }
    }
    Ok(typed)
}

/// 逐字输入（Unicode 直注版）。
///
/// **绕过输入法和键盘布局**，直接把字符的 UTF-16 码元发给目标窗口，
/// 所以输入法处于中文状态时也不会把 `abc` 当成拼音。
///
/// 控制字符（换行、制表）走**虚拟键**路径，见 [`super::unicode::send_virtual_key`]。
///
/// 被目标应用拒绝时返回带 [`super::ERR_UNICODE_REJECTED`] 前缀的错误，上层自动回退粘贴。
pub fn type_text_unicode(
    text: &str,
    interval_ms: u64,
    target: i64,
    stop: &AtomicBool,
    paused: &AtomicBool,
) -> Result<usize, InputError> {
    let mut typed = 0usize;
    let interval = Duration::from_millis(interval_ms);

    for ch in text.chars() {
        wait_for_target(target, stop, paused)?;

        // 换行/制表：走虚拟键（Enter / Tab），不能用 Unicode 字符
        let sent = match ch {
            '\n' | '\r' => super::unicode::send_virtual_key(super::unicode::VK_RETURN),
            '\t' => super::unicode::send_virtual_key(super::unicode::VK_TAB),
            _ => super::unicode::send_unicode_char(ch),
        };
        sent.map_err(|e| super::unicode_rejected(&e))?;
        typed += 1;

        if interval_ms > 0 && !sleep_interruptible(interval, stop) {
            return Err(ERR_STOPPED.to_string());
        }
    }
    Ok(typed)
}

/// 整段输入：备份剪贴板 → 写入 → Ctrl+V → 等待目标读取 → 还原剪贴板。
///
/// - `restore_delay_ms`：按下 Ctrl+V 后等多久再还原剪贴板。
///   太快会让目标应用来不及读取（粘贴出旧内容），默认 500ms。
pub fn paste_text(
    _enigo: &mut Enigo,
    text: &str,
    target: i64,
    restore_delay_ms: u64,
    stop: &AtomicBool,
    paused: &AtomicBool,
) -> Result<(), InputError> {
    wait_for_target(target, stop, paused)?;

    // 1. 备份用户原本的剪贴板（可能是非文本，此时为 None）
    let backup = clipboard::get_text();

    // 2. 写入要输入的文本
    //    失败要能被上层识别成"剪贴板被占用"，好让它回退成逐字注入。
    //    典型场景：截图工具刚把图片放进剪贴板并短暂锁住。
    clipboard::set_text(text).map_err(|e| super::clipboard_busy(&e))?;

    // 3. 给剪贴板一点时间稳定，再确认一次窗口
    sleep(Duration::from_millis(60));
    wait_for_target(target, stop, paused)?;

    // 4. 发送 Ctrl+V
    //    必须用**虚拟键**：Unicode 字符不参与修饰键组合，
    //    按住 Ctrl 发 Unicode 'v' 不会变成粘贴（这是"执行完成但没字"的原因）。
    let result = super::unicode::send_ctrl_key(super::unicode::VK_V)
        .map_err(|e| format!("粘贴失败：{e}"));

    // 5. 无论粘贴成功与否都还原剪贴板，避免污染用户环境
    sleep(Duration::from_millis(restore_delay_ms));
    match backup {
        Some(prev) => {
            let _ = clipboard::set_text(&prev);
        }
        None => {
            let _ = clipboard::clear();
        }
    }

    result
}

/// 注入一个组合键整体（A 模式）。
///
/// 顺序：按书写顺序按下修饰键 → 点击主键 → **逆序**释放修饰键。
/// 逆序释放避免修饰键状态残留。
pub fn inject_combo(
    enigo: &mut Enigo,
    combo: &Combo,
    target: i64,
    stop: &AtomicBool,
    paused: &AtomicBool,
) -> Result<(), InputError> {
    wait_for_target(target, stop, paused)?;

    for m in &combo.modifiers {
        enigo.key(m.clone(), Direction::Press).map_err(|e| format!("按下修饰键失败：{e}"))?;
    }

    let main_result = enigo
        .key(combo.key.clone(), Direction::Click)
        .map_err(|e| format!("按下主键失败：{e}"));

    // 无论主键是否成功，都必须释放修饰键，否则键盘会"卡住"
    for m in combo.modifiers.iter().rev() {
        let _ = enigo.key(m.clone(), Direction::Release);
    }

    main_result
}

/// 可被"停止"打断的等待。
///
/// 把长等待切成 50ms 的小片，每片检查一次停止标志——
/// 这样点"停止"最多 50ms 就能响应，而不是等完整个间隔。
///
/// 返回 `true` 表示正常等完，`false` 表示中途被要求停止。
pub(crate) fn sleep_interruptible(duration: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn sleep_can_be_interrupted() {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        // 100ms 后请求停止
        std::thread::spawn(move || {
            sleep(Duration::from_millis(100));
            s2.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        let finished = sleep_interruptible(Duration::from_millis(5000), &stop);
        let elapsed = started.elapsed();
        assert!(!finished, "应被中断");
        assert!(elapsed < Duration::from_millis(1500), "应在请求停止后很快返回，实际 {elapsed:?}");
    }

    #[test]
    fn sleep_completes_normally() {
        let stop = Arc::new(AtomicBool::new(false));
        assert!(sleep_interruptible(Duration::from_millis(120), &stop));
    }

    /// 已经处于停止状态时，立即返回 false，不做无谓等待。
    #[test]
    fn sleep_returns_immediately_when_already_stopped() {
        let stop = Arc::new(AtomicBool::new(true));
        let started = Instant::now();
        assert!(!sleep_interruptible(Duration::from_millis(5000), &stop));
        assert!(started.elapsed() < Duration::from_millis(100));
    }
}
