//! 执行器：按 `pre → action → expect` 跑完一份流程。
//!
//! # 执行器的职责
//!
//! 安全校验（前台是不是目标窗口）放在 `pre` 里当**前置条件**，
//! 于是执行器本身很薄：
//!
//! ```text
//! for step: 解析目标 → 探测环境 → 交付 → 验证期望
//! ```
//!
//! 每一步的中间结果都留在 [`StepReport`] 里，`main` 负责渲染成文字或 JSON。
//! **没有"静默跳过"**：任何一步失败都会记录原因并终止（除非只是"没有期望"）。

use std::time::{Duration, Instant};

use crate::deliver::{self, Delivery};
use crate::env::InputEnv;
use crate::expect;
use crate::flow::{Action, Expect, Flow, Pre};
use crate::input::win;

/// 单步的执行结果。
#[derive(Debug, Clone)]
pub struct StepReport {
    pub index: usize,
    pub note: String,
    /// 这一步来自哪个子流程文件的第几步（`use` 展开时确定；顶层步骤是 `None`）
    pub origin: Option<String>,
    /// 这一步在等什么（人话）
    pub pre: String,
    /// 解析到的目标窗口；`None` = 这一步不需要窗口
    pub target: Option<i64>,
    /// 目标的输入环境；`None` = 没探测（不需要窗口）
    pub env: Option<InputEnv>,
    /// 实际用的交付方式
    pub delivery: Option<Delivery>,
    /// 期望校验结果；`None` = 这一步没有期望，**或试运行没有验证它**
    pub expect: Option<expect::Outcome>,
    /// `true` = 这一步有期望，但**试运行没有验证**
    ///
    /// 它既不是"通过"也不是"失败"，所以单独一个字段——把它塞进 `expect` 里
    /// 用 `ok: true/false` 表示都会撒谎（一个是假通过，一个是假失败）。
    pub expect_skipped: bool,
    /// 失败原因
    pub error: Option<String>,
    /// `true` = 被 `--from` 跳过，**根本没执行**
    ///
    /// 和 `expect_skipped` 不是一回事：那个是"跑了但没判"，这个是"没跑"。
    pub skipped: bool,
    /// 失败那一刻的环境快照（人话）
    ///
    /// 为什么要有：`pre.foreground` 超时只报"等超时"，但真正想知道的是
    /// **当时前台到底是哪个窗口**。那一刻的现场在失败之后就没了，所以必须当场抓。
    pub env_at_failure: Option<String>,
    pub elapsed_ms: u128,
}

impl StepReport {
    fn new(index: usize, note: &str, pre: String) -> Self {
        Self {
            index,
            note: note.to_string(),
            origin: None,
            pre,
            target: None,
            env: None,
            delivery: None,
            expect: None,
            expect_skipped: false,
            error: None,
            skipped: false,
            env_at_failure: None,
            elapsed_ms: 0,
        }
    }
}

/// 整份流程的执行结果。
#[derive(Debug, Clone)]
pub struct RunReport {
    pub flow_name: String,
    pub steps: Vec<StepReport>,
    /// 是否全部通过（含"期望成立"）
    pub ok: bool,
    pub elapsed_ms: u128,
    /// 跑之前就失败的原因（例如 `--from` 越界）；和"某一步失败"分开
    pub error: Option<String>,
}

impl RunReport {
    /// 失败步骤数。
    pub fn failed(&self) -> usize {
        self.steps.iter().filter(|s| s.error.is_some()).count()
    }

    /// 期望不成立的步骤数。
    pub fn expect_failed(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| matches!(&s.expect, Some(o) if !o.ok))
            .count()
    }

    /// 试运行里"有期望但没验证"的步骤数。
    ///
    /// 单独统计是为了让总结能说清楚"这不是通过"——否则读者会把 `ok: true`
    /// 读成"期望都成立了"。
    pub fn expect_skipped(&self) -> usize {
        self.steps.iter().filter(|s| s.expect_skipped).count()
    }
}

