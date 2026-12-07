//! 效果配置：只保存开关和参数，不包含任何算法公式。
//! 文件位置：%LOCALAPPDATA%/EyeShield/config.toml
//! 启动时读取（不存在则写入默认值），运行中每帧检查修改时间实现热重载。
use serde::Deserialize;

pub const CONFIG_DIR_NAME: &str = "EyeShield";
pub const CONFIG_FILE_NAME: &str = "config.toml";

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub brightness: BrightnessCfg,
    pub blur: BlurCfg,
    pub checkerboard: CheckerboardCfg,
    pub pixel: PixelCfg,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: 1,
            brightness: BrightnessCfg::default(),
            blur: BlurCfg::default(),
            checkerboard: CheckerboardCfg::default(),
            pixel: PixelCfg::default(),
        }
    }
}

/// 整体亮度系数：0..=1，1.0 表示不变暗
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BrightnessCfg {
    pub enabled: bool,
    pub level: f32,
}
impl Default for BrightnessCfg {
    fn default() -> Self { Self { enabled: true, level: 0.66 } }
}

/// 高斯模糊：棋盘格效果依赖它提供的模糊目标图
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BlurCfg {
    pub enabled: bool,
    pub sigma: f32,
}
impl Default for BlurCfg {
    fn default() -> Self { Self { enabled: true, sigma: 8.0 } }
}

/// 棋盘格互补色：论文 Algorithm 1
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CheckerboardCfg {
    pub enabled: bool,
    pub grid: u32,
}
impl Default for CheckerboardCfg {
    fn default() -> Self { Self { enabled: true, grid: 1 } }
}

/// 黑白抖动网点：与棋盘格互斥（同时开启时棋盘格优先）
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PixelCfg {
    pub enabled: bool,
    pub size: u32,
}
impl Default for PixelCfg {
    fn default() -> Self { Self { enabled: false, size: 2 } }
}

pub fn config_path() -> std::path::PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .unwrap_or_else(|| std::env::temp_dir().into_os_string());
    std::path::PathBuf::from(base)
        .join(CONFIG_DIR_NAME)
        .join(CONFIG_FILE_NAME)
}

pub fn default_toml() -> String {
    let d = AppConfig::default();
    let mut s = String::new();
    s.push_str("# Eye-Shield 效果配置：只含开关和参数，不含算法公式\n");
    s.push_str("# 修改后保存即可，程序每秒检测一次并自动应用\n");
    s.push_str("\n");
    s.push_str("version = 1\n");
    s.push_str("\n");
    s.push_str("[brightness]\n");
    s.push_str(&format!("enabled = {}", d.brightness.enabled));
    s.push_str("\n");
    s.push_str(&format!("level = {}", d.brightness.level));
    s.push_str("\n\n");
    s.push_str("[blur]\n");
    s.push_str(&format!("enabled = {}", d.blur.enabled));
    s.push_str("\n");
    s.push_str(&format!("sigma = {}", d.blur.sigma));
    s.push_str("\n\n");
    s.push_str("[checkerboard]\n");
    s.push_str(&format!("enabled = {}", d.checkerboard.enabled));
    s.push_str("\n");
    s.push_str(&format!("grid = {}", d.checkerboard.grid));
    s.push_str("\n\n");
    s.push_str("[pixel]\n");
    s.push_str(&format!("enabled = {}", d.pixel.enabled));
    s.push_str("\n");
    s.push_str(&format!("size = {}", d.pixel.size));
    s.push_str("\n");
    s
}

/// 读取配置；文件不存在则写入默认值。返回（配置，警告列表）。
pub fn load_or_create(path: &std::path::Path) -> (AppConfig, Vec<String>) {
    let mut warnings = Vec::new();
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => {
            let dir = path.parent().unwrap_or(std::path::Path::new("."));
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(path, default_toml());
            crate::logln!("[config] 未找到配置，已写入默认 {}", path.display());
            return (AppConfig::default(), warnings);
        }
    };
    let cfg = match toml::from_str::<AppConfig>(&text) {
        Ok(c) => c,
        Err(e) => {
            warnings.push(format!("配置解析失败，使用默认值: {e}"));
            return (AppConfig::default(), warnings);
        }
    };
    let mut cfg = cfg;
    cfg.blur.sigma = cfg.blur.sigma.clamp(0.5, 64.0);
    cfg.checkerboard.grid = cfg.checkerboard.grid.clamp(1, 32);
    cfg.pixel.size = cfg.pixel.size.clamp(1, 32);
    cfg.brightness.level = cfg.brightness.level.clamp(0.05, 1.0);
    if cfg.checkerboard.enabled && !cfg.blur.enabled {
        cfg.blur.enabled = true;
        warnings.push("棋盘格依赖模糊，已自动开启 blur.enabled".into());
    }
    (cfg, warnings)
}

pub fn file_mtime(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}
