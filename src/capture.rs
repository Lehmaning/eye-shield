//! 用 GDI BitBlt 抓屏到 DIB 缓冲区。
//! 不用 DXGI 桌面复制的理由:这块虚拟显示在桌面静止时不会产生新帧,AcquireNextFrame 会一直超时。
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;

pub struct ScreenCapture {
    pub w: u32,
    pub h: u32,
    pub stride: u32,
    pub bits: *mut u8,
    screen_dc: HDC,
    mem_dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    x: i32,
    y: i32,
}

impl ScreenCapture {
    pub fn new(x: i32, y: i32, w: u32, h: u32) -> Result<Self> {
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err(Error::from_hresult(HRESULT(0x80004005u32 as i32)));
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                bmiColors: [RGBQUAD::default()],
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(mem_dc, bmp.into());
            Ok(Self {
                w,
                h,
                stride: w * 4,
                bits: bits as *mut u8,
                screen_dc,
                mem_dc,
                bmp,
                old,
                x,
                y,
            })
        }
    }

    /// 抓一次屏,新画面写进 self.bits(BGRA,行宽 w*4)
    pub fn grab(&self) -> Result<()> {
        unsafe {
            BitBlt(
                self.mem_dc,
                0,
                0,
                self.w as i32,
                self.h as i32,
                Some(self.screen_dc),
                self.x,
                self.y,
                SRCCOPY,
            )?;
            Ok(())
        }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.mem_dc);
            ReleaseDC(None, self.screen_dc);
        }
    }
}