//! Eye-Shield 覆盖层:全屏置顶、点击穿透的不透明窗口。
//! 说明:HWND 交换链只支持不透明模式(DXGI_ALPHA_MODE_IGNORE),逐像素透明必须走
//! DirectComposition 或 UpdateLayeredWindow。这里改为"自己算好整屏合成结果再整屏显示",
//! 不依赖窗口透明,行为稳定。
//! SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) 让桌面复制抓不到本窗口,避免回授。
use std::sync::atomic::{AtomicI32, Ordering};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Overlay {
    pub hwnd: HWND,
    pub swap: IDXGISwapChain1,
    pub back: ID3D11Texture2D,
    pub black: ID3D11Texture2D,
    pub w: u32,
    pub h: u32,
}

const WDA_EXCLUDEFROMCAPTURE: u32 = 0x00000011;
/// 窗口过程里收到 WM_HOTKEY 时记录热键编号,主循环读取后清零
static PENDING_HOTKEY: AtomicI32 = AtomicI32::new(0);

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_HOTKEY => {
                PENDING_HOTKEY.store(wp.0 as i32, Ordering::SeqCst);
                LRESULT(0)
            }
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

impl Overlay {
    pub fn new(
        device: &ID3D11Device,
        factory: &IDXGIFactory2,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        title: PCWSTR,
    ) -> Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let cls_name = w!("EyeShieldOverlayClass");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: WNDCLASS_STYLES(0),
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: cls_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            // 分层窗口 + 常驻 alpha 255:这样窗口对鼠标完全透明,点击和滚轮直接落到下面的程序。
            // 必须显式调用 SetLayeredWindowAttributes 设成常量 alpha,否则逐像素 alpha 会把画面合成掉。
            let style = WS_POPUP;
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(
                ex,
                cls_name,
                title,
                style,
                x,
                y,
                w as i32,
                h as i32,
                None,
                None,
                Some(hinst.into()),
                None,
            )?;

            // 让桌面复制抓不到本窗口,避免"抓到自己显示的画面"形成回授
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let _ = SetWindowDisplayAffinity(hwnd, WINDOW_DISPLAY_AFFINITY(WDA_EXCLUDEFROMCAPTURE));
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            let swap = factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None)?;
            let back: ID3D11Texture2D = swap.GetBuffer(0)?;

            // 纯黑纹理：只调暗模式作为半透明黑层内容，不抓屏也就没有回授。
            let zeros = vec![0u8; (w * h * 4) as usize];
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: zeros.as_ptr() as *const _,
                SysMemPitch: w * 4,
                SysMemSlicePitch: 0,
            };
            let mut black: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: 0,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                },
                Some(&init),
                Some(&mut black),
            )?;

            Ok(Self { hwnd, swap, back, black: black.unwrap(), w, h })
        }
    }

    /// 把计算结果拷到后备缓冲并呈现。
    pub unsafe fn present(&self, ctx: &ID3D11DeviceContext, out: &ID3D11Texture2D) -> Result<()> {
        ctx.CopyResource(&self.back, out);
        let hr = self.swap.Present(0, DXGI_PRESENT(0));
        if hr.is_err() {
            crate::logln!("Present 失败: 0x{:#x}", hr.0 as u32);
        }
        Ok(())
    }

    /// 只调暗模式：呈现纯黑帧，配合 set_alpha 形成半透明黑层。
    pub unsafe fn present_black(&self, ctx: &ID3D11DeviceContext) {
        ctx.CopyResource(&self.back, &self.black);
        let hr = self.swap.Present(0, DXGI_PRESENT(0));
        if hr.is_err() {
            crate::logln!("Present 失败: 0x{:#x}", hr.0 as u32);
        }
    }

    /// 设置窗口整体透明度：0 全透明，255 不透明。只调暗模式用。
    pub fn set_alpha(&self, alpha: u8) {
        unsafe {
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
        }
    }

    pub fn set_enabled(&self, on: bool) {
        unsafe {
            let _ = ShowWindow(self.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }

    /// 取出并清零窗口过程记录的热键编号
    pub fn take_hotkey() -> i32 {
        PENDING_HOTKEY.swap(0, Ordering::SeqCst)
    }

    pub fn pump() -> bool {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        true
    }

    /// 注册全局热键:id 由调用方定义,vk 是虚拟键码
    pub fn register_hotkey(hwnd: HWND, id: i32, vk: u32) -> Result<()> {
        unsafe {
            RegisterHotKey(Some(hwnd), id, MOD_CONTROL | MOD_ALT, vk)?;
            Ok(())
        }
    }

    pub fn unregister_hotkey(hwnd: HWND, id: i32) {
        unsafe {
            let _ = UnregisterHotKey(Some(hwnd), id);
        }
    }
}