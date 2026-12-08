//! 进程存在性检查（`expect.process`）。
//!
//! # 为什么用 Toolhelp32 而不是 `tasklist`
//!
//! `tasklist` 的输出**随系统语言变**（中文 Windows 会打印「没有运行的任务…」），
//! 拿它当判据就是把"期望是否成立"绑在界面语言上。Toolhelp32 只给数据和错误码，
//! 一次快照约 1~2 ms，`pre.until` 每 200 ms 轮询也扛得住。
//!
//! # 名字的三种写法
//!
//! 用户会写 `notepad`、`notepad.exe`、`C:\Windows\System32\notepad.exe`，
//! 而 Toolhelp 返回 `NOTEPAD.EXE`。三边都不统一，所以比较前统一归一：
//! **取 basename → 去 `.exe` → 小写**（见 [`normalize`]）。
//!
//! 注意这里**不做模糊匹配**：`note` 不会命中 `notepad`。进程名判错会导致
//! "以为它在跑"而继续下一步，比"没命中"危险得多。

/// 把用户写的名字归一成可比较的键：basename、去 `.exe`、小写。
///
/// ```
/// use taiben::proc::normalize;
/// assert_eq!(normalize("NOTEPAD.EXE"), "notepad");
/// assert_eq!(normalize(r"C:\Windows\System32\notepad.exe"), "notepad");
/// assert_eq!(normalize("taiben_lib-6110a12b9422d01b.exe"), "taiben_lib-6110a12b9422d01b");
/// ```
pub fn normalize(raw: &str) -> String {
    let trimmed = raw.trim();
    // 反斜杠与正斜杠都当分隔符：用户可能从别处复制来正斜杠路径
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let base = base.trim().to_lowercase();
    match base.strip_suffix(".exe") {
        Some(stem) => stem.to_string(),
        None => base,
    }
}

/// 找出名字匹配的进程：`(pid, 实际的 exe 名)`。
///
/// `Ok(vec![])` = 名字合法但没找到（这是**正常结果**，不是错误）。
/// `Err` 只表示"查不了"（平台不支持、快照失败），调用方不能把它当成"没在跑"。
pub fn matching(raw: &str) -> Result<Vec<(u32, String)>, String> {
    let want = normalize(raw);
    if want.is_empty() {
        return Err(format!("进程名是空的（写的是 {raw:?}）"));
    }
    platform::matching(&want)
}

/// 判"是否在运行"。`Err` 仍表示"查不了"，与"没在跑"严格区分。
pub fn is_running(raw: &str) -> Result<bool, String> {
    matching(raw).map(|hits| !hits.is_empty())
}

#[cfg(windows)]
mod platform {
    use std::mem::size_of;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: isize = -1;
    /// `PROCESSENTRY32W.szExeFile` 的长度
    const MAX_PATH_W: usize = 260;

    /// 与 `winapi` 的 `PROCESSENTRY32W` 逐字段对应。
    ///
    /// 用 `#[repr(C)]` 让 Rust 按 C 的对齐规则排布；`dw_size` 必须是
    /// **本进程实际编译出来的大小**（x64 与 x86 不同），所以用 `size_of` 填，
    /// 不能写死常量。
    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; MAX_PATH_W],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(handle: isize) -> i32;
        fn GetLastError() -> u32;
    }

    /// 取到第一个 0 为止。
    ///
    /// 这条**必须**做：`szExeFile` 是定长数组，尾部全是 0；直接 `from_utf16_lossy`
    /// 会把 250 个 `\0` 也带进来，归一化后永远匹配不上（真实踩坑：进程名看起来正常，
    /// 但比较永远为假）。
    fn wide_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    pub fn matching(want: &str) -> Result<Vec<(u32, String)>, String> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE || snapshot == 0 {
            let code = unsafe { GetLastError() };
            return Err(format!(
                "拿不到进程快照（CreateToolhelp32Snapshot 失败，错误码 {code}）"
            ));
        }

        let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
        entry.dw_size = size_of::<ProcessEntry32W>() as u32;

        let mut out: Vec<(u32, String)> = Vec::new();
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            let name = wide_to_string(&entry.sz_exe_file);
            if super::normalize(&name) == want {
                out.push((entry.th32_process_id, name));
            }
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe {
            CloseHandle(snapshot);
        }
        Ok(out)
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn matching(_want: &str) -> Result<Vec<(u32, String)>, String> {
        Err("进程检查只支持 Windows".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_accepts_three_spellings() {
        assert_eq!(normalize("notepad"), "notepad");
        assert_eq!(normalize("NOTEPAD.EXE"), "notepad");
        assert_eq!(normalize("Notepad.exe"), "notepad");
        assert_eq!(normalize(r"C:\Windows\System32\notepad.exe"), "notepad");
        assert_eq!(normalize("C:/Windows/System32/notepad.exe"), "notepad");
        assert_eq!(normalize("  notepad.exe  "), "notepad");
    }

    #[test]
    fn normalize_keeps_non_exe_suffixes() {
        // `foo.txt` 不是进程名，但也不该被砍成 `foo`
        assert_eq!(normalize("foo.txt"), "foo.txt");
        // 只有**后缀** `.exe` 才会被去掉
        assert_eq!(normalize("exe"), "exe");
    }

    #[test]
    fn normalize_handles_test_binary_names() {
        // cargo test 的二进制名带哈希与下划线，归一化不能把它弄坏
        assert_eq!(
            normalize("taiben_lib-6110a12b9422d01b.exe"),
            "taiben_lib-6110a12b9422d01b"
        );
    }

    #[test]
    fn empty_name_is_an_error_not_a_miss() {
        for bad in ["", "   ", r"D:\x\.exe"] {
            let err = matching(bad).unwrap_err();
            assert!(err.contains("进程名是空的"), "应报「名字是空的」：{err}");
        }
    }

    #[test]
    fn own_process_is_found() {
        // 用当前测试二进制的真实文件名：它一定在跑，否则这个测试自己不会存在
        let exe = std::env::current_exe().expect("拿不到自己的路径");
        let name = exe.file_name().unwrap().to_string_lossy().to_string();
        let hits = matching(&name).expect("枚举进程不应失败");
        assert!(
            hits.iter().any(|(pid, _)| *pid == std::process::id()),
            "应找到自己 pid={}（名字={name}）：{hits:?}",
            std::process::id()
        );
    }

    #[test]
    fn nonexistent_process_is_a_miss() {
        let hits = matching("taiben-no-such-process-zyx.exe").unwrap();
        assert!(hits.is_empty(), "{hits:?}");
        assert!(!is_running("taiben-no-such-process-zyx.exe").unwrap());
    }
}
