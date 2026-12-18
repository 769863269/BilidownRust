//! 轻量持久日志（P1-8）。
//!
//! GUI 无控制台（windows_subsystem = "windows"），eprintln 在发布版看不到；
//! 这里把关键事件/错误追加到配置目录旁的 `logs/bilidown-gui.log`，
//! 启动时若超过 2 MiB 轮转为 `bilidown-gui.log.old`。写入用进程内互斥锁串行化，
//! 任何失败都静默忽略（日志不能反过来拖垮主流程）。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use bili_core::Config;

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

static WRITE_LOCK: Mutex<()> = Mutex::new(());
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// 日志目录：配置文件所在目录下的 `logs/`（便携模式落在 exe 旁）。
pub fn log_dir() -> PathBuf {
    DIR.get_or_init(|| {
        let cfg_path = Config::load_robust()
            .map(|(_, p)| p)
            .unwrap_or_else(|_| Config::default_path());
        cfg_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
            .join("logs")
    })
    .clone()
}

pub fn log_file() -> PathBuf {
    log_dir().join("bilidown-gui.log")
}

/// 启动时调用：创建目录，超过上限则轮转。
pub fn init() {
    let _g = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = log_file();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::metadata(&file) {
        if meta.len() > MAX_LOG_BYTES {
            let old = file.with_extension("log.old");
            let _ = std::fs::remove_file(&old);
            let _ = std::fs::rename(&file, &old);
        }
    }
    drop(_g);
    info(&format!(
        "===== Bilidown GUI {} 启动 =====",
        env!("CARGO_PKG_VERSION")
    ));
}

fn write(level: &str, msg: &str) {
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let line = format!("{ts} [{level}] {msg}\n");
    let _g = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = log_file();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file) {
        let _ = f.write_all(line.as_bytes());
    }
    eprintln!("{line}");
}

pub fn info(msg: &str) {
    write("INFO", msg);
}

pub fn warn(msg: &str) {
    write("WARN", msg);
}

pub fn error(msg: &str) {
    write("ERROR", msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_file_is_inside_log_dir() {
        let f = log_file();
        assert_eq!(f.parent(), Some(log_dir().as_path()));
        assert!(f.ends_with("bilidown-gui.log"));
    }
}
