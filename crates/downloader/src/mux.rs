//! M1-c：ffmpeg 混流模块。
//!
//! B 站 DASH 的视频流与音频流是分离的 .m4s 文件，需要合成一个带声音的视频。
//! 由于 DASH 流本身就是 fmp4（H.264/H.265/AV1 + AAC），用 `-c copy` 无损合成即可，
//! 不重编码，速度极快且无画质损失。
//!
//! 容器选择：
//! - AVC (H.264) + AAC → mp4（兼容性最好）
//! - HEVC / AV1 → mkv（mp4 对这两种编码支持不完整，避免兼容性问题）

use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{anyhow, bail, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tracing::{debug, info, warn};

/// Windows 上创建子进程时不弹出控制台窗口（否则 ffmpeg 会闪出黑框）。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 让 ffmpeg 子进程在 GUI 场景下静默运行：不继承/新建控制台窗口。
fn silent(cmd: &mut Command) {
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW); // tokio 在 Windows 上的固有方法
    #[cfg(not(windows))]
    let _ = cmd;
}

/// 混流进度事件。
#[derive(Debug, Clone)]
pub enum MuxEvent {
    /// ffmpeg 输出的原始日志行（用于调试）。
    Log(String),
    /// 处理中（ffmpeg 的 out_time 或帧信息）。
    Processing(String),
    /// 混流进度：ffmpeg 已处理到的输出时长（秒）与解析到的总时长（秒，未知时为 None）。
    Progress {
        processed_secs: f64,
        duration_secs: Option<f64>,
    },
    /// 完成。
    Done,
}

/// 视频编码（决定输出容器）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoContainer {
    Mp4,
    Mkv,
}

impl VideoContainer {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
        }
    }
}

/// 根据编码字符串推断输出容器。
/// `codecs` 形如 "avc1.64001E" / "hev1.1.6.L120.90" / "av01.0.00M.08"。
pub fn container_for_codec(codecs: &str) -> VideoContainer {
    let head = codecs.split('.').next().unwrap_or("").to_ascii_lowercase();
    match head.as_str() {
        "avc1" | "avc3" => VideoContainer::Mp4,
        _ => VideoContainer::Mkv, // hev1/hvc1/av01
    }
}

