//! 平台相关的窗口查询。
//!
//! Windows 上用 user32.dll 的原生接口；其它平台返回空值，
//! 保证代码能跨平台编译（但功能明确标注"未验证"）。
//!
//! 为什么不用 `windows` 或 `winsafe` crate：
//! 我们只需要 5 个函数，手写 `extern` 声明可以**避免额外依赖和版本冲突**
//! 不引 `windows` crate，是为了保持单依赖、避免重复编译。

use serde::Serialize;

/// 前台窗口的摘要信息，用于日志和 `probe` 输出。
#[derive(Debug, Clone, Serialize)]
pub struct ForegroundInfo {
    /// 窗口句柄（Windows 上是 HWND 的数值形式）。0 表示拿不到。
    pub hwnd: i64,
    /// 窗口所属进程 ID。
    pub pid: u32,
    /// 窗口标题（可能为空，很多应用不设标题）。
    pub title: String,
    /// 这个窗口是否属于本程序自己。
    /// 判断"目标窗口是否切到后台"时必须排除自己的窗口，
    /// 否则目标窗口被最大化就会被误判为"目标已后台"。
    pub is_self: bool,
}

impl ForegroundInfo {
    fn unknown() -> Self {
        Self { hwnd: 0, pid: 0, title: String::new(), is_self: false }
    }
}

/// IME 转换模式里"本地语言（中文/日文/韩文）"的标志位。
///
/// `WM_IME_CONTROL` + `IMC_GETCONVERSIONMODE` 返回的值：
/// - 带这一位 → 输入法处于**中文（本地语言）**输入状态
/// - 不带       → 处于英文（字母数字）状态
///
/// 实测：微软拼音中文模式返回 `0x0401`，英文模式返回 `0x0000`。
pub const IME_CMODE_NATIVE: u32 = 0x0001;

/// 从 IME 转换模式里判断是否处于中文（本地语言）输入状态。
///
/// 抽成纯函数是为了能写单元测试——真正调 Win32 的那部分是环境相关的。
pub fn conversion_mode_is_native(mode: u32) -> bool {
    mode & IME_CMODE_NATIVE != 0
}

/// "跟随焦点"的哨兵目标值。
///
/// # 为什么用负数而不是 0
///
/// `0` 已经被用来表示"拿不到窗口"，很多地方
/// 据此直接报错。用一个**不可能等于真实 HWND** 的值当哨兵，
/// 就不会和"没拿到窗口"混淆：
///
/// - `hwnd == 0`               → 拿不到窗口（错误）
/// - `hwnd == FOLLOW_FOCUS`    → 不锁定窗口，发给当前前台
///
/// 跟随模式下 `wait_for_target` 不再比较句柄，只要求"前台不是本程序自己"。
pub const FOLLOW_FOCUS: i64 = -1;

/// 目标是不是"跟随焦点"模式。
pub fn is_follow_focus(target: i64) -> bool {
    target == FOLLOW_FOCUS
}

// ============================ Windows 实现 ============================

#[cfg(target_os = "windows")]
mod platform {
    use super::ForegroundInfo;
    use std::ffi::c_void;

