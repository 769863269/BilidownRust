use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use bili_api::{resolve_bvid, BiliClient, LoginClient, PollState};
use bili_core::{av_to_bv, bv_to_av, sign_query, Config, WbiKeys};
use bili_task::{TaskQueue, TaskSpec, TaskState};
use downloader::{container_for_codec, DownloadOptions, Downloader, MuxEvent, Muxer};
use tracing_subscriber::EnvFilter;

mod qrterm;

const REFERER: &str = "https://www.bilibili.com/";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// 版本横幅：CLI 与后？GUI 共用同一处真源（Cargo workspace 版本）
fn version_banner() -> String {
    format!("BilidownRust v{}", env!("CARGO_PKG_VERSION"))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()))
        .init();

    // 全局网络设置：代理与下载限速（0 = 不限速）对所有命令生效。
    if let Ok((cfg, _)) = Config::load_robust() {
        bili_core::net::set_proxy(&cfg.proxy);
        downloader::set_global_speed_limit(cfg.speed_limit_kib.saturating_mul(1024));
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("help");
    // 全局旗标在任何命令之前拦截：--version/-V 与 --help/-h
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{}", version_banner());
        return Ok(());
    }
    // 节日彩蛋（M7）：有问候才打印，平时完全无感
    if let Some(greet) = bili_core::holiday::greeting_today(chrono::Local::now()) {
        println!("🎈 {greet}");
    }
    match cmd {
        "login" => cmd_login(&args[1..]).await,
        "qrprobe" => cmd_qrprobe(&args[1..]).await,
        "logout" => cmd_logout(&args[1..]).await,
        "whoami" => cmd_whoami(&args[1..]).await,
        "parse" => cmd_parse(&args[1..]).await,
        "probe" => cmd_probe(&args[1..]).await,
        "download" => cmd_download(&args[1..]).await,
        "cover" => cmd_cover(&args[1..]).await,
        "audio" => cmd_audio(&args[1..]).await,
        "danmaku" => cmd_danmaku(&args[1..]).await,
        "subtitle" => cmd_subtitle(&args[1..]).await,
        "nfo" => cmd_nfo(&args[1..]).await,
        "batch" => cmd_batch(&args[1..]).await,
        "setting" => cmd_setting(&args[1..]).await,
        "history" => cmd_history(&args[1..]).await,
        "export" => cmd_export(&args[1..]).await,
        "import" => cmd_import(&args[1..]).await,
        "jointime" => cmd_jointime(&args[1..]).await,
        "srt2txt" => cmd_srt2txt(&args[1..]).await,
        "mix" => cmd_mix(&args[1..]).await,
        "sign" => cmd_sign(&args[1..]),
        "conv" => cmd_conv(&args[1..]),
        "checkupdate" => cmd_checkupdate(&args[1..]).await,
        "help" => {
            print_help();
            Ok(())
        }
        other => {
            // 未知命令不能静默打印帮助了事，必须让调用方知道参数写错了
            eprintln!("未知命令: {other}");
            print_help();
            std::process::exit(2);
        }
    }
}

fn print_help() {
    println!("{} — B 站视频下载器（Rust 重制版）", version_banner());
    println!();
    println!("用法:");
    println!("  login                            扫码登录（二维码打印在终端，M3-a）");
    println!("  qrprobe                          自检：生成二维码并轮询一次，验证登录链路（M3-a）");
    println!("  logout                           退出登录并清除本地 Cookie（M3-b）");
    println!("  whoami                           显示当前登录用户与会员状态（M3-c）");
    println!("  parse <链接或BV>                解析视频信息 + WBI 签名 playurl");
    println!("  probe <链接或BV>                真机验证 CDN 流可达性（防盗链+ Range）");
    println!("  download <链接或BV> [输出目录]  下载视频（单视频/分P/合集自动识别，M4）");
    println!("  cover <链接或BV> [输出目录]     下载封面原图（M2-a）");
    println!("  audio <链接或BV> [输出目录]     下载音频流并提取 MP3（M2-b）");
    println!("  danmaku <链接或BV> [输出目录]   下载 XML 弹幕 + 转 ASS（M2-c）");
    println!("  subtitle <链接或BV> [输出目录] 下载 CC 字幕并转 SRT（需 BILI_COOKIE，M2-d）");
    println!("  nfo <链接或BV> [输出目录]       生成 movie.nfo 元数据（M2-e）");
    println!("  batch <输出目录> <BV号...>      并发批量下载（任务队列，M2-f）");
    println!("  setting [键] [值]                查看/修改命名与下载设置（M5）");
    println!("  history [--limit N]              查看下载记录（默认最新 50 条，M6）");
    println!("  export [路径]                    导出下载记录为 .bilidownexport（默认桌面，M6）");
    println!("  import <.bilidownexport>         导入原版 Bilidown 导出文件（按 vid 去重，M6）");
    println!("  jointime [uid]                   查询入站时间（不给 uid 则查自己，需登录，M6）");
    println!("  srt2txt <.srt> [.txt]            SRT 字幕转纯文本（M6）");
    println!("  mix <视频> <音频> [输出]         手动混流裸流文件（M6）");
    println!("  checkupdate                      检查 GitHub 上的新版本（M7）");
    println!("  conv bv <BV号>                   BV 转 av");
    println!("  conv av <av号>                   av 转 BV");
    println!("  sign                             用固定向量演示 WBI 签名");
    println!();
    println!("全局:");
    println!("  --version, -V                    显示版本号");
    println!();
    println!("选项:");
    println!("  --qn <数值>        画质码（80=1080P 116=1080P60 120=4K 125=HDR 126=杜比），0=自动");
    println!("  --codec <编码>     avc1 | hev1 | av01");
    println!("  --pages <选集>     分P/合集选集，如 1,3,5-8（1 开始）");
    println!("  --workers <并发>   同时下载的条目数，默认取配置");
    println!("  --name <模板>      文件名模板，如 \"%title%-%upnn%\"");
    println!("  --folder <模板>    文件夹模板，如 \"%upnn%/%season%\"");
    println!("  --dry-run          只预览落盘路径，不下载");
    println!("  --shutdown         下载结束后 30 秒自动关机（倒计时内 Ctrl+C 取消）");
}

/// M3-a：扫码登录。二维码直接渲染在终端，手机 App 扫码后自动轮询确认
async fn cmd_login(_args: &[String]) -> Result<()> {
    let login = LoginClient::new()?;
    println!("正在获取登录二维码 ...");
    let qr = login.generate().await?;

    println!();
    qrterm::print_qr(&qr.url, 4)?;
    println!();
    println!("请用 B 站手机客户端扫码，并在手机上确认登录（二维码 180 秒内有效）");
    println!();

    let state = login
        .poll_until_done(&qr.qrcode_key, Duration::from_secs(180), |s| match s {
            PollState::Waiting => println!("等待扫码 ..."),
            PollState::Scanned => println!("已扫码，请在手机上点击确认 ..."),
            PollState::Success { .. } => println!("登录成功"),
            PollState::Expired => println!("二维码已失效"),
        })
        .await?;

    match state {
        PollState::Success { cookie, mid } => {
            let mut cfg = Config::load_robust()?.0;
            cfg.set_login(&cookie, mid);
            let saved = cfg.save_robust()?;
            println!("✅ 登录成功，uid={mid}");
            println!("   配置已保存: {}", saved.display());

            // 顺手拉一次 nav，确认 Cookie 有效并展示会员状态
            let mut client = BiliClient::new()?;
            client.set_cookie(&cookie);
            match client.get_nav().await {
                Ok(Some(nav)) => {
                    println!(
                        "   {} (Lv{}) {}",
                        nav.uname,
                        nav.level,
                        if nav.is_vip { "大会员（可下载 4K/HDR/杜比）" } else { "普通用户（最高 1080P）" }
                    );
                }
                Ok(None) => println!("   ⚠️ Cookie 已保存，但 nav 未返回登录信息"),
                Err(e) => println!("   ⚠️ nav 校验失败（不影响下载）: {e}"),
            }
            Ok(())
        }
        PollState::Expired => Err(anyhow!("登录超时或二维码已失效，请重新运行 login")),
        other => Err(anyhow!("登录未完成: {other:?}")),
    }
}

/// M3-b：退出登录，清除本地保存？Cookie（保留其它设置）
async fn cmd_logout(_args: &[String]) -> Result<()> {
    let (mut cfg, path) = Config::load_robust()?;
    if !cfg.is_logged_in() {
        println!("当前未登录");
        return Ok(());
    }
    let mid = cfg.mid;
    cfg.clear_login();
    cfg.save_to(&path)?;
    println!("✅ 已退出登录（uid={mid}），Cookie 已从本地配置清除");
    Ok(())
}

/// M3-c：显示当前登录用户与会员状态
async fn cmd_whoami(_args: &[String]) -> Result<()> {
    let (cfg, _) = Config::load_robust()?;
    if !cfg.is_logged_in() {
        println!("未登录（游客模式：最高 1080P，且无法下载部分会员内容）");
        println!("运行 `bili-cli login` 扫码登录");
        return Ok(());
    }
    let mut client = BiliClient::new()?;
    client.set_cookie(&cfg.cookie);
    match client.get_nav().await? {
        Some(nav) => {
            println!("用户: {} (uid={})", nav.uname, nav.mid);
            println!("等级: Lv{}", nav.level);
            println!(
                "会员: {}",
                if nav.is_vip {
                    format!("大会员（type={}），可下载 4K/HDR/杜比/8K", nav.vip_type)
                } else {
                    "普通用户（最高 1080P）".to_string()
                }
            );
            println!("硬币: {:.1}", nav.coins);
            Ok(())
        }
        None => {
            println!("⚠️ 本地 Cookie 已失效（可能已过期或在别处登出）");
            println!("请重新运行 `bili-cli login`");
            Ok(())
        }
    }
}

