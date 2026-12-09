//! 流程文件：`pre` / `action` / `expect` 三段式。
//!
//! # 为什么是这三段
//!
//! 流程文件如果只有"做什么"（文本 + 组合键 + 等待），"做对了没有"就只能靠人看。
//! 一个下午就出了三种"看起来成功"：`hELLO wORLD`（CapsLock 反转）、
//! `Hello World␠`（echo 多一个空格）、`HelloWorld)`（输入法吃掉空格、标点变全角）。
//!
//! 台本把"期望什么"写进文件，让流程**自证成功**。
//!
//! # 严格性
//!
//! - `deny_unknown_fields`：写错字段名会**报错**，不会被静默忽略
//! - `kind` 必须精确匹配，`version` 高于本程序支持 → 拒绝（而不是忽略不认识的字段）
//! - 组合键在解析期就校验（`Ctrl+` 这种半截写法在这里就该失败，不用等跑到第 8 步）
//!
//! 这些严格性来自一条教训：格式里漏一个字段，语义就会被**静默丢弃**。

use serde::{Deserialize, Serialize};

/// 流程文件的 `kind` 标记。
pub const FLOW_KIND: &str = "taiben/flow";
/// 本程序支持的格式版本。
///
/// # 为什么是 3
///
/// - 1 = v0.1/v0.2 的词汇（pre / action / expect）
/// - 2 = 新增流程组合（`action.use`）
/// - 3 = 新增 `expect.clipboard` / `expect.process`
///
/// # 版本号到底能做什么、不能做什么
///
/// **不能**：让不认识新变体的程序给出「请升级 taiben」的提示。它读到新变体时，
/// serde 在 `validate()` 之前就死了（`unknown variant`），永远走不到版本检查。
/// 所以"升版本就能触发升级提示"这个想法是错的——升版本只是把
/// 「用了哪个特性」和「声明的版本」绑在一起。
///
/// **能**：让**本程序**在写错版本时明确指出该写几（见 `validate`）；
/// 以及未来若有**不引入新变体**的演进（新增可选字段/取值），版本守卫才真正生效。
pub const FLOW_VERSION: u32 = 3;

/// `use` 要求的最低版本。
pub const MIN_VERSION_FOR_USE: u32 = 2;
/// `expect.clipboard` / `expect.process` 要求的最低版本。
pub const MIN_VERSION_FOR_NEW_EXPECT: u32 = 3;
/// `pre` 的默认等待上限。
pub const DEFAULT_STEP_TIMEOUT_MS: u64 = 15_000;

fn default_timeout() -> u64 {
    DEFAULT_STEP_TIMEOUT_MS
}

/// 一份流程。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Flow {
    /// 固定 `"taiben/flow"`
    pub kind: String,
    /// 格式版本
    pub version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// 每个 `pre` 的默认等待上限（毫秒）
    #[serde(default = "default_timeout")]
    pub step_timeout_ms: u64,
    pub steps: Vec<Step>,
}

/// 一步 = 前置条件 + 动作 + 期望。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Step {
    /// 这一步在做什么（只用于日志，可空）
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub pre: Pre,
    pub action: Action,
    #[serde(default)]
    pub expect: Expect,
    /// 这一步来自哪个子流程文件的第几步（`use` 展开时填写；顶层步骤是 `None`）。
    ///
    /// 不参与序列化：流程文件里没有这个字段，它只存在于**展开后**的内存结构里。
    /// 用途是失败时能直接指回"该改哪个文件的哪一步"——展开之后步骤编号已经
    /// 不是原来那份文件里的编号了，没有这个字段就找不到源头。
    #[serde(skip)]
    pub origin: Option<String>,
}

