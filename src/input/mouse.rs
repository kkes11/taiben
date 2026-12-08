//! 鼠标：移动 / 点击 / 滚轮。
//!
//! # 为什么不用 enigo 的鼠标
//!
//! 读过 enigo 0.6.1 的 Windows 实现（`src/win/win_impl.rs:162`），它按**主屏**尺寸归一化，
//! 而且代码里留着一行 `TODO: Check if we should use MOUSEEVENTF_VIRTUALDESK too`——
//! 多显示器（尤其副屏在主屏左侧/上方时）坐标会偏。键盘继续用 enigo，鼠标自己走 SendInput。
//!
//! # 三个必须做对的点（都有出处）
//!
//! 1. **绝对坐标要归一化到 0..65535**，并加 `MOUSEEVENTF_VIRTUALDESK`，
//!    否则按主屏算、多屏必偏（微软 MOUSEINPUT 文档）。
//! 2. **不用相对移动**：相对移动会被系统按"鼠标速度/加速度"放大，最多 ×4（同一份文档）。
//! 3. **UIPI 会静默丢弃**：从普通权限进程向管理员窗口注入鼠标事件时，事件被窗口管理器丢掉，
//!    `SendInput` 却返回成功。所以移动后**回读光标位置**，对不上就报错，而不是假装成功。
//!
//! 单位：屏幕物理像素（调用前确保进程 DPI-aware，否则坐标是逻辑像素）。

use std::sync::atomic::{AtomicBool, Ordering};

/// 移动后允许的误差（归一化的取整误差；正常应为 0～1 像素）。
const POS_TOLERANCE: i32 = 1;

// ============================ 纯函数（可测） ============================

/// 把屏幕坐标换算成 SendInput 要的归一化值（0..65535）。
///
/// 依据：`MOUSEEVENTF_ABSOLUTE` 时 dx/dy 是 0..65535；
/// `MOUSEEVENTF_VIRTUALDESK` 时映射到整个虚拟桌面，
/// 所以要先减去虚拟桌面原点（副屏在主屏上方/左侧时原点是负数）。
pub fn normalize_abs(x: i32, y: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> (i32, i32) {
    let nx = if vw > 1 { ((x - vx) as i64 * 65535 / (vw - 1) as i64) as i32 } else { 0 };
    let ny = if vh > 1 { ((y - vy) as i64 * 65535 / (vh - 1) as i64) as i32 } else { 0 };
    (nx.clamp(0, 65535), ny.clamp(0, 65535))
}

/// 虚拟桌面范围：`(x, y, width, height)`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualScreen {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl VirtualScreen {
    /// 某个点是否在虚拟桌面内。
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    pub fn describe(&self) -> String {
        format!(
            "虚拟桌面 origin=({}, {}) size={}×{}",
            self.x, self.y, self.width, self.height
        )
    }
}

// ============================ 平台实现 ============================

#[cfg(target_os = "windows")]
mod platform {
    use super::*;

    // ── Win32 常量 ──────────────────────────────────────────────────
    const INPUT_MOUSE: u32 = 0;
    const MOUSEEVENTF_MOVE: u32 = 0x0001;
    const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
    const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
    const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
    const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
    const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
    const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
    const MOUSEEVENTF_WHEEL: u32 = 0x0800;
    const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
    const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
    const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;

    const SM_XVIRTUALSCREEN: i32 = 76;
    const SM_YVIRTUALSCREEN: i32 = 77;
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;

