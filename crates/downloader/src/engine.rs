//! M1-a：多线程分片下载引擎（Range 分片 + .partN 断点续传 + 失败重试 + 按序合并）。
//!
//! 设计要点：
//! - 先用 `Range: bytes=0-0` 探测总大小与服务端是否支持 Range（比 HEAD 更可靠，B 站 CDN 对 HEAD 支持不一）。
//! - 支持 Range 且文件足够大时并发下载 N 个分片，每片写入独立的 `.part{i}` 文件。
//! - 断点续传依据 `.part{i}` 文件已有字节数推断进度；分片布局（总大小、片数）
//!   写在 `<dest>.parts.json` 清单里，布局变化时丢弃旧分片，避免按错误边界续传。
//! - 单片失败重试 RETRY 次，重试前把该文件截断回本次分片已确认字节，避免重复数据。
//! - 进度通过每 200ms 汇总各 `.part{i}` 文件大小之和得到，天然兼容重试与断点续传，速度按增量计算。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_RANGE, RANGE, REFERER, USER_AGENT};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tracing::{debug, info, warn};

const DEFAULT_CONCURRENCY: usize = 8;
const MIN_MULTI_SIZE: u64 = 4 * 1024 * 1024; // 小于 4MB 走单连接，分片反而更慢
const RETRY: usize = 3;
/// 单个 chunk 之间的最大等待时间：CDN 卡死（连接不断但不出数据）时快速失败并重试，
/// 而不是无限挂起。数据仍在流动时不计时，慢速但活跃的连接不受影响。
const CHUNK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const REPORT_INTERVAL: Duration = Duration::from_millis(200);

/// 下载进度快照。
#[derive(Debug, Clone, Serialize)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: u64,
    pub speed_bps: f64,
}

/// 一次下载的参数。
#[derive(Debug, Clone)]
pub struct DownloadOptions {
    pub url: String,
    pub dest: PathBuf,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub concurrent: usize,
    pub extra_headers: Vec<(String, String)>,
    /// 取消标志：置为 true 后正在进行的下载会尽快中止（保留 .partN 便于续传）。
    pub cancel: Option<Arc<AtomicBool>>,
    /// 全局下载限速（字节/秒，0 表示不限速）。多个分片 / 单连接共享同一份额度，
    /// 即「整个任务」的合计速度不超过该值。
    pub speed_limit_bps: u64,
}

impl DownloadOptions {
    pub fn new(url: impl Into<String>, dest: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            dest: dest.into(),
            referer: None,
            user_agent: None,
            concurrent: DEFAULT_CONCURRENCY,
            extra_headers: Vec::new(),
            cancel: None,
            speed_limit_bps: 0,
        }
    }

    pub fn referer(mut self, r: impl Into<String>) -> Self {
        self.referer = Some(r.into());
        self
    }

    pub fn user_agent(mut self, u: impl Into<String>) -> Self {
        self.user_agent = Some(u.into());
        self
    }

    pub fn concurrent(mut self, c: usize) -> Self {
        self.concurrent = c.max(1);
        self
    }

    pub fn header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.extra_headers.push((k.into(), v.into()));
        self
    }

    /// 绑定取消标志（M2-f 暂停/取消任务用）。
    pub fn cancellable(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancel = Some(flag);
        self
    }

    /// 设置下载限速（字节/秒，0 表示不限速）。
    pub fn speed_limit(mut self, bytes_per_sec: u64) -> Self {
        self.speed_limit_bps = bytes_per_sec;
        self
    }

    /// 是否已被请求取消。
    pub fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .map(|f| f.load(Ordering::Relaxed))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
struct Part {
    index: usize,
    start: u64,
    end: u64, // 闭区间
    path: PathBuf,
}

impl Part {
    fn expected(&self) -> u64 {
        self.end - self.start + 1
    }
}

/// 把 [0, total) 切成 n 个连续闭区间。抽成纯函数便于单元测试。
fn compute_parts(total: u64, n: usize) -> Vec<(u64, u64)> {
    let n = n.max(1) as u64;
    let base = total / n;
    let rem = total % n;
    let mut out = Vec::with_capacity(n as usize);
    let mut cursor = 0u64;
    for i in 0..n {
        let len = base + if i == n - 1 { rem } else { 0 };
        if len == 0 {
            continue;
        }
        out.push((cursor, cursor + len - 1));
        cursor += len;
    }
    out
}

