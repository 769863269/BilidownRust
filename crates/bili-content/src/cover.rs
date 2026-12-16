//! M2-a：封面下载。
//!
//! B 站封面来自 view 接口的 `pic` 字段（形如 `//i0.hdslb.com/bfs/archive/xxx.jpg`），
//! 协议相对 URL 需补 https；高清封面可把结尾 `@xxxw_xxxh_1c.webp` 去掉取原图。

use std::path::Path;

use anyhow::{bail, Result};
use tracing::info;

use crate::http::content_client;

/// 把 view.pic 的协议相对 URL 规范化为可用的 https URL，并去掉缩略图尺寸后缀取原图。
///
/// 例：
/// `//i0.hdslb.com/bfs/archive/abc.jpg@672w_378h_1c.webp` → `https://i0.hdslb.com/bfs/archive/abc.jpg`
pub fn normalize_cover_url(raw: &str) -> String {
    let mut url = if let Some(rest) = raw.strip_prefix("//") {
        format!("https://{rest}")
    } else if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };

    // 去掉 @... 缩略图后缀（@672w_378h_1c.webp / @100w_100h_1c.jpg 等）
    if let Some(pos) = url.find('@') {
        // 仅当 @ 出现在路径尾部（不含 ? 查询）时才截断
        let query_pos = url.find('?').unwrap_or(url.len());
        if pos < query_pos {
            let (base, rest) = url.split_at(pos);
            url = format!("{base}{}", &rest[rest.find('?').unwrap_or(rest.len())..]);
        }
    }
    url
}

/// 下载封面图到指定路径（带防盗链头）。
pub async fn download_cover(url: &str, dest: &Path) -> Result<u64> {
    let url = normalize_cover_url(url);
    if url.is_empty() {
        bail!("封面 URL 为空");
    }
    info!("下载封面: {url} -> {}", dest.display());

    let client = content_client()?;

    let resp = client.get(&url).send().await?.error_for_status()?;
    let bytes = resp.bytes().await?;
    if bytes.is_empty() {
        bail!("封面下载返回空内容: {url}");
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(dest, &bytes).await?;
    Ok(bytes.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_relative() {
        assert_eq!(
            normalize_cover_url("//i0.hdslb.com/bfs/archive/abc.jpg"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg"
        );
    }

    #[test]
    fn strips_thumbnail_suffix() {
        assert_eq!(
            normalize_cover_url("//i0.hdslb.com/bfs/archive/abc.jpg@672w_378h_1c.webp"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg"
        );
        assert_eq!(
            normalize_cover_url("https://i0.hdslb.com/bfs/archive/abc.png@100w_100h_1c.webp"),
            "https://i0.hdslb.com/bfs/archive/abc.png"
        );
    }

    #[test]
    fn keeps_query_string() {
        // @ 后面带 ? 查询时，仅保留查询部分（实际封面 URL 少见，但保证不丢参数）
        assert_eq!(
            normalize_cover_url("//i0.hdslb.com/bfs/archive/abc.jpg@672w_378h_1c.webp?t=1"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg?t=1"
        );
    }

    #[test]
    fn https_passthrough() {
        assert_eq!(
            normalize_cover_url("https://i0.hdslb.com/bfs/archive/abc.jpg"),
            "https://i0.hdslb.com/bfs/archive/abc.jpg"
        );
    }
}