/// 前置条件：**"我现在可以安全地送键了吗"**。
///
/// 注意它的语义不是"某个窗口存在"，而是"键送出去会落在预期的地方"。
/// 把等待做成独立字段，判定逻辑就会反复摇摆（类名 → 只等新窗口 → 看前台）；
/// 台本把它定义成"能否解析出交付目标"，所以只有一种正确判定：**看前台**。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Pre {
    /// 不等
    None,
    /// 固定延时
    Sleep { ms: u64 },
    /// 等前台窗口匹配（键只会送给前台，所以这是唯一可靠的判定）
    Foreground {
        #[serde(rename = "match")]
        pattern: String,
        /// 覆盖流程级的 `stepTimeoutMs`
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    /// **通用等待**：反复检查一个期望，直到它成立。
    ///
    /// 这比 `foreground` 更通用：等文件出现、等剪贴板变化、等某个命令返回 0，
    /// 全都用同一套词汇表达。判据也从"我猜它准备好了"变成"**客观条件已满足**"。
    ///
    /// 注意：它等待的是**期望成立**，所以"超时"意味着"这个条件一直没满足"，
    /// 报错里会带上最后一次不成立的具体原因——那通常就是排查的入口。
    Until {
        /// 要等到它成立的期望
        expect: Expect,
        #[serde(default)]
        timeout_ms: Option<u64>,
        /// 两次检查之间的间隔（默认 200 ms）
        #[serde(default)]
        interval_ms: Option<u64>,
    },
}

impl Default for Pre {
    fn default() -> Self {
        Pre::None
    }
}

/// 动作。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Action {
    /// 输入一段文本；`submit` 非空时随后按这个组合键
    Text {
        text: String,
        /// 例如 `Enter`
        #[serde(default)]
        submit: String,
    },
    /// 只注入组合键
    Keys { keys: String },
    /// 睡眠
    Sleep { ms: u64 },
    /// 把匹配的窗口拿到前台
    Focus {
        #[serde(rename = "match")]
        pattern: String,
    },
    /// **启动一个程序**（不经过键盘）。
    ///
    /// 和 `text` 的分工：`text` 是"往某个界面里打字"，`shell` 是"直接让系统跑一个程序"。
    /// 能直接用 `shell` 的就别用打字——打字依赖焦点、输入法、大小写，而 `shell` 不受这些影响。
    Shell {
        /// 可执行文件（会自动走 PATH 解析）
        program: String,
        #[serde(default)]
        args: Vec<String>,
        /// 等它退出（默认 `true`）。不等的话无法得知结果，只适合启动常驻程序。
        #[serde(default)]
        wait: Option<bool>,
        /// 等待退出的上限；超时会杀掉它。默认 30 秒。
        #[serde(default)]
        timeout_ms: Option<u64>,
        /// 退出码要求（配合 `wait: true`）。默认不要求。
        #[serde(default)]
        expect_exit_code: Option<i32>,
        /// 工作目录
        #[serde(default)]
        cwd: Option<String>,
    },
    /// 把文本放进剪贴板（之后可以用 `keys: "Ctrl+V"` 粘贴，或留给用户手工粘贴）
    Clipboard { text: String },

    /// **引用另一份流程**（流程组合）。
    ///
    /// 它只活在**加载期**：`compose::load` 会把它替换成那份流程的全部步骤，
    /// 执行器永远看不到它。这样 `validate` 就能在**不执行**的前提下查完整棵树，
    /// 而不是等跑到第 8 步才发现子流程写错了。
    ///
    /// 路径以**包含它的文件所在目录**为基准（不是 cwd——cwd 会随启动方式变），支持 `%VAR%`；绝对路径原样使用。
    ///
    /// 语义是"就地插入一组步骤"，所以这个步骤**不允许带 `pre` / `expect`**：
    /// 前置条件与自证由子流程自己负责（一份子流程必须能独立自证，才有复用价值）。
    /// 把鼠标移到屏幕坐标（**物理像素**）。
    ///
    /// 多显示器用的是整个虚拟桌面的坐标：副屏在主屏左侧时 x 是负数，
    /// 在副屏上方时 y 是负数。坐标不在虚拟桌面内会直接报错。
    Move { x: i32, y: i32 },

    /// 点击鼠标：**先移过去（会自证），再点**。坐标必填。
    ///
    /// 为什么必须给坐标：不给坐标就是"点在光标当前所在处"——那里是什么由屏幕决定，
    /// 写流程的人和跑流程的人都无法预判。**看不出来落点的操作，干脆不提供。**
    ///
    /// 移动会**自证**（回读光标位置）：Windows 会把来自低权限进程的鼠标事件
    /// 静默丢弃（UIPI），不自己验一下就会"看起来点了、其实没点"。
    Click {
        /// 屏幕坐标（物理像素；多屏时按整个虚拟桌面算，副屏在左/上时是负数）
        x: i32,
        y: i32,
        #[serde(default)]
        button: MouseButton,
        /// 连点次数（2 = 双击）
        #[serde(default = "default_click_count")]
        count: u8,
    },

    /// 滚轮：正数向下（垂直）或向右（水平），负数相反。
    Scroll {
        #[serde(default = "default_scroll_notches")]
        notches: i32,
        /// `true` = 横向滚轮
        #[serde(default)]
        horizontal: bool,
    },

    Use { flow: String },
}

