// Bilidown Rust GUI 后端（Tauri 2）
//
// 命令一览：
// - 解析/下载：parse_video / download_start / dl_list / dl_pause / dl_resume / dl_cancel / dl_retry / dl_remove
// - 账号：login_generate / login_poll / import_cookie / whoami / logout
// - 设置：get_settings / set_setting
// - 历史：history_list / history_export / history_import / open_path
// - 更新：check_update / open_url
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod download;
mod logging;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bili_api::{BiliClient, LoginClient, PollState};
use bili_core::naming::NamingContext;
use bili_core::{Config, DownloadKind};
use bili_store::History;
use serde::Serialize;
use tauri::Manager;

use download::{default_stem_template, out_root, DownloadManager, GuiJob};

// ---------- 错误分类 + 日志（P1-8） ----------

/// 把原始错误文本记入日志并转成面向用户的分类文案。
fn fail_raw(context: &str, raw: &str) -> String {
    logging::error(&format!("{context}: {raw}"));
    bili_core::user_error::classify(raw)
}

/// anyhow 错误：保留完整错误链。
fn fail(context: &str, e: anyhow::Error) -> String {
    fail_raw(context, &format!("{e:#}"))
}

/// 其它 Display 错误（io::Error / String 等）。
fn fail_display(context: &str, e: impl std::fmt::Display) -> String {
    fail_raw(context, &e.to_string())
}

// ---------- 解析 ----------

/// 解析结果每页条目数：大分P/大合集按页展示，也按页向后端取数据。
pub const PLAN_PAGE_SIZE: usize = 10;
/// 解析计划缓存有效期与最大条目数（只在用户查看/提交期间需要）。
const PLAN_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const PLAN_CACHE_MAX: usize = 32;

#[derive(Clone)]
struct CachedPlan {
    created: Instant,
    items: Vec<PlanDto>,
}

/// 解析计划缓存：`parse_video` 只返回第 1 页 + `parse_id`，
/// 翻页/提交时用 `parse_page` 按页取，不再一次性把几百几千条 JSON 推给前端。
#[derive(Default)]
pub struct ParseCache {
    inner: Mutex<std::collections::HashMap<String, CachedPlan>>,
    seq: std::sync::atomic::AtomicU64,
}

impl ParseCache {
    fn insert(&self, items: Vec<PlanDto>) -> String {
        let now = Instant::now();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let id = format!(
            "{:x}-{:x}",
            nanos,
            self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let mut map = self.inner.lock().unwrap();
        map.retain(|_, v| v.created.elapsed() < PLAN_CACHE_TTL);
        while map.len() >= PLAN_CACHE_MAX {
            let oldest = map.iter().min_by_key(|(_, v)| v.created).map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    map.remove(&k);
                }
                None => break,
            }
        }
        map.insert(id.clone(), CachedPlan { created: now, items });
        id
    }

    fn page(&self, id: &str, page: usize) -> Result<PlanPageDto, String> {
        if page == 0 {
            return Err("页码从 1 开始".to_string());
        }
        let mut map = self.inner.lock().unwrap();
        // 读取时也要校验 TTL：只在 insert 时清理的话，用户一直不解析新内容时
        // 旧计划不会被清理，过期后仍能翻页成功，和提示「30 分钟内有效」不一致。
        if map.get(id).is_some_and(|p| p.created.elapsed() >= PLAN_CACHE_TTL) {
            map.remove(id);
            return Err("解析结果已过期或不存在，请重新解析".to_string());
        }
        let plan = map
            .get(id)
            .ok_or_else(|| "解析结果已过期或不存在，请重新解析".to_string())?;
        let total = plan.items.len();
        let start = (page - 1).saturating_mul(PLAN_PAGE_SIZE);
        let items: Vec<PlanDto> =
            plan.items.iter().skip(start).take(PLAN_PAGE_SIZE).cloned().collect();
        Ok(PlanPageDto {
            parse_id: id.to_string(),
            page,
            page_size: PLAN_PAGE_SIZE,
            total_items: total,
            items,
        })
    }
}

/// 解析结果：结构化给前端渲染。
///
/// `items` 是统一后的下载计划（单视频 / 分P / 合集都归一成条目列表，
/// 合集会通过分页接口拉全集）的**第 1 页**，后续页用 `parse_id` +
/// `parse_page` 取。前端勾选后逐条提交 `download_start`。
#[derive(Debug, Serialize)]
pub struct ParseResult {
    pub bvid: String,
    pub title: String,
    pub up_name: String,
    pub up_uid: u64,
    pub duration: u64,
    pub cover_url: String,
    pub pubdate: i64,
    pub kind_label: String,
    pub season_title: String,
    /// 合集声明的总集数（非合集为 null）。
    pub declared_total: Option<usize>,
    /// 合集预览是否被服务端截断。
    pub truncated: bool,
    /// 分页取后续页的令牌（后端缓存，30 分钟内有效）。
    pub parse_id: String,
    /// 计划条目总数（跨页合计）。
    pub total_items: usize,
    /// 当前返回的页码（从 1 开始）。
    pub page: usize,
    /// 每页条目数。
    pub page_size: usize,
    /// 当前页条目（最多 `page_size` 条）。
    pub items: Vec<PlanDto>,
    /// 同组任务标识：合集 `season:<id>`、分P `multipart:<bvid>`、单视频 null。
    pub group_id: Option<String>,
    /// 同组展示用标题（合集名 / 视频标题）。
    pub group_title: String,
    /// 分组类型：collection / multipart / single。
    pub group_kind: String,
    /// 当前账号可选的画质列表（降序）。
    pub qualities: Vec<QualityDto>,
    /// 当前账号可选的音质列表（从高到低，qn 供偏好选择）。
    pub audios: Vec<QualityDto>,
}

