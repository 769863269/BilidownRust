// GUI 下载管理（G1）：复用 bili-task 任务队列 + downloader 传输链路
//
// 与 bili-cli 的 download_item_to 同构：
// playurl → select_video/best_audio → 真实画质渲染命名 → 探测可达 CDN →
// 下载音视频裸流 → ffmpeg 合成 → 附加内容 → 写下载记录。
// 进度经 Reporter 聚合，由 main.rs 的轮询循环以 `dl-snap` 事件推给前端。
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bili_api::BiliClient;
use bili_core::naming::NamingContext;
use bili_core::{Config, DownloadKind};
use bili_store::{DownloadedRecord, History};
use bili_task::{Progress, Reporter, Stage, TaskQueue, TaskSpec, TaskState};
use downloader::{container_for_codec, DownloadOptions, Downloader, MuxEvent, Muxer};
use serde::{Deserialize, Serialize};

use crate::logging;

macro_rules! log_warn {
    ($($arg:tt)*) => {
        logging::warn(&format!($($arg)*))
    };
}

const REFERER: &str = "https://www.bilibili.com/";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// 输出根目录：配置里的 output_dir，缺省为 exe 旁 Downloads（便携策略）
pub fn out_root() -> PathBuf {
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    if !cfg.output_dir.is_empty() {
        return PathBuf::from(&cfg.output_dir);
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    exe_dir.join("Downloads")
}

/// 按 DownloadKind 给出默认 stem 模板（与 CLI default_stem_template 一致）
pub fn default_stem_template(kind: DownloadKind) -> &'static str {
    match kind {
        DownloadKind::Single => "%title%",
        DownloadKind::MultiPart => "%title%_P%index:00%_%part%",
        DownloadKind::Collection => "%season%_E%index:00%_%title%",
    }
}

/// 合集 / 分P 批量下载时的自动归档文件夹名。
///
/// 仅当用户没有配置自定义文件夹模板（`folder_template` 为空，即默认「直接放到保存目录」）时生效：
/// 以合集名 / 视频标题作为一级文件夹，避免一次下载几十集时文件散落在保存目录根下。
/// 用户自定义了文件夹模板时按用户模板走，不叠加第二层。
pub fn group_folder_name(folder_template: &str, group_kind: &str, group_title: &str, vtype: &str) -> Option<String> {
    if !folder_template.trim().is_empty() {
        return None;
    }
    let is_group = match group_kind {
        "collection" | "multipart" => true,
        // 旧版 tasks.json 没有 group_kind：用展示用的类型标签兜底
        "" => vtype == "合集" || vtype == "分P",
        _ => false,
    };
    if !is_group || group_title.trim().is_empty() {
        return None;
    }
    let name = bili_core::naming::sanitize(group_title.trim());
    if name.trim().is_empty() {
        None
    } else {
        Some(name)
    }
}

/// GUI 提交的下载任务描述（前端只传轻量参数，此处组装完整上下文）
///
/// 该结构会原样持久化到 tasks.json（见 [`DownloadManager`]），
/// 因此除运行时共享单元 `cid_cell` 外都必须可序列化。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuiJob {
    pub bvid: String,
    pub cid: u64,
    /// 合集条目解析时拿不到 cid（为 0），下载阶段补拉后回写到这个共享单元，
    /// 让任务列表的「CID」字段在运行中更新为真实值。
    #[serde(skip)]
    pub cid_cell: Arc<Mutex<u64>>,
    /// 下载类型标签（单视频/分 P/合集），仅用于任务列表展示
    pub kind_label: String,
    pub ctx: NamingContext,
    pub template: String,
    pub folder: String,
    pub base_dir: PathBuf,
    pub prefer_qn: i64,
    pub prefer_codec: String,
    /// 偏好音质 qn（0 = 自动取最高码率）。旧版 tasks.json 没有该字段，按默认 0 读。
    #[serde(default)]
    pub prefer_audio_qn: i64,
    pub on_conflict: String,
    pub cover_url: String,
    /// 同组任务标识（合集 `season:<id>` / 分P `multipart:<bvid>`；单视频为 None）。
    /// 旧版 tasks.json 没有这些字段，按默认值读。
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub group_title: String,
    #[serde(default)]
    pub group_kind: String,
}

/// 推给前端的任务快照 DTO
#[derive(Debug, Clone, Serialize)]
pub struct TaskDto {
    pub id: u64,
    pub title: String,
    pub bvid: String,
    pub cid: u64,
    pub kind: String,
    pub prefer_qn: i64,
    pub prefer_codec: String,
    pub added_at: String,
    pub dest: String,
    pub state: String,
    pub error: Option<String>,
    pub stage: String,
    pub downloaded: u64,
    pub total: u64,
    pub speed_bps: u64,
    pub fraction: f64,
    /// 混流阶段进度（0.0..=1.0）；仅 stage == "muxing"（或刚结束）时有意义。
    pub mux_fraction: f64,
    /// 同组任务标识（合集 / 分P 任务用于合并卡片展示；单视频为 None）。
    pub group_id: Option<String>,
    pub group_title: String,
    pub group_kind: String,
    /// 封面地址（任务页分组卡片展示用）。
    pub cover_url: String,
}

/// 提交时记录的任务元信息（队列本身只有状态/进度，不含业务字段）
#[derive(Debug, Clone)]
struct TaskMeta {
    title: String,
    added_at: String,
    job: GuiJob,
}