/// M2-b：下载音频流并提取为 MP3 真机验证
async fn cmd_audio(args: &[String]) -> Result<()> {
    let input = args.first().ok_or_else(|| anyhow!("请提供 B 站链接或 BV 号"))?;
    let out_dir = args.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let (_, info, play) = resolve(input).await?;
    let audio = play.best_audio().ok_or_else(|| anyhow!("没有可用的音频流"))?;
    println!("选中音频: qn={} 码率={}kbps", audio.quality, audio.bandwidth / 1000);

    tokio::fs::create_dir_all(&out_dir).await?;
    let tmp = out_dir.join(format!(".bili-audio-{}.m4s", info.bvid));
    let dest = out_dir.join(format!("{}_audio.mp3", sanitize_title(&info.title)));

    let dl = Downloader::new()?;
    let size = download_stream(&dl, audio.best_url(), &tmp).await?;
    println!("音频流下载完成: {} 字节", size);

    let muxer = Muxer::new()?;
    muxer
        .extract_audio(&tmp, &dest, |ev| {
            if let MuxEvent::Done = ev {
                println!("  MP3 提取完成");
            }
        })
        .await?;
    tokio::fs::remove_file(&tmp).await.ok();
    let final_size = tokio::fs::metadata(&dest).await?.len();
    println!("✅ MP3 完成: {} ({} 字节)", dest.display(), final_size);
    Ok(())
}

/// M2-c：弹幕下？+ ASS 转换真机验证
async fn cmd_danmaku(args: &[String]) -> Result<()> {
    let input = args.first().ok_or_else(|| anyhow!("请提供 B 站链接或 BV 号"))?;
    let out_dir = args.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let bvid = resolve_bvid(input).await?;
    let client = BiliClient::new()?;
    let info = client.get_video_info(&bvid).await?;
    println!("标题: {}", info.title);
    println!("cid: {}", info.cid);

    tokio::fs::create_dir_all(&out_dir).await?;
    let base = sanitize_title(&info.title);

    // 1. 下载 XML
    let xml_path = out_dir.join(format!("{base}.xml"));
    let xml_size = bili_content::download_danmaku(info.cid, &xml_path).await?;
    println!("✅ XML 弹幕: {} ({} 字节)", xml_path.display(), xml_size);

    // 2. 解析 + 转 ASS
    let xml = tokio::fs::read_to_string(&xml_path).await?;
    let danmakus = bili_content::parse_danmaku_xml(&xml)?;
    println!("解析出 {} 条弹幕", danmakus.len());
    if danmakus.is_empty() {
        println!("· 该视频暂无弹幕，跳过 ASS 生成");
        return Ok(());
    }
    let ass = bili_content::danmaku_to_ass(&danmakus);
    let ass_path = out_dir.join(format!("{base}.ass"));
    tokio::fs::write(&ass_path, &ass).await?;
    println!("✅ ASS 字幕: {} ({} 字节)", ass_path.display(), ass.len());
    Ok(())
}

fn sanitize_title(title: &str) -> String {
    title.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_")
}

/// M2-d：CC 字幕列表 + 下载转 SRT
/// CC 字幕接口需要登？Cookie；通过环境变量 `BILI_COOKIE` 传入
/// （形？`SESSDATA=xxxx`），未提供时接口返回空列表
async fn cmd_subtitle(args: &[String]) -> Result<()> {
    let input = args.first().ok_or_else(|| anyhow!("请提供 B 站链接或 BV 号"))?;
    let out_dir = args.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let bvid = resolve_bvid(input).await?;

    let mut client = BiliClient::new()?;
    let cookie = std::env::var("BILI_COOKIE").unwrap_or_default();
    if cookie.is_empty() {
        println!("⚠️ 未设置环境变量 BILI_COOKIE，CC 字幕接口将返回空列表");
    } else {
        client.set_cookie(cookie);
        println!("已加载登录 Cookie");
    }

    let info = client.get_video_info(&bvid).await?;
    println!("标题: {}", info.title);
    println!("cid: {}", info.cid);

    let tracks = client.get_subtitles(&bvid, info.cid).await?;
    if tracks.is_empty() {
        println!("· 该视频没有可下载的 CC 字幕（或未登录）");
        return Ok(());
    }
    for (i, t) in tracks.iter().enumerate() {
        println!("  [{i}] {} ({}) {}", t.lan_doc, t.lan, t.subtitle_url);
    }

    tokio::fs::create_dir_all(&out_dir).await?;
    let base = sanitize_title(&info.title);
    for t in &tracks {
        let dest = out_dir.join(format!("{base}.{}.srt", t.lan));
        let size = bili_content::download_subtitle_as_srt(&t.subtitle_url, &dest).await?;
        println!("✅ SRT: {} ({} 字节)", dest.display(), size);
    }
    Ok(())
}

/// M2-a：封面下载真机验证
async fn cmd_cover(args: &[String]) -> Result<()> {
    let input = args.first().ok_or_else(|| anyhow!("请提供 B 站链接或 BV 号"))?;
    let out_dir = args.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let bvid = resolve_bvid(input).await?;
    let client = BiliClient::new()?;
    let info = client.get_video_info(&bvid).await?;
    println!("标题: {}", info.title);
    println!("封面URL(view.pic): {}", info.cover_url);
    let dest = out_dir.join(format!("{}_cover.jpg", sanitize_title(&info.title)));
    let size = bili_content::download_cover(&info.cover_url, &dest).await?;
    println!("✅ 封面下载完成: {} ({} 字节)", dest.display(), size);
    Ok(())
}

/// M5：查看/修改设置。`setting` 打印全部，`setting <键> <值>` 改一项
/// 只暴露白名单字段：登录态不能被这里改，否则用户会以为改了就生效
async fn cmd_setting(args: &[String]) -> Result<()> {
    let (mut cfg, path) = Config::load_robust()?;
    println!("配置文件: {}", path.display());
    println!();

    match args {
        [] => {
            let mut niche = cfg.file_template.is_empty();
            for (k, v) in cfg.list_settings() {
                let shown = if v.is_empty() { "（空）".to_string() } else { v };
                // 空模板是「按类型自动」而非「未设置」，说明清楚免得用户困惑
                if k == "file_template" && niche {
                    println!("  {k:<16} {shown}（自动：按单视频/分P/合集选择）");
                    niche = false;
                } else {
                    println!("  {k:<16} {shown}");
                }
            }
            println!();
            println!("修改示例: bili-cli setting file_template \"%upnn%-%title%\"");
            println!("可用变量: %title% %season% %upnn% %uid% %bv% %cid% %index% %vqn% %aqn% %vtype% %part%");
            println!("          %dd% %dd:YYYY% %dd:MM% %dd:DD% %dd:YYYYMMDD% %pd% %upnn-uid% %uid-upnn% %v%");
        }
        [key, value] => {
            if !cfg.set_setting(key, value) {
                return Err(anyhow!(
                    "无法设置 {key}={value}：键不存在或值非法。运行 `bili-cli setting` 查看全部"
                ));
            }
            let written = cfg.save_robust()?;
            println!("已设置 {key} = {value}");
            println!("写入: {}", written.display());
        }
        [key] => {
            // 单参数查询：只打印这一项，便于脚本取值
            let found = cfg
                .list_settings()
                .into_iter()
                .find(|(k, _)| *k == key)
                .ok_or_else(|| anyhow!("未知设置项: {key}"))?;
            println!("{}", found.1);
        }
        _ => return Err(anyhow!("用法: setting [键] [值]")),
    }
    Ok(())
}

