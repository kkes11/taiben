//! 流程组合：把 `use` 引用**在加载期**展开成一只平铺的步骤序列。
//!
//! # 为什么是"加载期"而不是"运行期"
//!
//! Ansible 的 `include_tasks`（运行期）与 `import_tasks`（解析期）踩过的区别很清楚：
//! 运行期展开意味着"子流程写错了"要等跑到那一步才知道。台本的整个卖点是
//! **执行前就把错查出来**（`validate`），所以这里选解析期：`load` 返回的
//! `Flow` 里已经没有任何 `use`，`validate` / `run` / `--dry-run` 全部看到同一棵平铺的树。
//!
//! # 三条严谨性
//!
//! - **路径基准是"包含它的文件所在目录"**，不是 cwd。cwd 会随启动方式变，
//!   而流程文件之间的相对关系是稳定的。
//! - **循环必须显式检测**：A→B→A 不做检测就是无限递归，栈溢出比报错难查得多。
//! - **深度上限**：不是所有无限递归都是环（例如按变量生成的文件名），
//!   上限比"相信不会写错"可靠。
//!
//! # 子流程的 `stepTimeoutMs`
//!
//! 每个文件自己的默认超时只作用于**它自己那几步**（展开时把 `None` 填成它的默认值）。
//! 否则一份子流程被别处引用后，超时会被外层的默认值悄悄顶掉——这种"配置被静默覆盖"
//! 正是要避免的失败模式。

use std::path::{Path, PathBuf};

use crate::flow::{self, Action, Flow, Pre, Step};

/// 最多允许多少层流程文件（含最外层）。
///
/// 8 层足够表达"总流程 → 场景 → 子场景 → 公共动作"；再多通常是环写歪了。
pub const MAX_DEPTH: usize = 8;

/// 流程文件的后缀，用于把文件名变成日志里的短标签。
pub const FLOW_SUFFIX: &str = ".taiben.json";

/// 加载栈的一层：`canon` 用于判重（`.\a` / `a` / 大小写 / `..` 都归一），
/// `shown` 用于报错与标签（保留人写的路径，不然日志里全是 `\\?\C:\...`）。
struct Frame {
    canon: PathBuf,
    shown: PathBuf,
}

/// 读入一份流程，展开所有 `use`，返回**平铺后**的流程。
///
/// `path` 可以是相对路径（相对当前目录）；`use` 里的相对路径则以
/// **包含它的流程文件所在目录**为基准。
pub fn load(path: &str) -> Result<Flow, String> {
    let expanded = flow::expand_path(path);
    let abs = if Path::new(&expanded).is_absolute() {
        PathBuf::from(&expanded)
    } else {
        let cwd = std::env::current_dir()
            .map_err(|e| format!("拿不到当前目录，无法解析相对路径 {path}：{e}"))?;
        cwd.join(&expanded)
    };
    let mut stack: Vec<Frame> = Vec::new();
    // origin / 报错里的标签一律相对**主流程所在目录**，这样同名子流程也分得清，
    // 而且短到能一眼看完（绝对路径会占满一行）。
    let root_dir = abs.parent().map(Path::to_path_buf).unwrap_or_default();
    load_at(&abs, &mut stack, &root_dir)
}