/// 落盘的未完成任务记录。
///
/// 只持久化非终态任务（Queued/Running/Paused/Failed）；Done/Cancelled 由
/// 「已下载」历史与磁盘文件承载。`state` 取值：`queued`（上次在下载/排队，
/// 重启后自动继续）、`paused`、`failed`。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedTask {
    job: GuiJob,
    title: String,
    added_at: String,
    state: String,
    error: Option<String>,
    dest: String,
    cid: u64,
    downloaded: u64,
    total: u64,
}

/// 任务列表文件名（与 config.json / history.jsonl 同目录）。
const TASKS_FILE: &str = "tasks.json";

fn tasks_path() -> PathBuf {
    History::default_path().with_file_name(TASKS_FILE)
}

/// 持久化节流状态：状态/元信息变化立即落盘；纯进度变化最多每 3 秒一次。
#[derive(Debug, Clone)]
struct PersistTracker {
    state_sig: String,
    data_sig: String,
    last_write: Instant,
}

impl Default for PersistTracker {
    fn default() -> Self {
        Self { state_sig: String::new(), data_sig: String::new(), last_write: Instant::now() }
    }
}

/// 下载管理器：包装 TaskQueue，记录 id → 标题映射
pub struct DownloadManager {
    queue: TaskQueue,
    meta: Mutex<std::collections::HashMap<u64, TaskMeta>>,
    /// 落盘互斥：命令线程与事件推送线程可能同时触发持久化。
    persist_lock: Mutex<()>,
    tracker: Mutex<PersistTracker>,
    /// 任务列表持久化路径（测试可指向临时文件）。
    tasks_file: PathBuf,
}

impl DownloadManager {
    pub fn new() -> Self {
        Self::with_tasks_file(tasks_path())
    }

    fn with_tasks_file(tasks_file: PathBuf) -> Self {
        // 同时运行的任务数上限取自设置（1..=8，默认 2；太高容易触发 B 站风控），
        // 修改后由 `set_queue_concurrency` 即时调整。
        let queue_concurrency = Config::load_robust()
            .map(|(c, _)| c.queue_concurrency.clamp(1, 8))
            .unwrap_or(2);
        Self {
            queue: TaskQueue::new(queue_concurrency),
            meta: Mutex::new(std::collections::HashMap::new()),
            persist_lock: Mutex::new(()),
            tracker: Mutex::new(PersistTracker::default()),
            tasks_file,
        }
    }

    /// 动态调整同时运行的任务数上限（设置页「同时下载的任务数」即时生效）。
    pub fn set_queue_concurrency(&self, n: usize) {
        self.queue.set_concurrency(n);
    }

    /// 提交任务；返回任务 id
    pub fn submit(&self, job: GuiJob, title: String) -> anyhow::Result<u64> {
        logging::info(&format!(
            "提交下载任务: bvid={} title={} prefer_qn={} prefer_codec={}",
            job.bvid, title, job.prefer_qn, job.prefer_codec
        ));
        let meta = TaskMeta {
            title: title.clone(),
            added_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            job: job.clone(),
        };
        let spec = TaskSpec::new(title.clone(), PathBuf::from("."));
        let id = self.queue.submit(spec, move |reporter, cancel| {
            let job = job.clone();
            async move { run_task(job, reporter, cancel).await }
        });
        self.meta.lock().unwrap().insert(id, meta);
        self.persist_now();
        Ok(id)
    }

