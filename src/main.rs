//! 台本 CLI：`probe` / `validate` / `run`。
//!
//! 三个子命令对应三种用途：
//!
//! | 命令 | 回答什么问题 |
//! |---|---|
//! | `probe` | 现在的前台/匹配/输入环境是什么？（**不开流程也能查**） |
//! | `validate` | 这份流程文件写得对吗？（不执行，先查错） |
//! | `run` | 跑一遍，并**验证期望** |
//!
//! `probe` 是台本有意保留的"可测入口"：不需要 GUI、不需要跑流程，
//! 就能看清引擎眼里的世界。

use std::process::ExitCode;

use taiben::compose;
use taiben::explain;
use taiben::env::InputEnv;
use taiben::input::win;
use taiben::pattern::WindowPattern;
use taiben::runner::{self, RunOptions, RunReport};

const USAGE: &str = "\
台本（taiben）：声明式动作编排引擎

用法:
  taiben probe [--match <模式>]     看当前前台 / 匹配到的窗口 / 输入环境
  taiben shot [--window <模式>] [--out <路径>] [--scale <比例>]
                                    截图（全屏，或只截匹配到的那个窗口）
  taiben explain <流程文件>         把展开后的真实动作摆出来（不执行）
  taiben validate <流程文件>        只解析与校验，不执行
  taiben run <流程文件> [--dry-run] [--json] [--from <步号>]

选项:
  --match <模式>   额外按模式列出匹配窗口（支持 A|B 多候选）
  --dry-run        执行到「探测完环境」为止，不真的注入
  --json           以 JSON 输出结果（便于脚本处理）
  --from <步号>    run 专用：从第 N 步开始跑（1 起算），前面的步骤标记「跳过」不执行。
                   调试长流程时改第 8 步不必重跑前 7 步。
  --window <模式>  shot 专用：只截匹配到的窗口（被遮挡也能截），不传则截全屏
  --out <路径>     shot 专用：输出 PNG 路径，默认写到临时目录
  --scale <比例>   shot 专用：缩小比例（0<比例<=1），减小图片体积

explain 与 validate 的区别：
  validate 回答「文件写错了没有」；explain 回答「这份流程到底会做什么」——
  它会把 use 引用的子流程展开，逐条列出每步的来源、前置、动作、期望。
  跑之前先看一眼，就知道它安不安全。

shot 的边界：
  它扩展的是「看的人」的判断范围，不是流程的自动验证。
  「界面上显示保存成功」没有客观判据，写不进 expect——只能看了说「有」。
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    match args[0].as_str() {
        "probe" => cmd_probe(&args[1..]),
        "shot" => cmd_shot(&args[1..]),
        "explain" => cmd_explain(&args[1..]),
        "validate" => cmd_validate(&args[1..]),
        "run" => cmd_run(&args[1..]),
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知子命令：{other}\n");
            print!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

/// `probe`：看清引擎眼里的世界。
fn cmd_probe(args: &[String]) -> ExitCode {
    let fg = win::foreground();
    if fg.hwnd == 0 {
        eprintln!("拿不到前台窗口");
        return ExitCode::FAILURE;
    }

    let env = InputEnv::probe(fg.hwnd);
    println!("前台窗口：");
    println!("  {}", env.describe());
    println!("  输入法会改写按键：{}", if env.rewrites_keystrokes() { "会" } else { "不会" });
    if env.is_self {
        println!("  ⚠ 这是本程序自己的窗口");
    }

    // --match
    if let Some(pos) = args.iter().position(|a| a == "--match") {
        let Some(raw) = args.get(pos + 1) else {
            eprintln!("--match 后面要跟模式");
            return ExitCode::FAILURE;
        };
        match WindowPattern::parse(raw) {
            Ok(p) => {
                println!("\n匹配{} 的窗口：", p.describe());
                let hits = win::find_windows(raw);
                if hits.is_empty() {
                    println!("  （0 个）");
                } else {
                    for (hwnd, title) in &hits {
                        let class = win::window_class(*hwnd as isize);
                        println!("  hwnd={hwnd:<10} class={class:<32} title={title:?}");
                    }
                }
                println!("  判定：{}", if hits.is_empty() { "现在等不到" } else { "现在能匹配到" });
            }
            Err(e) => {
                eprintln!("模式非法：{e}");
                return ExitCode::FAILURE;
            }
        }
    }

    println!("\n当前可见窗口（类名 | 标题，前 12 个）：");
    for s in win::visible_windows_sample(12) {
        println!("  {s}");
    }
    ExitCode::SUCCESS
}

/// 取 `--name 值` 的值。
fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(|s| s.as_str())
}