/// 执行选项。
#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    /// 只解析与探测，**不真的交付**。用于"先看看会往哪送"。
    pub dry_run: bool,
    /// 从第几步开始跑（**1 起算**）。前面的步骤标记为"跳过"，不执行、不验证。
    ///
    /// 为什么需要：调试一份 10 步的流程时，改第 8 步要么重跑前面 7 步（可能几秒到几十秒），
    /// 要么临时删掉它们（改文件）。`--from 8` 让"改一个字就接着跑"变便宜，
    /// 这是写流程最主要的循环。
    pub from: Option<usize>,
}

/// 失败那一刻抓一张环境快照。
///
/// 抓的是**当时的当前前台**：失败步骤等的是哪个窗口，和"当时前台是谁"
/// 是同一个问题的两面——超时最常见的解释就是"前台根本不是它"。
fn failure_env_snapshot() -> String {
    let fg = win::foreground();
    if fg.hwnd == 0 {
        return "失败时的环境：拿不到前台窗口（锁屏 / 无桌面会话？）".to_string();
    }
    let env = InputEnv::probe(fg.hwnd);
    format!("失败时的环境：{}", env.describe())
}

/// 跑一份流程。
///
/// 遇到失败会**立刻停止**并保留已完成步骤的报告——继续往下跑只会在错误的状态上
/// 继续操作，那比停下更危险。
pub fn run(flow: &Flow, opts: &RunOptions) -> RunReport {
    let started = Instant::now();
    let mut steps = Vec::with_capacity(flow.steps.len());
    let mut ok = true;

    // `--from` 越界直接报错：静默按 1 处理会让人以为"从中间跑了"，实际跑的是全场。
    if let Some(from) = opts.from {
        if from == 0 || from > flow.steps.len() {
            return RunReport {
                flow_name: flow.name.clone(),
                steps: vec![],
                ok: false,
                elapsed_ms: 0,
                error: Some(format!(
                    "--from {from} 越界：这份流程只有 {} 步（--from 从 1 起算）",
                    flow.steps.len()
                )),
            };
        }
    }
    let first = opts.from.unwrap_or(1);

    for (i, step) in flow.steps.iter().enumerate() {
        let n = i + 1;
        if n < first {
            let mut report = StepReport::new(i, &step.note, format!("跳过（--from {first}）"));
            report.origin = step.origin.clone();
            report.skipped = true;
            steps.push(report);
            continue;
        }

        let t0 = Instant::now();
        // 这一步需不需要窗口，决定前置条件要不要去找"当前前台"
        let needs_window = step.action.needs_window();
        let (pre_desc, mut report) = resolve_pre(flow, &step.pre, needs_window, opts.dry_run);
        // 索引由外层决定：resolve_pre 不知道自己是第几步
        report.index = i;
        report.note = step.note.clone();
        report.origin = step.origin.clone();
        report.pre = pre_desc;

        // 解析失败 → 记原因、停
        if let Some(err) = report.error.take() {
            report.error = Some(err);
            report.env_at_failure = Some(failure_env_snapshot());
            report.elapsed_ms = t0.elapsed().as_millis();
            ok = false;
            steps.push(report);
            break;
        }

        // 探测目标环境（需要窗口的动作才做）
        if let Some(hwnd) = report.target {
            report.env = Some(InputEnv::probe(hwnd));
        }

        // 动作
        let action_result = if opts.dry_run {
            Ok(None)
        } else {
            do_action(&step.action, report.target, report.env.as_ref())
        };

        match action_result {
            Ok(delivery) => report.delivery = delivery,
            Err(e) => {
                report.error = Some(e);
                report.env_at_failure = Some(failure_env_snapshot());
                report.elapsed_ms = t0.elapsed().as_millis();
                ok = false;
                steps.push(report);
                break;
            }
        }

        // 期望
        if !matches!(step.expect, Expect::None) {
            if opts.dry_run {
                // 试运行**不判**期望：它回答的是"这份流程在结构上能不能跑"，
                // 不是"此刻机器满不满足它的期望"。
                //
                // 判了会得到两个方向的假结论（都跟本次执行无关）：
                // - 干净机器上，"生成产物"的流程 dry-run 必然失败（假失败）
                // - 有残留产物时，又会被上一轮的文件满足（假通过，更危险）
                report.expect_skipped = true;
            } else {
                let outcome = expect::check(&step.expect);
                if !outcome.ok {
                    ok = false;
                    report.expect = Some(outcome);
                    report.env_at_failure = Some(failure_env_snapshot());
                    report.elapsed_ms = t0.elapsed().as_millis();
                    steps.push(report);
                    break;
                }
                report.expect = Some(outcome);
            }
        }

        report.elapsed_ms = t0.elapsed().as_millis();
        steps.push(report);
        let _ = i;
    }

    RunReport {
        flow_name: flow.name.clone(),
        steps,
        ok,
        elapsed_ms: started.elapsed().as_millis(),
        error: None,
    }
}