    /// 启动时恢复上次未完成任务（须在 tokio 运行时上下文中调用）。
    ///
    /// 语义：上次退出时 Queued/Running 的任务自动重新排队续传（引擎按 `.partN` 断点续传）；
    /// Paused 保持暂停；Failed 保持失败（等用户重试）。损坏的 tasks.json 只告警不崩溃。
    pub fn load_persisted(&self) {
        let path = self.tasks_file.clone();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => return, // 首次启动 / 文件不存在
        };
        let text = text.trim_start_matches('\u{feff}');
        if text.trim().is_empty() {
            return;
        }
        let records: Vec<PersistedTask> = match serde_json::from_str(text) {
            Ok(r) => r,
            Err(e) => {
                log_warn!("⚠️ 任务列表解析失败（已忽略 {}）: {e}", path.display());
                return;
            }
        };
        for rec in records {
            let mut job = rec.job;
            job.cid = rec.cid;
            job.cid_cell = Arc::new(Mutex::new(rec.cid));
            let state = match rec.state.as_str() {
                "paused" => TaskState::Paused,
                "failed" => TaskState::Failed(
                    rec.error.clone().unwrap_or_else(|| "上次运行失败".to_string()),
                ),
                _ => TaskState::Queued,
            };
            let progress = Progress {
                downloaded: rec.downloaded,
                total: rec.total,
                speed_bps: 0.0,
                stage: match state {
                    TaskState::Queued => Stage::Queued,
                    _ => Stage::Transfer,
                },
                mux_fraction: 0.0,
            };
            let meta = TaskMeta {
                title: rec.title.clone(),
                added_at: rec.added_at.clone(),
                job: job.clone(),
            };
            let spec = TaskSpec::new(rec.title.clone(), PathBuf::from(&rec.dest));
            let id = self.queue.restore_task(spec, state, progress, move |reporter, cancel| {
                let job = job.clone();
                async move { run_task(job, reporter, cancel).await }
            });
            self.meta.lock().unwrap().insert(id, meta);
        }
        self.persist_now();
    }

    /// 立即把当前未完成任务写入 tasks.json（原子替换）。
    pub fn persist_now(&self) {
        let _guard = match self.persist_lock.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let mut out: Vec<PersistedTask> = Vec::new();
        {
            let snaps = self.queue.snapshot();
            let meta = self.meta.lock().unwrap();
            for t in snaps {
                let (state, error) = match &t.state {
                    TaskState::Queued | TaskState::Running => ("queued", None),
                    TaskState::Paused => ("paused", None),
                    TaskState::Failed(e) => ("failed", Some(e.clone())),
                    // 终态不进任务列表文件：完成看「已下载」，取消/移除即清掉分片
                    TaskState::Done | TaskState::Cancelled => continue,
                };
                let Some(m) = meta.get(&t.id) else { continue };
                let cid = *m.job.cid_cell.lock().unwrap();
                let mut job = m.job.clone();
                job.cid = cid;
                out.push(PersistedTask {
                    job,
                    title: m.title.clone(),
                    added_at: m.added_at.clone(),
                    state: state.to_string(),
                    error,
                    dest: t.dest.to_string_lossy().into_owned(),
                    cid,
                    downloaded: t.progress.downloaded,
                    total: t.progress.total,
                });
            }
        }
        let json = serde_json::to_string_pretty(&out).unwrap_or_else(|_| "[]".to_string());
        if let Some(parent) = self.tasks_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = self.tasks_file.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, json.as_bytes())
            .and_then(|_| std::fs::rename(&tmp, &self.tasks_file))
        {
            log_warn!("⚠️ 任务列表持久化失败（{}）: {e}", self.tasks_file.display());
        }
    }

    /// 快照变化时的节流持久化：状态/元信息变化立即写盘；纯进度变化每 3 秒至多一次。
    fn maybe_persist(&self, snaps: &[TaskDto]) {
        let mut state_sig = String::new();
        let mut data_sig = String::new();
        for s in snaps {
            state_sig.push_str(&format!(
                "{}|{}|{}|{}|{};",
                s.id, s.state, s.error.clone().unwrap_or_default(), s.dest, s.cid
            ));
            data_sig.push_str(&format!("{}|{}|{};", s.downloaded, s.total, s.mux_fraction));
        }
        let tr = match self.tracker.lock() {
            Ok(t) => t,
            Err(_) => return,
        };
        if state_sig == tr.state_sig {
            if data_sig == tr.data_sig || tr.last_write.elapsed() < Duration::from_secs(3) {
                return;
            }
        }
        drop(tr);
        self.persist_now();
        if let Ok(mut tr) = self.tracker.lock() {
            tr.state_sig = state_sig;
            tr.data_sig = data_sig;
            tr.last_write = Instant::now();
        }
    }

    /// 批量执行同一命令（任务分组卡片的「暂停/继续/取消/重试全部」）。
    ///
    /// 返回 `(成功数, 未生效数)`；只持久化一次，避免上百条任务逐条写盘。
    /// `resume` / `retry` 内部会启动异步下载任务，须在 tokio 运行时上下文中调用（async 命令）。
    pub fn batch(&self, ids: &[u64], op: &str) -> (usize, usize) {
        let mut ok = 0usize;
        let mut fail = 0usize;
        for &id in ids {
            let done = match op {
                "pause" => self.queue.pause(id),
                "resume" => self.queue.resume(id),
                "cancel" => self.queue.cancel(id),
                "retry" => self.queue.retry(id),
                "remove" => {
                    let removed = self.queue.remove(id);
                    if removed {
                        self.meta.lock().unwrap().remove(&id);
                    }
                    removed
                }
                _ => false,
            };
            if done {
                ok += 1;
            } else {
                fail += 1;
            }
        }
        if ok > 0 {
            self.persist_now();
        }
        (ok, fail)
    }

    /// 未完成任务数：`(正在下载或排队的数量, 已暂停的数量)`。
    pub fn unfinished_counts(&self) -> (usize, usize) {
        let snaps = self.queue.snapshot();
        let active = snaps
            .iter()
            .filter(|t| matches!(t.state, TaskState::Queued | TaskState::Running))
            .count();
        let paused = snaps.iter().filter(|t| matches!(t.state, TaskState::Paused)).count();
        (active, paused)
    }
}