/// 按页取解析计划的返回。
#[derive(Debug, Serialize)]
pub struct PlanPageDto {
    pub parse_id: String,
    pub page: usize,
    pub page_size: usize,
    pub total_items: usize,
    pub items: Vec<PlanDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanDto {
    pub index: usize,
    pub bvid: String,
    pub cid: u64,
    pub title: String,
    pub duration: u64,
    pub page: Option<u32>,
    pub episode: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct QualityDto {
    pub qn: i64,
    pub label: String,
    pub short: String,
}

#[tauri::command]
async fn parse_video(
    cache: tauri::State<'_, Arc<ParseCache>>,
    bv: String,
) -> Result<ParseResult, String> {
    logging::info(&format!("parse_video: {bv}"));
    parse_video_impl(&bv, &cache).await.map_err(|e| fail("解析视频", e))
}

#[tauri::command]
fn parse_page(
    cache: tauri::State<'_, Arc<ParseCache>>,
    parse_id: String,
    page: usize,
) -> Result<PlanPageDto, String> {
    cache.page(&parse_id, page)
}

async fn parse_video_impl(bv: &str, cache: &ParseCache) -> anyhow::Result<ParseResult> {
    let bvid = bili_api::resolve_bvid(bv).await?;
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    let mut client = BiliClient::new_with_fingerprint().await?;
    if cfg.is_logged_in() {
        client.set_cookie(cfg.cookie.clone());
        // 刷新会员状态：决定 playurl 能不能拿到 4K/HDR/杜比
        if let Ok(Some(_nav)) = client.get_nav().await {
            // nav 成功即已同步 is_vip
        }
    }
    client.ensure_wbi().await?;
    let info = client.get_video_info(&bvid).await?;

    // 下载计划：分P 优先，其次合集（分页拉全集），否则单视频（与 CLI/plan.rs 契约一致）
    let episodes = if info.pages.len() > 1 {
        None
    } else {
        match info.season.as_ref() {
            Some(s) => match client.get_season_archives(s.mid, s.id).await {
                Ok(list) if !list.is_empty() => Some(list),
                _ => None,
            },
            None => None,
        }
    };
    let plan = bili_core::plan::build(&info, episodes.as_deref(), bili_core::Selection::All);

    // 画质列表：用当前视频的 playurl 近似整部可选画质（未登录时服务端只给到 1080P）
    let play = client.get_playurl(&info.bvid, info.cid).await?;
    let qualities = play
        .available_qualities()
        .into_iter()
        .map(|qn| {
            let q = bili_core::VideoQuality::from_qn(qn);
            QualityDto {
                qn,
                label: q.label().to_string(),
                short: q.short_label().to_string(),
            }
        })
        .collect();
    let audios = play
        .available_audios()
        .into_iter()
        .map(|qn| {
            let q = bili_core::AudioQuality::from_qn(qn);
            QualityDto {
                qn,
                label: q.label().to_string(),
                short: q.short_label().to_string(),
            }
        })
        .collect();

    // 同组任务信息（任务页按 group_id 合并成堆叠卡片）
    let (group_kind, group_id, group_title) = match plan.kind {
        DownloadKind::Collection => {
            let title = info
                .season
                .as_ref()
                .map(|s| s.title.clone())
                .unwrap_or_else(|| info.title.clone());
            let id = info
                .season
                .as_ref()
                .map(|s| format!("season:{}", s.id))
                .unwrap_or_else(|| format!("collection:{}", info.bvid));
            ("collection", Some(id), title)
        }
        DownloadKind::MultiPart => (
            "multipart",
            Some(format!("multipart:{}", info.bvid)),
            info.title.clone(),
        ),
        DownloadKind::Single => ("single", None, info.title.clone()),
    };
    let all_items: Vec<PlanDto> = plan
        .items
        .iter()
        .map(|it| PlanDto {
            index: it.index,
            bvid: it.bvid.clone(),
            cid: it.cid,
            title: it.title.clone(),
            duration: it.duration,
            page: it.page,
            episode: it.episode,
        })
        .collect();
    let total_items = all_items.len();
    let items: Vec<PlanDto> = all_items.iter().take(PLAN_PAGE_SIZE).cloned().collect();
    let parse_id = cache.insert(all_items);

    Ok(ParseResult {
        season_title: info
            .season
            .as_ref()
            .map(|s| s.title.clone())
            .unwrap_or_default(),
        bvid: info.bvid.clone(),
        title: info.title.clone(),
        up_name: info.up_name.clone(),
        up_uid: info.up_uid,
        duration: info.duration,
        cover_url: info.cover_url.clone(),
        pubdate: info.pubdate,
        kind_label: plan.kind.label().to_string(),
        declared_total: plan.declared_total,
        truncated: plan.is_truncated(),
        parse_id,
        total_items,
        page: 1,
        page_size: PLAN_PAGE_SIZE,
        items,
        group_id,
        group_title,
        group_kind: group_kind.to_string(),
        qualities,
        audios,
    })
}

// ---------- 下载 ----------

/// 解析界面传入的画质偏好：
/// - `< 0`：界面选了「自动（最高画质）」→ 强制 0（由 bili-api select_video 按当前登录态取最高）；
/// - `0`：「跟随设置」→ 使用设置页的 `prefer_qn`；
/// - `> 0`：指定画质 qn。
fn resolve_prefer_qn(prefer_qn: i64, config_qn: i64) -> i64 {
    if prefer_qn < 0 {
        0
    } else if prefer_qn != 0 {
        prefer_qn
    } else {
        config_qn
    }
}

/// 提交下载：一条计划项一个任务。
///
/// 命名上下文的取值语义与 CLI `naming_ctx` 一致：
/// - `%title%`：单视频/分P = 视频总标题；合集 = 单集名；
/// - `%part%`：仅分P有值；`%season%`：合集名（否则退回视频标题）。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn download_start(
    state: tauri::State<'_, Arc<DownloadManager>>,
    bvid: String,
    cid: u64,
    index: usize,
    kind: String,
    video_title: String,
    season_title: String,
    item_title: String,
    up_name: String,
    up_uid: u64,
    cover_url: String,
    pubdate: i64,
    prefer_qn: i64,
    prefer_codec: String,
    prefer_audio_qn: i64,
    // 同组标识（合集 `season:<id>` / 分P `multipart:<bvid>`；单视频传 null）
    group_id: Option<String>,
    // 同组展示标题（合集名 / 视频标题）
    group_title: Option<String>,
    // 分组类型：collection / multipart / single
    group_kind: Option<String>,
) -> Result<u64, String> {
    let kind = match kind.as_str() {
        "multipart" => DownloadKind::MultiPart,
        "collection" => DownloadKind::Collection,
        _ => DownloadKind::Single,
    };
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    let qn = resolve_prefer_qn(prefer_qn, cfg.prefer_qn);
    let codec = if !prefer_codec.is_empty() {
        prefer_codec
    } else {
        cfg.prefer_codec.clone()
    };
    let audio_qn = if prefer_audio_qn != 0 {
        prefer_audio_qn
    } else {
        cfg.prefer_audio_qn
    };

    let season = if season_title.trim().is_empty() {
        video_title.clone()
    } else {
        season_title
    };
    let ctx_title = match kind {
        DownloadKind::Collection => {
            if item_title.trim().is_empty() {
                format!("{}_E{index:02}", season)
            } else {
                item_title.clone()
            }
        }
        _ => video_title.clone(),
    };
    let ctx = NamingContext {
        title: ctx_title.clone(),
        season,
        upnn: up_name,
        uid: up_uid,
        bv: bvid.clone(),
        cid,
        index,
        vqn: String::new(),
        aqn: String::new(),
        vtype: kind.label().to_string(),
        part: if kind == DownloadKind::MultiPart {
            item_title
        } else {
            String::new()
        },
        pubdate: Some(pubdate),
    };
    // 模板：配置为空 = 按类型自动（与 CLI item_style 一致）
    let template = if cfg.file_template.trim().is_empty() {
        default_stem_template(kind).to_string()
    } else {
        cfg.file_template.clone()
    };
    let job = GuiJob {
        bvid,
        cid,
        cid_cell: Arc::new(std::sync::Mutex::new(cid)),
        kind_label: kind.label().to_string(),
        ctx,
        template,
        folder: cfg.folder_template.clone(),
        base_dir: out_root(),
        prefer_qn: qn,
        prefer_codec: codec,
        prefer_audio_qn: audio_qn,
        on_conflict: cfg.on_conflict.clone(),
        cover_url,
        group_id,
        group_title: group_title.unwrap_or_default(),
        group_kind: group_kind.unwrap_or_default(),
    };
    let display_title = match kind {
        DownloadKind::MultiPart => format!("{ctx_title} P{index:02}"),
        _ => ctx_title,
    };
    state.submit(job, display_title).map_err(|e| fail("提交下载任务", e))
}

#[tauri::command]
fn dl_list(state: tauri::State<'_, Arc<DownloadManager>>) -> Vec<download::TaskDto> {
    state.snapshot()
}

#[tauri::command]
fn dl_cancel(state: tauri::State<'_, Arc<DownloadManager>>, id: u64) -> bool {
    state.cancel(id)
}

#[tauri::command]
fn dl_pause(state: tauri::State<'_, Arc<DownloadManager>>, id: u64) -> bool {
    state.pause(id)
}

// 注意：resume/retry 内部会 tokio::spawn 重新排队，必须是 async 命令
// （运行在 Tauri 的 tokio runtime 上下文）；同步命令跑在主线程，
// tokio::spawn 会 panic "there is no reactor running" 并跨 FFI abort 整个程序。
#[tauri::command]
async fn dl_resume(
    state: tauri::State<'_, Arc<DownloadManager>>,
    id: u64,
) -> Result<bool, String> {
    Ok(state.resume(id))
}

#[tauri::command]
async fn dl_retry(
    state: tauri::State<'_, Arc<DownloadManager>>,
    id: u64,
) -> Result<bool, String> {
    Ok(state.retry(id))
}

#[tauri::command]
fn dl_remove(state: tauri::State<'_, Arc<DownloadManager>>, id: u64) -> bool {
    state.remove(id)
}

/// 批量任务命令的结果：成功生效数 / 未生效数（含状态不允许、id 不存在等）。
#[derive(Debug, Serialize)]
pub struct BatchResultDto {
    pub ok: usize,
    pub fail: usize,
}

/// 任务分组卡片的一次性批量命令（`pause` / `resume` / `cancel` / `retry` / `remove`）。
/// 只做一次 IPC 往返、只写一次 tasks.json；单项独立成败，由调用方汇总提示。
/// 必须是 async 命令：resume/retry 内部会 tokio::spawn（同步命令会在主线程 panic）。
#[tauri::command]
async fn dl_batch(
    state: tauri::State<'_, Arc<DownloadManager>>,
    ids: Vec<u64>,
    op: String,
) -> Result<BatchResultDto, String> {
    let (ok, fail) = state.batch(&ids, &op);
    Ok(BatchResultDto { ok, fail })
}

// ---------- 账号 ----------

#[derive(Debug, Serialize)]
pub struct QrDto {
    /// 轮询用 key。
    pub key: String,
    /// 二维码 SVG（前端 v-html 直接渲染）。
    pub svg: String,
}

/// 生成登录二维码：passport generate + 本地渲染成 SVG。
#[tauri::command]
async fn login_generate() -> Result<QrDto, String> {
    let login = LoginClient::new().map_err(|e| fail("生成登录二维码", e))?;
    let qr = login.generate().await.map_err(|e| fail("生成登录二维码", e))?;
    let code = qrcode::QrCode::new(qr.url.as_bytes())
        .map_err(|e| fail_display("二维码编码失败", e))?;
    let svg = code
        .render::<qrcode::render::svg::Color>()
        .module_dimensions(8, 8)
        .build();
    Ok(QrDto {
        key: qr.qrcode_key,
        svg,
    })
}

#[derive(Debug, Serialize)]
pub struct LoginPollDto {
    /// waiting / scanned / success / expired
    pub state: String,
    pub uid: u64,
    pub uname: String,
    pub is_vip: bool,
}

/// 轮询一次登录状态；成功时把 Cookie 写入本地配置。
#[tauri::command]
async fn login_poll(key: String) -> Result<LoginPollDto, String> {
    let login = LoginClient::new().map_err(|e| fail("登录轮询", e))?;
    let st = login.poll_once(&key).await.map_err(|e| fail("登录轮询", e))?;
    match st {
        PollState::Success { cookie, mid } => {
            let mut cfg = Config::load_robust().map_err(|e| fail("保存登录配置", e))?.0;
            cfg.set_login(&cookie, mid);
            cfg.save_robust().map_err(|e| fail("保存登录配置", e))?;
            bili_api::clear_nav_cache();
            // 顺手校验一次并拿昵称（失败不影响登录结果）
            let mut client = BiliClient::new().map_err(|e| format!("{e:#}"))?;
            client.set_cookie(&cookie);
            let (uname, is_vip) = client
                .get_nav()
                .await
                .ok()
                .flatten()
                .map(|n| (n.uname, n.is_vip))
                .unwrap_or_default();
            Ok(LoginPollDto {
                state: "success".into(),
                uid: mid,
                uname,
                is_vip,
            })
        }
        PollState::Waiting => Ok(LoginPollDto {
            state: "waiting".into(),
            uid: 0,
            uname: String::new(),
            is_vip: false,
        }),
        PollState::Scanned => Ok(LoginPollDto {
            state: "scanned".into(),
            uid: 0,
            uname: String::new(),
            is_vip: false,
        }),
        PollState::Expired => Ok(LoginPollDto {
            state: "expired".into(),
            uid: 0,
            uname: String::new(),
            is_vip: false,
        }),
    }
}

#[derive(Debug, Serialize)]
pub struct MeDto {
    pub logged_in: bool,
    pub uid: u64,
    pub uname: String,
    pub is_vip: bool,
    pub level: i64,
}

/// 当前登录状态（nav 校验，能发现 Cookie 已失效）。
#[tauri::command]
async fn whoami() -> Result<MeDto, String> {
    let (cfg, _) = Config::load_robust().map_err(|e| fail("读取配置", e))?;
    if !cfg.is_logged_in() {
        return Ok(MeDto {
            logged_in: false,
            uid: 0,
            uname: String::new(),
            is_vip: false,
            level: 0,
        });
    }
    let mut client = BiliClient::new().map_err(|e| fail_display("校验登录状态", e))?;
    client.set_cookie(cfg.cookie.clone());
    match client.get_nav().await.map_err(|e| fail_display("校验登录状态", e))? {
        Some(nav) => Ok(MeDto {
            logged_in: true,
            uid: nav.mid,
            uname: nav.uname,
            is_vip: nav.is_vip,
            level: nav.level,
        }),
        // Cookie 存在但已失效：视为未登录，由前端引导重新扫码
        None => Ok(MeDto {
            logged_in: false,
            uid: 0,
            uname: String::new(),
            is_vip: false,
            level: 0,
        }),
    }
}

/// 退出登录：清除本地 Cookie（保留其它设置）。
#[tauri::command]
fn logout() -> Result<(), String> {
    let (mut cfg, path) = Config::load_robust().map_err(|e| fail("退出登录", e))?;
    cfg.clear_login();
    cfg.save_to(&path).map_err(|e| fail("退出登录", e))?;
    bili_api::clear_nav_cache();
    Ok(())
}

/// 把用户粘贴的 Cookie 文本规整成单行 `k=v; k=v` 形式。
///
/// 浏览器里整行复制通常带 `Cookie:` 前缀或换行，直接塞进 Cookie 请求头会非法。
fn normalize_cookie_text(raw: &str) -> Result<String, String> {
    let mut pairs: Vec<String> = Vec::new();
    let mut has_sess = false;
    for piece in raw.split(|c| c == ';' || c == '\n' || c == '\r') {
        let p = piece.trim();
        let p = p
            .strip_prefix("Cookie:")
            .or_else(|| p.strip_prefix("cookie:"))
            .unwrap_or(p)
            .trim();
        let Some((name, value)) = p.split_once('=') else { continue };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() {
            continue;
        }
        if name == "SESSDATA" && !value.is_empty() {
            has_sess = true;
        }
        pairs.push(format!("{name}={value}"));
    }
    if !has_sess {
        return Err("未找到 SESSDATA：请复制 B 站登录后的完整 Cookie 请求头（浏览器开发者工具 → Network → 请求头 → Cookie）".into());
    }
    Ok(pairs.join("; "))
}

/// 导入 Cookie 登录：校验通过后写入配置，返回账号信息。
#[tauri::command]
async fn import_cookie(cookie: String) -> Result<MeDto, String> {
    let normalized = normalize_cookie_text(&cookie)?;
    bili_api::clear_nav_cache();
    let mut client = BiliClient::new().map_err(|e| fail_display("导入 Cookie", e))?;
    client.set_cookie(normalized.clone());
    match client.get_nav().await.map_err(|e| fail_display("校验 Cookie", e))? {
        Some(nav) => {
            let mut cfg = Config::load_robust().map_err(|e| fail("保存登录配置", e))?.0;
            cfg.set_login(&normalized, nav.mid);
            cfg.save_robust().map_err(|e| fail("保存登录配置", e))?;
            Ok(MeDto {
                logged_in: true,
                uid: nav.mid,
                uname: nav.uname,
                is_vip: nav.is_vip,
                level: nav.level,
            })
        }
        None => Err("Cookie 无效或已失效（B 站登录校验未通过）".into()),
    }
}

// ---------- 设置 ----------

#[derive(Debug, Serialize)]
pub struct SettingItem {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Serialize)]
pub struct SettingsDto {
    pub config_path: String,
    pub logged_in: bool,
    pub uid: u64,
    pub items: Vec<SettingItem>,
}

