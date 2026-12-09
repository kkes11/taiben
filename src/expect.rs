//! 期望校验：让流程**自证成功**。
//!
//! # 这一层是台本存在的主要理由
//!
//! 三种常见的"看起来成功"：
//!
//! | 期望 | 实际 | 人眼看到 |
//! |---|---|---|
//! | `Hello World` | `hELLO wORLD` | 大小写不对，但"打出来了" |
//! | `Hello World` | `Hello World␠` | **完全看不出来**（末尾多一个空格） |
//! | `Hello World` | `Hello World` | 好 |
//!
//! 第二种最危险：记事本里显示得一模一样。所以这里的比较**默认按字节精确**，
//! 并且在失败时**把不可见字符显示出来**——不然报错本身也没法看。

use crate::flow::{expand_path, Expect};
use crate::input::win;

/// 一次校验的结果。
#[derive(Debug, Clone)]
pub struct Outcome {
    pub ok: bool,
    /// 通过时是一句确认，失败时是**能直接定位问题**的说明
    pub detail: String,
}

impl Outcome {
    fn pass(detail: impl Into<String>) -> Self {
        Self { ok: true, detail: detail.into() }
    }
    fn fail(detail: impl Into<String>) -> Self {
        Self { ok: false, detail: detail.into() }
    }
}

/// 把字符串里**看不见的字符**显形，用于报错。
///
/// 只处理最常出问题的几个：末尾空格、制表符、CR、LF。
/// 中间的普通空格不动——否则一句话全是符号，反而看不清内容。
pub fn show_invisible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\r' => out.push_str("␍"),
            '\n' => out.push_str("␊"),
            '\t' => out.push_str("⇥"),
            ' ' => out.push('␠'),
            c => out.push(c),
        }
    }
    out
}

/// 这个期望是否**只读**（不会产生副作用）。
///
/// 试运行的定义是「**不产生副作用**」，不是「不做判断」。所以：
/// - `file` / `window` / `foreground` / `clipboard` / `process` → 读一下状态，安全
/// - **`shell` → 会真的执行程序**，在预演里调用它就是在借"安全模式"干危险事
///   （实测：一条 `until { expect: shell }` 在 `--dry-run` 下真的写了文件，
///   而且顺手满足了它自己的条件）
pub fn is_read_only(expect: &Expect) -> bool {
    !matches!(expect, Expect::Shell { .. })
}

/// 判断 `expect` 是否成立。
pub fn check(expect: &Expect) -> Outcome {
    match expect {
        Expect::None => Outcome::pass("（这一步没有期望）"),

        Expect::File {
            path,
            exists,
            equals,
            contains,
        } => check_file(path, exists.unwrap_or(true), equals.as_deref(), contains.as_deref()),

        Expect::Window { pattern, present } => check_window(pattern, present.unwrap_or(true)),

        Expect::Foreground { pattern } => check_foreground(pattern),

        Expect::Shell {
            program,
            args,
            exit_code,
            stdout_contains,
            stdout_equals,
            timeout_ms,
            cwd,
        } => check_shell(
            program,
            args,
            *exit_code,
            stdout_contains.as_deref(),
            stdout_equals.as_deref(),
            timeout_ms.unwrap_or(30_000),
            cwd.as_deref(),
        ),

        Expect::Clipboard { equals, contains } => {
            check_clipboard(equals.as_deref(), contains.as_deref())
        }

        Expect::Process { name, running } => check_process(name, running.unwrap_or(true)),
    }
}

/// 断言"最前面那个窗口"匹配。
fn check_foreground(raw: &str) -> Outcome {
    let pattern = match crate::pattern::WindowPattern::parse(raw) {
        Ok(p) => p,
        Err(e) => return Outcome::fail(e),
    };
    let fg = win::foreground();
    if fg.hwnd == 0 {
        return Outcome::fail("拿不到前台窗口");
    }
    let class = win::window_class(fg.hwnd as isize);
    if pattern.matches(&fg.title, &class) {
        Outcome::pass(format!(
            "前台是 {:?}（class={class}），匹配{}",
            fg.title,
            pattern.describe()
        ))
    } else {
        Outcome::fail(format!(
            "前台是 {:?}（class={class}），不匹配{}",
            fg.title,
            pattern.describe()
        ))
    }
}

