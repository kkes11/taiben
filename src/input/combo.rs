//! 组合键解析。
//!
//! 用户在一行里填写类似 `Ctrl+V`、`Ctrl+Shift+A`、`Enter`、`F5` 的字符串，
//! 本模块把它拆成"修饰键列表 + 主键"，然后由 [`super::typer`] 整体注入。
//!
//! 规格要求的是 **A 模式**：一次注入一个完整组合键，
//! 不向用户暴露"单独按下/单独抬起"的底层动作。
//!
//! 注意：enigo 0.6 把功能键定义为独立变体 `Key::F1`…`Key::F35`（不是 `F(u8)`），
//! 所以这里用一张常量表做双向映射，避免写 35 个 match 分支。

use enigo::Key;

use super::InputError;

/// F1–F24 的对照表，下标 0 对应 F1。
/// 之所以只到 F24，是因为普通键盘最多到 F24；F25–F35 属于扩展键，留待以后按需添加。
const F_KEYS: [Key; 24] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
    Key::F13,
    Key::F14,
    Key::F15,
    Key::F16,
    Key::F17,
    Key::F18,
    Key::F19,
    Key::F20,
    Key::F21,
    Key::F22,
    Key::F23,
    Key::F24,
];

/// 解析后的组合键。
#[derive(Debug, Clone)]
pub struct Combo {
    /// 修饰键，按书写顺序保存（注入时顺序按下、逆序抬起）。
    pub modifiers: Vec<Key>,
    /// 主键（最后一段）。
    pub key: Key,
}

impl Combo {
    /// 生成用于日志展示的简短描述。
    ///
    /// 不直接用 `Debug`，因为 `Key::Control` 的 Debug 是 `Control`，
    /// 而用户看到 `Ctrl+v` 更直观。
    pub fn describe(&self) -> String {
        let mods: Vec<&str> = self
            .modifiers
            .iter()
            .map(|m| match m {
                Key::Control => "Ctrl",
                Key::Shift => "Shift",
                Key::Alt => "Alt",
                Key::Meta => "Win",
                _ => "?",
            })
            .collect();

        let main = main_key_name(&self.key);
        if mods.is_empty() {
            main
        } else {
            format!("{}+{}", mods.join("+"), main)
        }
    }
}

/// 把主键翻译成人类可读的名称。
fn main_key_name(key: &Key) -> String {
    // 先查功能键表
    if let Some(idx) = F_KEYS.iter().position(|k| k == key) {
        return format!("F{}", idx + 1);
    }
    match key {
        Key::Unicode(c) => c.to_string(),
        Key::Return => "Enter".to_string(),
        Key::Tab => "Tab".to_string(),
        Key::Escape => "Esc".to_string(),
        Key::Space => "Space".to_string(),
        Key::Backspace => "Backspace".to_string(),
        Key::Delete => "Delete".to_string(),
        Key::Insert => "Insert".to_string(),
        Key::Home => "Home".to_string(),
        Key::End => "End".to_string(),
        Key::PageUp => "PageUp".to_string(),
        Key::PageDown => "PageDown".to_string(),
        Key::UpArrow => "Up".to_string(),
        Key::DownArrow => "Down".to_string(),
        Key::LeftArrow => "Left".to_string(),
        Key::RightArrow => "Right".to_string(),
        Key::Control => "Ctrl".to_string(),
        Key::Shift => "Shift".to_string(),
        Key::Alt => "Alt".to_string(),
        Key::Meta => "Win".to_string(),
        other => format!("{other:?}"),
    }
}

/// 解析用户输入的组合键字符串。
///
/// 规则：
/// - 以 `+` 分隔，**最后一段是主键**，前面的都当作修饰键
/// - 修饰键不区分大小写：`ctrl` / `control` 等价，`win` / `meta` / `super` 等价
/// - 主键若是单个字符，允许任意字符（包括符号）
pub fn parse(input: &str) -> Result<Combo, InputError> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("组合键为空".to_string());
    }

    // 从右往左找最后一个 '+'，这样 "Ctrl++"（Ctrl 加号）也能正确解析
    let (mods_part, key_part) = match raw.rfind('+') {
        Some(idx) if idx == raw.len() - 1 => (&raw[..idx], "+"),
        Some(idx) => (&raw[..idx], &raw[idx + 1..]),
        None => ("", raw),
    };

    let mut modifiers = Vec::new();
    if !mods_part.trim().is_empty() {
        for piece in mods_part.split('+') {
            let name = piece.trim();
            if name.is_empty() {
                continue;
            }
            let key = match name.to_lowercase().as_str() {
                "ctrl" | "control" => Key::Control,
                "shift" => Key::Shift,
                "alt" => Key::Alt,
                "win" | "meta" | "super" | "cmd" | "command" => Key::Meta,
                other => {
                    return Err(format!("不认识的修饰键：{other}（可用 ctrl / shift / alt / win）"))
                }
            };
            // 去重：写两遍 Ctrl 没意义
            if !modifiers.contains(&key) {
                modifiers.push(key);
            }
        }
    }

    let key = parse_main_key(key_part.trim())?;
    Ok(Combo { modifiers, key })
}