impl DownloadManager {
    pub fn snapshot(&self) -> Vec<TaskDto> {
        self.queue
            .snapshot()
            .into_iter()
            .map(|t| {
                let m = self.meta.lock().unwrap().get(&t.id).cloned();
                let title = m
                    .as_ref()
                    .map(|m| m.title.clone())
                    .unwrap_or_else(|| t.title.clone());
                let (state, error) = match &t.state {
                    TaskState::Queued => ("queued", None),
                    TaskState::Running => ("running", None),
                    TaskState::Paused => ("paused", None),
                    TaskState::Done => ("done", None),
                    TaskState::Cancelled => ("cancelled", None),
                    TaskState::Failed(e) => ("failed", Some(e.clone())),
                };
                TaskDto {
                    id: t.id,
                    title,
                    bvid: m.as_ref().map(|m| m.job.bvid.clone()).unwrap_or_default(),
                    cid: m.as_ref().map(|m| *m.job.cid_cell.lock().unwrap()).unwrap_or(0),
                    kind: m.as_ref().map(|m| m.job.kind_label.clone()).unwrap_or_default(),
                    prefer_qn: m.as_ref().map(|m| m.job.prefer_qn).unwrap_or(0),
                    prefer_codec: m.as_ref().map(|m| m.job.prefer_codec.clone()).unwrap_or_default(),
                    added_at: m.as_ref().map(|m| m.added_at.clone()).unwrap_or_default(),
                    dest: t.dest.to_string_lossy().into_owned(),
                    state: state.to_string(),
                    error,
                    stage: t.progress.stage.code().to_string(),
                    downloaded: t.progress.downloaded,
                    total: t.progress.total,
                    speed_bps: t.progress.speed_bps as u64,
                    fraction: t.progress.fraction() as f64,
                    mux_fraction: t.progress.mux_fraction as f64,
                    group_id: m.as_ref().and_then(|m| m.job.group_id.clone()),
                    group_title: m.as_ref().map(|m| m.job.group_title.clone()).unwrap_or_default(),
                    group_kind: m.as_ref().map(|m| m.job.group_kind.clone()).unwrap_or_default(),
                    cover_url: m.as_ref().map(|m| m.job.cover_url.clone()).unwrap_or_default(),
                }
            })
            .collect()
    }

    pub fn cancel(&self, id: u64) -> bool {
        let ok = self.queue.cancel(id);
        if ok {
            self.persist_now();
        }
        ok
    }

    pub fn pause(&self, id: u64) -> bool {
        let ok = self.queue.pause(id);
        if ok {
            self.persist_now();
        }
        ok
    }

    pub fn resume(&self, id: u64) -> bool {
        let ok = self.queue.resume(id);
        if ok {
            self.persist_now();
        }
        ok
    }

    pub fn retry(&self, id: u64) -> bool {
        let ok = self.queue.retry(id);
        if ok {
            self.persist_now();
        }
        ok
    }

    /// 移除一条终态任务记录。
    pub fn remove(&self, id: u64) -> bool {
        if self.queue.remove(id) {
            self.meta.lock().unwrap().remove(&id);
            self.persist_now();
            true
        } else {
            false
        }
    }

    /// 等待任意任务状态/进度变化（事件驱动推送用）。
    ///
    /// 透传 `TaskQueue::changed()`：Reporter 上报进度、状态迁移、
    /// 提交/取消等都会唤醒等待者。与 500ms 心跳配合使用。
    pub async fn changed(&self) {
        self.queue.changed().await;
    }
}

/// 进度推送循环（事件驱动 + 心跳兜底）。
///
/// 旧实现是纯定时器（活跃 300ms / 空闲 2s 轮询），有两大缺陷：
/// 1. 任务完成的瞬间 `has_active` 变 false，终态快照最迟 2s 后才推到前端 ——
///    用户看到进度条停住不动，切走再切回（watch(tab) 立即拉取）才发现已完成；
/// 2. 300ms 定时采样可能跳过中间进度。
///
/// 新实现：`select!` 等待队列的 `changed()` 通知（进度上报 200ms 一次、
/// 状态迁移、提交/取消都会触发）+ 500ms 心跳兜底（防 notify_waiters
/// 与等待竞争造成的漏唤醒），快照与上次相同则不推送（省 IPC）。
/// 终态收尾由队列的 emit 触发通知，必然在毫秒级送达。
pub async fn poll_loop<E>(mgr: Arc<DownloadManager>, mut emit: E)
where
    E: FnMut(Vec<TaskDto>) + Send + 'static,
{
    let mut last: Option<Vec<u8>> = None;
    loop {
        let snap = mgr.snapshot();
        let encoded = serde_json::to_vec(&snap).unwrap_or_default();
        if last.as_deref() != Some(encoded.as_slice()) {
            mgr.maybe_persist(&snap);
            emit(snap);
            last = Some(encoded);
        }
        tokio::select! {
            () = mgr.changed() => {}
            () = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
        }
    }
}

/// 重名处理：返回一个当前不存在的路径（与 CLI resolve_conflict 一致）
fn resolve_conflict(dir: &Path, stem: &str, ext: &str, on_conflict: &str) -> PathBuf {
    let direct = dir.join(format!("{stem}.{ext}"));
    if on_conflict == "overwrite" || !direct.exists() {
        return direct;
    }
    let now = chrono::Local::now();
    for cand in bili_core::naming::dedup_candidates(stem, now, 64)
        .into_iter()
        .skip(1)
    {
        let p = dir.join(format!("{cand}.{ext}"));
        if !p.exists() {
            return p;
        }
    }
    direct
}

/// 按顺序探测候选 URL，返回第一个可用者的 `(url, 总字节数)`
///
/// B 站 playurl 给出 1 个主 URL + 若干备用（不同 CDN 机房），
/// 某些机房对特定视频稳定 403，必须能换源（与 CLI pick_reachable 一致）
async fn pick_reachable(
    dl: &Downloader,
    stream: &bili_core::StreamInfo,
    dest: &Path,
) -> anyhow::Result<(String, u64)> {
    let candidates = stream.candidates();
    if candidates.is_empty() {
        anyhow::bail!("没有可用的流地址");
    }
    let mut last_err = None;
    for url in candidates {
        let opts = DownloadOptions::new(&url, dest).referer(REFERER).user_agent(UA);
        match dl.probe_url(&opts).await {
            Ok((total, _)) => return Ok((url, total)),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("所有候选源都不可用")))
}