#[tauri::command]
fn get_settings() -> Result<SettingsDto, String> {
    let (cfg, path) = Config::load_robust().map_err(|e| fail("读取设置", e))?;
    Ok(SettingsDto {
        config_path: path.display().to_string(),
        logged_in: cfg.is_logged_in(),
        uid: cfg.mid,
        items: cfg
            .list_settings()
            .into_iter()
            .map(|(k, v)| SettingItem {
                key: k.to_string(),
                value: v,
            })
            .collect(),
    })
}

/// 设置单项（白名单校验在 Config::set_setting），并即时应用网络/队列相关设置。
#[tauri::command]
fn set_setting(
    key: String,
    value: String,
    state: tauri::State<'_, Arc<DownloadManager>>,
) -> Result<(), String> {
    let (mut cfg, path) = Config::load_robust().map_err(|e| fail("保存设置", e))?;
    if !cfg.set_setting(&key, &value) {
        return Err(format!("无法设置 {key}={value}：键不存在或值非法"));
    }
    cfg.save_to(&path).map_err(|e| fail("保存设置", e))?;
    // 即时生效（不必重启）：代理写入全局网络设置，限速写入全局令牌桶，
    // 队列并发直接调整任务队列闸门。
    match key.as_str() {
        "proxy" => bili_core::net::set_proxy(&cfg.proxy),
        "speed_limit_kib" => {
            downloader::set_global_speed_limit(cfg.speed_limit_kib.saturating_mul(1024))
        }
        "queue_concurrency" => state.set_queue_concurrency(cfg.queue_concurrency),
        _ => {}
    }
    Ok(())
}