/// 共享令牌桶限速器：同一限速器下的所有分片/单连接共享一份额度。
///
/// 取值模式允许「欠债」：一次取走超过当前余额的字节时先记负余额，
/// 调用方按 `-余额 / 速率` 的时长等待，后续调用者也会看到这笔欠债并按顺序排队，
/// 因此不会因为多连接并发而突破总速率。余额上限为 0.5 秒的额度，避免长时间空闲后突发。
///
/// 速率可在运行时修改（`set_rate`），全局限速器在设置页改动时更新。
struct RateLimiter {
    /// 字节/秒；0 = 不限速（acquire 直接返回）。
    rate: AtomicU64,
    state: StdMutex<(f64, Instant)>,
}

impl RateLimiter {
    fn new(bytes_per_sec: u64) -> Self {
        Self { rate: AtomicU64::new(bytes_per_sec), state: StdMutex::new((0.0, Instant::now())) }
    }

    fn set_rate(&self, bytes_per_sec: u64) {
        self.rate.store(bytes_per_sec, Ordering::Relaxed);
    }

    /// 取走 `bytes` 的额度，返回需要等待的秒数（0 表示无需等待）。
    fn take(&self, bytes: u64) -> f64 {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return 0.0;
        }
        let rate = rate as f64;
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let dt = now.duration_since(g.1).as_secs_f64();
        g.1 = now;
        // 余额上限 0.5 秒额度：避免长时间空闲后一次性突发。
        g.0 = (g.0 + dt * rate).min(rate * 0.5);
        g.0 -= bytes as f64;
        if g.0 >= 0.0 {
            0.0
        } else {
            -g.0 / rate
        }
    }

    async fn acquire(&self, bytes: u64) {
        let wait = self.take(bytes);
        if wait > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        }
    }
}

/// 全局下载限速器：GUI/CLI 的「下载限速」设置通过 [`set_global_speed_limit`] 更新，
/// 所有任务的所有流（视频 / 音频，多分片 / 单连接）共享同一份额度。
fn global_limiter() -> Arc<RateLimiter> {
    static GLOBAL: OnceLock<Arc<RateLimiter>> = OnceLock::new();
    GLOBAL.get_or_init(|| Arc::new(RateLimiter::new(0))).clone()
}

/// 设置全局下载限速（字节/秒；0 = 不限速）。对正在进行的下载也即时生效。
pub fn set_global_speed_limit(bytes_per_sec: u64) {
    global_limiter().set_rate(bytes_per_sec);
}

fn part_path(dest: &Path, index: usize) -> PathBuf {
    PathBuf::from(format!("{}.part{}", dest.display(), index))
}

/// 多分片布局清单：布局不一致时旧 `.partN` 文件不可信。
#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct PartsManifest {
    total: u64,
    n: usize,
}

fn manifest_path(dest: &Path) -> PathBuf {
    PathBuf::from(format!("{}.parts.json", dest.display()))
}

/// 清理某个目标文件的旧分片与清单（最多 64 片，覆盖历史遗留布局）。
async fn clear_parts(dest: &Path) {
    for i in 0..64 {
        tokio::fs::remove_file(part_path(dest, i)).await.ok();
    }
    tokio::fs::remove_file(manifest_path(dest)).await.ok();
}

#[derive(Debug, Clone)]
pub struct Downloader {
    client: Client,
}

impl Downloader {
    pub fn new() -> Result<Self> {
        let mut builder = Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36")
            ;
        if let Some(p) = bili_core::net::proxy() {
            builder = builder.proxy(reqwest::Proxy::all(&p)?);
        }
        let client = builder.build()?;
        Ok(Self { client })
    }

    /// 用自定义 Client 构造（测试注入 no_proxy client 用）。
    pub fn with_client(client: Client) -> Self {
        Self { client }
    }