    const WHEEL_DELTA: i32 = 120;

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }

    /// 对应 Win32 的 MOUSEINPUT（x64 下 32 字节）。
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct MouseInput {
        dx: i32,
        dy: i32,
        mouse_data: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    /// 对应 Win32 的 INPUT。`type_` 后面由 repr(C) 自动补 4 字节对齐，
    /// 所以总大小应为 40（x64）。下面有测试守着。
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Input {
        type_: u32,
        mi: MouseInput,
    }

    #[link(name = "user32")]
    // 两个模块各自声明了 SendInput，但 INPUT 结构不同（键盘 / 鼠标）。
    // 指向的是同一个 Win32 函数，声明差异是刻意的；用 link_name 区分 Rust 名字后
    // 仍会触发这条 lint，所以在这里显式豁免。
    #[allow(clashing_extern_declarations)]
    unsafe extern "system" {
        /// 和 `unicode.rs` 里那份声明指向同一个 Win32 函数，但 INPUT 结构不同；
        /// 用 `link_name` 换个 Rust 名字，避免"redeclared with a different signature"。
        #[link_name = "SendInput"]
        fn send_input_raw(count: u32, inputs: *const Input, size: i32) -> u32;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
        fn SetProcessDPIAware() -> i32;
    }

    fn ensure_dpi_aware() {
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, Ordering::SeqCst) {
            // 已经 DPI-aware 时返回 0，无害；失败也不致命（只是坐标可能被缩放）
            unsafe {
                let _ = SetProcessDPIAware();
            }
        }
    }

    fn mouse_input(flags: u32, dx: i32, dy: i32, data: u32) -> Input {
        Input {
            type_: INPUT_MOUSE,
            mi: MouseInput { dx, dy, mouse_data: data, flags, time: 0, extra_info: 0 },
        }
    }

    fn send(inputs: &[Input]) -> Result<(), String> {
        let n = unsafe {
            send_input_raw(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<Input>() as i32)
        };
        if n as usize != inputs.len() {
            return Err(format!(
                "SendInput 只注入了 {n}/{} 个事件：{}",
                inputs.len(),
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    pub fn virtual_screen() -> VirtualScreen {
        unsafe {
            VirtualScreen {
                x: GetSystemMetrics(SM_XVIRTUALSCREEN),
                y: GetSystemMetrics(SM_YVIRTUALSCREEN),
                width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
                height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
            }
        }
    }

    pub fn position() -> Result<(i32, i32), String> {
        let mut p = Point::default();
        if unsafe { GetCursorPos(&mut p) } == 0 {
            return Err(format!("GetCursorPos 失败：{}", std::io::Error::last_os_error()));
        }
        Ok((p.x, p.y))
    }

    pub fn move_to(x: i32, y: i32) -> Result<(i32, i32), String> {
        ensure_dpi_aware();
        let screen = virtual_screen();
        if !screen.contains(x, y) {
            return Err(format!("坐标 ({x}, {y}) 不在{}内", screen.describe()));
        }
        let (nx, ny) = normalize_abs(x, y, screen.x, screen.y, screen.width, screen.height);
        send(&[mouse_input(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            nx,
            ny,
            0,
        )])?;

        // 自证：UIPI 会静默丢弃注入事件，SendInput 却返回成功。
        // 光标没到目标位置，最可能就是被丢弃了。
        let got = position()?;
        if (got.0 - x).abs() > POS_TOLERANCE || (got.1 - y).abs() > POS_TOLERANCE {
            return Err(format!(
                "鼠标没移到目标位置：期望 ({x}, {y})，实际 ({}, {})。\
                 若目标窗口是管理员权限，Windows 会静默丢弃来自普通权限进程的鼠标事件（UIPI）。",
                got.0, got.1
            ));
        }
        Ok(got)
    }

    pub fn click(button: crate::flow::MouseButton, count: u8) -> Result<(), String> {
        use crate::flow::MouseButton;
        let (down, up) = match button {
            MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        };
        let count = count.max(1);
        for i in 0..count {
            send(&[mouse_input(down, 0, 0, 0), mouse_input(up, 0, 0, 0)])?;
            if i + 1 < count {
                // 双击必须落在系统双击间隔内；30 ms 足够，也避免连点被合并。
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        }
        Ok(())
    }

    pub fn scroll(notches: i32, horizontal: bool) -> Result<(), String> {
        if notches == 0 {
            return Ok(());
        }
        let flags = if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL };
        let data = (notches * WHEEL_DELTA) as u32;
        send(&[mouse_input(flags, 0, 0, data)])
    }

    #[cfg(test)]
    mod size_tests {
        use super::*;

        #[test]
        fn struct_sizes_match_win32() {
            // 布局错了 SendInput 会读错字段，且不报错。
            assert_eq!(std::mem::size_of::<MouseInput>(), 32, "MOUSEINPUT 大小不对");
            assert_eq!(std::mem::size_of::<Input>(), 40, "INPUT 大小不对");
        }
    }
}

// ============================ 对外接口 ============================

#[cfg(target_os = "windows")]
pub use platform::{click, move_to, position, scroll, virtual_screen};

#[cfg(not(target_os = "windows"))]
mod stub {
    use super::VirtualScreen;

    fn unsupported() -> String {
        "鼠标操作只支持 Windows（其它平台的实现未验证，故意不假装能用）".into()
    }

    pub fn virtual_screen() -> VirtualScreen {
        VirtualScreen { x: 0, y: 0, width: 0, height: 0 }
    }
    pub fn position() -> Result<(i32, i32), String> {
        Err(unsupported())
    }
    pub fn move_to(_x: i32, _y: i32) -> Result<(i32, i32), String> {
        Err(unsupported())
    }
    pub fn click(_b: crate::flow::MouseButton, _c: u8) -> Result<(), String> {
        Err(unsupported())
    }
    pub fn scroll(_n: i32, _h: bool) -> Result<(), String> {
        Err(unsupported())
    }
}

#[cfg(not(target_os = "windows"))]
pub use stub::{click, move_to, position, scroll, virtual_screen};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_maps_corners() {
        let (x0, y0) = normalize_abs(0, 0, 0, 0, 1920, 1080);
        let (x1, y1) = normalize_abs(1919, 1079, 0, 0, 1920, 1080);
        assert_eq!((x0, y0), (0, 0));
        assert_eq!((x1, y1), (65535, 65535));
    }

    #[test]
    fn normalize_handles_negative_origin() {
        // 副屏在主屏左侧：虚拟桌面 origin.x = -1920，宽 3840。
        // x = 0 正好是两块屏的交界，应该落在归一化区间的中点附近。
        let (x, _) = normalize_abs(0, 0, -1920, 0, 3840, 1080);
        // 反算回去应能还原到 0 附近（允许 1 像素的取整误差）
        let back = (x as f64) * (3840.0 - 1.0) / 65535.0 + (-1920.0);
        assert!(back.abs() < 1.0, "归一化后反算回来是 {back}");
    }

    #[test]
    fn normalize_clamps_out_of_range() {
        let (x, y) = normalize_abs(-100, 5000, 0, 0, 1920, 1080);
        assert_eq!(x, 0);
        assert_eq!(y, 65535);
    }

    #[test]
    fn virtual_screen_contains() {
        let s = VirtualScreen { x: -1920, y: 0, width: 3840, height: 1080 };
        assert!(s.contains(-1920, 0));
        assert!(s.contains(0, 1079));
        assert!(!s.contains(1920, 0));
        assert!(!s.contains(0, 1080));
    }
}
