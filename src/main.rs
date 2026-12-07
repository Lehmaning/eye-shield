//! Eye-Shield 实时屏幕防窥覆盖层（Windows，Direct3D 11 + 计算着色器）。
//!
//! 管线（全 GPU，CPU 只做 GDI 抓屏）：
//!   1. GDI BitBlt 抓整屏到 DIB 缓冲（capture.rs），上传纹理
//!   2. 两趟可分离高斯模糊得到模糊目标 targ（blur.hlsl）
//!   3. protect.cs：棋盘格互补色 / 黑白抖动网点 / 直通，由 flags 运行时选择（Algorithm 1）
//!   4. 整屏合成结果写入置顶不透明覆盖层（overlay.rs，WDA_EXCLUDEFROMCAPTURE 防回授）
//!
//! 特效由 %LOCALAPPDATA%\EyeShield\config.toml 控制（只存开关与参数，不含公式）：
//!   - 棋盘格互补色（需要 blur 开启）
//!   - 黑白抖动网点（与棋盘格互斥）
//!   - 整机亮度（热键循环 100%/66%/33%）
//!   - 热重载：改 config.toml 一分钟内自动生效，无需重启
//!
//! 热键（候选键依次尝试注册，本机实际注册成功的是 Ctrl+Alt+F/B/Q）：
//!   - 切换：Ctrl+Alt+F
//!   - 亮度档位：Ctrl+Alt+B
//!   - 退出：Ctrl+Alt+Q
//!
//! 命令行：
//!   --off        以关闭防窥状态启动
//!   --dump <dir> 把 src/targ/out 三张纹理导出 PNG（离线核对用）
//!   --precompile [dir] 把着色器编译成 DXBC 后退出（生成分发版本用）
#![windows_subsystem = "windows"]
mod capture;
mod config;
mod compute;
mod logf;
mod overlay;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use compute::{ProtectParams, Protector};
use overlay::Overlay;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::HiDpi::*;

const HOT_TOGGLE: i32 = 1;
const HOT_DIM: i32 = 3;
const HOT_EXIT: i32 = 2;

// 枚举所有附加到桌面的输出，按桌面原点覆盖加分 + 面积打分选主屏
fn find_primary_output(factory: &IDXGIFactory) -> Result<(String, RECT)> {
    unsafe {
        let mut best: Option<(i64, String, RECT)> = None;
        for i in 0..16 {
            let adapter = match factory.EnumAdapters(i) {
                Ok(a) => a,
                Err(_) => break,
            };
            for j in 0..8 {
                let output = match adapter.EnumOutputs(j) {
                    Ok(o) => o,
                    Err(_) => break,
                };
                let desc = output.GetDesc()?;
                if desc.AttachedToDesktop.into() {
                    let name = String::from_utf16_lossy(&desc.DeviceName);
                    let r = desc.DesktopCoordinates;
                    let area = ((r.right - r.left) as i64) * ((r.bottom - r.top) as i64);
                    let origin_covered = (r.left <= 0 && r.top <= 0) as i64;
                    let score = area + origin_covered * 10_000_000;
                    let take = best.as_ref().map(|(s, _, _)| score > *s).unwrap_or(true);
                    if take {
                        best = Some((score, name, r));
                    }
                }
            }
        }
        if let Some((_, name, r)) = best {
            Ok((name, r))
        } else {
            Err(Error::from_hresult(HRESULT(0x80070490u32 as i32)))
        }
    }
}

fn main() -> Result<()> {
    run()
}