/// 解析主键。
fn parse_main_key(s: &str) -> Result<Key, InputError> {
    if s.is_empty() {
        return Err("组合键缺少主键".to_string());
    }
    let lower = s.to_lowercase();

    let named = match lower.as_str() {
        "enter" | "return" => Some(Key::Return),
        "tab" => Some(Key::Tab),
        "esc" | "escape" => Some(Key::Escape),
        "space" | "空格" => Some(Key::Space),
        "backspace" | "退格" => Some(Key::Backspace),
        "delete" | "del" | "删除" => Some(Key::Delete),
        "insert" | "ins" => Some(Key::Insert),
        "up" | "上" => Some(Key::UpArrow),
        "down" | "下" => Some(Key::DownArrow),
        "left" | "左" => Some(Key::LeftArrow),
        "right" | "右" => Some(Key::RightArrow),
        "home" => Some(Key::Home),
        "end" => Some(Key::End),
        "pageup" | "pgup" => Some(Key::PageUp),
        "pagedown" | "pgdn" => Some(Key::PageDown),
        _ => None,
    };
    if let Some(k) = named {
        return Ok(k);
    }

    // F1–F24
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(n) = rest.parse::<usize>() {
            if (1..=F_KEYS.len()).contains(&n) {
                return Ok(F_KEYS[n - 1].clone());
            }
            return Err(format!("功能键只支持 F1–F24，你写的是 F{n}"));
        }
    }

    // 单字符（字母、数字、符号、中文标点）
    let mut chars = s.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        // 关键修正：字母统一转成小写。
        // 若保留大写（如 Ctrl+V 里的 'V'），enigo 为了让字符变成大写会自动按下 Shift，
        // 结果注入的其实是 Ctrl+Shift+V —— 粘贴类组合键会因此失效。
        // 组合键本身不区分大小写，所以小写化是安全且正确的。
        let c = if c.is_ascii_alphabetic() { c.to_ascii_lowercase() } else { c };
        return Ok(Key::Unicode(c));
    }

    Err(format!("不认识的按键：{s}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_char() {
        let c = parse("a").unwrap();
        assert!(c.modifiers.is_empty());
        assert!(matches!(c.key, Key::Unicode('a')));
    }

    #[test]
    fn ctrl_v() {
        let c = parse("Ctrl+V").unwrap();
        assert_eq!(c.modifiers.len(), 1);
        assert!(matches!(c.modifiers[0], Key::Control));
        assert!(matches!(c.key, Key::Unicode('v')));
        assert_eq!(c.describe(), "Ctrl+v");
    }

    #[test]
    fn case_insensitive_modifiers() {
        let c = parse("shift+ALT+x").unwrap();
        assert_eq!(c.modifiers.len(), 2);
        assert!(matches!(c.modifiers[0], Key::Shift));
        assert!(matches!(c.modifiers[1], Key::Alt));
    }

    #[test]
    fn named_keys() {
        assert!(matches!(parse("Enter").unwrap().key, Key::Return));
        assert!(matches!(parse("Ctrl+Enter").unwrap().key, Key::Return));
    }

    #[test]
    fn function_keys() {
        assert!(matches!(parse("F5").unwrap().key, Key::F5));
        assert!(matches!(parse("f12").unwrap().key, Key::F12));
        assert!(matches!(parse("Ctrl+F4").unwrap().key, Key::F4));
        // 超范围要报错，而不是静默变成别的键
        assert!(parse("F25").is_err());
    }

    #[test]
    fn function_key_describe() {
        assert_eq!(parse("F7").unwrap().describe(), "F7");
        assert_eq!(parse("Ctrl+F7").unwrap().describe(), "Ctrl+F7");
    }

    /// 中文名也支持，方便用户直接写。
    #[test]
    fn chinese_names() {
        assert!(matches!(parse("空格").unwrap().key, Key::Space));
        assert!(matches!(parse("Ctrl+退格").unwrap().key, Key::Backspace));
    }

    #[test]
    fn duplicate_modifier_deduped() {
        let c = parse("Ctrl+Ctrl+a").unwrap();
        assert_eq!(c.modifiers.len(), 1);
    }

    #[test]
    fn empty_is_error() {
        assert!(parse("").is_err());
        assert!(parse("   ").is_err());
    }

    #[test]
    fn unknown_modifier_is_error() {
        assert!(parse("Hyper+a").is_err());
    }

    #[test]
    fn plus_as_main_key() {
        // "Ctrl++" 表示 Ctrl 加号
        let c = parse("Ctrl++").unwrap();
        assert_eq!(c.modifiers.len(), 1);
        assert!(matches!(c.key, Key::Unicode('+')));
    }

    #[test]
    fn describe_named() {
        // 注意：字母主键统一小写显示，这是刻意的（见 parse_main_key 里的注释）
        assert_eq!(parse("Ctrl+Shift+A").unwrap().describe(), "Ctrl+Shift+a");
        assert_eq!(parse("Enter").unwrap().describe(), "Enter");
    }
}
