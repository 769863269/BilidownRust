//! 核心数据模型（与界面/存储层解耦）。

use serde::{Deserialize, Serialize};

/// 画质（qn）映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoQuality {
    Q240,
    Q360,
    Q480,
    Q720,
    Q720P60,
    Q1080,
    Q1080Plus,
    Q1080P60,
    Q4K,
    QHdr,
    QDolby,
    Q8K,
    Unknown(i64),
}

impl VideoQuality {
    pub fn from_qn(qn: i64) -> Self {
        match qn {
            6 => Self::Q240,
            16 => Self::Q360,
            32 => Self::Q480,
            64 => Self::Q720,
            74 => Self::Q720P60,
            80 => Self::Q1080,
            112 => Self::Q1080Plus,
            116 => Self::Q1080P60,
            120 => Self::Q4K,
            125 => Self::QHdr,
            126 => Self::QDolby,
            127 => Self::Q8K,
            other => Self::Unknown(other),
        }
    }

    pub fn qn(self) -> i64 {
        match self {
            Self::Q240 => 6,
            Self::Q360 => 16,
            Self::Q480 => 32,
            Self::Q720 => 64,
            Self::Q720P60 => 74,
            Self::Q1080 => 80,
            Self::Q1080Plus => 112,
            Self::Q1080P60 => 116,
            Self::Q4K => 120,
            Self::QHdr => 125,
            Self::QDolby => 126,
            Self::Q8K => 127,
            Self::Unknown(q) => q,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Q240 => "240P 极速",
            Self::Q360 => "360P 流畅",
            Self::Q480 => "480P 清晰",
            Self::Q720 => "720P 高清",
            Self::Q720P60 => "720P60 高帧率",
            Self::Q1080 => "1080P 高清",
            Self::Q1080Plus => "1080P+ 高码率",
            Self::Q1080P60 => "1080P60 高帧率",
            Self::Q4K => "4K 超清",
            Self::QHdr => "HDR 真彩色",
            Self::QDolby => "杜比视界",
            Self::Q8K => "8K 超高清",
            Self::Unknown(_) => "未知画质",
        }
    }

    /// 短标签，用于命名变量 `%vqn%`（`1080P` / `4K`）。
    ///
    /// `label()` 带中文描述，不适合直接进文件名；
    /// 这个版本去掉空格与说明，只留分辨率标识。
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Q240 => "240P",
            Self::Q360 => "360P",
            Self::Q480 => "480P",
            Self::Q720 => "720P",
            Self::Q720P60 => "720P60",
            Self::Q1080 => "1080P",
            Self::Q1080Plus => "1080P+",
            Self::Q1080P60 => "1080P60",
            Self::Q4K => "4K",
            Self::QHdr => "HDR",
            Self::QDolby => "Dolby",
            Self::Q8K => "8K",
            Self::Unknown(_) => "",
        }
    }
}

/// 音质（qn）映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioQuality {
    Q64,
    Q132,
    Q192,
    Dolby,
    HiRes,
    Unknown(i64),
}

impl AudioQuality {
    pub fn from_qn(qn: i64) -> Self {
        match qn {
            30216 => Self::Q64,
            30232 => Self::Q132,
            30280 => Self::Q192,
            30250 => Self::Dolby,
            30251 => Self::HiRes,
            other => Self::Unknown(other),
        }
    }

    pub fn qn(self) -> i64 {
        match self {
            Self::Q64 => 30216,
            Self::Q132 => 30232,
            Self::Q192 => 30280,
            Self::Dolby => 30250,
            Self::HiRes => 30251,
            Self::Unknown(q) => q,
        }
    }

    /// 短标签，用于命名变量 `%aqn%`（`192K` / `HiRes`）。
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Q64 => "64K",
            Self::Q132 => "132K",
            Self::Q192 => "192K",
            Self::Dolby => "Dolby",
            Self::HiRes => "HiRes",
            Self::Unknown(_) => "",
        }
    }

    /// 长标签：给设置/下载页的音质下拉用。
    pub fn label(self) -> &'static str {
        match self {
            Self::Q64 => "64K 流畅",
            Self::Q132 => "132K 标准",
            Self::Q192 => "192K 高音质",
            Self::Dolby => "杜比全景声",
            Self::HiRes => "Hi-Res 无损 (FLAC)",
            Self::Unknown(_) => "未知音质",
        }
    }
}

/// 视频编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    Avc,
    Hevc,
    Av1,
}

impl VideoCodec {
    pub fn from_codecs(codecs: &str) -> Option<Self> {
        let head = codecs.split('.').next().unwrap_or("");
        match head {
            "avc1" => Some(Self::Avc),
            "hev1" | "hvc1" => Some(Self::Hevc),
            "av01" => Some(Self::Av1),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Avc => "avc1",
            Self::Hevc => "hev1",
            Self::Av1 => "av01",
        }
    }
}

/// 一个可播放的 DASH 流。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamInfo {
    pub quality: i64,
    pub format: String,
    pub codecs: String,
    pub bandwidth: u64,
    pub base_url: String,
    pub backup_urls: Vec<String>,
    pub width: u32,
    pub height: u32,
    pub fps: String,
}