/// M2-e：生成 movie.nfo 元数据（同时拉取标签）
/// M2-f：任务队列批量下载。并发上限 3，支持暂停/恢复/取消
async fn cmd_batch(args: &[String]) -> Result<()> {
    // `--all` 才会展开整部合集：默认每条链接最多取 20 集，
    // 否则一个 66 集的合集会静默吃掉几个 GB（磁盘写满后 os error 112）
    const DEFAULT_CAP: usize = 20;
    let all = args.iter().any(|a| a == "--all");
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let shutdown = args.iter().any(|a| a == "--shutdown");
    // 未知选项必须报错：首版把 `--dinry` 当成链接，最后只报一个
    // 「无法识别 BV 号」，用户根本看不出是自己拼错了选项
    if let Some(bad) = args.iter().find(|a| {
        a.starts_with("--") && *a != "--all" && *a != "--dry-run" && *a != "--shutdown"
    }) {
        return Err(anyhow!(
            "未知选项 {bad}。可用选项: --all（展开整部合集）--dry-run（只预览不下载）--shutdown（结束后关机）"
        ));
    }
    let mut rest: Vec<String> = args
        .iter()
        .filter(|a| *a != "--all" && *a != "--dry-run" && *a != "--shutdown")
        .cloned()
        .collect();
    if rest.len() < 2 {
        return Err(anyhow!(
            "用法: batch <输出目录> <BV号或链接...> [--all] [--dry-run]\n  \
            默认每条链接最多下载 {DEFAULT_CAP} 集，--all 展开整部合集 [--shutdown 结束后关机]"
        ));
    }
    let out_dir = PathBuf::from(rest.remove(0));
    let inputs: Vec<String> = rest;
    // 预览不该在磁盘上留下空目录
    if !dry_run {
        tokio::fs::create_dir_all(&out_dir).await?;
    }

    // 批量模式要和 download 走同一套计划与命名：否则用户配了模板，
    // 单链接下载生效、批量却用 `%title%` 平铺，行为不一致会很费解
    // 配置读不到就用默认值：批量下载不该因为配置文件损坏而整体失败
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    let mut client = BiliClient::new_with_fingerprint().await?;
    if cfg.is_logged_in() {
        client.set_cookie(cfg.cookie.clone());
    }
    let workers = cfg.concurrency.clamp(1, 16);

    let queue = TaskQueue::new(workers);
    let mut ids: Vec<(u64, String)> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for raw in &inputs {
        // 单个链接解析失败不该让整批中止，记下来最后一起报告
        let bvid = match resolve_bvid(raw).await {
            Ok(b) => b,
            Err(e) => {
                skipped.push(format!("{raw}（无法识别 BV 号: {e}）"));
                continue;
            }
        };
        let info = match client.get_video_info(&bvid).await {
            Ok(i) => i,
            Err(e) => {
                skipped.push(format!("{bvid}（{e:#}）"));
                continue;
            }
        };
        let episodes = fetch_season_episodes(&mut client, &info).await?;
        let mut plan = bili_core::plan::build(&info, episodes.as_deref(), bili_core::Selection::All);
        if plan.is_empty() {
            skipped.push(format!("{bvid}（没有可下载条目）"));
            continue;
        }
        // 合集动辄几十集：不设上限的话一个 batch 就能写满磁盘
        if !all && plan.items.len() > DEFAULT_CAP {
            println!(
                "{} → 共 {} 条（{}），默认只取前 {DEFAULT_CAP} 条；要全下请加 --all",
                bvid,
                plan.len(),
                plan.kind.label()
            );
            plan.items.truncate(DEFAULT_CAP);
            plan.available = plan.items.len();
        }
        println!(
            "{} → {} 条（{}）",
            bvid,
            plan.len(),
            plan.kind.label()
        );
        // 预览要显示 `%vqn%`/`%aqn%` 的真实取值，得先探一次 playurl
        let (preview_vqn, preview_aqn) = if dry_run {
            resolve_preview_labels(
                &mut client,
                &plan,
                cfg.prefer_qn,
                &cfg.prefer_codec,
                cfg.prefer_audio_qn,
            )
            .await
        } else {
            (String::new(), String::new())
        };
        for item in plan.items.iter() {
            let style = item_style(&cfg, &info, item, plan.kind, &out_dir);
            if dry_run {
                // 预览只渲染名字，不建目录、不发请求：用户要的是「会下成什么样」
                // `%vqn%`/`%aqn%` 只有探过 playurl 才有值，否则会拼出 `标题--09`
                let (dir, stem) = style.render(&preview_vqn, &preview_aqn);
                let rel = dir
                    .strip_prefix(&out_dir)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| dir.display().to_string());
                let shown = if rel.is_empty() {
                    stem.clone()
                } else {
                    format!("{rel}/{stem}")
                };
                println!("   ✓ {shown}.<ext>");
                ids.push((0, item.title.clone()));
                continue;
            }
            let dest = out_dir.join(format!("{bvid}.pending"));
            let job = ItemJob {
                bvid: item.bvid.clone(),
                cid: item.cid,
                base_dir: out_dir.clone(),
                style,
                prefer_qn: cfg.prefer_qn,
                prefer_codec: cfg.prefer_codec.clone(),
                prefer_audio_qn: cfg.prefer_audio_qn,
                on_conflict: cfg.on_conflict.clone(),
                up_uid: info.up_uid,
                up_name: info.up_name.clone(),
                cover_url: info.cover_url.clone(),
            };
            let id = queue.submit(TaskSpec::new(item.title.clone(), dest), move |reporter, cancel| {
                let job = job.clone();
                async move { download_item_to(job, Some(reporter), cancel).await }
            });
            ids.push((id, item.title.clone()));
        }
    }

    if ids.is_empty() {
        return Err(anyhow!("没有可下载的条目：{}", skipped.join("; ")));
    }
    if !skipped.is_empty() {
        println!("\n跳过 {} 个输入：{}", skipped.len(), skipped.join("; "));
    }

    if dry_run {
        println!("\n[预览] 共 {} 个条目，未下载任何文件", ids.len());
        return Ok(());
    }

    println!("\n🚀 {} 个任务，并发上限 {}，开始执行 ...\n", ids.len(), workers);

    // 轮询打印进度（真机 GUI 会改用事件回调）
    let total = ids.len();
    loop {
        if queue.wait_idle(std::time::Duration::from_millis(500)).await {
            break;
        }
        let snaps = queue.snapshot();
        let running = snaps.iter().filter(|s| s.state == TaskState::Running).count();
        let done = snaps.iter().filter(|s| s.state == TaskState::Done).count();
        let pct: f64 = snaps.iter().map(|s| s.progress.fraction() as f64).sum::<f64>() / total as f64;
        print!("\r  运行中 {running} | 完成 {done}/{total} | 总进度 {:.0}%   ", pct * 100.0);
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    println!();

    let snaps = queue.snapshot();
    let mut ok = 0;
    for s in &snaps {
        match &s.state {
            TaskState::Done => {
                ok += 1;
                println!("✅ {} → {}", s.title, s.dest.display());
            }
            other => println!("❌ {} - {}", s.title, other.label()),
        }
    }
    println!("\n完成 {ok}/{total}");
    if ok != total {
        return Err(anyhow!("有 {} 个任务失败", total - ok));
    }
    if shutdown {
        shutdown_after_download().await;
    }
    Ok(())
}

async fn cmd_nfo(args: &[String]) -> Result<()> {
    let input = args.first().ok_or_else(|| anyhow!("请提供 B 站链接或 BV 号"))?;
    let out_dir = args.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let bvid = resolve_bvid(input).await?;

    let client = BiliClient::new()?;
    let mut info = client.get_video_info(&bvid).await?;
    println!("标题: {}", info.title);
    println!("UP主: {} (uid={})", info.up_name, info.up_uid);
    println!("发布时间: {}", info.pubdate);
    println!("分区: {}", info.tname);
    info.tags = client.get_tags(&bvid).await.unwrap_or_default();
    println!("标签: {:?}", info.tags);

    tokio::fs::create_dir_all(&out_dir).await?;
    let dest = out_dir.join(format!("{}.nfo", sanitize_title(&info.title)));
    let size = bili_content::write_nfo(&info, &dest).await?;
    println!("✅ NFO: {} ({} 字节)", dest.display(), size);
    Ok(())
}

fn cmd_conv(args: &[String]) -> Result<()> {
    let kind = args.first().map(|s| s.as_str()).unwrap_or("");
    let value = args.get(1).ok_or_else(|| anyhow!("缺少参数"))?;
    match kind {
        "bv" => println!("{} => av{}", value, bv_to_av(value)?),
        "av" => {
            let aid: u64 = value.trim_start_matches("av").parse()?;
            println!("av{} => {}", aid, av_to_bv(aid)?);
        }
        _ => return Err(anyhow!("用法: conv bv <BV号> | conv av <av号>")),
    }
    Ok(())
}

/// M6-a：查看下载记录。`history` 列最？50 条，`history --limit N` 调整
async fn cmd_history(args: &[String]) -> Result<()> {
    let limit = args
        .iter()
        .position(|a| a == "--limit")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50);

    let h = bili_store::History::load()?;
    println!("历史文件: {}", h.path().display());
    println!("共 {} 条记录", h.records.len());
    if h.records.is_empty() {
        return Ok(());
    }
    println!();

    // 只打印最新 N 条：老记录对「我刚下了什么」没有意义
    let start = h.records.len().saturating_sub(limit);
    for (i, r) in h.records[start..].iter().enumerate() {
        println!(
            "{:>3}. {}  {}  [{}]",
            start + i + 1,
            r.down_date,
            r.title,
            r.vid
        );
        if !r.upname.is_empty() {
            println!("      UP: {} (uid={})", r.upname, r.uid);
        }
        if !r.path.is_empty() {
            println!("      目录: {}", r.path);
        }
    }
    if start > 0 {
        println!();
        println!("（仅显示最新 {limit} 条，全部 {} 条）", h.records.len());
    }
    Ok(())
}

