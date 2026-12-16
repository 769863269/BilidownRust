//! 内容下载共用的 HTTP 客户端（统一防盗链头）。

use anyhow::Result;
use reqwest::header::{HeaderMap, HeaderValue, REFERER, USER_AGENT};

pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// 构造带 B 站防盗链头的客户端（Referer + UA）。
pub fn content_client() -> Result<reqwest::Client> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static(UA));
    headers.insert(REFERER, HeaderValue::from_static("https://www.bilibili.com/"));
    Ok(reqwest::Client::builder().default_headers(headers).build()?)
}