/// 任务内的命名方案：名字必须等 playurl 回来才定（真实画质渲染），
/// 与 CLI NameStyle 一致
#[derive(Clone)]
struct NameStyle {
    template: String,
    folder: String,
    base_dir: PathBuf,
    ctx: NamingContext,
}

impl NameStyle {
    fn render(&self, vqn: &str, aqn: &str) -> (PathBuf, String) {
        let now = chrono::Local::now();
        let mut ctx = self.ctx.clone();
        ctx.vqn = vqn.to_string();
        ctx.aqn = aqn.to_string();
        let mut map = ctx.to_map();
        if let Some(ts) = ctx.pubdate {
            map.insert("__pd_ts".to_string(), ts.to_string());
        }
        let mut dir = self.base_dir.clone();
        if !self.folder.trim().is_empty() {
            for seg in bili_core::naming::render_path(&self.folder, &map, now) {
                dir.push(seg);
            }
        }
        (dir, bili_core::naming::render(&self.template, &map, now))
    }
}

/// 单个 GUI 下载任务：与 CLI download_item_to 同构
///
/// 包装 `run_gui_download`：失败时把原始错误链写入持久日志，
/// 并把优先级语义化后的文案（P1-8 错误分类）返回给任务队列展示。
async fn run_task(
    job: GuiJob,
    reporter: Reporter,
    cancel: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    match run_gui_download(&job, &reporter, cancel).await {
        Ok(()) => Ok(()),
        Err(e) => {
            let raw = format!("{e:#}");
            if raw.contains("取消") || raw.contains("暂停") {
                // 用户主动暂停/取消不是故障，保持原文案
                logging::info(&format!("任务中断（暂停/取消）（{}）: {raw}", job.bvid));
                return Err(anyhow::anyhow!(raw));
            }
            logging::error(&format!("下载任务失败（{}）: {raw}", job.bvid));
            Err(anyhow::anyhow!(bili_core::user_error::classify(&raw)))
        }
    }
}

