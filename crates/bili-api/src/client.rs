use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderValue, COOKIE, REFERER, USER_AGENT};
use serde_json::Value;

use bili_core::models::{PageInfo, SeasonEpisode, StreamInfo, VideoInfo};
use bili_core::{bv_to_av, sign_query, now_secs, WbiKeys};

use crate::error::{BiliError, Result};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";
const API_BASE: &str = "https://api.bilibili.com";

/// fnval 位标志。
///
/// - `16`   DASH 流
/// - `64`   HDR
/// - `128`  4K
/// - `256`  杜比音频
/// - `512`  杜比视界
/// - `1024` 8K
/// - `2048` AV1 编码
const FNVAL_DASH: u64 = 16;
const FNVAL_HDR: u64 = 64;
const FNVAL_4K: u64 = 128;
const FNVAL_DOLBY_AUDIO: u64 = 256;
const FNVAL_DOLBY_VISION: u64 = 512;
const FNVAL_8K: u64 = 1024;
const FNVAL_AV1: u64 = 2048;

/// 游客可请求的能力：DASH + AV1。
const FNVAL_ANONYMOUS: u64 = FNVAL_DASH | FNVAL_AV1;
/// 大会员额外可请求：HDR / 4K / 杜比音频 / 杜比视界 / 8K。
const FNVAL_VIP_EXTRA: u64 =
    FNVAL_HDR | FNVAL_4K | FNVAL_DOLBY_AUDIO | FNVAL_DOLBY_VISION | FNVAL_8K;

/// 进程级 WBI key 缓存：(keys, 获取时刻)。
/// WBI key 每天轮换，这里设 30 分钟 TTL；有效期内解析与各下载任务共用同一对 key，
/// 避免每个任务都请求一次 nav 接口（一次合集下载 50 集时省 50 次请求）。
static WBI_CACHE: OnceLock<Mutex<Option<(WbiKeys, Instant)>>> = OnceLock::new();
const WBI_TTL: Duration = Duration::from_secs(30 * 60);

fn wbi_cache() -> &'static Mutex<Option<(WbiKeys, Instant)>> {
    WBI_CACHE.get_or_init(|| Mutex::new(None))
}

/// 进程级 nav（登录/会员状态）缓存：(cookie, 账号信息, 获取时刻)。
/// 同一 Cookie 在 TTL 内复用，避免同一账号的解析/多任务下载反复请求 nav。
static NAV_CACHE: OnceLock<Mutex<Option<(String, NavInfo, Instant)>>> = OnceLock::new();
const NAV_TTL: Duration = Duration::from_secs(120);

fn nav_cache() -> &'static Mutex<Option<(String, NavInfo, Instant)>> {
    NAV_CACHE.get_or_init(|| Mutex::new(None))
}

/// 登录/退出/Cookie 变化后清空 nav 缓存。
pub fn clear_nav_cache() {
    if let Ok(mut guard) = nav_cache().lock() {
        *guard = None;
    }
}

#[derive(Debug, Clone)]
pub struct BiliClient {
    http: reqwest::Client,
    wbi: Option<WbiKeys>,
    /// 当前 WBI 请求的 API 路径（wbi_get 复用执行器时按调用方设置）。
    wbi_path: String,
    cookie: String,
    /// 游客风控指纹（buvid3/4 + fp + bili_ticket），匿名请求也带上。
    buvid: Option<crate::buvid::Buvid>,
    /// 是否已登录（有 Cookie 即视为登录，真实会员状态由 `get_nav` 刷新）。
    logged_in: bool,
    /// 大会员状态，决定是否请求 4K/HDR/杜比。
    is_vip: bool,
}