/// 恢复默认设置：保留登录态（cookie/mid/login_at），其余全部回到 Config::default()，
/// 并即时应用网络/限速/队列并发相关设置。
#[tauri::command]
fn reset_settings(state: tauri::State<'_, Arc<DownloadManager>>) -> Result<(), String> {
    let (cfg, path) = Config::load_robust().map_err(|e| fail("恢复默认设置", e))?;
    let mut def = Config::default();
    def.cookie = cfg.cookie;
    def.mid = cfg.mid;
    def.login_at = cfg.login_at;
    def.save_to(&path).map_err(|e| fail("恢复默认设置", e))?;
    bili_core::net::set_proxy(&def.proxy);
    downloader::set_global_speed_limit(def.speed_limit_kib.saturating_mul(1024));
    state.set_queue_concurrency(def.queue_concurrency);
    Ok(())
}

// ---------- 历史 ----------

#[derive(Debug, Serialize)]
pub struct RecordDto {
    pub uid: String,
    pub upname: String,
    pub title: String,
    pub pic: String,
    pub bv: String,
    pub path: String,
    pub down_date: String,
    pub vid: String,
    /// 下载产物完整路径（旧记录可能为空：回退为打开目录）。
    pub file: String,
}

#[derive(Debug, Serialize)]
pub struct HistoryListDto {
    pub total: usize,
    pub path: String,
    /// 最新在前的记录列表。
    pub records: Vec<RecordDto>,
}

