//! M2-c：弹幕（XML）下载 + ASS 字幕转换。
//!
//! B 站弹幕接口 `https://comment.bilibili.com/{cid}.xml`：
//! - 通常返回 deflate 压缩的 XML（Content-Encoding: deflate），也可能直接是明文 XML。
//! - 每首歌用 `<d p="time,mode,fontsize,color,timestamp,pool,uid,rowid,weight">文本</d>`。
//!
//! `p` 字段含义（实测 B 站标准）：
//! - [0] 出现时间（秒，浮点）
//! - [1] 模式：1/2/3 滚动，4 底部固定，5 顶部固定，6 逆向滚动，7 高级弹幕，8 代码弹幕，9 BAS 弹幕
//! - [2] 字号（25 标准 / 18 小）
//! - [3] 颜色（十进制 RGB）
//! - [4] 发送时间戳
//!
//! ASS 样式对标原版 Bilidown：PlayResX=560 / PlayResY=420，字体列表，底部/顶部/滚动三种样式。

use std::path::Path;

use anyhow::{bail, Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use tracing::info;

use crate::http::content_client;

/// 单条弹幕。
#[derive(Debug, Clone, PartialEq)]
pub struct Danmaku {
    /// 出现时间（秒）。
    pub time: f64,
    /// 模式（1-3 滚动 / 4 底部 / 5 顶部 / 6 逆向 / 7 高级 / 8 代码 / 9 BAS）。
    pub mode: u8,
    /// 字号。
    pub font_size: u32,
    /// 颜色（0xRRGGBB）。
    pub color: u32,
    /// 文本内容。
    pub text: String,
}

/// 解析弹幕 XML（`<d p="...">text</d>`）。
///
/// 文本里的 HTML 实体（`&lt;` `&gt;` `&amp;` `&quot;` `&#39;`）由 quick-xml 解码。
pub fn parse_danmaku_xml(xml: &str) -> Result<Vec<Danmaku>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut out = Vec::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if e.name().as_ref() == b"d" {
                    let mut p_attr = None;
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"p" {
                            p_attr = Some(String::from_utf8_lossy(&attr.value).to_string());
                        }
                    }
                    let Some(p) = p_attr else { continue };
                    // 文本在 Start 之后由 Text 事件给出；这里先记录 p，随后读 text。
                    // 简化处理：用 reader 读下一个 Text（若为 Empty 则无文本）。
                    let text = read_element_text(&mut reader)?;
                    if let Some(dm) = parse_p(&p, &text) {
                        out.push(dm);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("弹幕 XML 解析失败: {e}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

/// 读到下一个 `</d>` 为止的文本。
fn read_element_text(reader: &mut Reader<&[u8]>) -> Result<String> {
    let mut text = String::new();
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Text(t)) => {
                text.push_str(&t.unescape().unwrap_or_default());
            }
            Ok(Event::CData(t)) => {
                text.push_str(&String::from_utf8_lossy(&t));
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"d" => break,
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow::anyhow!("弹幕文本解析失败: {e}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(text)
}

/// 解析 `p` 属性串。
fn parse_p(p: &str, text: &str) -> Option<Danmaku> {
    let parts: Vec<&str> = p.split(',').collect();
    if parts.len() < 4 {
        return None;
    }
    let time: f64 = parts[0].parse().ok()?;
    let mode: u8 = parts[1].parse().ok()?;
    let font_size: u32 = parts[2].parse().unwrap_or(25);
    let color: u32 = parts[3].parse().unwrap_or(0xFF_FF_FF);
    Some(Danmaku {
        time,
        mode,
        font_size,
        color,
        text: text.to_string(),
    })
}

/// 下载弹幕（自动处理 deflate 压缩）。
pub async fn download_danmaku(cid: u64, dest: &Path) -> Result<u64> {
    let url = format!("https://comment.bilibili.com/{cid}.xml");
    info!("下载弹幕: {url}");
    let client = content_client()?;
    let resp = client.get(&url).send().await?;
    let status = resp.status();
    if !status.is_success() {
        bail!("弹幕下载失败 HTTP {status}: {url}");
    }
    let bytes = resp.bytes().await?;
    if bytes.is_empty() {
        bail!("弹幕返回空内容: {url}");
    }

    // 明文 XML 直接存；deflate 压缩的解开后存。
    let xml: Vec<u8> = if bytes.starts_with(b"<?xml") || bytes.starts_with(b"<i>") {
        bytes.to_vec()
    } else {
        use std::io::Read;
        let mut out = Vec::new();
        flate2::read::DeflateDecoder::new(&bytes[..])
            .read_to_end(&mut out)
            .context("弹幕 deflate 解压失败")?;
        out
    };

    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(dest, &xml).await?;
    Ok(xml.len() as u64)
}

/// ASS 时间戳：`H:MM:SS.cc`（厘秒）。
pub fn ass_time(secs: f64) -> String {
    let total_cs = (secs.max(0.0) * 100.0).round() as u64;
    let cs = total_cs % 100;
    let total_s = total_cs / 100;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h}:{m:02}:{s:02}.{cs:02}")
}

/// ASS 颜色：`&HBBGGRR&`（ASS 是 BGR 顺序）。
///
/// 返回不含首尾修饰的 `BBGGRR` 十六进制，由调用处按 `\c&H{..}&` 拼接，
/// 避免多次出现 `&&` 造成解析器歧义。
pub fn ass_color(rgb: u32) -> String {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    format!("{b:02X}{g:02X}{r:02X}")
}

/// 转义 ASS 文本里的特殊字符（`{` `}` 会被当成标签，必须转义或替换）。
fn escape_ass_text(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('{', "\\{")
        .replace('}', "\\}")
        .replace('\n', " ")
}

/// 把弹幕列表转换为 ASS 字幕内容。
///
/// 布局对标原版：PlayResX=560 / PlayResY=420。
/// 采用**泳道（lane）分配**避免弹幕重叠：
/// - 每条滚动弹幕占用一个当前空闲的泳道，直到它滑出左边缘；
/// - 顶部/底部固定弹幕分别维护独立泳道。
pub fn danmaku_to_ass(danmakus: &[Danmaku]) -> String {
    const PLAY_RES_X: i32 = 560;
    const PLAY_RES_Y: i32 = 420;
    /// 滚动弹幕横穿屏幕的秒数。
    const SCROLL_DURATION: f64 = 8.0;
    /// 固定弹幕停留秒数。
    const FIXED_DURATION: f64 = 4.0;
    /// 单行高度（px）。
    const LANE_HEIGHT: i32 = 26;
    /// 上下边距。
    const MARGIN_Y: i32 = 16;

    let lane_count = (((PLAY_RES_Y - MARGIN_Y * 2) / LANE_HEIGHT).max(1)) as usize;
    let fixed_lanes = (lane_count / 2 + 1).max(1);

    let mut out = String::new();
    out.push_str("[Script Info]\n");
    out.push_str("ScriptType: v4.00+\n");
    out.push_str(&format!("PlayResX: {PLAY_RES_X}\n"));
    out.push_str(&format!("PlayResY: {PLAY_RES_Y}\n"));
    out.push_str("WrapStyle: 2\n");
    out.push_str("ScaledBorderAndShadow: yes\n\n");

    out.push_str("[V4+ Styles]\n");
    out.push_str("Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    // 三个样式：滚动（左上角对齐 + move）、顶部居中、底部居中
    out.push_str("Style: Scroll,Microsoft YaHei,25,&H00FFFFFF,&H00FFFFFF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,1,0,7,0,0,0,1\n");
    out.push_str("Style: Top,Microsoft YaHei,25,&H00FFFFFF,&H00FFFFFF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,1,0,8,0,0,0,1\n");
    out.push_str("Style: Bottom,Microsoft YaHei,25,&H00FFFFFF,&H00FFFFFF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,1,0,2,0,0,0,1\n\n");

    out.push_str("[Events]\n");
    out.push_str("Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");

    // 按时间排序，保证输出稳定
    let mut sorted: Vec<&Danmaku> = danmakus.iter().collect();
    sorted.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));

    // 各泳道的"可再次使用时间"
    let mut scroll_free = vec![0.0f64; lane_count];
    let mut top_free = vec![0.0f64; fixed_lanes];
    let mut bottom_free = vec![0.0f64; fixed_lanes];

    /// 挑一个空闲泳道；全忙时取最早释放的那个。
    fn pick_lane(free: &[f64], now: f64) -> usize {
        free.iter().position(|&f| f <= now).unwrap_or_else(|| {
            free.iter()
                .enumerate()
                .min_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(i, _)| i)
                .unwrap_or(0)
        })
    }

    for dm in sorted {
        if dm.text.trim().is_empty() {
            continue;
        }
        let text = escape_ass_text(&dm.text);
        let color = ass_color(dm.color);
        let start = dm.time;
        // 文本像素宽度估算（中文字符按字号宽度近似）
        let width_px = (dm.text.chars().count() as f64) * (dm.font_size as f64 * 0.9);

        match dm.mode {
            // 滚动弹幕（1/2/3 正向，6 逆向）
            1..=3 | 6 => {
                let end = start + SCROLL_DURATION;
                let lane = pick_lane(&scroll_free, start);
                // 文本完全穿出屏幕所需时间，作为该泳道被占用的时长
                let full_travel = SCROLL_DURATION * (PLAY_RES_X as f64 / (PLAY_RES_X as f64 + width_px));
                scroll_free[lane] = start + full_travel.max(0.2);

                let y = MARGIN_Y + lane as i32 * LANE_HEIGHT;
                let (x0, x1) = if dm.mode == 6 {
                    (-(width_px as i32), PLAY_RES_X) // 逆向：左进右出
                } else {
                    (PLAY_RES_X, -(width_px as i32)) // 正向：右进左出
                };
                out.push_str(&format!(
                    "Dialogue: 0,{},{},Scroll,,0,0,0,,{{\\an7\\move({x0},{y},{x1},{y})\\c&H{color}&}}{text}\n",
                    ass_time(start),
                    ass_time(end)
                ));
            }
            // 顶部固定
            5 => {
                let end = start + FIXED_DURATION;
                let lane = pick_lane(&top_free, start);
                top_free[lane] = end;
                let y = MARGIN_Y + lane as i32 * LANE_HEIGHT;
                out.push_str(&format!(
                    "Dialogue: 0,{},{},Top,,0,0,0,,{{\\an8\\pos({},{y})\\c&H{color}&}}{text}\n",
                    ass_time(start),
                    ass_time(end),
                    PLAY_RES_X / 2
                ));
            }
            // 底部固定（模式 4）
            4 => {
                let end = start + FIXED_DURATION;
                let lane = pick_lane(&bottom_free, start);
                bottom_free[lane] = end;
                let y = PLAY_RES_Y - MARGIN_Y - lane as i32 * LANE_HEIGHT;
                out.push_str(&format!(
                    "Dialogue: 0,{},{},Bottom,,0,0,0,,{{\\an2\\pos({},{y})\\c&H{color}&}}{text}\n",
                    ass_time(start),
                    ass_time(end),
                    PLAY_RES_X / 2
                ));
            }
            // 高级/代码/BAS 弹幕需要脚本引擎，暂跳过
            _ => continue,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?><i><chatserver>chat.bilibili.com</chatserver><d p="3.84800,4,25,15138834,1605642675,0,f6809e83,41156870239420421,10">底部弹幕</d><d p="31.27900,1,25,16777215,1629257500,0,6195671e,53564565368166912,10">滚动弹幕 &amp; 转义</d></i>"#;

    #[test]
    fn parses_danmaku() {
        let dms = parse_danmaku_xml(SAMPLE).unwrap();
        assert_eq!(dms.len(), 2);
        assert!((dms[0].time - 3.848).abs() < 1e-9);
        assert_eq!(dms[0].mode, 4);
        assert_eq!(dms[0].color, 15138834);
        assert_eq!(dms[0].text, "底部弹幕");
        assert_eq!(dms[1].mode, 1);
        // HTML 实体由解析器解码
        assert_eq!(dms[1].text, "滚动弹幕 & 转义");
    }

    #[test]
    fn ass_time_format() {
        assert_eq!(ass_time(0.0), "0:00:00.00");
        assert_eq!(ass_time(3.848), "0:00:03.85");
        assert_eq!(ass_time(3661.5), "1:01:01.50");
    }

    #[test]
    fn ass_color_bgr_order() {
        // 0xFF0000 (红) → BGR 分量 "0000FF"
        assert_eq!(ass_color(0xFF0000), "0000FF");
        // 0x00FF00 (绿) → "00FF00"
        assert_eq!(ass_color(0x00FF00), "00FF00");
        // 白 → "FFFFFF"
        assert_eq!(ass_color(0xFFFFFF), "FFFFFF");
    }

    #[test]
    fn ass_output_has_header_and_events() {
        let dms = parse_danmaku_xml(SAMPLE).unwrap();
        let ass = danmaku_to_ass(&dms);
        assert!(ass.contains("[Script Info]"));
        assert!(ass.contains("PlayResX: 560"));
        assert!(ass.contains("PlayResY: 420"));
        assert!(ass.contains("[Events]"));
        assert!(ass.contains("Style: Scroll"));
        // 底部弹幕走 Bottom 样式
        assert!(ass.contains(",Bottom,"));
        // 滚动弹幕走 Scroll 样式 + move
        assert!(ass.contains(",Scroll,"));
        assert!(ass.contains("\\move("));
    }

    #[test]
    fn escapes_braces() {
        assert_eq!(escape_ass_text("a{b}c"), "a\\{b\\}c");
        assert_eq!(escape_ass_text("x\ny"), "x y");
    }

    #[test]
    fn concurrent_scroll_danmakus_use_distinct_lanes() {
        // 同一时刻 4 条滚动弹幕：应落在不同 y 坐标（泳道），避免重叠
        let dms: Vec<Danmaku> = (0..4)
            .map(|i| Danmaku {
                time: 10.0,
                mode: 1,
                font_size: 25,
                color: 0xFFFFFF,
                text: format!("弹幕{i}"),
            })
            .collect();
        let ass = danmaku_to_ass(&dms);
        let ys: Vec<String> = ass
            .lines()
            .filter(|l| l.contains(",Scroll,"))
            .filter_map(|l| {
                let start = l.find("\\move(")? + 6;
                let rest = &l[start..];
                let end = rest.find(')')?;
                let parts: Vec<&str> = rest[..end].split(',').collect();
                parts.get(1).map(|s| s.to_string())
            })
            .collect();
        assert_eq!(ys.len(), 4);
        let unique: std::collections::HashSet<&String> = ys.iter().collect();
        assert_eq!(unique.len(), 4, "4 条同时刻滚动弹幕应各占一个泳道, got {ys:?}");
    }

    #[test]
    fn lane_reused_after_scroll_completes() {
        // 时间上完全错开的弹幕可以复用同一泳道（y 相同）
        let dms: Vec<Danmaku> = (0..3)
            .map(|i| Danmaku {
                time: 10.0 + i as f64 * 30.0,
                mode: 1,
                font_size: 25,
                color: 0xFFFFFF,
                text: "x".to_string(),
            })
            .collect();
        let ass = danmaku_to_ass(&dms);
        let ys: Vec<String> = ass
            .lines()
            .filter(|l| l.contains(",Scroll,"))
            .filter_map(|l| {
                let start = l.find("\\move(")? + 6;
                let rest = &l[start..];
                let end = rest.find(')')?;
                let parts: Vec<&str> = rest[..end].split(',').collect();
                parts.get(1).map(|s| s.to_string())
            })
            .collect();
        assert_eq!(ys.len(), 3);
        let unique: std::collections::HashSet<&String> = ys.iter().collect();
        assert_eq!(unique.len(), 1, "错开的弹幕应复用同一泳道, got {ys:?}");
    }
}
