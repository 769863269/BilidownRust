//! M2-f：任务栈 / 下载队列调度。
//!
//! 设计要点：
//! - **并发上限**：所有任务共享一个 `tokio::sync::Semaphore`，超出上限的任务排队等待；
//!   semaphore 是 FIFO 公平的，因此先提交的先拿到许可，队列顺序自然保持。
//! - **暂停/恢复**：暂停 = 置位该次运行的取消标志，作业应尽快返回（引擎会保留 `.partN`）；
//!   队列把它标记为 `Paused`，恢复时用同一个作业工厂重新跑，即从断点续传。
//! - **作业即工厂**：作业以 `Fn`（可重复调用）而非 `FnOnce` 存进队列，
//!   这样「暂停 → 恢复」可以复用同一份逻辑，无需把任务重新提交。
//! - **状态可观测**：`snapshot()` 返回所有任务的即时快照，GUI 可直接渲染；
//!   另有 `notify` 让调用方在状态变化时被唤醒（避免轮询）。

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use tokio::sync::Notify;

/// 任务 id。
pub type TaskId = u64;

/// 任务状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskState {
    /// 排队中（等待并发许可）。
    Queued,
    /// 正在运行。
    Running,
    /// 已暂停（进度保留，可恢复）。
    Paused,
    /// 已完成。
    Done,
    /// 已取消（终态）。
    Cancelled,
    /// 失败，附带错误信息。
    Failed(String),
}

impl TaskState {
    pub fn label(&self) -> String {
        match self {
            Self::Queued => "排队中".into(),
            Self::Running => "下载中".into(),
            Self::Paused => "已暂停".into(),
            Self::Done => "已完成".into(),
            Self::Cancelled => "已取消".into(),
            Self::Failed(e) => format!("失败: {e}"),
        }
    }

    /// 是否为终态（不可再恢复）。
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }
}

/// 任务进度。
#[derive(Debug, Clone, Copy, Default)]
pub struct Progress {
    pub downloaded: u64,
    pub total: u64,
    pub speed_bps: f64,
    /// 当前阶段（如「下载中」「混流中」）。
    ///
    /// 传输完成不代表任务完成：混流可能还要几十秒，
    /// 这期间进度已是 100%，必须靠阶段文案说明还在干活。
    pub stage: Stage,
    /// 混流阶段进度（0.0..=1.0）；非混流阶段恒为 0。
    ///
    /// 传输进度（downloaded/total）在混流期间停在 100%，不能代表混流干到哪了，
    /// 所以混流阶段由 `Reporter::report_mux` 单独上报。
    pub mux_fraction: f32,
}

impl Progress {
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.downloaded as f64 / self.total as f64).clamp(0.0, 1.0) as f32
        }
    }
}

/// 任务内的处理阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    /// 传输音视频流（默认）。
    #[default]
    Transfer,
    /// 等待并发许可。
    Queued,
    /// ffmpeg 混流。
    Muxing,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Transfer => "下载中",
            Self::Queued => "排队中",
            Self::Muxing => "混流中",
        }
    }

    /// 前后端通信用的稳定标识（展示文案可变，协议值不能跟着变）。
    pub fn code(self) -> &'static str {
        match self {
            Self::Transfer => "transfer",
            Self::Queued => "queued",
            Self::Muxing => "muxing",
        }
    }
}

/// 对外暴露的任务快照（供 CLI / GUI 渲染）。
#[derive(Debug, Clone)]
pub struct TaskSnapshot {
    pub id: TaskId,
    pub title: String,
    pub dest: PathBuf,
    pub state: TaskState,
    pub progress: Progress,
    /// 剩余自动重试次数（>0 且状态为 Failed 表示退避计时中，即将重新排队）。
    pub auto_retries_pending: u32,
}

/// 任务描述。
#[derive(Debug, Clone)]
pub struct TaskSpec {
    pub title: String,
    pub dest: PathBuf,
}

impl TaskSpec {
    pub fn new(title: impl Into<String>, dest: impl Into<PathBuf>) -> Self {
        Self { title: title.into(), dest: dest.into() }
    }
}

/// 进度上报器：作业内部用它把进度写回队列。
#[derive(Clone)]
pub struct Reporter {
    progress: Arc<Mutex<Progress>>,
    dest: Arc<Mutex<PathBuf>>,
    notify: Arc<Notify>,
    on_change: Option<Callback>,
}

