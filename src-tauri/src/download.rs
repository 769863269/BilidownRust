// GUI 下载管理（G1）：复用 bili-task 任务队列 + downloader 传输链路
//
// 与 bili-cli 的 download_item_to 同构：
// playurl → select_video/best_audio → 真实画质渲染命名 → 探测可达 CDN →
// 下载音视频裸流 → ffmpeg 合成 → 附加内容 → 写下载记录。
// 进度经 Reporter 聚合，由 main.rs 的轮询循环以 `dl-snap` 事件推给前端。
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bili_api::BiliClient;
use bili_core::naming::NamingContext;
use bili_core::{Config, DownloadKind};
use bili_store::{DownloadedRecord, History};
use bili_task::{Reporter, Stage, TaskQueue, TaskSpec, TaskState};
use downloader::{container_for_codec, DownloadOptions, Downloader, MuxEvent, Muxer};
use serde::Serialize;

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

/// GUI 提交的下载任务描述（前端只传轻量参数，此处组装完整上下文）
#[derive(Clone)]
pub struct GuiJob {
    pub bvid: String,
    pub cid: u64,
    /// 合集条目解析时拿不到 cid（为 0），下载阶段补拉后回写到这个共享单元，
    /// 让任务列表的「CID」字段在运行中更新为真实值。
    pub cid_cell: Arc<Mutex<u64>>,
    /// 下载类型标签（单视频/分 P/合集），仅用于任务列表展示
    pub kind_label: String,
    pub ctx: NamingContext,
    pub template: String,
    pub folder: String,
    pub base_dir: PathBuf,
    pub prefer_qn: i64,
    pub prefer_codec: String,
    pub on_conflict: String,
    pub cover_url: String,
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
}

/// 提交时记录的任务元信息（队列本身只有状态/进度，不含业务字段）
#[derive(Debug, Clone)]
struct TaskMeta {
    title: String,
    bvid: String,
    cid: Arc<Mutex<u64>>,
    kind: String,
    prefer_qn: i64,
    prefer_codec: String,
    added_at: String,
}

/// 下载管理器：包装 TaskQueue，记录 id → 标题映射
pub struct DownloadManager {
    queue: TaskQueue,
    meta: Mutex<std::collections::HashMap<u64, TaskMeta>>,
}

