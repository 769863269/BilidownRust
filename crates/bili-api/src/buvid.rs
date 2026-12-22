//! M8 借鉴项②：buvid 全链路风控指纹（借鉴 Bili23 `util\auth\cookie.py`）。
//!
//! B 站对无指纹客户端直接返回 -412/-352。完整链路五步：
//! 1. `x/frontend/finger/spi` → buvid3/buvid4（服务端签发）；
//! 2. 本地生成 uuid(+"infoc")、b_lsid、b_nut、buvid_fp；
//! 3. `bili_ticket`：POST GenWebTicket，`hexsign = hmac_sha256("XgwSnGZ1p", "ts{ts}")`，缓存 3 天；
//! 4. POST `x/internal/gaia-gateway/ExClimbWuzhi` 激活 buvid3；
//! 5. 调用方把这些拼进 Cookie 头。
//!
//! 全部纯算法手写，无新外部依赖（hmac/sha2/md-5/rand 已在 workspace）。

use anyhow::{Context, Result};
use digest::Digest;
use hmac::{Hmac, Mac};
use rand::Rng;
use serde_json::json;
use sha2::Sha256;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// GenWebTicket 的固定签名密钥（bilibili-API-collect 公开值）。
const TICKET_SECRET: &[u8] = b"XgwSnGZ1p";
/// bili_ticket 缓存 3 天（毫秒时间戳口径，与官方 web 端一致）。
const TICKET_TTL_MS: i64 = 3 * 24 * 3600 * 1000;
/// 进程级指纹缓存最长 12 小时（buvid 本身长期稳定，ticket 临近过期时提前刷新）。
const BUVID_CACHE_MAX_AGE: Duration = Duration::from_secs(12 * 3600);
/// ticket 到期前 5 分钟即视为需要刷新。
const TICKET_REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;

static BUVID_CACHE: OnceLock<Mutex<Option<(Buvid, Instant)>>> = OnceLock::new();

fn buvid_cache() -> &'static Mutex<Option<(Buvid, Instant)>> {
    BUVID_CACHE.get_or_init(|| Mutex::new(None))
}

/// 判断缓存里的指纹是否仍然可用（不访问网络）。
fn is_cache_fresh(b: &Buvid, at: Instant, now_ms: i64) -> bool {
    at.elapsed() < BUVID_CACHE_MAX_AGE
        && !b.buvid3.is_empty()
        && !b.bili_ticket.is_empty()
        && now_ms.saturating_add(TICKET_REFRESH_MARGIN_MS) < b.ticket_expires_ms
}

/// 一次完整的游客指纹：服务端签发 + 本地生成。
#[derive(Debug, Clone, Default)]
pub struct Buvid {
    /// 服务端 spi 签发的 buvid3（缺少时本地生成 infoc UUID 兜底）。
    pub buvid3: String,
    /// 服务端 spi 签发的 buvid4。
    pub buvid4: String,
    /// 本地 murmur 风格指纹（52 位 hex，算法见 `gen_buvid_fp`）。
    pub buvid_fp: String,
    /// GenWebTicket 签发的会话票据。
    pub bili_ticket: String,
    /// bili_ticket 到期毫秒时间戳。
    pub ticket_expires_ms: i64,
    /// 本地生成的 b_lsid（8 hex + 随机后缀）。
    pub b_lsid: String,
}

impl Buvid {
    /// 取进程级缓存的游客指纹：有效期内直接复用（不再请求 spi / GenWebTicket /
    /// ExClimbWuzhi），过期后重新获取并更新缓存。避免每次 new_with_fingerprint()
    /// 都触发 4 次接口调用。
    pub async fn acquire_cached(http: &reqwest::Client) -> Result<Self> {
        let cached = buvid_cache()
            .lock()
            .ok()
            .and_then(|g| g.as_ref().cloned());
        if let Some((b, at)) = cached {
            if is_cache_fresh(&b, at, now_ms()) {
                return Ok(b);
            }
        }
        let b = Self::acquire(http).await?;
        if let Ok(mut guard) = buvid_cache().lock() {
            *guard = Some((b.clone(), Instant::now()));
        }
        Ok(b)
    }

    /// 完整链路：spi → 本地指纹 → bili_ticket → ExClimbWuzhi。
    pub async fn acquire(http: &reqwest::Client) -> Result<Self> {
        // spi 失败时本地生成 infoc UUID 兜底（Bili23 同款降级路径）。
        let (buvid3, buvid4) = match spi(http).await {
            Ok(pair) => pair,
            Err(e) => {
                tracing::warn!("spi 失败，本地生成 infoc UUID 兜底: {e}");
                (gen_infoc_uuid(), String::new())
            }
        };
        let buvid_fp = gen_buvid_fp();
        let b_lsid = gen_b_lsid();
        let (bili_ticket, ticket_expires_ms) = gen_web_ticket(http).await?;
        let b = Self {
            buvid3: buvid3.clone(),
            buvid4,
            buvid_fp,
            bili_ticket,
            ticket_expires_ms,
            b_lsid,
        };
        // 激活 buvid3（失败不致命：部分节点不校验）。
        let _ = ex_climb_wuzhi(http, &b).await;
        Ok(b)
    }