/// 用另一个程序当证据。
fn check_shell(
    program: &str,
    args: &[String],
    want_exit: Option<i32>,
    stdout_contains: Option<&str>,
    stdout_equals: Option<&str>,
    timeout_ms: u64,
    cwd: Option<&str>,
) -> Outcome {
    let r = match crate::shell::run(program, args, cwd, timeout_ms, true) {
        Ok(r) => r,
        Err(e) => return Outcome::fail(e),
    };

    if r.timed_out {
        return Outcome::fail(format!("命令超时（{timeout_ms} ms）：{program}"));
    }
    if let Some(code) = want_exit {
        if r.exit_code != Some(code) {
            return Outcome::fail(format!(
                "退出码 {:?} != 期望 {code}；stderr={:?}",
                r.exit_code,
                show_invisible(&r.stderr)
            ));
        }
    }
    if let Some(needle) = stdout_contains {
        if !r.stdout.contains(needle) {
            return Outcome::fail(format!(
                "stdout 不含 {:?}；实际 stdout={:?}（退出码 {:?}）",
                show_invisible(needle),
                show_invisible(&r.stdout),
                r.exit_code
            ));
        }
    }
    if let Some(want) = stdout_equals {
        if r.stdout != want {
            return Outcome::fail(format!(
                "stdout 不等于期望；期望 {:?}，实际 {:?}",
                show_invisible(want),
                show_invisible(&r.stdout)
            ));
        }
    }

    Outcome::pass(format!(
        "命令通过：退出码 {:?}，stdout {:?}",
        r.exit_code,
        show_invisible(&r.stdout).chars().take(60).collect::<String>()
    ))
}

fn check_file(
    raw_path: &str,
    want_exists: bool,
    equals: Option<&str>,
    contains: Option<&str>,
) -> Outcome {
    let path = expand_path(raw_path);
    let p = std::path::Path::new(&path);
    let exists = p.is_file();

    if !want_exists {
        return if exists {
            Outcome::fail(format!("期望文件**不存在**，但它存在：{path}"))
        } else {
            Outcome::pass(format!("确认不存在：{path}"))
        };
    }

    if !exists {
        return Outcome::fail(format!("期望文件不存在：{path}"));
    }

    // 只要求"存在"时到此为止
    match (equals, contains) {
        (None, None) => Outcome::pass(format!("文件存在：{path}")),
        (None, Some(needle)) => check_contains(p, &path, needle),
        (Some(equals), _) => check_equals(p, &path, equals),
    }
}

fn check_equals(p: &std::path::Path, path: &str, equals: &str) -> Outcome {
    let bytes = match std::fs::read(p) {
        Ok(b) => b,
        Err(e) => return Outcome::fail(format!("读文件失败（{path}）：{e}")),
    };
    let actual = String::from_utf8_lossy(&bytes);
    compare_exact("内容", equals, &actual)
}

/// 精确比较一段文本；`file` 与 `clipboard` 共用。
///
/// 失败时给出：两边长度 + 第一个差异的字节位置 + 可见化内容。
/// `what` 是"内容"/"剪贴板内容"，让报错能指出比的是什么。
///
/// 注意：文件那一路传入的是 `from_utf8_lossy` 的结果，所以**非法 UTF-8 文件**
/// 的长度按替换后的文本算（原实现按原始字节算）。正常文本文件两者一致。
fn compare_exact(what: &str, want: &str, actual: &str) -> Outcome {
    if actual == want {
        return Outcome::pass(format!(
            "{what}精确匹配：{} 字节，{:?}",
            actual.len(),
            show_invisible(actual)
        ));
    }

    let first_diff = want
        .as_bytes()
        .iter()
        .zip(actual.as_bytes())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| want.len().min(actual.len()));

    Outcome::fail(format!(
        "{what}不匹配：\n      期望 {} 字节：{:?}\n      实际 {} 字节：{:?}\n      第一个差异在第 {} 个字节（1 起算）",
        want.len(),
        show_invisible(want),
        actual.len(),
        show_invisible(actual),
        // 给人看的偏移量从 1 开始算
        first_diff + 1
    ))
}

/// 剪贴板断言：读一次（带重试），再交给纯函数判断。
fn check_clipboard(equals: Option<&str>, contains: Option<&str>) -> Outcome {
    // 三种语义，必须分清：
    //   - 无条件            → 要求"有文本"（空剪贴板 = 不成立）
    //   - equals == Some("") → 要求"为空"（空剪贴板 = 成立）
    //   - 其它条件          → 空剪贴板 = 不成立
    // 曾经无条件时空剪贴板也 pass，等于断言恒真；`--empty` 又反过来失败。
    let want_empty = matches!(equals, Some(""));
    let require_text = !want_empty && equals.is_none() && contains.is_none();
    match read_clipboard_with_retry() {
        Ok(None) if want_empty => Outcome::pass("剪贴板里没有文本（符合「为空」）".to_string()),
        Ok(None) if require_text => {
            Outcome::fail("剪贴板里没有文本（要求有文本）".to_string())
        }
        // 「剪贴板里没有文本」是**确定的不成立**，不是"读不到"
        Ok(None) => Outcome::fail("剪贴板里没有文本（是空的，或内容不是文本）".to_string()),
        Ok(Some(text)) => judge_text("剪贴板内容", equals, contains, &text),
        Err(e) => Outcome::fail(e),
    }
}

