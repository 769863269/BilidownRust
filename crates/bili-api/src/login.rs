//! M3-a：B 站扫码登录（passport QR code generate / poll）。
//!
//! 流程：
//! 1. `qrcode/generate` 拿到 `qrcode_key` 与二维码内容 `url`（前端渲染成二维码图片）；
//! 2. 轮询 `qrcode/poll?qrcode_key=...`，状态码含义：
//!    - `0`     登录成功，响应 `Set-Cookie` 含 `SESSDATA` 等，`data.url` 附带跨域参数；
//!    - `86101` 未扫码；
//!    - `86090` 已扫码待确认；
//!    - `86038` 二维码已失效（需重新 generate）。
//!
//! 注意：登录 Cookie 从 **响应头 `Set-Cookie`** 提取，而非响应体；
//! 响应体的 `data.url` 里也带同样的键值对，可用于交叉校验。

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{bail, Result};
use serde_json::Value;

const PASSPORT_BASE: &str = "https://passport.bilibili.com";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// 登录需要的 Cookie 键（按重要性排序）。
pub const LOGIN_COOKIE_KEYS: &[&str] = &[
    "SESSDATA",
    "bili_jct",
    "DedeUserID",
    "DedeUserID__ckMd5",
    "sid",
];

/// 二维码信息。
#[derive(Debug, Clone)]
pub struct QrCode {
    /// 二维码内容（通常是一个 `https://...` 链接，供前端编码成 QR 图）。
    pub url: String,
    /// 轮询用的 key。
    pub qrcode_key: String,
}

/// 轮询结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollState {
    /// 登录成功，附带拼好的 Cookie 串。
    Success { cookie: String, mid: u64 },
    /// 未扫码。
    Waiting,
    /// 已扫码，等待用户在手机上确认。
    Scanned,
    /// 二维码失效，需要重新生成。
    Expired,
}

/// 登录客户端（独立于 `BiliClient`，因为需要读取响应头）。
pub struct LoginClient {
    http: reqwest::Client,
}