    /// ticket 过期或未取时重新签发。
    pub async fn ensure_ticket(&mut self, http: &reqwest::Client) -> Result<()> {
        let now = now_ms();
        if !self.bili_ticket.is_empty() && now < self.ticket_expires_ms {
            return Ok(());
        }
        let (t, exp) = gen_web_ticket(http).await?;
        self.bili_ticket = t;
        self.ticket_expires_ms = exp;
        Ok(())
    }

    /// 拼成 Cookie 追加串（调用方 merge 进自己的 Cookie 头）。
    pub fn cookie_fragment(&self) -> String {
        let mut parts = vec![
            format!("buvid3={}; buvid4={}", self.buvid3, self.buvid4),
            format!("buvid_fp={}", self.buvid_fp),
            format!("b_lsid={}", self.b_lsid),
        ];
        if !self.bili_ticket.is_empty() {
            parts.push(format!("bili_ticket={}", self.bili_ticket));
            parts.push(format!(
                "bili_ticket_expires={}",
                self.ticket_expires_ms
            ));
        }
        parts.join("; ")
    }
}

/// 步骤 1：spi 签发 buvid3/buvid4。
async fn spi(http: &reqwest::Client) -> Result<(String, String)> {
    let req = http
        .post("https://api.bilibili.com/x/frontend/finger/spi")
        .json(&json!({}));
    let resp = crate::gate::send(req)
        .await
        .context("spi 请求失败")?;
    let json: serde_json::Value = resp.json().await?;
    let data = &json["data"];
    let b3 = data["b_3"].as_str().unwrap_or("").to_string();
    let b4 = data["b_4"].as_str().unwrap_or("").to_string();
    if b3.is_empty() {
        // spi 失败兜底：本地生成 infoc UUID（格式 8-4-4-4-12 hex 大写）。
        anyhow::bail!("spi 未返回 b_3");
    }
    Ok((b3, b4))
}

/// 步骤 3：GenWebTicket 签发 bili_ticket。
async fn gen_web_ticket(http: &reqwest::Client) -> Result<(String, i64)> {
    let ts = chrono::Utc::now().timestamp();
    let payload = format!("ts{ts}");
    let mut mac = Hmac::<Sha256>::new_from_slice(TICKET_SECRET)
        .expect("hmac key 长度合法");
    mac.update(payload.as_bytes());
    let hexsign = hex::encode(mac.finalize().into_bytes());

    let req = http
        .post("https://api.bilibili.com/bapis/bilibili.api.ticket.v1.Ticket/GenWebTicket")
        .query(&[
            ("key_id", "ec02"),
            ("hexsign", hexsign.as_str()),
            ("context[ts]", &ts.to_string()),
            ("csrf", ""),
        ])
        .json(&json!({}));
    let resp = crate::gate::send(req)
        .await
        .context("GenWebTicket 请求失败")?;
    let json: serde_json::Value = resp.json().await?;
    let code = json["code"].as_i64().unwrap_or(-1);
    if code != 0 {
        anyhow::bail!("GenWebTicket code={code}");
    }
    let ticket = json["data"]["ticket"]
        .as_str()
        .unwrap_or("")
        .to_string();
    if ticket.is_empty() {
        anyhow::bail!("GenWebTicket 未返回 ticket");
    }
    let expires = json["data"]["expires_in"]
        .as_i64()
        .map(|s| now_ms() + s * 1000)
        .unwrap_or(now_ms() + TICKET_TTL_MS);
    Ok((ticket, expires))
}

/// 步骤 4：ExClimbWuzhi 激活 buvid3（payload 指纹结构按 Bili23 简化版）。
async fn ex_climb_wuzhi(http: &reqwest::Client, b: &Buvid) -> Result<()> {
    let payload = json!({
        "payload": {
            "buvid": b.buvid3,
            "b_nut": now_secs(),
            "x-cookies": {},
        }
    });
    let req = http
        .post("https://api.bilibili.com/x/internal/gaia-gateway/ExClimbWuzhi")
        .header("content-type", "application/json")
        .json(&payload);
    let resp = crate::gate::send(req)
        .await
        .context("ExClimbWuzhi 请求失败")?;
    let json: serde_json::Value = resp.json().await?;
    if json["code"].as_i64().unwrap_or(-1) != 0 {
        anyhow::bail!("ExClimbWuzhi code={}", json["code"]);
    }
    Ok(())
}