impl Reporter {
    /// 上报进度（幂等覆盖）。
    pub fn report(&self, downloaded: u64, total: u64, speed_bps: f64) {
        if let Ok(mut p) = self.progress.lock() {
            // 保留当前阶段：传输阶段的上报不应把「混流中」冲掉。
            *p = Progress { downloaded, total, speed_bps, stage: p.stage, mux_fraction: p.mux_fraction };
        }
        self.notify.notify_waiters();
        if let Some(cb) = &self.on_change {
            cb();
        }
    }

    /// 切换阶段（传输完成 → 混流）。
    pub fn set_stage(&self, stage: Stage) {
        if let Ok(mut p) = self.progress.lock() {
            p.stage = stage;
            p.speed_bps = 0.0;
            p.mux_fraction = 0.0;
        }
        self.notify.notify_waiters();
        if let Some(cb) = &self.on_change {
            cb();
        }
    }

    /// 上报混流进度（0.0..=1.0），并确保当前阶段为「混流中」。
    pub fn report_mux(&self, fraction: f32) {
        if let Ok(mut p) = self.progress.lock() {
            p.stage = Stage::Muxing;
            p.mux_fraction = fraction.clamp(0.0, 1.0);
            p.speed_bps = 0.0;
        }
        self.notify.notify_waiters();
        if let Some(cb) = &self.on_change {
            cb();
        }
    }

    /// 只更新速度（下载完成时常用来清零）。
    pub fn clear_speed(&self) {
        if let Ok(mut p) = self.progress.lock() {
            p.speed_bps = 0.0;
        }
    }

    /// 运行期修正目标路径。
    ///
    /// 有些任务在下载前才能确定真实扩展名（如按编码选 mp4 / mkv），
    /// 提交时只能给占位名；这里让任务把最终路径回写到队列，
    /// 否则进度面板与汇总会显示占位名。
    pub fn set_dest(&self, dest: impl Into<PathBuf>) {
        if let Ok(mut d) = self.dest.lock() {
            let new = dest.into();
            if *d != new {
                *d = new;
                if let Some(cb) = &self.on_change {
                    cb();
                }
            }
        }
    }
}

type Callback = Arc<dyn Fn() + Send + Sync>;

/// 作业工厂：`(reporter, cancel_flag) -> future`。
///
/// 之所以用 `Fn` 而非 `FnOnce`，是为了让「暂停后恢复」能复用同一份逻辑。
pub type Job = Arc<
    dyn Fn(Reporter, Arc<AtomicBool>) -> Pin<Box<dyn Future<Output = Result<()>> + Send>>
        + Send
        + Sync,
>;

struct TaskHandle {
    id: TaskId,
    spec: TaskSpec,
    /// 真实输出路径：提交时是占位值，任务内可用 `Reporter::set_dest` 修正。
    dest: Arc<Mutex<PathBuf>>,
    state: Mutex<TaskState>,
    /// 与 `Reporter` 共享同一份进度，保证运行中 `snapshot()` 就能读到实时进度。
    progress: Arc<Mutex<Progress>>,
    cancel: Mutex<Option<Arc<AtomicBool>>>,
    job: Job,
    /// 已经有过一次运行（用于区分「暂停」与「出错」）。
    started: AtomicBool,
    /// 已自动重试次数（借鉴定于 Bili23：网络类失败自动重新排队，间隔逐次延长）。
    auto_retries: AtomicU32,
    /// 是否有一个运行中的作业（含暂停后尚未退出的旧作业）。
    ///
    /// 与 `state` 的写入都放在同一把 state 锁内更新，保证
    /// 「暂停 → 立刻继续」不会同时跑两个作业写同一批临时文件。
    running: AtomicBool,
}

impl TaskHandle {
    fn snapshot(&self) -> TaskSnapshot {
        let pending = self
            .auto_retries
            .load(std::sync::atomic::Ordering::Relaxed);
        TaskSnapshot {
            id: self.id,
            title: self.spec.title.clone(),
            dest: self.dest.lock().map(|d| d.clone()).unwrap_or_else(|_| self.spec.dest.clone()),
            state: self.state.lock().map(|s| s.clone()).unwrap_or(TaskState::Queued),
            progress: self.progress.lock().map(|p| *p).unwrap_or_default(),
            auto_retries_pending: pending,
        }
    }
}

/// 下载队列。
#[derive(Clone)]
pub struct TaskQueue {
    inner: Arc<QueueInner>,
}

