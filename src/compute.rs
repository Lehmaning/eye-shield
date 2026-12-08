//! Pingfeng GPU 计算：可分离高斯模糊(生成模糊目标 targ)+ 数据驱动效果管线。
//! 效果管线 = Algorithm 1 棋盘格互补色 / 黑白抖动网点 / 直通，由 cbuffer 的 feature flags 运行时分支。
//! HLSL 默认在运行时用系统 d3dcompiler_47.dll 编译；若存在预编译 DXBC 文件则直接加载。
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// 模糊目标可用（blur 趟已执行）
pub const FX_BLUR: u32 = 1;
/// 棋盘格互补色（依赖 FX_BLUR）
pub const FX_CHECKERBOARD: u32 = 2;
/// 黑白抖动网点（与棋盘格互斥，棋盘格优先）
pub const FX_PIXEL: u32 = 4;

const BLUR_SRC: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/blur.hlsl"));

/// 保护滤镜着色器（Algorithm 1 棋盘格互补色）的源码与预编译 DXBC 均不在公开仓库内，
/// 只通过 GitHub Release 分发。运行时按顺序查找：exe 旁的 shaders/precompiled/protect.dxbc
/// -> 源码目录的 shaders/protect.hlsl。两者都缺则保护滤镜不可用，仅保留调暗层。
fn shader_source_dir() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let p = parent.join("shaders");
            if p.exists() {
                return p;
            }
        }
    }
    std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders"))
}

pub struct ProtectParams {
    pub flags: u32,
    pub sigma: f32,
    pub grid: u32,
    pub pix_size: u32,
    pub alpha: f32,
    pub gamma: f32,
}

impl ProtectParams {
    /// 从配置构建参数：配置里开启的效果置对应位，配置只含开关和参数，不含公式
    pub fn from_config(cfg: &crate::config::AppConfig) -> Self {
        let mut flags = 0u32;
        if cfg.blur.enabled { flags |= FX_BLUR; }
        if cfg.checkerboard.enabled { flags |= FX_CHECKERBOARD; }
        if cfg.pixel.enabled { flags |= FX_PIXEL; }
        let alpha = if cfg.brightness.enabled { cfg.brightness.level } else { 1.0 };
        Self {
            flags,
            sigma: cfg.blur.sigma,
            grid: cfg.checkerboard.grid.max(1),
            pix_size: cfg.pixel.size.max(1),
            alpha,
            gamma: 0.0,
        }
    }
}

fn io_err_to_hresult(e: &std::io::Error) -> Error {
    crate::logln!("[io] {e:?}");
    Error::from_hresult(HRESULT(0x80004005u32 as i32))
}

pub struct Protector {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub w: u32,
    pub h: u32,
    blur_cs: ID3D11ComputeShader,
    protect_cs: Option<ID3D11ComputeShader>,
    blur_cb: ID3D11Buffer,
    protect_cb: ID3D11Buffer,
    pub src_tex: ID3D11Texture2D,
    pub upload_tex: ID3D11Texture2D,
    pub tmp_tex: ID3D11Texture2D,
    pub targ_tex: ID3D11Texture2D,
    pub out_tex: ID3D11Texture2D,
    src_srv: ID3D11ShaderResourceView,
    tmp_srv: ID3D11ShaderResourceView,
    targ_srv: ID3D11ShaderResourceView,
    out_uav: ID3D11UnorderedAccessView,
}

