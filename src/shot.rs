//! 截图：给引擎一只「眼睛」。
//!
//! # 为什么需要它
//!
//! 到今天为止，taiben 判断"做对没有"只能靠硬指标：文件字节、退出码、窗口/进程是否
//! 存在。凡是**必须看一眼**才知道的事——界面上那个红色提示出现了没有、按钮是不是
//! 灰的、弹窗写的是什么——引擎完全瞎。
//!
//! 截图补的就是这一半。但要说清它的边界：
//!
//! - 它扩展的是**调用者的判断范围**，不是**流程的自动验证**。
//!   "界面上显示保存成功"没有客观判据，写不进 `expect`；只能人看了说"有"。
//! - 因此本模块**只负责产出图像**，不做任何断言。
//!
//! # 为什么按窗口截，而不只截全屏
//!
//! 全屏 1920×1080 的图太大：读一次代价很高，而其中九成是无关内容。
//! 截目标窗口通常只有它的几分之一，而且能对准。
//!
//! 窗口截图优先用 `PrintWindow`——它能截**被其它窗口遮住**的窗口；
//! 失败时（有些硬件加速的界面会返回全黑）回退成"按屏幕矩形 BitBlt"，
//! 后者只能截到**当前可见**的部分，这也是它作为回退的原因。
//!
//! # DPI
//!
//! 进程若不是 DPI-aware，`GetSystemMetrics`/`GetWindowRect` 返回的是**逻辑像素**，
//! 截出来的图会被系统缩放，小字更糊。所以这里在第一次截图前调用一次 `SetProcessDPIAware`，
//! 让后续的坐标与像素计算都在物理像素下进行。

use std::path::Path;

/// 一张位图：RGBA8、行优先、无 padding。
#[derive(Debug, Clone)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    /// 长度必须是 `width * height * 4`
    pub rgba: Vec<u8>,
}

impl Bitmap {
    /// 按比例缩小（最近邻）。
    ///
    /// 只做缩小：放大不增加信息，只会让图更贵。`factor` 会被限制在 `(0, 1]`。
    pub fn scale(&self, factor: f64) -> Bitmap {
        let f = if factor.is_finite() && factor > 0.0 {
            factor.min(1.0)
        } else {
            1.0
        };
        if f >= 0.999 {
            return self.clone();
        }
        let w = ((self.width as f64 * f).round() as u32).max(1);
        let h = ((self.height as f64 * f).round() as u32).max(1);
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];

        for y in 0..h {
            // 最近邻：直接映射回原图行
            let sy = ((y as f64) / f).floor().min((self.height - 1) as f64) as u32;
            for x in 0..w {
                let sx = ((x as f64) / f).floor().min((self.width - 1) as f64) as u32;
                let si = ((sy as usize) * (self.width as usize) + (sx as usize)) * 4;
                let di = ((y as usize) * (w as usize) + (x as usize)) * 4;
                rgba[di..di + 4].copy_from_slice(&self.rgba[si..si + 4]);
            }
        }
        Bitmap { width: w, height: h, rgba }
    }

    /// 存成 PNG。
    ///
    /// 用 `png` crate 而不是手写编码器：自己写免不了实现 deflate，那是几百行
    /// 与主题无关的代码，而截图的正确性应该由测试保证、不该由新编码器保证。
    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        if self.rgba.len() != (self.width as usize) * (self.height as usize) * 4 {
            return Err(format!(
                "位图数据长度不对：{} 字节，应为 {}x{}x4",
                self.rgba.len(),
                self.width,
                self.height
            ));
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录失败（{}）：{e}", parent.display()))?;
            }
        }

        let mut buf: Vec<u8> = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut buf, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| format!("写 PNG 头失败：{e}"))?;
            writer
                .write_image_data(&self.rgba)
                .map_err(|e| format!("写 PNG 数据失败：{e}"))?;
        }
        std::fs::write(path, &buf).map_err(|e| format!("保存失败（{}）：{e}", path.display()))
    }

    /// 全黑？用于判断 `PrintWindow` 是否只是交了一张空图。
    fn is_all_black(&self) -> bool {
        self.rgba
            .chunks_exact(4)
            .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0)
    }
}

#[cfg(windows)]
mod platform {
    use super::Bitmap;
    use std::ffi::c_void;
    use std::sync::Once;