/// 桌面目录：Windows 优先 OneDrive 重定向后的桌面，其次用户目录下的 Desktop
/// 非 Windows 用 XDG 桌面目录（~/Desktop）
/// 不用 `dirs` crate 是为了少一个依赖
fn desktop_dir() -> PathBuf {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| ".".to_string());
    let home = PathBuf::from(home);
    #[cfg(windows)]
    {
        for candidate in [home.join("OneDrive").join("Desktop"), home.join("Desktop")] {
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    #[cfg(not(windows))]
    {
        // XDG 用户目录规范：优先 ~/.config/user-dirs.dirs 里的 XDG_DESKTOP_DIR
        // 解析不到就退化到 ~/Desktop。这里做轻量版：只查 ~/Desktop
        let d = home.join("Desktop");
        if d.is_dir() {
            return d;
        }
    }
    home
}

/// M6-b：导出下载记录为原版兼容的 `.bilidownexport`
/// 不带参数时写到桌面（与原版一致），也可显式给路径
async fn cmd_export(args: &[String]) -> Result<()> {
    let h = bili_store::History::load()?;
    if h.records.is_empty() {
        println!("没有可导出的记录（历史为空）");
        return Ok(());
    }
    let dest = match args.first() {
        Some(p) => PathBuf::from(p),
        None => {
            let ts = chrono::Local::now().format("%Y-%m-%d %H%M%S");
            desktop_dir().join(format!("bilidown_export_{ts}.bilidownexport"))
        }
    };
    let text = bili_store::export_bilidown(&h.records)?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(&dest, text.as_bytes())?;
    println!("✅ 已导出 {} 条记录", h.records.len());
    println!("   {}", dest.display());
    println!();
    println!("该文件可直接在原版 Bilidown 的「导入导出」中读取");
    Ok(())
}

/// M6-c：导入原？`.bilidownexport`（按 `vid` 去重）
async fn cmd_import(args: &[String]) -> Result<()> {
    let path = args
        .first()
        .ok_or_else(|| anyhow!("用法: import <.bilidownexport 文件路径>"))?;
    let text = std::fs::read_to_string(path)
        .map_err(|e| anyhow!("读取文件失败（{path}）: {e}"))?;
    let incoming = bili_store::import_bilidown(&text)?;
    let total = incoming.len();

    let mut h = bili_store::History::load()?;
    let added = h.merge(incoming)?;
    println!("✅ 导入完成：总数 {total} / 去重后新增 {added}");
    println!("   历史文件: {}", h.path().display());
    Ok(())
}

/// M6-d：查询入站时间（需登录）
async fn cmd_jointime(args: &[String]) -> Result<()> {
    // 给了 uid 分支走空间接口，不需要自己的登录态；不给才用自己 Cookie
    let mut client = client_with_login().await?;
    match args.first().map(|s| s.as_str()) {
        Some(raw) => {
            let uid = raw.trim().trim_start_matches("uid=");
            let digits: String = uid.chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                bail!("uid 必须是纯数字，收到: {raw}");
            }
            let uid_num: u64 = digits.parse()?;
            let (name, t) = client.get_jointime_of_uid(uid_num).await?;
            println!("{name} (uid={uid_num})");
            if t == 0 {
                println!("  入站时间: 未返回（B 站已对该接口隐藏 jointime）");
            } else {
                print_jointime(t);
            }
        }
        None => {
            if !client.is_logged_in() {
                bail!("入站时间查询需要登录，请先运行 `bili-cli login`");
            }
            match client.get_jointime().await? {
                Some(t) => print_jointime(t),
                None => println!("接口未返回入站时间（可能未登录或新账号档案未生成）"),
            }
        }
    }
    Ok(())
}

/// 打印入站时间 + 已入驻天数
fn print_jointime(unix: u64) {
    use chrono::{Local, TimeZone};
    let dt = match Local.timestamp_opt(unix as i64, 0).single() {
        Some(d) => d,
        None => {
            println!("  入站时间: {unix}（时间戳异常）");
            return;
        }
    };
    let days = (Local::now() - dt).num_days();
    println!("  入站时间: {}", dt.format("%Y-%m-%d %H:%M:%S"));
    println!("  已入驻 {days} 天（约 {:.1} 年）", days as f64 / 365.25);
}

/// M6-e：SRT 字幕 转纯文本
async fn cmd_srt2txt(args: &[String]) -> Result<()> {
    let src = args
        .first()
        .ok_or_else(|| anyhow!("用法: srt2txt <.srt 文件> [输出 .txt 路径]"))?;
    let src = PathBuf::from(src);
    let text = std::fs::read_to_string(&src)
        .map_err(|e| anyhow!("读取字幕失败（{}）: {e}", src.display()))?;
    let plain = bili_content::srt_to_text(&text);
    if plain.trim().is_empty() {
        println!("⚠️ 没有解析出任何文本，请确认这是 SRT 字幕文件");
        return Ok(());
    }
    let dest = match args.get(1) {
        Some(p) => PathBuf::from(p),
        None => src.with_extension("txt"),
    };
    std::fs::write(&dest, plain.as_bytes())?;
    println!("✅ 已转换: {}", dest.display());
    println!("   {} 行文本", plain.lines().count());
    Ok(())
}

/// M6-f：手动混流（原版工具页的「手动混流」）
/// 用途：下载中断后手里只有 `xxx.m4s` 视频和音频两个裸流，
/// 或者从别处拿到分离的音视频文件，需要无损合成一个 mp4/mkv
/// 用法：`mix <视频文件> <音频文件> [输出文件]`
    /// 不给输出时按视频名生成 `<stem>-mixed.mp4`，与视频同目录
async fn cmd_mix(args: &[String]) -> Result<()> {
    let video = args
        .first()
        .ok_or_else(|| anyhow!("用法: mix <视频文件> <音频文件> [输出文件]"))?;
    let audio = args
        .get(1)
        .ok_or_else(|| anyhow!("缺少音频文件：mix <视频文件> <音频文件> [输出文件]"))?;
    let video = PathBuf::from(video);
    let audio = PathBuf::from(audio);
    if !video.is_file() {
        bail!("视频文件不存在: {}", video.display());
    }
    if !audio.is_file() {
        bail!("音频文件不存在: {}", audio.display());
    }

    let out = match args.get(2) {
        Some(p) => PathBuf::from(p),
        None => {
            let stem = video.file_stem().and_then(|s| s.to_str()).unwrap_or("output");
            let ext = if video.extension().and_then(|s| s.to_str()) == Some("mp4") {
                "mp4"
            } else {
                // 裸流（m4s）默认出 mp4：B 站的 DASH 流本来就是 mp4 封装
                "mp4"
            };
            video.with_file_name(format!("{stem}-mixed.{ext}"))
        }
    };
    if out == video || out == audio {
        bail!("输出文件不能与输入相同（会覆盖源文件）");
    }

    println!("视频: {}", video.display());
    println!("音频: {}", audio.display());
    println!("输出: {}", out.display());

    let (cfg, _) = Config::load_robust().unwrap_or_default();
    let muxer = Muxer::resolve(Some(std::path::Path::new(&cfg.ffmpeg_path)))?;
    println!("ffmpeg: {}", muxer.ffmpeg_path().display());
    println!("        {}", muxer.check().await?);

    muxer
        .mux(&video, Some(&audio), &out, |ev| {
            if let MuxEvent::Processing(line) = ev {
                // ffmpeg 的进度行是 \r，转成单行打印否则终端会刷屏
                let t = line.rsplit("time=").next().unwrap_or("").trim();
                if !t.is_empty() {
                    print!("\r  混流中 ... time={t}   ");
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                }
            }
        })
        .await?;
    println!();

    let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    println!("✅ 混流完成: {} ({:.1} MB)", out.display(), size as f64 / 1024.0 / 1024.0);
    Ok(())
}

/// M7：检查 GitHub Releases 上的新版本。失败时如实报错，退出码 1
async fn cmd_checkupdate(_args: &[String]) -> Result<()> {
    println!("正在检查更新 ...");
    match bili_api::update::run_check().await {
        Ok(msg) => {
            println!("{msg}");
            Ok(())
        }
        Err(e) => {
            eprintln!("⚠️ 无法检查更新（{e:#}）。不影响使用，可稍后再试或到项目主页查看");
            std::process::exit(1);
        }
    }
}

fn cmd_sign(_args: &[String]) -> Result<()> {
    let keys = WbiKeys::from_urls(
        "https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png",
        "https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png",
    );
    let mut params = BTreeMap::new();
    params.insert("bvid".to_string(), "BV17x411w7KC".to_string());
    params.insert("cid".to_string(), "175928344".to_string());
    params.insert("fnval".to_string(), "4048".to_string());
    let qs = sign_query(&params, &keys, 1702204169);
    println!("mixin_key = {}", keys.mixin_key());
    println!("signed query = {qs}");
    Ok(())
}

/// M7：自动关机（原版语义 30 秒倒计时，期间可取消）
/// Windows 借助 `shutdown` 的计划通道：先 `shutdown /s /t 30` 进入系统级倒计时，
/// 提示用户用 `shutdown /a` 取消；本进程 30 秒后不再重复下命令
/// Unix 无计划通道，倒计时放在本进程内，Ctrl+C 退出即不关机
async fn shutdown_after_download() {
    if cfg!(windows) {
        // Windows 走系统计划关机：即使本进程随后退出，倒计时仍在系统层继续
        // 用户可用 `shutdown /a` 取消——这正是原版「30 秒可取消」的语义
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let res = tokio::process::Command::new("shutdown")
            .args(["/s", "/t", "30"])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .await;
        match res {
            Ok(s) if s.success() => {
                println!("\n⏻ 已计划 30 秒后关机。按 Ctrl+C 取消（或另开终端运行 shutdown /a）");
                let cancel = tokio::signal::ctrl_c();
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(30)) => {
                        println!("倒计时结束，系统即将关机。");
                    }
                    _ = cancel => {
                        println!("\n已取消自动关机。");
                        let _ = tokio::process::Command::new("shutdown")
                            .args(["/a"])
                            .creation_flags(CREATE_NO_WINDOW)
                            .status()
                            .await;
                    }
                }
            }
            other => eprintln!("⚠️ 关机命令执行失败: {other:?}。请手动关机。"),
        }
    } else {
        // Unix 无计划取消通道：倒计时放在本进程内，Ctrl+C 退出即不关机
        println!("\n⏻ 30 秒后自动关机。按 Ctrl+C 取消。");
        let cancel = tokio::signal::ctrl_c();
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(30)) => {
                let res = tokio::process::Command::new("shutdown")
                    .args(["-h", "now"])
                    .status()
                    .await;
                match res {
                    Ok(s) if s.success() => println!("已发出关机命令。"),
                    other => eprintln!("⚠️ 关机命令执行失败: {other:?}。请手动关机。"),
                }
            }
            _ = cancel => println!("\n已取消自动关机。"),
        }
    }
}

