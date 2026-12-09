//! 窗口匹配模式。
//!
//! # 为什么要有这一层
//!
//! 匹配规则如果和 Win32 枚举混在同一个函数里，
//! 导致"到底怎么算匹配"只能靠读 600 行 FFI 代码才知道，也没法单测。
//!
//! 台本把规则抽成纯数据类型：解析、判断都是纯函数，Win32 只负责"给我窗口列表"。
//!
//! # 匹配语义
//!
//! - 大小写不敏感
//! - 命中**标题**或**类名**任意一个即可（两样都试，误判代价很小）
//! - 支持 `A|B|C` 多候选，命中任一即可
//!   —— 因为同一件事在不同环境类名不同：Win11 的 cmd 跑在 Windows Terminal 里
//!   （`CASCADIA_HOSTING_WINDOW_CLASS`），老环境才是 `ConsoleWindowClass`。
//!   要求用户知道自己那台属于哪种不现实。
//!
//! # 为什么"空模式"是错误而不是"匹配所有"
//!
//! 空字符串如果被当成"匹配所有"，那么一处手误就会让流程把键送进随机窗口。
//! 宁可在解析期就拒绝。

/// 一个已经规范化的窗口匹配模式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowPattern {
    /// 已转小写、去掉空项的候选
    needles: Vec<String>,
    /// 原始写法，用于日志与报错
    raw: String,
}

impl WindowPattern {
    /// 解析 `A|B|C` 写法。
    ///
    /// 规则：按 `|` 拆、去首尾空白、转小写、丢掉空项（所以 `"a||b"` 等同 `"a|b"`）。
    ///
    /// # 错误
    ///
    /// 一个有效候选都没有时返回 `Err`——见模块注释"为什么空模式是错误"。
    pub fn parse(raw: &str) -> Result<Self, String> {
        let needles: Vec<String> = raw
            .split('|')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        if needles.is_empty() {
            return Err(format!(
                "窗口匹配模式为空（写的是 {raw:?}）：至少要给一个标题或类名的片段"
            ));
        }
        Ok(Self {
            needles,
            raw: raw.trim().to_string(),
        })
    }

    /// 原始写法（日志/报错用）。
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// 候选数量。
    /// 有没有候选。与 `len` 配对（clippy 要求有 `len` 就该有 `is_empty`）。
    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    pub fn len(&self) -> usize {
        self.needles.len()
    }

    /// 这个窗口的标题或类名是否命中任一候选。
    ///
    /// 参数是"已经取好的"标题和类名——取窗口信息是平台的事，这里只做判断。
    pub fn matches(&self, title: &str, class: &str) -> bool {
        let title = title.to_lowercase();
        let class = class.to_lowercase();
        self.needles
            .iter()
            .any(|n| title.contains(n) || class.contains(n))
    }

    /// 给日志用的一行描述。
    pub fn describe(&self) -> String {
        if self.needles.len() == 1 {
            format!("「{}」", self.raw)
        } else {
            format!("「{}」（{} 个候选）", self.raw, self.needles.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_needle_matches_title_or_class() {
        let p = WindowPattern::parse("cmd").unwrap();
        assert!(p.matches("命令提示符 - cmd.exe", ""), "标题命中");
        assert!(!p.matches("记事本", "Notepad"), "标题与类名都不含 cmd");

        // 类名命中要用真实存在的子串。**这里有个真实的坑**：
        // 控制台窗口的标题里通常有 "cmd"，但类名 ConsoleWindowClass 里**没有** "cmd" 这个子串
        // ——它是 con-SOLE-window-class。所以写 "cmd" 只能靠标题命中，
        // 想让类名命中得写 "console"、"window" 或 "cascadia"。
        assert!(
            !p.matches("", "ConsoleWindowClass"),
            "反例：ConsoleWindowClass 不含子串 cmd —— 这是最容易误判的一条"
        );
        let by_class = WindowPattern::parse("console").unwrap();
        assert!(by_class.matches("", "ConsoleWindowClass"), "改用 console 才能命中类名");
    }

    #[test]
    fn multi_candidate_matches_any() {
        let p = WindowPattern::parse("CASCADIA_HOSTING_WINDOW_CLASS|ConsoleWindowClass").unwrap();
        assert_eq!(p.len(), 2);
        assert!(p.matches("", "CASCADIA_HOSTING_WINDOW_CLASS"));
        assert!(p.matches("", "ConsoleWindowClass"));
        assert!(!p.matches("", "Notepad"));
    }

    #[test]
    fn whitespace_and_empty_items_are_tolerated() {
        let p = WindowPattern::parse("  a ||  b  ").unwrap();
        assert_eq!(p.len(), 2, "空项被丢掉，只剩 a 和 b");
        assert!(p.matches("a", ""));
        assert!(p.matches("", "b"));
    }

    #[test]
    fn case_insensitive_both_sides() {
        let p = WindowPattern::parse("NOTEPAD").unwrap();
        assert!(p.matches("无标题 - notepad", ""));
        assert!(p.matches("", "notepad"));
    }

    #[test]
    fn empty_pattern_is_rejected() {
        // 空模式如果被当"匹配所有"，一处手误就会把键送进随机窗口
        for bad in ["", "   ", "|", " | | "] {
            assert!(WindowPattern::parse(bad).is_err(), "应拒绝：{bad:?}");
        }
    }

    #[test]
    fn describe_is_readable() {
        assert_eq!(WindowPattern::parse("cmd").unwrap().describe(), "「cmd」");
        let d = WindowPattern::parse("a|b").unwrap().describe();
        assert!(d.contains("2 个候选"), "{d}");
    }

    #[test]
    fn substring_matching_is_intentional() {
        // 允许子串命中：用户写 "cmd" 就能匹配 "命令提示符 - cmd.exe"
        let p = WindowPattern::parse("cmd").unwrap();
        assert!(p.matches("命令提示符 - cmd.exe", ""));
    }
}