    type Handle = isize;
    type Hdc = isize;
    type Hbitmap = isize;

    const DIB_RGB_COLORS: u32 = 0;
    const SRCCOPY: u32 = 0x00CC_0020;
    /// Windows 8.1+：让 `PrintWindow` 渲染完整内容（含 DirectComposition 界面）
    const PW_RENDERFULLCONTENT: u32 = 2;

    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_ppm: i32,
        y_ppm: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 3],
    }

    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDC(hwnd: Handle) -> Hdc;
        fn ReleaseDC(hwnd: Handle, hdc: Hdc) -> i32;
        fn PrintWindow(hwnd: Handle, hdc: Hdc, flags: u32) -> i32;
        fn GetWindowRect(hwnd: Handle, rect: *mut Rect) -> i32;
        fn SetProcessDPIAware() -> i32;
        fn IsIconic(hwnd: Handle) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        fn DeleteDC(hdc: Hdc) -> i32;
        fn SelectObject(hdc: Hdc, obj: Handle) -> Handle;
        fn DeleteObject(obj: Handle) -> i32;
        fn CreateDIBSection(
            hdc: Hdc,
            bmi: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: Handle,
            offset: u32,
        ) -> Hbitmap;
        fn BitBlt(
            dst: Hdc,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            src: Hdc,
            sx: i32,
            sy: i32,
            rop: u32,
        ) -> i32;
    }

    fn dpi_aware_once() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| unsafe {
            // 失败也不要紧：返回 0 表示已经声明过或系统不支持
            SetProcessDPIAware();
        });
    }

    /// 宽度 0 = 整个虚拟屏幕
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;

    /// 建一个 32bpp 自顶向下的 DIB，返回（内存 DC, 位图句柄, 数据指针）
    fn make_dib(width: i32, height: i32) -> Result<(Hdc, Hbitmap, *mut u8), String> {
        unsafe {
        let screen = GetDC(0);
        if screen == 0 {
            return Err("GetDC(NULL) 失败".to_string());
        }
        let mem = CreateCompatibleDC(screen);
        ReleaseDC(0, screen);
        if mem == 0 {
            return Err("CreateCompatibleDC 失败".to_string());
        }

        let bmi = BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width,
                // 负高度 = 自顶向下，行序与我们的 Vec 一致
                height: -height,
                planes: 1,
                bit_count: 32,
                compression: 0, // BI_RGB
                size_image: 0,
                x_ppm: 0,
                y_ppm: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0; 3],
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbm = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
        if hbm == 0 || bits.is_null() {
            DeleteDC(mem);
            return Err("CreateDIBSection 失败".to_string());
        }
        SelectObject(mem, hbm);
        Ok((mem, hbm, bits as *mut u8))
        }
    }

    fn release(mem: Hdc, hbm: Hbitmap) {
        unsafe {
            DeleteObject(hbm);
            DeleteDC(mem);
        }
    }

    /// BGRA（GDI 顺序）→ RGBA，并补 alpha=255
    fn to_bitmap(bits: *const u8, width: u32, height: u32) -> Bitmap {
        let px = (width as usize) * (height as usize);
        let mut rgba = vec![0u8; px * 4];
        unsafe {
            for i in 0..px {
                let s = i * 4;
                rgba[s] = *bits.add(s + 2); // R
                rgba[s + 1] = *bits.add(s + 1); // G
                rgba[s + 2] = *bits.add(s); // B
                rgba[s + 3] = 255;
            }
        }
        Bitmap { width, height, rgba }
    }

    /// 截整个虚拟屏幕（多显示器时为并集大小）。
    pub fn capture_screen() -> Result<Bitmap, String> {
        dpi_aware_once();
        unsafe {
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if w <= 0 || h <= 0 {
                return Err(format!("拿不到屏幕尺寸（{w}x{h}）"));
            }
            let (mem, hbm, bits) = make_dib(w, h)?;
            let screen = GetDC(0);
            let ok = BitBlt(mem, 0, 0, w, h, screen, 0, 0, SRCCOPY);
            ReleaseDC(0, screen);
            if ok == 0 {
                release(mem, hbm);
                return Err("BitBlt 截屏失败".to_string());
            }
            let out = to_bitmap(bits, w as u32, h as u32);
            release(mem, hbm);
            Ok(out)
        }
    }

    /// 截指定窗口。优先 `PrintWindow`（可截被遮挡的窗口），失败或全黑时回退到屏幕矩形。
    ///
    /// 返回（位图, 是否用了回退）。回退意味着「只截到了当前屏幕上可见的那部分」，
    /// 调用方应当据此提示用户。
    pub fn capture_window(hwnd: i64) -> Result<(Bitmap, bool), String> {
        dpi_aware_once();
        let hwnd = hwnd as Handle;
        unsafe {
            if hwnd == 0 {
                return Err("窗口句柄为空".to_string());
            }
            if IsIconic(hwnd) != 0 {
                return Err(format!(
                    "窗口 hwnd={hwnd} 处于最小化状态：截出来会是黑图，请先还原它"
                ));
            }
            let mut rect = Rect::default();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return Err(format!("取不到 hwnd={hwnd} 的位置"));
            }
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            if w <= 0 || h <= 0 {
                return Err(format!("窗口尺寸异常（{w}x{h}）"));
            }

            let (mem, hbm, bits) = make_dib(w, h)?;

            let printed = PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT);
            let mut from_screen = false;
            if printed != 0 {
                // 有些硬件加速的界面会"成功"但交出全黑图，这里要识破
                let probe = to_bitmap(bits, w as u32, h as u32);
                if probe.is_all_black() {
                    from_screen = true;
                }
            } else {
                from_screen = true;
            }

            if from_screen {
                let screen = GetDC(0);
                let ok = BitBlt(mem, 0, 0, w, h, screen, rect.left, rect.top, SRCCOPY);
                ReleaseDC(0, screen);
                if ok == 0 {
                    release(mem, hbm);
                    return Err("窗口截图失败（PrintWindow 与 BitBlt 都失败）".to_string());
                }
            }

            let out = to_bitmap(bits, w as u32, h as u32);
            release(mem, hbm);
            Ok((out, from_screen))
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::Bitmap;
    pub fn capture_screen() -> Result<Bitmap, String> {
        Err("截图只支持 Windows".to_string())
    }
    pub fn capture_window(_hwnd: i64) -> Result<(Bitmap, bool), String> {
        Err("截图只支持 Windows".to_string())
    }
}