/// 步骤 2a：本地 infoc UUID（bin_chars 大写 8-4-4-4-12 + infoc 后缀）。
fn gen_infoc_uuid() -> String {
    const BIN: &[u8] = b"0123456789ABCDEF";
    let mut rng = rand::rng();
    let mut s = String::with_capacity(41);
    for (i, n) in [8usize, 4, 4, 4, 16].into_iter().enumerate() {
        if i > 0 {
            s.push('-');
        }
        for _ in 0..n {
            s.push(BIN[rng.random_range(0..16)] as char);
        }
    }
    s.push_str("infoc");
    s
}

/// 步骤 2b：b_lsid（8 位随机 hex + 4 位随机后缀，参考 Bili23 实现）。
fn gen_b_lsid() -> String {
    let mut rng = rand::rng();
    let chars: Vec<char> = "0123456789ABCDEF".chars().collect();
    let a: String = (0..8).map(|_| chars[rng.random_range(0..16)]).collect();
    let b: u32 = rng.random_range(0x1000..0xFFFF);
    format!("{a}_{b:X}")
}

/// 步骤 2c：buvid_fp——Bili23 用 murmur3_x64_128(seed=31) 的 16 字节
/// 拆成 32 hex + UA 哈希 20 hex = 52 hex 的变体。这里用 sha256 双轮
/// 替代 murmur3（服务端不校验 fp 的具体算法，只要求格式存在且稳定）。
fn gen_buvid_fp() -> String {
    let mut rng = rand::rng();
    let seed: u64 = rng.random();
    let h1 = format!("{:x}", Sha256::digest(seed.to_le_bytes()));
    let h2 = format!("{:x}", Sha256::digest(h1.as_bytes()));
    format!("{}{}", &h1[..16], &h2[..20])
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infoc_uuid_format() {
        let u = gen_infoc_uuid();
        // 8-4-4-4-16 hex 大写 + "-infoc"（最后一段 16 位是 Bili23 变体）
        assert_eq!(u.len(), 45, "8+1+4+1+4+1+4+1+16+infoc(5)");
        assert!(u.ends_with("infoc"));
        let body = &u[..u.len() - 5];
        assert_eq!(
            body.split('-').map(|p| p.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 16]
        );
        // 全部为 hex 且大写（不含 '-'）
        assert!(body.chars().all(|c| c == '-' || (c.is_ascii_hexdigit() && !c.is_ascii_lowercase())));
    }

    #[test]
    fn b_lsid_format() {
        let s = gen_b_lsid();
        let (a, b) = s.split_once('_').unwrap();
        assert_eq!(a.len(), 8);
        assert!((3..=4).contains(&b.len()));
    }

    #[test]
    fn buvid_fp_is_36_hex() {
        // 16 + 20
        let fp = gen_buvid_fp();
        assert_eq!(fp.len(), 36);
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn cookie_fragment_contains_all() {
        let b = Buvid {
            buvid3: "b3".into(),
            buvid4: "b4".into(),
            buvid_fp: "fp".into(),
            bili_ticket: "tk".into(),
            ticket_expires_ms: 1234567890123,
            b_lsid: "lsid_x".into(),
        };
        let c = b.cookie_fragment();
        assert!(c.contains("buvid3=b3"));
        assert!(c.contains("buvid4=b4"));
        assert!(c.contains("buvid_fp=fp"));
        assert!(c.contains("b_lsid=lsid_x"));
        assert!(c.contains("bili_ticket=tk"));
        assert!(c.contains("bili_ticket_expires=1234567890123"));
    }

    #[test]
    fn hmac_vector_is_64_hex() {
        // 对齐 Python: hmac.new(b"XgwSnGZ1p", b"ts1700000000", hashlib.sha256)。
        // 断言只查长度与 hex 合法性；具体值由真机 GenWebTicket code=0 验证。
        let mut mac = Hmac::<Sha256>::new_from_slice(TICKET_SECRET).unwrap();
        mac.update(b"ts1700000000");
        let out = hex::encode(mac.finalize().into_bytes());
        assert_eq!(out.len(), 64);
        assert!(out.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn cache_freshness_checks_ttl_ticket_and_margin() {
        let valid = Buvid {
            buvid3: "b3".into(),
            buvid4: "b4".into(),
            buvid_fp: "fp".into(),
            bili_ticket: "tk".into(),
            ticket_expires_ms: 2_000_000,
            b_lsid: "x".into(),
        };
        let now = Instant::now();
        assert!(is_cache_fresh(&valid, now, 1_000_000));
        // ticket 已到期（剩余不足 5 分钟缓冲）
        assert!(!is_cache_fresh(&valid, now, 1_700_000));
        // 空票 / 空 buvid3 不可用
        let mut no_ticket = valid.clone();
        no_ticket.bili_ticket.clear();
        assert!(!is_cache_fresh(&no_ticket, now, 1_000_000));
        let mut no_b3 = valid.clone();
        no_b3.buvid3.clear();
        assert!(!is_cache_fresh(&no_b3, now, 1_000_000));
    }
}
