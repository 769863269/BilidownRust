//! M2 内容类型：封面 / 音频 / 弹幕 / 字幕 / NFO / 任务栈编排。

pub mod cover;
pub mod danmaku;
pub mod http;
pub mod nfo;
pub mod subtitle;

pub use cover::{download_cover, normalize_cover_url};
pub use danmaku::{ass_color, ass_time, danmaku_to_ass, download_danmaku, parse_danmaku_xml, Danmaku};
pub use http::content_client;
pub use nfo::{build_nfo, unix_to_date, write_nfo};
pub use subtitle::{cc_to_srt, download_subtitle_as_srt, parse_cc_json, srt_time, srt_to_text, CcSubtitle};