fn tex_desc(w: u32, h: u32, bind: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

impl Protector {
    pub fn new(device: ID3D11Device, context: ID3D11DeviceContext, w: u32, h: u32) -> Result<Self> {
        unsafe {
            crate::logln!("[protector] 建纹理 {w}x{h}");
            let mk = |bind: u32| -> Result<ID3D11Texture2D> {
                let mut t: Option<ID3D11Texture2D> = None;
                device.CreateTexture2D(&tex_desc(w, h, bind), None, Some(&mut t))?;
                Ok(t.unwrap())
            };
            let src_tex = mk(D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
            let upload_tex = mk(0)?;
            let uav_bind = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_UNORDERED_ACCESS.0) as u32;
            let tmp_tex = mk(uav_bind)?;
            let targ_tex = mk(uav_bind)?;
            let out_tex = mk(uav_bind)?;

            let srv_of = |t: &ID3D11Texture2D| -> Result<ID3D11ShaderResourceView> {
                let mut v: Option<ID3D11ShaderResourceView> = None;
                device.CreateShaderResourceView(t, None, Some(&mut v))?;
                Ok(v.unwrap())
            };
            let src_srv = srv_of(&src_tex)?;
            let tmp_srv = srv_of(&tmp_tex)?;
            let targ_srv = srv_of(&targ_tex)?;
            let mut out_uav: Option<ID3D11UnorderedAccessView> = None;
            device.CreateUnorderedAccessView(&out_tex, None, Some(&mut out_uav))?;

            let blur_cs = load_shader(&device, "blur", BLUR_SRC)?;
            let protect_cs = load_protection(&device)?;
            if protect_cs.is_none() {
                crate::logln!("[protector] 保护滤镜着色器不可用，仅保留调暗层（需从 Release 下载算法着色器）");
            } else {
                crate::logln!("[protector] 着色器就绪");
            }

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: 32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut blur_cb: Option<ID3D11Buffer> = None;
            let mut protect_cb: Option<ID3D11Buffer> = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut blur_cb))?;
            device.CreateBuffer(&cb_desc, None, Some(&mut protect_cb))?;

            Ok(Self {
                device,
                context,
                w,
                h,
                blur_cs,
                protect_cs,
                blur_cb: blur_cb.unwrap(),
                protect_cb: protect_cb.unwrap(),
                src_tex,
                upload_tex,
                tmp_tex,
                targ_tex,
                out_tex,
                src_srv,
                tmp_srv,
                targ_srv,
                out_uav: out_uav.unwrap(),
            })
        }
    }

    /// 高斯模糊 src_tex -> targ_tex：横向到 tmp，纵向到 targ
    unsafe fn blur(&self, sigma: f32) -> Result<()> {
        let radius = (sigma * 3.0).ceil().max(1.0) as u32;
        let ctx = &self.context;
        let _ = ctx.CSSetShader(Some(&self.blur_cs), None);
        let no_srv: [Option<ID3D11ShaderResourceView>; 4] = [None, None, None, None];

        // 横趟：src -> tmp。先把可能残留的 UAV/SRV 绑定清掉，D3D11 不允许同一资源同时绑 SRV 和 UAV
        let null_uav: [Option<ID3D11UnorderedAccessView>; 1] = [None];
        let _ = ctx.CSSetUnorderedAccessViews(0, 1, Some(null_uav.as_ptr()), None);
        ctx.CSSetShaderResources(0, Some(&no_srv));
        ctx.CSSetShaderResources(0, Some(&[Some(self.src_srv.clone()), None, None, None]));
        self.update_blur_cb(radius, 1, sigma)?;
        ctx.CSSetConstantBuffers(0, Some(&[Some(self.blur_cb.clone())]));
        let mut uav: Option<ID3D11UnorderedAccessView> = None;
        self.device.CreateUnorderedAccessView(&self.tmp_tex, None, Some(&mut uav))?;
        let _ = ctx.CSSetUnorderedAccessViews(0, 1, Some(&uav as *const _), None);
        ctx.Dispatch(self.w.div_ceil(8), self.h.div_ceil(8), 1);

        // 纵趟：tmp -> targ。解绑 tmp 的 UAV，再把它绑成 SRV
        let null_uav: [Option<ID3D11UnorderedAccessView>; 1] = [None];
        let _ = ctx.CSSetUnorderedAccessViews(0, 1, Some(null_uav.as_ptr()), None);
        ctx.CSSetShaderResources(0, Some(&no_srv));
        self.update_blur_cb(radius, 0, sigma)?;
        let mut uav2: Option<ID3D11UnorderedAccessView> = None;
        self.device.CreateUnorderedAccessView(&self.targ_tex, None, Some(&mut uav2))?;
        let _ = ctx.CSSetUnorderedAccessViews(0, 1, Some(&uav2 as *const _), None);
        ctx.CSSetShaderResources(0, Some(&[Some(self.tmp_srv.clone()), None, None, None]));
        ctx.Dispatch(self.w.div_ceil(8), self.h.div_ceil(8), 1);

        // 跑完解绑，避免下一趟绑定冲突
        let null_uav: [Option<ID3D11UnorderedAccessView>; 1] = [None];
        let _ = ctx.CSSetUnorderedAccessViews(0, 1, Some(null_uav.as_ptr()), None);
        ctx.CSSetShaderResources(0, Some(&no_srv));
        Ok(())
    }

    unsafe fn update_blur_cb(&self, radius: u32, horizontal: u32, sigma: f32) -> Result<()> {
        let ctx = &self.context;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&self.blur_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
        let words = mapped.pData as *mut u32;
        *words.add(0) = self.w;
        *words.add(1) = self.h;
        *words.add(2) = radius;
        *words.add(3) = horizontal;
        let floats = mapped.pData as *mut f32;
        *floats.add(4) = sigma;
        let _ = ctx.Unmap(&self.blur_cb, 0);
        Ok(())
    }

    /// 效果管线：src + targ -> out（整屏不透明合成结果），分支由 flags 决定
    unsafe fn protect(&self, p: &ProtectParams) -> Result<()> {
        let cs = match &self.protect_cs {
            Some(c) => c,
            None => return Ok(()),
        };
        let ctx = &self.context;
        let _ = ctx.CSSetShader(Some(cs), None);
        ctx.CSSetShaderResources(0, Some(&[Some(self.src_srv.clone()), Some(self.targ_srv.clone()), None, None]));
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&self.protect_cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
        let words = mapped.pData as *mut u32;
        *words.add(0) = self.w;
        *words.add(1) = self.h;
        *words.add(2) = p.flags;
        *words.add(3) = p.grid;
        *words.add(4) = p.pix_size;
        let floats = mapped.pData as *mut f32;
        *floats.add(5) = p.alpha;
        *floats.add(6) = p.gamma;
        ctx.Unmap(&self.protect_cb, 0);
        ctx.CSSetConstantBuffers(0, Some(&[Some(self.protect_cb.clone())]));
        let out_uav_opt: Option<ID3D11UnorderedAccessView> = Some(self.out_uav.clone());
        let _ = ctx.CSSetUnorderedAccessViews(0, 1, Some(&out_uav_opt as *const _), None);
        ctx.Dispatch(self.w.div_ceil(8), self.h.div_ceil(8), 1);
        Ok(())
    }

    /// 每帧入口：上传纹理已经是当前画面，按 flags 执行模糊 + 效果管线
    pub unsafe fn run(&self, p: &ProtectParams) -> Result<()> {
        self.context.CopyResource(&self.src_tex, &self.upload_tex);
        if (p.flags & FX_BLUR) != 0 {
            self.blur(p.sigma)?;
        }
        if self.protect_cs.is_none() {
            // 保护滤镜着色器不可用：把原图直通到输出纹理，交给调暗层处理
            self.context.CopyResource(&self.out_tex, &self.src_tex);
        } else {
            self.protect(p)?;
        }
        Ok(())
    }
}

