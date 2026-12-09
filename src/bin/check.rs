//! check —— 断言一件事是否成立。
//!
//! 它只做一件事：**把"验"从流程里拆出来，变成任何脚本都能调用的一条命令**。
//!
//! ```text
//! check file <路径> [--exists|--absent] [--equals <文本>|--contains <文本>]
//! check clipboard [--equals <文本>|--contains <文本>]
//! check process <exe名> [--running true|false]
//! check window <匹配> [--present true|false]
//! check foreground <匹配>
//! check shell <程序> [参数...] [--exit-code N] [--stdout-contains <文本>]
//! ```
//!
//! 退出码：`0` 成立；`1` 不成立；`2` 用法错误。
//! 输出一行 `✅`/`❌`；不成立时带上具体差异（例如"第 12 个字节不对"）。

use std::process::ExitCode;
use taiben::expect::check;
use taiben::flow::Expect;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("  ❌ {e}");
            ExitCode::from(2)
        }
    }
}

fn usage() {
    println!("check —— 断言一件事是否成立（成立退出码 0，不成立 1，用法错 2）");
    println!();
    println!("用法:");
    println!("  check file <路径> [--exists|--absent] [--equals <文本>|--contains <文本>|--empty]");
    println!("  check clipboard [--empty|--equals <文本>|--contains <文本>]");
    println!("  check process <exe名> [--running true|false]");
    println!("  check window <匹配> [--present true|false]");
    println!("  check foreground <匹配>");
    println!("  check shell <程序> [参数...] [--exit-code N] [--stdout-contains <文本>]");
    println!();
    println!("  file / clipboard 的 --equals 是按字节精确比较，不做 trim。");
    println!("  文件/剪贴板为空用 --empty（PowerShell 传不了空字符串参数）。");
    println!();
    println!("  PowerShell 里要用退出码判断：check ...; if ($LASTEXITCODE -eq 0) {{ ... }}");
    println!("  不要写 if (check ...) —— 那判的是输出，不是退出码。");
    println!("  check shell 会直接执行你给的命令（和你自己敲一样），没有二次确认。");
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let Some(cmd) = args.first() else {
        usage();
        return Ok(ExitCode::SUCCESS);
    };
    if cmd == "--help" || cmd == "-h" {
        usage();
        return Ok(ExitCode::SUCCESS);
    }

    let expect = parse(args)?;
    let outcome = check(&expect);
    // 失败时 detail 可能带上整份文件内容（比对断言就是这么设计的）。
    // 在命令行里**必须截断**：否则一次断言失败会把 12 KB 内容倒进终端，
    // 既吵，也可能把文件内容漏进脚本日志。
    let detail = truncate(&outcome.detail, 300);
    if outcome.ok {
        println!("✅ {detail}");
        Ok(ExitCode::SUCCESS)
    } else {
        println!("❌ {detail}");
        Ok(ExitCode::FAILURE)
    }
}

/// 截断长文本，但**保住结尾**——"第一个差异在第几个字节"通常写在最后一行，
/// 简单砍尾部会把它砍掉（实测踩过）。
fn truncate(s: &str, max_chars: usize) -> String {
    const PER_LINE: usize = 160;
    let mut lines: Vec<String> = Vec::new();
    for line in s.lines() {
        let n = line.chars().count();
        if n > PER_LINE {
            let head: String = line.chars().take(PER_LINE).collect();
            lines.push(format!("{head}…（本行共 {n} 字符）"));
        } else {
            lines.push(line.to_string());
        }
    }
    let joined = lines.join("\n");
    let total = joined.chars().count();
    if total <= max_chars {
        return joined;
    }
    let keep_head = max_chars.saturating_sub(120);
    let head: String = joined.chars().take(keep_head).collect();
    let tail: String = joined.chars().skip(total - 100).collect();
    format!("{head}\n…（中间省略，共 {total} 字符）…\n{tail}")
}
/// 取 `--name <值>`。
fn value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(|s| s.as_str())
}

/// 取布尔值：`--running true|false`。
fn bool_value(args: &[String], name: &str) -> Result<Option<bool>, String> {
    match value(args, name) {
        None => Ok(None),
        Some("true") | Some("1") | Some("yes") => Ok(Some(true)),
        Some("false") | Some("0") | Some("no") => Ok(Some(false)),
        Some(other) => Err(format!("{name} 需要一个布尔值（true/false），收到 {other:?}")),
    }
}