fn default_click_count() -> u8 {
    1
}

fn default_scroll_notches() -> i32 {
    3
}

/// 鼠标键。JSON 里写 `"left"` / `"right"` / `"middle"`，不写默认左键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl Action {
    /// 这一步是否**需要往某个窗口送键**。
    ///
    /// 只有 `text` / `keys` 需要：它们把键送进"当前前台"。
    /// `sleep` / `shell` / `clipboard` / `focus` / `use` 都不需要——
    /// 尤其 `shell` 与 `clipboard`，它们和窗口焦点毫无关系。
    ///
    /// # 为什么必须分清
    ///
    /// 执行器解析前置条件时会去找"当前前台"。如果对不需要窗口的步骤也去找，
    /// 无人值守流程就会多出一个假失败：**没有前台窗口**（锁屏、服务会话）或
    /// **前台是本程序自己**（直接从控制台启动）时，明明一步都没送键，流程却报错。
    pub fn needs_window(&self) -> bool {
        matches!(self, Action::Text { .. } | Action::Keys { .. })
    }
}

/// 期望：跑完要验证的东西。
///
/// `None` 表示"不验证"——但 CLI 会在总结里点出"有 N 步没有期望"，
/// 因为**没有期望的步骤只能靠人看**，那正是这个项目要解决的问题。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Expect {
    None,
    /// 检查文件。默认**按字节精确比较**，不吃"看起来一样"这一套。
    File {
        path: String,
        /// 只要求存在（默认 `true`；设成 `false` 表示要求**不存在**）
        #[serde(default)]
        exists: Option<bool>,
        /// 内容精确等于（不做任何 trim）
        #[serde(default)]
        equals: Option<String>,
        /// 内容包含
        #[serde(default)]
        contains: Option<String>,
    },
    /// 检查窗口：前台匹配 / 存在匹配
    Window {
        #[serde(rename = "match")]
        pattern: String,
        /// `true` = 要求存在；`false` = 要求不存在。默认 `true`
        #[serde(default)]
        present: Option<bool>,
    },
    /// 断言**前台**窗口匹配。
    ///
    /// 与 `window` 的区别：`window` 只要求"存在"，这一条要求"就在最前面"。
    /// 想确认"键会送给谁"时用这一条。
    Foreground {
        #[serde(rename = "match")]
        pattern: String,
    },
    /// **跑一个命令，用它当证据**。
    ///
    /// 这是"独立证据通道"：不检查我自己的动作留下了什么，而是让另一个程序去问系统。
    /// 例如"用 shell 查这个端口在不在监听"，比我读自己的日志可信。
    Shell {
        program: String,
        #[serde(default)]
        args: Vec<String>,
        /// 要求的退出码（默认不要求；给出时不一致即失败）
        #[serde(default)]
        exit_code: Option<i32>,
        /// stdout 必须包含
        #[serde(default)]
        stdout_contains: Option<String>,
        /// stdout 必须精确等于（与 `stdoutContains` 互斥）
        #[serde(default)]
        stdout_equals: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
        #[serde(default)]
        cwd: Option<String>,
    },
    /// 断言**剪贴板文本**。
    ///
    /// 和 `action.clipboard` 是一对：写完能自证。也常配合 `pre.until` 等剪贴板变化。
    ///
    /// 语义与 `file` 一致：**按字节精确比较**，不做 trim——"看起来一样"正是要防的东西。
    Clipboard {
        /// 内容精确等于（不做任何 trim）
        #[serde(default)]
        equals: Option<String>,
        /// 内容包含
        #[serde(default)]
        contains: Option<String>,
    },
    /// 断言**进程是否在运行**。
    ///
    /// 只认 exe 名（见 `proc::normalize`）：`notepad` 等价于 `notepad.exe`，
    /// 也接受完整路径（会取 basename）。不做模糊匹配、不按 PID 匹配。
    Process {
        /// 进程的 exe 名（如 `notepad.exe`），大小写不敏感
        name: String,
        /// `true` = 要求在运行（默认）；`false` = 要求没在运行
        #[serde(default)]
        running: Option<bool>,
    },
}