impl DownloadManager {
    pub fn new() -> Self {
        Self {
            // 并发 2：与 CLI 批量模式一致，太高会触发 B 站风控
            queue: TaskQueue::new(2),
            meta: Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// 提交任务；返回任务 id
    pub fn submit(&self, job: GuiJob, title: String) -> anyhow::Result<u64> {
        let meta = TaskMeta {
            title: title.clone(),
            bvid: job.bvid.clone(),
            cid: job.cid_cell.clone(),
            kind: job.kind_label.clone(),
            prefer_qn: job.prefer_qn,
            prefer_codec: job.prefer_codec.clone(),
            added_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        };
        let spec = TaskSpec::new(title.clone(), PathBuf::from("."));
        let id = self.queue.submit(spec, move |reporter, cancel| {
            let job = job.clone();
            async move {
                run_gui_download(&job, &reporter, cancel).await
            }
        });
        self.meta.lock().unwrap().insert(id, meta);
        Ok(id)
    }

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
                    bvid: m.as_ref().map(|m| m.bvid.clone()).unwrap_or_default(),
                    cid: m.as_ref().map(|m| *m.cid.lock().unwrap()).unwrap_or(0),
                    kind: m.as_ref().map(|m| m.kind.clone()).unwrap_or_default(),
                    prefer_qn: m.as_ref().map(|m| m.prefer_qn).unwrap_or(0),
                    prefer_codec: m.as_ref().map(|m| m.prefer_codec.clone()).unwrap_or_default(),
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
                }
            })
            .collect()
    }

    pub fn cancel(&self, id: u64) -> bool {
        self.queue.cancel(id)
    }

    pub fn pause(&self, id: u64) -> bool {
        self.queue.pause(id)
    }

    pub fn resume(&self, id: u64) -> bool {
        self.queue.resume(id)
    }

    pub fn retry(&self, id: u64) -> bool {
        self.queue.retry(id)
    }

    /// 移除一条终态任务记录。
    pub fn remove(&self, id: u64) -> bool {
        if self.queue.remove(id) {
            self.meta.lock().unwrap().remove(&id);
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
        on_conflict,
        cover_url,
    } = job;

    let mut client = BiliClient::new_with_fingerprint().await?;
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    if cfg.is_logged_in() {
        client.set_cookie(cfg.cookie.clone());
        // 刷新会员状态：与解析一致，决定 playurl 能否拿到 4K/HDR/杜比
        if let Ok(Some(_nav)) = client.get_nav().await {}
    }
    client.refresh_wbi_keys().await?;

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

    let style = NameStyle {
        template: template.clone(),
        folder: folder.clone(),
        base_dir: base_dir.clone(),
        ctx: NamingContext { cid: real_cid, ..ctx.clone() },
    };

    reporter.set_stage(Stage::Queued);
    let play = client.get_playurl(bvid, real_cid).await?;
    let video = play
        .select_video(*prefer_qn, prefer_codec)
        .ok_or_else(|| anyhow::anyhow!("{bvid}: 没有可用的视频流"))?
        .clone();
    let audio = play.best_audio().cloned();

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
    tokio::fs::remove_file(&tmp_video).await.ok();
    tokio::fs::remove_file(&tmp_audio).await.ok();

    // 附加内容（封面/NFO/弹幕），与 CLI save_sidecar 一致；单项失败只警告
    if cfg.save_cover && !cover_url.trim().is_empty() {
        let cover_dest = out_dir.join(format!("{stem}.jpg"));
        let url = bili_content::normalize_cover_url(cover_url);
        if let Err(e) = bili_content::download_cover(&url, &cover_dest).await {
            eprintln!("⚠️ 封面下载失败: {e:#}");
        }
    }
    if cfg.write_nfo || cfg.save_danmaku {
        // 附加内容需要完整视频信息（NFO）与 cid（弹幕），按需补拉
        match client.get_video_info(bvid).await {
            Ok(info) => {
                if cfg.write_nfo {
                    let nfo_dest = out_dir.join(format!("{stem}.nfo"));
                    if let Err(e) = bili_content::write_nfo(&info, &nfo_dest).await {
                        eprintln!("⚠️ NFO 写入失败: {e:#}");
                    }
                }
                if cfg.save_danmaku {
                    let xml_dest = out_dir.join(format!("{stem}.xml"));
                    match bili_content::download_danmaku(info.cid, &xml_dest).await {
                        Ok(n) if n > 0 => {
                            // XML 转成可挂载的 ASS 字幕，XML 用完即删（与 CLI 一致）
                            match tokio::fs::read_to_string(&xml_dest).await {
                                Ok(text) => {
                                    match bili_content::parse_danmaku_xml(&text) {
                                        Ok(danmakus) => {
                                            let ass = bili_content::danmaku_to_ass(&danmakus);
                                            let ass_dest = out_dir.join(format!("{stem}.ass"));
                                            if let Err(e) = tokio::fs::write(&ass_dest, ass).await {
                                                eprintln!("⚠️ ASS 弹幕写入失败: {e}");
                                            }
                                        }
                                        Err(e) => eprintln!("⚠️ 弹幕 XML 解析失败: {e:#}"),
                                    }
                                    tokio::fs::remove_file(&xml_dest).await.ok();
                                }
                                Err(e) => eprintln!("⚠️ 读取弹幕 XML 失败: {e}"),
                            }
                        }
                        Ok(_) => {}
                        Err(e) => eprintln!("⚠️ 弹幕下载失败: {e:#}"),
                    }
                }
            }
            Err(e) => eprintln!("⚠️ 视频信息补拉失败（跳过附加内容）: {e:#}"),
        }
    }

    // 写下载记录。晚于落盘：中途失败的任务不进「已下载」列表；
    // 写失败只警告——视频已在磁盘上
    let vid = format!("{bvid}-{real_cid}");
    let rec = DownloadedRecord::new(
        ctx.uid,
        &ctx.upnn,
        &style.ctx.title,
        cover_url,
        bvid,
        dest.parent().unwrap_or(&dest),
        &vid,
    );
    // 每次成功重新 load + append：批量并发下不能共享同一个 History 实例
    match History::load() {
        Ok(mut h) => {
            if let Err(e) = h.append(rec) {
                eprintln!("⚠️ 下载记录写入失败（不影响文件）: {e:#}");
            }
        }
        Err(e) => eprintln!("⚠️ 读取历史失败（不影响文件）: {e:#}"),
    }

    reporter.report(grand, grand, 0.0);
    // TaskQueue 会把 Ok(()) 标记为 Done，这里不再手动 set_stage
    Ok(())
}