/// 位置参数（跳过 flag 及其值）。
fn positional(args: &[String]) -> Vec<&str> {
    let takes_value = [
        "--equals",
        "--contains",
        "--running",
        "--present",
        "--exit-code",
        "--stdout-contains",
    ];
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if takes_value.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        out.push(a);
        i += 1;
    }
    out
}

fn exclusive(
    a: Option<String>,
    b: Option<String>,
    flags: &str,
) -> Result<(Option<String>, Option<String>), String> {
    if a.is_some() && b.is_some() {
        return Err(format!("{flags} 只能选一个"));
    }
    Ok((a, b))
}
/// 每个"要带值"的 flag，都必须真的带一个值。
///
/// 为什么单独查：PowerShell 在调用外部程序时**会丢掉空字符串参数**
/// （`--equals ""` 到程序里只剩 `--equals`）。不查的话，断言会静默退化成
/// "只检查文件存在"——比报错危险得多。
fn check_dangling(args: &[String]) -> Result<(), String> {
    const NEEDS_VALUE: &[&str] = &[
        "--equals",
        "--contains",
        "--running",
        "--present",
        "--exit-code",
        "--stdout-contains",
    ];
    for (i, a) in args.iter().enumerate() {
        if NEEDS_VALUE.contains(&a.as_str()) {
            match args.get(i + 1) {
                None => return Err(format!("{a} 后面缺少值")),
                Some(v) if v.starts_with("--") => {
                    return Err(format!("{a} 后面缺少值（下一个是 {v}）"))
                }
                Some(_) => {}
            }
        }
    }
    Ok(())
}