/// 预编译目录：优先取 exe 旁边（分发现场），否则取构建期源码目录
fn shader_dir() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let p = parent.join("shaders").join("precompiled");
            if p.exists() {
                return p;
            }
        }
    }
    std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/shaders/precompiled"))
}

/// 加载着色器：有预编译 DXBC 就直接用，否则运行时编译源码
fn load_shader(device: &ID3D11Device, name: &str, src: &str) -> Result<ID3D11ComputeShader> {
    let dxbc_path = shader_dir().join(format!("{name}.dxbc"));
    if dxbc_path.exists() {
        match std::fs::read(&dxbc_path) {
            Ok(bytes) => {
                unsafe {
                    let mut cs: Option<ID3D11ComputeShader> = None;
                    device.CreateComputeShader(&bytes, None, Some(&mut cs))?;
                    crate::logln!("[protector] 加载预编译 {name}.dxbc（{} 字节）", bytes.len());
                    return Ok(cs.unwrap());
                }
            }
            Err(e) => {
                crate::logln!("[protector] 读取 {name}.dxbc 失败：{e}，退回运行时编译");
            }
        }
    }
    compile_cs(device, src)
}

/// 加载保护滤镜着色器：算法源码不在公开仓库，运行时按序查找。
/// 1) exe 旁 shaders/precompiled/protect.dxbc ；2) 源码目录 shaders/protect.hlsl 。
/// 都缺则返回 Ok(None)，保护滤镜不可用（仅保留调暗层）。
fn load_protection(device: &ID3D11Device) -> Result<Option<ID3D11ComputeShader>> {
    let dxbc_path = shader_dir().join("protect.dxbc");
    if dxbc_path.exists() {
        match std::fs::read(&dxbc_path) {
            Ok(bytes) => {
                let cs = unsafe {
                    let mut cs: Option<ID3D11ComputeShader> = None;
                    device.CreateComputeShader(&bytes, None, Some(&mut cs))?;
                    crate::logln!("[protector] 加载预编译 protect.dxbc（{} 字节）", bytes.len());
                    cs.unwrap()
                };
                return Ok(Some(cs));
            }
            Err(e) => {
                crate::logln!("[protector] 读取 protect.dxbc 失败：{e}，尝试 protect.hlsl 源码");
            }
        }
    }
    let src_path = shader_source_dir().join("protect.hlsl");
    if src_path.exists() {
        match std::fs::read_to_string(&src_path) {
            Ok(src) => {
                let cs = compile_cs(device, &src)?;
                crate::logln!("[protector] 运行时编译 protect.hlsl 成功");
                return Ok(Some(cs));
            }
            Err(e) => {
                crate::logln!("[protector] 读取 protect.hlsl 失败：{e}");
            }
        }
    }
    Ok(None)
}

