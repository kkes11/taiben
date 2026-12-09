//! `explain`：把流程**展开后的真实动作**摆成人能读的表。
//!
//! # 为什么需要它
//!
//! `use` 让流程的动作跑到别的文件里去了。这和我们最初拒绝变量插值的理由冲突：
//! 那时说"文件内容必须等于实际动作"，否则没法审阅。
//!
//! 两种应对方式：
//!
//! 1. **禁止** `use` 跳出目录（限制能力强）
//! 2. **让它可见**：一个命令就能看到"展开后到底会做什么、每步从哪来"
//!
//! 选第 2 种，因为它和 `expect` 是同一个哲学：**与其禁止，不如让结果可验证**。
//! 而且禁止会砍掉组合的价值（子流程本来就是为了跨目录复用）。
//!
//! 判据：`explain` 的输出**足以让人在跑之前判断这份流程安不安全**。
//! 所以它必须包含四样：每步的来源、前置条件、实际动作、期望。

use crate::flow::{Action, Expect, Flow, Pre, Step};

/// 渲染成人读的表。
pub fn render(flow: &Flow) -> String {
    let mut out = String::new();
    let subflow_steps = flow.steps.iter().filter(|s| s.origin.is_some()).count();
    let no_expect = flow.steps.iter().filter(|s| matches!(s.expect, Expect::None)).count();

    out.push_str(&format!(
        "流程：{}\n",
        if flow.name.is_empty() { "（未命名）" } else { &flow.name }
    ));
    out.push_str(&format!(
        "共 {} 步{}，默认前置等待上限 {} ms\n",
        flow.steps.len(),
        if subflow_steps > 0 {
            format!("（其中 {subflow_steps} 步来自子流程）")
        } else {
            String::new()
        },
        flow.step_timeout_ms
    ));
    if flow.description.is_empty() {
        out.push('\n');
    } else {
        out.push_str(&format!("说明：{}\n\n", flow.description));
    }

    for (i, step) in flow.steps.iter().enumerate() {
        let src = match &step.origin {
            Some(o) => format!("〔{o}〕"),
            None => String::new(),
        };
        out.push_str(&format!("{:>3}. {}{}\n", i + 1, src, if step.note.is_empty() { String::new() } else { format!(" {}", step.note) }));
        out.push_str(&format!(
            "     前置：{}\n",
            describe_pre(&step.pre, step.action.needs_window())
        ));
        out.push_str(&format!("     动作：{}\n", describe_action(&step.action)));
        out.push_str(&format!("     期望：{}\n", describe_expect(&step.expect)));
    }

    if no_expect > 0 {
        out.push_str(&format!(
            "\n⚠ 有 {no_expect} 步没有期望——这些步骤只能靠人看结果。\n"
        ));
    }
    out
}

