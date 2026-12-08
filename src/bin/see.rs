//! see —— 看一眼：把某个窗口（或全屏）截成一张 PNG。
//!
//! 它只做一件事：**看见屏幕**——这件事命令行做不到。
//!
//! 用法：
//!   see                                    # 全屏
//!   see --window "记事本|Notepad"           # 只截匹配到的窗口（被遮挡也能截）
//!   see --window "cmd" --scale 0.5         # 缩小一半（图更小）
//!   see --window "code" --out shot.png
//!
//! 输出三行：PNG 路径 / 截的是什么 / 尺寸与体积。退出码 0 成功，1 失败。

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("  ❌ {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() {
    println!("see —— 截一张能看的图");
    println!();
    println!("用法:");
    println!("  see [--window <匹配模式>] [--scale <0<比例<=1>] [--out <路径>]");
    println!();
    println!("  --window <模式>  只截匹配到的窗口；支持 A|B 多候选；被遮挡也能截");
    println!("  --scale <比例>   缩小比例（默认 1.0）；图越小，打开越快");
    println!("  --out <路径>     输出 PNG；默认写到临时目录");
}

fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(|s| s.as_str())
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        usage();
        return Ok(ExitCode::SUCCESS);
    }

    let pattern = arg_value(args, "--window");

    let scale: f64 = match arg_value(args, "--scale") {
        Some(s) => s
            .parse()
            .map_err(|_| format!("--scale 需要一个数字（例如 0.5），收到 {s:?}"))?,
        None => 1.0,
    };
    if !(scale > 0.0 && scale <= 1.0) {
        return Err(format!("--scale 必须在 (0, 1] 之间，收到 {scale}"));
    }

    let out = match arg_value(args, "--out") {
        Some(p) => PathBuf::from(p),
        None => {
            let dir = std::env::temp_dir().join("see");
            std::fs::create_dir_all(&dir).map_err(|e| format!("建临时目录失败：{e}"))?;
            dir.join(format!("see-{}.png", std::process::id()))
        }
    };

    // 截什么
    let (bmp, what, fell_back) = match pattern {
        Some(p) => {
            let hits = taiben::input::win::find_windows(p);
            let Some((hwnd, title)) = hits.into_iter().next() else {
                return Err(format!("没有窗口匹配「{p}」（用 see 不带参数先看全屏？）"));
            };
            let (b, fell_back) = taiben::shot::capture_window(hwnd)
                .map_err(|e| format!("截窗口失败（hwnd={hwnd}）：{e}"))?;
            (b, format!("窗口「{title}」hwnd={hwnd}"), fell_back)
        }
        None => {
            let b = taiben::shot::capture_screen().map_err(|e| format!("全屏截图失败：{e}"))?;
            (b, "全屏".to_string(), false)
        }
    };

    let scaled = bmp.scale(scale);
    if let Some(dir) = out.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|e| format!("建输出目录失败：{e}"))?;
        }
    }
    scaled
        .save_png(&out)
        .map_err(|e| format!("写 PNG 失败（{}）：{e}", out.display()))?;

    let bytes = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    println!("{}", out.display());
    println!("  {what}");
    println!(
        "  {}x{}{}  {} KB",
        scaled.width,
        scaled.height,
        if (scale - 1.0).abs() > f64::EPSILON {
            format!("（原始 × {scale}）")
        } else {
            String::new()
        },
        bytes / 1024
    );
    if fell_back {
        println!("  ⚠ 窗口截取失败，已退回全屏");
    }
    Ok(ExitCode::SUCCESS)
}