#[tauri::command]
fn history_list(limit: Option<usize>) -> Result<HistoryListDto, String> {
    let h = History::load().map_err(|e| fail("读取历史", e))?;
    let total = h.records.len();
    let limit = limit.unwrap_or(200).min(total.max(1));
    let start = total.saturating_sub(limit);
    let records = h.records[start..]
        .iter()
        .rev()
        .map(|r| RecordDto {
            uid: r.uid.clone(),
            upname: r.upname.clone(),
            title: r.title.clone(),
            pic: r.pic.clone(),
            bv: r.bv.clone(),
            path: r.path.clone(),
            down_date: r.down_date.clone(),
            vid: r.vid.clone(),
            file: r.file.clone(),
        })
        .collect();
    Ok(HistoryListDto {
        total,
        path: h.path().display().to_string(),
        records,
    })
}

/// 桌面目录：优先 OneDrive 重定向，其次用户目录 Desktop（与 CLI desktop_dir 一致）。
fn desktop_dir() -> PathBuf {
    let home = std::env::var("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    for candidate in [home.join("OneDrive").join("Desktop"), home.join("Desktop")] {
        if candidate.is_dir() {
            return candidate;
        }
    }
    home.join("Desktop")
}

/// 导出下载记录为原版兼容的 `.bilidownexport`；默认写到桌面。
/// 返回实际写入路径。
#[tauri::command]
fn history_export(dest: Option<String>) -> Result<String, String> {
    let h = History::load().map_err(|e| fail("导出历史", e))?;
    if h.records.is_empty() {
        return Err("没有可导出的记录（历史为空）".into());
    }
    let dest = match dest {
        Some(p) if !p.trim().is_empty() => absolutize(p.trim())?,
        _ => {
            let ts = chrono::Local::now().format("%Y-%m-%d %H%M%S");
            desktop_dir().join(format!("bilidown_export_{ts}.bilidownexport"))
        }
    };
    let text = bili_store::export_bilidown(&h.records).map_err(|e| fail("导出历史", e))?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(&dest, text.as_bytes())
        .map_err(|e| fail_display("写入导出文件", format!("写入失败（{}）: {e}", dest.display())))?;
    Ok(dest.display().to_string())
}