/// 把命令行变成 `Expect`。**纯函数**，所以能单测。
fn parse(args: &[String]) -> Result<Expect, String> {
    let cmd = args[0].as_str();
    let rest = &args[1..];
    check_dangling(rest)?;
    let pos = positional(rest);

    match cmd {
        "file" => {
            let path = pos.first().ok_or("file 需要一个路径")?;
            let exists = if rest.iter().any(|a| a == "--absent") {
                Some(false)
            } else if rest.iter().any(|a| a == "--exists") {
                Some(true)
            } else {
                None
            };
            let (mut equals, contains) = exclusive(
                value(rest, "--equals").map(|s| s.to_string()),
                value(rest, "--contains").map(|s| s.to_string()),
                "--equals 与 --contains",
            )?;
            // PowerShell 传不了空字符串参数（会被吞掉），所以"要求内容为空"用开关表达
            if rest.iter().any(|a| a == "--empty") {
                if equals.is_some() || contains.is_some() {
                    return Err("--empty 不能和 --equals/--contains 一起用".into());
                }
                equals = Some(String::new());
            }
            Ok(Expect::File { path: (*path).to_string(), exists, equals, contains })
        }
        "clipboard" => {
            let (mut equals, contains) = exclusive(
                value(rest, "--equals").map(|s| s.to_string()),
                value(rest, "--contains").map(|s| s.to_string()),
                "--equals 与 --contains",
            )?;
            if rest.iter().any(|a| a == "--empty") {
                if equals.is_some() || contains.is_some() {
                    return Err("--empty 不能和 --equals/--contains 一起用".into());
                }
                equals = Some(String::new());
            }
            Ok(Expect::Clipboard { equals, contains })
        }
        "process" => {
            let name = pos.first().ok_or("process 需要一个 exe 名")?;
            let running = bool_value(rest, "--running")?;
            Ok(Expect::Process { name: (*name).to_string(), running })
        }
        "window" => {
            let pattern = pos.first().ok_or("window 需要一个匹配模式")?;
            let present = bool_value(rest, "--present")?;
            Ok(Expect::Window { pattern: (*pattern).to_string(), present })
        }
        "foreground" => {
            let pattern = pos.first().ok_or("foreground 需要一个匹配模式")?;
            Ok(Expect::Foreground { pattern: (*pattern).to_string() })
        }
        "shell" => {
            let program = pos.first().ok_or("shell 需要一个程序")?;
            // 程序后面的、不属于 flag 的，都算参数
            let mut shell_args: Vec<String> = Vec::new();
            let mut i = 0;
            let mut seen_program = false;
            while i < rest.len() {
                let a = rest[i].as_str();
                if a == "--exit-code" || a == "--stdout-contains" {
                    i += 2;
                    continue;
                }
                if a.starts_with("--") {
                    i += 1;
                    continue;
                }
                if seen_program {
                    shell_args.push(a.to_string());
                } else {
                    seen_program = true;
                }
                i += 1;
            }
            let exit_code = match value(rest, "--exit-code") {
                None => None,
                Some(s) => Some(
                    s.parse::<i32>()
                        .map_err(|_| format!("--exit-code 需要一个整数，收到 {s:?}"))?,
                ),
            };
            Ok(Expect::Shell {
                program: (*program).to_string(),
                args: shell_args,
                exit_code,
                stdout_contains: value(rest, "--stdout-contains").map(|s| s.to_string()),
                stdout_equals: None,
                timeout_ms: None,
                cwd: None,
            })
        }
        other => Err(format!("不认识的子命令 {other:?}（看 --help）")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_file_equals() {
        let e = parse(&v(&["file", "a.txt", "--equals", "hello"])).unwrap();
        match e {
            Expect::File { path, exists, equals, contains } => {
                assert_eq!(path, "a.txt");
                assert_eq!(exists, None);
                assert_eq!(equals.as_deref(), Some("hello"));
                assert!(contains.is_none());
            }
            other => panic!("应是 File：{other:?}"),
        }
    }

    #[test]
    fn parse_file_absent() {
        let e = parse(&v(&["file", "a.txt", "--absent"])).unwrap();
        match e {
            Expect::File { exists, .. } => assert_eq!(exists, Some(false)),
            other => panic!("应是 File：{other:?}"),
        }
    }

    #[test]
    fn parse_process_running_false() {
        let e = parse(&v(&["process", "notepad.exe", "--running", "false"])).unwrap();
        match e {
            Expect::Process { name, running } => {
                assert_eq!(name, "notepad.exe");
                assert_eq!(running, Some(false));
            }
            other => panic!("应是 Process：{other:?}"),
        }
    }

    #[test]
    fn parse_shell_keeps_args() {
        let e = parse(&v(&["shell", "cmd.exe", "/c", "echo", "hi", "--exit-code", "0"])).unwrap();
        match e {
            Expect::Shell { program, args, exit_code, .. } => {
                assert_eq!(program, "cmd.exe");
                assert_eq!(args, vec!["/c", "echo", "hi"]);
                assert_eq!(exit_code, Some(0));
            }
            other => panic!("应是 Shell：{other:?}"),
        }
    }

    #[test]
    fn parse_rejects_both_equals_and_contains() {
        let e = parse(&v(&["clipboard", "--equals", "a", "--contains", "b"]));
        assert!(e.is_err());
    }

    #[test]
    fn truncate_keeps_short_text() {
        assert_eq!(truncate("短", 300), "短");
    }

    #[test]
    fn truncate_keeps_the_last_line() {
        // 真实形态：内容很长，关键结论在最后一行
        let s = format!("实际 12499 字节：\"{}\"\n第一个差异在第 12 个字节", "x".repeat(5000));
        let out = truncate(&s, 300);
        assert!(out.contains("第一个差异在第 12 个字节"), "尾行被砍了：{out}");
        assert!(out.chars().count() < 400);
    }

    #[test]
    fn truncate_cuts_a_single_long_line() {
        let out = truncate(&"一".repeat(1000), 300);
        assert!(out.contains("本行共 1000 字符"));
    }

    #[test]
    fn dangling_flag_is_an_error() {
        // PowerShell 会吞掉空字符串参数，到程序里只剩 --equals
        assert!(parse(&v(&["file", "a.txt", "--equals"])).is_err());
    }

    #[test]
    fn flag_followed_by_flag_is_an_error() {
        assert!(parse(&v(&["file", "a.txt", "--equals", "--contains"])).is_err());
    }

    #[test]
    fn parse_rejects_unknown_command() {
        assert!(parse(&v(&["nope"])) .is_err());
    }
}