struct QueueInner {
    /// 并发闸门：同时运行的任务数上限与当前运行数（可由设置页动态调整）。
    gate: Mutex<GateState>,
    tasks: Mutex<Vec<Arc<TaskHandle>>>,
    next_id: AtomicU64,
    notify: Arc<Notify>,
    on_change: Option<Callback>,
    /// 失败自动重试策略（None = 关闭）。借鉴 Bili23：网络类失败自动重新排队，
    /// 退避间隔逐次延长。默认 Some(AutoRetry::default())。
    auto_retry: Mutex<Option<AutoRetry>>,
}

/// 并发闸门状态。
struct GateState {
    max: usize,
    running: usize,
}

/// 自动重试配置。
#[derive(Debug, Clone, Copy)]
pub struct AutoRetry {
    /// 最多自动重试次数（不含首次运行）。
    pub max_retries: u32,
    /// 第 n 次重试前的等待秒数 = base * n（线性退避）。
    pub base_delay_secs: u64,
}

impl Default for AutoRetry {
    fn default() -> Self {
        Self { max_retries: 3, base_delay_secs: 5 }
    }
}

impl TaskQueue {
    /// 新建队列，`concurrency` 为同时运行的任务数上限（至少 1）。
    pub fn new(concurrency: usize) -> Self {
        Self::with_callback(concurrency, None)
    }

    /// 带状态变化回调（GUI 触发重绘用）。
    pub fn with_callback(concurrency: usize, on_change: Option<Callback>) -> Self {
        Self {
            inner: Arc::new(QueueInner {
                gate: Mutex::new(GateState { max: concurrency.max(1), running: 0 }),
                tasks: Mutex::new(Vec::new()),
                next_id: AtomicU64::new(1),
                notify: Arc::new(Notify::new()),
                on_change,
                auto_retry: Mutex::new(Some(AutoRetry::default())),
            }),
        }
    }

    /// 设置失败自动重试策略（None 关闭）。对之后失败的任务生效。
    pub fn set_auto_retry(&self, policy: Option<AutoRetry>) {
        if let Ok(mut p) = self.inner.auto_retry.lock() {
            *p = policy;
        }
    }

    /// 动态调整同时运行的任务数上限（至少 1），设置页修改后即时生效。
    ///
    /// - 上调：立即唤醒排队任务，马上可以开始；
    /// - 下调：正在运行的任务不被打断，但直到运行数降到新上限以下，
    ///   排队任务才能继续启动。
    pub fn set_concurrency(&self, n: usize) {
        let n = n.max(1);
        {
            let mut g = match self.inner.gate.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            if g.max == n {
                return;
            }
            g.max = n;
        }
        self.inner.notify.notify_waiters();
    }