impl LoginClient {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(UA)
            .timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self { http })
    }

    /// 生成登录二维码。
    pub async fn generate(&self) -> Result<QrCode> {
        let url = format!("{PASSPORT_BASE}/x/passport-login/web/qrcode/generate");
        let json: Value = self
            .http
            .get(&url)
            .header("Referer", "https://www.bilibili.com/")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if json["code"].as_i64().unwrap_or(-1) != 0 {
            bail!(
                "生成二维码失败: code={} message={}",
                json["code"],
                json["message"].as_str().unwrap_or("")
            );
        }
        let data = &json["data"];
        let qr_url = data["url"].as_str().unwrap_or("").to_string();
        let key = data["qrcode_key"].as_str().unwrap_or("").to_string();
        if qr_url.is_empty() || key.is_empty() {
            bail!("生成二维码返回数据不完整");
        }
        Ok(QrCode { url: qr_url, qrcode_key: key })
    }

    /// 轮询一次登录状态。
    pub async fn poll_once(&self, qrcode_key: &str) -> Result<PollState> {
        let url = format!(
            "{PASSPORT_BASE}/x/passport-login/web/qrcode/poll?qrcode_key={qrcode_key}&source=main-fe-header"
        );
        let resp = self
            .http
            .get(&url)
            .header("Referer", "https://www.bilibili.com/")
            .send()
            .await?
            .error_for_status()?;

        // 关键：Cookie 在响应头里，先于 body 读取保存下来。
        let cookie = collect_set_cookie(resp.headers());
        let json: Value = resp.json().await?;
        let code = json["code"].as_i64().unwrap_or(-1);
        if code != 0 {
            bail!("轮询失败: code={code} message={}", json["message"].as_str().unwrap_or(""));
        }
        // 业务状态放在 data.code 里
        let biz = json["data"]["code"].as_i64().unwrap_or(-1);
        match biz {
            0 => {
                let fallback = parse_cookie_from_url(json["data"]["url"].as_str().unwrap_or(""));
                let cookie = if cookie.is_empty() { fallback } else { cookie };
                if cookie.is_empty() {
                    bail!("登录成功但未能提取到 Cookie");
                }
                let mid = extract_cookie_value(&cookie, "DedeUserID")
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                Ok(PollState::Success { cookie, mid })
            }
            86101 => Ok(PollState::Waiting),
            86090 => Ok(PollState::Scanned),
            86038 => Ok(PollState::Expired),
            other => bail!("未知登录状态: data.code={other}"),
        }
    }

    /// 阻塞轮询直到有结果（成功 / 失效 / 超时）。
    ///
    /// `on_state` 在每次状态变化时被调用，便于 CLI 打印提示。
    pub async fn poll_until_done<F>(&self, key: &str, timeout: Duration, mut on_state: F) -> Result<PollState>
    where
        F: FnMut(&PollState),
    {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut last = PollState::Waiting;
        loop {
            if tokio::time::Instant::now() >= deadline {
                return Ok(PollState::Expired);
            }
            let state = self.poll_once(key).await?;
            if state != last {
                on_state(&state);
                last = state.clone();
            }
            match state {
                PollState::Success { .. } | PollState::Expired => return Ok(state),
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
    }
}

/// 从响应头收集登录 Cookie，拼成 `k=v; k=v` 形式。
fn collect_set_cookie(headers: &reqwest::header::HeaderMap) -> String {
    let mut map: BTreeMap<&str, String> = BTreeMap::new();
    for hv in headers.get_all(reqwest::header::SET_COOKIE) {
        let Ok(s) = hv.to_str() else { continue };
        // 每条 Set-Cookie 形如 "SESSDATA=xxx; Path=/; Domain=.bilibili.com; ..."
        let first = s.split(';').next().unwrap_or("");
        let Some((k, v)) = first.split_once('=') else { continue };
        let k = k.trim();
        if LOGIN_COOKIE_KEYS.contains(&k) {
            map.insert(
                // 需要 'static 键，用固定表里的那份
                LOGIN_COOKIE_KEYS.iter().find(|x| **x == k).copied().unwrap_or(""),
                v.trim().to_string(),
            );
        }
    }
    map.into_iter()
        .filter(|(k, _)| !k.is_empty())
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 从登录成功响应体 `data.url` 的查询串里提取 Cookie（`Set-Cookie` 缺失时兜底）。
fn parse_cookie_from_url(url: &str) -> String {
    let Some(q) = url.split_once('?').map(|(_, q)| q) else {
        return String::new();
    };
    let mut map: BTreeMap<&str, String> = BTreeMap::new();
    for pair in q.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        if LOGIN_COOKIE_KEYS.contains(&k) {
            map.insert(
                LOGIN_COOKIE_KEYS.iter().find(|x| **x == k).copied().unwrap_or(""),
                v.to_string(),
            );
        }
    }
    map.into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// 从 Cookie 串里取某个键的值。
pub fn extract_cookie_value(cookie: &str, key: &str) -> Option<String> {
    cookie
        .split(';')
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cookie_from_url() {
        let url = "https://passport.biligame.com/crossDomain?DedeUserID=12345&DedeUserID__ckMd5=abc&SESSDATA=xyz%2C1700000000%2Cdef&bili_jct=csrf&gourl=https%3A%2F%2Fwww.bilibili.com";
        let c = parse_cookie_from_url(url);
        assert!(c.contains("SESSDATA=xyz%2C1700000000%2Cdef"));
        assert!(c.contains("DedeUserID=12345"));
        assert!(c.contains("bili_jct=csrf"));
        assert!(!c.contains("gourl"), "非登录键不应被收集");
    }

    #[test]
    fn extracts_cookie_value() {
        let c = "SESSDATA=a1b2; bili_jct=csrf123; DedeUserID=777";
        assert_eq!(extract_cookie_value(c, "SESSDATA").as_deref(), Some("a1b2"));
        assert_eq!(extract_cookie_value(c, "DedeUserID").as_deref(), Some("777"));
        assert_eq!(extract_cookie_value(c, "missing"), None);
    }

    #[test]
    fn empty_url_gives_empty_cookie() {
        assert_eq!(parse_cookie_from_url(""), "");
        assert_eq!(parse_cookie_from_url("https://x.com/path"), "");
    }

    #[test]
    fn keyword_priority_order() {
        // SESSDATA 必须排在最前，便于日志里优先展示
        assert_eq!(LOGIN_COOKIE_KEYS[0], "SESSDATA");
        assert!(LOGIN_COOKIE_KEYS.contains(&"bili_jct"));
    }
}