/// 导入原版 `.bilidownexport`（按 vid 去重），返回新增条数。
#[tauri::command]
fn history_import(path: String) -> Result<usize, String> {
    let path = absolutize(path.trim())?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| fail_display("读取导入文件", format!("读取文件失败（{}）: {e}", path.display())))?;
    let incoming = bili_store::import_bilidown(&text).map_err(|e| fail("导入历史", e))?;
    let mut h = History::load().map_err(|e| fail("导入历史", e))?;
    h.merge(incoming).map_err(|e| fail("导入历史", e))
}

/// 从本地历史移除一条记录（按 vid），**不删除已下载的文件**。
#[tauri::command]
fn history_remove(vid: String) -> Result<bool, String> {
    let mut h = History::load().map_err(|e| fail("读取历史", e))?;
    h.remove_by_vid(&vid).map_err(|e| fail("移除历史记录", e))
}

/// 用资源管理器打开路径（文件则在所在目录选中该文件）。
///
/// 用 ShellExecuteW 而不是 `std::process::Command("explorer")`：
/// - `/select,"<path>"` 必须原样进入 explorer 的命令行。Command 会把含空格的
///   整个参数再包一层引号（`"/select,C:\a b\x.mp4"`），explorer 解析失败时
///   不会报错，而是退回默认文件夹（用户看到"点了没反应/打开错目录"）。
/// - ShellExecuteW 的 lpParameters 是原始参数字符串，写什么 explorer 就收到什么。
///
/// 幂等防抖：同一路径在 OPEN_PATH_DEBOUNCE 内重复请求（双击、多入口连点）
/// 只真正打开一次，后续请求直接返回成功，避免弹出多个资源管理器窗口。
const OPEN_PATH_DEBOUNCE: Duration = Duration::from_millis(1500);

/// 最近一次成功打开的 `(路径, 时间)`；全局锁同时把并发调用串行化，
/// 保证「检查—打开—记录」是原子的。
static OPEN_PATH_GUARD: OnceLock<Mutex<Option<(PathBuf, Instant)>>> = OnceLock::new();

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    let p = absolutize(&path)?;
    if !p.exists() {
        return Err(format!("路径不存在: {}", p.display()));
    }
    let guard = OPEN_PATH_GUARD.get_or_init(|| Mutex::new(None));
    let mut last = guard.lock().map_err(|_| "打开路径状态锁异常".to_string())?;
    if let Some((prev, at)) = last.as_ref() {
        if *prev == p && at.elapsed() < OPEN_PATH_DEBOUNCE {
            // 幂等：刚打开过同一路径，吞掉重复点击
            return Ok(());
        }
    }
    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        // 在独立线程里调用 ShellExecuteW（避免占用/干扰 WebView2 调用线程）；
        // 对文件用 explorer.exe + /select,"path" 原始参数，对目录直接打开目录。
        let target = p.clone();
        let code = std::thread::spawn(move || -> isize {
            let operation = HSTRING::from("open");
            let result = if target.is_file() {
                let file = HSTRING::from("explorer.exe");
                let params = HSTRING::from(format!("/select,\"{}\"", target.display()));
                unsafe { ShellExecuteW(None, &operation, &file, &params, None, SW_SHOWNORMAL) }
            } else {
                let file = HSTRING::from(target.as_os_str().to_string_lossy().as_ref());
                unsafe { ShellExecuteW(None, &operation, &file, PCWSTR::null(), None, SW_SHOWNORMAL) }
            };
            result.0 as isize
        })
        .join()
        .map_err(|_| "Shell 线程异常退出".to_string())?;
        if code > 32 {
            *last = Some((p, Instant::now()));
            Ok(())
        } else {
            Err(format!("打开失败（ShellExecute 返回值 {code}）"))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        Err("当前平台不支持".into())
    }
}

// ---------- 更新检查（P1-7） ----------

/// 检查 GitHub Releases 上是否有新版本。
/// 失败（断网、暂无 Release、限流）返回面向用户的文案，由调用方决定是否提示；
/// 不自动下载安装包：绿色版由用户手动下载解压覆盖。
#[tauri::command]
async fn check_update() -> Result<bili_api::update::UpdateInfo, String> {
    bili_api::update::check().await.map_err(|e| {
        let msg = format!("无法检查更新：{e:#}");
        logging::info(&msg);
        msg
    })
}

/// 打开外部链接（仅 http/https，供「检查更新 → 打开下载页」等使用）。
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("仅支持打开 http/https 链接".into());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c == '"') {
        return Err("链接包含非法字符".into());
    }
    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let target = trimmed.to_string();
        let code = std::thread::spawn(move || -> isize {
            let operation = HSTRING::from("open");
            let file = HSTRING::from(target.as_str());
            unsafe { ShellExecuteW(None, &operation, &file, PCWSTR::null(), None, SW_SHOWNORMAL) }
                .0 as isize
        })
        .join()
        .map_err(|_| "Shell 线程异常退出".to_string())?;
        if code > 32 {
            Ok(())
        } else {
            Err(format!("打开链接失败（ShellExecute 返回值 {code}）"))
        }
    }
    #[cfg(not(windows))]
    {
        Err("当前平台不支持".into())
    }
}

/// 把用户/对话框来的路径规整为绝对路径并去掉首尾引号与空白。
fn absolutize(raw: &str) -> Result<PathBuf, String> {
    let cleaned = raw.trim().trim_matches('"').trim();
    if cleaned.is_empty() {
        return Err("路径为空".into());
    }
    std::path::absolute(cleaned).map_err(|e| format!("路径无效（{cleaned}）: {e}"))
}