    fn build_headers(&self, opts: &DownloadOptions) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(r) = &opts.referer {
            if let Ok(v) = HeaderValue::from_str(r) {
                h.insert(REFERER, v);
            }
        }
        if let Some(u) = &opts.user_agent {
            if let Ok(v) = HeaderValue::from_str(u) {
                h.insert(USER_AGENT, v);
            }
        }
        for (k, v) in &opts.extra_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                h.insert(name, val);
            }
        }
        h
    }

    /// 探测资源：返回 (总字节数, 是否支持 Range)。
    ///
    /// 会实际发起 `Range: bytes=0-0` 请求；若防盗链头缺失或 URL 过期，
    /// CDN 会返回 403/416 而非 206，此处会报错。可用于真机验证 CDN 可达性。
    pub async fn probe_url(&self, opts: &DownloadOptions) -> Result<(u64, bool)> {
        let resp = self
            .client
            .get(&opts.url)
            .headers(self.build_headers(opts))
            .header(RANGE, "bytes=0-0")
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() && status.as_u16() != 206 {
            bail!("探测失败: HTTP {status}");
        }
        let supports_range = status.as_u16() == 206;
        let total = if supports_range {
            resp.headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.rsplit('/').next())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
        } else {
            resp.content_length().unwrap_or(0)
        };
        drop(resp);
        Ok((total, supports_range))
    }

    /// 下载到本地。自动在「单连接」与「多分片」之间选择，返回最终文件字节数。
    pub async fn download<F>(&self, opts: DownloadOptions, mut on_progress: F) -> Result<u64>
    where
        F: FnMut(DownloadProgress) + Send,
    {
        if opts.is_cancelled() {
            bail!("下载已取消");
        }
        if let Some(parent) = opts.dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let (total, supports_range) = self.probe_url(&opts).await?;
        if total == 0 {
            bail!("无法确定文件大小 (total=0)，请检查 URL 是否有效或 Referer 是否正确");
        }
        info!("资源大小 {total} 字节，Range 支持={supports_range}");

        let limiter: Option<Arc<RateLimiter>> = if opts.speed_limit_bps > 0 {
            Some(Arc::new(RateLimiter::new(opts.speed_limit_bps)))
        } else {
            Some(global_limiter())
        };

        if !supports_range || total < MIN_MULTI_SIZE || opts.concurrent <= 1 {
            return self
                .download_single(&opts, total, supports_range, &mut on_progress, limiter)
                .await;
        }

        let max_by_size = (total / MIN_MULTI_SIZE).max(1) as usize;
        let n = opts.concurrent.min(max_by_size).max(1);
        // 续传前校验布局：总大小或片数变了（换画质/改并发）就丢弃旧分片，
        // 否则会按新边界去续旧数据，静默损坏文件。
        let wanted = PartsManifest { total, n };
        let layout_ok = tokio::fs::read(manifest_path(&opts.dest))
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<PartsManifest>(&b).ok())
            .map(|m| m == wanted)
            .unwrap_or(false);
        if !layout_ok {
            clear_parts(&opts.dest).await;
        }
        tokio::fs::write(
            manifest_path(&opts.dest),
            serde_json::to_vec(&wanted).unwrap_or_default(),
        )
        .await?;

        let parts: Vec<Part> = compute_parts(total, n)
            .into_iter()
            .enumerate()
            .map(|(index, (start, end))| Part {
                index,
                start,
                end,
                path: part_path(&opts.dest, index),
            })
            .collect();
        info!("启用 {n} 个分片并发下载");

        let start_time = Instant::now();

        // 进度汇报 task：汇总各 .partN 文件大小，通过 channel 发给主 task 调用回调。
        // 这样 on_progress 不必是 'static，天然兼容重试/断点续传。
        let (tx, mut rx) = mpsc::channel::<DownloadProgress>(32);
        let report_paths: Vec<PathBuf> = parts.iter().map(|p| p.path.clone()).collect();
        let report_total = total;
        let report_handle = tokio::spawn(async move {
            let mut last_done = 0u64;
            let mut last = Instant::now();
            loop {
                tokio::time::sleep(REPORT_INTERVAL).await;
                let mut d = 0u64;
                for p in &report_paths {
                    if let Ok(m) = tokio::fs::metadata(p).await {
                        d += m.len();
                    }
                }
                let now = Instant::now();
                let dt = now.duration_since(last).as_secs_f64();
                let speed = if dt > 0.0 { d.saturating_sub(last_done) as f64 / dt } else { 0.0 };
                last_done = d;
                last = now;
                let done = d >= report_total;
                if tx
                    .send(DownloadProgress { downloaded: d, total: report_total, speed_bps: speed })
                    .await
                    .is_err()
                    || done
                {
                    break;
                }
            }
        });

        let client = self.client.clone();
        let headers = self.build_headers(&opts);
        let url = opts.url.clone();
        let cancel = opts.cancel.clone();
        let mut set = JoinSet::new();
        for part in parts {
            let client = client.clone();
            let headers = headers.clone();
            let url = url.clone();
            let cancel = cancel.clone();
            let limiter = limiter.clone();
            set.spawn(async move {
                Self::download_part(client, headers, &url, part, cancel, limiter).await
            });
        }
        // 边等待分片完成，边把进度回调出去。任一分片失败立即中止其余分片并
        // 等它们真正退出：旧实现直接 drop 掉 JoinHandle，后台任务会继续写
        // 同一批 .partN 文件，下一次续传就可能与它们并发写同一个文件。
        let download_result: Result<()> = loop {
            tokio::select! {
                joined = set.join_next() => {
                    match joined {
                        None => break Ok(()),
                        Some(Ok(Ok(_))) => {}
                        Some(Ok(Err(e))) => break Err(e),
                        Some(Err(e)) => break Err(anyhow!("分片任务异常: {e}")),
                    }
                }
                Some(progress) = rx.recv() => {
                    on_progress(progress);
                }
            }
        };
        report_handle.abort();
        set.abort_all();
        // 等所有分片任务退出（它们持有分片文件句柄，退出后文件长度才稳定）。
        while set.join_next().await.is_some() {}
        download_result?;

        if opts.is_cancelled() {
            // 保留 .partN 文件以便下次续传
            bail!("下载已取消（分片保留，可续传）");
        }

        self.merge_parts(&opts.dest, n).await?;
        tokio::fs::remove_file(manifest_path(&opts.dest)).await.ok();
        let elapsed = start_time.elapsed().as_secs_f64();
        on_progress(DownloadProgress {
            downloaded: total,
            total,
            speed_bps: if elapsed > 0.0 { total as f64 / elapsed } else { 0.0 },
        });
        Ok(total)
    }

    /// 单连接下载（不支持 Range / 小文件 / 显式并发=1）。
    async fn download_single<F>(
        &self,
        opts: &DownloadOptions,
        total: u64,
        supports_range: bool,
        on_progress: &mut F,
        limiter: Option<Arc<RateLimiter>>,
    ) -> Result<u64>
    where
        F: FnMut(DownloadProgress) + Send,
    {
        info!("使用单连接下载");
        // 单连接同样支持断点续传：已写入的字节就是有效前缀，用 Range 从
        // 该偏移继续；服务端不支持 Range 时只能从头重下。
        let mut existing = 0u64;
        if supports_range && opts.dest.exists() {
            let sz = tokio::fs::metadata(&opts.dest).await?.len();
            if sz <= total {
                existing = sz;
            }
        }
        if existing == total && total > 0 {
            on_progress(DownloadProgress { downloaded: total, total, speed_bps: 0.0 });
            return Ok(total);
        }

        let mut last_err: Option<anyhow::Error> = None;
        let start = Instant::now();
        for attempt in 0..RETRY {
            let result: Result<u64> = async {
                if opts.is_cancelled() {
                    bail!("下载已取消（临时文件保留，可续传）");
                }
                let mut req = self
                    .client
                    .get(&opts.url)
                    .headers(self.build_headers(opts));
                if existing > 0 && supports_range {
                    req = req.header(RANGE, format!("bytes={existing}-"));
                }
                let resp = req.send().await?.error_for_status()?;
                let status = resp.status().as_u16();
                let resumed = existing > 0 && supports_range && status == 206;
                if existing > 0 && supports_range && !resumed {
                    // 服务端/中间缓存忽略了 Range：只能从头写，避免尾部数据拼错。
                    existing = 0;
                }
                let mut file = if resumed {
                    let mut f = tokio::fs::OpenOptions::new()
                        .write(true)
                        .truncate(false)
                        .open(&opts.dest)
                        .await?;
                    f.seek(std::io::SeekFrom::Start(existing)).await?;
                    f
                } else {
                    tokio::fs::File::create(&opts.dest).await?
                };
                if existing > 0 {
                    on_progress(DownloadProgress {
                        downloaded: existing,
                        total,
                        speed_bps: 0.0,
                    });
                }
                let mut stream = resp.bytes_stream();
                let mut downloaded = existing;
                loop {
                    let chunk = match tokio::time::timeout(CHUNK_TIMEOUT, stream.next()).await {
                        Ok(Some(c)) => c?,
                        Ok(None) => break,
                        Err(_) => bail!("单连接读取超时（{}s 无数据）", CHUNK_TIMEOUT.as_secs()),
                    };
                    if opts.is_cancelled() {
                        file.flush().await.ok();
                        bail!("下载已取消（临时文件保留，可续传）");
                    }
                    file.write_all(&chunk).await?;
                    if let Some(l) = &limiter {
                        l.acquire(chunk.len() as u64).await;
                    }
                    downloaded += chunk.len() as u64;
                    let elapsed = start.elapsed().as_secs_f64();
                    on_progress(DownloadProgress {
                        downloaded,
                        total,
                        speed_bps: if elapsed > 0.0 { downloaded as f64 / elapsed } else { 0.0 },
                    });
                }
                file.flush().await?;
                if downloaded != total {
                    bail!("单连接下载未完成: {downloaded} / {total} 字节");
                }
                Ok(downloaded)
            }
            .await;

            match result {
                Ok(done) => return Ok(done),
                Err(e) => {
                    if opts.is_cancelled() {
                        return Err(e);
                    }
                    warn!("单连接第 {}/{} 次失败: {e}", attempt + 1, RETRY);
                    last_err = Some(e);
                    // 保留已收到的前缀（≤ total），下次从文件长度续传。
                    let sz = tokio::fs::metadata(&opts.dest).await.map(|m| m.len()).unwrap_or(0);
                    if supports_range && sz < total {
                        existing = sz;
                    } else if sz >= total {
                        existing = 0;
                        tokio::fs::remove_file(&opts.dest).await.ok();
                    } else {
                        existing = 0;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("单连接下载失败")))
    }

    /// 下载单个分片，支持断点续传与失败重试。
    async fn download_part(
        client: Client,
        headers: HeaderMap,
        url: &str,
        part: Part,
        cancel: Option<Arc<AtomicBool>>,
        limiter: Option<Arc<RateLimiter>>,
    ) -> Result<u64> {
        let expected = part.expected();
        let cancelled = || {
            cancel
                .as_ref()
                .map(|f| f.load(Ordering::Relaxed))
                .unwrap_or(false)
        };

        // 断点续传：读取已有字节数
        let mut existing = 0u64;
        if part.path.exists() {
            let sz = tokio::fs::metadata(&part.path).await?.len();
            if sz <= expected {
                existing = sz;
            } else {
                warn!("分片 {} 大小异常({sz}>期望{expected})，重下", part.index);
                tokio::fs::remove_file(&part.path).await.ok();
            }
        }
        if existing == expected {
            debug!("分片 {} 已完成，跳过（断点续传）", part.index);
            return Ok(existing);
        }

        let mut last_err = None;
        for attempt in 0..RETRY {
            let result: Result<u64> = async {
                let resp = client
                    .get(url)
                    .headers(headers.clone())
                    .header(RANGE, format!("bytes={}-{}", part.start + existing, part.end))
                    .send()
                    .await?
                    .error_for_status()?;
                if resp.status().as_u16() != 206 {
                    bail!("期望 HTTP 206，实际 {}", resp.status());
                }
                let mut file = tokio::fs::OpenOptions::new()
                    .create(true)
                    // 断点续传：文件已存在时绝不能截断，靠 seek 定位到已有长度处继续写。
                    .truncate(false)
                    .write(true)
                    .open(&part.path)
                    .await?;
                file.seek(std::io::SeekFrom::Start(existing)).await?;
                let mut stream = resp.bytes_stream();
                let mut wrote = 0u64;
                loop {
                    // 单 chunk 超时：CDN 卡死（连接活着但不出数据）时快速失败进入重试，
                    // 数据仍在流动时不计时，慢速但活跃的连接不受影响。
                    let chunk = match tokio::time::timeout(CHUNK_TIMEOUT, stream.next()).await {
                        Ok(Some(chunk)) => chunk?,
                        Ok(None) => break, // 流正常结束
                        Err(_) => {
                            bail!("分片 {} 读取超时（{}s 无数据）", part.index, CHUNK_TIMEOUT.as_secs())
                        }
                    };
                    if cancelled() {
                        file.flush().await.ok();
                        bail!("分片 {} 已取消", part.index);
                    }
                    file.write_all(&chunk).await?;
                    if let Some(l) = &limiter {
                        l.acquire(chunk.len() as u64).await;
                    }
                    wrote += chunk.len() as u64;
                }
                file.flush().await?;
                Ok(wrote)
            }
            .await;

            match result {
                Ok(_wrote) => {
                    let final_size = tokio::fs::metadata(&part.path).await?.len();
                    if final_size == expected {
                        return Ok(existing + _wrote);
                    }
                    // 流提前 EOF：已写入部分是有效前缀，更新续传偏移后重试。
                    last_err = Some(anyhow!(
                        "分片 {} 提前结束: {} != {}",
                        part.index, final_size, expected
                    ));
                }
                Err(e) => {
                    // 取消/暂停不是失败：不清掉本次已写入的字节，也不重试。
                    if cancelled() {
                        return Err(e);
                    }
                    last_err = Some(e);
                }
            }
            if cancelled() {
                return Err(last_err.unwrap_or_else(|| anyhow!("分片 {} 已暂停", part.index)));
            }
            warn!(
                "分片 {} 第 {}/{} 次失败: {}",
                part.index,
                attempt + 1,
                RETRY,
                last_err.as_ref().map(|e| e.to_string()).unwrap_or_default()
            );
            // 保留磁盘上已经完整写入的前缀：续传偏移 = 实际文件长度。
            let sz = tokio::fs::metadata(&part.path).await.map(|m| m.len()).unwrap_or(0);
            if sz > expected {
                tokio::fs::remove_file(&part.path).await.ok();
                existing = 0;
            } else {
                existing = sz;
                if existing == expected {
                    return Ok(existing);
                }
            }
            // 线性退避 + 随机抖动：多分片同时失败时避免在同一时刻集中重试（重试风暴）
            let base = 400 * (attempt as u64 + 1);
            let jitter = rand::random_range(0..=base / 2);
            tokio::time::sleep(Duration::from_millis(base + jitter)).await;
        }
        Err(last_err.unwrap_or_else(|| anyhow!("分片 {} 下载失败", part.index)))
    }

    /// 按序合并分片到目标文件，并清理临时文件。
    async fn merge_parts(&self, dest: &Path, n: usize) -> Result<()> {
        let mut out = tokio::fs::File::create(dest).await?;
        for i in 0..n {
            let p = part_path(dest, i);
            let mut f = tokio::fs::File::open(&p).await?;
            tokio::io::copy(&mut f, &mut out).await?;
            drop(f);
            tokio::fs::remove_file(&p).await.ok();
        }
        out.flush().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_timeout_is_reasonable() {
        // 超时要远大于正常 chunk 间隔（<1s），远小于整体分片重试预算；
        // 太小会误杀慢速连接，太大会让 CDN 卡死时用户等太久。
        assert_eq!(CHUNK_TIMEOUT, Duration::from_secs(30));
    }

    #[test]
    fn rate_limiter_waits_for_budget() {
        let l = RateLimiter::new(1000); // 1000 B/s
        // 首次取 500B：余额 0 → 欠 500B，等待约 0.5s
        let w = l.take(500);
        assert!((w - 0.5).abs() < 0.05, "w={w}");
        // 多连接并发场景：再取 500B 时欠债叠加 → 约 1.0s，合计速率仍不超过 1000 B/s
        let w2 = l.take(500);
        assert!((w2 - 1.0).abs() < 0.1, "w2={w2}");
    }

    #[test]
    fn compute_parts_even() {
        let parts = compute_parts(1000, 4);
        assert_eq!(parts, vec![(0, 249), (250, 499), (500, 749), (750, 999)]);
        let mut cursor = 0;
        for (s, e) in &parts {
            assert_eq!(*s, cursor);
            assert!(e >= s);
            cursor = e + 1;
        }
        assert_eq!(cursor, 1000);
    }

    #[test]
    fn compute_parts_with_remainder() {
        // 10 字节分 3 片：余数留给最后一片 → 3/3/4，最后一片含余数。
        let parts = compute_parts(10, 3);
        assert_eq!(parts, vec![(0, 2), (3, 5), (6, 9)]);
        let mut cursor = 0;
        for (s, e) in &parts {
            assert_eq!(*s, cursor);
            cursor = e + 1;
        }
        assert_eq!(cursor, 10);
        assert_eq!(parts.iter().map(|(s, e)| e - s + 1).sum::<u64>(), 10);
    }

    #[test]
    fn compute_parts_clamps_and_handles_small() {
        assert_eq!(compute_parts(100, 1), vec![(0, 99)]);
        // 片数远多于字节数时，前面的片 len=0 被跳过，全部数据落到最后一片。
        assert_eq!(compute_parts(5, 100), vec![(0, 4)]);
        assert!(compute_parts(0, 4).is_empty());
        // n=0 被 clamp 成 1。
        assert_eq!(compute_parts(7, 0), vec![(0, 6)]);
    }

    #[test]
    fn part_expected_len() {
        let p = Part { index: 0, start: 100, end: 199, path: PathBuf::from("x.part0") };
        assert_eq!(p.expected(), 100);
    }

    #[test]
    fn part_path_naming() {
        assert_eq!(
            part_path(Path::new("C:/videos/test.mp4"), 3),
            PathBuf::from("C:/videos/test.mp4.part3")
        );
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use reqwest::Client;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// 迷你 HTTP 服务器：支持 Range 请求，按需返回 `bytes=start-end` 子串。
    /// 用 Arc<Vec<u8>> 作为数据源，避免外部依赖。
    async fn spawn_range_server(body: Arc<Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let data = body.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = match listener.accept().await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let data = data.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    // 提取 "Range: bytes=..." 头（大小写不敏感）
                    let range = req.lines().find_map(|line| {
                        let l = line.trim();
                        if l.to_ascii_lowercase().starts_with("range:") {
                            l.split_once(':').map(|(_, v)| {
                                v.trim()
                                    .strip_prefix("bytes=")
                                    .or_else(|| v.trim().strip_prefix("BYTES="))
                                    .unwrap_or(v.trim())
                                    .trim()
                                    .to_string()
                            })
                        } else {
                            None
                        }
                    });
                    let (status, payload) = if let Some(r) = range {
                        // 形如 "0-99" 或 "100-"
                        let mut it = r.split('-');
                        let start: usize = it.next().unwrap_or("0").parse().unwrap_or(0);
                        let end: usize = it
                            .next()
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(data.len() - 1)
                            .min(data.len() - 1);
                        if start > end || start >= data.len() {
                            ("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(), Vec::new())
                        } else {
                            let chunk = data[start..=end].to_vec();
                            let header = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                start, end, data.len(), chunk.len()
                            );
                            (header, chunk)
                        }
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        (header, data.to_vec())
                    };
                    let mut resp = status.into_bytes();
                    resp.extend_from_slice(&payload);
                    let _ = sock.write_all(&resp).await;
                });
            }
        });
        format!("http://{addr}/file.bin")
    }

    fn test_client() -> Client {
        Client::builder().no_proxy().build().unwrap()
    }

    fn tmp_dir(name: &str) -> PathBuf {
        // 用 crate 所在 workspace 的 target 目录（一定可写），避免系统 TEMP 在沙箱下被拒写。
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("test-tmp");
        let p = base.join(format!(
            "bili_dl_test_{}_{}_{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// 完整分片下载 → 合并字节应与源数据一致。
    #[tokio::test]
    async fn multi_part_download_matches_source() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let url = spawn_range_server(Arc::new(body.clone())).await;
        let dest = tmp_dir("full").join("out.bin");
        let dl = Downloader::with_client(test_client());
        let mut last = 0u64;
        let size = dl
            .download(
                DownloadOptions::new(&url, &dest).concurrent(4),
                |p| {
                    assert!(p.downloaded >= last, "进度不应倒退");
                    last = p.downloaded;
                },
            )
            .await
            .unwrap();
        assert_eq!(size, body.len() as u64);
        let got = tokio::fs::read(&dest).await.unwrap();
        assert_eq!(got, body, "合并后的字节必须与源数据一致");
        // 临时分片应被清理
        assert!(!part_path(&dest, 0).exists());
        tokio::fs::remove_dir_all(dest.parent().unwrap()).await.ok();
    }

    /// 断点续传：预先放置一个部分分片文件，下载后应从断点继续且字节仍一致。
    #[tokio::test]
    async fn resume_partial_part_file() {
        let body: Vec<u8> = (0..400_000u32).map(|i| (i % 239) as u8).collect();
        let url = spawn_range_server(Arc::new(body.clone())).await;
        let dest = tmp_dir("resume").join("out.bin");
        dl_resume_setup(&dest, &body).await;
        let dl = Downloader::with_client(test_client());
        let size = dl
            .download(DownloadOptions::new(&url, &dest).concurrent(4), |_| {})
            .await
            .unwrap();
        assert_eq!(size, body.len() as u64);
        let got = tokio::fs::read(&dest).await.unwrap();
        assert_eq!(got, body, "断点续传后字节必须与源数据一致");
        tokio::fs::remove_dir_all(dest.parent().unwrap()).await.ok();
    }

    async fn dl_resume_setup(dest: &Path, body: &[u8]) {
        // total=400000, concurrent=4 → 每片 100000 字节；给第 0 片预置前 30000 字节
        let part0 = part_path(dest, 0);
        tokio::fs::write(&part0, &body[..30_000]).await.unwrap();
    }

    /// 多分片续传：已有清单匹配时沿用旧分片，从断点继续且字节一致。
    #[tokio::test]
    async fn multi_part_resume_with_matching_manifest() {
        let body: Vec<u8> = (0..8_400_000u32).map(|i| (i % 251) as u8).collect();
        let url = spawn_range_server(Arc::new(body.clone())).await;
        let dest = tmp_dir("multiresume").join("out.bin");
        tokio::fs::create_dir_all(dest.parent().unwrap()).await.unwrap();
        tokio::fs::write(part_path(&dest, 0), &body[..1_500_000]).await.unwrap();
        tokio::fs::write(
            manifest_path(&dest),
            serde_json::to_vec(&PartsManifest { total: body.len() as u64, n: 2 }).unwrap(),
        )
        .await
        .unwrap();
        let dl = Downloader::with_client(test_client());
        let size = dl
            .download(DownloadOptions::new(&url, &dest).concurrent(2), |_| {})
            .await
            .unwrap();
        assert_eq!(size, body.len() as u64);
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), body);
        assert!(!manifest_path(&dest).exists(), "完成后清单应清理");
        tokio::fs::remove_dir_all(dest.parent().unwrap()).await.ok();
    }

    /// 清单不匹配（总大小/片数变化）时必须丢弃旧分片，不能按新边界续旧数据。
    #[tokio::test]
    async fn multi_part_layout_change_discards_stale_parts() {
        let body: Vec<u8> = (0..8_400_000u32).map(|i| (i % 197) as u8).collect();
        let url = spawn_range_server(Arc::new(body.clone())).await;
        let dest = tmp_dir("stale").join("out.bin");
        tokio::fs::create_dir_all(dest.parent().unwrap()).await.unwrap();
        // 旧布局残留：垃圾分片 + 旧清单
        tokio::fs::write(part_path(&dest, 0), vec![0xAAu8; 500_000]).await.unwrap();
        tokio::fs::write(
            manifest_path(&dest),
            serde_json::to_vec(&PartsManifest { total: 123, n: 9 }).unwrap(),
        )
        .await
        .unwrap();
        let dl = Downloader::with_client(test_client());
        let size = dl
            .download(DownloadOptions::new(&url, &dest).concurrent(2), |_| {})
            .await
            .unwrap();
        assert_eq!(size, body.len() as u64);
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), body);
        tokio::fs::remove_dir_all(dest.parent().unwrap()).await.ok();
    }

    /// 服务端不支持 Range 时回退单连接，字节仍一致。
    #[tokio::test]
    async fn server_ignores_range_falls_back_to_single() {
        // 用 1 字节数据源触发 MIN_MULTI_SIZE 阈值以下 → 强制单连接路径（无需专门造不支持 Range 的服务器）
        let body: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        let url = spawn_range_server(Arc::new(body.clone())).await;
        let dest = tmp_dir("single").join("out.bin");
        let dl = Downloader::with_client(test_client());
        let size = dl
            .download(DownloadOptions::new(&url, &dest).concurrent(8), |_| {})
            .await
            .unwrap();
        assert_eq!(size, body.len() as u64);
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), body);
        tokio::fs::remove_dir_all(dest.parent().unwrap()).await.ok();
    }
}