/// 本机 D3D11CreateDevice(None, ...) 直接报 E_INVALIDARG，必须先枚举 adapter 再传入。
/// 先试 adapter0，失败再退回 None。
pub fn create_device_on_adapter() -> Result<ID3D11Device> {
    unsafe {
        let factory: IDXGIFactory = CreateDXGIFactory1()?;
        if let Ok(adapter) = factory.EnumAdapters(0) {
            let mut dev: Option<ID3D11Device> = None;
            if D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE(std::ptr::null_mut()),
                D3D11_CREATE_DEVICE_FLAG(0),
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                None,
            )
            .is_ok()
            {
                if let Some(d) = dev {
                    return Ok(d);
                }
            }
        }
        let mut dev: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE(std::ptr::null_mut()),
            D3D11_CREATE_DEVICE_FLAG(0),
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            None,
        )?;
        Ok(dev.unwrap())
    }
}

/// 把全部着色器编译成 DXBC 写到指定目录（生成分发版本用）
pub fn precompile_all(dir: &std::path::Path) -> Result<()> {
    unsafe {
        let device = create_device_on_adapter()?;
        std::fs::create_dir_all(dir).map_err(|e| io_err_to_hresult(&e))?;
        // blur 源码内嵌，总是可编译
        let blur_bytes = compile_to_dxbc(&device, BLUR_SRC)?;
        std::fs::write(dir.join("blur.dxbc"), &blur_bytes).map_err(|e| io_err_to_hresult(&e))?;
        crate::logln!("[precompile] blur -> {} ({} 字节)", dir.join("blur.dxbc").display(), blur_bytes.len());
        // protect 源码不在公开仓库，仅当本地存在时编译
        let src_path = shader_source_dir().join("protect.hlsl");
        if src_path.exists() {
            let src = std::fs::read_to_string(&src_path).map_err(|e| io_err_to_hresult(&e))?;
            let bytes = compile_to_dxbc(&device, &src)?;
            std::fs::write(dir.join("protect.dxbc"), &bytes).map_err(|e| io_err_to_hresult(&e))?;
            crate::logln!("[precompile] protect -> {} ({} 字节)", dir.join("protect.dxbc").display(), bytes.len());
        } else {
            crate::logln!("[precompile] 未找到 protect.hlsl，跳过（算法着色器需从 Release 获取）");
        }
        Ok(())
    }
}

/// HLSL 源码编译成 DXBC 字节流
fn compile_to_dxbc(device: &ID3D11Device, src: &str) -> Result<Vec<u8>> {
    unsafe {
        let mut code: Option<ID3DBlob> = None;
        let mut errs: Option<ID3DBlob> = None;
        D3DCompile(
            src.as_ptr() as _,
            src.len(),
            None,
            None,
            None,
            windows::core::PCSTR(b"main\0".as_ptr()),
            windows::core::PCSTR(b"cs_5_0\0".as_ptr()),
            0,
            0,
            &mut code,
            Some(&mut errs),
        )
        .map_err(|e| {
            if let Some(eb) = errs {
                let ptr = eb.GetBufferPointer() as *const u8;
                let size = eb.GetBufferSize();
                let text = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, size));
                crate::logln!("[shader] 编译失败 0x{:x}: {}", e.code().0, text);
            }
            e
        })?;
        let blob = code.unwrap();
        let ptr = blob.GetBufferPointer() as *const u8;
        let size = blob.GetBufferSize();
        Ok(std::slice::from_raw_parts(ptr, size).to_vec())
    }
}

fn compile_cs(device: &ID3D11Device, src: &str) -> Result<ID3D11ComputeShader> {
    unsafe {
        let bytes = compile_to_dxbc(device, src)?;
        let mut cs: Option<ID3D11ComputeShader> = None;
        device.CreateComputeShader(&bytes, None, Some(&mut cs))?;
        Ok(cs.unwrap())
    }
}