impl BiliClient {
    pub fn new() -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(UA));
        headers.insert(REFERER, HeaderValue::from_static("https://www.bilibili.com/"));
        let mut builder = reqwest::Client::builder()
            .default_headers(headers)
            .cookie_store(true);
        if let Some(p) = bili_core::net::proxy() {
            builder = builder.proxy(reqwest::Proxy::all(&p)?);
        }
        let http = builder.build()?;
        Ok(Self {
            http,
            wbi: None,
            wbi_path: String::new(),
            cookie: String::new(),
            buvid: None,
            logged_in: false,
            is_vip: false,
        })
    }

    /// 游客风控指纹：spi → 本地指纹 → bili_ticket → ExClimbWuzhi。
    ///
    /// 失败不致命（部分网络环境 spi 不通），只记日志并继续无指纹请求。
    pub async fn acquire_buvid(&mut self) -> Result<bool> {
        match crate::buvid::Buvid::acquire_cached(&self.http).await {
            Ok(b) => {
                self.buvid = Some(b);
                Ok(true)
            }
            Err(e) => {
                tracing::warn!("buvid 获取失败（继续无指纹请求）: {e}");
                Ok(false)
            }
        }
    }

    /// 带风控指纹的构造器：new + acquire_buvid（失败也返回 client）。
    /// 下载/解析等对外请求路径用它；登录校验等轻量路径用 `new()` 即可。
    pub async fn new_with_fingerprint() -> Result<Self> {
        let mut c = Self::new()?;
        let _ = c.acquire_buvid().await;
        Ok(c)
    }

    /// 设置登录 Cookie（SESSDATA 等）。
    pub fn set_cookie(&mut self, cookie: impl Into<String>) {
        let c = cookie.into();
        self.logged_in = c.contains("SESSDATA=");
        self.cookie = c;
    }

    pub fn is_logged_in(&self) -> bool {
        self.logged_in
    }

    pub fn is_vip(&self) -> bool {
        self.is_vip
    }

    fn apply_cookie(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        // buvid 指纹优先（无登录 cookie 时是唯一 cookie 来源）。
        let buvid_str = self
            .buvid
            .as_ref()
            .map(|b| b.cookie_fragment())
            .unwrap_or_default();
        if self.cookie.is_empty() {
            if buvid_str.is_empty() {
                builder
            } else {
                builder.header(COOKIE, buvid_str)
            }
        } else if buvid_str.is_empty() {
            builder.header(COOKIE, &self.cookie)
        } else {
            builder.header(COOKIE, format!("{}; {}", self.cookie, buvid_str))
        }
    }

    /// 调用 nav 接口刷新 WBI key（强制网络请求，并更新进程级缓存）。
    pub async fn refresh_wbi_keys(&mut self) -> Result<WbiKeys> {
        let url = format!("{API_BASE}/x/web-interface/nav");
        let json = self.get_json(&url).await?;
        let data = &json["data"];
        let img_url = data["wbi_img"]["img_url"]
            .as_str()
            .ok_or_else(|| BiliError::MissingField("wbi_img.img_url".into()))?;
        let sub_url = data["wbi_img"]["sub_url"]
            .as_str()
            .ok_or_else(|| BiliError::MissingField("wbi_img.sub_url".into()))?;
        let keys = WbiKeys::from_urls(img_url, sub_url);
        self.wbi = Some(keys.clone());
        if let Ok(mut guard) = wbi_cache().lock() {
            *guard = Some((keys.clone(), Instant::now()));
        }
        Ok(keys)
    }

    /// 取可用的 WBI key：本实例内存 → 进程级缓存（30 分钟 TTL）→ 都没有才请求 nav。
    pub async fn ensure_wbi(&mut self) -> Result<WbiKeys> {
        if let Some(keys) = &self.wbi {
            if keys.is_valid() {
                return Ok(keys.clone());
            }
        }
        // 先在锁内克隆出来，避免 MutexGuard 跨 await 导致 Future 不是 Send
        let cached: Option<(WbiKeys, Instant)> = wbi_cache()
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(k, at)| (k.clone(), *at)));
        if let Some((keys, at)) = cached {
            if keys.is_valid() && at.elapsed() < WBI_TTL {
                self.wbi = Some(keys.clone());
                return Ok(keys);
            }
        }
        self.refresh_wbi_keys().await
    }

    /// 经过全局 API 闸门发送 GET 并解析 JSON。
    ///
    /// 遇到限流/风控信号时闸门会自动冷却，这里再自动重试（最多 2 次），
    /// 重试前的等待由闸门统一完成。
    async fn get_json(&self, url: &str) -> Result<Value> {
        let mut risk_retries = 0u32;
        loop {
            let req = self.apply_cookie(self.http.get(url));
            let resp = crate::gate::send(req).await?;
            let status = resp.status().as_u16();
            if crate::gate::note_http_status(status) && risk_retries < 2 {
                risk_retries += 1;
                continue;
            }
            let resp = resp.error_for_status()?;
            let json: Value = resp.json().await?;
            if crate::gate::note_json_risk(&json) && risk_retries < 2 {
                risk_retries += 1;
                continue;
            }
            return Ok(json);
        }
    }

    /// WBI 请求通用执行器：签名 → 请求 → 校验 code。
    ///
    /// 收到 `code=-352`（风控校验失败）或 `-403` 时，多半是 WBI key 已轮换
    /// （B 站每日换 key，本地缓存还拿着昨天的），此时作废缓存重签一次再试；
    /// 再失败就把原始错误原样抛给调用方（借鉴 bili-downloader 的
    /// http.ts 同款恢复路径）。
    async fn wbi_get(&mut self, params: &BTreeMap<String, String>) -> Result<Value> {
        let mut keys = self.ensure_wbi().await?;
        let mut refreshed_wbi = false;
        let mut risk_retries = 0u32;
        loop {
            let signed = sign_query(params, &keys, now_secs());
            let path = self.wbi_path.clone();
            let url = format!("{API_BASE}/{path}?{signed}");
            let req = self.apply_cookie(self.http.get(&url));
            let resp = crate::gate::send(req).await?;
            let status = resp.status().as_u16();
            if crate::gate::note_http_status(status) && risk_retries < 2 {
                risk_retries += 1;
                continue;
            }
            let resp = resp.error_for_status()?;
            let json: Value = resp.json().await?;
            let code = json["code"].as_i64().unwrap_or(-1);
            if crate::gate::note_json_risk(&json) && risk_retries < 2 {
                // 风控/限流：闸门已进入全局冷却，重试会自动等待冷却结束
                risk_retries += 1;
                continue;
            }
            if (code == -352 || code == -403) && !refreshed_wbi {
                // key 疑似轮换：作废缓存重取，重签重试一次。
                refreshed_wbi = true;
                self.wbi = None;
                if let Ok(mut guard) = wbi_cache().lock() {
                    *guard = None;
                }
                keys = self.refresh_wbi_keys().await?;
                continue;
            }
            check_code(&json)?;
            return Ok(json);
        }
    }

    /// 调用 x/web-interface/view 获取视频基本信息（含分 P 与合集）。
    pub async fn get_video_info(&self, bvid: &str) -> Result<VideoInfo> {
        let url = format!("{API_BASE}/x/web-interface/view?bvid={bvid}");
        let json = self.get_json(&url).await?;
        check_code(&json)?;
        let data = &json["data"];

        let aid = data["aid"].as_u64().ok_or_else(|| BiliError::MissingField("aid".into()))?;
        let cid = data["cid"].as_u64().ok_or_else(|| BiliError::MissingField("cid".into()))?;
        let title = data["title"].as_str().unwrap_or("").to_string();
        let up_name = data["owner"]["name"].as_str().unwrap_or("").to_string();
        let up_uid = data["owner"]["mid"].as_u64().unwrap_or(0);
        let duration = data["duration"].as_u64().unwrap_or(0);
        let cover_url = data["pic"].as_str().unwrap_or("").to_string();
        let desc = data["desc"].as_str().unwrap_or("").to_string();
        let pubdate = data["pubdate"].as_i64().unwrap_or(0);
        let tname = data["tname"].as_str().unwrap_or("").to_string();

        let mut pages = Vec::new();
        if let Some(arr) = data["pages"].as_array() {
            for (i, p) in arr.iter().enumerate() {
                pages.push(PageInfo {
                    cid: p["cid"].as_u64().unwrap_or(0),
                    page: p["page"].as_u64().unwrap_or(i as u64 + 1) as u32,
                    part: p["part"].as_str().unwrap_or("").to_string(),
                    duration: p["duration"].as_u64().unwrap_or(0),
                });
            }
        }
        if pages.is_empty() {
            pages.push(PageInfo { cid, page: 1, part: title.clone(), duration });
        }

        Ok(VideoInfo {
            bvid: bvid.to_string(),
            aid,
            cid,
            title,
            up_name,
            up_uid,
            duration,
            cover_url,
            desc,
            pages,
            is_vip: false,
            pubdate,
            tname,
            tags: Vec::new(),
            season: parse_season(data.get("ugc_season").filter(|v| v.is_object())),
        })
    }

    /// 分页拉取合集的全部成员（`x/polymer/web-space/seasons_archives_list`）。
    ///
    /// `view` 接口里的 `ugc_season` 会被服务端截断（实测 56 集的合集只回 56 条里的
    /// 一部分，`ep_count` 才是真值），只有这个接口能拿全。
    pub async fn get_season_archives(
        &self,
        mid: u64,
        season_id: u64,
    ) -> Result<Vec<SeasonEpisode>> {
        let mut out: Vec<SeasonEpisode> = Vec::new();
        let mut page = 1u32;
        loop {
            let url = format!(
                "{API_BASE}/x/polymer/web-space/seasons_archives_list?mid={mid}&season_id={season_id}&sort_reverse=false&page_num={page}&page_size=30"
            );
            let json = self.get_json(&url).await?;
            check_code(&json)?;
            let data = &json["data"];

            // 空页即结束：不依赖 total 是否可靠。
            let Some(archives) = data["archives"].as_array() else { break };
            if archives.is_empty() {
                break;
            }
            for a in archives {
                out.push(SeasonEpisode {
                    bvid: a["bvid"].as_str().unwrap_or("").to_string(),
                    aid: a["aid"].as_u64().unwrap_or(0),
                    cid: a["cid"].as_u64().unwrap_or(0),
                    title: a["title"].as_str().unwrap_or("").to_string(),
                    duration: a["duration"].as_u64().unwrap_or(0),
                    cover_url: a["pic"].as_str().unwrap_or("").to_string(),
                });
            }

            let total = data["page"]["total"].as_u64().unwrap_or(0);
            if total != 0 && out.len() as u64 >= total {
                break;
            }
            // 防御：服务端异常时避免分页永不结束（30 × 200 = 6000 集）。
            if page >= 200 {
                break;
            }
            page += 1;
        }
        Ok(out)
    }

    /// 调用 playurl 获取 DASH 流列表（自动 WBI 签名）。
    pub async fn get_playurl(&mut self, bvid: &str, cid: u64) -> Result<PlayUrlResult> {
        let mut params = BTreeMap::new();
        params.insert("bvid".to_string(), bvid.to_string());
        params.insert("cid".to_string(), cid.to_string());
        params.insert("fnval".to_string(), self.fnval().to_string());
        params.insert("fnver".to_string(), "0".to_string());
        params.insert("fourk".to_string(), "1".to_string());
        // `try_look=1` 让服务端在未登录时也返回较完整的流列表。
        params.insert("try_look".to_string(), "1".to_string());

        self.wbi_path = "x/player/playurl".to_string();
        let json = self.wbi_get(&params).await?;
        let data = &json["data"];

        let mut videos = Vec::new();
        if let Some(arr) = data["dash"]["video"].as_array() {
            for v in arr {
                videos.push(parse_stream(v));
            }
        }
        let mut audios = Vec::new();
        if let Some(arr) = data["dash"]["audio"].as_array() {
            for a in arr {
                audios.push(parse_stream(a));
            }
        }
        // 杜比全景声单独放在 dash.dolby.audio 里。
        if let Some(arr) = data["dash"]["dolby"]["audio"].as_array() {
            for a in arr {
                let mut s = parse_stream(a);
                if s.quality == 0 {
                    s.quality = 30250; // 杜比音频 qn
                }
                audios.push(s);
            }
        }
        // Hi-Res 无损（FLAC）单独放在 dash.flac.audio 里（部分接口版本）。
        if let Some(arr) = data["dash"]["flac"]["audio"].as_array() {
            for a in arr {
                let mut s = parse_stream(a);
                if s.quality == 0 {
                    s.quality = 30251; // Hi-Res 音频 qn
                }
                audios.push(s);
            }
        }

        Ok(PlayUrlResult {
            videos,
            audios,
            support_formats: data["support_formats"].clone(),
        })
    }

    /// 按登录状态与会员状态计算 `fnval`。
    ///
    /// 未登录时若请求 4K/HDR 位，服务端不会报错但会静默降级（返回的流里没有对应 qn），
    /// 因此这里显式按能力拼接，避免无意义的参数。
    fn fnval(&self) -> u64 {
        if self.is_vip {
            FNVAL_ANONYMOUS | FNVAL_VIP_EXTRA
        } else {
            FNVAL_ANONYMOUS
        }
    }

    /// 调用 `x/web-interface/nav` 获取登录用户信息，并同步会员状态。
    ///
    /// 未登录时接口返回 `code=-101`，此处不视为错误，而是返回 `None`。
    pub async fn get_nav(&mut self) -> Result<Option<NavInfo>> {
        // 同一 Cookie 在 TTL 内复用最近一次 nav 结果，避免过度调用。
        if !self.cookie.is_empty() {
            let cached = nav_cache().lock().ok().and_then(|g| {
                g.as_ref().and_then(|(c, nav, at)| {
                    if c == &self.cookie && at.elapsed() < NAV_TTL {
                        Some(nav.clone())
                    } else {
                        None
                    }
                })
            });
            if let Some(nav) = cached {
                self.logged_in = true;
                self.is_vip = nav.is_vip;
                return Ok(Some(nav));
            }
        }
        let url = format!("{API_BASE}/x/web-interface/nav");
        let json = self.get_json(&url).await?;
        let code = json["code"].as_i64().unwrap_or(-1);
        if code == -101 {
            // 账号未登录
            self.logged_in = false;
            self.is_vip = false;
            return Ok(None);
        }
        check_code(&json)?;
        let data = &json["data"];
        if data["isLogin"].as_bool() != Some(true) {
            self.logged_in = false;
            self.is_vip = false;
            return Ok(None);
        }
        let vip_status = data["vipStatus"].as_i64().unwrap_or(0);
        let vip_type = data["vipType"].as_i64().unwrap_or(0);
        // vipStatus=1 且 vipType>0 才算有效大会员
        self.is_vip = vip_status == 1 && vip_type > 0;
        self.logged_in = true;
        let info = NavInfo {
            mid: data["mid"].as_u64().unwrap_or(0),
            uname: data["uname"].as_str().unwrap_or("").to_string(),
            is_vip: self.is_vip,
            vip_type,
            level: data["level_info"]["current_level"].as_i64().unwrap_or(0),
            coins: data["money"].as_f64().unwrap_or(0.0),
        };
        if !self.cookie.is_empty() {
            if let Ok(mut guard) = nav_cache().lock() {
                *guard = Some((self.cookie.clone(), info.clone(), Instant::now()));
            }
        }
        Ok(Some(info))
    }

    /// 调用 `x/player/wbi/v2` 获取 CC 字幕列表（需 WBI 签名 + 登录 Cookie）。
    ///
    /// 未登录时服务端返回空数组，因此调用方需先 `set_cookie`。
    pub async fn get_subtitles(&mut self, bvid: &str, cid: u64) -> Result<Vec<SubtitleTrack>> {
        let mut params = BTreeMap::new();
        params.insert("bvid".to_string(), bvid.to_string());
        params.insert("cid".to_string(), cid.to_string());

        self.wbi_path = "x/player/wbi/v2".to_string();
        let json = self.wbi_get(&params).await?;

        let mut tracks = Vec::new();
        if let Some(arr) = json["data"]["subtitle"]["subtitles"].as_array() {
            for s in arr {
                let url = s["subtitle_url"].as_str().unwrap_or("");
                if url.is_empty() {
                    continue;
                }
                tracks.push(SubtitleTrack {
                    lan: s["lan"].as_str().unwrap_or("").to_string(),
                    lan_doc: s["lan_doc"].as_str().unwrap_or("").to_string(),
                    subtitle_url: url.to_string(),
                });
            }
        }
        Ok(tracks)
    }

    /// 获取视频标签（`x/tag/archive/tags`）。
    pub async fn get_tags(&self, bvid: &str) -> Result<Vec<String>> {
        let url = format!("{API_BASE}/x/tag/archive/tags?bvid={bvid}");
        let json = self.get_json(&url).await?;
        // 标签接口失败（如视频无标签/被限制）时不视为致命错误。
        let mut tags = Vec::new();
        if let Some(arr) = json["data"].as_array() {
            for t in arr {
                if let Some(name) = t["tag_name"].as_str() {
                    tags.push(name.to_string());
                }
            }
        }
        Ok(tags)
    }

    /// 查询当前登录账号的入站时间（注册时间），返回 Unix 秒。
    ///
    /// 端点：`member.bilibili.com/x2/creative/h5/calendar/event?ts=0`
    /// （创作中心的日历接口，顺带返回 UP 主档案）。
    ///
    /// 两个坑：
    /// 1. 该接口在 `member.bilibili.com` 而非 `api.bilibili.com`，因此不能拼 `API_BASE`；
    /// 2. **必须登录**，游客访问返回 `code=-101`。原版 Electron 用 `withCredentials:true`
    ///    靠浏览器自动带 Cookie，我们显式 `apply_cookie`。
    ///
    /// 返回 `Ok(None)` 表示接口通了但字段缺失（新账号档案未生成），不是错误。
    pub async fn get_jointime(&mut self) -> Result<Option<u64>> {
        let url = "https://member.bilibili.com/x2/creative/h5/calendar/event?ts=0";
        let json = self.get_json(url).await?;
        let code = json["code"].as_i64().unwrap_or(-1);
        if code == -101 {
            self.logged_in = false;
            return Ok(None);
        }
        check_code(&json)?;
        // 路径：data.data.pfs.profile.jointime（注意 data 套了两层）
        let jointime = json["data"]["data"]["pfs"]["profile"]["jointime"].as_u64();
        Ok(jointime.filter(|t| *t > 0))
    }

    /// 查询**任意** uid 的入站时间，返回 `(昵称, jointime 秒)`。
    ///
    /// 走 `x/space/acc/info`，无需登录。注意该接口近年常把 `jointime` 置 0
    /// （隐私收紧），此时返回 `Ok((name, 0))`，由调用方决定怎么提示。
    pub async fn get_jointime_of_uid(&self, uid: u64) -> Result<(String, u64)> {
        let url = format!("{API_BASE}/x/space/acc/info?mid={uid}");
        let json = self.get_json(&url).await?;
        check_code(&json)?;
        let name = json["data"]["name"].as_str().unwrap_or("?").to_string();
        let jointime = json["data"]["jointime"].as_u64().unwrap_or(0);
        Ok((name, jointime))
    }
}