/// 解析输入 → 取出 (bvid, 视频信息, playurl)
/// 把公共的解析流程抽出来，probe/download/parse 共用
/// 会自动加载本地配置里的登？Cookie，因此登录后无需再传环境变量
async fn resolve(
    input: &str,
) -> Result<(String, bili_core::VideoInfo, bili_api::PlayUrlResult)> {
    let bvid = resolve_bvid(input).await?;
    println!("提取 BV 号: {bvid}  (av{})", bv_to_av(&bvid)?);
    let mut client = client_with_login().await?;
    client.refresh_wbi_keys().await?;
    let info = client.get_video_info(&bvid).await?;
    let play = client.get_playurl(&bvid, info.cid).await?;
    Ok((bvid, info, play))
}

/// 构造带登录态 + 风控指纹的客户端：优先用本地配置，其次回退到 `BILI_COOKIE` 环境变量
/// buvid 获取失败不致命（返回无指纹 client），所以同步函数里先 new 再异步补指纹
async fn client_with_login() -> Result<BiliClient> {
    let mut client = BiliClient::new()?;
    let _ = client.acquire_buvid().await;
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    if cfg.is_logged_in() {
        client.set_cookie(cfg.cookie.clone());
        println!("已加载本地登录 Cookie (uid={})", cfg.mid);
    } else if let Ok(cookie) = std::env::var("BILI_COOKIE") {
        if !cookie.trim().is_empty() {
            client.set_cookie(cookie);
            println!("已加载 BILI_COOKIE 环境变量");
        }
    }
    Ok(client)
}

/// 命令行选项（下载相关命令共用）
struct CliArgs {
    /// 位置参数（输入、输出目录）
    positional: Vec<String>,
    qn: i64,
    codec: String,
    /// 选集表达式（`1,3,5-8`），空表示全选
    pages: String,
    /// 并发数，0 表示用配置值
    workers: Option<usize>,
    /// 文件名模板覆盖（`--name`）
    name: Option<String>,
    /// 文件夹模板覆盖（`--folder`）
    folder: Option<String>,
    /// 只预览落盘路径，不真正下载
    dry_run: bool,
    /// 全部下载结束后自动关机（30 秒倒计时，Ctrl+C 取消）
    shutdown: bool,
}

impl CliArgs {
    fn input(&self) -> Result<&str> {
        self.positional.first().map(|s| s.as_str()).ok_or_else(|| anyhow!("请提供 B 站链接或 BV 号"))
    }

    fn out_dir(&self) -> PathBuf {
        self.positional.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
    }
}

/// 解析 `--qn` / `--codec` / `--pages` / `--workers`，其余作为位置参数
/// 未识别的 `--xxx` 一律报错：静默当成输出目录会让用户以为参数生效了
fn take_args(args: &[String]) -> Result<CliArgs> {
    let mut out = CliArgs {
        positional: Vec::new(),
        qn: 0,
        codec: String::new(),
        pages: String::new(),
        workers: None,
        name: None,
        folder: None,
        dry_run: false,
        shutdown: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--qn" => {
                let v = args.get(i + 1).ok_or_else(|| anyhow!("--qn 需要一个数值"))?;
                out.qn = v.parse().map_err(|_| anyhow!("--qn 必须是数字，收到: {v}"))?;
                i += 2;
            }
            "--codec" => {
                let v = args.get(i + 1).ok_or_else(|| anyhow!("--codec 需要一个编码名"))?;
                match v.as_str() {
                    "avc1" | "hev1" | "av01" => out.codec = v.clone(),
                    other => return Err(anyhow!("--codec 只支持 avc1 / hev1 / av01，收到: {other}")),
                }
                i += 2;
            }
            "--pages" => {
                let v = args.get(i + 1).ok_or_else(|| anyhow!("--pages 需要选集表达式，如 1,3-5"))?;
                out.pages = v.clone();
                i += 2;
            }
            "--workers" => {
                let v = args.get(i + 1).ok_or_else(|| anyhow!("--workers 需要一个并发数"))?;
                let n: usize = v.parse().map_err(|_| anyhow!("--workers 必须是数字，收到: {v}"))?;
                if n == 0 {
                    return Err(anyhow!("--workers 必须大于 0"));
                }
                out.workers = Some(n);
                i += 2;
            }
            "--name" => {
                let v = args.get(i + 1).ok_or_else(|| anyhow!("--name 需要文件名模板，如 \"%title%-%upnn%\""))?;
                out.name = Some(v.clone());
                i += 2;
            }
            "--folder" => {
                let v = args.get(i + 1).ok_or_else(|| anyhow!("--folder 需要文件夹模板，如 \"%upnn%/%season%\""))?;
                out.folder = Some(v.clone());
                i += 2;
            }
            "--dry-run" => {
                out.dry_run = true;
                i += 1;
            }
            "--shutdown" => {
                out.shutdown = true;
                i += 1;
            }
            other if other.starts_with("--") => {
                return Err(anyhow!(
                    "未知选项 {other}。可用选项: --qn <画质>??-codec <avc1|hev1|av01>??-pages <选集>??-workers <并发>??-name <文件名模????-folder <文件夹模????-dry-run??-shutdown"
                ));
            }
            other => {
                out.positional.push(other.to_string());
                i += 1;
            }
        }
    }
    Ok(out)
}

/// 拉取合集全集：属于合集且预览被截断时走分页接口？///
/// 分P优先的语义在这里体现：多分P视频根本不查合集，避免多余请求
async fn fetch_season_episodes(
    client: &mut BiliClient,
    info: &bili_core::VideoInfo,
) -> Result<Option<Vec<bili_core::SeasonEpisode>>> {
    if info.pages.len() > 1 {
        return Ok(None);
    }
    let Some(season) = info.season.as_ref() else { return Ok(None) };
    if !season.is_truncated() {
        // 预览已完整，省一次请？        return Ok(None);
    }
    let eps = client.get_season_archives(season.mid, season.id).await?;
    Ok(Some(eps))
}

async fn cmd_parse(args: &[String]) -> Result<()> {
    let input = args.first().ok_or_else(|| anyhow!("请提供 B 站链接或 BV 号"))?;
    let bvid = resolve_bvid(input).await?;
    let mut client = client_with_login().await?;
    client.refresh_wbi_keys().await?;
    let info = client.get_video_info(&bvid).await?;
    let play = client.get_playurl(&bvid, info.cid).await?;
    println!("标题: {}", info.title);
    println!("UP主: {} (uid {})", info.up_name, info.up_uid);
    println!("时长: {}s | 分P数: {}", info.duration, info.pages.len());
    println!("视频流 {} 条，音频流 {} 条", play.videos.len(), play.audios.len());
    for v in play.videos.iter().take(5) {
        println!(
            "  V qn={:<4} {}x{} {} {} kbps={}",
            v.quality, v.width, v.height, v.format, v.codecs, v.bandwidth / 1000
        );
    }
    for a in play.audios.iter().take(3) {
        println!("  A qn={:<4} {} kbps={}", a.quality, a.codecs, a.bandwidth / 1000);
    }

    // 下载计划预览（M4）：让用户在下载前就能看到会下哪些条目
    let episodes = fetch_season_episodes(&mut client, &info).await?;
    let plan = bili_core::plan::build(&info, episodes.as_deref(), bili_core::Selection::All);
    println!();
    println!("下载计划: {} / {} 条", plan.kind.label(), plan.len());
    if let Some(total) = plan.declared_total {
        println!(
            "  合集总集数: {total}{}",
            if plan.is_truncated() { " ⚠️ 预览不完整" } else { "" }
        );
    }
    if plan.needs_split_hint() {
        println!("  ⚠️ 超过 {} 条，建议用 --pages 分批", bili_core::plan::MAX_RECOMMENDED_ITEMS);
    }
    println!("  总时长: {}", fmt_duration(plan.total_duration()));
    for item in plan.items.iter().take(10) {
        let label = match (item.page, item.episode) {
            (Some(p), _) => format!("P{p:02}"),
            (_, Some(e)) => format!("E{e:02}"),
            _ => "单集".to_string(),
        };
        println!("  [{label}] {} ({})", item.title, fmt_duration(item.duration));
    }
    if plan.len() > 10 {
        println!("  ... 还有 {} 条", plan.len() - 10);
    }
    Ok(())
}

