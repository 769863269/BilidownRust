//! 版本更新检查：GitHub Releases `latest` API。
//!
//! 只做「查询 + 提示」（CLI `checkupdate` 与 GUI 设置页/启动静默检查）；
//! 不自动下载覆盖安装包 —— 绿色版由用户手动解压覆盖，避免替用户换掉正在运行的文件。
//! 检查失败（断网、接口变更、仓库尚无 Release）一律降级为「无法检查」，绝不阻塞主流程。

use serde::{Deserialize, Serialize};

/// 默认更新源：本项目的 GitHub 仓库（`git remote origin`）。
const DEFAULT_UPDATE_URL: &str =
    "https://api.github.com/repos/769863269/BilidownRust/releases/latest";

/// 更新检查端点。可用 `BILIDOWN_UPDATE_URL` 环境变量覆盖（测试/镜像）。
pub fn latest_url() -> String {
    std::env::var("BILIDOWN_UPDATE_URL").unwrap_or_else(|_| DEFAULT_UPDATE_URL.into())
}

#[derive(Debug, Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: String,
}

/// 返回给 CLI / GUI 的检查结果。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UpdateInfo {
    /// 本地当前版本（不带 `v` 前缀）。
    pub current: String,
    /// 远端最新版本（去掉 `v` 前缀）。
    pub latest: String,
    /// 远端是否比本地新。
    pub has_update: bool,
    /// Release 页面地址。
    pub url: String,
    /// Release 说明（正文）。
    pub notes: String,
}

/// 比较两个 `vX.Y.Z` 版本号。返回 None 表示格式无法解析（视作不落后）。
pub fn is_newer(remote: &str, local: &str) -> Option<bool> {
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

/// 从指定端点拉取最新 Release。
async fn fetch_latest(url: &str) -> anyhow::Result<Release> {
    let resp = reqwest::Client::new()
        .get(url)
        .header("User-Agent", "BilidownRust-UpdateCheck")
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await?;
    let status = resp.status();
    if !status.is_success() {
        // 仓库还没有任何 Release 时 GitHub 返回 404：这是正常状态，不是程序错误。
        if status == reqwest::StatusCode::NOT_FOUND {
            anyhow::bail!("项目还没有发布过 Release（GitHub 返回 404）");
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            anyhow::bail!("GitHub API 拒绝访问（可能触发了匿名请求限流，稍后再试）");
        }
        anyhow::bail!("GitHub 返回 HTTP {status}");
    }
    Ok(resp.json::<Release>().await?)
}

/// 查询指定端点的最新版本并组装结果。
pub async fn check_at(url: &str) -> anyhow::Result<UpdateInfo> {
    let local = env!("CARGO_PKG_VERSION").to_string();
    let rel = fetch_latest(url).await?;
    let remote = rel.tag_name.trim().trim_start_matches('v').to_string();
    if remote.is_empty() {
        anyhow::bail!("Release 缺少版本号（tag_name）");
    }
    let has_update = is_newer(&remote, &local).unwrap_or(false);
    Ok(UpdateInfo {
        current: local,
        latest: remote,
        has_update,
        url: rel.html_url,
        notes: rel.body,
    })
}

/// 用默认更新源查询。失败返回 Err（调用方决定怎么降级）。
pub async fn check() -> anyhow::Result<UpdateInfo> {
    check_at(&latest_url()).await
}

/// 供 CLI `checkupdate` 用：完整输出检查结果。
pub async fn run_check() -> anyhow::Result<String> {
    let info = check().await?;
    if info.has_update {
        Ok(format!(
            "发现新版本 v{}（当前 v{}）\n下载地址: {}\n更新内容:\n{}",
            info.latest,
            info.current,
            info.url,
            info.notes.lines().take(20).collect::<Vec<_>>().join("\n")
        ))
    } else {
        Ok(format!("已是最新版本 v{}", info.current))
    }
}

/// 供启动时的静默检查：失败返回 None，成功且落后返回 Some(远端版本串)。
pub async fn silent_check() -> Option<String> {
    let local = env!("CARGO_PKG_VERSION");
    match fetch_latest(&latest_url()).await {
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
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn version_compare() {
        assert_eq!(is_newer("v1.0.1", "1.0.0"), Some(true));
        assert_eq!(is_newer("1.2", "1.2.0"), Some(false));
        assert_eq!(is_newer("0.9.9", "1.0.0"), Some(false));
        assert_eq!(is_newer("v2.0", "v1.99.9"), Some(true));
        assert_eq!(is_newer("v1.0.0", "1.0.0"), Some(false));
        assert_eq!(is_newer("not-a-version", "1.0.0"), None);
        assert_eq!(is_newer("", "1.0.0"), None);
    }

    /// 起一个只应答一次的本地 HTTP 桩，验证响应解析与结果组装。
    async fn mock_release(status: &'static str, body: String) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}/releases/latest")
    }

    #[tokio::test]
    async fn check_at_parses_release_and_detects_newer() {
        let body = r#"{"tag_name":"v99.9.9","html_url":"https://example.com/release","body":"line1\nline2"}"#;
        let url = mock_release("200 OK", body.to_string()).await;
        let info = check_at(&url).await.unwrap();
        assert_eq!(info.current, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.latest, "99.9.9");
        assert!(info.has_update);
        assert_eq!(info.url, "https://example.com/release");
        assert_eq!(info.notes, "line1\nline2");
    }

    #[tokio::test]
    async fn check_at_same_version_is_not_update() {
        let body = format!(
            r#"{{"tag_name":"v{}","html_url":"https://example.com/r","body":""}}"#,
            env!("CARGO_PKG_VERSION")
        );
        let url = mock_release("200 OK", body).await;
        let info = check_at(&url).await.unwrap();
        assert!(!info.has_update);
        assert_eq!(info.latest, env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    async fn check_at_404_is_friendly_error() {
        let url = mock_release("404 Not Found", r#"{"message":"Not Found"}"#.to_string()).await;
        let err = check_at(&url).await.unwrap_err().to_string();
        assert!(err.contains("还没有发布过 Release"), "err = {err}");
    }

    #[tokio::test]
    async fn check_at_missing_tag_is_error() {
        let url = mock_release("200 OK", r#"{"html_url":"x","body":""}"#.to_string()).await;
        let err = check_at(&url).await.unwrap_err().to_string();
        assert!(err.contains("缺少版本号"), "err = {err}");
    }
}