    /// HWND 在 x64 上是 8 字节指针；用 isize 表达可以安全跨线程传递。
    pub type Hwnd = isize;

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    /// 对应 Win32 的 GUITHREADINFO 结构。
    /// 字段顺序与官方定义**必须完全一致**，否则读取会错位。
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct GuiThreadInfo {
        pub cb_size: u32,
        pub flags: u32,
        pub hwnd_active: Hwnd,
        pub hwnd_focus: Hwnd,
        pub hwnd_capture: Hwnd,
        pub hwnd_menu_owner: Hwnd,
        pub hwnd_move_size: Hwnd,
        pub hwnd_caret: Hwnd,
        pub rc_caret: Rect,
    }


    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> Hwnd;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
        fn GetGUIThreadInfo(thread_id: u32, info: *mut GuiThreadInfo) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
        fn IsWindow(hwnd: Hwnd) -> i32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        /// 枚举顶层窗口。回调返回 0 表示停止枚举。
        fn EnumWindows(callback: extern "system" fn(Hwnd, isize) -> i32, lparam: isize) -> i32;
        fn GetClassNameW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
        /// 带超时的 SendMessage：目标线程卡死时超时返回，不会把我们也卡死。
        fn SendMessageTimeoutW(
            hwnd: Hwnd,
            msg: u32,
            wparam: usize,
            lparam: isize,
            flags: u32,
            timeout: u32,
            result: *mut isize,
        ) -> isize;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SendMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
    }

    #[link(name = "imm32")]
    unsafe extern "system" {
        fn ImmGetDefaultIMEWnd(hwnd: Hwnd) -> Hwnd;
    }

    /// `WM_IME_CONTROL`：给 IME 窗口发控制消息
    const WM_IME_CONTROL: u32 = 0x0283;
    /// 查询当前转换模式（中文/英文）
    const IMC_GETCONVERSIONMODE: usize = 0x0001;
    /// 设置当前转换模式
    const IMC_SETCONVERSIONMODE: usize = 0x0002;
    /// `SendMessageTimeout` 标志：目标挂起就放弃，别把执行线程卡死
    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    /// 判断目标窗口的输入法当前是不是**中文**状态。
    ///
    /// 返回：
    /// - `Some(true)`  —— 确认是中文（本地语言）输入
    /// - `Some(false)` —— 确认是英文/字母数字输入
    /// - `None`        —— 检测不到（该窗口没有 IME 窗口，或目标应用不响应）
    ///
    /// # 为什么能跨进程检测
    /// `ImmGetDefaultIMEWnd` 接受**任意窗口**句柄，返回该线程的默认 IME 窗口；
    /// 再往那个窗口发 `WM_IME_CONTROL` 就能读到输入法状态。
    /// 所以我们不需要在目标进程里跑代码，也不需要附加线程输入。
    ///
    /// # 局限（必须知道）
    /// 游戏、部分自绘控件、远程桌面里的窗口可能根本没有 IME 窗口，
    /// 此时返回 `None`，调用方**必须**按"未知"处理，不能当成"英文"。
    pub fn ime_is_chinese(hwnd: i64) -> Option<bool> {
        if hwnd == 0 {
            return None;
        }
        let h = hwnd as Hwnd;
        let ime = unsafe { ImmGetDefaultIMEWnd(h) };
        if ime == 0 {
            return None;
        }
        let mode = unsafe { SendMessageW(ime, WM_IME_CONTROL, IMC_GETCONVERSIONMODE, 0) };
        // 注意：英文模式和调用失败都返回 0，无法区分。
        // 但"没有 IME 窗口"的情况上面已经排除，所以这里按"英文"处理是可接受的。
        Some(super::conversion_mode_is_native(mode as u32))
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        /// 取按键状态。返回值的第 0 位是"锁存"状态（CapsLock 是否亮着）。
        fn GetKeyState(vk: i32) -> i16;
    }

    /// VK_CAPITAL：大写锁定键的虚拟键码。
    const VK_CAPITAL: i32 = 0x14;

    /// 大写锁定当前是否开启。
    ///
    /// # 为什么这个必须检查
    ///
    /// CapsLock 对字母的作用是**反转 Shift**：
    /// 带 Shift 打出小写、不带 Shift 打出大写。
    ///
    /// 逐字注入正是靠"这个字符要不要按 Shift"来决定大小写的
    /// （VkKeyScanExW 给出的 shift 位）。所以开着 CapsLock 输入 Hello World，
    /// 实际会打出 hELLO wORLD —— 字符全对、大小写全反。
    ///
    /// 实测确认：用户开着 CapsLock 跑演示流程，echo Hello World
    /// 写进文件的正是 hELLO wORLD。
    ///
    /// 注意：这只是**检测并提示**，不会去改用户的大写锁定状态——
    /// 那是用户的东西，程序不该偷偷动。
    pub fn caps_lock_on() -> bool {
        unsafe { (GetKeyState(VK_CAPITAL) & 1) != 0 }
    }

    /// 读取输入法转换模式。
    ///
    /// `0x0000` = 英文/半角，`0x0001` = 中文，`0x0400` = 全角符号（可与前面的位组合）。
    pub fn ime_mode(hwnd: i64) -> Option<u32> {
        if hwnd == 0 {
            return None;
        }
        let ime = unsafe { ImmGetDefaultIMEWnd(hwnd as Hwnd) };
        if ime == 0 {
            return None;
        }
        let mut res: isize = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                ime,
                WM_IME_CONTROL,
                IMC_GETCONVERSIONMODE,
                0,
                SMTO_ABORTIFHUNG,
                300,
                &mut res,
            )
        };
        if ok == 0 {
            return None;
        }
        Some(res as u32)
    }

    /// 设置输入法转换模式（`0` = 切到英文/半角）。
    ///
    /// # 返回值的坑（实测）
    ///
    /// `WM_IME_CONTROL` + `IMC_SETCONVERSIONMODE` 的**返回值不可靠**：
    /// 实测返回 0（看起来像失败），但模式确实变了（回读从 `0x0001` 变成 `0x0000`）。
    ///
    /// 所以调用方**必须回读确认**，不能信这里的返回值。
    /// 这里返回的只表示"消息发出去了"。
    pub fn ime_set_mode(hwnd: i64, mode: u32) -> bool {
        if hwnd == 0 {
            return false;
        }
        let ime = unsafe { ImmGetDefaultIMEWnd(hwnd as Hwnd) };
        if ime == 0 {
            return false;
        }
        let mut res: isize = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                ime,
                WM_IME_CONTROL,
                IMC_SETCONVERSIONMODE,
                mode as isize,
                SMTO_ABORTIFHUNG,
                300,
                &mut res,
            )
        };
        ok != 0
    }

    /// 读取窗口标题。失败或为空时返回空字符串。
    pub fn window_title(hwnd: Hwnd) -> String {
        if hwnd == 0 {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    pub fn foreground() -> ForegroundInfo {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd == 0 {
            return ForegroundInfo::unknown();
        }
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        ForegroundInfo {
            hwnd: hwnd as i64,
            pid,
            title: window_title(hwnd),
            is_self: pid == std::process::id(),
        }
    }

    /// 窗口是否仍然存在（用于确认目标还没被关闭）。
    pub fn is_window(hwnd: i64) -> bool {
        hwnd != 0 && unsafe { IsWindow(hwnd as Hwnd) } != 0
    }

    pub fn is_window_visible(hwnd: i64) -> bool {
        hwnd != 0 && unsafe { IsWindowVisible(hwnd as Hwnd) } != 0
    }

    /// 查询某窗口是否显示文本插入符（光标）。
    ///
    /// 返回：
    /// - `Some(true)`  —— 有插入符，且位置有效
    /// - `Some(false)` —— 确认没有插入符
    /// - `None`        —— API 调用失败（例如目标进程权限不足），调用方应视为"检测不可用"
    ///
    /// 实现要点：必须先拿到窗口所属线程 ID，再查该线程的 GUI 状态；
    /// 只对拥有消息队列的线程有效，所以要对 `GetGUIThreadInfo` 的返回值做判断。
    pub fn caret_state(hwnd: i64) -> Option<bool> {
        if hwnd == 0 {
            return None;
        }
        let h = hwnd as Hwnd;
        let mut pid: u32 = 0;
        let tid = unsafe { GetWindowThreadProcessId(h, &mut pid) };
        if tid == 0 {
            return None;
        }
        let mut info = GuiThreadInfo {
            cb_size: std::mem::size_of::<GuiThreadInfo>() as u32,
            ..Default::default()
        };
        let ok = unsafe { GetGUIThreadInfo(tid, &mut info) };
        if ok == 0 {
            // 调用失败：常见于跨权限级别、或目标线程没有消息队列
            return None;
        }
        // hwndCaret 非空才算有插入符；再校验光标矩形不是退化的 (0,0,0,0)
        let has_caret = info.hwnd_caret != 0
            && (info.rc_caret.right > info.rc_caret.left || info.rc_caret.bottom > info.rc_caret.top
                || info.rc_caret.left != 0 || info.rc_caret.top != 0);
        Some(has_caret)
    }

    /// 让目标窗口回到前台。用于"开始执行前把焦点交还目标"。
    ///
    /// 目前还没有调用方；等执行器支持"记住上一个外部窗口"后会用上。
    #[allow(dead_code)]
    pub fn set_foreground(hwnd: i64) -> bool {
        if hwnd == 0 {
            return false;
        }
        unsafe { SetForegroundWindow(hwnd as Hwnd) != 0 }
    }

    // 让编译器知道这些导入被用到了（部分函数目前还没有调用方）
    #[allow(dead_code)]
    fn _keep_imports_alive() {
        let _ = is_window(0);
        let _ = is_window_visible(0);
    }

    // ======================== 找窗口（给"等待条件"用） ========================

    /// 读取窗口类名，例如 `ConsoleWindowClass`（经典控制台）、
    /// `CASCADIA_HOSTING_WINDOW_CLASS`（Windows Terminal）、`Chrome_WidgetWin_1`。
    ///
    /// 类名比标题稳定得多：cmd 窗口的标题会随当前目录变化，但类名不变。
    pub fn window_class(hwnd: Hwnd) -> String {
        if hwnd == 0 {
            return String::new();
        }
        let mut buf = [0u16; 256];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    /// `EnumWindows` 回调用的上下文。
    ///
    /// 通过 `lparam` 传裸指针进来——这是 Win32 回调的唯一办法。
    /// 生命周期由 `find_windows` 的栈帧保证：枚举期间 ctx 一定还活着。
    struct FindCtx {
        /// 多个候选（全部小写）。命中任意一个即算找到。
        needles: Vec<String>,
        own_pid: u32,
        /// 收集到的所有命中窗口（按枚举顺序）
        hits: Vec<(Hwnd, String)>,
    }

    extern "system" fn find_window_proc(hwnd: Hwnd, lparam: isize) -> i32 {
        // SAFETY: lparam 由 find_windows 传入，指向一个仍然存活的 FindCtx
        let ctx = unsafe { &mut *(lparam as *mut FindCtx) };

        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1; // 继续
        }

        // 不看自己的窗口：否则"等 cmd"可能匹配到本程序自己的窗口
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == ctx.own_pid {
            return 1;
        }

        let title = window_title(hwnd);
        let class = window_class(hwnd);
        let title_low = title.to_lowercase();
        let class_low = class.to_lowercase();

        let hit = ctx
            .needles
            .iter()
            .any(|n| title_low.contains(n) || class_low.contains(n));
        if hit {
            ctx.hits
                .push((hwnd, if title.is_empty() { class } else { title }));
        }
        1 // 继续枚举，把所有命中都收齐
    }

    /// 找出**所有**匹配的可见窗口。
    ///
    /// 为什么要"所有"而不只是第一个：执行器需要区分
    /// 「开始等待之前就已经存在的窗口」和「等待期间新出现的窗口」。
    /// 只取第一个的话，旧窗口永远挡在前面，就永远等不到新窗口。
    pub fn find_windows(needle: &str) -> Vec<(i64, String)> {
        let needles = super::parse_window_needles(needle);
        if needles.is_empty() {
            return Vec::new();
        }
        let mut ctx = FindCtx {
            needles,
            own_pid: std::process::id(),
            hits: Vec::new(),
        };
        unsafe { EnumWindows(find_window_proc, &mut ctx as *mut FindCtx as isize) };
        ctx.hits.into_iter().map(|(h, t)| (h as i64, t)).collect()
    }

    /// 这个窗口是不是"控制台"（cmd / PowerShell 的宿主窗口）。
    ///
    /// # 为什么要区分
    ///
    /// 控制台**不接受 Unicode 直注**（SendInput + KEYEVENTF_UNICODE）——
    /// 它自己解释按键，不认 WM_CHAR。所以在控制台里只能走"按键注入"。
    ///
    /// 这一点和"绕过输入法"的策略直接冲突：
    /// 检测到中文输入法时，普通编辑框可以改用 Unicode 直注绕开；
    /// 但**控制台不能**，否则会变成"什么都没打进去"——比拼音吞字更糟、更难发现。
    ///
    /// 实测：Win11 的 cmd 跑在 Windows Terminal 里，
    /// 类名 CASCADIA_HOSTING_WINDOW_CLASS；老环境是 ConsoleWindowClass。
    pub fn is_console_window(hwnd: i64) -> bool {
        if hwnd == 0 {
            return false;
        }
        let class = window_class(hwnd as Hwnd).to_lowercase();
        class.contains("consolewindowclass")
            || class.contains("cascadia_hosting_window_class")
            || class.contains("pseudoconsolewindow")
    }

    /// 前台窗口是否匹配候选（标题或类名包含任一）。
    ///
    /// 返回 `(hwnd, 标题或类名)`。
    ///
    /// # 为什么需要"看前台"而不是"看是否存在"
    ///
    /// 实测：**Windows Terminal 把新的 cmd 开成"标签页"，不是新窗口**。
    /// 所以"等一个新窗口出现"在这种环境下永远等不到——句柄根本没变。
    ///
    /// 而执行器真正关心的是"**接下来这几个键发给哪个窗口**"，
    /// 那取决于前台，不取决于窗口是否存在。所以"等窗口"的判定应该是
    /// **"匹配的窗口成为前台"**，这样标签页、新窗口、切换窗口三种情况都能覆盖。
    pub fn foreground_matches(needle: &str) -> Option<(i64, String)> {
        let needles = super::parse_window_needles(needle);
        if needles.is_empty() {
            return None;
        }
        let fg = foreground();
        if fg.hwnd == 0 || fg.is_self {
            return None;
        }
        let class = window_class(fg.hwnd as Hwnd).to_lowercase();
        let title = fg.title.to_lowercase();
        let hit = needles
            .iter()
            .any(|n| title.contains(n) || class.contains(n));
        if hit {
            Some((
                fg.hwnd,
                if fg.title.is_empty() { class } else { fg.title },
            ))
        } else {
            None
        }
    }

    /// 找一个**可见**窗口，标题**或**类名包含任一候选（不区分大小写）。
    ///
    /// 执行器用的是 [`find_windows`]（要区分"开始前已存在"和"新出现"），
    /// 这个"取第一个"的版本留给将来的"测试等待条件"按钮用。
    #[allow(dead_code)]
    pub fn find_window(needle: &str) -> Option<(i64, String)> {
        find_windows(needle).into_iter().next()
    }

    /// 采样当前可见窗口，返回 "类名 | 标题" 形式的字符串。
    ///
    /// 用途：用户填"等窗口"条件时，如果不知道类名该写什么，
    /// 可以把这里输出的类名照抄过去。排除本程序自己的窗口。
    pub fn visible_windows_sample(limit: usize) -> Vec<String> {
        struct SampleCtx {
            own_pid: u32,
            limit: usize,
            out: Vec<String>,
        }

        extern "system" fn sample_proc(hwnd: Hwnd, lparam: isize) -> i32 {
            // SAFETY: lparam 由 visible_windows_sample 传入，指向存活的 SampleCtx
            let ctx = unsafe { &mut *(lparam as *mut SampleCtx) };
            if ctx.out.len() >= ctx.limit {
                return 0; // 收够了就停
            }
            if unsafe { IsWindowVisible(hwnd) } == 0 {
                return 1;
            }
            let mut pid: u32 = 0;
            unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
            if pid == ctx.own_pid {
                return 1;
            }
            let title = window_title(hwnd);
            // 没标题的窗口（大量隐藏/工具栏）对用户没有参考价值，跳过
            if title.trim().is_empty() {
                return 1;
            }
            let class = window_class(hwnd);
            ctx.out.push(format!("{class} | {title}"));
            1
        }

        let mut ctx = SampleCtx {
            own_pid: std::process::id(),
            limit,
            out: Vec::new(),
        };
        unsafe { EnumWindows(sample_proc, &mut ctx as *mut SampleCtx as isize) };
        ctx.out
    }

    #[allow(dead_code)]
    fn _unused(_: *mut c_void) {}
}

// ======================== 非 Windows 空实现 ========================

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::ForegroundInfo;

    pub fn foreground() -> ForegroundInfo {
        ForegroundInfo::unknown()
    }
    pub fn window_title(_hwnd: i64) -> String {
        String::new()
    }
    pub fn is_window(_hwnd: i64) -> bool {
        false
    }
    pub fn is_window_visible(_hwnd: i64) -> bool {
        false
    }
    /// 非 Windows 平台尚未实现插入符检测，统一返回 None（= 检测不可用）。
    /// 调用方据此走"人工介入"的降级路径。
    pub fn caret_state(_hwnd: i64) -> Option<bool> {
        None
    }
    pub fn set_foreground(_hwnd: i64) -> bool {
        false
    }
    /// 非 Windows 平台没有窗口类名概念。
    pub fn window_class(_hwnd: i64) -> String {
        String::new()
    }
    /// 非 Windows 平台不支持按标题找窗口，"等待窗口出现"会直接超时。
    pub fn find_window(_needle: &str) -> Option<(i64, String)> {
        None
    }
    pub fn find_windows(_needle: &str) -> Vec<(i64, String)> {
        Vec::new()
    }
    pub fn foreground_matches(_needle: &str) -> Option<(i64, String)> {
        None
    }
    pub fn visible_windows_sample(_limit: usize) -> Vec<String> {
        Vec::new()
    }
    pub fn caps_lock_on() -> bool {
        false
    }
    pub fn is_console_window(_hwnd: i64) -> bool {
        false
    }
    pub fn ime_mode(_hwnd: i64) -> Option<u32> {
        None
    }
    pub fn ime_set_mode(_hwnd: i64, _mode: u32) -> bool {
        false
    }
    /// 非 Windows 平台没有 IME 概念，返回 None（= 检测不可用）。
    pub fn ime_is_chinese(_hwnd: i64) -> Option<bool> {
        None
    }
}

