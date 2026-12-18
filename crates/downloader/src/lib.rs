//! 下载引擎（M1：纯 Rust 多线程分片下载 + 断点续传 + ffmpeg 混流）。

pub mod engine;
pub mod mux;

pub use engine::{set_global_speed_limit, DownloadOptions, DownloadProgress, Downloader};
pub use mux::{container_for_codec, find_ffmpeg, MuxEvent, Muxer, VideoContainer};