impl StreamInfo {
    /// 优先取备用 URL（与原版行为一致），再退回主 URL。
    pub fn best_url(&self) -> &str {
        self.backup_urls
            .first()
            .map(|s| s.as_str())
            .unwrap_or(&self.base_url)
    }

    /// 所有可用 URL：**主 URL 在前**，备用依次在后，去重。
    ///
    /// CDN 是机房轮询的，单个域名 403/超时很常见（实测同一视频的
    /// `upos-sz-mirrorhw` 会稳定 403，而 `upos-sz-estgoss` 正常）。
    /// 下载前按顺序探测、失败就换下一个，才不会因为一个坏机房整条失败。
    pub fn candidates(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(self.backup_urls.len() + 1);
        for u in std::iter::once(&self.base_url).chain(self.backup_urls.iter()) {
            if !u.trim().is_empty() && !out.contains(u) {
                out.push(u.clone());
            }
        }
        out
    }
}

/// 解析后的视频信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoInfo {
    pub bvid: String,
    pub aid: u64,
    pub cid: u64,
    pub title: String,
    pub up_name: String,
    pub up_uid: u64,
    pub duration: u64,
    pub cover_url: String,
    pub desc: String,
    pub pages: Vec<PageInfo>,
    pub is_vip: bool,
    /// 发布时间（Unix 秒）。
    pub pubdate: i64,
    /// 分区名（如 `鬼畜调教`）。
    pub tname: String,
    /// 标签（需额外接口，缺失时为空）。
    pub tags: Vec<String>,
    /// 所属合集（`ugc_season`）。仅当该视频属于某个合集时存在。
    #[serde(default)]
    pub season: Option<SeasonInfo>,
}

/// 分 P 信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageInfo {
    pub cid: u64,
    pub page: u32,
    pub part: String,
    pub duration: u64,
}

/// 下载类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadKind {
    Single,
    MultiPart,
    Collection,
}

/// 合集（`ugc_season`）元信息。
///
/// 注意：`view` 接口返回的合集会**按分节截断**（实测 56 集的合集只返回首页若干条，
/// `ep_count` 才是真实总数），因此 `episodes` 只能当作「预览」，
/// 下载全集必须走 `seasons_archives_list` 分页接口。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeasonInfo {
    pub id: u64,
    /// 合集作者 mid（分页接口需要）。
    pub mid: u64,
    pub title: String,
    /// 服务端声明的总集数。
    pub ep_count: u64,
    pub sections: Vec<SeasonSection>,
}

impl SeasonInfo {
    /// 预览可见的集数（可能少于 `ep_count`）。
    pub fn preview_len(&self) -> usize {
        self.sections.iter().map(|s| s.episodes.len()).sum()
    }

    /// 预览是否被服务端截断。
    pub fn is_truncated(&self) -> bool {
        self.ep_count as usize > self.preview_len()
    }
}

/// 合集内的一个分节（单分节合集的 `title` 通常为「正片」）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeasonSection {
    pub id: u64,
    pub title: String,
    pub episodes: Vec<SeasonEpisode>,
}

/// 合集内的一集。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeasonEpisode {
    pub bvid: String,
    pub aid: u64,
    pub cid: u64,
    pub title: String,
    pub duration: u64,
    /// 封面（`arc.pic`）。
    pub cover_url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(base: &str, backups: &[&str]) -> StreamInfo {
        StreamInfo {
            quality: 80,
            format: "flv".into(),
            codecs: "avc1.640032".into(),
            bandwidth: 1000,
            base_url: base.into(),
            backup_urls: backups.iter().map(|s| s.to_string()).collect(),
            width: 1920,
            height: 1080,
            fps: "30".into(),
        }
    }

    #[test]
    fn best_url_prefers_backup_like_original() {
        // 与原版行为保持一致：有备用就先取备用。
        let s = stream("https://base/1.m4s", &["https://bk/1.m4s"]);
        assert_eq!(s.best_url(), "https://bk/1.m4s");

        let no_backup = stream("https://base/1.m4s", &[]);
        assert_eq!(no_backup.best_url(), "https://base/1.m4s");
    }

    #[test]
    fn candidates_puts_base_first_then_backups() {
        // 换源重试必须有确定性顺序：主 URL 先试，再依次试备用。
        let s = stream("https://base/1.m4s", &["https://bk1/1.m4s", "https://bk2/1.m4s"]);
        assert_eq!(
            s.candidates(),
            vec![
                "https://base/1.m4s".to_string(),
                "https://bk1/1.m4s".to_string(),
                "https://bk2/1.m4s".to_string(),
            ]
        );
    }

    #[test]
    fn candidates_dedups_and_skips_empty() {
        // playurl 有时把同一个域名重复塞进 base 与 backup，重复探测纯属浪费。
        let s = stream("https://a/1.m4s", &["https://a/1.m4s", "", "  ", "https://b/1.m4s"]);
        assert_eq!(
            s.candidates(),
            vec!["https://a/1.m4s".to_string(), "https://b/1.m4s".to_string()]
        );
    }

    #[test]
    fn candidates_never_empty_when_base_present() {
        let s = stream("https://a/1.m4s", &[]);
        assert_eq!(s.candidates().len(), 1);
    }
}
