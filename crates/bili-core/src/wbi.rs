//! WBI 签名（B 站 2023 年起对 playurl 等接口强制要求）。
//!
//! 流程：
//! 1. GET /x/web-interface/nav → wbi_img.img_url & sub_url
//! 2. 取文件名（去扩展名）得到 img_key / sub_key
//! 3. raw_key = img_key + sub_key
//! 4. mixin_key = 按固定 64 位重排表取前 32 位
//! 5. params 加 wts（秒级时间戳），过滤值中的 `!'()*`，按 key 字典序排序
//! 6. w_rid = md5(query + mixin_key)

use std::collections::BTreeMap;
use md5::Md5;
use sha2::Digest;

const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19,
    29, 28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4,
    22, 25, 54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

#[derive(Debug, Clone)]
pub struct WbiKeys {
    pub img_key: String,
    pub sub_key: String,
}

impl WbiKeys {
    /// 从 nav 接口返回的 img_url / sub_url 中提取 key（取路径最后一段，去掉扩展名）。
    pub fn from_urls(img_url: &str, sub_url: &str) -> Self {
        Self {
            img_key: extract_key(img_url),
            sub_key: extract_key(sub_url),
        }
    }

    /// 计算 32 位 mixin key。
    pub fn mixin_key(&self) -> String {
        let raw = format!("{}{}", self.img_key, self.sub_key);
        let bytes = raw.as_bytes();
        MIXIN_KEY_ENC_TAB
            .iter()
            .take(32)
            .map(|&i| bytes[i] as char)
            .collect()
    }

    /// 校验 key 长度（两个 key 各 32 位十六进制字符）。
    pub fn is_valid(&self) -> bool {
        self.img_key.len() == 32
            && self.sub_key.len() == 32
            && self.img_key.bytes().all(|b| b.is_ascii_hexdigit())
            && self.sub_key.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

fn extract_key(url: &str) -> String {
    url.rsplit('/')
        .next()
        .unwrap_or("")
        .split('.')
        .next()
        .unwrap_or("")
        .to_string()
}

/// 与 Python `urllib.parse.quote_plus` 等价的查询串转义。
fn percent_encode_plus(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 对参数做 WBI 签名，返回可直接拼到 URL 后的查询串（含 wts 与 w_rid）。
///
/// `params` 传入原始业务参数（不要自带 w_rid / wts）。
/// `wts` 传入秒级时间戳；测试时传固定值以获得确定性结果。
pub fn sign_query(
    params: &BTreeMap<String, String>,
    keys: &WbiKeys,
    wts: u64,
) -> String {
    let mut filtered: BTreeMap<String, String> = params
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                v.chars()
                    .filter(|c| !"'!()*".contains(*c))
                    .collect(),
            )
        })
        .collect();
    filtered.insert("wts".to_string(), wts.to_string());

    let query = filtered
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode_plus(k), percent_encode_plus(v)))
        .collect::<Vec<_>>()
        .join("&");

    let digest = Md5::digest(format!("{}{}", query, keys.mixin_key()).as_bytes());
    let w_rid = hex::encode(digest);

    format!("{query}&w_rid={w_rid}")
}

/// 便捷函数：当前系统时间的秒级时间戳。
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMG_KEY: &str = "7cd084941338484aae1ad9425b84077c";
    const SUB_KEY: &str = "4932caff0ff746eab6f01bf08b70ac45";

    fn keys() -> WbiKeys {
        WbiKeys {
            img_key: IMG_KEY.to_string(),
            sub_key: SUB_KEY.to_string(),
        }
    }

    #[test]
    fn extract_key_from_url() {
        let keys = WbiKeys::from_urls(
            "https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png",
            "https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png",
        );
        assert_eq!(keys.img_key, IMG_KEY);
        assert_eq!(keys.sub_key, SUB_KEY);
        assert!(keys.is_valid());
    }

    #[test]
    fn mixin_key_vector() {
        // 社区公开的标准向量
        assert_eq!(keys().mixin_key(), "ea1db124af3c7062474693fa704f4ff8");
    }

    #[test]
    fn signature_vector() {
        let mut params = BTreeMap::new();
        params.insert("foo".into(), "114".into());
        params.insert("bar".into(), "514".into());
        params.insert("baz".into(), "1919810".into());
        let qs = sign_query(&params, &keys(), 1702204169);
        assert!(qs.contains("wts=1702204169"));
        // w_rid 必须存在且为 32 位十六进制
        let rid = qs.split("w_rid=").nth(1).expect("missing w_rid");
        assert_eq!(rid.len(), 32);
        assert!(rid.bytes().all(|b| b.is_ascii_hexdigit()));
        // 固定向量：由 Python 参考实现同参数计算得到
        // query = bar=514&baz=1919810&foo=114&wts=1702204169
        assert_eq!(rid, "6149fdadf571698ca7e6a567265cd0ee");
    }
}