/// 解析前置条件，返回（人话描述, 报告骨架）。
///
/// 需要的窗口句柄写在 `report.target` 上；失败写在 `report.error` 上。
///
/// `needs_window` = 这一步的动作是否要送键。为 `false` 时**不解析前台**：
/// 纯 `shell` / `clipboard` 流程不该因为"没有前台窗口"或"前台是本程序自己"
/// 而失败——那是给需要送键的步骤准备的检查。
///
/// # `dry_run` 时为什么不等待
///
/// 试运行的用途是"先看看这份流程会往哪送、当前环境允许什么"。
/// 如果还真的傻等（比如等一个永远不会出现的运行框）15 秒，试运行就失去意义了。
/// 所以试运行只**报告将会等什么**，目标取当前前台。
fn resolve_pre(
    flow: &Flow,
    pre: &Pre,
    needs_window: bool,
    dry_run: bool,
) -> (String, StepReport) {
    let mut report = StepReport::new(0, "", String::new());
    match pre {
        Pre::None => {
            // 不需要送键：这一层根本不需要"窗口"这个概念
            if !needs_window {
                return ("不等（这一步不需要窗口）".to_string(), report);
            }
            // 不等待：用当前前台。若前台是自己，说明用户切走了，按失败处理。
            let fg = win::foreground();
            if fg.hwnd == 0 {
                report.error = Some("拿不到前台窗口".to_string());
                return ("不等（需要窗口，但拿不到前台）".to_string(), report);
            }
            if fg.is_self {
                report.error = Some("当前前台是本程序自己，请先切到目标窗口".to_string());
                return ("不等（前台是本程序）".to_string(), report);
            }
            report.target = Some(fg.hwnd);
            ("不等".to_string(), report)
        }

        Pre::Sleep { ms } => {
            if !dry_run {
                std::thread::sleep(Duration::from_millis(*ms));
            }
            // 睡完后仍然把当前前台当作目标——但只有需要送键的步骤才在乎
            if needs_window {
                let fg = win::foreground();
                if fg.hwnd != 0 && !fg.is_self {
                    report.target = Some(fg.hwnd);
                }
            }
            (format!("等 {ms} ms"), report)
        }

        Pre::Until {
            expect,
            timeout_ms,
            interval_ms,
        } => {
            let timeout = Duration::from_millis(timeout_ms.unwrap_or(flow.step_timeout_ms));
            let interval = Duration::from_millis(interval_ms.unwrap_or(200));
            let desc = format!(
                "等到条件成立（最多 {} ms，每 {} ms 查一次）",
                timeout.as_millis(),
                interval.as_millis()
            );

            if dry_run {
                // 只读期望可以探测（"当前成立/不成立"正是试运行的价值）；
                // 但 `shell` 会**真的执行程序**——预演里调用它，等于借"安全模式"
                // 干危险事（`del` / `shutdown` / `format`）。
                if expect::is_read_only(expect) {
                    let now = expect::check(expect);
                    return (
                        format!("{desc}［试运行：当前{}］", if now.ok { "已成立" } else { "不成立" }),
                        report,
                    );
                }
                return (
                    format!("{desc}［试运行：未探测（会执行程序，已跳过）］"),
                    report,
                );
            }

            let started = Instant::now();
            let mut last = expect::check(expect);
            loop {
                if last.ok {
                    // 条件成立后把当前前台当作目标——只对需要送键的步骤有意义
                    if needs_window {
                        let fg = win::foreground();
                        if fg.hwnd != 0 && !fg.is_self {
                            report.target = Some(fg.hwnd);
                        }
                    }
                    return (desc, report);
                }
                if started.elapsed() >= timeout {
                    report.error = Some(format!(
                        "等到超时（{} ms）：条件一直不成立\n      最后一次检查：{}",
                        timeout.as_millis(),
                        last.detail
                    ));
                    return (desc, report);
                }
                std::thread::sleep(interval);
                last = expect::check(expect);
            }
        }

        Pre::Foreground { pattern, timeout_ms } => {
            let timeout = Duration::from_millis(timeout_ms.unwrap_or(flow.step_timeout_ms));
            let parsed = match crate::pattern::WindowPattern::parse(pattern) {
                Ok(p) => p,
                Err(e) => {
                    report.error = Some(e);
                    return ("等前台窗口（模式非法）".to_string(), report);
                }
            };
            let desc = format!("等前台匹配{}（最多 {} ms）", parsed.describe(), timeout.as_millis());

            if dry_run {
                // 只报告，不等待；目标取当前前台（可能并不匹配，由日志里说明）
                let fg = win::foreground();
                if fg.hwnd != 0 && !fg.is_self {
                    let class = win::window_class(fg.hwnd as isize);
                    let hit = parsed.matches(&fg.title, &class);
                    report.target = Some(fg.hwnd);
                    return (
                        format!(
                            "{desc}［试运行：当前前台{}］",
                            if hit { "已匹配" } else { "**不匹配**" }
                        ),
                        report,
                    );
                }
                return (format!("{desc}［试运行］"), report);
            }

            let started = Instant::now();
            loop {
                let fg = win::foreground();
                if fg.hwnd != 0 && !fg.is_self {
                    let class = win::window_class(fg.hwnd as isize);
                    if parsed.matches(&fg.title, &class) {
                        report.target = Some(fg.hwnd);
                        return (desc, report);
                    }
                }
                if started.elapsed() >= timeout {
                    let where_ = if fg.hwnd == 0 {
                        "没有前台窗口".to_string()
                    } else {
                        format!("当前前台是 {:?}", fg.title)
                    };
                    report.error = Some(format!(
                        "等待超时：{} —— {where_}",
                        parsed.describe()
                    ));
                    return (desc, report);
                }
                std::thread::sleep(Duration::from_millis(80));
            }
        }
    }
}