    /// 提交任务并立即尝试启动（受并发限制）。
    pub fn submit<F, Fut>(&self, spec: TaskSpec, job: F) -> TaskId
    where
        F: Fn(Reporter, Arc<AtomicBool>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let boxed: Job = Arc::new(move |reporter, cancel| {
            let fut = job(reporter, cancel);
            Box::pin(fut) as Pin<Box<dyn Future<Output = Result<()>> + Send>>
        });

        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let dest = Arc::new(Mutex::new(spec.dest.clone()));
        let handle = Arc::new(TaskHandle {
            id,
            spec,
            dest,
            state: Mutex::new(TaskState::Queued),
            progress: Arc::new(Mutex::new(Progress::default())),
            cancel: Mutex::new(None),
            job: boxed,
            started: AtomicBool::new(false),
            auto_retries: AtomicU32::new(0),
            running: AtomicBool::new(false),
        });
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            tasks.push(handle.clone());
        }
        self.spawn_run(handle);
        id
    }

    /// 恢复一个持久化任务（进程重启后用）。
    ///
    /// - `state` 为恢复后的初始状态：`Queued`/`Running` 会按排队处理并立即尝试启动
    ///   （上次退出时仍在下载/等待的任务，重启继续）；`Paused` / `Failed` 只登记快照，
    ///   等用户点「继续/重试」再运行。
    /// - `progress` 是上次保存的进度，让界面在任务重新跑起来之前先显示断点；
    ///   `speed_bps` 恒清 0（进程重启后没有实时速度）。
    /// - 返回新的任务 id（队列的 id 计数器不跨进程持久化，调用方负责重建元数据映射）。
    pub fn restore_task<F, Fut>(
        &self,
        spec: TaskSpec,
        state: TaskState,
        progress: Progress,
        job: F,
    ) -> TaskId
    where
        F: Fn(Reporter, Arc<AtomicBool>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let boxed: Job = Arc::new(move |reporter, cancel| {
            let fut = job(reporter, cancel);
            Box::pin(fut) as Pin<Box<dyn Future<Output = Result<()>> + Send>>
        });
        // Running 不可能跨越进程存活，按排队处理；Done/Cancelled 本就不该被持久化，
        // 万一出现按暂停处理，不自动重新下载。
        let (initial, start) = match state {
            TaskState::Queued | TaskState::Running => (TaskState::Queued, true),
            TaskState::Paused => (TaskState::Paused, false),
            TaskState::Failed(e) => (TaskState::Failed(e), false),
            TaskState::Done | TaskState::Cancelled => (TaskState::Paused, false),
        };
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let dest = Arc::new(Mutex::new(spec.dest.clone()));
        let handle = Arc::new(TaskHandle {
            id,
            spec,
            dest,
            state: Mutex::new(initial),
            progress: Arc::new(Mutex::new(Progress { speed_bps: 0.0, ..progress })),
            cancel: Mutex::new(None),
            job: boxed,
            started: AtomicBool::new(false),
            auto_retries: AtomicU32::new(0),
            running: AtomicBool::new(false),
        });
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            tasks.push(handle.clone());
        }
        if start {
            self.spawn_run(handle);
        }
        emit(&self.inner);
        id
    }

    fn spawn_run(&self, handle: Arc<TaskHandle>) {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            // 排队等待并发许可（自定义闸门 + Notify，支持运行时动态调整上限）。
            loop {
                let notified = inner.notify.notified();
                tokio::pin!(notified);
                // 先注册再检查，避免「检查完到 await 之间」错过一次唤醒而永久挂起。
                notified.as_mut().enable();
                {
                    let mut gate = match inner.gate.lock() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    if gate.running < gate.max {
                        gate.running += 1;
                        break;
                    }
                }
                notified.await;
            }
            // 等待期间可能被暂停/取消：只有仍处于 Queued 才启动。
            {
                let mut st = match handle.state.lock() {
                    Ok(s) => s,
                    Err(_) => {
                        inner.release_slot();
                        return;
                    }
                };
                if !matches!(*st, TaskState::Queued) {
                    drop(st);
                    inner.release_slot();
                    return;
                }
                *st = TaskState::Running;
                handle.running.store(true, Ordering::SeqCst);
            }
            emit(&inner);

            let flag = Arc::new(AtomicBool::new(false));
            if let Ok(mut c) = handle.cancel.lock() {
                *c = Some(flag.clone());
            }
            handle.started.store(true, Ordering::Relaxed);

            let reporter = Reporter {
                progress: handle.progress.clone(),
                dest: handle.dest.clone(),
                notify: inner.notify.clone(),
                on_change: inner.on_change.clone(),
            };
            let result = (handle.job)(reporter.clone(), flag.clone()).await;
            let outcome: std::result::Result<(), String> =
                result.map_err(|e| format!("{e:#}"));

            let cancelled = flag.load(Ordering::Relaxed);
            let mut failed = false;
            let mut respawn = false;
            if let Ok(mut st) = handle.state.lock() {
                if matches!(*st, TaskState::Cancelled) {
                    // 取消是终态。
                } else if outcome.is_ok() {
                    *st = TaskState::Done;
                } else if matches!(*st, TaskState::Queued) {
                    // 旧作业收尾期间用户点了「继续」：本次错误作废，重新跑。
                    respawn = true;
                } else if matches!(*st, TaskState::Paused) || cancelled {
                    *st = TaskState::Paused;
                } else if let Err(e) = &outcome {
                    *st = TaskState::Failed(e.clone());
                    failed = true;
                }
                handle.running.store(false, Ordering::SeqCst);
                // 清取消标志必须与状态变更同锁：否则紧接着的新运行会拿到旧标志。
                if let Ok(mut c) = handle.cancel.lock() {
                    *c = None;
                }
                if let Ok(mut p) = handle.progress.lock() {
                    p.speed_bps = 0.0;
                }
            }
            inner.release_slot();
            emit(&inner);

            if respawn {
                let q = TaskQueue { inner: inner.clone() };
                q.spawn_run(handle.clone());
            }

            // 自动重试（借鉴 Bili23）：非取消类失败且策略开启时，
            // 退避后重新排队。引擎按 .partN 断点续传，重试不浪费已下字节。
            // 到达上限时清零计数器，让快照的 auto_retries_pending 归 0
            // （wait_settled 才能把「重试已放弃」的 Failed 视为终态）。
            if failed {
                let policy = inner.auto_retry.lock().ok().and_then(|p| *p);
                match policy {
                    Some(policy) => {
                        let n = handle
                            .auto_retries
                            .fetch_add(1, Ordering::Relaxed);
                        if n < policy.max_retries {
                            let delay = policy.base_delay_secs * (n as u64 + 1);
                            let h = handle.clone();
                            let q = TaskQueue { inner: inner.clone() };
                            tokio::spawn(async move {
                                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
                                // 退避期间被取消/暂停则不重试。
                                let still_retryable = h
                                    .state
                                    .lock()
                                    .map(|s| matches!(*s, TaskState::Failed(_)))
                                    .unwrap_or(false);
                                if still_retryable {
                                    q.resume(h.id); // resume 内部会 emit
                                } else {
                                    h.auto_retries.store(0, Ordering::Relaxed);
                                    emit(&inner);
                                }
                            });
                        } else {
                            handle.auto_retries.store(0, Ordering::Relaxed);
                        }
                    }
                    None => {
                        handle.auto_retries.store(0, Ordering::Relaxed);
                    }
                }
            }
        });
    }

    /// 所有任务快照（提交顺序）。
    pub fn snapshot(&self) -> Vec<TaskSnapshot> {
        self.inner
            .tasks
            .lock()
            .map(|t| t.iter().map(|h| h.snapshot()).collect())
            .unwrap_or_default()
    }

    fn find(&self, id: TaskId) -> Option<Arc<TaskHandle>> {
        self.inner
            .tasks
            .lock()
            .ok()?
            .iter()
            .find(|h| h.id == id)
            .cloned()
    }

    /// 暂停任务（仅对 Running/Queued 有效）。已完成的进度保留在 `.partN`。
    pub fn pause(&self, id: TaskId) -> bool {
        let h = match self.find(id) {
            Some(h) => h,
            None => return false,
        };
        {
            let mut st = match h.state.lock() {
                Ok(s) => s,
                Err(_) => return false,
            };
            if !matches!(*st, TaskState::Queued | TaskState::Running) {
                return false;
            }
            *st = TaskState::Paused;
        }
        if let Ok(c) = h.cancel.lock() {
            if let Some(f) = c.as_ref() {
                f.store(true, Ordering::Relaxed);
            }
        }
        emit(&self.inner);
        true
    }

    /// 恢复已暂停/失败的任务：重新跑同一份作业（引擎按 `.partN` 断点续传）。
    pub fn resume(&self, id: TaskId) -> bool {
        let h = match self.find(id) {
            Some(h) => h,
            None => return false,
        };
        let needs_spawn;
        {
            let mut st = match h.state.lock() {
                Ok(s) => s,
                Err(_) => return false,
            };
            match &*st {
                TaskState::Paused | TaskState::Failed(_) => *st = TaskState::Queued,
                _ => return false,
            }
            // 旧作业还在收尾时不能并发再起一个（两个作业会写同一临时文件）；
            // 交给旧作业的收尾逻辑看到 Queued 后再重新启动。
            needs_spawn = !h.running.load(Ordering::SeqCst);
        }
        if needs_spawn {
            self.spawn_run(h);
        }
        emit(&self.inner);
        true
    }

    /// 取消任务（终态）。正在运行的会被请求中止，排队中的直接出队。
    pub fn cancel(&self, id: TaskId) -> bool {
        let h = match self.find(id) {
            Some(h) => h,
            None => return false,
        };
        {
            let mut st = match h.state.lock() {
                Ok(s) => s,
                Err(_) => return false,
            };
            if st.is_terminal() {
                return false;
            }
            *st = TaskState::Cancelled;
        }
        if let Ok(c) = h.cancel.lock() {
            if let Some(f) = c.as_ref() {
                f.store(true, Ordering::Relaxed);
            }
        }
        emit(&self.inner);
        true
    }

    /// 重新排队失败/取消的任务。
    pub fn retry(&self, id: TaskId) -> bool {
        let h = match self.find(id) {
            Some(h) => h,
            None => return false,
        };
        let needs_spawn;
        {
            let mut st = match h.state.lock() {
                Ok(s) => s,
                Err(_) => return false,
            };
            match &*st {
                TaskState::Failed(_) | TaskState::Cancelled => *st = TaskState::Queued,
                _ => return false,
            }
            needs_spawn = !h.running.load(Ordering::SeqCst);
        }
        if let Ok(mut p) = h.progress.lock() {
            // 不清空已下载字节：临时文件可能还在，引擎会续传；速度清零等新上报。
            p.speed_bps = 0.0;
            p.stage = Stage::Transfer;
            p.mux_fraction = 0.0;
        }
        if needs_spawn {
            self.spawn_run(h);
        }
        emit(&self.inner);
        true
    }

    /// 移除一个已进入终态的任务记录（Done / Cancelled / Failed）。
    pub fn remove(&self, id: TaskId) -> bool {
        let mut tasks = match self.inner.tasks.lock() {
            Ok(t) => t,
            Err(_) => return false,
        };
        let pos = match tasks.iter().position(|h| h.id == id) {
            Some(p) => p,
            None => return false,
        };
        {
            let st = match tasks[pos].state.lock() {
                Ok(s) => s,
                Err(_) => return false,
            };
            if !matches!(*st, TaskState::Done | TaskState::Cancelled | TaskState::Failed(_)) {
                return false;
            }
        }
        tasks.remove(pos);
        drop(tasks);
        emit(&self.inner);
        true
    }

    /// 等待直到没有任何任务处于 Queued/Running，或超时。
    ///
    /// 返回是否全部结束（`false` 表示超时）。
    pub async fn wait_idle(&self, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let busy = self
                .snapshot()
                .iter()
                .any(|s| matches!(s.state, TaskState::Queued | TaskState::Running));
            if !busy {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            let _ = tokio::time::timeout_at(deadline, self.inner.notify.notified()).await;
        }
    }

    /// 等待直到没有任何任务处于 Queued/Running/**待自动重试的 Failed**，或超时。
    ///
    /// 与 `wait_idle` 的区别：自动重试在退避计时期间任务停在 Failed，
    /// `wait_idle` 会立即返回，适合手动驱动；需要等「重试也跑完」的
    /// 测试和关机流程要用这个。
    pub async fn wait_settled(&self, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let pending = self
                .snapshot()
                .iter()
                .any(|s| {
                    matches!(s.state, TaskState::Queued | TaskState::Running)
                        || (matches!(s.state, TaskState::Failed(_)) && s.auto_retries_pending > 0)
                });
            if !pending {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            let _ = tokio::time::timeout_at(deadline, self.inner.notify.notified()).await;
        }
    }

    /// 等待任意状态变化（GUI 事件循环用）。
    pub async fn changed(&self) {
        self.inner.notify.notified().await;
    }
}

