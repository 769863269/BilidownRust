//! 版本更新检查：GitHub Releases `latest` API。
//!
//! CLI 阶段只做「查询 + 提示」；GUI 阶段才接 Tauri updater 下载安装包。
//! 检查失败（断网、接口变更）一律静默降级为「无法检查」，绝不阻塞主流程。

use serde::Deserialize;

/// 更新检查端点。项目尚未发布到 GitHub；占位 repo 待发布后替换，
/// 可用 `BILIDOWN_UPDATE_URL` 环境变量覆盖以便测试。
fn latest_url() -> String {
    std::env::var("BILIDOWN_UPDATE_URL")
        .unwrap_or_else(|_| "https://api.github.com/repos/user/BilidownRust/releases/latest".into())
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: String,
}

/// 比较两个 `vX.Y.Z` 版本号。返回 None 表示格式无法解析（视作不落后）。
fn is_newer(remote: &str, local: &str) -> Option<bool> {
    let parse = |s: &str| -> Option<Vec<u64>> {
        let s = s.trim().trim_start_matches('v');
        if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit() || c == '.') {
            return None;
        }
        let parts: Vec<u64> = s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
        if parts.is_empty() {
            return None;
        }
        Some(parts)
    };
    let r = parse(remote)?;
    let l = parse(local)?;
    for i in 0..r.len().max(l.len()) {
        let rv = r.get(i).copied().unwrap_or(0);
        let lv = l.get(i).copied().unwrap_or(0);
        if rv != lv {
            return Some(rv > lv);
        }
    }
    Some(false)
}

/// 查询远端最新版本。失败返回 Err（调用方决定怎么降级）。
async fn fetch_latest() -> anyhow::Result<Release> {
    let resp = reqwest::Client::new()
        .get(latest_url())
        .header("User-Agent", "BilidownRust-UpdateCheck")
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await?
        .error_for_status()?;
    Ok(resp.json::<Release>().await?)
}

/// 供 CLI `checkupdate` 用：完整输出检查结果。
pub async fn run_check() -> anyhow::Result<String> {
    let local = env!("CARGO_PKG_VERSION");
    let rel = fetch_latest().await?;
    let remote = rel.tag_name.trim_start_matches('v');
    if is_newer(remote, local).unwrap_or(false) {
        Ok(format!(
            "发现新版本 v{remote}（当前 v{local}）\n下载地址: {}\n更新内容:\n{}",
            rel.html_url,
            rel.body.lines().take(20).collect::<Vec<_>>().join("\n")
        ))
    } else {
        Ok(format!("已是最新版本 v{local}"))
    }
}

/// 供启动时的静默检查：失败返回 None，成功且落后返回 Some(远端版本串)。
pub async fn silent_check() -> Option<String> {
    let local = env!("CARGO_PKG_VERSION");
    match fetch_latest().await {
        Ok(rel) => {
            let remote = rel.tag_name.trim_start_matches('v').to_string();
            if is_newer(&remote, local).unwrap_or(false) {
                Some(remote)
            } else {
                None
            }
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn version_compare() {
        assert_eq!(is_newer("v1.0.1", "1.0.0"), Some(true));
        assert_eq!(is_newer("1.2", "1.2.0"), Some(false));
        assert_eq!(is_newer("0.9.9", "1.0.0"), Some(false));
        assert_eq!(is_newer("v2.0", "v1.99.9"), Some(true));
        assert_eq!(is_newer("v1.0.0", "v1.0.0"), Some(false));
        assert_eq!(is_newer("not-a-version", "1.0.0"), None);
        assert_eq!(is_newer("", "1.0.0"), None);
    }
}