impl Default for Expect {
    fn default() -> Self {
        Expect::None
    }
}

/// 解析流程文件。
///
/// 错误信息带行号列号——因为流程文件是给人写给人改的。
///
/// # 为什么要先去掉 BOM
///
/// 很多 Windows 工具（记事本"另存为 UTF-8"、PowerShell 5.1 的 `Set-Content`、
/// 部分编辑器的默认设置）会在文件开头写 **UTF-8 BOM**（`EF BB BF`）。
/// `serde_json` 只吃纯 JSON，遇到 BOM 会报 `expected value at line 1 column 1`
/// ——这个错误指不到真正的问题，人会以为是文件坏了。
///
/// 所以这里主动剥掉 BOM：**能读就读**，把"BOM 存在"当成无害的编码差异。
pub fn parse(text: &str) -> Result<Flow, String> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let flow: Flow = serde_json::from_str(body)
        .map_err(|e| format!("流程文件解析失败：{e}\n（提示：字段名大小写敏感，未知字段会被拒绝）"))?;
    Ok(flow)
}

impl Flow {
    /// 语义校验：把**所有**问题一次列出来，而不是遇到第一个就返回。
    ///
    /// 一次列全的理由：写流程的人想一次改完，不想"改一个报一个"。
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();

        if self.kind != FLOW_KIND {
            issues.push(format!(
                "kind 必须是 {FLOW_KIND:?}，实际是 {:?}",
                self.kind
            ));
        }
        if self.version > FLOW_VERSION {
            issues.push(format!(
                "version {} 高于本程序支持的 {FLOW_VERSION}（请升级 taiben，而不是忽略新字段）",
                self.version
            ));
        }
        if self.steps.is_empty() {
            issues.push("steps 是空的：一份流程至少要有一个步骤".to_string());
        }
        if self.step_timeout_ms == 0 {
            issues.push("stepTimeoutMs 不能是 0".to_string());
        }