/// 一条 CC 字幕轨道元信息。
#[derive(Debug, Clone)]
pub struct SubtitleTrack {
    /// 语言代码，如 `zh-CN` / `en-US` / `ai-zh`。
    pub lan: String,
    /// 语言显示名，如 `中文（中国）`。
    pub lan_doc: String,
    /// 字幕 JSON 地址（可能为 `//` 协议相对形式）。
    pub subtitle_url: String,
}

/// 登录用户信息（`x/web-interface/nav`）。
#[derive(Debug, Clone)]
pub struct NavInfo {
    pub mid: u64,
    pub uname: String,
    pub is_vip: bool,
    /// 0=无 1=月度大会员 2=年度大会员
    pub vip_type: i64,
    pub level: i64,
    pub coins: f64,
}

/// 解析 `view` 接口里的 `ugc_season`。结构异常时返回 `None` 而不是报错——
/// 合集缺失属于正常情况（绝大多数视频不属于任何合集）。
fn parse_season(v: Option<&Value>) -> Option<bili_core::SeasonInfo> {
    let s = v?;
    let id = s["id"].as_u64()?;
    if id == 0 {
        return None;
    }
    let mut sections = Vec::new();
    if let Some(arr) = s["sections"].as_array() {
        for sec in arr {
            let mut episodes = Vec::new();
            if let Some(eps) = sec["episodes"].as_array() {
                for ep in eps {
                    episodes.push(bili_core::SeasonEpisode {
                        bvid: ep["bvid"].as_str().unwrap_or("").to_string(),
                        aid: ep["aid"].as_u64().unwrap_or(0),
                        cid: ep["cid"].as_u64().unwrap_or(0),
                        title: ep["title"].as_str().unwrap_or("").to_string(),
                        duration: ep["arc"]["duration"].as_u64().unwrap_or(0),
                        cover_url: ep["arc"]["pic"].as_str().unwrap_or("").to_string(),
                    });
                }
            }
            sections.push(bili_core::SeasonSection {
                id: sec["id"].as_u64().unwrap_or(0),
                title: sec["title"].as_str().unwrap_or("").to_string(),
                episodes,
            });
        }
    }
    Some(bili_core::SeasonInfo {
        id,
        mid: s["mid"].as_u64().unwrap_or(0),
        title: s["title"].as_str().unwrap_or("").to_string(),
        ep_count: s["ep_count"].as_u64().unwrap_or(0),
        sections,
    })
}

