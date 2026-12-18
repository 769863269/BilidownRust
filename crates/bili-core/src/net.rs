//! 全局网络设置（代理）。
//!
//! 配置由入口（GUI / CLI）在加载配置后注入一次；`bili-api` 的 `BiliClient`
//! 与 `downloader` 的 `Downloader` 构建 HTTP 客户端时读取。
//! 空串 / 未设置表示不使用自定义代理（沿用系统代理 / 环境变量默认行为）。

use std::sync::{OnceLock, RwLock};

static PROXY: OnceLock<RwLock<Option<String>>> = OnceLock::new();

fn cell() -> &'static RwLock<Option<String>> {
    PROXY.get_or_init(|| RwLock::new(None))
}

/// 设置代理地址（如 `http://127.0.0.1:7890`、`socks5://127.0.0.1:1080`）；
/// 空白串表示清除。
pub fn set_proxy(proxy: impl AsRef<str>) {
    let p = proxy.as_ref().trim();
    let next = if p.is_empty() { None } else { Some(p.to_string()) };
    if let Ok(mut g) = cell().write() {
        *g = next;
    }
}

/// 当前生效的代理地址；未设置返回 `None`。
pub fn proxy() -> Option<String> {
    cell().read().ok().and_then(|g| g.clone())
}

/// 校验代理地址格式：空串合法（表示不使用）；
/// 否则必须是带 scheme 的 URL，例如 `http://127.0.0.1:7890`。
///
/// 只做字符串级校验（不依赖 reqwest），供设置命令 / 设置页提示用。
pub fn validate_proxy(text: &str) -> Result<(), String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(());
    }
    let lower = t.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("http://") {
        r
    } else if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("socks5://") {
        r
    } else if let Some(r) = lower.strip_prefix("socks5h://") {
        r
    } else {
        return Err(
            "代理地址需要以 http://、https:// 或 socks5:// 开头，例如 http://127.0.0.1:7890"
                .into(),
        );
    };
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        return Err("代理地址缺少主机名".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_set_and_clear() {
        set_proxy("  http://127.0.0.1:7890 ");
        assert_eq!(proxy().as_deref(), Some("http://127.0.0.1:7890"));
        set_proxy("   ");
        assert_eq!(proxy(), None);
    }

    #[test]
    fn validate_proxy_formats() {
        assert!(validate_proxy("").is_ok());
        assert!(validate_proxy("http://127.0.0.1:7890").is_ok());
        assert!(validate_proxy("https://proxy.example.com:443").is_ok());
        assert!(validate_proxy("socks5://127.0.0.1:1080").is_ok());
        assert!(validate_proxy("socks5h://127.0.0.1:1080").is_ok());
        assert!(validate_proxy("127.0.0.1:7890").is_err());
        assert!(validate_proxy("http://").is_err());
    }
}