/// 把秒数格式化为 `1:23:45` / `12:34`
fn fmt_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// 真机验证：用 Downloader 的 probe_url 实际请求 CDN，确认防盗链 + Range 正常
async fn cmd_probe(args: &[String]) -> Result<()> {
    let input = args.first().ok_or_else(|| anyhow!("请提供 B 站链接或 BV 号"))?;
    let (_, info, play) = resolve(input).await?;
    println!("标题: {}", info.title);
    let dl = Downloader::new()?;
    let checks = [
        ("最佳视频流", play.best_video()),
        ("最佳音频流", play.best_audio()),
    ];
    for (label, stream) in checks {
        let Some(s) = stream else {
            println!("[{label}] 无可用流，跳过");
            continue;
        };
        let opts = DownloadOptions::new(s.best_url(), PathBuf::from("probe"))
            .referer(REFERER)
            .user_agent(UA);
        println!("[{label}] 探测: {} ...", s.best_url().chars().take(90).collect::<String>());
        match dl.probe_url(&opts).await {
            Ok((total, range)) => println!(
                "[{label}] OK: 大小 {} 字节 ({} MB), Range={range}",
                total,
                total / 1024 / 1024
            ),
            Err(e) => println!("[{label}] 失败: {e:#}"),
        }
    }
    Ok(())
}

/// M4：下载命令。按「单视频 / 分P / 合集」生成计划，可选集、可并发？///
/// 画质优先级：命令？> 本地配置 > 自动
async fn cmd_download(args: &[String]) -> Result<()> {
    let cli = take_args(args)?;
    let input = cli.input()?;
    let out_dir = cli.out_dir();
    let (cfg, _) = Config::load_robust().unwrap_or_default();

    // 静默更新检查（M7）：不阻塞下载主流程——后台任务查到新版本
    // 才在输出前插一条提示；断网/限流时完全无感。dry-run 也不查
    if !cli.dry_run {
        tokio::spawn(async {
            if let Some(remote) = bili_api::update::silent_check().await {
                eprintln!("\n💡 发现新版本 v{remote}，可运行 bili-cli checkupdate 查看详情");
            }
        });
    }

    let prefer_qn = if cli.qn != 0 { cli.qn } else { cfg.prefer_qn };
    let prefer_codec = if !cli.codec.is_empty() { cli.codec.clone() } else { cfg.prefer_codec.clone() };
    let workers = cli.workers.unwrap_or_else(|| cfg.concurrency.max(1));

    // 命令行覆盖配置：模板只影响本次下载，不改用户的配置文件
    let mut cfg = cfg;
    if let Some(n) = &cli.name {
        cfg.file_template = n.clone();
    }
    if let Some(f) = &cli.folder {
        cfg.folder_template = f.clone();
    }

    // 1. 解析视频 + 拉全集（合集预览被截断时走分页接口）
    let bvid = resolve_bvid(input).await?;
    let mut client = client_with_login().await?;
    client.refresh_wbi_keys().await?;
    let info = client.get_video_info(&bvid).await?;
    let episodes = fetch_season_episodes(&mut client, &info).await?;

    // 2. 生成计划
    let selection = if cli.pages.trim().is_empty() {
        bili_core::Selection::All
    } else {
        // 先用「全集」长度校验，再过滤
        let full = bili_core::plan::build(&info, episodes.as_deref(), bili_core::Selection::All);
        let picked = bili_core::parse_selection(&cli.pages, full.len())
            .map_err(|e| anyhow!("--pages 无效: {e}"))?;
        bili_core::Selection::Only(picked)
    };
    let plan = bili_core::plan::build(&info, episodes.as_deref(), selection);

    if plan.is_empty() {
        return Err(anyhow!("没有匹配的条目（选集为空？）"));
    }

    println!("标题: {}", info.title);
    println!("UP主: {} | 类型: {} | 条目: {} 条", info.up_name, plan.kind.label(), plan.len());
    if let Some(total) = plan.declared_total {
        if plan.is_truncated() {
            println!(
                "⚠️ 合集声明 {total} 集，实际只拿到 {} 集（分页接口可能不完整）",
                plan.available
            );
        }
    }
    if plan.needs_split_hint() {
        println!("⚠️ 当前条目数 {} > {}，强烈建议用 --pages 分几次下载", plan.len(), bili_core::plan::MAX_RECOMMENDED_ITEMS);
    }
    println!("输出目录: {}", out_dir.display());
    println!("并发: {workers}");

    // 命名预览需要真实画质：`%vqn%` 在计划阶段是未知的，
    // 不先解析 playurl 就会渲染成空串，得到 `标题--09` 这种断杠文件名。
    // 只对首个条目探一次（同一视频的画质档位一致），代价是一次 API 调用。
    let (preview_vqn, preview_aqn) =
        resolve_preview_labels(&mut client, &plan, prefer_qn, &prefer_codec, cfg.prefer_audio_qn).await;

    // 命名预览：先让用户看清会落到哪，再决定下不下
    let preview_n = plan.items.len().min(10);
    let mut seen_dirs: Vec<PathBuf> = Vec::new();
    for item in plan.items.iter().take(preview_n) {
        let style = item_style(&cfg, &info, item, plan.kind, &out_dir);
        let (dir, stem) = style.render(&preview_vqn, &preview_aqn);
        if !seen_dirs.contains(&dir) {
            seen_dirs.push(dir.clone());
        }
        let rel = dir
            .strip_prefix(&out_dir)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| dir.display().to_string());
        let shown = if rel.is_empty() { stem.clone() } else { format!("{rel}/{stem}") };
        println!("  → {shown}.<ext>");
    }
    if plan.items.len() > preview_n {
        println!("  ... 还有 {} 条", plan.items.len() - preview_n);
    }
    if !seen_dirs.is_empty() {
        println!("将创建 {} 个文件夹", seen_dirs.len());
    }
    println!();

    if cli.dry_run {
        println!("--dry-run：只预览，未下载");
        return Ok(());
    }

    tokio::fs::create_dir_all(&out_dir).await?;

    // 3. 每条目一个任务，交给任务队列限流
    let queue = TaskQueue::new(workers);
    let mut submitted = Vec::new();
    for item in plan.items.iter() {
        let style = item_style(&cfg, &info, item, plan.kind, &out_dir);
        // 队列展示用占位路径：真实目录/扩展名都要等任务内拿到画质才定
        let (preview_dir, preview_stem) = style.render(&preview_vqn, "");
        let dest = preview_dir.join(&preview_stem).with_extension("pending");
        let job = ItemJob {
            bvid: item.bvid.clone(),
            cid: item.cid,
            base_dir: out_dir.clone(),
            style,
            prefer_qn,
            prefer_codec: prefer_codec.clone(),
            prefer_audio_qn: cfg.prefer_audio_qn,
            on_conflict: cfg.on_conflict.clone(),
            up_uid: info.up_uid,
            up_name: info.up_name.clone(),
            cover_url: info.cover_url.clone(),
        };
        let id = queue.submit(TaskSpec::new(item.title.clone(), dest), move |reporter, cancel| {
            let job = job.clone();
            async move { download_item_to(job, Some(reporter), cancel).await }
        });
        submitted.push(id);
    }

    // 4. 轮询进度
    let total = submitted.len();
    loop {
        if queue.wait_idle(Duration::from_millis(400)).await {
            break;
        }
        let snaps = queue.snapshot();
        let running = snaps.iter().filter(|s| s.state == TaskState::Running).count();
        let done = snaps.iter().filter(|s| s.state == TaskState::Done).count();
        let pct: f64 =
            snaps.iter().map(|s| s.progress.fraction() as f64).sum::<f64>() / total as f64;
        let muxing = snaps
            .iter()
            .filter(|s| s.state == TaskState::Running && s.progress.stage == bili_task::Stage::Muxing)
            .count();
        let stage = if muxing > 0 { format!("(混流 {muxing})") } else { String::new() };
        print!(
            "\r  运行中 {running}{stage} | 完成 {done}/{total} | 总进度 {:.0}%   ",
            pct * 100.0
        );
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    println!();

    // 5. 汇总
    let snaps = queue.snapshot();
    let mut ok = 0;
    for s in &snaps {
        match &s.state {
            TaskState::Done => {
                ok += 1;
                println!("✅ {}", s.dest.display());
            }
            other => println!("❌ {} - {}", s.title, other.label()),
        }
    }
    println!("\n完成 {ok}/{total}");
    if ok != total {
        return Err(anyhow!("⚠️ {} 个条目失败", total - ok));
    }
    // 全部成功才自动关机：有失败时用户大概率还要再跑一轮
    if cli.shutdown {
        shutdown_after_download().await;
    }
    Ok(())
}


/// 单个下载条目的参数
#[derive(Clone)]
struct ItemJob {
    bvid: String,
    cid: u64,
    /// 输出根目录（文件夹模板从这里展开）
    base_dir: PathBuf,
    /// 命名方案（模板 + 上下文），任务内按真实画质渲染
    style: NameStyle,
    prefer_qn: i64,
    prefer_codec: String,
    /// 偏好音质 qn（0 = 自动取最高码率）
    prefer_audio_qn: i64,
    /// 重名策略：`overwrite` / `timestamp`
    on_conflict: String,
    /// 写下载记录用的元数据（UP 主 uid / 昵称 / 封面）
    /// 调用方本就有 `VideoInfo`，传进来避免下载完再为写记录多打一次 API
    up_uid: u64,
    up_name: String,
    cover_url: String,
}