/// `shot`：截图。
///
/// 存在的理由：引擎判断"做对没有"只能靠硬指标（字节、退出码、窗口/进程是否存在）。
/// 界面上"那个提示出现了没有"这类事，引擎完全瞎。截图补的是这一半。
///
/// 但它**只产图，不做断言**——"保存成功"没有客观判据，写不进 `expect`。
fn cmd_shot(args: &[String]) -> ExitCode {
    let scale = match arg_value(args, "--scale") {
        None => 1.0,
        Some(s) => match s.parse::<f64>() {
            Ok(v) => v,
            Err(_) => {
                eprintln!("--scale 需要一个数字（例如 0.5）");
                return ExitCode::FAILURE;
            }
        },
    };

    let (bmp, note) = match arg_value(args, "--window") {
        Some(raw) => {
            let pattern = match WindowPattern::parse(raw) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            let hits = win::find_windows(raw);
            let Some((hwnd, title)) = hits.into_iter().next() else {
                eprintln!("没有找到匹配{}的窗口", pattern.describe());
                return ExitCode::FAILURE;
            };
            match taiben::shot::capture_window(hwnd) {
                Ok((b, fallback)) => (b, Some((format!("{title}（hwnd={hwnd}）"), fallback))),
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            }
        }
        None => match taiben::shot::capture_screen() {
            Ok(b) => (b, None),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        },
    };

    let out = arg_value(args, "--out").map(std::path::PathBuf::from).unwrap_or_else(|| {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("taiben-shot-{stamp}.png"))
    });

    let scaled = bmp.scale(scale);
    if let Err(e) = scaled.save_png(&out) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }

    let bytes = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    println!("已保存：{}", out.display());
    println!(
        "  尺寸：{}x{}（原始 {}x{}）",
        scaled.width, scaled.height, bmp.width, bmp.height
    );
    println!("  大小：{:.0} KB", bytes as f64 / 1024.0);
    if let Some((name, fallback)) = note {
        println!("  窗口：{name}");
        if fallback {
            println!("  ⚠ 走的是屏幕矩形回退：只截到了当前可见的部分，窗口被遮挡时内容会不对");
        }
    }
    ExitCode::SUCCESS
}

