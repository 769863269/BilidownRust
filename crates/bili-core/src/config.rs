//! M3-b：本地配置与登录态持久化。
//!
//! 配置落在用户目录下的 `BilidownRust/config.json`：
//! - Windows: `%APPDATA%\BilidownRust\config.json`
//! - 其它平台: `$XDG_CONFIG_HOME/bilidownrust/config.json` 或 `~/.config/...`
//!
//! 设计要点：
//! - 单文件 JSON，人可读、可手改，便于排障；
//! - 写入用「临时文件 + 原子重命名」，避免掉电/崩溃产生半截文件；
//! - 未知字段忽略、缺字段用默认值，保证旧版本配置能继续读。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// 全局配置（同时承担登录态存储）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// 登录 Cookie 串（`SESSDATA=...; bili_jct=...`），空串表示未登录。
    #[serde(default)]
    pub cookie: String,
    /// 登录用户的 UID（0 表示未知/未登录）。
    #[serde(default)]
    pub mid: u64,
    /// Cookie 保存时间（Unix 秒），用于提示「登录可能已过期」。
    #[serde(default)]
    pub login_at: i64,
    /// 偏好画质 qn，0 表示自动选最高。
    #[serde(default)]
    pub prefer_qn: i64,
    /// 偏好编码（`avc1` / `hev1` / `av01`），空串表示自动。
    #[serde(default)]
    pub prefer_codec: String,
    /// 偏好音频音质 qn，0 表示自动（可选最高码率）。
    #[serde(default)]
    pub prefer_audio_qn: i64,
    /// 每个任务的下载分片/连接并发上限（1–16）；同时下载的任务数见 `queue_concurrency`。
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    /// 同时下载的任务数上限（1–8），默认 2（太高会触发 B 站风控）。
    #[serde(default = "default_queue_concurrency")]
    pub queue_concurrency: usize,
    /// 全局下载限速（KiB/s），0 表示不限速。
    #[serde(default = "default_speed_limit_kib")]
    pub speed_limit_kib: u64,
    /// HTTP 代理地址（如 `http://127.0.0.1:7890`），空串表示不使用。
    #[serde(default)]
    pub proxy: String,
    /// 默认输出目录，空串表示当前目录。
    #[serde(default)]
    pub output_dir: String,
    /// 下载引擎：当前仅内置 `native`（纯 Rust）引擎。
    /// 旧配置里的 `aria2c` 在加载时会被回退为 `native`。
    #[serde(default = "default_engine")]
    pub engine: String,
    /// ffmpeg 可执行文件路径，空串表示从 PATH 查找。
    #[serde(default)]
    pub ffmpeg_path: String,
    /// 文件名模板（不含扩展名）。
    ///
    /// **空串表示按类型自动选择**：单视频 `%title%`、分P `%title%_P%index:00%_%part%`、
    /// 合集 `%season%_E%index:00%_%title%`。支持 `%upnn%` `%uid%` `%bv%` 等变量，
    /// 详见 `naming` 模块。
    #[serde(default)]
    pub file_template: String,
    /// 文件夹模板，空串表示不建子文件夹（直接放输出目录）。
    ///
    /// 用 `/` 分隔层级，例如 `%upnn%/%season%`。
    #[serde(default)]
    pub folder_template: String,
    /// 重名处理：`timestamp`（默认，加时间戳）或 `overwrite`（直接覆盖）。
    #[serde(default = "default_on_conflict")]
    pub on_conflict: String,
    /// 下载完成后是否写入 NFO 元数据。
    #[serde(default)]
    pub write_nfo: bool,
    /// 下载完成后是否保存封面。
    #[serde(default)]
    pub save_cover: bool,
    /// 是否把弹幕转成 ASS 一并保存。
    #[serde(default)]
    pub save_danmaku: bool,
    /// 是否额外保存弹幕 XML 原文件（不删中间文件）。
    #[serde(default)]
    pub save_danmaku_xml: bool,
    /// 是否额外导出 MP3 音频（需 ffmpeg）。
    #[serde(default)]
    pub save_audio: bool,
    /// 是否额外保存无声视频（原始视频流，无需 ffmpeg）。
    #[serde(default)]
    pub save_video_only: bool,
    /// 是否额外保存 CC 字幕 SRT（需要登录态 Cookie）。
    #[serde(default)]
    pub save_subtitle: bool,
}

fn default_concurrency() -> usize {
    4
}

fn default_queue_concurrency() -> usize {
    2
}

fn default_speed_limit_kib() -> u64 {
    0
}

fn default_engine() -> String {
    "native".to_string()
}