impl QueueInner {
    /// 归还一个并发名额并唤醒排队任务。
    fn release_slot(&self) {
        if let Ok(mut g) = self.gate.lock() {
            g.running = g.running.saturating_sub(1);
        }
        self.notify.notify_waiters();
    }
}

fn emit(inner: &QueueInner) {
    inner.notify.notify_waiters();
    if let Some(cb) = &inner.on_change {
        cb();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::mpsc;

    fn spec(name: &str) -> TaskSpec {
        TaskSpec::new(name, PathBuf::from(format!("out/{name}.bin")))
    }

    /// 并发上限：4 个任务、上限 2 → 任意时刻运行数不超过 2。
    #[tokio::test]
    async fn enforces_concurrency_limit() {
        let q = TaskQueue::new(2);
        let running = Arc::new(AtomicU64::new(0));
        let peak = Arc::new(AtomicU64::new(0));

        for i in 0..4 {
            let running = running.clone();
            let peak = peak.clone();
            q.submit(spec(&format!("t{i}")), move |_r, _c| {
                let running = running.clone();
                let peak = peak.clone();
                async move {
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    running.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                }
            });
        }
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        assert_eq!(peak.load(Ordering::SeqCst), 2, "峰值并发应恰好为 2");
        assert!(q.snapshot().iter().all(|s| s.state == TaskState::Done));
    }

    /// 运行时调整并发上限：上调立即放行排队任务；下调不打断运行中的任务，
    /// 但它们结束后新任务不再超过新上限。
    #[tokio::test]
    async fn set_concurrency_applies_at_runtime() {
        let q = TaskQueue::new(1);
        let gate = Arc::new(tokio::sync::Notify::new());
        let running = Arc::new(AtomicU64::new(0));
        for i in 0..2 {
            let gate = gate.clone();
            let running = running.clone();
            q.submit(spec(&format!("up{i}")), move |_r, _c| {
                let gate = gate.clone();
                let running = running.clone();
                async move {
                    running.fetch_add(1, Ordering::SeqCst);
                    gate.notified().await;
                    running.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                }
            });
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(running.load(Ordering::SeqCst), 1, "上限 1 时只运行 1 个");
        q.set_concurrency(2);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(running.load(Ordering::SeqCst), 2, "上调后排队任务应立即开始");
        gate.notify_waiters();
        assert!(q.wait_idle(Duration::from_secs(2)).await);

        // 下调：2 → 1
        let q2 = TaskQueue::new(2);
        let gate2 = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(AtomicU64::new(0));
        for i in 0..2 {
            let gate2 = gate2.clone();
            let started = started.clone();
            q2.submit(spec(&format!("down{i}")), move |_r, _c| {
                let gate2 = gate2.clone();
                let started = started.clone();
                async move {
                    started.fetch_add(1, Ordering::SeqCst);
                    gate2.notified().await;
                    Ok(())
                }
            });
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(started.load(Ordering::SeqCst), 2);
        q2.set_concurrency(1);
        gate2.notify_waiters();
        tokio::time::sleep(Duration::from_millis(30)).await;
        let peak = Arc::new(AtomicU64::new(0));
        let live = Arc::new(AtomicU64::new(0));
        for i in 0..3 {
            let peak = peak.clone();
            let live = live.clone();
            q2.submit(spec(&format!("after{i}")), move |_r, _c| {
                let peak = peak.clone();
                let live = live.clone();
                async move {
                    let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    live.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                }
            });
        }
        assert!(q2.wait_idle(Duration::from_secs(2)).await);
        assert_eq!(peak.load(Ordering::SeqCst), 1, "下调后新任务不应超过上限 1");
    }

    /// 暂停后状态为 Paused，恢复后完成；作业被调用了两次（复用同一工厂）。
    #[tokio::test]
    async fn pause_then_resume() {
        let q = TaskQueue::new(1);
        let runs = Arc::new(AtomicU64::new(0));
        let runs2 = runs.clone();
        let id = q.submit(spec("p"), move |r, cancel| {
            let runs = runs2.clone();
            async move {
                runs.fetch_add(1, Ordering::SeqCst);
                r.report(0, 100, 0.0);
                for step in 1..=100u64 {
                    if cancel.load(Ordering::Relaxed) {
                        anyhow::bail!("cancelled");
                    }
                    r.report(step, 100, 1.0);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Ok(())
            }
        });

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(q.pause(id));
        tokio::time::sleep(Duration::from_millis(60)).await;
        let s = &q.snapshot()[0];
        assert_eq!(s.state, TaskState::Paused, "暂停后应为 Paused");
        assert!(s.progress.downloaded > 0 && s.progress.downloaded < 100, "进度应保留");

        assert!(q.resume(id));
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        assert_eq!(q.snapshot()[0].state, TaskState::Done);
        assert_eq!(runs.load(Ordering::SeqCst), 2, "作业应被运行两次（初次 + 恢复）");
    }

    /// 失败 → 状态 Failed；retry 可重新排队并最终成功。
    #[tokio::test]
    async fn failure_then_retry_succeeds() {
        let q = TaskQueue::new(1);
        // 本测试要手动 retry，先关掉自动重试以免干扰计数。
        q.set_auto_retry(None);
        let attempts = Arc::new(AtomicU64::new(0));
        let a2 = attempts.clone();
        let id = q.submit(spec("f"), move |_r, _c| {
            let attempts = a2.clone();
            async move {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    anyhow::bail!("boom");
                }
                Ok(())
            }
        });
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        match &q.snapshot()[0].state {
            TaskState::Failed(msg) => assert!(msg.contains("boom")),
            other => panic!("期望 Failed，实际 {other:?}"),
        }
        assert!(q.retry(id));
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        assert_eq!(q.snapshot()[0].state, TaskState::Done);
    }

    /// 自动重试（借鉴 Bili23）：失败后自动重新排队，第二次成功。
    #[tokio::test]
    async fn auto_retry_recovers_transient_failure() {
        let q = TaskQueue::new(1);
        // 1 秒退避，测试内 sleep 真实等待（base_delay_secs=1 → 第一次重试等 1s）。
        q.set_auto_retry(Some(AutoRetry { max_retries: 2, base_delay_secs: 1 }));
        let attempts = Arc::new(AtomicU64::new(0));
        let a2 = attempts.clone();
        let _id = q.submit(spec("auto"), move |_r, _c| {
            let attempts = a2.clone();
            async move {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    anyhow::bail!("transient");
                }
                Ok(())
            }
        });
        // 初次失败 + 1s 退避 + 重试成功，总预算 5s。
        assert!(q.wait_settled(Duration::from_secs(8)).await, "应自动重试并完成");
        assert_eq!(q.snapshot()[0].state, TaskState::Done);
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "作业应运行两次");
    }

    /// 自动重试达上限后停在 Failed。
    #[tokio::test]
    async fn auto_retry_stops_at_max() {
        let q = TaskQueue::new(1);
        q.set_auto_retry(Some(AutoRetry { max_retries: 1, base_delay_secs: 1 }));
        let attempts = Arc::new(AtomicU64::new(0));
        let a2 = attempts.clone();
        let _id = q.submit(spec("always"), move |_r, _c| {
            let attempts = a2.clone();
            async move {
                attempts.fetch_add(1, Ordering::SeqCst);
                anyhow::bail!("permanent");
            }
        });
        // 初次 + 1 次自动重试 = 2 次运行，然后停在 Failed。
        assert!(q.wait_settled(Duration::from_secs(8)).await, "退避+重试应在预算内结束");
        match &q.snapshot()[0].state {
            TaskState::Failed(msg) => assert!(msg.contains("permanent")),
            other => panic!("期望 Failed，实际 {other:?}"),
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "初次 + 1 次重试后应停止");
    }

    /// 取消是终态：running 中被取消后不会被 resume 拉起。
    #[tokio::test]
    async fn cancel_is_terminal() {
        let q = TaskQueue::new(1);
        let id = q.submit(spec("c"), |_r, cancel| async move {
            for _ in 0..100 {
                if cancel.load(Ordering::Relaxed) {
                    anyhow::bail!("cancelled");
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(())
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(q.cancel(id));
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(q.snapshot()[0].state, TaskState::Cancelled);
        assert!(!q.resume(id), "取消后的任务不应能被恢复");
        assert!(!q.pause(id), "取消后的任务不应能被暂停");
    }

    /// 关键回归：任务仍在运行时，`snapshot()` 就必须能看到实时进度
    /// （曾因 Reporter 持有独立副本导致运行期进度恒为 0）。
    #[tokio::test]
    async fn progress_visible_while_running() {
        let q = TaskQueue::new(1);
        q.submit(spec("prog"), |r, _c| async move {
            r.report(37, 100, 12.5);
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok(())
        });
        // 等它进入 Running 并上报进度
        tokio::time::sleep(Duration::from_millis(120)).await;
        let s = q.snapshot().remove(0);
        assert_eq!(s.state, TaskState::Running);
        assert_eq!(s.progress.downloaded, 37, "运行期进度必须实时可见");
        assert_eq!(s.progress.total, 100);
        assert!((s.progress.fraction() - 0.37).abs() < 1e-6);
        assert!(q.wait_idle(Duration::from_secs(5)).await);
    }

    /// 排队中的任务被取消后不应再运行。
    #[tokio::test]
    async fn cancel_queued_task_never_runs() {
        let q = TaskQueue::new(1);
        let ran = Arc::new(AtomicU64::new(0));
        let (started_tx, mut started_rx) = mpsc::channel::<()>(1);
        let r2 = ran.clone();
        q.submit(spec("blocker"), move |_r, _c| {
            let started_tx = started_tx.clone();
            async move {
                started_tx.send(()).await.ok();
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(())
            }
        });
        started_rx.recv().await.unwrap();
        let r3 = r2.clone();
        let id2 = q.submit(spec("victim"), move |_r, _c| {
            let r3 = r3.clone();
            async move {
                r3.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        });
        assert!(q.cancel(id2), "排队中的任务应可取消");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let snaps = q.snapshot();
        assert_eq!(snaps[1].state, TaskState::Cancelled);
        assert_eq!(ran.load(Ordering::SeqCst), 0, "被取消的排队任务不应执行");
    }

    /// 混流进度：report_mux 应进入混流阶段并让快照携带 0..=1 的混流进度；
    /// 切回传输阶段时应清零。
    #[tokio::test]
    async fn mux_progress_is_reported_to_snapshot() {
        let q = TaskQueue::new(1);
        let id = q.submit(spec("mux"), |r, _c| async move {
            r.report(100, 100, 0.0);
            r.set_stage(Stage::Muxing);
            r.report_mux(0.42);
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(())
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        let s = q.snapshot().remove(0);
        assert_eq!(s.state, TaskState::Running);
        assert_eq!(s.progress.stage, Stage::Muxing);
        assert!((s.progress.mux_fraction - 0.42).abs() < 1e-6, "混流进度应可读");
        assert_eq!(s.progress.downloaded, 100, "传输字节数不应被混流进度覆盖");
        assert!(q.wait_idle(Duration::from_secs(5)).await);
        let _ = id;
    }
}
