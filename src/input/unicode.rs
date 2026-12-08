//! Windows 原生 Unicode 直注。
//!
//! # 为什么需要它
//! enigo 的普通按键注入发出的是**虚拟键/扫描码**，等于"真的按了那个键"。
//! 当输入法处于中文状态时，这些字母会进入输入法的拼音组合缓冲区，
//! 于是 `abc` 被当成拼音处理，甚至弹出候选词——逐字输入就失效了。
//!
//! 本模块改用 `SendInput` + `KEYEVENTF_UNICODE`：直接把 **UTF-16 码元**作为字符发给目标窗口，
//! **不经过键盘布局和输入法**。效果上等于"钦定要输入这个字符"。
//!
//! # 限制（必须知道）
//! 少数应用会忽略这类事件（部分游戏、远程桌面、某些自绘控件）。
//! 判断方式是看 `SendInput` 的返回值——插入的事件数少于请求数就说明被拦下了，
//! 此时上层应当**回退到剪贴板粘贴**。
//!
//! # 开关
//! 这是一个可配置项：用户可以关掉它，改回"模拟真实按键"。

/// 把字符串编码成 UTF-16 码元序列。
///
/// 单独抽出来是为了可测试：代理对（如 emoji）会编码成 2 个码元，
/// 发送时必须成对按下、成对抬起，否则目标应用会看到孤立代理项而忽略。
///
/// 目前 `send_unicode_char` 走的是单字符路径，这个批量版本留给
/// "整段 Unicode 直注"这类优化使用，并由单元测试覆盖其正确性。
#[allow(dead_code)]
pub fn encode_units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[cfg(target_os = "windows")]
mod imp {
    /// INPUT 结构里的类型标记：键盘事件
    const INPUT_KEYBOARD: u32 = 1;
    /// 抬起（释放）
    const KEYEVENTF_KEYUP: u32 = 0x0002;
    /// 按 Unicode 码元发送，而不是虚拟键
    const KEYEVENTF_UNICODE: u32 = 0x0004;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct KeybdInput {
        pub w_vk: u16,
        pub w_scan: u16,
        pub dw_flags: u32,
        pub time: u32,
        pub dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    pub struct MouseInput {
        pub dx: i32,
        pub dy: i32,
        pub mouse_data: u32,
        pub dw_flags: u32,
        pub time: u32,
        pub dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    pub struct HardwareInput {
        pub u_msg: u32,
        pub w_param_l: u16,
        pub w_param_h: u16,
    }

    /// 对应 Win32 的 INPUT 联合体。
    /// 虽然我们只用键盘分支，但**必须把鼠标分支也定义进来**，
    /// 否则联合体大小算错，INPUT 总大小随之出错，SendInput 会直接失败。
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub union InputUnion {
        pub mi: MouseInput,
        pub ki: KeybdInput,
        pub hi: HardwareInput,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Input {
        pub type_: u32,
        pub u: InputUnion,
    }

    impl Input {
        /// 构造一个 Unicode 字符事件（按下或抬起）。
        fn unicode(unit: u16, keyup: bool) -> Self {
            let mut flags = KEYEVENTF_UNICODE;
            if keyup {
                flags |= KEYEVENTF_KEYUP;
            }
            Input {
                type_: INPUT_KEYBOARD,
                u: InputUnion {
                    ki: KeybdInput {
                        w_vk: 0,     // Unicode 模式下必须为 0
                        w_scan: unit, // 这里放的是 UTF-16 码元
                        dw_flags: flags,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            }
        }
    }

    #[link(name = "user32")]
    // mouse.rs 里也声明了这个函数（用鼠标的 INPUT 结构）。同一个 Win32 函数、
    // 不同结构体，是刻意的；这里豁免"签名不一致"的 lint。
    #[allow(clashing_extern_declarations)]
    unsafe extern "system" {
        fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
    }

    /// 发送一个字符。
    ///
    /// 对 BMP 字符（绝大多数中文、英文）发送 1 组；对代理对（emoji 等）发送 2 组。
    /// 发送顺序：**先全部按下，再全部抬起** —— 这样应用收到的是一对完整码元。
    pub fn send_unicode_char(c: char) -> Result<(), String> {
        let mut buf = [0u16; 2];
        let units = {
            let slice = c.encode_utf16(&mut buf);
            slice.to_vec()
        };

        let mut inputs: Vec<Input> = Vec::with_capacity(units.len() * 2);
        for u in &units {
            inputs.push(Input::unicode(*u, false));
        }
        for u in &units {
            inputs.push(Input::unicode(*u, true));
        }

        let expected = inputs.len();
        let sent = unsafe {
            SendInput(
                expected as u32,
                inputs.as_ptr(),
                std::mem::size_of::<Input>() as i32,
            )
        };

        if sent as usize != expected {
            return Err(format!(
                "SendInput 只成功插入 {sent}/{expected} 个事件（目标应用可能不接受 Unicode 直注）"
            ));
        }
        Ok(())
    }

    /// 发送一个**虚拟键**（不是字符）。
    ///
    /// # 为什么需要它
    /// 换行 `\n`（U+000A）、制表 `\t`（U+0009）是**控制字符**，不是可见字形。
    /// 用 `KEYEVENTF_UNICODE` 把它们当字符发出去，绝大多数应用会直接忽略
    /// （编辑框不会因为收到"换行符这个字符"而换行）。
    /// 换行必须靠**按下 Enter 键**、制表必须靠**按下 Tab 键**，也就是发送虚拟键。
    ///
    /// 这是多行文本注入的关键补丁。
    pub fn send_virtual_key(vk: u16) -> Result<(), String> {
        // 注意：这里**不能**带 KEYEVENTF_UNICODE，且 wScan 必须为 0，
        // 否则系统会按 Unicode 路径处理，又变回"发送一个字符"。
        let down = Input {
            type_: INPUT_KEYBOARD,
            u: InputUnion {
                ki: KeybdInput {
                    w_vk: vk,
                    w_scan: 0,
                    dw_flags: 0,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        };
        let up = Input {
            type_: INPUT_KEYBOARD,
            u: InputUnion {
                ki: KeybdInput {
                    w_vk: vk,
                    w_scan: 0,
                    dw_flags: KEYEVENTF_KEYUP,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        };

        let inputs = [down, up];
        let expected = inputs.len();
        let sent = unsafe {
            SendInput(
                expected as u32,
                inputs.as_ptr(),
                std::mem::size_of::<Input>() as i32,
            )
        };
        if sent as usize != expected {
            return Err(format!(
                "SendInput 发送虚拟键 0x{vk:02X} 失败（{sent}/{expected}）"
            ));
        }
        Ok(())
    }

    /// 虚拟键码：Enter
    pub const VK_RETURN: u16 = 0x0D;
    /// 虚拟键码：Tab
    pub const VK_TAB: u16 = 0x09;
    /// 虚拟键码：V
    pub const VK_V: u16 = 0x56;
    /// 虚拟键码：Control
    pub const VK_CONTROL: u16 = 0x11;
    /// 虚拟键码：Shift
    pub const VK_SHIFT: u16 = 0x10;
    /// 虚拟键码：Alt（Menu）
    pub const VK_MENU: u16 = 0x12;

    impl Input {
        /// 构造一个普通虚拟键事件（按下或抬起）。
        fn key(vk: u16, keyup: bool) -> Self {
            Input {
                type_: INPUT_KEYBOARD,
                u: InputUnion {
                    ki: KeybdInput {
                        w_vk: vk,
                        w_scan: 0,
                        dw_flags: if keyup { KEYEVENTF_KEYUP } else { 0 },
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            }
        }
    }

    /// 把一串事件一次性发给系统，数量不符就报错。
    fn send_all(inputs: &[Input], what: &str) -> Result<(), String> {
        let expected = inputs.len();
        let sent = unsafe {
            SendInput(
                expected as u32,
                inputs.as_ptr(),
                std::mem::size_of::<Input>() as i32,
            )
        };
        if sent as usize != expected {
            return Err(format!(
                "SendInput 发送 {what} 失败（{sent}/{expected}），可能被系统 UIPI 拦截"
            ));
        }
        Ok(())
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn VkKeyScanExW(ch: u16, dwhkl: isize) -> i16;
        fn GetKeyboardLayout(id_thread: u32) -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetForegroundWindow() -> isize;
    }

    /// 查询字符在**当前前台窗口键盘布局**下的键位：返回 `(虚拟键码, 修饰键位图)`。
    ///
    /// 修饰键位图：bit0 = Shift，bit1 = Ctrl，bit2 = Alt。
    /// 返回 `None` 表示布局里没有对应键位（中文、emoji 等）。
    ///
    /// 单独抽出来是为了能写单元测试——直接用 `VkKeyScanExW` 的返回值时，
    /// enigo 就是在这里把"高字节修饰键"当成键码的一部分弄错的。
    pub fn char_key_map(c: char) -> Option<(u16, u8)> {
        let layout = unsafe {
            let hwnd = GetForegroundWindow();
            let tid = if hwnd != 0 {
                GetWindowThreadProcessId(hwnd, std::ptr::null_mut())
            } else {
                0
            };
            GetKeyboardLayout(tid)
        };

        let mut buf = [0u16; 2];
        let units = c.encode_utf16(&mut buf);
        if units.len() != 1 {
            return None;
        }
        let scan = unsafe { VkKeyScanExW(units[0], layout) };
        if scan < 0 {
            return None;
        }
        let scan = scan as u16;
        Some(((scan & 0xFF) as u16, ((scan >> 8) & 0xFF) as u8))
    }

    /// 用**真实按键**的方式发送一个字符：需要时自动按下 Shift / Ctrl / Alt。
    ///
    /// # 为什么必须自己实现
    /// enigo 0.6.1 里 `VkKeyScanExW` 的返回值是
    /// **低字节 = 虚拟键码，高字节 = 需要的修饰键状态**，
    /// 但它把整个 16 位值当成虚拟键码发出去（`VIRTUAL_KEY(vk as u16)`）。
    /// 结果：凡是需要 Shift 的字符（`(` `)` `:` `_` `#` `"` `{` `}` 以及**所有大写字母**）
    /// 都会变成一个不存在的键码，目标窗口**什么都收不到**。
    ///
    /// 实测对照（`VkKeyScanExW` 返回值）：
    /// ```text
    /// 'a' → 0x0041（无需修饰）   'T' → 0x0154（需要 Shift）
    /// '1' → 0x0031（无需修饰）   '(' → 0x0139（需要 Shift）
    /// ```
    /// 所以"记事本里打出来少了括号和冒号"就是它造成的。
    ///
    /// 映射不到键位的字符（中文等）回退到 Unicode 直注，至少能出字。
    pub fn send_char_keys(c: char) -> Result<(), String> {
        let Some((vk, mods)) = char_key_map(c) else {
            // 当前布局里没有对应键位 → 回退 Unicode，至少能出字
            return send_unicode_char(c);
        };

        let need_shift = mods & 1 != 0;
        let need_ctrl = mods & 2 != 0;
        let need_alt = mods & 4 != 0;

        let mut inputs: Vec<Input> = Vec::with_capacity(8);
        // 按下修饰键（顺序：Shift → Ctrl → Alt）
        if need_shift {
            inputs.push(Input::key(VK_SHIFT, false));
        }
        if need_ctrl {
            inputs.push(Input::key(VK_CONTROL, false));
        }
        if need_alt {
            inputs.push(Input::key(VK_MENU, false));
        }
        // 主键按下 → 抬起
        inputs.push(Input::key(vk, false));
        inputs.push(Input::key(vk, true));
        // 逆序释放修饰键，避免修饰键状态残留
        if need_alt {
            inputs.push(Input::key(VK_MENU, true));
        }
        if need_ctrl {
            inputs.push(Input::key(VK_CONTROL, true));
        }
        if need_shift {
            inputs.push(Input::key(VK_SHIFT, true));
        }

        send_all(&inputs, &format!("字符 {c:?}"))
    }

    /// 发送 `Ctrl + 某个虚拟键`。
    ///
    /// # 为什么不能用 `Key::Unicode('v')` 配 Ctrl
    /// Unicode 注入走 `KEYEVENTF_UNICODE`，它直接把**字符**塞给目标窗口，
    /// 但**不参与修饰键组合**——按住 Ctrl 再发 Unicode 'v'，
    /// 目标应用收到的不是 `Ctrl+V`，而是"一个 v 字符"（或者干脆什么都没有）。
    /// 所以粘贴必须发送**真正的虚拟键事件**：Ctrl 按下 → V 按下/抬起 → Ctrl 抬起。
    pub fn send_ctrl_key(vk: u16) -> Result<(), String> {
        fn key(vk: u16, up: bool) -> Input {
            Input {
                type_: INPUT_KEYBOARD,
                u: InputUnion {
                    ki: KeybdInput {
                        w_vk: vk,
                        w_scan: 0,
                        dw_flags: if up { KEYEVENTF_KEYUP } else { 0 },
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            }
        }

        let inputs = [
            key(VK_CONTROL, false),
            key(vk, false),
            key(vk, true),
            key(VK_CONTROL, true),
        ];
        let expected = inputs.len();
        let sent = unsafe {
            SendInput(
                expected as u32,
                inputs.as_ptr(),
                std::mem::size_of::<Input>() as i32,
            )
        };
        if sent as usize != expected {
            return Err(format!(
                "SendInput 发送 Ctrl+0x{vk:02X} 失败（{sent}/{expected}），可能被系统 UIPI 拦截"
            ));
        }
        Ok(())
    }

    #[cfg(test)]
    mod struct_tests {
        use super::*;

        /// 这个断言非常重要：
        /// INPUT 结构体大小必须和 Win32 的 40 字节完全一致，
        /// 差一个字节 SendInput 就会返回 0，而且**不会有任何报错**，极难排查。
        #[test]
        fn input_struct_size_matches_win32() {
            #[cfg(target_pointer_width = "64")]
            assert_eq!(
                std::mem::size_of::<Input>(),
                40,
                "INPUT 结构大小与 Win32 定义不一致，SendInput 会静默失败"
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    /// 非 Windows 平台未实现，统一返回错误，让上层回退到剪贴板粘贴。
    pub fn send_unicode_char(_c: char) -> Result<(), String> {
        Err("当前平台未实现 Unicode 直注，请改用剪贴板粘贴".to_string())
    }

    /// 非 Windows 平台未实现虚拟键发送。
    pub fn send_virtual_key(_vk: u16) -> Result<(), String> {
        Err("当前平台未实现虚拟键注入，请改用剪贴板粘贴".to_string())
    }

    /// 虚拟键码：Enter（仅占位，非 Windows 平台不使用）
    pub const VK_RETURN: u16 = 0x0D;
    /// 虚拟键码：Tab（仅占位，非 Windows 平台不使用）
    pub const VK_TAB: u16 = 0x09;
    /// 虚拟键码：V（仅占位）
    pub const VK_V: u16 = 0x56;
    /// 虚拟键码：Control（仅占位）
    pub const VK_CONTROL: u16 = 0x11;

    /// 非 Windows 平台未实现。
    pub fn send_ctrl_key(_vk: u16) -> Result<(), String> {
        Err("当前平台未实现组合键注入，请改用剪贴板粘贴".to_string())
    }

    /// 非 Windows 平台未实现。
    pub fn send_char_keys(_c: char) -> Result<(), String> {
        Err("当前平台未实现按键注入，请改用剪贴板粘贴".to_string())
    }
}

pub use imp::{
    send_char_keys, send_ctrl_key, send_unicode_char, send_virtual_key, VK_RETURN, VK_TAB, VK_V,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_bmp_chinese() {
        // 中 = U+4E2D，单个码元
        assert_eq!(encode_units("中"), vec![0x4E2D]);
    }

    #[test]
    fn encode_ascii() {
        assert_eq!(encode_units("abc"), vec![0x61, 0x62, 0x63]);
    }

    #[test]
    fn encode_surrogate_pair() {
        // 😀 = U+1F600，需要代理对
        let u = encode_units("😀");
        assert_eq!(u.len(), 2, "emoji 应编码为 2 个码元");
        assert!((0xD800..0xDC00).contains(&u[0]), "第一个应是高位代理");
        assert!((0xDC00..0xE000).contains(&u[1]), "第二个应是低位代理");
    }

    /// 回归测试：**需要 Shift 的字符必须带上 Shift 位**。
    ///
    /// 这正是 enigo 0.6.1 的 bug —— 它把 `VkKeyScanExW` 的整个返回值当成虚拟键码，
    /// 高字节的 Shift 位被浪费掉，于是 `(`、`:`、`#`、大写字母全打不出来。
    /// 如果哪天有人把这套实现换回 enigo，这个测试会立刻失败。
    #[cfg(target_os = "windows")]
    #[test]
    fn shift_required_chars_carry_shift_bit() {
        use super::imp::char_key_map;
        for ch in ['(', ')', ':', '_', '#', '"', '{', '}', 'T', 'A'] {
            let (vk, mods) = char_key_map(ch).unwrap_or_else(|| panic!("{ch} 应该能映射到键位"));
            assert_eq!(mods & 1, 1, "{ch} 需要 Shift，但映射里没有 Shift 位");
            // 虚拟键码必须是单字节值，否则就是"把修饰键位混进键码"的老 bug
            assert!(vk <= 0xFE, "{ch} 的虚拟键码 {vk:#X} 不是合法单字节值");
        }
    }

    /// 对照测试：普通字符不应该带修饰键，否则会变成奇怪的组合。
    #[cfg(target_os = "windows")]
    #[test]
    fn plain_chars_need_no_shift() {
        use super::imp::char_key_map;
        for ch in ['a', 'b', 'z', '1', '0', ' '] {
            let (vk, mods) = char_key_map(ch).unwrap_or_else(|| panic!("{ch} 应该能映射"));
            assert_eq!(mods & 1, 0, "{ch} 不应需要 Shift");
            assert!(vk <= 0xFE, "{ch} 的虚拟键码不合法：{vk:#X}");
        }
    }
}