fn run() -> Result<()> {
    unsafe {
        logf::init();
        crate::logln!("[init] DPI 感知");
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // --precompile [dir]：把所有着色器编译成 DXBC 后退出（生成分发版本用）
        {
            let args: Vec<String> = std::env::args().collect();
            if let Some(pos) = args.iter().position(|a| a == "--precompile") {
                let dir = args.get(pos + 1).cloned().unwrap_or_else(|| {
                    let mut d = std::env::current_exe()
                        .ok()
                        .and_then(|e| e.parent().map(|p| p.to_path_buf()))
                        .unwrap_or_else(|| std::path::PathBuf::from("."));
                    d.push("shaders");
                    d.push("precompiled");
                    d.to_string_lossy().into_owned()
                });
                match compute::precompile_all(&std::path::PathBuf::from(&dir)) {
                    Ok(()) => crate::logln!("[precompile] 完成，输出目录：{dir}"),
                    Err(e) => crate::logln!("[precompile] 失败：{e:?}"),
                }
                return Ok(());
            }
        }

        let factory = CreateDXGIFactory1()?;
        let (label, rect) = find_primary_output(&factory)?;
        // 本机 D3D11CreateDevice(None, ...) 直接报 E_INVALIDARG，必须枚举 adapter 后传入
        let adapter = factory.EnumAdapters(0)?;
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        crate::logln!("[init] creating device on adapter0");
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE(std::ptr::null_mut()),
            D3D11_CREATE_DEVICE_FLAG(0),
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let device = device.unwrap();
        let context = context.unwrap();
        crate::logln!("[init] device ok");
        let (x, y) = (rect.left, rect.top);
        let (w, h) = ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32);
        crate::logln!("[init] 主屏 {label} ({x},{y} {w}x{h})");

        let factory2 = factory.cast::<IDXGIFactory2>()?;
        let title_buf = "EyeShield\0".encode_utf16().collect::<Vec<u16>>();
        let overlay = Overlay::new(&device, &factory2, x, y, w, h, PCWSTR(title_buf.as_ptr()))?;
        crate::logln!("[init] overlay ok");

        let protector = Protector::new(device.clone(), context.clone(), w, h)?;
        crate::logln!("[init] protector ok");

        let cap = capture::ScreenCapture::new(x, y, w, h)?;
        crate::logln!("[init] 抓屏就绪");
        // 特效配置（config.toml，只存开关与参数）
        let cfg_path = config::config_path();
        let (cfg, cfg_warnings) = config::load_or_create(&cfg_path);
        for w2 in &cfg_warnings {
            crate::logln!("[config] {w2}");
        }
        let mut params = ProtectParams::from_config(&cfg);
        let dim_levels = [1.0f32, 0.66f32, 0.33f32];
        let mut dim_idx = 0usize;
        for (i, lv) in dim_levels.iter().enumerate() {
            if (lv - params.alpha).abs() < (dim_levels[dim_idx] - params.alpha).abs() {
                dim_idx = i;
            }
        }
        params.alpha = dim_levels[dim_idx];
        crate::logln!("[init] flags={} sigma={} grid={} pix={} brightness={} ({}%) 配置 {}",
            params.flags, params.sigma, params.grid, params.pix_size,
            params.alpha, (params.alpha * 100.0) as u32, cfg_path.display());

        const TOGGLE_KEYS: [u32; 8] = [0x46, 0x44, 0x42, 0x47, 0x4C, 0x4D, 0x54, 0x59]; // F 优先，退 D
        const DIM_KEYS: [u32; 8] = [0x42, 0x47, 0x4C, 0x4D, 0x54, 0x59, 0x55, 0x49];
        const EXIT_KEYS: [u32; 8] = [0x51, 0x57, 0x45, 0x52, 0x54, 0x59, 0x55, 0x4F];
        let mut toggle_vk = TOGGLE_KEYS[0];
        let mut dim_vk = DIM_KEYS[0];
        let mut exit_vk = EXIT_KEYS[0];
        for vk in TOGGLE_KEYS.iter() {
            if Overlay::register_hotkey(overlay.hwnd, HOT_TOGGLE, *vk).is_ok() { toggle_vk = *vk; break; }
        }
        for vk in DIM_KEYS.iter() {
            if Overlay::register_hotkey(overlay.hwnd, HOT_DIM, *vk).is_ok() { dim_vk = *vk; break; }
        }
        for vk in EXIT_KEYS.iter() {
            if Overlay::register_hotkey(overlay.hwnd, HOT_EXIT, *vk).is_ok() { exit_vk = *vk; break; }
        }
        crate::logln!("[hotkey] 切换键 Ctrl+Alt+{}", (toggle_vk as u8) as char);
        crate::logln!("[hotkey] 亮度档位键 Ctrl+Alt+{}", (dim_vk as u8) as char);
        crate::logln!("[hotkey] 退出键 Ctrl+Alt+{}", (exit_vk as u8) as char);

        let enabled = AtomicBool::new(!std::env::args().any(|a| a == "--off"));
        if !enabled.load(Ordering::Relaxed) {
            crate::logln!("[init] --off：覆盖层隐藏，按热键显示");
            overlay.set_enabled(false);
        }

        let mut last_cfg_check = Instant::now();
        let mut last_cfg_mtime = config::file_mtime(&cfg_path);
        let mut shown: u64 = 0;
        let mut dim_alpha_applied: Option<u8> = None;
        let start = Instant::now();

        loop {
            if !Overlay::pump() {
                crate::logln!("[main] 收到退出消息");
                break;
            }
            let hk = Overlay::take_hotkey();
            if hk == HOT_EXIT {
                crate::logln!("[hotkey] 退出");
                break;
            }
            if hk == HOT_TOGGLE {
                let on = !enabled.load(Ordering::Relaxed);
                enabled.store(on, Ordering::Relaxed);
                overlay.set_enabled(on);
                crate::logln!("[hotkey] 模式切换: 防窥{}", if on { "开" } else { "关" });
            }
            if hk == HOT_DIM {
                dim_idx = (dim_idx + 1) % 3;
                params.alpha = dim_levels[dim_idx];
                crate::logln!("[hotkey] 亮度档位: {} ({:.0}%)", params.alpha, params.alpha * 100.0);
            }
            // 配置热重载：每秒检查一次文件修改时间
            if last_cfg_check.elapsed() >= Duration::from_secs(1) {
                last_cfg_check = Instant::now();
                let m_now = config::file_mtime(&cfg_path);
                if m_now != last_cfg_mtime {
                    last_cfg_mtime = m_now;
                    let (new_cfg, warns) = config::load_or_create(&cfg_path);
                    for w2 in &warns {
                        crate::logln!("[config] {w2}");
                    }
                    let mut new_params = ProtectParams::from_config(&new_cfg);
                    let mut idx = 0usize;
                    for (i, lv) in dim_levels.iter().enumerate() {
                        if (lv - new_params.alpha).abs() < (dim_levels[idx] - new_params.alpha).abs() {
                            idx = i;
                        }
                    }
                    new_params.alpha = dim_levels[idx];
                    dim_idx = idx;
                    if new_params.flags != params.flags
                        || (new_params.alpha - params.alpha).abs() > 0.001
                        || new_params.sigma != params.sigma
                        || new_params.grid != params.grid
                        || new_params.pix_size != params.pix_size
                    {
                        crate::logln!("[config] 热重载 flags={} sigma={} grid={} pix={} brightness={}",
                            new_params.flags, new_params.sigma, new_params.grid, new_params.pix_size, new_params.alpha);
                    }
                    params = new_params;
                }
            }
            if !enabled.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            // 只调暗模式：不抓屏，用半透明黑层。抓屏会把覆盖层自己抓进去形成回授，20 FPS 下 1 秒内衰减到全黑。
            if params.flags == 0 {
                let a = ((1.0 - params.alpha) * 255.0).round().clamp(0.0, 255.0) as u8;
                if dim_alpha_applied != Some(a) {
                    overlay.set_alpha(a);
                    dim_alpha_applied = Some(a);
                    crate::logln!("[dim] 半透明黑层 alpha={a}（亮度 {:.0}%）", params.alpha * 100.0);
                }
                unsafe { overlay.present_black(&context); }
                shown += 1;
                if shown % 30 == 0 {
                    let el = start.elapsed();
                    crate::logln!("[main] {} 帧, {:.1} FPS, 运行 {:.0}s", shown, shown as f64 / el.as_secs_f64(), el.as_secs_f64());
                }
                std::thread::sleep(Duration::from_millis(33));
                continue;
            }
            // 从只调暗模式切回其他模式：恢复不透明
            if dim_alpha_applied.is_some() {
                overlay.set_alpha(255);
                dim_alpha_applied = None;
                crate::logln!("[dim] 退出只调暗模式，恢复不透明");
            }
            // 抓屏 -> 上传 -> GPU 模糊+效果 -> 覆盖层显示
            if let Err(e) = cap.grab() {
                crate::logln!("[main] 抓屏失败: {e:?}，跳过本帧");
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
            context.UpdateSubresource(&protector.upload_tex, 0, None, cap.bits as *const _, cap.stride, 0);
            protector.run(&params)?;
            overlay.present(&context, &protector.out_tex)?;
            shown += 1;
            if shown % 30 == 0 {
                let el = start.elapsed();
                crate::logln!("[main] {} 帧, {:.1} FPS, 运行 {:.0}s", shown, shown as f64 / el.as_secs_f64(), el.as_secs_f64());
            }
            std::thread::sleep(Duration::from_millis(16));
        }

        // 可选：--dump <dir> 导出 src/targ/out 三张纹理（离线核对用）
        if let Some(pos) = std::env::args().position(|a| a == "--dump") {
            if let Some(dir) = std::env::args().nth(pos + 1) {
                let dump_to = |name: &str, tex: &ID3D11Texture2D| -> Result<()> {
                    let mut rtex: Option<ID3D11Texture2D> = None;
                    device.CreateTexture2D(&D3D11_TEXTURE2D_DESC {
                        Width: w,
                        Height: h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    }, None, Some(&mut rtex))?;
                    let rt = rtex.unwrap();
                    context.CopyResource(&rt, tex);
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    context.Map(&rt, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                    let bytes = unsafe { std::slice::from_raw_parts(mapped.pData as *const u8, (mapped.RowPitch as u32 * h) as usize) };
                    let rgba: Vec<u8> = bytes.chunks_exact(4).flat_map(|c| [c[2], c[1], c[0], c[3]]).collect();
                    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
                    match image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(w, h, rgba) {
                        Some(img) => match img.save(&path) {
                            Ok(()) => crate::logln!("[dump] 已导出 {} -> {}", name, path.display()),
                            Err(e) => crate::logln!("[dump] 保存失败: {e:?}"),
                        },
                        None => crate::logln!("[dump] 像素缓冲尺寸不符，导出 {} 失败", name),
                    }
                    Ok(())
                };
                let _ = dump_to("src", &protector.src_tex);
                let _ = dump_to("targ", &protector.targ_tex);
                let _ = dump_to("out", &protector.out_tex);
            }
        }

        Overlay::unregister_hotkey(overlay.hwnd, HOT_TOGGLE);
        Overlay::unregister_hotkey(overlay.hwnd, HOT_DIM);
        Overlay::unregister_hotkey(overlay.hwnd, HOT_EXIT);
        Ok(())
    }
}