/// 读剪贴板，失败重试 5 次。
///
/// "被占用"是**暂时**状态（别的程序正在复制/粘贴），重试通常就好；
/// 但必须设上限，否则 `pre.until` 的轮询会变成一直卡在这里。
fn read_clipboard_with_retry() -> Result<Option<String>, String> {
    const ATTEMPTS: usize = 5;
    const INTERVAL_MS: u64 = 50;
    let mut last = String::new();
    for _ in 0..ATTEMPTS {
        match crate::input::clipboard::read_text() {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = e;
                std::thread::sleep(std::time::Duration::from_millis(INTERVAL_MS));
            }
        }
    }
    Err(format!("{last}（已试 {ATTEMPTS} 次，每次间隔 {INTERVAL_MS} ms）"))
}

/// 纯函数：用「期望」和「实际文本」判结果。不碰剪贴板，单测直接用这个。
fn judge_text(what: &str, equals: Option<&str>, contains: Option<&str>, actual: &str) -> Outcome {
    match (equals, contains) {
        (Some(want), _) => compare_exact(what, want, actual),
        (None, Some(needle)) => {
            if actual.contains(needle) {
                Outcome::pass(format!("{what}包含 {:?}", show_invisible(needle)))
            } else {
                Outcome::fail(format!(
                    "{what}不包含 {:?}；实际 {:?}",
                    show_invisible(needle),
                    show_invisible(actual)
                ))
            }
        }
        // 什么条件都没给：只要求"有文本"
        (None, None) => Outcome::pass(format!("{what}有文本：{:?}", show_invisible(actual))),
    }
}

/// 进程断言。
///
/// `Err`（查不了）与「没在跑」严格区分：查不了时不能判成期望不成立，
/// 否则快照失败会被读成"程序确实没起来"，正好掩盖真问题。
fn check_process(name: &str, want_running: bool) -> Outcome {
    match crate::proc::matching(name) {
        Err(e) => Outcome::fail(e),
        Ok(hits) => {
            let running = !hits.is_empty();
            if running == want_running {
                if want_running {
                    Outcome::pass(format!(
                        "进程「{name}」在运行（{} 个：{}）",
                        hits.len(),
                        summarize_hits(&hits)
                    ))
                } else {
                    Outcome::pass(format!("确认进程「{name}」没在运行"))
                }
            } else if want_running {
                Outcome::fail(format!("进程「{name}」没有在运行（一个都没匹配到）"))
            } else {
                Outcome::fail(format!(
                    "期望进程「{name}」不在运行，但找到 {} 个：{}",
                    hits.len(),
                    summarize_hits(&hits)
                ))
            }
        }
    }
}

fn summarize_hits(hits: &[(u32, String)]) -> String {
    hits.iter()
        .take(3)
        .map(|(pid, exe)| format!("{exe}(pid {pid})"))
        .collect::<Vec<_>>()
        .join("、")
}

fn check_contains(p: &std::path::Path, path: &str, needle: &str) -> Outcome {
    match std::fs::read_to_string(p) {
        Ok(text) if text.contains(needle) => {
            Outcome::pass(format!("内容包含 {:?}", show_invisible(needle)))
        }
        Ok(text) => Outcome::fail(format!(
            "内容不包含 {:?}；实际内容：{:?}",
            show_invisible(needle),
            show_invisible(&text)
        )),
        Err(e) => Outcome::fail(format!("读文件失败（{path}）：{e}")),
    }
}