fn default_on_conflict() -> String {
    "timestamp".to_string()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cookie: String::new(),
            mid: 0,
            login_at: 0,
            prefer_qn: 0,
            prefer_codec: String::new(),
            prefer_audio_qn: 0,
            concurrency: default_concurrency(),
            queue_concurrency: default_queue_concurrency(),
            speed_limit_kib: default_speed_limit_kib(),
            proxy: String::new(),
            output_dir: String::new(),
            engine: default_engine(),
            ffmpeg_path: String::new(),
            file_template: String::new(),
            folder_template: String::new(),
            on_conflict: default_on_conflict(),
            write_nfo: false,
            save_cover: false,
            save_danmaku: false,
            save_danmaku_xml: false,
            save_audio: false,
            save_video_only: false,
            save_subtitle: false,
        }
    }
}

impl Config {
    /// 是否已登录（有 SESSDATA 即视为已登录）。
    pub fn is_logged_in(&self) -> bool {
        self.cookie.contains("SESSDATA=")
    }

    /// 配置文件默认路径。
    ///
    /// 优先级：
    /// 1. 环境变量 `BILIDOWN_CONFIG_DIR`（便于绿色版/多实例/自动化测试）；
    /// 2. 平台配置目录（Windows `%APPDATA%`，其它 `$XDG_CONFIG_HOME` 或 `~/.config`）；
    /// 3. 当前目录下的 `config.json`（兜底）。
    pub fn default_path() -> PathBuf {
        // 空值等同未设：`set BILIDOWN_CONFIG_DIR=` 这类残留会让
        // `PathBuf::from("").join("config.json")` 变成相对路径，
        // 配置就悄悄落到当前工作目录了。
        if let Ok(dir) = std::env::var("BILIDOWN_CONFIG_DIR") {
            if !dir.trim().is_empty() {
                return PathBuf::from(dir).join("config.json");
            }
        }
        if let Some(dir) = config_dir() {
            dir.join("BilidownRust").join("config.json")
        } else {
            PathBuf::from("config.json")
        }
    }