/// 递归加载一个文件。
fn load_at(abs: &Path, stack: &mut Vec<Frame>, root_dir: &Path) -> Result<Flow, String> {
    let text = std::fs::read_to_string(abs)
        .map_err(|e| format!("读不到流程文件：{}\n  {e}", abs.display()))?;
    let flow = flow::parse(&text)
        .map_err(|e| format!("{}\n  文件：{}", e, abs.display()))?;

    // 每个文件都先自查：子流程里的错必须在它自己的文件上被指出来
    let issues = flow.validate();
    if !issues.is_empty() {
        let mut msg = format!("流程文件有问题：{}", abs.display());
        for i in &issues {
            msg.push_str(&format!("\n   · {i}"));
        }
        return Err(msg);
    }

    // 循环检测用规范路径：`.\a` 与 `a`、大小写差异、`..` 都要被认成同一个文件
    let canon = std::fs::canonicalize(abs).unwrap_or_else(|_| abs.to_path_buf());
    if let Some(pos) = stack.iter().position(|f| f.canon == canon) {
        let mut chain: Vec<String> = stack[pos..]
            .iter()
            .map(|f| rel_label(&f.shown, root_dir))
            .collect();
        chain.push(rel_label(abs, root_dir));
        return Err(format!(
            "循环引用：{}（use 不能直接或间接引用自己）",
            chain.join(" → ")
        ));
    }
    if stack.len() >= MAX_DEPTH {
        let mut chain: Vec<String> = stack
            .iter()
            .map(|f| rel_label(&f.shown, root_dir))
            .collect();
        chain.push(rel_label(abs, root_dir));
        return Err(format!(
            "嵌套超过 {MAX_DEPTH} 层（疑似无限递归）：{}",
            chain.join(" → ")
        ));
    }

    stack.push(Frame {
        canon,
        shown: abs.to_path_buf(),
    });
    let expanded = expand(&flow, abs, stack, root_dir);
    stack.pop();
    let mut steps = expanded?;

    // 本文件自己的默认超时只负责自己那几步
    let default_ms = flow.step_timeout_ms;
    for s in steps.iter_mut() {
        match &mut s.pre {
            Pre::Foreground { timeout_ms, .. } | Pre::Until { timeout_ms, .. }
                if timeout_ms.is_none() =>
            {
                *timeout_ms = Some(default_ms);
            }
            _ => {}
        }
    }

    Ok(Flow { steps, ..flow })
}

/// 展开一份流程的步骤；`use` 就地替换成子流程的步骤。
///
/// 这里负责两件事：给子步骤打 `origin`，以及给子流程的错误**一层层加上引用链**。
/// 后者放在这里而不是 `load_at` 里，是为了让三层嵌套的失败也能看到完整链条：
/// `A 第5步 → B 第1步 → 读不到 C`。
fn expand(
    flow: &Flow,
    abs: &Path,
    stack: &mut Vec<Frame>,
    root_dir: &Path,
) -> Result<Vec<Step>, String> {
    let dir = abs.parent().map(Path::to_path_buf).unwrap_or_default();
    let label = rel_label(abs, root_dir);
    // 主流程自己的步骤没有 origin；只有子流程里的步骤才需要"从哪来"
    let is_subflow = stack.len() > 1;
    let mut out: Vec<Step> = Vec::new();

    for (i, step) in flow.steps.iter().enumerate() {
        let n = i + 1;
        match &step.action {
            Action::Use { flow: child } => {
                let raw = flow::expand_path(child);
                let child_abs = if Path::new(&raw).is_absolute() {
                    PathBuf::from(&raw)
                } else {
                    dir.join(&raw)
                };
                let sub = load_at(&child_abs, stack, root_dir)
                    .map_err(|e| decorate(&label, n, e))?;
                // 子步骤的 origin 已在它自己那一层填好（指到最内层那份文件），不要覆盖
                out.extend(sub.steps);
            }
            _ => {
                let mut s = step.clone();
                if is_subflow {
                    s.origin = Some(format!("{label} 第{n}步"));
                }
                out.push(s);
            }
        }
    }

    Ok(out)
}

/// 给错误加上"谁引用了我、在第几步"——每往上一层加一行，最外层在最上面。
fn decorate(label: &str, step: usize, msg: String) -> String {
    format!("（由 {label} 第 {step} 步 use 引用）\n{msg}")
}