/// 默认文件名模板（配置里留空时使用），保证「分P / 合集」不会互相覆盖
fn default_stem_template(kind: bili_core::DownloadKind) -> &'static str {
    use bili_core::DownloadKind;
    match kind {
        DownloadKind::Single => "%title%",
        DownloadKind::MultiPart => "%title%_P%index:00%_%part%",
        DownloadKind::Collection => "%season%_E%index:00%_%title%",
    }
}

/// 为一个条目构造命名上下文
fn naming_ctx(
    info: &bili_core::VideoInfo,
    item: &bili_core::PlanItem,
    kind: bili_core::DownloadKind,
    vqn: &str,
) -> bili_core::naming::NamingContext {
    let season = info
        .season
        .as_ref()
        .map(|s| s.title.clone())
        .unwrap_or_else(|| info.title.clone());
    // `%title%` 的语义随类型变化，必须与原版一致，否则默认模板会重复拼名字
    // - 单视频 / 分P：视频总标题（分P 名单独走 `%part%`）；
    // - 合集：单集名（合集名走 `%season%`）
    let title = match kind {
        bili_core::DownloadKind::Collection => {
            if item.title.trim().is_empty() {
                format!("{}_E{:02}", season, item.index)
            } else {
                item.title.clone()
            }
        }
        _ => info.title.clone(),
    };
    bili_core::naming::NamingContext {
        title,
        season,
        upnn: info.up_name.clone(),
        uid: info.up_uid,
        bv: item.bvid.clone(),
        cid: item.cid,
        index: item.index,
        vqn: vqn.to_string(),
        aqn: String::new(),
        vtype: kind.label().to_string(),
        // 分P 名：只有 MultiPart 有意义，其它模式留空免得模板拼出多余后缀
        part: match kind {
            bili_core::DownloadKind::MultiPart => item.title.clone(),
            _ => String::new(),
        },
        pubdate: Some(info.pubdate),
    }
}

/// 为一个条目准备命名方案（模板 + 上下文）
///
/// 只收集上下文，不渲染：`%vqn%` / `%aqn%` 要等任务内选中真实流后才确定
fn item_style(
    cfg: &Config,
    info: &bili_core::VideoInfo,
    item: &bili_core::PlanItem,
    kind: bili_core::DownloadKind,
    out_dir: &std::path::Path,
) -> NameStyle {
    let template = if cfg.file_template.trim().is_empty() {
        default_stem_template(kind).to_string()
    } else {
        cfg.file_template.clone()
    };
    NameStyle {
        template,
        folder: cfg.folder_template.clone(),
        base_dir: out_dir.to_path_buf(),
        ctx: naming_ctx(info, item, kind, ""),
    }
}

/// 重名处理：返回一个当前不存在的路径
fn resolve_conflict(dir: &std::path::Path, stem: &str, ext: &str, on_conflict: &str) -> PathBuf {
    let direct = dir.join(format!("{stem}.{ext}"));
    if on_conflict == "overwrite" || !direct.exists() {
        return direct;
    }
    let now = chrono::Local::now();
    for cand in bili_core::naming::dedup_candidates(stem, now, 64).into_iter().skip(1) {
        let p = dir.join(format!("{cand}.{ext}"));
        if !p.exists() {
            return p;
        }
    }
    direct
}

/// 任务内的命名方案
///
/// 名字必须等 `playurl` 回来才定：`%vqn%` / `%aqn%` 取决于实际选中哪条流。
/// 若在提交任务时就渲染，预览显示的画质与实际落盘会不一致（预览说 `1080P`
/// 实际没有），因此把模板与上下文一起带进任务，下载前再渲染一次
#[derive(Clone)]
struct NameStyle {
    template: String,
    folder: String,
    base_dir: PathBuf,
    ctx: bili_core::naming::NamingContext,
}

