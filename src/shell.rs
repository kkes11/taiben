//! 启动程序并收集结果。
//!
//! # 为什么引擎需要这个
//!
//! "用键盘打字"是最脆弱的动作：依赖焦点、输入法、大小写、窗口标题。
//! 能直连程序的时候就不该打字。`shell` 动作和 `expect.shell` 都建在这一层上。
//!
//! # 为什么不能直接用 `Command::output()`
//!
//! `output()` 会**一直等到进程结束**——如果那个进程挂住（等输入、等网络），
//! 整个流程就一起挂住。引擎需要"有上限的等待"，所以这里自己管三件事：
//!
//! 1. `try_wait()` 轮询，超过上限就 `kill`
//! 2. stdout/stderr 用**独立线程**读，避免管道写满导致子进程阻塞（经典死锁）
//! 3. 超时也返回结果（`timed_out: true`），让上层能区分"失败"和"没跑完"

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// 一次程序运行的结果。
#[derive(Debug, Clone)]
pub struct ShellResult {
    /// 退出码；`None` = 被信号杀掉（或没等它退出）
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// 是否因为超过上限被杀掉
    pub timed_out: bool,
}

/// 运行一个程序。
///
/// - `wait = false`：启动就走，不收集输出（适合启动常驻程序）
/// - `wait = true`：等它退出，最多 `timeout_ms` 毫秒
///
/// 返回 `Err` 只表示**根本起不来**（找不到程序、权限不够）；
/// 程序跑起来但失败（非 0 退出）不算 `Err`——那要看 `exit_code`。
pub fn run(
    program: &str,
    args: &[String],
    cwd: Option<&str>,
    timeout_ms: u64,
    wait: bool,
) -> Result<ShellResult, String> {
    if program.trim().is_empty() {
        return Err("program 是空的".to_string());
    }

    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        let dir = crate::flow::expand_path(dir);
        cmd.current_dir(&dir);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 {program} 失败：{e}"))?;

    // 先接管管道再等，否则输出多的程序会把管道写满然后卡死
    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    let out_handle = out_pipe.map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let err_handle = err_pipe.map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });

    if !wait {
        // 不等待：读线程会随着管道关闭自然结束，这里不 join
        return Ok(ShellResult {
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
        });
    }

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut timed_out = false;

    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("等待 {program} 失败：{e}")),
        }
    };

    let collect = |h: Option<std::thread::JoinHandle<Vec<u8>>>| -> String {
        h.and_then(|t| t.join().ok())
            .map(|b| String::from_utf8_lossy(&b).to_string())
            .unwrap_or_default()
    };

    Ok(ShellResult {
        exit_code: status.and_then(|s| s.code()),
        stdout: collect(out_handle),
        stderr: collect(err_handle),
        timed_out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    #[cfg(windows)]
    #[test]
    fn captures_stdout_and_exit_code() {
        let r = run("cmd.exe", &[s("/c"), s("echo hi")], None, 10_000, true).unwrap();
        assert_eq!(r.exit_code, Some(0));
        assert!(r.stdout.contains("hi"), "stdout={:?}", r.stdout);
        assert!(!r.timed_out);
    }

    #[cfg(windows)]
    #[test]
    fn non_zero_exit_is_not_an_error() {
        // 程序跑起来了但失败 —— 这是结果，不是"起不来"
        let r = run("cmd.exe", &[s("/c"), s("exit 3")], None, 10_000, true).unwrap();
        assert_eq!(r.exit_code, Some(3));
    }

    #[cfg(windows)]
    #[test]
    fn timeout_kills_the_child() {
        // ping 会跑 5 秒；上限给 300ms，必须杀掉并标记超时
        let r = run(
            "cmd.exe",
            &[s("/c"), s("ping -n 5 127.0.0.1 >nul")],
            None,
            300,
            true,
        )
        .unwrap();
        assert!(r.timed_out, "应该超时：{r:?}");
    }

    #[test]
    fn missing_program_is_an_error() {
        let e = run("definitely-not-a-real-program-xyz", &[], None, 5_000, true).unwrap_err();
        assert!(e.contains("启动"), "{e}");
    }

    #[test]
    fn empty_program_rejected() {
        assert!(run("   ", &[], None, 1000, true).is_err());
    }
}