async fn run_gui_download(
    job: &GuiJob,
    reporter: &Reporter,
    cancel: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let GuiJob {
        bvid,
        cid,
        cid_cell,
        kind_label: _,
        ctx,
        template,
        folder,
        base_dir,
        prefer_qn,
        prefer_codec,
        prefer_audio_qn,
        on_conflict,
        cover_url,
        group_id: _,
        group_title,
        group_kind,
    } = job;

    let mut client = BiliClient::new_with_fingerprint().await?;
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    if cfg.is_logged_in() {
        client.set_cookie(cfg.cookie.clone());
        // 刷新会员状态：与解析一致，决定 playurl 能否拿到 4K/HDR/杜比
        if let Ok(Some(_nav)) = client.get_nav().await {}
    }
    client.ensure_wbi().await?;

    // 合集条目来自 seasons_archives_list 接口，该接口不返回 cid（解析阶段恒为 0），
    // 下载时按 bvid 补拉一次 view 拿到真实 cid（与 CLI 的 cid==0 兜底逻辑一致）。
    let real_cid = if *cid == 0 {
        client.get_video_info(bvid).await?.cid
    } else {
        *cid
    };
    if real_cid == 0 {
        anyhow::bail!("{bvid}: 无法获取视频 cid");
    }
    // 回写真实 cid：任务列表的 CID 字段从「—」变为实际值
    *cid_cell.lock().unwrap() = real_cid;

    // 合集 / 分P：默认配置下自动归到一个以合集名/视频标题命名的子文件夹
    let effective_folder = group_folder_name(folder, group_kind, group_title, &ctx.vtype)
        .unwrap_or_else(|| folder.clone());
    let style = NameStyle {
        template: template.clone(),
        folder: effective_folder,
        base_dir: base_dir.clone(),
        ctx: NamingContext { cid: real_cid, ..ctx.clone() },
    };

    reporter.set_stage(Stage::Queued);
    let play = client.get_playurl(bvid, real_cid).await?;
    let video = play
        .select_video(*prefer_qn, prefer_codec)
        .ok_or_else(|| anyhow::anyhow!("{bvid}: 没有可用的视频流"))?
        .clone();
    let audio = play.select_audio(*prefer_audio_qn).cloned();

    // 名字用实际选中的画质/音质渲染，保证与预览一致
    let vqn = bili_core::VideoQuality::from_qn(video.quality).short_label();
    let aqn = audio
        .as_ref()
        .map(|a| bili_core::AudioQuality::from_qn(a.quality).short_label())
        .unwrap_or("");
    let (out_dir, stem) = style.render(vqn, aqn);
    tokio::fs::create_dir_all(&out_dir).await?;

    let container = container_for_codec(&video.codecs);
    let dest = resolve_conflict(&out_dir, &stem, container.extension(), on_conflict);
    reporter.set_dest(dest.clone());
    reporter.set_stage(Stage::Transfer);

    // 临时文件放输出根目录：中途失败不在归档文件夹留垃圾
    tokio::fs::create_dir_all(base_dir).await?;
    // 临时文件名带真实画质与编码：中途改设置/换画质不会复用另一条流的残留分片
    let codec_tag: String = video
        .codecs
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
        .collect();
    let codec_tag = if codec_tag.is_empty() { "auto".to_string() } else { codec_tag };
    let tmp_video = base_dir.join(format!(
        ".bili-{bvid}-{real_cid}-{}-{codec_tag}-video.m4s",
        video.quality
    ));
    let tmp_audio = base_dir.join(format!(
        ".bili-{bvid}-{real_cid}-{}-audio.m4s",
        audio.as_ref().map(|a| a.quality).unwrap_or(0)
    ));

    let dl = Downloader::new()?;
    let (video_url, v_total) = pick_reachable(&dl, &video, &tmp_video).await?;
    let audio_pick = match &audio {
        Some(a) => pick_reachable(&dl, a, &tmp_audio).await.ok(),
        None => None,
    };
    let a_total = audio_pick.as_ref().map(|(_, t)| *t).unwrap_or(0);
    let grand = v_total + a_total;

    let opts = DownloadOptions::new(&video_url, &tmp_video)
        .referer(REFERER)
        .user_agent(UA)
        .concurrent(cfg.concurrency as usize)
        .cancellable(cancel.clone());
    let rep = reporter.clone();
    let v_size = dl
        .download(opts, move |p| {
            rep.report(p.downloaded, grand, p.speed_bps);
        })
        .await?;
    if cancel.load(Ordering::Relaxed) {
        anyhow::bail!("已取消");
    }

    let a_size = match audio_pick {
        Some((audio_url, _)) => {
            let opts = DownloadOptions::new(&audio_url, &tmp_audio)
                .referer(REFERER)
                .user_agent(UA)
                .concurrent(cfg.concurrency as usize)
                .cancellable(cancel.clone());
            let rep = reporter.clone();
            let base = v_size;
            dl.download(opts, move |p| {
                rep.report(base + p.downloaded, grand, p.speed_bps);
            })
            .await?
        }
        None => 0,
    };
    if cancel.load(Ordering::Relaxed) {
        anyhow::bail!("已取消");
    }

    // 传输结束但混流还要几十秒：切到「混流中」，
    // 否则进度条停在 100% 却迟迟不完成，看起来像卡死
    reporter.set_stage(Stage::Muxing);
    let audio_arg = if a_size > 0 { Some(tmp_audio.as_path()) } else { None };
    let mux_result = async {
        let muxer = Muxer::resolve(Some(Path::new(&cfg.ffmpeg_path)))?;
        let rep = reporter.clone();
        muxer
            .mux(&tmp_video, audio_arg, &dest, move |ev| match ev {
                MuxEvent::Progress { processed_secs, duration_secs } => {
                    if let Some(duration) = duration_secs {
                        if duration > 0.0 {
                            rep.report_mux((processed_secs / duration) as f32);
                        }
                    }
                }
                MuxEvent::Done => rep.report_mux(1.0),
                _ => {}
            })
            .await
    }
    .await;
    if let Err(e) = mux_result {
        // ffmpeg 缺失或混流失败时绝不丢已下载数据（策划 2.8-2）：
        // 裸流改名留在输出目录，任务按成功收尾
        let salvaged_v = out_dir.join(format!("{stem}.video.m4s"));
        let salvaged_a = out_dir.join(format!("{stem}.audio.m4s"));
        tokio::fs::remove_file(&dest).await.ok();
        tokio::fs::rename(&tmp_video, &salvaged_v).await.ok();
        if a_size > 0 {
            tokio::fs::rename(&tmp_audio, &salvaged_a).await.ok();
        }
        anyhow::bail!(
            "混流失败（{e:#}），裸流已保留：{} / {}",
            salvaged_v.display(),
            if a_size > 0 { salvaged_a.display().to_string() } else { "-".into() }
        );
    }
    // 附加导出（原版任务栈里的「无声视频」「音频 MP3」）：在主文件混流成功后
    // 由临时裸流导出；失败只警告，不影响已完成的混流产物。
    if cfg.save_video_only {
        let silent_dest = out_dir.join(format!("{stem}.video.m4s"));
        if let Err(e) = tokio::fs::copy(&tmp_video, &silent_dest).await {
            log_warn!("⚠️ 无声视频导出失败: {e}");
        }
    }
    if cfg.save_audio && a_size > 0 {
        let mp3_dest = out_dir.join(format!("{stem}.mp3"));
        match Muxer::resolve(Some(Path::new(&cfg.ffmpeg_path))) {
            Ok(muxer) => {
                if let Err(e) = muxer.extract_audio(&tmp_audio, &mp3_dest, |_| {}).await {
                    log_warn!("⚠️ MP3 音频导出失败: {e:#}");
                }
            }
            Err(e) => log_warn!("⚠️ MP3 音频导出失败（缺少 ffmpeg）: {e:#}"),
        }
    }
    tokio::fs::remove_file(&tmp_video).await.ok();
    tokio::fs::remove_file(&tmp_audio).await.ok();

    // 附加内容（封面/NFO/弹幕/字幕），与 CLI save_sidecar 一致；单项失败只警告
    if cfg.save_cover && !cover_url.trim().is_empty() {
        let cover_dest = out_dir.join(format!("{stem}.jpg"));
        let url = bili_content::normalize_cover_url(cover_url);
        if let Err(e) = bili_content::download_cover(&url, &cover_dest).await {
            log_warn!("⚠️ 封面下载失败: {e:#}");
        }
    }
    if cfg.write_nfo || cfg.save_danmaku || cfg.save_danmaku_xml || cfg.save_subtitle {
        // 附加内容需要完整视频信息（NFO）与 cid（弹幕），按需补拉
        match client.get_video_info(bvid).await {
            Ok(info) => {
                if cfg.write_nfo {
                    let nfo_dest = out_dir.join(format!("{stem}.nfo"));
                    if let Err(e) = bili_content::write_nfo(&info, &nfo_dest).await {
                        log_warn!("⚠️ NFO 写入失败: {e:#}");
                    }
                }
                if cfg.save_danmaku || cfg.save_danmaku_xml {
                    let xml_dest = out_dir.join(format!("{stem}.xml"));
                    match bili_content::download_danmaku(info.cid, &xml_dest).await {
                        Ok(n) if n > 0 => {
                            if cfg.save_danmaku {
                                // XML 转成可挂载的 ASS 字幕
                                match tokio::fs::read_to_string(&xml_dest).await {
                                    Ok(text) => {
                                        match bili_content::parse_danmaku_xml(&text) {
                                            Ok(danmakus) => {
                                                let ass = bili_content::danmaku_to_ass(&danmakus);
                                                let ass_dest = out_dir.join(format!("{stem}.ass"));
                                                if let Err(e) = tokio::fs::write(&ass_dest, ass).await {
                                                    log_warn!("⚠️ ASS 弹幕写入失败: {e}");
                                                }
                                            }
                                            Err(e) => log_warn!("⚠️ 弹幕 XML 解析失败: {e:#}"),
                                        }
                                    }
                                    Err(e) => log_warn!("⚠️ 读取弹幕 XML 失败: {e}"),
                                }
                            }
                            // 只有不要求保留 XML 时才删除中间文件
                            if !cfg.save_danmaku_xml {
                                tokio::fs::remove_file(&xml_dest).await.ok();
                            }
                        }
                        Ok(_) => {}
                        Err(e) => log_warn!("⚠️ 弹幕下载失败: {e:#}"),
                    }
                }
                if cfg.save_subtitle {
                    // CC 字幕需要登录 Cookie；存在多语种时每个语种各存一份
                    match client.get_subtitles(bvid, real_cid).await {
                        Ok(tracks) if !tracks.is_empty() => {
                            for t in tracks {
                                let lan = if t.lan.trim().is_empty() { "sub".to_string() } else { t.lan.trim().to_string() };
                                let srt_dest = out_dir.join(format!("{stem}.{lan}.srt"));
                                if let Err(e) = bili_content::download_subtitle_as_srt(&t.subtitle_url, &srt_dest).await {
                                    log_warn!("⚠️ 字幕下载失败（{}）: {e:#}", t.lan_doc);
                                }
                            }
                        }
                        Ok(_) => log_warn!("⚠️ 未获取到字幕（可能需要登录或视频没有 CC 字幕）"),
                        Err(e) => log_warn!("⚠️ 字幕列表获取失败: {e:#}"),
                    }
                }
            }
            Err(e) => log_warn!("⚠️ 视频信息补拉失败（跳过附加内容）: {e:#}"),
        }
    }

    // 写下载记录。晚于落盘：中途失败的任务不进「已下载」列表；
    // 写失败只警告——视频已在磁盘上
    let vid = format!("{bvid}-{real_cid}");
    logging::info(&format!(
        "下载完成: bvid={bvid} cid={real_cid} dest={}",
        dest.display()
    ));
    let rec = DownloadedRecord::new(
        ctx.uid,
        &ctx.upnn,
        &style.ctx.title,
        cover_url,
        bvid,
        dest.parent().unwrap_or(&dest),
        &vid,
    )
    .with_file(&dest);
    // 每次成功重新 load + upsert：批量并发下不能共享同一个 History 实例；
    // 同一集重新下载（不同画质/位置）时更新为最新记录而不是被静默跳过。
    match History::load() {
        Ok(mut h) => {
            if let Err(e) = h.upsert(rec) {
                log_warn!("⚠️ 下载记录写入失败（不影响文件）: {e:#}");
            }
        }
        Err(e) => log_warn!("⚠️ 读取历史失败（不影响文件）: {e:#}"),
    }

    reporter.report(grand, grand, 0.0);
    // TaskQueue 会把 Ok(()) 标记为 Done，这里不再手动 set_stage
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_job() -> GuiJob {
        GuiJob {
            bvid: "BV1xx411c7mD".into(),
            cid: 1001,
            cid_cell: Arc::new(Mutex::new(1001)),
            kind_label: "单视频".into(),
            ctx: NamingContext::default(),
            template: "%title%".into(),
            folder: String::new(),
            base_dir: std::env::temp_dir(),
            prefer_qn: 80,
            prefer_codec: "avc1".into(),
            prefer_audio_qn: 0,
            on_conflict: "timestamp".into(),
            cover_url: String::new(),
            group_id: None,
            group_title: String::new(),
            group_kind: String::new(),
        }
    }

    fn temp_tasks_file(tag: &str) -> PathBuf {
        // 测试进程对 %TEMP% 的写入可能被策略拒绝（os error 5），
        // 改用测试可执行文件旁的临时目录（构建目录，必然可写）。
        let base = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join(format!("bilidown-tasks-test-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("tasks.json")
    }

    #[test]
    fn persists_and_restores_unfinished_tasks() {
        let path = temp_tasks_file("roundtrip");
        let job = sample_job();
        // 暂停 / 失败两条不触发 tokio::spawn 的任务（queued 会自动启动下载，另测）。
        let records = vec![
            PersistedTask {
                job: job.clone(),
                title: "暂停的任务".into(),
                added_at: "2026-01-01 00:00:00".into(),
                state: "paused".into(),
                error: None,
                dest: "D:/out/a.mp4".into(),
                cid: 1001,
                downloaded: 1024,
                total: 2048,
            },
            PersistedTask {
                job,
                title: "失败的任务".into(),
                added_at: "2026-01-01 00:00:01".into(),
                state: "failed".into(),
                error: Some("网络错误".into()),
                dest: "D:/out/b.mp4".into(),
                cid: 1001,
                downloaded: 0,
                total: 0,
            },
        ];
        std::fs::write(&path, serde_json::to_string(&records).unwrap()).unwrap();

        let mgr = DownloadManager::with_tasks_file(path.clone());
        mgr.load_persisted();
        let snaps = mgr.snapshot();
        assert_eq!(snaps.len(), 2);
        assert_eq!(snaps[0].title, "暂停的任务");
        assert_eq!(snaps[0].state, "paused");
        assert_eq!(snaps[0].downloaded, 1024);
        assert_eq!(snaps[0].total, 2048);
        assert_eq!(snaps[0].cid, 1001);
        assert_eq!(snaps[0].dest, "D:/out/a.mp4");
        assert_eq!(snaps[1].title, "失败的任务");
        assert_eq!(snaps[1].state, "failed");
        assert_eq!(snaps[1].error.as_deref(), Some("网络错误"));
        assert_eq!(mgr.unfinished_counts(), (0, 1));

        // 恢复后的任务可再次持久化，且内容保持可读格式
        mgr.persist_now();
        let again: Vec<PersistedTask> = serde_json::from_str(
            &std::fs::read_to_string(&path).unwrap(),
        )
        .unwrap();
        assert_eq!(again.len(), 2);
        assert_eq!(again[0].state, "paused");
        assert_eq!(again[1].state, "failed");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupted_tasks_file_is_ignored_without_panic() {
        let path = temp_tasks_file("corrupt");
        std::fs::write(&path, "{ not valid json").unwrap();
        let mgr = DownloadManager::with_tasks_file(path.clone());
        mgr.load_persisted();
        assert!(mgr.snapshot().is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn group_folder_only_for_default_folder_template() {
        // 默认（空）模板：合集/分P 自动用组标题作文件夹
        assert_eq!(
            group_folder_name("", "collection", "27考研政治合集", "合集"),
            Some("27考研政治合集".to_string())
        );
        assert_eq!(
            group_folder_name("", "multipart", "某个视频", "分P"),
            Some("某个视频".to_string())
        );
        // 单视频不建文件夹
        assert_eq!(group_folder_name("", "single", "某单视频", "单视频"), None);
        // 组标题为空 / 用户自定义了文件夹模板：不自动叠加
        assert_eq!(group_folder_name("", "collection", "  ", "合集"), None);
        assert_eq!(group_folder_name("%upnn%/%season%", "collection", "合集名", "合集"), None);
        // 旧任务（无 group_kind）：按中文标签兜底
        assert_eq!(
            group_folder_name("", "", "旧合集", "合集"),
            Some("旧合集".to_string())
        );
        assert_eq!(group_folder_name("", "", "旧视频", "单视频"), None);
        // 非法字符会被 sanitize 去掉
        let name = group_folder_name("", "collection", r#"合集: A/B?"#, "合集").unwrap();
        assert!(!name.contains('/') && !name.contains(':') && !name.contains('?'), "got {name}");
    }

    #[test]
    fn batch_pause_and_remove_many() {
        let path = temp_tasks_file("batch");
        let mgr = DownloadManager::with_tasks_file(path.clone());
        // 先构造两条失败记录（不触发下载任务）
        let mut job = sample_job();
        job.group_id = Some("collection:1".into());
        job.group_title = "合集".into();
        job.group_kind = "collection".into();
        let rec = PersistedTask {
            job,
            title: "任务".into(),
            added_at: "2026-01-01 00:00:00".into(),
            state: "failed".into(),
            error: Some("x".into()),
            dest: "D:/out/a.mp4".into(),
            cid: 1001,
            downloaded: 0,
            total: 0,
        };
        std::fs::write(&path, serde_json::to_string(&[rec.clone(), rec]).unwrap()).unwrap();
        mgr.load_persisted();
        let snaps = mgr.snapshot();
        assert_eq!(snaps.len(), 2);
        let ids: Vec<u64> = snaps.iter().map(|s| s.id).collect();

        // 不存在的 id 计入未生效
        let (ok, fail) = mgr.batch(&[ids[0], 999_999], "remove");
        assert_eq!((ok, fail), (1, 1));
        assert_eq!(mgr.snapshot().len(), 1);

        // 未知命令全部未生效，不崩溃
        let (ok, fail) = mgr.batch(&ids, "nope");
        assert_eq!((ok, fail), (0, 2));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