        // 用了 use 就必须声明 version 2；用了新 expect 就必须声明 version 3。
        //
        // 注意这两条**不是**为了给旧程序友好提示（旧程序在 serde 解析阶段就死了，
        // 见 FLOW_VERSION 的注释）。它们的作用是：让"用了哪个特性"
        // 和"声明的版本"一致——写错时本程序能明确指出来。
        let has_use = self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::Use { .. }));
        if has_use && self.version < MIN_VERSION_FOR_USE {
            issues.push(format!(
                "用了 action.use 的流程必须写 \"version\": {MIN_VERSION_FOR_USE}（当前 {}）",
                self.version
            ));
        }

        let has_new_expect = self.steps.iter().any(|s| {
            requires_v3(&s.expect)
                || matches!(&s.pre, Pre::Until { expect, .. } if requires_v3(expect))
        });
        if has_new_expect && self.version < MIN_VERSION_FOR_NEW_EXPECT {
            issues.push(format!(
                "用了 clipboard / process 期望的流程必须写 \"version\": {MIN_VERSION_FOR_NEW_EXPECT}\
                 （当前 {}）：这两个 kind 是 v0.4 才有的",
                self.version
            ));
        }

        for (i, step) in self.steps.iter().enumerate() {
            let n = i + 1;
            match &step.pre {
                Pre::Foreground { pattern, timeout_ms } => {
                    if let Err(e) = crate::pattern::WindowPattern::parse(pattern) {
                        issues.push(format!("第 {n} 步 pre: {e}"));
                    }
                    if matches!(timeout_ms, Some(0)) {
                        issues.push(format!("第 {n} 步 pre.timeoutMs 不能是 0"));
                    }
                }
                Pre::Sleep { ms } if *ms == 0 => {
                    issues.push(format!("第 {n} 步 pre.sleep 的 ms 不能是 0"));
                }
                Pre::Until {
                    expect,
                    timeout_ms,
                    interval_ms,
                } => {
                    validate_expect(expect, &format!("第 {n} 步 pre.until.expect"), &mut issues);
                    if matches!(timeout_ms, Some(0)) {
                        issues.push(format!("第 {n} 步 pre.until.timeoutMs 不能是 0"));
                    }
                    if matches!(interval_ms, Some(0)) {
                        issues.push(format!("第 {n} 步 pre.until.intervalMs 不能是 0"));
                    }
                    if matches!(expect, Expect::None) {
                        issues.push(format!(
                            "第 {n} 步 pre.until 的 expect 是 none：等一个永远成立的条件没有意义"
                        ));
                    }
                }
                _ => {}
            }

            match &step.action {
                Action::Text { text, submit } => {
                    if text.is_empty() && submit.is_empty() {
                        issues.push(format!(
                            "第 {n} 步 action.text 既没有文本也没有 submit：这一步什么都不会做"
                        ));
                    }
                    if !submit.is_empty() {
                        if let Err(e) = crate::input::combo::parse(submit) {
                            issues.push(format!("第 {n} 步 action.submit 无法解析：{e}"));
                        }
                    }
                }
                Action::Keys { keys } => {
                    if let Err(e) = crate::input::combo::parse(keys) {
                        issues.push(format!("第 {n} 步 action.keys 无法解析：{e}"));
                    }
                }
                Action::Sleep { ms } if *ms == 0 => {
                    issues.push(format!("第 {n} 步 action.sleep 的 ms 不能是 0"));
                }
                Action::Focus { pattern } => {
                    if let Err(e) = crate::pattern::WindowPattern::parse(pattern) {
                        issues.push(format!("第 {n} 步 action.focus: {e}"));
                    }
                }
                Action::Shell {
                    program,
                    timeout_ms,
                    expect_exit_code,
                    wait,
                    ..
                } => {
                    if program.trim().is_empty() {
                        issues.push(format!("第 {n} 步 action.shell 的 program 是空的"));
                    }
                    if matches!(timeout_ms, Some(0)) {
                        issues.push(format!("第 {n} 步 action.shell.timeoutMs 不能是 0"));
                    }
                    // 不等退出就无法判断结果，也谈不上退出码要求
                    if expect_exit_code.is_some() && matches!(wait, Some(false)) {
                        issues.push(format!(
                            "第 {n} 步 action.shell 要求了 expectExitCode 但 wait=false：没等它退出，拿不到退出码"
                        ));
                    }
                }
                Action::Use { flow } => {
                    if flow.trim().is_empty() {
                        issues.push(format!("第 {n} 步 action.use 的 flow 是空的"));
                    }
                    // 「就地插入一组步骤」的语义决定它不能带前置/期望：
                    // 否则到底是"引用前等"还是"引用后验"要另立规则，而子流程本该自己自证。
                    if !matches!(step.pre, Pre::None) {
                        issues.push(format!(
                            "第 {n} 步 action.use 带了 pre：子流程自己负责前置条件（等待请单独写一步）"
                        ));
                    }
                    if !matches!(step.expect, Expect::None) {
                        issues.push(format!(
                            "第 {n} 步 action.use 带了 expect：自证由子流程自己负责（别把期望挂在引用上）"
                        ));
                    }
                }
                _ => {}
            }

            validate_expect(&step.expect, &format!("第 {n} 步 expect"), &mut issues);
        }

        issues
    }

    /// 没有期望的步骤数。CLI 会把它报出来——没有期望的步骤只能靠人看。
    pub fn steps_without_expect(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| matches!(s.expect, Expect::None))
            .count()
    }
}

/// 这个期望是否属于"v3 才有的词汇"。
///
/// 单独抽出来是因为它有两种调用点：步骤的 `expect`、`pre.until` 里的 `expect`。
fn requires_v3(expect: &Expect) -> bool {
    matches!(expect, Expect::Clipboard { .. } | Expect::Process { .. })
}