/// 截整个屏幕。
pub fn capture_screen() -> Result<Bitmap, String> {
    platform::capture_screen()
}

/// 截指定窗口；第二个返回值表示是否退化成"按屏幕矩形截"（只能截到可见部分）。
pub fn capture_window(hwnd: i64) -> Result<(Bitmap, bool), String> {
    platform::capture_window(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> Bitmap {
        // 2x2：红、绿、蓝、白
        Bitmap {
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        }
    }

    #[test]
    fn scale_down_halves_size_and_keeps_corners() {
        let b = tiny().scale(0.5);
        assert_eq!((b.width, b.height), (1, 1));
        assert_eq!(&b.rgba[0..4], &[255, 0, 0, 255], "左上角应是红色");
    }

    #[test]
    fn scale_never_upscales() {
        let b = tiny().scale(4.0);
        assert_eq!((b.width, b.height), (2, 2), "factor > 1 应被夹到 1");
        assert_eq!(b.rgba.len(), 16);
    }

    #[test]
    fn scale_handles_bad_factor() {
        for f in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let b = tiny().scale(f);
            assert_eq!((b.width, b.height), (2, 2), "非法 factor={f} 应按 1 处理");
        }
    }

    #[test]
    fn save_png_writes_valid_header() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target-test-tmp");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("shot-test.png");
        tiny().save_png(&p).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n", "PNG 签名");
        // IHDR 紧跟在 8 字节签名 + 4 字节长度 + 4 字节类型之后
        assert_eq!(&bytes[12..16], b"IHDR");
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        assert_eq!((w, h), (2, 2));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn save_png_rejects_wrong_buffer_length() {
        let bad = Bitmap { width: 2, height: 2, rgba: vec![0; 3] };
        let p = std::env::temp_dir().join("taiben-bad.png");
        let e = bad.save_png(&p).unwrap_err();
        assert!(e.contains("长度不对"), "{e}");
    }
}