/// 前端挂载完成后调用：显示主窗口。
/// 窗口创建时是隐藏的（visible(false)），避免 WebView2 初始化期间用户看到
/// 空白窗口；等 Vue 挂载完成、界面可渲染后再显示，消除启动白屏。
#[tauri::command]
fn ui_ready(window: tauri::WebviewWindow) -> Result<(), String> {
    let r = window.show().map_err(|e| e.to_string());
    match &r {
        Ok(()) => logging::info("界面就绪，主窗口已显示"),
        Err(e) => logging::error(&format!("显示主窗口失败: {e}")),
    }
    r
}

// ---------- 日志（P1-8） ----------

/// 日志目录（前端「设置 → 日志」展示与打开）。
#[tauri::command]
fn log_dir_path() -> String {
    logging::log_dir().to_string_lossy().into_owned()
}

/// 打开日志目录（复用 open_path：路径幂等防抖 + ShellExecuteW）。
#[tauri::command]
fn open_log_dir() -> Result<(), String> {
    open_path(logging::log_dir().to_string_lossy().into_owned())
}

/// 关窗确认：有未完成任务（下载中/排队/已暂停）时弹原生确认框。
/// 返回 true 表示允许退出（任务已持久化），false 表示留在应用继续下载。
fn confirm_close(active: usize, paused: usize) -> bool {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO,
        };
        let mut text = format!("还有 {} 个任务正在下载或排队", active);
        if paused > 0 {
            text.push_str(&format!("，{} 个任务已暂停", paused));
        }
        text.push_str(
            "。\n\n退出后任务会保留，下次启动自动继续未完成的任务（已暂停的保持暂停）。\n\n确定要退出吗？",
        );
        let text = HSTRING::from(text);
        let title = HSTRING::from("Bilidown Rust");
        let result = unsafe {
            MessageBoxW(None, &text, &title, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2)
        };
        result == IDYES
    }
    #[cfg(not(windows))]
    {
        let _ = (active, paused);
        true
    }
}

// ---------- 工具：手动混流 / 音频转 MP3（补 mix 入口） ----------

#[tauri::command]
async fn mix_files(video: String, audio: String, output: String) -> Result<String, String> {
    let v = absolutize(&video).map_err(|e| format!("{e:#}"))?;
    let a = absolutize(&audio).map_err(|e| format!("{e:#}"))?;
    let out = absolutize(&output).map_err(|e| format!("{e:#}"))?;
    if !v.is_file() {
        return Err(format!("视频文件不存在：{}", v.display()));
    }
    if !a.is_file() {
        return Err(format!("音频文件不存在：{}", a.display()));
    }
    if out == v || out == a {
        // 与 CLI mix 一致：输出不能等于任一输入，避免覆盖源文件
        return Err("输出文件不能与输入相同（会覆盖源文件）".into());
    }
    if let Some(parent) = out.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    let muxer = downloader::Muxer::resolve(Some(Path::new(&cfg.ffmpeg_path)))
        .map_err(|e| fail("手动混流", e))?;
    muxer
        .mux(&v, Some(&a), &out, |_| {})
        .await
        .map_err(|e| fail("手动混流", e))?;
    Ok(out.display().to_string())
}

#[tauri::command]
async fn extract_audio_file(input: String, output: String) -> Result<String, String> {
    let src = absolutize(&input).map_err(|e| format!("{e:#}"))?;
    let out = absolutize(&output).map_err(|e| format!("{e:#}"))?;
    if !src.is_file() {
        return Err(format!("输入文件不存在：{}", src.display()));
    }
    if out == src {
        return Err("输出文件不能与输入相同（会覆盖源文件）".into());
    }
    if let Some(parent) = out.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    let muxer = downloader::Muxer::resolve(Some(Path::new(&cfg.ffmpeg_path)))
        .map_err(|e| fail("提取 MP3", e))?;
    muxer
        .extract_audio(&src, &out, |_| {})
        .await
        .map_err(|e| fail("提取 MP3", e))?;
    Ok(out.display().to_string())
}

/// 读取当前进程令牌的完整性级别 RID（Medium = 0x2000，Low = 0x1000）。
#[cfg(windows)]
fn process_integrity_rid() -> Option<u32> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
        TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut len);
        if len == 0 {
            let _ = CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let got = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            len,
            &mut len,
        );
        let _ = CloseHandle(token);
        got.ok()?;
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(label.Label.Sid, (count - 1) as u32))
    }
}

/// 启动自检（P1-12）：若进程以低完整性级别运行（常见于 exe 从低完整性标签的目录复制/解压而来），
/// explorer 会被拒绝初始化（ShellExecuteW 返回 5 / 子进程 0xC0000142，「打开目录」无反应）。
/// 检测到后尝试用 icacls 把 exe 的标签设为 Medium（重启后生效），并记录日志。
#[cfg(windows)]
fn ensure_medium_integrity() {
    const SECURITY_MANDATORY_MEDIUM_RID: u32 = 0x2000;
    let Some(rid) = process_integrity_rid() else { return };
    if rid >= SECURITY_MANDATORY_MEDIUM_RID {
        return;
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return,
    };
    logging::warn(&format!(
        "程序以低完整性级别运行（RID={rid:#x}），这会导致「打开目录」无反应；尝试把 {} 的完整性标签设为 Medium",
        exe.display()
    ));
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    match std::process::Command::new("icacls")
        .arg(&exe)
        .arg("/setintegritylevel")
        .arg("Medium")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) if o.status.success() => {
            logging::warn("已把 exe 的完整性标签设为 Medium，重启程序后生效")
        }
        Ok(o) => logging::warn(&format!(
            "设置完整性标签失败: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => logging::warn(&format!("调用 icacls 失败: {e}")),
    }
}