/// 校验一个期望。
///
/// 抽成独立函数是因为它有三种调用点：步骤的 `expect`、`pre.until` 里的 `expect`、
/// 以及将来可能的嵌套。写三遍迟早漂移。
fn validate_expect(expect: &Expect, ctx: &str, issues: &mut Vec<String>) {
    match expect {
        Expect::None => {}
        Expect::File {
            path,
            equals,
            contains,
            ..
        } => {
            if path.trim().is_empty() {
                issues.push(format!("{ctx}.file 的 path 是空的"));
            }
            if equals.is_some() && contains.is_some() {
                issues.push(format!("{ctx}.file 同时给了 equals 和 contains：只能选一个"));
            }
        }
        Expect::Window { pattern, .. } => {
            if let Err(e) = crate::pattern::WindowPattern::parse(pattern) {
                issues.push(format!("{ctx}.window: {e}"));
            }
        }
        Expect::Foreground { pattern } => {
            if let Err(e) = crate::pattern::WindowPattern::parse(pattern) {
                issues.push(format!("{ctx}.foreground: {e}"));
            }
        }
        Expect::Shell {
            program,
            stdout_contains,
            stdout_equals,
            timeout_ms,
            ..
        } => {
            if program.trim().is_empty() {
                issues.push(format!("{ctx}.shell 的 program 是空的"));
            }
            if stdout_contains.is_some() && stdout_equals.is_some() {
                issues.push(format!(
                    "{ctx}.shell 同时给了 stdoutContains 和 stdoutEquals：只能选一个"
                ));
            }
            if matches!(timeout_ms, Some(0)) {
                issues.push(format!("{ctx}.shell.timeoutMs 不能是 0"));
            }
        }
        Expect::Clipboard { equals, contains } => {
            if equals.is_some() && contains.is_some() {
                issues.push(format!(
                    "{ctx}.clipboard 同时给了 equals 和 contains：只能选一个"
                ));
            }
        }
        Expect::Process { name, .. } => {
            if name.trim().is_empty() {
                issues.push(format!("{ctx}.process 的 name 是空的"));
            }
        }
    }
}

