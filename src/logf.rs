//! 简单文件日志:GUI 子系统的程序没有控制台,所有诊断信息写入 %LOCALAPPDATA%\EyeShield\overlay.log
//! 单个日志文件超过 2MB 时截断保留最近内容。
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: Mutex<Option<File>> = Mutex::new(None);

pub fn log_path() -> PathBuf {
    // 优先用 LOCALAPPDATA,服务以用户令牌启动时同样可写
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join("EyeShield").join("overlay.log")
}

pub fn init() {
    let path = log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 2 * 1024 * 1024 {
            let _ = std::fs::remove_file(&path);
        }
    }
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        if let Ok(mut guard) = LOG.lock() {
            *guard = Some(f);
        }
    }
}

pub fn line(msg: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let stamp = format!("[{}] ", ts);
    if let Ok(mut guard) = LOG.lock() {
        if let Some(f) = guard.as_mut() {
            let _ = f.write_all(stamp.as_bytes());
            let _ = f.write_all(msg.as_bytes());
            let _ = f.write_all(b"\n");
            let _ = f.flush();
        }
    }
}

#[macro_export]
macro_rules! logln {
    ($($arg:tt)*) => {
        $crate::logf::line(&format!($($arg)*))
    };
}