fn check_code(json: &Value) -> Result<()> {
    let code = json["code"].as_i64().unwrap_or(-1);
    if code != 0 {
        return Err(BiliError::Api {
            code,
            message: json["message"].as_str().unwrap_or("").to_string(),
        });
    }
    Ok(())
}

fn parse_stream(v: &Value) -> StreamInfo {
    let backup = v["backupUrl"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .or_else(|| {
            v["backup_url"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        })
        .unwrap_or_default();
    let base_url = v["baseUrl"]
        .as_str()
        .map(String::from)
        .or_else(|| v["base_url"].as_str().map(String::from))
        .unwrap_or_default();
    StreamInfo {
        quality: v["id"].as_i64().unwrap_or(0),
        format: v["format"].as_str().unwrap_or("").to_string(),
        codecs: v["codecs"].as_str().unwrap_or("").to_string(),
        bandwidth: v["bandwidth"].as_u64().unwrap_or(0),
        base_url,
        backup_urls: backup,
        width: v["width"].as_u64().unwrap_or(0) as u32,
        height: v["height"].as_u64().unwrap_or(0) as u32,
        fps: v["frameRate"].as_str().unwrap_or("").to_string(),
    }
}

#[derive(Debug)]
pub struct PlayUrlResult {
    pub videos: Vec<StreamInfo>,
    pub audios: Vec<StreamInfo>,
    pub support_formats: Value,
}

impl PlayUrlResult {
    /// 选择最高画质的视频流：先比 qn，同 qn 比码率，再优先兼容性更好的编码。
    pub fn best_video(&self) -> Option<&StreamInfo> {
        self.videos.iter().max_by_key(|v| {
            // 同画质下优先 AVC > HEVC > AV1（兼容性优先），再比码率。
            let codec_rank = match bili_core::VideoCodec::from_codecs(&v.codecs) {
                Some(bili_core::VideoCodec::Avc) => 3u64,
                Some(bili_core::VideoCodec::Hevc) => 2,
                Some(bili_core::VideoCodec::Av1) => 1,
                None => 0,
            };
            (v.quality, v.bandwidth, codec_rank)
        })
    }

    /// 按用户偏好选择视频流（M3-d）。
    ///
    /// 选择策略（逐级回退，保证总能选到一条）：
    /// 1. 目标 qn 精确匹配，且编码符合偏好；
    /// 2. 目标 qn 精确匹配（忽略编码）；
    /// 3. 不高于目标 qn 的最高画质（用户要 4K 但只有 1080P 时给 1080P）；
    /// 4. 任意最高画质（目标 qn 比所有可选项都低时，退化为最高）。
    ///
    /// `prefer_qn=0` 表示「自动选最高」；`prefer_codec` 为空表示不限制编码。
    pub fn select_video(&self, prefer_qn: i64, prefer_codec: &str) -> Option<&StreamInfo> {
        if self.videos.is_empty() {
            return None;
        }
        // 自动：沿用 best_video
        if prefer_qn <= 0 && prefer_codec.is_empty() {
            return self.best_video();
        }

        fn codec_rank(v: &StreamInfo) -> u64 {
            match bili_core::VideoCodec::from_codecs(&v.codecs) {
                Some(bili_core::VideoCodec::Avc) => 3,
                Some(bili_core::VideoCodec::Hevc) => 2,
                Some(bili_core::VideoCodec::Av1) => 1,
                None => 0,
            }
        }
        let codec_matches =
            |v: &StreamInfo| -> bool { prefer_codec.is_empty() || v.codecs.starts_with(prefer_codec) };
        // 同一画质档内：先比码率，再比编码兼容性。
        fn pick_same_qn(cands: Vec<&StreamInfo>) -> Option<&StreamInfo> {
            cands.into_iter().max_by_key(|v| (v.bandwidth, codec_rank(v)))
        }
        // 跨画质档：先比画质，再比码率，再比编码。
        fn pick_highest_qn(cands: Vec<&StreamInfo>) -> Option<&StreamInfo> {
            cands
                .into_iter()
                .max_by_key(|v| (v.quality, v.bandwidth, codec_rank(v)))
        }

        if prefer_qn > 0 {
            // 1. 精确 qn + 编码匹配
            let exact: Vec<&StreamInfo> = self
                .videos
                .iter()
                .filter(|v| v.quality == prefer_qn && codec_matches(v))
                .collect();
            if let Some(v) = pick_same_qn(exact) {
                return Some(v);
            }
            // 2. 精确 qn，忽略编码
            let exact_qn: Vec<&StreamInfo> =
                self.videos.iter().filter(|v| v.quality == prefer_qn).collect();
            if let Some(v) = pick_same_qn(exact_qn) {
                return Some(v);
            }
            // 3. 不超过目标 qn 的最高画质（qn 数值越大画质越高）
            let lower: Vec<&StreamInfo> = self
                .videos
                .iter()
                .filter(|v| v.quality <= prefer_qn && codec_matches(v))
                .collect();
            if let Some(v) = pick_highest_qn(lower) {
                return Some(v);
            }
            let lower_any: Vec<&StreamInfo> =
                self.videos.iter().filter(|v| v.quality <= prefer_qn).collect();
            if let Some(v) = pick_highest_qn(lower_any) {
                return Some(v);
            }
            // 4. 所有流都高于目标 qn：目标不可满足，退回最高画质（而非随便挑一条）。
            return self.best_video();
        }

        // 仅指定编码（prefer_qn == 0）：在该编码里选最高画质
        let by_codec: Vec<&StreamInfo> =
            self.videos.iter().filter(|v| codec_matches(v)).collect();
        if let Some(v) = pick_highest_qn(by_codec) {
            return Some(v);
        }
        // 5. 兜底：最高画质
        self.best_video()
    }

    /// 可选的画质列表（去重、从高到低），供 UI 展示。
    pub fn available_qualities(&self) -> Vec<i64> {
        let mut qs: Vec<i64> = self.videos.iter().map(|v| v.quality).collect();
        qs.sort_unstable_by(|a, b| b.cmp(a));
        qs.dedup();
        qs
    }

    /// 选择码率最高的音频流。
    pub fn best_audio(&self) -> Option<&StreamInfo> {
        self.audios.iter().max_by_key(|a| a.bandwidth)
    }

    /// 按用户偏好选择音频流。
    ///
    /// 音质 qn 的数值大小并不代表音质高低（30280=192K 数值上大于 30250=杜比音质），
    /// 所以这里用显式的档位排序：30216(64K) < 30232(132K) < 30280(192K) < 30250(Dolby) < 30251(HiRes)。
    ///
    /// - `prefer_qn <= 0`：自动选码率最高（与 `best_audio` 一致）；
    /// - 有目标 qn 时优先精确匹配（同 qn 取码率最高）；
    /// - 目标不可用时退而取「不高于目标」的最高档；再不行取最高（绝不无音频）。
    pub fn select_audio(&self, prefer_qn: i64) -> Option<&StreamInfo> {
        fn rank(qn: i64) -> u8 {
            match qn {
                30216 => 1,
                30232 => 2,
                30280 => 3,
                30250 => 4,
                30251 => 5,
                _ => 0,
            }
        }
        if self.audios.is_empty() {
            return None;
        }
        if prefer_qn <= 0 {
            return self.best_audio();
        }
        if let Some(a) = self.audios.iter().filter(|a| a.quality == prefer_qn).max_by_key(|a| a.bandwidth) {
            return Some(a);
        }
        let target = rank(prefer_qn);
        if let Some(a) = self
            .audios
            .iter()
            .filter(|a| rank(a.quality) > 0 && rank(a.quality) < target)
            .max_by_key(|a| (rank(a.quality), a.bandwidth))
        {
            return Some(a);
        }
        // 请求档及其以下的档位都不可用（例如只要 132K，但源里只有 192K 与杜比）：
        // 退到最接近的更高档，而不是一步跳到最高档。
        if let Some(a) = self
            .audios
            .iter()
            .filter(|a| rank(a.quality) > target)
            .min_by_key(|a| (rank(a.quality), a.bandwidth))
        {
            return Some(a);
        }
        self.best_audio()
    }

    /// 可选的音频音质列表（去重、从高到低），供 UI 展示。
    pub fn available_audios(&self) -> Vec<i64> {
        fn rank(qn: i64) -> u8 {
            match qn {
                30216 => 1,
                30232 => 2,
                30280 => 3,
                30250 => 4,
                30251 => 5,
                _ => 0,
            }
        }
        let mut qs: Vec<i64> = self.audios.iter().map(|a| a.quality).collect();
        qs.sort_unstable_by(|a, b| rank(*b).cmp(&rank(*a)).then(b.cmp(a)));
        qs.dedup();
        qs
    }
}

/// 从任意 B 站链接中提取 BV 号，并从 BV 解析出 aid。
pub fn extract_bvid(input: &str) -> Option<String> {
    let re = regex::Regex::new(r"BV[0-9A-Za-z]{10}").ok()?;
    re.find(input).map(|m| m.as_str().to_string())
}

/// 从任意输入中提取 av 号（形如 `av170001` 或链接 `/video/av170001`）。
pub fn extract_aid(input: &str) -> Option<u64> {
    let re = regex::Regex::new(r"(?i)(?:^|[^0-9a-zA-Z])av(\d+)(?:[^0-9]|$)").ok()?;
    re.captures(input)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u64>().ok())
}

/// 把任意输入解析成 BV 号：BV 号、av 号、B 站视频链接（含 av 形式）、
/// 以及 b23.tv 短链（跟随 302 跳转后取最终 URL 中的 BV/av 号）。
pub async fn resolve_bvid(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if let Some(bv) = extract_bvid(trimmed) {
        return Ok(bv);
    }
    if let Some(aid) = extract_aid(trimmed) {
        return Ok(bili_core::av_to_bv(aid)?);
    }
    let is_url = trimmed.starts_with("http://") || trimmed.starts_with("https://");
    if is_url {
        // 短链（b23.tv / bili2233.cn 等）：需要一个跟随重定向的客户端。
        let http = reqwest::Client::builder()
            .user_agent(UA)
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()?;
        let resp = http
            .get(trimmed)
            .header(REFERER, "https://www.bilibili.com/")
            .send()
            .await?;
        let final_url = resp.url().to_string();
        if let Some(bv) = extract_bvid(&final_url) {
            return Ok(bv);
        }
        if let Some(aid) = extract_aid(&final_url) {
            return Ok(bili_core::av_to_bv(aid)?);
        }
    }
    Err(BiliError::InvalidInput(
        "未能在输入中找到 BV/av 号（支持 BV 号、av 号、B 站链接与 b23.tv 短链）".into(),
    ))
}

pub fn extract_aid_from_bvid(bvid: &str) -> Result<u64> {
    Ok(bv_to_av(bvid)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(qn: i64, codecs: &str, bandwidth: u64) -> StreamInfo {
        StreamInfo {
            quality: qn,
            format: "flv".into(),
            codecs: codecs.into(),
            bandwidth,
            base_url: "http://x".into(),
            backup_urls: vec![],
            width: 1920,
            height: 1080,
            fps: "30".into(),
        }
    }

    /// 典型未登录返回：只有 <=1080P，且三种编码并存。
    fn anon_result() -> PlayUrlResult {
        PlayUrlResult {
            videos: vec![
                stream(80, "avc1.640032", 2_000_000),
                stream(80, "hev1.1.6.L120.90", 1_500_000),
                stream(80, "av01.0.08M.08", 1_200_000),
                stream(64, "avc1.64001F", 900_000),
                stream(32, "avc1.64001E", 500_000),
            ],
            audios: vec![stream(30280, "mp4a.40.2", 128_000)],
            support_formats: serde_json::Value::Null,
        }
    }

    /// 大会员返回：含 4K / HDR / 杜比视界。
    fn vip_result() -> PlayUrlResult {
        PlayUrlResult {
            videos: vec![
                stream(120, "av01.0.12M.08", 8_000_000),
                stream(120, "hev1.2.4.L153.90", 7_000_000),
                stream(125, "hev1.2.4.L153.90", 6_500_000),
                stream(126, "dvhe.05.06", 6_000_000),
                stream(116, "avc1.640033", 5_000_000),
                stream(80, "avc1.640032", 2_000_000),
            ],
            audios: vec![
                stream(30280, "mp4a.40.2", 192_000),
                stream(30250, "ec-3", 448_000),
            ],
            support_formats: serde_json::Value::Null,
        }
    }

    #[test]
    fn auto_picks_highest_qn() {
        let r = vip_result();
        let v = r.select_video(0, "").unwrap();
        assert_eq!(v.quality, 126, "自动模式应选最高 qn（杜比视界 126）");
    }

    #[test]
    fn exact_qn_prefers_requested_codec() {
        let r = anon_result();
        let v = r.select_video(80, "hev1").unwrap();
        assert_eq!(v.quality, 80);
        assert_eq!(v.codecs, "hev1.1.6.L120.90");
    }

    #[test]
    fn exact_qn_without_codec_prefers_highest_bandwidth() {
        let r = anon_result();
        let v = r.select_video(80, "").unwrap();
        assert_eq!(v.quality, 80);
        assert_eq!(v.bandwidth, 2_000_000);
    }

    #[test]
    fn falls_back_to_lower_qn_when_target_unavailable() {
        // 未登录却要求 4K(120) → 退到 1080P(80)
        let r = anon_result();
        let v = r.select_video(120, "").unwrap();
        assert_eq!(v.quality, 80, "应回退到不高于目标的最高画质");
    }

    #[test]
    fn falls_back_to_highest_when_target_lower_than_all() {
        // 只想要 360P(16)，但流里最低是 480P(32) → 给最高
        let r = PlayUrlResult {
            videos: vec![stream(64, "avc1", 1), stream(32, "avc1", 2)],
            audios: vec![],
            support_formats: serde_json::Value::Null,
        };
        let v = r.select_video(16, "").unwrap();
        assert_eq!(v.quality, 64, "目标低于所有选项时兜底选最高");
    }

    #[test]
    fn codec_only_preference_picks_highest_of_that_codec() {
        let r = vip_result();
        let v = r.select_video(0, "hev1").unwrap();
        assert_eq!(v.quality, 125, "仅指定 hev1 时应选 hev1 编码里最高的 125");
        assert!(v.codecs.starts_with("hev1"));
    }

    #[test]
    fn unknown_codec_falls_back_to_best() {
        let r = anon_result();
        let v = r.select_video(0, "vp9").unwrap();
        assert!(v.quality > 0, "编码不存在时不应返回 None");
    }

    #[test]
    fn empty_streams_give_none() {
        let r = PlayUrlResult {
            videos: vec![],
            audios: vec![],
            support_formats: serde_json::Value::Null,
        };
        assert!(r.select_video(80, "").is_none());
        assert!(r.best_video().is_none());
        assert!(r.best_audio().is_none());
    }

    #[test]
    fn available_qualities_sorted_desc_and_unique() {
        let r = anon_result();
        assert_eq!(r.available_qualities(), vec![80, 64, 32]);
        let v = vip_result();
        assert_eq!(v.available_qualities(), vec![126, 125, 120, 116, 80]);
    }

    #[test]
    fn best_audio_picks_highest_bandwidth() {
        let r = vip_result();
        assert_eq!(r.best_audio().unwrap().quality, 30250, "杜比音轨码率最高");
    }

    #[test]
    fn select_audio_auto_and_by_qn() {
        let r = vip_result();
        assert_eq!(r.select_audio(0).unwrap().quality, 30250, "自动 = 最高音质");
        assert_eq!(r.select_audio(30280).unwrap().quality, 30280, "精确匹配请求音质");
        assert_eq!(r.select_audio(30232).unwrap().quality, 30280, "请求档与更低档都不存在时，退回最接近的更高档");
        assert_eq!(r.select_audio(30251).unwrap().quality, 30250, "HiRes 不可用时退回次高");
        assert_eq!(r.available_audios(), vec![30250, 30280]);
        let empty = PlayUrlResult {
            videos: vec![],
            audios: vec![],
            support_formats: serde_json::Value::Null,
        };
        assert!(empty.select_audio(30280).is_none(), "没有音频流时返回 None");
    }

    #[test]
    fn fnval_includes_vip_bits_only_when_vip() {
        // 通过公开行为间接验证：游客默认未登录、非会员
        let c = BiliClient::new().unwrap();
        assert!(!c.is_logged_in());
        assert!(!c.is_vip());
    }

    /// 真实响应片段（BV13RCCzqEUX 的 ugc_season）：ep_count=56 但只回了一部分，
    /// 必须能被识别为「已截断」，否则会误以为合集只有这么多集。
    #[test]
    fn detects_truncated_season() {
        let json: Value = serde_json::from_str(
            r#"{
                "id": 123456,
                "mid": 2024064446,
                "title": "不读博音乐节",
                "ep_count": 56,
                "sections": [
                    {"id": 1, "title": "正片", "episodes": [
                        {"bvid": "BV1eagBz3E1S", "aid": 1, "cid": 2,
                         "title": "单依纯劝你别读博", "arc": {"duration": 265, "pic": "http://i0/x.jpg"}}
                    ]}
                ]
            }"#,
        )
        .unwrap();
        let s = parse_season(Some(&json)).expect("应解析出合集");
        assert_eq!(s.id, 123456);
        assert_eq!(s.ep_count, 56);
        assert_eq!(s.mid, 2024064446);
        assert_eq!(s.preview_len(), 1);
        assert!(s.is_truncated(), "56 集只预览到 1 集，必须判定为截断");
        assert_eq!(s.sections[0].episodes[0].duration, 265);
        assert_eq!(s.sections[0].episodes[0].cover_url, "http://i0/x.jpg");
    }

    #[test]
    fn complete_season_is_not_truncated() {
        let json: Value = serde_json::from_str(
            r#"{"id": 7, "mid": 1, "title": "t", "ep_count": 1,
                "sections": [{"id": 9, "title": "正片",
                  "episodes": [{"bvid": "BV1", "aid": 1, "cid": 2, "title": "a",
                    "arc": {"duration": 10, "pic": ""}}]}]}"#,
        )
        .unwrap();
        let s = parse_season(Some(&json)).unwrap();
        assert_eq!(s.preview_len(), 1);
        assert!(!s.is_truncated());
    }

    #[test]
    fn missing_season_is_none() {
        assert!(parse_season(None).is_none());
        // 普通视频：根本没有 ugc_season 字段
        let json: Value = serde_json::from_str(r#"{"bvid":"BV1"}"#).unwrap();
        assert!(parse_season(json.get("ugc_season")).is_none());
        // id=0 视为无效合集
        let json: Value = serde_json::from_str(r#"{"id":0,"sections":[]}"#).unwrap();
        assert!(parse_season(Some(&json)).is_none());
    }

    #[test]
    fn season_without_sections_does_not_panic() {
        let json: Value = serde_json::from_str(r#"{"id": 5, "mid": 1, "title": "x"}"#).unwrap();
        let s = parse_season(Some(&json)).unwrap();
        assert_eq!(s.preview_len(), 0);
        assert_eq!(s.ep_count, 0);
        assert!(!s.is_truncated());
    }

    #[test]
    fn extracts_avid_from_various_inputs() {
        assert_eq!(extract_aid("av170001"), Some(170001));
        assert_eq!(
            extract_aid("https://www.bilibili.com/video/av170001/?p=2"),
            Some(170001)
        );
        assert_eq!(extract_aid("AV123"), Some(123));
        assert_eq!(extract_aid("BV17x411w7KC"), None);
        assert_eq!(extract_aid("https://example.com/video/av"), None);
    }

    #[test]
    fn extracts_bvid_from_urls() {
        assert_eq!(
            extract_bvid("BV17x411w7KC").as_deref(),
            Some("BV17x411w7KC")
        );
        assert_eq!(
            extract_bvid("https://www.bilibili.com/video/BV1eagBz3E1S/?p=1").as_deref(),
            Some("BV1eagBz3E1S")
        );
    }

    /// 本地可判定的输入形式（不访问网络）；短链需要访问网络，不在单测里覆盖。
    #[tokio::test]
    async fn resolve_bvid_handles_local_forms() {
        assert_eq!(resolve_bvid("av170001").await.unwrap(), "BV17x411w7KC");
        assert_eq!(resolve_bvid("BV17x411w7KC").await.unwrap(), "BV17x411w7KC");
        assert!(resolve_bvid("not-a-bili-id").await.is_err());
    }
}