/// 日志/报错里的标签：相对主流程目录去掉 `.taiben.json`。
///
/// `common\ensure-flag`（短、能一眼看完）而不是 `ensure-flag`（同名会混）或
/// 绝对路径（一行放不下）。不在主流程目录下的文件才用绝对路径。
fn rel_label(p: &Path, root_dir: &Path) -> String {
    let shown = p.strip_prefix(root_dir).unwrap_or(p);
    let name = shown.display().to_string().replace('/', "\\");
    match name.strip_suffix(FLOW_SUFFIX) {
        Some(stem) => stem.to_string(),
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// 每个测试一个独立目录：测试并行跑时共用目录会互相踩。
    struct Sandbox {
        dir: PathBuf,
    }

    impl Sandbox {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "taiben-compose-{}-{tag}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("建测试目录");
            Self { dir }
        }

        fn w(&self, rel: &str, body: &str) -> PathBuf {
            let p = self.dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("建子目录");
            }
            fs::write(&p, body).expect("写测试文件");
            p
        }

        fn s(&self, rel: &str) -> String {
            self.dir.join(rel).to_string_lossy().to_string()
        }

        /// 一份流程，步骤由调用方给 JSON 片段（版本 3：同时满足 use 与 v0.4 新 expect）
        fn flow(&self, rel: &str, steps: &str) -> String {
            let body = format!(
                r#"{{"kind":"taiben/flow","version":3,"steps":[{steps}]}}"#
            );
            self.w(rel, &body);
            self.s(rel)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn sleep_step() -> &'static str {
        r#"{"action":{"kind":"sleep","ms":1}}"#
    }

    #[test]
    fn expands_use_into_flat_steps() {
        let sb = Sandbox::new("flat");
        sb.flow("child.taiben.json", sleep_step());
        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"sleep","ms":1}},{"action":{"kind":"use","flow":"child.taiben.json"}}"#,
        );

        let f = load(&main).unwrap();
        assert_eq!(f.steps.len(), 2, "1 个自有步骤 + 子流程 1 步");
        assert!(f.steps.iter().all(|s| !matches!(s.action, Action::Use { .. })), "展开后不应残留 use");
        assert_eq!(f.steps[0].origin, None, "顶层步骤没有 origin");
        assert_eq!(f.steps[1].origin.as_deref(), Some("child 第1步"));
    }

    #[test]
    fn nested_uses_are_flattened_in_order() {
        let sb = Sandbox::new("nested");
        sb.flow("c.taiben.json", sleep_step());
        sb.flow(
            "b.taiben.json",
            r#"{"action":{"kind":"sleep","ms":1}},{"action":{"kind":"use","flow":"c.taiben.json"}}"#,
        );
        let main = sb.flow(
            "a.taiben.json",
            r#"{"action":{"kind":"use","flow":"b.taiben.json"}},{"action":{"kind":"sleep","ms":1}}"#,
        );

        let f = load(&main).unwrap();
        assert_eq!(f.steps.len(), 3, "b 的 1 步 + c 的 1 步 + a 的 1 步");
        // 顺序：b 自有步 → c 的步 → a 自有步
        assert_eq!(f.steps[0].origin.as_deref(), Some("b 第1步"));
        assert_eq!(f.steps[1].origin.as_deref(), Some("c 第1步"), "最内层来源优先");
        assert_eq!(f.steps[2].origin, None);
    }

    #[test]
    fn relative_to_including_file_not_cwd() {
        // 子流程在 sub/ 里，而 cwd（仓库根）里没有这个名字的文件。
        // 若实现用 cwd 解析，这个用例会失败——这正是本用例要守住的判据。
        let sb = Sandbox::new("relative");
        sb.flow("sub/child.taiben.json", sleep_step());
        let main = sb.flow(
            "sub/main.taiben.json",
            r#"{"action":{"kind":"use","flow":"child.taiben.json"}}"#,
        );
        assert!(!std::path::Path::new("child.taiben.json").exists(), "前提：cwd 里没有这个文件");

        let f = load(&main).unwrap();
        assert_eq!(f.steps.len(), 1);
        assert_eq!(f.steps[0].origin.as_deref(), Some("child 第1步"));
    }

    #[test]
    fn missing_child_names_parent_and_step() {
        let sb = Sandbox::new("missing");
        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"sleep","ms":1}},{"action":{"kind":"use","flow":"nope.taiben.json"}}"#,
        );
        let err = load(&main).unwrap_err();
        assert!(err.contains("第 2 步"), "要点出引用位置：{err}");
        assert!(err.contains("nope.taiben.json"), "要点出目标路径：{err}");
        assert!(err.contains("由 main 第 2 步 use 引用"), "要点出包含方：{err}");
    }

    #[test]
    fn invalid_child_json_names_child_file() {
        let sb = Sandbox::new("badjson");
        sb.w("child.taiben.json", "{ this is not json }");
        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"use","flow":"child.taiben.json"}}"#,
        );
        let err = load(&main).unwrap_err();
        assert!(err.contains("child.taiben.json"), "{err}");
        assert!(err.contains("解析失败"), "{err}");
    }

    #[test]
    fn child_validation_issue_names_child_file() {
        let sb = Sandbox::new("badchild");
        // 子流程里 `text` 既没文本也没 submit → 校验必然报错
        sb.flow("child.taiben.json", r#"{"action":{"kind":"text","text":""}}"#);
        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"use","flow":"child.taiben.json"}}"#,
        );
        let err = load(&main).unwrap_err();
        assert!(err.contains("child.taiben.json"), "{err}");
        assert!(err.contains("什么都不会做"), "{err}");
    }

    #[test]
    fn cycle_is_detected() {
        let sb = Sandbox::new("cycle");
        // a → b → a
        sb.flow(
            "a.taiben.json",
            r#"{"action":{"kind":"use","flow":"b.taiben.json"}}"#,
        );
        let a = sb.s("a.taiben.json");
        sb.flow(
            "b.taiben.json",
            r#"{"action":{"kind":"use","flow":"a.taiben.json"}}"#,
        );
        let err = load(&a).unwrap_err();
        assert!(err.contains("循环引用"), "{err}");
        assert!(err.contains("a → b → a"), "链条要完整（不能只说'有循环'）：{err}");
    }

    #[test]
    fn self_cycle_is_detected() {
        let sb = Sandbox::new("self");
        let a = sb.flow(
            "a.taiben.json",
            r#"{"action":{"kind":"use","flow":"a.taiben.json"}}"#,
        );
        let err = load(&a).unwrap_err();
        assert!(err.contains("循环引用") && err.contains("a → a"), "{err}");
    }

    #[test]
    fn depth_limit_is_enforced() {
        let sb = Sandbox::new("depth");
        // 11 层链：超过 8 层上限
        for i in 0..11 {
            let body = if i == 10 {
                r#"{"action":{"kind":"sleep","ms":1}}"#.to_string()
            } else {
                format!(
                    r#"{{"action":{{"kind":"use","flow":"f{}.taiben.json"}}}}"#,
                    i + 1
                )
            };
            sb.flow(&format!("f{i}.taiben.json"), &body);
        }
        let err = load(&sb.s("f0.taiben.json")).unwrap_err();
        assert!(err.contains(&format!("超过 {MAX_DEPTH} 层")), "{err}");
    }

    #[test]
    fn use_with_pre_is_rejected() {
        let sb = Sandbox::new("usepre");
        sb.flow("child.taiben.json", sleep_step());
        let main = sb.flow(
            "main.taiben.json",
            r#"{"pre":{"kind":"sleep","ms":1},"action":{"kind":"use","flow":"child.taiben.json"}}"#,
        );
        let err = load(&main).unwrap_err();
        assert!(err.contains("带了 pre"), "{err}");
    }

    #[test]
    fn use_with_expect_is_rejected() {
        let sb = Sandbox::new("useexpect");
        sb.flow("child.taiben.json", sleep_step());
        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"use","flow":"child.taiben.json"},"expect":{"kind":"none"}}"#,
        );
        // expect.none 等于没写，不该报错
        assert!(load(&main).is_ok(), "expect: none 不应被判成'带了 expect'");

        let main2 = sb.flow(
            "main2.taiben.json",
            r#"{"action":{"kind":"use","flow":"child.taiben.json"},"expect":{"kind":"file","path":"x"}}"#,
        );
        let err = load(&main2).unwrap_err();
        assert!(err.contains("带了 expect"), "{err}");
    }

    #[test]
    fn empty_use_path_is_rejected() {
        let sb = Sandbox::new("emptyuse");
        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"use","flow":"  "}}"#,
        );
        let err = load(&main).unwrap_err();
        assert!(err.contains("flow 是空的"), "{err}");
    }

    #[test]
    fn absolute_use_path_works() {
        let sb = Sandbox::new("abs");
        let child = sb.flow("elsewhere/child.taiben.json", sleep_step());
        let json = format!(
            r#"{{"kind":"taiben/flow","version":2,"steps":[{{"action":{{"kind":"use","flow":"{}"}}}}]}}"#,
            child.replace('\\', "\\\\")
        );
        let main = sb.w("main.taiben.json", &json);
        let f = load(&main.to_string_lossy()).unwrap();
        assert_eq!(f.steps.len(), 1);
        let origin = f.steps[0].origin.as_deref().unwrap_or("");
        assert!(
            origin.contains("elsewhere") && origin.contains("child"),
            "标签应相对主流程目录、能区分目录：{origin}"
        );
    }

    #[test]
    fn same_filename_in_different_dirs_is_distinguishable() {
        // 真实缺口：两处都有 sub.taiben.json 时，只留文件名就分不清
        let sb = Sandbox::new("samename");
        sb.flow("x/sub.taiben.json", sleep_step());
        sb.flow("y/sub.taiben.json", sleep_step());
        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"use","flow":"x/sub.taiben.json"}},{"action":{"kind":"use","flow":"y/sub.taiben.json"}}"#,
        );
        let f = load(&main).unwrap();
        let a = f.steps[0].origin.clone().unwrap_or_default();
        let b = f.steps[1].origin.clone().unwrap_or_default();
        assert_ne!(a, b, "同名不同目录必须能区分：{a} vs {b}");
        assert!(a.contains("x\\sub"), "{a}");
        assert!(b.contains("y\\sub"), "{b}");
    }

    #[test]
    fn nested_error_keeps_full_reference_chain() {
        // A 引用 B、B 引用一个不存在的文件：错误里要同时看到 A 与 B 的步骤号
        let sb = Sandbox::new("chain");
        sb.flow(
            "b.taiben.json",
            r#"{"action":{"kind":"use","flow":"nope.taiben.json"}}"#,
        );
        let a = sb.flow(
            "a.taiben.json",
            r#"{"action":{"kind":"sleep","ms":1}},{"action":{"kind":"sleep","ms":1}},{"action":{"kind":"use","flow":"b.taiben.json"}}"#,
        );
        let err = load(&a).unwrap_err();
        assert!(err.contains("由 a 第 3 步 use 引用"), "外层引用点丢了：{err}");
        assert!(err.contains("由 b 第 1 步 use 引用"), "内层引用点丢了：{err}");
        assert!(err.contains("nope.taiben.json"), "{err}");
    }

    #[test]
    fn subflow_default_timeout_applies_to_its_own_steps() {
        let sb = Sandbox::new("timeout");
        // 子流程声明 4321 ms，某步的 pre.foreground 没写 timeoutMs
        sb.w(
            "child.taiben.json",
            r#"{"kind":"taiben/flow","version":1,"stepTimeoutMs":4321,"steps":[
                 {"pre":{"kind":"foreground","match":"ConsoleWindowClass"},
                  "action":{"kind":"sleep","ms":1}}]}"#,
        );        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"use","flow":"child.taiben.json"}}"#,
        );
        let f = load(&main).unwrap();
        match &f.steps[0].pre {
            Pre::Foreground { timeout_ms, .. } => {
                assert_eq!(*timeout_ms, Some(4321), "子流程的默认超时不能被外层顶掉")
            }
            other => panic!("pre 应该是 foreground：{other:?}"),
        }
    }

    #[test]
    fn subflow_with_new_expect_expands() {
        // 组合与 v0.4 新 expect 必须能一起用：展开后 expect 原样保留，origin 照旧
        let sb = Sandbox::new("newexpect");
        sb.flow(
            "child.taiben.json",
            r#"{"action":{"kind":"sleep","ms":1},"expect":{"kind":"process","name":"notepad.exe"}}"#,
        );
        let main = sb.flow(
            "main.taiben.json",
            r#"{"action":{"kind":"use","flow":"child.taiben.json"}}"#,
        );
        let f = load(&main).unwrap();
        assert_eq!(f.steps.len(), 1);
        assert!(
            matches!(f.steps[0].expect, crate::flow::Expect::Process { .. }),
            "子流程的 expect 应原样保留：{:?}",
            f.steps[0].expect
        );
        assert_eq!(f.steps[0].origin.as_deref(), Some("child 第1步"));
    }

    #[test]
    fn flow_name_and_description_survive() {
        let sb = Sandbox::new("header");
        let main = sb.w(
            "main.taiben.json",
            r#"{"kind":"taiben/flow","version":1,"name":"我的流程","description":"说明","steps":[
                 {"action":{"kind":"sleep","ms":1}}]}"#,
        );
        let f = load(main.to_str().unwrap()).unwrap();
        assert_eq!(f.name, "我的流程");
        assert_eq!(f.description, "说明");
        assert_eq!(f.steps[0].note, "", "note 为空时也应是空串而不是缺字段报错");
    }

    #[test]
    fn expanded_steps_are_not_labelled_for_root() {
        let sb = Sandbox::new("rootorigin");
        let main = sb.flow("main.taiben.json", sleep_step());
        let f = load(&main).unwrap();
        assert!(f.steps[0].origin.is_none());
    }
}