/// 展开路径里的 `%VAR%` 与开头的 `~`。
///
/// 为什么需要：流程文件会被人在不同机器/不同用户下用，绝对路径写死就废了。
/// 只支持这两种——变量插值（`${...}`）不做，因为它会让"文件内容"不等于"实际路径"，
/// 那就又回到"拒绝变量插值"的理由上去了。
pub fn expand_path(path: &str) -> String {
    let mut out = String::new();
    let mut chars = path.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '%' {
            let mut name = String::new();
            let mut closed = false;
            while let Some(&n) = chars.peek() {
                chars.next();
                if n == '%' {
                    closed = true;
                    break;
                }
                name.push(n);
            }
            if closed && !name.is_empty() {
                match std::env::var(&name) {
                    Ok(v) => out.push_str(&v),
                    // 变量不存在时保留原样，让后续"文件不存在"的报错里能看到原始写法
                    Err(_) => {
                        out.push('%');
                        out.push_str(&name);
                        out.push('%');
                    }
                }
            } else {
                out.push('%');
                out.push_str(&name);
            }
        } else {
            out.push(c);
        }
    }

    if let Some(rest) = out.strip_prefix("~/") {
        if let Ok(home) = std::env::var("USERPROFILE") {
            return format!("{home}\\{}", rest.replace('/', "\\"));
        }
    }
    out.replace('/', "\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"{
        "kind": "taiben/flow",
        "version": 1,
        "steps": [
            { "action": { "kind": "text", "text": "hello" } }
        ]
    }"#;

    #[test]
    fn parses_minimal_flow() {
        let f = parse(MINIMAL).unwrap();
        assert_eq!(f.kind, FLOW_KIND);
        assert_eq!(f.version, 1);
        assert_eq!(f.steps.len(), 1);
        assert_eq!(f.step_timeout_ms, DEFAULT_STEP_TIMEOUT_MS, "默认超时应生效");
        assert!(f.validate().is_empty(), "{:?}", f.validate());
    }

    #[test]
    fn tolerates_utf8_bom() {
        // Windows 工具常写 BOM；不剥掉的话 serde_json 会报
        // "expected value at line 1 column 1"，那个错误指不到真正的问题
        let with_bom = format!("\u{feff}{MINIMAL}");
        let f = parse(&with_bom).expect("带 BOM 的文件必须能读");
        assert_eq!(f.steps.len(), 1);
    }

    #[test]
    fn rejects_unknown_fields() {
        // 写错字段名必须报错，不能被静默忽略
        let bad = r#"{ "kind":"taiben/flow","version":1,"steps":[
            { "action": { "kind":"text","text":"x" }, "Expect": { "kind":"none" } } ] }"#;
        let err = parse(bad).unwrap_err();
        assert!(err.contains("Expect") || err.contains("unknown"), "{err}");
    }

    #[test]
    fn click_requires_coordinates() {
        // 不给坐标 = 点在"当前位置"，落点不可预判，所以 schema 层就不允许
        let bad = r#"{ "kind":"taiben/flow","version":1,"steps":[
            { "action":{"kind":"click"} } ] }"#;
        assert!(parse(bad).is_err(), "click 不带 x/y 应该解析失败");
    }
    #[test]
    fn use_requires_version_2() {
        // 用了 use 却还写 version 1：解析会停在 "unknown variant"，看不出该升级；所以要拒绝
        let bad = r#"{ "kind":"taiben/flow","version":1,"steps":[
            { "action":{"kind":"use","flow":"x.taiben.json"} } ] }"#;
        let f = parse(bad).unwrap();
        let issues = f.validate();
        assert!(
            issues.iter().any(|i| i.contains("必须写 \"version\": 2")),
            "{issues:?}"
        );

        // 写 2 就通过这一条
        let good = bad.replace("\"version\":1", "\"version\":2");
        let f = parse(&good).unwrap();
        assert!(
            !f.validate().iter().any(|i| i.contains("version")),
            "{:?}",
            f.validate()
        );
    }

    #[test]
    fn use_rejects_pre_and_expect() {
        let bad = r#"{ "kind":"taiben/flow","version":2,"steps":[
            { "pre":{"kind":"sleep","ms":1},
              "action":{"kind":"use","flow":"x.taiben.json"},
              "expect":{"kind":"file","path":"a"} } ] }"#;
        let f = parse(bad).unwrap();
        let issues = f.validate();
        assert!(issues.iter().any(|i| i.contains("带了 pre")), "{issues:?}");
        assert!(issues.iter().any(|i| i.contains("带了 expect")), "{issues:?}");
    }

    #[test]
    fn rejects_newer_version() {
        let bad = MINIMAL.replace("\"version\": 1", "\"version\": 9");
        let f = parse(&bad).unwrap();
        let issues = f.validate();
        assert!(issues.iter().any(|i| i.contains("高于本程序支持")), "{issues:?}");
    }

    #[test]
    fn validate_reports_all_issues_at_once() {
        // 一次列全，别改一个报一个
        let bad = r#"{ "kind":"wrong","version":1,"stepTimeoutMs":0,
            "steps":[ { "pre":{"kind":"foreground","match":"  "},
                       "action":{"kind":"keys","keys":"Ctrl+"},
                       "expect":{"kind":"file","path":"","equals":"a","contains":"b"} } ] }"#;
        let f = parse(bad).unwrap();
        let issues = f.validate();
        assert!(issues.len() >= 5, "应至少报出 5 个问题，实际 {}：{issues:?}", issues.len());
    }

    #[test]
    fn counts_steps_without_expect() {
        let f = parse(MINIMAL).unwrap();
        assert_eq!(f.steps_without_expect(), 1);
    }

    #[test]
    fn expand_path_handles_env_and_tilde() {
        let p = expand_path(r"%USERPROFILE%\Desktop\x.txt");
        assert!(p.to_lowercase().contains("\\desktop\\x.txt"), "{p}");
        assert!(!p.contains('%'), "变量应被替换：{p}");

        // 不存在的变量保留原样，方便报错时看到原始写法
        let q = expand_path(r"%NO_SUCH_VAR_XYZ%\a.txt");
        assert!(q.starts_with("%NO_SUCH_VAR_XYZ%"), "{q}");

        // 正斜杠统一成反斜杠
        assert_eq!(expand_path("a/b/c"), r"a\b\c");
    }

    #[test]
    fn text_action_requires_something_to_do() {
        let bad = r#"{ "kind":"taiben/flow","version":1,
            "steps":[ { "action":{"kind":"text","text":""} } ] }"#;
        let f = parse(bad).unwrap();
        assert!(f.validate().iter().any(|i| i.contains("什么都不会做")));
    }

    #[test]
    fn new_expects_require_version_3() {
        let body = |v: u32| {
            format!(
                r#"{{ "kind":"taiben/flow","version":{v},"steps":[
                {{ "action":{{"kind":"sleep","ms":1}}, "expect":{{"kind":"clipboard","contains":"x"}} }},
                {{ "action":{{"kind":"sleep","ms":1}}, "expect":{{"kind":"process","name":"notepad.exe"}} }} ] }}"#
            )
        };

        let f = parse(&body(2)).unwrap();
        let issues = f.validate();
        assert!(
            issues.iter().any(|i| i.contains("必须写 \"version\": 3")),
            "写 2 应被拒：{issues:?}"
        );

        let f = parse(&body(3)).unwrap();
        assert!(
            !f.validate().iter().any(|i| i.contains("version")),
            "写 3 应通过：{:?}",
            f.validate()
        );
    }

    #[test]
    fn until_with_new_expect_also_requires_version_3() {
        // 规则必须看进 pre.until 里的 expect，否则"藏在 until 里"就绕过去了
        let bad = r#"{ "kind":"taiben/flow","version":2,"steps":[
            { "pre":{"kind":"until","expect":{"kind":"process","name":"notepad.exe"}},
              "action":{"kind":"sleep","ms":1} } ] }"#;
        let f = parse(bad).unwrap();
        assert!(
            f.validate().iter().any(|i| i.contains("必须写 \"version\": 3")),
            "{:?}",
            f.validate()
        );
    }

    #[test]
    fn clipboard_equals_and_contains_are_exclusive() {
        let bad = r#"{ "kind":"taiben/flow","version":3,"steps":[
            { "action":{"kind":"sleep","ms":1},
              "expect":{"kind":"clipboard","equals":"a","contains":"b"} } ] }"#;
        let f = parse(bad).unwrap();
        assert!(
            f.validate().iter().any(|i| i.contains("只能选一个")),
            "{:?}",
            f.validate()
        );
    }

    #[test]
    fn process_name_cannot_be_empty() {
        let bad = r#"{ "kind":"taiben/flow","version":3,"steps":[
            { "action":{"kind":"sleep","ms":1}, "expect":{"kind":"process","name":"  "} } ] }"#;
        let f = parse(bad).unwrap();
        assert!(
            f.validate().iter().any(|i| i.contains("name 是空的")),
            "{:?}",
            f.validate()
        );
    }

    #[test]
    fn clipboard_expect_without_criteria_is_valid() {
        // 只写 kind 不写条件 = 只要求"剪贴板里有文本"，这是合法且有用的断言
        let ok = r#"{ "kind":"taiben/flow","version":3,"steps":[
            { "action":{"kind":"sleep","ms":1}, "expect":{"kind":"clipboard"} } ] }"#;
        let f = parse(ok).unwrap();
        assert!(f.validate().is_empty(), "{:?}", f.validate());
    }

    #[test]
    fn needs_window_is_exactly_the_two_typing_actions() {
        // 判据只有一条：会不会**往当前前台送键**
        assert!(Action::Text { text: "a".into(), submit: String::new() }.needs_window());
        assert!(Action::Keys { keys: "enter".into() }.needs_window());

        // 这些都不送键，所以不该要求"有个前台窗口"
        assert!(!Action::Sleep { ms: 1 }.needs_window());
        assert!(!Action::Focus { pattern: "x".into() }.needs_window());
        assert!(!Action::Clipboard { text: "x".into() }.needs_window());
        assert!(!Action::Shell {
            program: "cmd.exe".into(),
            args: vec![],
            wait: Some(false),
            timeout_ms: None,
            expect_exit_code: None,
            cwd: None,
        }
        .needs_window());
        assert!(!Action::Use { flow: "x.taiben.json".into() }.needs_window());
    }
}