fn check_window(raw_pattern: &str, want_present: bool) -> Outcome {
    let pattern = match crate::pattern::WindowPattern::parse(raw_pattern) {
        Ok(p) => p,
        Err(e) => return Outcome::fail(e),
    };

    // 复用与执行器完全相同的匹配实现，保证"期望说的"和"执行看到的"是一回事
    let hits = win::find_windows(raw_pattern);
    let present = !hits.is_empty();

    if want_present == present {
        if want_present {
            let mut names: Vec<String> = hits.iter().take(3).map(|(_, t)| t.clone()).collect();
            if names.is_empty() {
                names.push("(无标题)".into());
            }
            Outcome::pass(format!(
                "匹配{}：{} 个，例如 {:?}",
                pattern.describe(),
                hits.len(),
                names
            ))
        } else {
            Outcome::pass(format!("确认没有匹配{}的窗口", pattern.describe()))
        }
    } else if want_present {
        Outcome::fail(format!("期望有匹配{}的窗口，但一个也没有", pattern.describe()))
    } else {
        let names: Vec<String> = hits.iter().take(3).map(|(_, t)| t.clone()).collect();
        Outcome::fail(format!(
            "期望没有匹配{}的窗口，但有 {} 个：{:?}",
            pattern.describe(),
            hits.len(),
            names
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir() -> std::path::PathBuf {
        // 不用 TEMP：那里的内容可能被外部清理或重定向
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target-test-tmp");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(name: &str, bytes: &[u8]) -> String {
        let p = tmp_dir().join(name);
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().to_string()
    }

    #[test]
    fn exact_match_passes() {
        let p = write("exact.txt", b"Hello World\r\n");
        let o = check(&Expect::File {
            path: p,
            exists: Some(true),
            equals: Some("Hello World\r\n".into()),
            contains: None,
        });
        assert!(o.ok, "{}", o.detail);
    }

    #[test]
    fn trailing_space_is_caught_and_shown() {
        // 这就是真实踩到的坑：记事本里一模一样
        let p = write("trailing.txt", b"Hello World \r\n");
        let o = check(&Expect::File {
            path: p,
            exists: None,
            equals: Some("Hello World\r\n".into()),
            contains: None,
        });
        assert!(!o.ok, "末尾多一个空格必须判失败");
        assert!(o.detail.contains('␠'), "报错要把空格显形：{}", o.detail);
        assert!(o.detail.contains("14"), "要给出实际字节数：{}", o.detail);
    }

    #[test]
    fn crlf_vs_lf_is_caught() {
        let p = write("lf.txt", b"Hello World\n");
        let o = check(&Expect::File {
            path: p,
            exists: None,
            equals: Some("Hello World\r\n".into()),
            contains: None,
        });
        assert!(!o.ok);
        assert!(
            o.detail.contains("第 12 个字节"),
            "差异位置应指到 CR 那一位（1 起算）：{}",
            o.detail
        );
    }

    #[test]
    fn missing_file_fails_with_path() {
        let p = tmp_dir().join("definitely-missing.txt");
        let o = check(&Expect::File {
            path: p.to_string_lossy().to_string(),
            exists: None,
            equals: Some("x".into()),
            contains: None,
        });
        assert!(!o.ok);
        assert!(o.detail.contains("不存在"));
    }

    #[test]
    fn exists_false_passes_when_absent() {
        let p = tmp_dir().join("also-missing.txt");
        let o = check(&Expect::File {
            path: p.to_string_lossy().to_string(),
            exists: Some(false),
            equals: None,
            contains: None,
        });
        assert!(o.ok, "{}", o.detail);
    }

    #[test]
    fn contains_works() {
        let p = write("contains.txt", b"abc XYZ def");
        let ok = check(&Expect::File {
            path: p.clone(),
            exists: None,
            equals: None,
            contains: Some("XYZ".into()),
        });
        assert!(ok.ok, "{}", ok.detail);

        let bad = check(&Expect::File {
            path: p,
            exists: None,
            equals: None,
            contains: Some("nope".into()),
        });
        assert!(!bad.ok);
    }

    #[test]
    fn show_invisible_reveals_whitespace() {
        assert_eq!(show_invisible("a b\t\r\n"), "a␠b⇥␍␊");
    }

    #[test]
    fn judge_text_exact_and_contains() {
        let ok = judge_text("剪贴板内容", Some("abc"), None, "abc");
        assert!(ok.ok, "{}", ok.detail);
        assert!(ok.detail.contains("精确匹配"), "{}", ok.detail);

        let bad = judge_text("剪贴板内容", Some("abc"), None, "abc ");
        assert!(!bad.ok);
        assert!(bad.detail.contains('␠'), "末尾空格要显形：{}", bad.detail);
        assert!(bad.detail.contains("第 4 个字节"), "差异位置：{}", bad.detail);

        let c = judge_text("剪贴板内容", None, Some("bc"), "abcd");
        assert!(c.ok, "{}", c.detail);
        let c2 = judge_text("剪贴板内容", None, Some("zz"), "abcd");
        assert!(!c2.ok, "{}", c2.detail);

        // 什么条件都没给 = 只要求"有文本"
        let any = judge_text("剪贴板内容", None, None, "有东西");
        assert!(any.ok, "{}", any.detail);
    }

    /// 剪贴板断言**端到端**：写 → 读 → 判。
    ///
    /// 全程只有这**一条**测试，且开头先拿 `test_lock()`：
    /// 剪贴板是全局唯一资源，`cargo test` 默认多线程，多条测试同时"写→读"
    /// 会互相踩——表现为**单独跑都过、一起跑随机红**，是最难查的一类失败。
    #[test]
    fn clipboard_expect_end_to_end() {
        let _guard = crate::input::clipboard::test_lock();
        let backup = crate::input::clipboard::get_text();

        let sample = "taiben-expect-剪贴板-123";
        crate::input::clipboard::set_text(sample).expect("写剪贴板");

        let exact = check(&Expect::Clipboard {
            equals: Some(sample.into()),
            contains: None,
        });
        let wrong = check(&Expect::Clipboard {
            equals: Some("错误内容".into()),
            contains: None,
        });
        let contains = check(&Expect::Clipboard {
            equals: None,
            contains: Some("剪贴板".into()),
        });

        // 先还原，再断言：断言失败也不会把测试内容留在用户剪贴板里
        match backup {
            Some(prev) => {
                let _ = crate::input::clipboard::set_text(&prev);
            }
            None => {
                let _ = crate::input::clipboard::clear();
            }
        }

        assert!(exact.ok, "{}", exact.detail);
        assert!(!wrong.ok, "错误内容必须判失败：{}", wrong.detail);
        assert!(contains.ok, "{}", contains.detail);
    }

    #[test]
    fn compare_exact_reports_length_and_position() {
        // 共用比较函数必须给出"差在第几个字节"，否则报错没法定位
        let o = compare_exact("内容", "abc", "abcd");
        assert!(!o.ok);
        assert!(o.detail.contains("期望 3 字节"), "{}", o.detail);
        assert!(o.detail.contains("实际 4 字节"), "{}", o.detail);
        assert!(o.detail.contains("第 4 个字节"), "{}", o.detail);
    }

    /// 空剪贴板必须报「没有文本」，**不能**报成「内容不匹配」。
    ///
    /// 两者的排查方向完全不同：前者是"还没复制"，后者是"复制错了"。
    #[test]
    fn empty_clipboard_is_reported_as_no_text() {
        let _guard = crate::input::clipboard::test_lock();
        let backup = crate::input::clipboard::get_text();

        // 剪贴板是全局资源：清空之后、读回之前，别的程序可能往里面写了东西
        // （实测约 1/4 概率）。那不是被测代码的问题，所以重试；
        // 连续几次都读不到"没有文本"，才说明真的有问题。
        let mut last_detail = String::new();
        let mut got_no_text = false;
        for _ in 0..3 {
            crate::input::clipboard::clear().expect("清空剪贴板");
            let o = check(&Expect::Clipboard {
                equals: Some("任意".into()),
                contains: None,
            });
            last_detail = o.detail;
            if !o.ok && last_detail.contains("没有文本") {
                got_no_text = true;
                break;
            }
        }

        if let Some(prev) = backup {
            let _ = crate::input::clipboard::set_text(&prev);
        }

        assert!(got_no_text, "连续 3 次都没读到「没有文本」：{}", last_detail);
    }

    #[test]
    fn process_expect_uses_a_real_snapshot() {
        let exe = std::env::current_exe().expect("拿不到自己的路径");
        let own = exe.file_name().unwrap().to_string_lossy().to_string();

        let running = check(&Expect::Process {
            name: own.clone(),
            running: None,
        });
        assert!(running.ok, "自己这个进程一定在跑：{}", running.detail);
        assert!(running.detail.contains("在运行"), "{}", running.detail);

        let missing = check(&Expect::Process {
            name: "taiben-no-such-proc-xyz.exe".into(),
            running: Some(true),
        });
        assert!(!missing.ok, "{}", missing.detail);
        assert!(missing.detail.contains("没有在运行"), "{}", missing.detail);

        let absent = check(&Expect::Process {
            name: "taiben-no-such-proc-xyz.exe".into(),
            running: Some(false),
        });
        assert!(absent.ok, "{}", absent.detail);

        let but_its_running = check(&Expect::Process {
            name: own,
            running: Some(false),
        });
        assert!(!but_its_running.ok, "自己明明在跑：{}", but_its_running.detail);
    }
}
