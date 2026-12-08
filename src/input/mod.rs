//! 输入注入子系统。
//!
//! 设计原则：**所有会真的作用于用户键盘/剪贴板的动作都集中在本模块**，
//! 上层只能通过本模块的公开函数触发，不各自去调 Win32。
//!
//! 模块划分：
//! - [`win`]      —— 平台相关的窗口查询（前台窗口、插入符）。非 Windows 有空实现。
//! - [`combo`]    —— 组合键字符串解析（"Ctrl+Shift+A" → 一组按键）。
//! - [`clipboard`]—— 剪贴板的读取/写入/清空。
//! - [`typer`]    —— 真正执行"打字符 / 粘贴 / 注入组合键"，并做前台窗口安全校验。

pub mod clipboard;
pub mod mouse;
pub mod combo;
pub mod typer;
pub mod unicode;
pub mod win;

/// 注入过程中统一的错误类型。
///
/// 用字符串是为了能直接放进流程执行器的失败信息里；
/// 真正需要区分的场景（例如"目标窗口已切走"）会在文本里体现。
pub type InputError = String;

/// 目标窗口已切走时的固定错误前缀。
///
/// 单独抽出来是因为这是**最重要的安全停止条件**：
/// 上层的执行器需要能识别它，从而终止整个流程而不是继续重试。
pub const ERR_TARGET_LOST: &str = "TARGET_LOST";

/// 构造一个"目标窗口已切走"的错误。
pub fn target_lost(current_title: &str) -> InputError {
    format!("{ERR_TARGET_LOST}: 前台窗口已变为「{current_title}」，为避免输入到错误的位置已立即停止")
}

/// Unicode 直注被目标应用拒绝时的错误前缀。
///
/// 上层看到这个前缀，应当**自动回退到剪贴板粘贴**，而不是直接失败。
pub const ERR_UNICODE_REJECTED: &str = "UNICODE_REJECTED";

/// 构造一个"Unicode 直注被拒绝"的错误。
pub fn unicode_rejected(detail: &str) -> InputError {
    format!("{ERR_UNICODE_REJECTED}: {detail}")
}

/// 被用户主动停止时的错误标记。
///
/// 它**不是错误**，而是一种正常的中止信号：
/// 上层看到它应当把结果归类为 "stopped"，而不是 "error"。
pub const ERR_STOPPED: &str = "STOPPED";

/// 剪贴板不可用（被别的程序占用）时的错误前缀。
///
/// 典型场景：截图工具刚把图片放进剪贴板并短暂锁住它。
/// 上层看到这个前缀，应当**自动回退成逐字注入**，
/// 而不是让用户看到"执行完成但什么都没输进去"。
pub const ERR_CLIPBOARD: &str = "CLIPBOARD_BUSY";

/// 构造一个"剪贴板不可用"的错误。
pub fn clipboard_busy(detail: &str) -> InputError {
    format!("{ERR_CLIPBOARD}: {detail}")
}