/// 执行动作；返回实际使用的交付方式（`None` = 该动作没有"交付方式"）。
fn do_action(
    action: &Action,
    target: Option<i64>,
    env: Option<&InputEnv>,
) -> Result<Option<Delivery>, String> {
    match action {
        Action::Sleep { ms } => {
            std::thread::sleep(Duration::from_millis(*ms));
            Ok(None)
        }

        Action::Move { x, y } => {
            crate::input::mouse::move_to(*x, *y)?;
            Ok(None)
        }

        Action::Click { x, y, button, count } => {
            match (x, y) {
                (Some(x), Some(y)) => {
                    // 移动会自证（回读光标）；点位不对就别点了，免得点错地方。
                    crate::input::mouse::move_to(*x, *y)?;
                }
                (None, None) => {}
                _ => return Err("click 的 x 和 y 必须同时给，或者同时省略".into()),
            }
            crate::input::mouse::click(*button, *count)?;
            Ok(None)
        }

        Action::Scroll { notches, horizontal } => {
            crate::input::mouse::scroll(*notches, *horizontal)?;
            Ok(None)
        }

        Action::Focus { pattern } => {
            let parsed = crate::pattern::WindowPattern::parse(pattern)?;
            let hits = win::find_windows(pattern);
            let Some((hwnd, title)) = hits.into_iter().next() else {
                return Err(format!("没有找到匹配{}的窗口", parsed.describe()));
            };
            deliver::focus(hwnd).map_err(|e| format!("{e}（目标：{title:?}）"))?;
            // 聚焦后等一下，让系统把焦点真正交过去
            std::thread::sleep(Duration::from_millis(120));
            Ok(None)
        }

        Action::Shell {
            program,
            args,
            wait,
            timeout_ms,
            expect_exit_code,
            cwd,
        } => {
            let want_wait = wait.unwrap_or(true);
            let timeout = timeout_ms.unwrap_or(30_000);
            let r = crate::shell::run(program, args, cwd.as_deref(), timeout, want_wait)?;
            if r.timed_out {
                return Err(format!("命令超时（{timeout} ms）已被终止：{program}"));
            }
            if let Some(code) = expect_exit_code {
                if r.exit_code != Some(*code) {
                    return Err(format!(
                        "命令退出码 {:?} != 期望 {code}；stderr：{}",
                        r.exit_code,
                        r.stderr.trim()
                    ));
                }
            }
            Ok(None)
        }

        Action::Clipboard { text } => {
            crate::input::clipboard::set_text(text)?;
            Ok(None)
        }

        // `use` 只应存在于"还没展开"的流程里。走到这里说明调用方跳过了 `compose::load`，
        // 那就宁可报错也不要假装成功。
        Action::Use { flow } => Err(format!(
            "步骤里的 use（{flow}）没有被展开：流程必须经 compose::load 加载后再执行"
        )),

        Action::Text { text, submit } => {
            let hwnd = target.ok_or("这个动作需要目标窗口，但前置条件没解析出来")?;
            let env = env.ok_or("缺少输入环境探测结果")?;
            let how = deliver::deliver_text(env, text, hwnd, 0)?;
            if !submit.trim().is_empty() {
                if let Some(note) = deliver::keys_risk_note(env) {
                    eprintln!("    · 注意：{note}");
                }
                deliver::deliver_keys(hwnd, submit)?;
            }
            Ok(Some(how))
        }

        Action::Keys { keys } => {
            let hwnd = target.ok_or("这个动作需要目标窗口，但前置条件没解析出来")?;
            if let Some(env) = env {
                if let Some(note) = deliver::keys_risk_note(env) {
                    eprintln!("    · 注意：{note}");
                }
            }
            deliver::deliver_keys(hwnd, keys)?;
            Ok(Some(Delivery::Keys))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_counts_failures() {
        let mk = |err: Option<&str>, exp_ok: bool| StepReport {
            index: 0,
            note: String::new(),
            origin: None,
            pre: String::new(),
            target: None,
            env: None,
            delivery: None,
            expect: Some(expect::Outcome {
                ok: exp_ok,
                detail: String::new(),
            }),
            expect_skipped: false,
            error: err.map(|e| e.to_string()),
            skipped: false,
            env_at_failure: None,
            elapsed_ms: 0,
        };
        let r = RunReport {
            flow_name: "t".into(),
            steps: vec![mk(None, true), mk(None, false), mk(Some("boom"), true)],
            ok: false,
            elapsed_ms: 0,
            error: None,
        };
        assert_eq!(r.failed(), 1);
        assert_eq!(r.expect_failed(), 1);
        assert_eq!(r.expect_skipped(), 0);
    }

    /// 三步纯 sleep 的流程：不碰窗口，可以在无人值守下跑。
    fn flow_of_sleeps(n: usize) -> Flow {
        let steps = (0..n)
            .map(|i| crate::flow::Step {
                note: format!("第 {} 步", i + 1),
                pre: Pre::None,
                action: Action::Sleep { ms: 1 },
                expect: Expect::None,
                origin: None,
            })
            .collect();
        Flow {
            kind: crate::flow::FLOW_KIND.to_string(),
            version: crate::flow::FLOW_VERSION,
            name: "sleeps".into(),
            description: String::new(),
            step_timeout_ms: 1000,
            steps,
        }
    }

    #[test]
    fn from_skips_earlier_steps_without_running_them() {
        let report = run(&flow_of_sleeps(4), &RunOptions { dry_run: false, from: Some(3) });
        assert!(report.ok, "{:?}", report.error);
        assert_eq!(report.steps.len(), 4, "被跳过的步骤也要出现在报告里");
        assert!(report.steps[0].skipped, "第 1 步应跳过");
        assert!(report.steps[1].skipped, "第 2 步应跳过");
        assert!(!report.steps[2].skipped, "第 3 步应执行");
        assert!(!report.steps[3].skipped, "第 4 步应执行");
        assert!(report.steps[0].pre.contains("跳过"), "跳过要说清原因：{}", report.steps[0].pre);
        assert_eq!(report.steps[0].elapsed_ms, 0, "跳过的不该有耗时");
    }

    #[test]
    fn from_out_of_range_is_reported_not_silently_ignored() {
        // 静默按 1 处理会让人以为"从中间跑了"，实际跑的是全场
        for bad in [0usize, 5] {
            let report = run(&flow_of_sleeps(4), &RunOptions { dry_run: false, from: Some(bad) });
            assert!(!report.ok, "--from {bad} 应失败");
            assert!(report.steps.is_empty(), "越界时不该执行任何步骤");
            let err = report.error.expect("要说清原因");
            assert!(err.contains("越界"), "{err}");
        }
    }

    #[test]
    fn from_none_runs_everything() {
        let report = run(&flow_of_sleeps(2), &RunOptions::default());
        assert!(report.ok);
        assert!(report.steps.iter().all(|s| !s.skipped));
    }

    /// 一份"期望必不成立"的流程：文件不存在，也不会有任何步骤去创建它。
    ///
    /// 用它区分试运行与真跑：同一个文件，试运行必须通过（结构没问题），
    /// 真跑必须失败（期望不成立）。
    fn flow_with_impossible_expect() -> Flow {
        crate::flow::parse(
            r#"{ "kind":"taiben/flow","version":1,"steps":[
                { "pre":{"kind":"sleep","ms":1},
                  "action":{"kind":"sleep","ms":1},
                  "expect":{"kind":"file","path":"%TEMP%\\taiben-never-exists-zzz.txt"} } ] }"#,
        )
        .expect("测试流程应能解析")
    }

    #[test]
    fn dry_run_does_not_judge_expectations() {
        // 试运行回答"这份流程在结构上能不能跑"，不是"此刻机器满不满足期望"。
        // 判了期望就会有两个方向的假结论：干净机器上假失败、有残留时假通过。
        let report = run(&flow_with_impossible_expect(), &RunOptions { dry_run: true, from: None });
        assert!(report.ok, "试运行不该因为期望不成立而失败");
        assert_eq!(report.expect_failed(), 0, "试运行不能报'期望不成立'");
        assert_eq!(report.expect_skipped(), 1, "要说清楚'这条没验证'");
        assert!(
            report.steps[0].expect.is_none(),
            "未验证 ≠ 通过，不能填一个 ok:true 的 Outcome"
        );
        assert!(report.steps[0].expect_skipped);
    }

    #[test]
    fn real_run_still_fails_on_broken_expectation() {
        // 放宽试运行，绝不能顺带放宽真跑
        let report = run(&flow_with_impossible_expect(), &RunOptions::default());
        assert!(!report.ok, "真跑必须失败");
        assert_eq!(report.expect_failed(), 1);
        assert_eq!(report.expect_skipped(), 0);
    }

    /// 标记文件路径：放在工程内固定目录（不用 TEMP，避免和别的测试抢同一个文件名）。
    fn probe_path(name: &str) -> std::path::PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target-test-tmp");
        std::fs::create_dir_all(&dir).expect("建测试目录");
        dir.join(name)
    }

    #[test]
    fn dry_run_never_executes_programs() {
        // 标记文件：`until` 里的 shell 会写一个文件。
        // 试运行的定义是"**不产生副作用**"，所以这个程序一次都不能被调用。
        let probe = probe_path("dryrun-probe.txt");
        let _ = std::fs::remove_file(&probe);
        assert!(!probe.exists(), "前置：标记文件必须不存在");

        let json = format!(
            r#"{{ "kind":"taiben/flow","version":1,"steps":[
                {{ "pre":{{"kind":"until","expect":{{"kind":"shell","program":"cmd.exe",
                     "args":["/c","echo SIDE>{}"]}},"timeoutMs":200}},
                  "action":{{"kind":"sleep","ms":1}} }} ] }}"#,
            probe.to_string_lossy().replace('\\', "\\\\")
        );
        let flow = crate::flow::parse(&json).expect("测试流程应能解析");
        let report = run(&flow, &RunOptions { dry_run: true, from: None });

        assert!(
            !probe.exists(),
            "试运行执行了 until 里的 shell 程序（标记文件被写出来了）"
        );
        assert!(report.ok, "跳过探测不该让试运行失败");
        let desc = &report.steps[0].pre;
        assert!(
            desc.contains("未探测"),
            "要明确告诉用户「没探测」，而不是假装成立/不成立：{desc}"
        );
    }

    #[test]
    fn dry_run_still_probes_read_only_expects() {
        // 另一面：只读的期望该保留探测——"当前成立/不成立"正是试运行的价值
        let json = r#"{ "kind":"taiben/flow","version":1,"steps":[
            { "pre":{"kind":"until","expect":{"kind":"file","path":"%TEMP%\\taiben-never-exists-zzz.txt"},"timeoutMs":200},
              "action":{"kind":"sleep","ms":1} } ] }"#;
        let flow = crate::flow::parse(json).expect("测试流程应能解析");
        let report = run(&flow, &RunOptions { dry_run: true, from: None });
        let desc = &report.steps[0].pre;
        assert!(report.ok, "探测不成立也不该判失败");
        assert!(desc.contains("当前不成立"), "只读期望应给出当前状态：{desc}");
    }

    #[test]
    fn window_free_steps_do_not_resolve_a_foreground_window() {
        // 纯 shell 流程不需要窗口：少一个隐含前提，无人值守才不会被
        // "没有前台窗口 / 前台是本程序自己"这种条件挡住。
        let flow = crate::flow::parse(
            r#"{ "kind":"taiben/flow","version":1,"steps":[
                { "action":{"kind":"shell","program":"cmd.exe","args":["/c","exit 0"]} } ] }"#,
        )
        .expect("测试流程应能解析");

        let report = run(&flow, &RunOptions::default());
        let s = &report.steps[0];
        assert!(report.ok, "纯 shell 步骤应通过：{:?}", s.error);
        assert!(s.target.is_none(), "不该解析前台窗口：{:?}", s.target);
        assert!(s.env.is_none(), "没有目标就不该探测输入环境");
        assert!(s.pre.contains("不需要窗口"), "前置描述要说清楚：{}", s.pre);
    }

    #[test]
    fn clipboard_and_sleep_steps_also_need_no_window() {
        // 这条流程会写剪贴板，而剪贴板是全局资源：
        // 和其它碰剪贴板的测试串行，否则并行跑时会互相踩（实测全量跑偶发失败、单跑必过）。
        let _guard = crate::input::clipboard::test_lock();
        let flow = crate::flow::parse(
            r#"{ "kind":"taiben/flow","version":3,"steps":[
                { "action":{"kind":"clipboard","text":"taiben-needs-no-window"} },
                { "action":{"kind":"sleep","ms":1} } ] }"#,
        )
        .expect("测试流程应能解析");
        let report = run(&flow, &RunOptions::default());
        assert!(report.ok);
        assert!(report.steps.iter().all(|s| s.target.is_none()));
    }

    #[test]
    fn typing_steps_still_require_a_window() {
        // 反面不能忘：`text` / `keys` 仍然要前台窗口，否则键会送到随机窗口
        let flow = crate::flow::parse(
            r#"{ "kind":"taiben/flow","version":1,"steps":[
                { "action":{"kind":"keys","keys":"enter"} } ] }"#,
        )
        .expect("测试流程应能解析");
        // 不需要真的成功（测试机的前台可能是任何东西），只要它"确实去找窗口"：
        // 要么拿到 hwnd，要么因前台问题失败——两者都说明这一步不是 window-free。
        let report = run(&flow, &RunOptions { dry_run: true, from: None });
        let s = &report.steps[0];
        assert!(
            s.target.is_some() || s.error.is_some(),
            "输入类步骤必须解析窗口：target={:?} error={:?}",
            s.target,
            s.error
        );
    }

    #[test]
    fn unexpanded_use_is_an_error_not_a_silent_skip() {
        // 防御分支：如果有人绕过 compose::load 直接把带 use 的流程交给执行器，
        // 宁可报错也不要"看起来跑过了"
        let err = do_action(
            &Action::Use {
                flow: "x.taiben.json".into(),
            },
            None,
            None,
        )
        .unwrap_err();
        assert!(err.contains("没有被展开"), "{err}");
    }
}