    /// 可执行文件同目录下的 `config.json`（绿色版位置）。
    pub fn portable_path() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        Some(exe.parent()?.join("config.json"))
    }

    /// 从指定路径读取；文件不存在返回默认配置。
    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取配置失败: {}", path.display()))?;
        // 记事本等编辑器可能写入 UTF-8 BOM，serde_json 不接受前置 BOM。
        let text = text.trim_start_matches('\u{feff}');
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let mut cfg: Self = serde_json::from_str(text)
            .with_context(|| format!("解析配置失败（JSON 格式错误）: {}", path.display()))?;
        // 早期版本暴露过并未真正实现的 aria2c 引擎选项，加载时统一回退。
        if cfg.engine != "native" {
            cfg.engine = default_engine();
        }
        Ok(cfg)
    }

    /// 从默认路径读取。
    pub fn load() -> Result<Self> {
        Self::load_from(&Self::default_path())
    }

    /// 原子写入指定路径。
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建配置目录失败: {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)?;
        // 先写临时文件再重命名：避免写入中途崩溃导致配置损坏。
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json.as_bytes())
            .with_context(|| format!("写入临时配置失败: {}", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .with_context(|| format!("替换配置文件失败: {}", path.display()))?;
        Ok(())
    }

    /// 原子写入默认路径。
    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::default_path())
    }

    /// 写入默认路径；若不可写（权限受限/只读介质），回退到可执行文件同目录。
    ///
    /// 返回实际写入的路径，便于提示用户配置到底落在哪里。
    pub fn save_robust(&self) -> Result<PathBuf> {
        let primary = Self::default_path();
        match self.save_to(&primary) {
            Ok(()) => Ok(primary),
            Err(e) => {
                // 显式指定了 `BILIDOWN_CONFIG_DIR` 就不许回退：
                // 用户点名了这个位置，把配置写到程序目录会让人以为没生效。
                if config_dir_explicit() {
                    return Err(e);
                }
                if let Some(fallback) = Self::portable_path() {
                    if fallback != primary {
                        self.save_to(&fallback).with_context(|| {
                            format!(
                                "默认位置写入失败（{e}），回退到 {} 也失败",
                                fallback.display()
                            )
                        })?;
                        return Ok(fallback);
                    }
                }
                Err(e)
            }
        }
    }

    /// 读取默认路径；若不存在则尝试可执行文件同目录的绿色版配置。
    pub fn load_robust() -> Result<(Self, PathBuf)> {
        let primary = Self::default_path();
        if primary.exists() {
            return Ok((Self::load_from(&primary)?, primary));
        }
        // 显式指定目录时不跨目录找：多实例场景下读到别人的配置更糟。
        if config_dir_explicit() {
            return Ok((Self::default(), primary));
        }
        if let Some(p) = Self::portable_path() {
            if p.exists() {
                return Ok((Self::load_from(&p)?, p));
            }
        }
        Ok((Self::default(), primary))
    }

    /// 保存登录结果。
    pub fn set_login(&mut self, cookie: impl Into<String>, mid: u64) {
        self.cookie = cookie.into();
        self.mid = mid;
        self.login_at = crate::now_secs() as i64;
    }

    /// 清除登录态（保留其它设置）。
    pub fn clear_login(&mut self) {
        self.cookie.clear();
        self.mid = 0;
        self.login_at = 0;
    }

    /// 按 `键=值` 设置一个可写字段。
    ///
    /// 故意只支持白名单里的设置项：`cookie` / `mid` 之类的登录字段
    /// 必须由登录流程写入，不能让 `setting` 命令乱改。
    /// 返回 `false` 表示键未知或值非法。
    pub fn set_setting(&mut self, key: &str, value: &str) -> bool {
        let v = value.trim();
        match key {
            "concurrency" => match v.parse::<usize>() {
                // 并发 0 会让任务队列永远不启动，直接拒绝。
                Ok(n) if (1..=16).contains(&n) => {
                    self.concurrency = n;
                    true
                }
                _ => false,
            },
            "queue_concurrency" => match v.parse::<usize>() {
                Ok(n) if (1..=8).contains(&n) => {
                    self.queue_concurrency = n;
                    true
                }
                _ => false,
            },
            "speed_limit_kib" => match v.parse::<u64>() {
                // 上限 1 GiB/s：超过这个数没有实际意义，也避免乘法溢出
                Ok(n) if n <= 1_048_576 => {
                    self.speed_limit_kib = n;
                    true
                }
                _ => false,
            },
            "proxy" => match crate::net::validate_proxy(v) {
                Ok(()) => {
                    self.proxy = v.to_string();
                    true
                }
                Err(_) => false,
            },
            "prefer_qn" => match v.parse::<i64>() {
                Ok(n) if n >= 0 => {
                    self.prefer_qn = n;
                    true
                }
                _ => false,
            },
            "prefer_codec" => match v {
                "" | "avc1" | "hev1" | "av01" => {
                    self.prefer_codec = v.to_string();
                    true
                }
                _ => false,
            },
            "prefer_audio_qn" => match v.parse::<i64>() {
                Ok(n) if n >= 0 => {
                    self.prefer_audio_qn = n;
                    true
                }
                _ => false,
            },
            "output_dir" => {
                self.output_dir = v.to_string();
                true
            }
            "engine" => match v {
                "native" => {
                    self.engine = v.to_string();
                    true
                }
                _ => false,
            },
            "ffmpeg_path" => {
                self.ffmpeg_path = v.to_string();
                true
            }
            "file_template" => {
                self.file_template = v.to_string();
                true
            }
            "folder_template" => {
                self.folder_template = v.to_string();
                true
            }
            "on_conflict" => match v {
                "timestamp" | "overwrite" => {
                    self.on_conflict = v.to_string();
                    true
                }
                _ => false,
            },
            "write_nfo" => {
                self.write_nfo = parse_bool(v);
                true
            }
            "save_cover" => {
                self.save_cover = parse_bool(v);
                true
            }
            "save_danmaku" => {
                self.save_danmaku = parse_bool(v);
                true
            }
            "save_danmaku_xml" => {
                self.save_danmaku_xml = parse_bool(v);
                true
            }
            "save_audio" => {
                self.save_audio = parse_bool(v);
                true
            }
            "save_video_only" => {
                self.save_video_only = parse_bool(v);
                true
            }
            "save_subtitle" => {
                self.save_subtitle = parse_bool(v);
                true
            }
            _ => false,
        }
    }

    /// 列出当前设置（键 → 值），供 `setting` 命令展示。
    ///
    /// 故意不含 `cookie`：终端回显完整 Cookie 等于把登录凭证打到日志里。
    pub fn list_settings(&self) -> Vec<(&'static str, String)> {
        vec![
            ("concurrency", self.concurrency.to_string()),
            ("queue_concurrency", self.queue_concurrency.to_string()),
            ("speed_limit_kib", self.speed_limit_kib.to_string()),
            ("proxy", self.proxy.clone()),
            ("prefer_qn", self.prefer_qn.to_string()),
            ("prefer_codec", self.prefer_codec.clone()),
            ("prefer_audio_qn", self.prefer_audio_qn.to_string()),
            ("output_dir", self.output_dir.clone()),
            ("engine", self.engine.clone()),
            ("ffmpeg_path", self.ffmpeg_path.clone()),
            ("file_template", self.file_template.clone()),
            ("folder_template", self.folder_template.clone()),
            ("on_conflict", self.on_conflict.clone()),
            ("write_nfo", self.write_nfo.to_string()),
            ("save_cover", self.save_cover.to_string()),
            ("save_danmaku", self.save_danmaku.to_string()),
            ("save_danmaku_xml", self.save_danmaku_xml.to_string()),
            ("save_audio", self.save_audio.to_string()),
            ("save_video_only", self.save_video_only.to_string()),
            ("save_subtitle", self.save_subtitle.to_string()),
        ]
    }
}