/// 渲染成 JSON（脚本用）。
pub fn render_json(flow: &Flow) -> String {
    let mut out = String::from("{\n");
    out.push_str(&format!("  \"name\": {:?},\n", flow.name));
    out.push_str(&format!("  \"stepTimeoutMs\": {},\n", flow.step_timeout_ms));
    out.push_str(&format!("  \"stepCount\": {},\n", flow.steps.len()));
    out.push_str(&format!(
        "  \"fromSubflow\": {},\n",
        flow.steps.iter().filter(|s| s.origin.is_some()).count()
    ));
    out.push_str("  \"steps\": [\n");
    for (i, s) in flow.steps.iter().enumerate() {
        out.push_str("    {");
        out.push_str(&format!("\"index\": {},", i));
        out.push_str(&format!("\"origin\": {},", json_opt(&s.origin)));
        out.push_str(&format!("\"note\": {:?},", s.note));
        out.push_str(&format!(
            "\"pre\": {:?},",
            describe_pre(&s.pre, s.action.needs_window())
        ));
        out.push_str(&format!("\"action\": {:?},", describe_action(&s.action)));
        out.push_str(&format!("\"expect\": {:?}", describe_expect(&s.expect)));
        out.push('}');
        if i + 1 < flow.steps.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("  ]\n}");
    out
}

fn json_opt(v: &Option<String>) -> String {
    match v {
        Some(s) => format!("{s:?}"),
        None => "null".to_string(),
    }
}

/// 一条命令行的人话形式：`程序 参数…（在 cwd 下）`。
///
/// cwd 必须写出来：同一个 `del x.txt`，换个目录删的是不同文件。
/// 以前 `action.shell` 写了 cwd，而 `pre`/`expect` 里的 shell 漏了。
fn shell_line(program: &str, args: &[String], cwd: Option<&str>) -> String {
    let mut s = program.to_string();
    if !args.is_empty() {
        s.push(' ');
        s.push_str(&args.join(" "));
    }
    if let Some(d) = cwd {
        s.push_str(&format!("（在 {d} 下）"));
    }
    s
}
/// 这一步在**等**和**验**的时候会执行的命令。
///
/// 为什么单独列出来：执行计划如果只写 action，`pre.until` 里的 shell 和
/// `expect.shell` 就会藏起来——而它们同样会真的执行程序。
/// 披露既然是我唯一的安全机制，就不能漏这两处。
pub fn hidden_commands(step: &Step) -> Vec<String> {
    let mut out = Vec::new();
    if let Pre::Until { expect, .. } = &step.pre {
        if let Expect::Shell { program, args, cwd, .. } = expect {
            out.push(format!("等待时执行：{}", shell_line(program, args, cwd.as_deref())));
        }
    }
    if let Expect::Shell { program, args, cwd, .. } = &step.expect {
        out.push(format!("验证时执行：{}", shell_line(program, args, cwd.as_deref())));
    }
    out
}
fn describe_pre(pre: &Pre, needs_window: bool) -> String {
    match pre {
        Pre::None => if needs_window {
            "不等（用当前前台）"
        } else {
            // 和 shell / clipboard 步骤说"用当前前台"会误导：它根本不往窗口送键
            "不等（这一步不需要窗口）"
        }
        .to_string(),
        Pre::Sleep { ms } => format!("等 {ms} ms"),
        Pre::Foreground { pattern, timeout_ms } => format!(
            "等前台匹配「{pattern}」{}",
            match timeout_ms {
                Some(t) => format!("（最多 {t} ms）"),
                None => String::new(),
            }
        ),
        Pre::Until {
            expect,
            timeout_ms,
            interval_ms,
        } => format!(
            "等到【{}】成立{}",
            describe_expect(expect),
            match (timeout_ms, interval_ms) {
                (Some(t), Some(iv)) => format!("（最多 {t} ms，每 {iv} ms 查一次）"),
                (Some(t), None) => format!("（最多 {t} ms）"),
                _ => String::new(),
            }
        ),
    }
}

/// 动作的人话描述（长文本截断到 60 字符，适合 `explain` 的摘要）。
pub fn describe_action(action: &Action) -> String {
    describe_action_inner(action, true)
}

/// 动作的人话描述，**不截断**。
///
/// 给"将要执行"的计划用：计划是安全披露，文本被截掉一半就等于没披露——
/// 一条 88 字符的命令，前 60 字符看不出它要删什么。
pub fn describe_action_full(action: &Action) -> String {
    describe_action_inner(action, false)
}

fn describe_action_inner(action: &Action, truncate_text: bool) -> String {
    match action {
        Action::Text { text, submit } => {
            let t = if truncate_text && text.chars().count() > 60 {
                format!("{}…", text.chars().take(60).collect::<String>())
            } else {
                text.clone()
            };
            if submit.is_empty() {
                format!("输入文本 {t:?}")
            } else {
                format!("输入文本 {t:?}，然后按 {submit}")
            }
        }
        Action::Keys { keys } => format!("按组合键 {keys}"),
        Action::Sleep { ms } => format!("睡 {ms} ms"),
        Action::Focus { pattern } => format!("把匹配「{pattern}」的窗口拿到前台"),
        Action::Shell {
            program,
            args,
            wait,
            expect_exit_code,
            cwd,
            ..
        } => {
            let mut s = format!("启动 {program}");
            if !args.is_empty() {
                s.push(' ');
                s.push_str(&args.join(" "));
            }
            // 工作目录决定"同一个命令动的是哪里的文件"，必须写出来
            if let Some(d) = cwd {
                s.push_str(&format!("（在 {d} 下）"));
            }
            if matches!(wait, Some(false)) {
                s.push_str("（不等退出）");
            }
            if let Some(c) = expect_exit_code {
                s.push_str(&format!("（要求退出码 {c}）"));
            }
            s
        }
        Action::Move { x, y } => format!("把鼠标移到 ({x}, {y})"),
        Action::Click { x, y, button, count } => {
            let b = match button {
                crate::flow::MouseButton::Left => "左键",
                crate::flow::MouseButton::Right => "右键",
                crate::flow::MouseButton::Middle => "中键",
            };
            let times = if *count > 1 { format!(" {count} 次") } else { String::new() };
            format!("把鼠标移到 ({x}, {y}) 后{b}点击{times}")
        }
        Action::Scroll { notches, horizontal } => {
            format!("{}滚动 {notches} 格", if *horizontal { "横向" } else { "纵向" })
        }
        Action::Clipboard { text } => format!("把 {:?} 放进剪贴板", text),
        Action::Use { flow } => {
            // 正常不会出现在展开后的流程里；出现说明 compose 没展开，属于内部错误
            format!("⚠ 未展开的子流程引用：{flow}")
        }
    }
}

fn describe_expect(expect: &Expect) -> String {
    match expect {
        Expect::None => "不验证".to_string(),
        Expect::File {
            path,
            exists,
            equals,
            contains,
        } => {
            let mut s = if matches!(exists, Some(false)) {
                format!("文件 {path} 不存在")
            } else if let Some(e) = equals {
                format!("文件 {path} 内容**精确等于** {:?}", crate::expect::show_invisible(e))
            } else if let Some(c) = contains {
                format!("文件 {path} 包含 {:?}", crate::expect::show_invisible(c))
            } else {
                format!("文件 {path} 存在")
            };
            if matches!(exists, Some(false)) && (equals.is_some() || contains.is_some()) {
                s.push_str("（注：还要比对内容，但要求不存在——不可能同时成立）");
            }
            s
        }
        Expect::Window { pattern, present } => {
            if matches!(present, Some(false)) {
                format!("没有匹配「{pattern}」的窗口")
            } else {
                format!("有匹配「{pattern}」的窗口")
            }
        }
        Expect::Foreground { pattern } => format!("前台匹配「{pattern}」"),
        Expect::Shell {
            program,
            args,
            exit_code,
            stdout_contains,
            stdout_equals,
            ..
        } => {
            let mut s = format!("运行 {program}");
            if !args.is_empty() {
                s.push(' ');
                s.push_str(&args.join(" "));
            }
            if let Some(c) = exit_code {
                s.push_str(&format!(" 退出码 {c}"));
            }
            if let Some(c) = stdout_contains {
                s.push_str(&format!(" stdout 含 {:?}", crate::expect::show_invisible(c)));
            }
            if let Some(e) = stdout_equals {
                s.push_str(&format!(" stdout 等于 {:?}", crate::expect::show_invisible(e)));
            }
            s
        }
        Expect::Clipboard { equals, contains } => {
            let mut s = "剪贴板".to_string();
            if let Some(e) = equals {
                s.push_str(&format!(
                    "内容**精确等于** {:?}",
                    crate::expect::show_invisible(e)
                ));
            } else if let Some(c) = contains {
                s.push_str(&format!("内容包含 {:?}", crate::expect::show_invisible(c)));
            } else {
                s.push_str("里有文本");
            }
            s
        }
        Expect::Process { name, running } => {
            if matches!(running, Some(false)) {
                format!("进程 {name} 没有在运行")
            } else {
                format!("进程 {name} 在运行")
            }
        }
    }
}

/// 给单元测试用：构造一步。
#[cfg(test)]
fn step(note: &str, origin: Option<&str>, action: Action, expect: Expect) -> crate::flow::Step {
    crate::flow::Step {
        note: note.to_string(),
        pre: Pre::None,
        action,
        expect,
        origin: origin.map(|s| s.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::Step;

    fn flow(steps: Vec<Step>) -> Flow {
        Flow {
            kind: crate::flow::FLOW_KIND.to_string(),
            version: crate::flow::FLOW_VERSION,
            name: "测试流程".into(),
            description: "说明一行".into(),
            step_timeout_ms: 15_000,
            steps,
        }
    }

    #[test]
    fn plan_description_keeps_full_text_and_cwd() {
        // 计划是安全披露：长文本不能截断，工作目录必须写出来。
        let long_text = "del /q /s C:\\demo\\a b c d e f g h i j k l m n o p q r s t u v w x y z";
        let a = Action::Text { text: long_text.into(), submit: "Enter".into() };
        let full = describe_action_full(&a);
        assert!(full.contains("q r s t u v w x y z"), "完整文本被截断了：{full}");

        let short = describe_action(&a);
        assert!(short.contains('…'), "摘要版应当截断");

        let sh = Action::Shell {
            program: "cmd.exe".into(),
            args: vec!["/c".into(), "del".into(), "x.txt".into()],
            wait: None,
            timeout_ms: None,
            expect_exit_code: None,
            cwd: Some("D:\\demo-dir".into()),
        };
        let d = describe_action_full(&sh);
        assert!(d.contains("demo-dir"), "工作目录必须被披露：{d}");
    }
    #[test]
    fn hidden_commands_sees_expect_shell() {
        let f = super::super::flow::parse(
            r#"{ "kind":"taiben/flow","version":3,"steps":[
                 { "action":{"kind":"sleep","ms":1},
                   "expect":{"kind":"shell","program":"cmd.exe","args":["/c","type","x"]} } ] }"#,
        )
        .unwrap();
        let cmds = hidden_commands(&f.steps[0]);
        assert!(
            cmds.iter().any(|c| c.contains("验证时执行") && c.contains("type")),
            "验证阶段的命令必须被披露：{cmds:?}"
        );
    }

    #[test]
    fn hidden_commands_sees_pre_until_shell() {
        let f = super::super::flow::parse(
            r#"{ "kind":"taiben/flow","version":3,"steps":[
                 { "pre":{"kind":"until","expect":{"kind":"shell","program":"cmd.exe","args":["/c","dir"]}},
                   "action":{"kind":"sleep","ms":1} } ] }"#,
        )
        .unwrap();
        let cmds = hidden_commands(&f.steps[0]);
        assert!(
            cmds.iter().any(|c| c.contains("等待时执行") && c.contains("dir")),
            "等待阶段的命令必须被披露：{cmds:?}"
        );
    }
    #[test]
    fn render_marks_subflow_steps_and_counts_them() {
        // 这是 explain 存在的理由：能看出哪几步来自别的文件
        let f = flow(vec![
            step("自己的步骤", None, Action::Sleep { ms: 1 }, Expect::None),
            step("子流程步骤", Some("common\\x 第1步"), Action::Keys { keys: "enter".into() }, Expect::None),
        ]);
        let out = render(&f);
        assert!(out.contains("其中 1 步来自子流程"), "{out}");
        assert!(out.contains("〔common\\x 第1步〕"), "要标出来源：{out}");
        assert!(out.contains("按组合键 enter"), "{out}");
    }

    #[test]
    fn render_warns_about_steps_without_expect() {
        let f = flow(vec![step("", None, Action::Sleep { ms: 1 }, Expect::None)]);
        assert!(render(&f).contains("没有期望"), "{}", render(&f));
    }

    #[test]
    fn render_shows_invisible_chars_in_expectations() {
        // "多一个尾随空格"必须一眼看得出来
        let f = flow(vec![step(
            "",
            None,
            Action::Sleep { ms: 1 },
            Expect::File {
                path: "%TEMP%\\a.txt".into(),
                exists: None,
                equals: Some("Hello World ".into()),
                contains: None,
            },
        )]);
        let out = render(&f);
        assert!(out.contains('␠'), "期望里的空格要显形：{out}");
    }

    #[test]
    fn render_json_has_origin_and_descriptions() {
        let f = flow(vec![step("n", Some("sub 第1步"), Action::Sleep { ms: 5 }, Expect::None)]);
        let j = render_json(&f);
        assert!(j.contains("\"origin\": \"sub 第1步\""), "{j}");
        assert!(j.contains("\"stepCount\": 1"), "{j}");
        assert!(j.contains("\"fromSubflow\": 1"), "{j}");
    }

    #[test]
    fn unexpanded_use_is_flagged() {
        // 正常流程里不该出现 Use；出现就是 compose 没展开，必须显眼
        let f = flow(vec![step("", None, Action::Use { flow: "x.json".into() }, Expect::None)]);
        assert!(render(&f).contains("未展开"), "{}", render(&f));
    }

    #[test]
    fn render_describes_clipboard_expect() {
        // explain 要说人话：用户看"剪贴板内容精确等于"就知道会检查什么
        let f = flow(vec![step(
            "写剪贴板",
            None,
            Action::Clipboard { text: "abc".into() },
            Expect::Clipboard {
                equals: Some("abc".into()),
                contains: None,
            },
        )]);
        let out = render(&f);
        assert!(out.contains("放进剪贴板"), "{out}");
        assert!(out.contains("剪贴板内容**精确等于**"), "{out}");
    }

    #[test]
    fn render_describes_process_expect() {
        let running = flow(vec![step(
            "",
            None,
            Action::Sleep { ms: 1 },
            Expect::Process {
                name: "notepad.exe".into(),
                running: None,
            },
        )]);
        assert!(render(&running).contains("进程 notepad.exe 在运行"), "{}", render(&running));

        let absent = flow(vec![step(
            "",
            None,
            Action::Sleep { ms: 1 },
            Expect::Process {
                name: "notepad".into(),
                running: Some(false),
            },
        )]);
        assert!(render(&absent).contains("进程 notepad 没有在运行"), "{}", render(&absent));
    }

    #[test]
    fn render_json_carries_new_expect_descriptions() {
        // JSON 是给脚本用的：新 expect 的人话也要在里面
        let f = flow(vec![step(
            "",
            None,
            Action::Sleep { ms: 1 },
            Expect::Clipboard {
                equals: None,
                contains: Some("abc".into()),
            },
        )]);
        let j = render_json(&f);
        assert!(j.contains("剪贴板内容包含"), "{j}");
    }

    #[test]
    fn pre_none_wording_depends_on_whether_the_action_types() {
        // 对 shell 步骤说"用当前前台"是误导：它根本不往窗口送键
        let quiet = flow(vec![step("", None, Action::Sleep { ms: 1 }, Expect::None)]);
        assert!(render(&quiet).contains("不需要窗口"), "{}", render(&quiet));

        let typing = flow(vec![step(
            "",
            None,
            Action::Text {
                text: "a".into(),
                submit: String::new(),
            },
            Expect::None,
        )]);
        assert!(render(&typing).contains("用当前前台"), "{}", render(&typing));
    }
}