/// `explain`：把展开后的真实动作摆出来。
///
/// 存在的理由：`use` 让动作跑到别的文件里，光看主流程文件**看不出它到底做什么**。
/// 与其禁止跳目录（会砍掉复用价值），不如让展开结果一眼可见。
fn cmd_explain(args: &[String]) -> ExitCode {
    let Some(path) = args.first().filter(|a| !a.starts_with("--")) else {
        eprintln!("explain 需要一个流程文件路径");
        return ExitCode::FAILURE;
    };
    let as_json = args.iter().any(|a| a == "--json");

    // 用 compose::load：子流程在这一步就被读入并展开
    let flow = match taiben::compose::load(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    if as_json {
        println!("{}", taiben::explain::render_json(&flow));
    } else {
        print!("{}", taiben::explain::render(&flow));
    }

    // 结构有问题时仍然把计划摆出来（审阅者需要看到全貌），但退出码表示"有问题"
    let issues = flow.validate();
    if issues.is_empty() {
        ExitCode::SUCCESS
    } else {
        if !as_json {
            println!("\n❌ 另有 {} 个结构问题：", issues.len());
            for i in issues {
                println!("   · {i}");
            }
        }
        ExitCode::FAILURE
    }
}

/// `validate`：只查错，不执行。
fn cmd_validate(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("validate 需要一个流程文件路径");
        return ExitCode::FAILURE;
    };
    // 走 compose::load：use 引用的子流程也在这一步被读入、解析、校验。
    // 也就是说 `validate` 查的是**整棵树**，不是主文件那一层。
    let flow = match compose::load(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    println!("✅ 校验通过：{} 步", flow.steps.len());
    let composed = flow.steps.iter().filter(|s| s.origin.is_some()).count();
    if composed > 0 {
        println!("   其中 {composed} 步来自子流程（use）");
    }
    let no_expect = flow.steps_without_expect();
    if no_expect > 0 {
        println!("   ⚠ 有 {no_expect} 步没有期望——这些步骤只能靠人看结果");
    }
    ExitCode::SUCCESS
}

/// `run`：执行并验证。
fn cmd_run(args: &[String]) -> ExitCode {
    let Some(path) = args.first().filter(|a| !a.starts_with("--")) else {
        eprintln!("run 需要一个流程文件路径");
        return ExitCode::FAILURE;
    };
    // 不认识的选项必须报错。
    // 教训：`--dryrun`（拼错）会被静默忽略，于是"以为试运行"变成了**真跑**。
    const RUN_FLAGS: &[&str] = &["--dry-run", "--json", "--from"];
    let unknown: Vec<&str> = args
        .iter()
        .skip(1)
        .map(|s| s.as_str())
        .filter(|a| a.starts_with("--") && !RUN_FLAGS.contains(a))
        .collect();
    if !unknown.is_empty() {
        eprintln!("不认识的选项：{}（run 支持 --dry-run / --json / --from）", unknown.join(" "));
        return ExitCode::FAILURE;
    }

    let dry_run = args.iter().any(|a| a == "--dry-run");
    let as_json = args.iter().any(|a| a == "--json");
    // --from 后面必须真的有值（否则会静默当成"没写"）
    if args.iter().any(|a| a == "--from") && arg_value(args, "--from").is_none() {
        eprintln!("--from 后面缺少步号");
        return ExitCode::FAILURE;
    }
    let from = match arg_value(args, "--from") {
        None => None,
        Some(s) => match s.parse::<usize>() {
            Ok(n) if n >= 1 => Some(n),
            Ok(_) => {
                eprintln!("--from 从 1 起算，不能是 0");
                return ExitCode::FAILURE;
            }
            Err(_) => {
                eprintln!("--from 需要一个步号（从 1 起算）");
                return ExitCode::FAILURE;
            }
        },
    };

    // 展开 use：执行器只认平铺的步骤（组合是加载期的事，不是运行期的事）
    let flow = match compose::load(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    // 跑之前把**将要执行的每一步**摆出来。
    //
    // 这里刻意不做"危不危险"的分类：词表永远不全，而分类会给人虚假的安全感。
    // 真正有效的是**把命令原文和执行落点摆到眼前**——人能一眼看懂 `del /q`，
    // 比我猜十次可靠。所以：不拦，但一定显示。
    // 计划既是给人看的，也是给脚本看的：--json 时必须进 JSON，
    // 否则"只收 stdout"的调用方根本看不到披露。
    let plan_lines: Vec<String> = {
        let start = from.unwrap_or(1).max(1);
        let mut out: Vec<String> = Vec::new();
        for (i, step) in flow.steps.iter().enumerate() {
            let n = i + 1;
            if n < start {
                continue;
            }
            out.push(format!("[{n}] {}", explain::describe_action_full(&step.action)));
            // pre / expect 里也可能执行程序，同样要摊开
            for c in explain::hidden_commands(step) {
                out.push(format!("    └ {c}"));
            }
        }
        out
    };
    if !as_json && !plan_lines.is_empty() {
        println!(
            "📋 将要执行 {} 步{}：",
            plan_lines.iter().filter(|l| l.starts_with('[')).count(),
            if dry_run { "（试运行：不注入、不判期望）" } else { "" }
        );
        for l in &plan_lines {
            println!("     {}", escape_control(l));
        }
    }

    if !as_json {
        let composed = flow.steps.iter().filter(|s| s.origin.is_some()).count();
        println!(
            "▶ 开始执行「{}」（{} 步{}{}）",
            if flow.name.is_empty() { path } else { &flow.name },
            flow.steps.len(),
            if composed > 0 {
                format!("，其中 {composed} 步来自子流程")
            } else {
                String::new()
            },
            if dry_run { "，试运行：不注入、不判期望" } else { "" }
        );
        if let Some(n) = from {
            println!("          （从第 {n} 步开始，前面 {0} 步不执行）", n - 1);
        }
    }

    let report = runner::run(&flow, &RunOptions { dry_run, from });

    if as_json {
        print_json(&report, &plan_lines);
    } else {
        print_human(&report);
    }

    if report.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn print_human(report: &RunReport) {
    // 跑之前就失败（例如 --from 越界）：没有步骤报告可打
    if let Some(err) = &report.error {
        println!("❌ {err}");
        return;
    }

    for s in &report.steps {
        let mark = if s.skipped {
            "· 跳过（未执行）".to_string()
        } else if let Some(err) = &s.error {
            format!("❌ {err}")
        } else if s.expect_skipped {
            // 不用 ✅ 也不用 ❌：这次执行**没有**验证它
            "· 未验证（试运行）".to_string()
        } else if let Some(o) = &s.expect {
            if o.ok {
                format!("✅ {}", o.detail)
            } else {
                format!("❌ 期望不成立：{}", o.detail)
            }
        } else {
            "· （无期望）".to_string()
        };

        println!(
            "\n  [{:>2}] {}{}{}",
            s.index + 1,
            match &s.origin {
                // 展开后步骤号已经不是原来那份文件的编号，来源必须显式标出来
                Some(o) => format!("［{o}］"),
                None => String::new(),
            },
            if s.note.is_empty() { String::new() } else { format!("{} — ", s.note) },
            s.pre
        );
        if let Some(env) = &s.env {
            println!("       目标：{}", env.describe());
        }
        if let Some(d) = s.delivery {
            println!("       交付方式：{}", d.name());
        }
        println!("       {mark}   ({} ms)", s.elapsed_ms);
        // 失败那一刻的现场：这一行是排查的入口，别省
        if let Some(snap) = &s.env_at_failure {
            println!("       ⤷ {snap}");
        }
    }

    println!(
        "\n{} 共 {} 步，耗时 {} ms",
        if report.ok { "✅ 通过" } else { "❌ 失败" },
        report.steps.len(),
        report.elapsed_ms
    );
    if report.failed() > 0 || report.expect_failed() > 0 {
        println!(
            "   失败 {} 步，期望不成立 {} 步",
            report.failed(),
            report.expect_failed()
        );
    }
    // 试运行的总结必须点明"这不算通过"，否则 ok 会被读成"期望都成立了"
    if report.expect_skipped() > 0 {
        println!(
            "   试运行：{} 条期望未验证（**不代表通过**；要验证请去掉 --dry-run）",
            report.expect_skipped()
        );
    }
}

/// 把控制字符变成可见转义。
///
/// 为什么必须做：命令原文里可以藏 ESC / 换行 / 回车。
/// 直接打印的话，一条命令就能**伪造出额外的计划行**，或者用终端控制序列改写屏幕内容。
fn escape_control(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
/// 把字符串安全地变成 JSON 字符串字面量。
///
/// 不能用 Rust 的 `{:?}`：它会把控制字符写成 `\u{1b}`，那不是合法 JSON
/// （JSON 要求 `\u001b`）。一份带控制字符的 note/error 就能让整份输出解析失败。
fn jstr(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}
fn print_json(report: &RunReport, plan: &[String]) {
    // 手写而不是 derive：输出字段是给人和脚本看的稳定契约，改动要显式
    let mut out = String::new();
    out.push_str("{\n");
    // 「将要执行」的计划：脚本只收 stdout，所以必须进 JSON，不能只走 stderr
    out.push_str("  \"plan\": [\n");
    for (i, line) in plan.iter().enumerate() {
        let comma = if i + 1 < plan.len() { "," } else { "" };
        // 必须用 JSON 自己的转义：Rust Debug 会输出 \u{1b}，那不是合法 JSON
        let quoted = serde_json::to_string(line).unwrap_or_else(|_| "\"\"".to_string());
        out.push_str(&format!("    {quoted}{comma}\n"));
    }
    out.push_str("  ],\n");
    out.push_str(&format!("  \"ok\": {},\n", report.ok));
    out.push_str(&format!("  \"flowName\": {},\n", jstr(&report.flow_name)));
    out.push_str(&format!("  \"elapsedMs\": {},\n", report.elapsed_ms));
    out.push_str(&format!("  \"expectSkippedCount\": {},\n", report.expect_skipped()));
    out.push_str(&format!("  \"skippedCount\": {},\n", report.steps.iter().filter(|s| s.skipped).count()));
    out.push_str(&format!(
        "  \"error\": {},\n",
        report
            .error
            .as_ref()
            .map(|e| jstr(e))
            .unwrap_or_else(|| "null".into())
    ));
    out.push_str("  \"steps\": [\n");
    for (i, s) in report.steps.iter().enumerate() {
        out.push_str("    {");
        out.push_str(&format!("\"index\": {},", s.index));
        out.push_str(&format!("\"note\": {},", jstr(&s.note)));
        out.push_str(&format!(
            "\"origin\": {},",
            s.origin
                .as_ref()
                .map(|o| jstr(o))
                .unwrap_or_else(|| "null".into())
        ));
        out.push_str(&format!("\"pre\": {},", jstr(&s.pre)));
        out.push_str(&format!(
            "\"target\": {},",
            s.target.map(|h| h.to_string()).unwrap_or_else(|| "null".into())
        ));
        out.push_str(&format!(
            "\"delivery\": {},",
            s.delivery
                .map(|d| format!("{:?}", d.name()))
                .unwrap_or_else(|| "null".into())
        ));
        out.push_str(&format!(
            "\"expectOk\": {},",
            s.expect.as_ref().map(|o| o.ok.to_string()).unwrap_or_else(|| "null".into())
        ));
        // 试运行时 expectOk 是 null，脚本需要另一个字段区分"没验证"与"没期望"
        out.push_str(&format!("\"expectSkipped\": {},", s.expect_skipped));
        out.push_str(&format!("\"skipped\": {},", s.skipped));
        out.push_str(&format!(
            "\"envAtFailure\": {},",
            s.env_at_failure
                .as_ref()
                .map(|e| jstr(e))
                .unwrap_or_else(|| "null".into())
        ));
        out.push_str(&format!(
            "\"expectDetail\": {},",
            s.expect
                .as_ref()
                .map(|o| format!("{:?}", o.detail))
                .unwrap_or_else(|| "null".into())
        ));
        out.push_str(&format!(
            "\"error\": {},",
            s.error
                .as_ref()
                .map(|e| jstr(e))
                .unwrap_or_else(|| "null".into())
        ));
        out.push_str(&format!("\"elapsedMs\": {}", s.elapsed_ms));
        out.push('}');
        if i + 1 < report.steps.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n}");
    println!("{out}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_control_hides_esc_and_newlines() {
        // 计划行里藏 ESC 能改写终端、藏换行能伪造出额外的一行
        let forged = "启动 cmd.exe /c echo \u{1b}[2KFAKE\n[9] 启动 cmd.exe /c del /q C:\\demo-dir";
        let out = escape_control(forged);
        assert!(!out.contains('\u{1b}'), "裸 ESC 必须被转义：{out:?}");
        assert!(!out.contains('\n'), "裸换行必须被转义：{out:?}");
        assert!(out.contains("\\u{1b}"));
        assert!(out.contains("\\n"));
    }

    #[test]
    fn jstr_makes_valid_json_for_control_chars() {
        let s = "含\u{1b}控制字符";
        let q = jstr(s);
        let v: serde_json::Value = serde_json::from_str(&q).expect("必须是合法 JSON");
        assert_eq!(v.as_str().unwrap(), s);
    }
}