/// 宽松布尔解析：`1/true/yes/on` 为真，其余为假。
fn parse_bool(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// 平台配置根目录。
fn config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
}

/// `BILIDOWN_CONFIG_DIR` 是否被显式设成了非空值（空值等同未设）。
fn config_dir_explicit() -> bool {
    matches!(std::env::var("BILIDOWN_CONFIG_DIR"), Ok(v) if !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    /// 环境变量是**进程全局**状态，而测试默认多线程并行。
    /// 任何 set_var/remove_var 都必须串行，否则两个测试互相覆盖对方的值，
    /// 表现为「单独跑通过、全量跑偶发失败」的假故障。
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// 取得环境变量独占锁；即使前一个测试 panic 导致锁中毒也要能继续。
    fn env_guard() -> MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 测试临时目录：统一放在 `target/test-tmp/` 下。
    ///
    /// 不用 `std::env::temp_dir()`：测试进程在沙箱下对系统 Temp 无写权限。
    fn test_dir(tag: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("cfg-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_is_not_logged_in() {
        let c = Config::default();
        assert!(!c.is_logged_in());
        assert_eq!(c.concurrency, 4);
        assert_eq!(c.engine, "native");
    }

    #[test]
    fn set_setting_accepts_known_keys() {
        let mut c = Config::default();
        assert!(c.set_setting("file_template", "%title%-%upnn%"));
        assert_eq!(c.file_template, "%title%-%upnn%");
        assert!(c.set_setting("folder_template", "%upnn%/%season%"));
        assert!(c.set_setting("concurrency", "8"));
        assert_eq!(c.concurrency, 8);
        assert!(c.set_setting("on_conflict", "overwrite"));
        assert!(c.set_setting("save_cover", "yes"));
        assert!(c.save_cover);
        // P1-6：队列并发 / 限速 / 代理
        assert!(c.set_setting("queue_concurrency", "4"));
        assert_eq!(c.queue_concurrency, 4);
        assert!(c.set_setting("speed_limit_kib", "512"));
        assert_eq!(c.speed_limit_kib, 512);
        assert!(c.set_setting("proxy", "http://127.0.0.1:7890"));
        assert_eq!(c.proxy, "http://127.0.0.1:7890");
        // P1-10：音频音质偏好
        assert!(c.set_setting("prefer_audio_qn", "30280"));
        assert_eq!(c.prefer_audio_qn, 30280);
    }

    #[test]
    fn set_setting_rejects_bad_values() {
        let mut c = Config::default();
        // 并发 0 会让队列卡死不启动
        assert!(!c.set_setting("concurrency", "0"));
        assert!(!c.set_setting("concurrency", "abc"));
        assert!(!c.set_setting("queue_concurrency", "0"));
        assert!(!c.set_setting("queue_concurrency", "9"));
        assert!(!c.set_setting("prefer_audio_qn", "-1"));
        assert!(!c.set_setting("prefer_audio_qn", "abc"));
        assert!(!c.set_setting("speed_limit_kib", "-1"));
        assert!(!c.set_setting("speed_limit_kib", "abc"));
        assert!(!c.set_setting("proxy", "127.0.0.1:7890"));
        assert!(!c.set_setting("concurrency", "99"));
        assert!(!c.set_setting("engine", "wget"));
        assert!(!c.set_setting("engine", "aria2c"));
        assert_eq!(c.engine, "native");
        assert!(!c.set_setting("on_conflict", "delete"));
        assert!(!c.set_setting("prefer_codec", "vp9"));
        // 未加白名单的字段（尤其登录态）不能被改
        assert!(!c.set_setting("cookie", "SESSDATA=evil"));
        assert!(!c.set_setting("mid", "1"));
        assert_eq!(c.concurrency, 4);
    }

    #[test]
    fn legacy_aria2c_engine_falls_back_to_native_on_load() {
        let dir = test_dir("legacy-engine");
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"engine":"aria2c","concurrency":4}"#).unwrap();
        let c = Config::load_from(&path).unwrap();
        assert_eq!(c.engine, "native");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_settings_hides_cookie() {
        let mut c = Config::default();
        c.set_login("SESSDATA=secret", 42);
        let keys: Vec<&str> = c.list_settings().iter().map(|(k, _)| *k).collect();
        assert!(!keys.contains(&"cookie"), "Cookie 不能出现在可展示设置里");
        assert!(!keys.contains(&"mid"));
        assert!(keys.contains(&"file_template"));
    }

    #[test]
    fn save_then_load_roundtrip() {
        let dir = test_dir("rt");
        let path = dir.join("config.json");
        let mut cfg = Config::default();
        cfg.set_login("SESSDATA=abc; bili_jct=xyz", 12345);
        cfg.prefer_qn = 120;
        cfg.save_to(&path).unwrap();

        let back = Config::load_from(&path).unwrap();
        assert!(back.is_logged_in());
        assert_eq!(back.mid, 12345);
        assert_eq!(back.prefer_qn, 120);
        assert_eq!(back.cookie, "SESSDATA=abc; bili_jct=xyz");
        assert!(back.login_at > 0);

        // 临时文件不应残留
        assert!(!path.with_extension("json.tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_gives_default() {
        let path = test_dir("none").join("config.json");
        let cfg = Config::load_from(&path).unwrap();
        assert_eq!(cfg.concurrency, 4);
    }

    #[test]
    fn unknown_and_missing_fields_tolerated() {
        let dir = test_dir("tolerant");
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        // 只有 cookie，其它字段缺失；且含未知字段 future_field
        std::fs::write(&path, r#"{"cookie":"SESSDATA=q","future_field":42}"#).unwrap();
        let cfg = Config::load_from(&path).unwrap();
        assert!(cfg.is_logged_in());
        assert_eq!(cfg.concurrency, 4, "缺失字段应回退默认值");
        assert_eq!(cfg.engine, "native");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn env_override_controls_default_path() {
        let _g = env_guard();
        // 环境变量可覆盖配置目录（绿色版 / 多实例 / 自动化测试依赖此行为）
        let dir = test_dir("envdir");
        // 用 Drop guard 保证即使断言失败也能恢复环境变量，避免污染后续测试。
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                std::env::remove_var("BILIDOWN_CONFIG_DIR");
            }
        }
        std::env::set_var("BILIDOWN_CONFIG_DIR", &dir);
        let _restore = Restore;
        assert_eq!(Config::default_path(), dir.join("config.json"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_robust_returns_written_path() {
        let _g = env_guard();
        let dir = test_dir("robust");
        let mut cfg = Config::default();
        cfg.set_login("SESSDATA=r; bili_jct=j", 5);
        std::env::set_var("BILIDOWN_CONFIG_DIR", &dir);
        let result = (|| {
            let saved = cfg.save_robust()?;
            assert_eq!(saved, dir.join("config.json"));
            assert!(saved.exists());
            let (back, path) = Config::load_robust()?;
            assert_eq!(path, saved);
            assert_eq!(back.mid, 5);
            Ok::<(), anyhow::Error>(())
        })();
        std::env::remove_var("BILIDOWN_CONFIG_DIR");
        result.unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tolerates_utf8_bom() {
        // 记事本保存的 JSON 常带 BOM，必须能正常读取。
        let dir = test_dir("bom");
        let path = dir.join("config.json");
        let body = "{\"cookie\":\"SESSDATA=bom;bili_jct=x\",\"mid\":42}";
        std::fs::write(&path, format!("\u{feff}{body}")).unwrap();
        let cfg = Config::load_from(&path).unwrap();
        assert!(cfg.is_logged_in());
        assert_eq!(cfg.mid, 42);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn broken_json_is_an_error() {
        let dir = test_dir("broken");
        let path = dir.join("config.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "{not json").unwrap();
        assert!(Config::load_from(&path).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clear_login_keeps_settings() {
        let mut cfg = Config::default();
        cfg.set_login("SESSDATA=a", 9);
        cfg.concurrency = 8;
        cfg.clear_login();
        assert!(!cfg.is_logged_in());
        assert_eq!(cfg.mid, 0);
        assert_eq!(cfg.concurrency, 8, "登出不应重置其它设置");
    }
}