impl NameStyle {
    /// 用真实画质/音质渲染出 `(目录, 文件名主体)`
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

/// 为命名预览解析真实画质/音质标签（失败返回空串，预览仍可继续）
///
/// `%vqn%` / `%aqn%` 只有拿到 playurl 才知道；预览若显示空值会拼出
/// `标题--09` 这种断杠，用户会以为模板写错了。
/// 只探首个条目即可，同一视频的档位一致
async fn resolve_preview_labels(
    client: &mut BiliClient,
    plan: &bili_core::DownloadPlan,
    prefer_qn: i64,
    prefer_codec: &str,
    prefer_audio_qn: i64,
) -> (String, String) {
    let Some(first) = plan.items.first() else {
        return (String::new(), String::new());
    };
    let Ok(play) = client.get_playurl(&first.bvid, first.cid).await else {
        return (String::new(), String::new());
    };
    let vqn = play
        .select_video(prefer_qn, prefer_codec)
        .map(|s| bili_core::VideoQuality::from_qn(s.quality).short_label().to_string())
        .unwrap_or_default();
    let aqn = play
        .select_audio(prefer_audio_qn)
        .map(|a| bili_core::AudioQuality::from_qn(a.quality).short_label().to_string())
        .unwrap_or_default();
    (vqn, aqn)
}

/// 下载单个条目：解析 playurl → 下载视频/音频 → 混流
async fn download_item_to(
    job: ItemJob,
    reporter: Option<bili_task::Reporter>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<()> {
    use std::sync::atomic::Ordering;

    let ItemJob { bvid, cid, base_dir, mut style, prefer_qn, prefer_codec, prefer_audio_qn, on_conflict, up_uid, up_name, cover_url } = job;
    let bvid = bvid.as_str();

    let mut client = BiliClient::new_with_fingerprint().await?;
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    if cfg.is_logged_in() {
        client.set_cookie(cfg.cookie.clone());
    } else if let Ok(cookie) = std::env::var("BILI_COOKIE") {
        if !cookie.trim().is_empty() {
            client.set_cookie(cookie);
        }
    }
    client.refresh_wbi_keys().await?;

    // cid=0 表示调用方只给了 BV 号（批量模式），需要先解析出首个 cid。
    // 顺手补全命名上下文：批量模式提交时还没有标题，只能用 BV 号占位
    let cid = if cid == 0 {
        let info = client.get_video_info(bvid).await?;
        if style.ctx.title == bvid {
            style.ctx.title = info.title.clone();
            style.ctx.upnn = info.up_name.clone();
            style.ctx.uid = info.up_uid;
            style.ctx.season = info.title.clone();
            style.ctx.pubdate = Some(info.pubdate);
        }
        info.cid
    } else {
        cid
    };

    let play = client.get_playurl(bvid, cid).await?;
    let video = play
        .select_video(prefer_qn, &prefer_codec)
        .ok_or_else(|| anyhow!("{bvid}: 没有可用的视频流"))?;
    let audio = play.select_audio(prefer_audio_qn);

    // 名字用**实际选中**的画质/音质渲染，保证与预览一致
    let vqn = bili_core::VideoQuality::from_qn(video.quality).short_label();
    let aqn = audio
        .map(|a| bili_core::AudioQuality::from_qn(a.quality).short_label())
        .unwrap_or("");
    let (out_dir, stem) = style.render(vqn, aqn);
    let out_dir = out_dir.as_path();
    let stem = stem.as_str();

    let container = container_for_codec(&video.codecs);
    tokio::fs::create_dir_all(out_dir).await?;
    // 重名时换名而不是覆盖：用户可能只是想补下另一画质
    let dest = resolve_conflict(out_dir, stem, container.extension(), &on_conflict);
    // 提交任务时还不知道扩展名（占位 .pending），这里回写真实路径
    if let Some(r) = &reporter {
        r.set_dest(dest.clone());
    }
    // 临时文件放输出根目录：中途失败时不会在用户的归档文件夹里留垃圾
    tokio::fs::create_dir_all(&base_dir).await?;
    let tmp_video = base_dir.join(format!(".bili-{}-{}-video.m4s", bvid, cid));
    let tmp_audio = base_dir.join(format!(".bili-{}-{}-audio.m4s", bvid, cid));

    let dl = Downloader::new()?;
    // CDN 单机房挂掉很常见（实测 mirrorhw 稳定 403），
    // 所以逐个候选 URL 试，第一个探测成功的才用来下载
    let (video_url, v_total) = pick_reachable(&dl, video, &tmp_video).await?;
    let audio_pick = match &audio {
        Some(a) => pick_reachable(&dl, a, &tmp_audio).await.ok(),
        None => None,
    };
    let a_total = audio_pick.as_ref().map(|(_, t)| *t).unwrap_or(0);
    let grand = v_total + a_total;

    let opts = DownloadOptions::new(&video_url, &tmp_video)
        .referer(REFERER)
        .user_agent(UA)
        .concurrent(cfg.concurrency.clamp(1, 16))
        .cancellable(cancel.clone());
    let rep = reporter.clone();
    let v_size = dl
        .download(opts, move |p| {
            if let Some(r) = &rep {
                r.report(p.downloaded, grand, p.speed_bps);
            }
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
                .concurrent(cfg.concurrency.clamp(1, 16))
                .cancellable(cancel.clone());
            let rep = reporter.clone();
            let base = v_size;
            dl.download(opts, move |p| {
                if let Some(r) = &rep {
                    r.report(base + p.downloaded, grand, p.speed_bps);
                }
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
    if let Some(r) = &reporter {
        r.set_stage(bili_task::Stage::Muxing);
    }
    let audio_arg = if a_size > 0 { Some(tmp_audio.as_path()) } else { None };
    let mux_result: Result<()> = async {
        let muxer = Muxer::resolve(Some(std::path::Path::new(&cfg.ffmpeg_path)))?;
        muxer.mux(&tmp_video, audio_arg, &dest, |_| {}).await
    }
    .await;
    if let Err(e) = mux_result {
        // ffmpeg 缺失或混流失败时绝不能丢掉已下载的数据（策划？2.8-2）：
        // 裸流改名为 `<stem>.video.m4s` / `<stem>.audio.m4s` 留在输出目录，
        // 打印可手动混流的命令，任务按成功收尾（退出码 0）
        let salvaged_v = out_dir.join(format!("{stem}.video.m4s"));
        let salvaged_a = out_dir.join(format!("{stem}.audio.m4s"));
        // 半成品 MP4 只会让用户误当成完整视频，先删掉
        tokio::fs::remove_file(&dest).await.ok();
        tokio::fs::rename(&tmp_video, &salvaged_v).await.ok();
        if a_size > 0 {
            tokio::fs::rename(&tmp_audio, &salvaged_a).await.ok();
        }
        eprintln!("⚠️ 混流失败（{e:#}），已下载的裸流已保留，数据没有丢：");
        eprintln!("   视频: {}", salvaged_v.display());
        if a_size > 0 {
            eprintln!("   音频: {}", salvaged_a.display());
            eprintln!(
                "   手动混流: bili-cli mix \"{}\" \"{}\" \"{}\"",
                salvaged_v.display(),
                salvaged_a.display(),
                dest.display()
            );
        }
        return Ok(());
    }
    tokio::fs::remove_file(&tmp_video).await.ok();
    tokio::fs::remove_file(&tmp_audio).await.ok();

    // 附加内容：失败不影响主视频（视频已经下好了，不该因为弹幕挂了就报错）
    save_sidecar(&client, &cfg, bvid, cid, out_dir, stem).await;

    // 写下载记录。这一步晚于落盘：中途失败的任务不该出现在「已下载」列表里
    // 记录写失败也只警告——视频已经在磁盘上了，用户不该因为历史文件权限问题看到红叉
    record_download(&style, bvid, cid, dest.as_path(), up_uid, &up_name, &cover_url);

    if let Some(r) = &reporter {
        r.report(grand, grand, 0.0);
    }
    Ok(())
}

/// 把一次成功的下载写入历史（`vid = <bvid>-<cid>`）
///
/// 失败只打印警告：历史的定位是「方便回查」，不是事实来源
fn record_download(
    style: &NameStyle,
    bvid: &str,
    cid: u64,
    dest: &std::path::Path,
    up_uid: u64,
    up_name: &str,
    cover_url: &str,
) {
    let vid = format!("{bvid}-{cid}");
    let rec = bili_store::DownloadedRecord::new(
        up_uid,
        up_name,
        &style.ctx.title,
        cover_url,
        bvid,
        dest.parent().unwrap_or(dest),
        &vid,
    )
    .with_file(dest);
    // 每次成功都重新 load + upsert：批量并发下不能共享同一个 History 实例
    match bili_store::History::load() {
        Ok(mut h) => {
            if let Err(e) = h.upsert(rec) {
                eprintln!("  ⚠️ 下载记录写入失败（不影响文件）: {e:#}");
            }
        }
        Err(e) => eprintln!("  ⚠️ 读取历史失败（不影响文件）: {e:#}"),
    }
}

/// 按配置保存封面 / NFO / 弹幕，命名与主视频同主干
///
/// 单条失败只警告：主视频已成功，不该因为附带产物让整个任务判失败
async fn save_sidecar(
    client: &BiliClient,
    cfg: &Config,
    bvid: &str,
    cid: u64,
    out_dir: &std::path::Path,
    stem: &str,
) {
    if !(cfg.save_cover || cfg.write_nfo || cfg.save_danmaku) {
        return;
    }

    // 三项都需要视频信息（封面 URL / NFO 元数据），取一次共用
    let info = match client.get_video_info(bvid).await {
        Ok(i) => i,
        Err(e) => {
            eprintln!("  ⚠️ 附加内容跳过：取视频信息失败 {e:#}");
            return;
        }
    };

    if cfg.save_cover {
        let dest = out_dir.join(format!("{stem}.jpg"));
        match bili_content::download_cover(&info.cover_url, &dest).await {
            Ok(_) => println!("  + 封面 {}", dest.display()),
            Err(e) => eprintln!("  ⚠️ 封面保存失败: {e:#}"),
        }
    }

    if cfg.write_nfo {
        let dest = out_dir.join(format!("{stem}.nfo"));
        match bili_content::write_nfo(&info, &dest).await {
            Ok(_) => println!("  + NFO {}", dest.display()),
            Err(e) => eprintln!("  ⚠️ NFO 生成失败: {e:#}"),
        }
    }

    if cfg.save_danmaku {
        let xml_path = out_dir.join(format!("{stem}.xml"));
        match bili_content::download_danmaku(cid, &xml_path).await {
            Ok(_) => {
                // XML 转 ASS 后删掉中间文件，用户要的是能挂进播放器的字幕
                match tokio::fs::read_to_string(&xml_path).await {
                    Ok(xml) => match bili_content::parse_danmaku_xml(&xml) {
                        Ok(ds) if !ds.is_empty() => {
                            let ass = bili_content::danmaku_to_ass(&ds);
                            let ass_path = out_dir.join(format!("{stem}.ass"));
                            match tokio::fs::write(&ass_path, &ass).await {
                                Ok(()) => {
                                    println!("  + 弹幕 {} 条 → {}", ds.len(), ass_path.display());
                                    tokio::fs::remove_file(&xml_path).await.ok();
                                }
                                Err(e) => eprintln!("  ⚠️ 弹幕写入失败: {e}"),
                            }
                        }
                        Ok(_) => {
                            println!("  · 该视频暂无弹幕");
                            tokio::fs::remove_file(&xml_path).await.ok();
                        }
                        Err(e) => eprintln!("  ⚠️ 弹幕解析失败: {e:#}"),
                    },
                    Err(e) => eprintln!("  ⚠️ 弹幕读取失败: {e}"),
                }
            }
            Err(e) => eprintln!("  ⚠️ 弹幕下载失败: {e:#}"),
        }
    }
}

/// 按顺序探测候选 URL，返回第一个可用者的 `(url, 总字节数)`
///
/// B 站 playurl 会给出 1 个主 URL + 若干个备用 URL（不同 CDN 机房）。
/// 实测某些机房对特定视频稳定返回 403，因此不能只信 `best_url()`
/// 赌一把，必须能换源
async fn pick_reachable(
    dl: &Downloader,
    stream: &bili_core::StreamInfo,
    dest: &std::path::Path,
) -> Result<(String, u64)> {
    let candidates = stream.candidates();
    if candidates.is_empty() {
        bail!("没有可用的流地址");
    }
    let mut last_err = None;
    for url in candidates {
        let opts = DownloadOptions::new(&url, dest).referer(REFERER).user_agent(UA);
        match dl.probe_url(&opts).await {
            Ok((total, _)) => return Ok((url, total)),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("所有候选源都不可用")))
}

/// 下载单条流并打印进度（每 10% 一档）
async fn download_stream(dl: &Downloader, url: &str, dest: &PathBuf) -> Result<u64> {
    let (cfg, _) = Config::load_robust().unwrap_or_default();
    let opts = DownloadOptions::new(url, dest)
        .referer(REFERER)
        .user_agent(UA)
        .concurrent(cfg.concurrency.clamp(1, 16));
    let mut last_pct = 0u32;
    dl.download(opts, |p| {
        // checked_div 明确表达「总长度未知（分块传输）时百分比记为 0」
        let pct = p.downloaded.checked_mul(100).and_then(|v| v.checked_div(p.total)).unwrap_or(0) as u32;
        if pct / 10 > last_pct / 10 || pct == 100 {
            last_pct = pct;
            println!(
                "  {pct}% ({:.1}/{:.1} MB, {:.1} MB/s)",
                p.downloaded as f64 / 1024.0 / 1024.0,
                p.total as f64 / 1024.0 / 1024.0,
                p.speed_bps / 1024.0 / 1024.0
            );
        }
    })
    .await
}
/// M3-a 自检：走完整链路（generate → poll_once），但不等用户扫码
///
/// 用于验证 `LoginClient` 的两步在真机上都能拿到合法响应，
/// 且状态码映射正确（新二维码应为「未扫码」）
async fn cmd_qrprobe(_args: &[String]) -> Result<()> {
    let login = LoginClient::new()?;
    let qr = login.generate().await?;
    println!("生成二维码成功");
    println!("  qrcode_key = {}", qr.qrcode_key);
    println!("  url        = {}", qr.url);
    if !qr.url.contains("qrcode_key=") {
        return Err(anyhow!("二维码 URL 未包含 qrcode_key，格式可能已变更"));
    }

    let state = login.poll_once(&qr.qrcode_key).await?;
    match state {
        PollState::Waiting => {
            println!("✅ 轮询返回「未扫码」（86101），状态映射正确");
            Ok(())
        }
        PollState::Success { mid, .. } => {
            println!("⚠️ 意外：新二维码直接返回登录成功 (uid={mid})");
            Ok(())
        }
        other => Err(anyhow!("新二维码状态异常: {other:?}")),
    }
}
