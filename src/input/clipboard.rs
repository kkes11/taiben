//! 剪贴板读写。
//!
//! "整段输入"的实现思路是：**备份原剪贴板 → 写入目标文本 → 让目标应用粘贴 → 还原原剪贴板**。
//! 这样用户自己的剪贴板内容不会丢，这是很多同类工具会忽略的细节。

use super::InputError;

/// 读取当前剪贴板的文本内容。
///
/// 返回 `None` 的情况：剪贴板里不是文本、或者访问失败（被其它程序占用）。
/// 上层必须接受 `None`，因为"原来就没有文本"是正常情况。
pub fn get_text() -> Option<String> {
    use arboard::Clipboard;
    let mut cb = Clipboard::new().ok()?;
    cb.get_text().ok()
}

/// 把文本写入剪贴板。
pub fn set_text(text: &str) -> Result<(), InputError> {
    use arboard::Clipboard;
    let mut cb = Clipboard::new().map_err(|e| format!("无法打开剪贴板：{e}"))?;
    cb.set_text(text.to_string())
        .map_err(|e| format!("写入剪贴板失败：{e}"))
}

/// 读剪贴板文本，**区分「没有文本」与「读失败」**。
///
/// `get_text()` 把两者都塌成 `None`，但断言时必须分开：
/// 「剪贴板里没有文本」是**确定的不成立**，「被别的程序占着」是**暂时读不到**——
/// 后者重试几次通常就好了，前者重试一万次也不会变。
///
/// - `Ok(Some(t))` 有文本
/// - `Ok(None)` 剪贴板里不是文本 / 是空的
/// - `Err(e)` 打不开或被占用（调用方可以重试）
pub fn read_text() -> Result<Option<String>, String> {
    use arboard::Clipboard;
    let mut cb = Clipboard::new().map_err(|e| format!("无法打开剪贴板：{e}"))?;
    match cb.get_text() {
        Ok(text) => Ok(Some(text)),
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(e @ arboard::Error::ClipboardOccupied) => {
            Err(format!("剪贴板被其它程序占用（{e}）"))
        }
        Err(e) => Err(format!("读剪贴板失败：{e}")),
    }
}

/// 测试用的剪贴板**串行锁**。
///
/// 剪贴板是**全局唯一资源**：`cargo test` 默认多线程，两条测试同时"写→读"
/// 会互相踩，表现为**随机失败**（单独跑都过）。所有碰剪贴板的测试必须先拿这把锁，
/// 否则今天的绿灯明天就会变成"偶发红"。
#[cfg(test)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // 某条测试 panic 后锁会被污染；这里只要互斥，不关心"上次是否 panic"
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 清空剪贴板。用于"原本没有文本"时把状态还原成空。
pub fn clear() -> Result<(), InputError> {
    use arboard::Clipboard;
    let mut cb = Clipboard::new().map_err(|e| format!("无法打开剪贴板：{e}"))?;
    cb.clear().map_err(|e| format!("清空剪贴板失败：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 写入后能读回同样的内容。
    ///
    /// 注意：这个测试会**改动系统剪贴板**，所以在测试开头先备份、结束时还原。
    #[test]
    fn write_then_read_back() {
        // 剪贴板是全局资源：和其它碰剪贴板的测试串行
        let _guard = test_lock();
        let backup = get_text();
        let sample = "taiben-clipboard-test-中文-123";
        set_text(sample).expect("写入应成功");
        let got = get_text();
        // 还原
        match backup {
            Some(prev) => {
                let _ = set_text(&prev);
            }
            None => {
                let _ = clear();
            }
        }
        assert_eq!(got.as_deref(), Some(sample));
    }
}