fn main() {
    logging::init();
    #[cfg(windows)]
    ensure_medium_integrity();
    // 启动时就应用代理与全局下载限速（配置可能来自上次会话）。
    if let Ok((cfg, _)) = Config::load_robust() {
        bili_core::net::set_proxy(&cfg.proxy);
        downloader::set_global_speed_limit(cfg.speed_limit_kib.saturating_mul(1024));
    }
    let mgr = Arc::new(DownloadManager::new());
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(mgr.clone())
        .manage(Arc::new(ParseCache::default()))
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let mgr = window.state::<Arc<DownloadManager>>();
                let (active, paused) = mgr.unfinished_counts();
                if active > 0 || paused > 0 {
                    if confirm_close(active, paused) {
                        // 退出前把最新进度落盘，下次启动继续
                        mgr.persist_now();
                    } else {
                        api.prevent_close();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            parse_video,
            parse_page,
            download_start,
            dl_list,
            dl_pause,
            dl_resume,
            dl_cancel,
            dl_retry,
            dl_remove,
            dl_batch,
            login_generate,
            login_poll,
            import_cookie,
            whoami,
            logout,
            get_settings,
            set_setting,
            reset_settings,
            history_list,
            history_export,
            history_import,
            history_remove,
            open_path,
            mix_files,
            extract_audio_file,
            log_dir_path,
            open_log_dir,
            check_update,
            open_url,
            ui_ready
        ])
        .setup(move |app| {
            // WebView2 user data folder 显式放在 exe 旁：
            // 某些环境（受限 ACL/策略）下 %LOCALAPPDATA% 里的 user data dir 会让
            // WebView2 browser 子进程创建失败（E_UNEXPECTED / os error 5）。
            // exe 旁目录已验证可靠，且便携软件本就不该污染 AppData。
            use tauri::WebviewWindowBuilder;
            let exe_dir = std::env::current_exe()
                .expect("locate exe")
                .parent()
                .expect("exe parent")
                .to_path_buf();
            let data_dir = exe_dir.join(".WebView2");
            std::fs::create_dir_all(&data_dir)?;
            let win = WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default())
                .title("Bilidown Rust")
                .inner_size(960.0, 720.0)
                .resizable(true)
                .center()
                .visible(false)
                .data_directory(data_dir)
                .additional_browser_args(
                    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection",
                )
                .build()?;
            // 窗口显示时机：由前端挂载完成后调用 ui_ready 命令显示（消除启动白屏）。
            // 兜底：10 秒内未收到通知（例如前端异常）也强制显示，避免窗口永不出现。
            let win_fallback = win.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                if !win_fallback.is_visible().unwrap_or(true) {
                    let _ = win_fallback.show();
                }
            });

            // 进度推送：快照有变化就推 `dl-snap`（含终态收尾那次）
            let handle = app.handle().clone();
            let mgr2 = mgr.clone();
            // 恢复上次退出时未完成的任务（restore 内部会 tokio::spawn，必须在运行时上下文里执行）
            let mgr_restore = mgr.clone();
            tauri::async_runtime::spawn(async move {
                mgr_restore.load_persisted();
            });
            tauri::async_runtime::spawn(async move {
                download::poll_loop(mgr2, move |snaps| {
                    let _ = tauri::Emitter::emit(&handle, "dl-snap", &snaps);
                })
                .await;
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod cookie_tests {
    use super::normalize_cookie_text;

    #[test]
    fn cookie_normalizes_whitespace_and_prefix() {
        let raw = "Cookie: SESSDATA=abc%2C123; bili_jct=xyz\r\nDedeUserID=42";
        let out = normalize_cookie_text(raw).unwrap();
        assert_eq!(out, "SESSDATA=abc%2C123; bili_jct=xyz; DedeUserID=42");
    }

    #[test]
    fn cookie_requires_sessdata() {
        assert!(normalize_cookie_text("bili_jct=xyz").is_err());
    }
}

#[cfg(test)]
mod qn_tests {
    use super::resolve_prefer_qn;

    #[test]
    fn auto_highest_ignores_config_quality() {
        assert_eq!(resolve_prefer_qn(-1, 80), 0);
        assert_eq!(resolve_prefer_qn(-1, 0), 0);
    }

    #[test]
    fn follow_settings_and_explicit_qn() {
        assert_eq!(resolve_prefer_qn(0, 80), 80);
        assert_eq!(resolve_prefer_qn(0, 0), 0);
        assert_eq!(resolve_prefer_qn(64, 80), 64);
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn expired_plan_is_rejected_on_read() {
        let cache = ParseCache::default();
        {
            let mut map = cache.inner.lock().unwrap();
            map.insert(
                "old".to_string(),
                CachedPlan { created: Instant::now() - PLAN_CACHE_TTL - Duration::from_secs(1), items: vec![] },
            );
        }
        let err = cache.page("old", 1).unwrap_err();
        assert!(err.contains("过期"), "expired plan should be rejected, got {err}");
        assert!(cache.inner.lock().unwrap().get("old").is_none(), "expired entry should be dropped");
    }

    #[test]
    fn fresh_plan_pages_and_out_of_range_is_empty() {
        let cache = ParseCache::default();
        let id = cache.insert(vec![]);
        let page = cache.page(&id, 1).unwrap();
        assert_eq!(page.total_items, 0);
        assert!(page.items.is_empty());
        assert_eq!(cache.page(&id, 2).unwrap().items.len(), 0);
        assert!(cache.page("missing", 1).unwrap_err().contains("过期或不存在"));
        assert_eq!(cache.page(&id, 0).unwrap_err(), "页码从 1 开始");
    }
}