/// 查找 ffmpeg 可执行文件：自带优先，再查 PATH 与常见安装位置。
///
/// 现实中 ffmpeg 常以这几种方式存在，都要能找到：
/// 1. `BILIDOWN_FFMPEG` 环境变量 / 配置里的 `ffmpeg_path`（由调用方优先处理）；
/// 2. 程序同目录 / 同目录 `ffmpeg\` 子目录（**自带 ffmpeg**，发布包随附，优先于系统安装）；
/// 3. PATH；
/// 4. winget 安装的 Gyan.FFmpeg（**不在 PATH 上**，必须主动扫描）；
/// 5. 传统安装路径。
pub fn find_ffmpeg() -> Option<PathBuf> {
    // 0. 显式指定：环境变量优先于一切自动探测。
    if let Some(p) = std::env::var_os("BILIDOWN_FFMPEG") {
        let candidate = PathBuf::from(p);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // 1. 自带：exe 同目录或其 `ffmpeg\` 子目录。发布包把 ffmpeg 放在
    //    程序旁，用户解压即用，不依赖系统安装；比 PATH 更可控
    //    （避免 PATH 上的旧版/损坏 ffmpeg 抢先命中）。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let mut dirs = vec![dir.to_path_buf()];
            dirs.push(dir.join("ffmpeg"));
            dirs.push(dir.join("bin"));
            for d in dirs {
                for name in ["ffmpeg.exe", "ffmpeg"] {
                    let candidate = d.join(name);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    // 2. PATH
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in ["ffmpeg.exe", "ffmpeg"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    // 3. winget 的 Gyan.FFmpeg（仅 Windows）：装在 %LOCALAPPDATA%\Microsoft\WinGet\Packages\...，
    //    默认不加入 PATH，所以要扫一层。
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let root = PathBuf::from(&local)
            .join("Microsoft")
            .join("WinGet")
            .join("Packages");
        if let Some(found) = scan_for_ffmpeg(&root, 4) {
            return Some(found);
        }
        // winget 的 Links 目录只放了被加入 PATH 的 shim，这里也查一下。
        let links = PathBuf::from(&local)
            .join("Microsoft")
            .join("WinGet")
            .join("Links")
            .join("ffmpeg.exe");
        if links.is_file() {
            return Some(links);
        }
    }
    // 4. 传统安装位置（仅 Windows）
    #[cfg(windows)]
    {
        let common = [
            r"C:\Program Files\ffmpeg\bin\ffmpeg.exe",
            r"C:\Program Files (x86)\ffmpeg\bin\ffmpeg.exe",
            r"C:\ffmpeg\bin\ffmpeg.exe",
            r"C:\ffmpeg\ffmpeg.exe",
        ];
        for c in common {
            let p = PathBuf::from(c);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // 非 Windows：apt/dnf/brew 安装的 ffmpeg 都在 /usr/local/bin 或 /usr/bin。
    #[cfg(not(windows))]
    {
        for c in ["/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg", "/opt/homebrew/bin/ffmpeg"] {
            let p = PathBuf::from(c);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 在 `root` 下按层搜索 `ffmpeg.exe`（限制深度，避免全盘扫描卡死）。
fn scan_for_ffmpeg(root: &Path, depth: u8) -> Option<PathBuf> {
    if depth == 0 || !root.is_dir() {
        return None;
    }
    let entries = std::fs::read_dir(root).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.eq_ignore_ascii_case("ffmpeg.exe") || name == "ffmpeg" {
                return Some(path);
            }
        } else if path.is_dir() {
            subdirs.push(path);
        }
    }
    for dir in subdirs {
        if let Some(found) = scan_for_ffmpeg(&dir, depth - 1) {
            return Some(found);
        }
    }
    None
}

/// ffmpeg 封装。
#[derive(Debug, Clone)]
pub struct Muxer {
    ffmpeg: PathBuf,
}

impl Muxer {
    /// 创建一个 Muxer；找不到 ffmpeg 时返回 Err。
    pub fn new() -> Result<Self> {
        Self::resolve(None)
    }

    /// 按「显式路径 > 自动探测」的顺序创建 Muxer。
    ///
    /// `explicit` 来自配置文件里的 `ffmpeg_path`，用户手动指定后必须优先使用，
    /// 否则配置项形同虚设。
    pub fn resolve(explicit: Option<&Path>) -> Result<Self> {
        if let Some(p) = explicit {
            if !p.as_os_str().is_empty() {
                if p.is_file() {
                    return Ok(Self { ffmpeg: p.to_path_buf() });
                }
                bail!("配置中的 ffmpeg 路径不存在: {}", p.display());
            }
        }
        let ffmpeg = find_ffmpeg().ok_or_else(|| {
            anyhow!(
                "未找到 ffmpeg。可任选一种方式：\n\
                 \u{20}\u{20}1) winget install Gyan.FFmpeg（安装后无需重启本程序）\n\
                 \u{20}\u{20}2) 设置环境变量 BILIDOWN_FFMPEG 指向 ffmpeg.exe\n\
                 \u{20}\u{20}3) 在配置文件里填写 \"ffmpeg_path\""
            )
        })?;
        Ok(Self { ffmpeg })
    }

    /// 用指定 ffmpeg 路径创建（测试或自定义安装位置用）。
    pub fn with_ffmpeg(path: impl Into<PathBuf>) -> Self {
        Self { ffmpeg: path.into() }
    }

    /// 当前使用的 ffmpeg 路径（`mix` 等命令要打印出来给用户核对）。
    pub fn ffmpeg_path(&self) -> &Path {
        &self.ffmpeg
    }

    /// 检查 ffmpeg 是否可用（能执行 -version）。
    pub async fn check(&self) -> Result<String> {
        let mut cmd = Command::new(&self.ffmpeg);
        silent(&mut cmd);
        let out = cmd
            .arg("-version")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .await?;
        if !out.status.success() {
            bail!("ffmpeg -version 失败: {}", out.status);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(text.lines().next().unwrap_or("").to_string())
    }

    /// 混流：视频 + 音频 → 输出文件（`-c copy` 无损）。
    ///
    /// 若 `audio` 为 None，则直接把视频流复制/重命名为输出（纯视频无音频场景）。
    pub async fn mux<F>(
        &self,
        video: &Path,
        audio: Option<&Path>,
        output: &Path,
        mut on_event: F,
    ) -> Result<()>
    where
        F: FnMut(MuxEvent) + Send,
    {
        if !video.is_file() {
            bail!("视频文件不存在: {}", video.display());
        }

        // 无音频：直接复制视频文件到输出
        if audio.is_none() {
            info!("无音频流，直接复制视频文件");
            tokio::fs::copy(video, output).await?;
            on_event(MuxEvent::Done);
            return Ok(());
        }
        let audio = audio.unwrap();
        if !audio.is_file() {
            bail!("音频文件不存在: {}", audio.display());
        }

        if let Some(parent) = output.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        info!(
            "混流: {} + {} -> {}",
            video.display(),
            audio.display(),
            output.display()
        );

        let mut cmd = Command::new(&self.ffmpeg);
        silent(&mut cmd);
        cmd.arg("-hide_banner")
            .arg("-y") // 覆盖已存在输出
            .arg("-i")
            .arg(video)
            .arg("-i")
            .arg(audio)
            .arg("-map")
            .arg("0:v:0") // 取第一个输入的视频流
            .arg("-map")
            .arg("1:a:0") // 取第二个输入的音频流
            .arg("-c")
            .arg("copy") // 无损复制，不重编码
            .arg("-movflags")
            .arg("+faststart") // mp4 快速起播（对 mkv 会被 ffmpeg 忽略并警告）
            .arg(output)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn()?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow!("无法捕获 ffmpeg stderr"))?;
        let mut lines = BufReader::new(stderr).lines();
        // ffmpeg 会先打印每个输入的 `Duration: HH:MM:SS.xx`，再周期性打印 `time=HH:MM:SS.xx`
        let mut duration_secs: Option<f64> = None;
        while let Some(line) = lines.next_line().await? {
            debug!("ffmpeg: {line}");
            if let Some(d) = parse_duration_line(&line) {
                duration_secs = Some(duration_secs.map_or(d, |old: f64| old.max(d)));
            }
            let lower = line.to_ascii_lowercase();
            if lower.contains("time=") || lower.contains("frame=") {
                if let Some(processed_secs) = parse_time_line(&line) {
                    on_event(MuxEvent::Progress { processed_secs, duration_secs });
                }
                on_event(MuxEvent::Processing(line));
            } else if lower.contains("error") || lower.contains("invalid") {
                warn!("ffmpeg: {line}");
                on_event(MuxEvent::Log(line));
            }
        }
        let status = child.wait().await?;
        if !status.success() {
            bail!("ffmpeg 混流失败: {status}");
        }
        if !output.is_file() || tokio::fs::metadata(output).await?.len() == 0 {
            bail!("混流完成但输出文件为空: {}", output.display());
        }
        on_event(MuxEvent::Done);
        Ok(())
    }

    /// M2-b：从音频流（.m4s/.aac/.flac）提取为 MP3。
    ///
    /// 对标原版 `ffmpeg -i in -q:a 0 -map a out.mp3`：
    /// `-q:a 0` 是 libmp3lame 的最高 VBR 质量（约 220-260kbps）。
    /// 由于 DASH 音频是 AAC/FLAC 编码，必须重编码为 MP3，无法 `-c copy`。
    pub async fn extract_audio<F>(&self, input: &Path, output: &Path, mut on_event: F) -> Result<()>
    where
        F: FnMut(MuxEvent) + Send,
    {
        if !input.is_file() {
            bail!("音频输入文件不存在: {}", input.display());
        }
        if let Some(parent) = output.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        info!("提取 MP3: {} -> {}", input.display(), output.display());

        let mut cmd = Command::new(&self.ffmpeg);
        silent(&mut cmd);
        cmd.arg("-hide_banner")
            .arg("-y")
            .arg("-i")
            .arg(input)
            .arg("-vn") // 不要视频（即使输入意外带视频流）
            .arg("-map")
            .arg("0:a:0")
            .arg("-c:a")
            .arg("libmp3lame")
            .arg("-q:a")
            .arg("0") // 最高 VBR 质量
            .arg(output)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn()?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("无法捕获 ffmpeg stderr"))?;
        let mut lines = BufReader::new(stderr).lines();
        while let Some(line) = lines.next_line().await? {
            debug!("ffmpeg: {line}");
            let lower = line.to_ascii_lowercase();
            if lower.contains("time=") {
                on_event(MuxEvent::Processing(line));
            } else if lower.contains("error") || lower.contains("invalid") {
                warn!("ffmpeg: {line}");
                on_event(MuxEvent::Log(line));
            }
        }
        let status = child.wait().await?;
        if !status.success() {
            bail!("ffmpeg 提取 MP3 失败: {status}");
        }
        if !output.is_file() || tokio::fs::metadata(output).await?.len() == 0 {
            bail!("MP3 提取完成但输出文件为空: {}", output.display());
        }
        on_event(MuxEvent::Done);
        Ok(())
    }
}

/// 解析 ffmpeg 日志里的 `Duration: HH:MM:SS.xx`（返回秒数）。
fn parse_duration_line(line: &str) -> Option<f64> {
    let rest = line.split_once("Duration:")?.1;
    let token = rest.split(',').next()?.trim();
    if token.eq_ignore_ascii_case("N/A") {
        return None;
    }
    parse_hms(token)
}

/// 解析 ffmpeg 进度行里的 `time=HH:MM:SS.xx`（返回秒数；负数/N/A 返回 None）。
fn parse_time_line(line: &str) -> Option<f64> {
    let rest = line.rsplit_once("time=")?.1;
    let token = rest.split_whitespace().next()?.trim();
    if token.eq_ignore_ascii_case("N/A") || token.starts_with('-') {
        return None;
    }
    parse_hms(token)
}

/// `HH:MM:SS.xx` → 秒。
fn parse_hms(raw: &str) -> Option<f64> {
    let mut parts = raw.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let secs = h * 3600.0 + m * 60.0 + s;
    if secs.is_finite() && secs >= 0.0 { Some(secs) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ffmpeg_duration_and_progress_lines() {
        let dur_line = "  Duration: 00:23:10.41, start: 0.000000, bitrate: 1301 kb/s";
        assert!((parse_duration_line(dur_line).unwrap() - (23.0 * 60.0 + 10.41)).abs() < 1e-6);
        let prog_line = "frame= 1234 fps=0.0 q=-1.0 size=   12345kB time=00:00:41.50 bitrate=2437.5kbits/s speed= 345x";
        assert!((parse_time_line(prog_line).unwrap() - 41.5).abs() < 1e-6);
        assert_eq!(parse_duration_line("  Duration: N/A, bitrate: N/A"), None);
        assert_eq!(parse_time_line("frame=   10 fps=0.0 time=N/A bitrate=N/A"), None);
        assert_eq!(parse_time_line("frame=   10 time=-00:00:00.02"), None);
    }

    #[test]
    fn container_detection() {
        assert_eq!(container_for_codec("avc1.64001E"), VideoContainer::Mp4);
        assert_eq!(container_for_codec("avc3.64001E"), VideoContainer::Mp4);
        assert_eq!(container_for_codec("hev1.1.6.L120.90"), VideoContainer::Mkv);
        assert_eq!(container_for_codec("hvc1.1.6.L120.90"), VideoContainer::Mkv);
        assert_eq!(container_for_codec("av01.0.00M.08"), VideoContainer::Mkv);
    }

    #[test]
    fn container_extension() {
        assert_eq!(VideoContainer::Mp4.extension(), "mp4");
        assert_eq!(VideoContainer::Mkv.extension(), "mkv");
    }

    #[test]
    fn find_ffmpeg_reports_whether_available() {
        // 只断言函数不 panic；有无 ffmpeg 都能返回结果。
        let _ = find_ffmpeg();
    }

    #[test]
    fn bundled_ffmpeg_next_to_exe_wins_over_path() {
        // 自带 ffmpeg 必须优先于 PATH：测试进程的可执行文件是 test exe，
        // 在它旁边放一个假 ffmpeg.exe（非 PATH 目录），find_ffmpeg 必须命中它
        // 而不是 PATH 上的真 ffmpeg。验证后清理。
        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let fake = exe_dir.join("ffmpeg.exe");
        if fake.exists() {
            // 已有真 ffmpeg 在旁边（target\debug），直接断言命中它即可。
        } else {
            std::fs::write(&fake, b"fake").unwrap();
        }
        let found = find_ffmpeg().expect("bundled ffmpeg must be found");
        assert_eq!(found, fake, "must pick the one next to the test exe first");
        // 若是我们创建的假文件则清理（真 ffmpeg 留给后续测试用）。
        if std::fs::read(&fake).unwrap_or_default() == b"fake" {
            std::fs::remove_file(&fake).unwrap();
        }
    }

    #[test]
    fn explicit_missing_path_is_an_error() {
        // 配置里写了不存在的路径必须直接报错，而不是悄悄回退到自动探测。
        let err = Muxer::resolve(Some(Path::new(r"C:\definitely\not\here\ffmpeg.exe")))
            .unwrap_err()
            .to_string();
        assert!(err.contains("ffmpeg 路径不存在"), "unexpected: {err}");
    }

    #[test]
    fn empty_explicit_path_falls_back_to_autodetect() {
        // 配置为空字符串（默认值）时不应报错，应走自动探测。
        let _ = Muxer::resolve(Some(Path::new("")));
    }

    #[test]
    fn scan_finds_nested_binary() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join("ffmpeg-scan");
        let nested = dir.join("pkg-1.0").join("bin");
        std::fs::create_dir_all(&nested).unwrap();
        let fake = nested.join("ffmpeg.exe");
        std::fs::write(&fake, b"stub").unwrap();
        assert_eq!(scan_for_ffmpeg(&dir, 3), Some(fake));
        std::fs::remove_dir_all(&dir).ok();
    }
}