/// 把"等窗口"的写法拆成候选列表。
///
/// 支持 A|B|C：命中任意一个即可。这样一份流程能同时适配
/// Windows Terminal（`CASCADIA_HOSTING_WINDOW_CLASS`）和老控制台（`ConsoleWindowClass`），
/// 用户不必知道自己那台机器属于哪种。
///
/// 规则：按 | 拆、去首尾空白、转小写、丢掉空项（所以 "a||b" 等同于 "a|b"）。
pub fn parse_window_needles(spec: &str) -> Vec<String> {
    spec.split('|')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

pub use platform::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_bit_detected() {
        // 实测：微软拼音中文模式 0x0401，英文模式 0x0000
        assert!(conversion_mode_is_native(0x0401), "0x0401 应判定为中文");
        assert!(conversion_mode_is_native(IME_CMODE_NATIVE), "只有 NATIVE 位也应判定为中文");
        assert!(!conversion_mode_is_native(0x0000), "0 应判定为英文");
        // 其它位（全角、符号等）不能误判成中文
        assert!(!conversion_mode_is_native(0x0400), "只有 SYMBOL 位不应判定为中文");
    }

    #[test]
    fn follow_focus_sentinel() {
        assert!(is_follow_focus(FOLLOW_FOCUS));
        assert!(!is_follow_focus(0), "0 是'拿不到窗口'，不能当成跟随");
        assert!(!is_follow_focus(12345));
        // 哨兵必须是负数：真实 HWND 不会是负的
        // 编译期就能检查的不变量，不用运行时断言
        const _: () = assert!(FOLLOW_FOCUS < 0);
    }

    #[test]
    fn window_needles_split_on_pipe() {
        let n = parse_window_needles("CASCADIA_HOSTING_WINDOW_CLASS|ConsoleWindowClass");
        assert_eq!(n.len(), 2, "两个候选都要保留");
        assert_eq!(n[0], "cascadia_hosting_window_class", "统一转小写");
        assert_eq!(n[1], "consolewindowclass");
    }

    #[test]
    fn window_needles_tolerates_noise() {
        // 前后空白、空项、空串都不能产生"永远匹配"的候选
        assert_eq!(parse_window_needles("  cmd  "), vec!["cmd".to_string()]);
        assert_eq!(parse_window_needles("a||b"), vec!["a".to_string(), "b".to_string()]);
        assert!(parse_window_needles("   ").is_empty(), "全空白 → 没有候选（= 永远等不到，而不是匹配所有窗口）");
        assert!(parse_window_needles("|||").is_empty());
    }
}
