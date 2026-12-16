//! M2-d：CC 字幕（JSON）→ SRT 转换。
//!
//! B 站 CC 字幕接口 `x/player/v2`（需 WBI 签名 + 登录 Cookie）返回：
//! ```json
//! { "subtitle": { "subtitles": [ { "lan": "zh-CN", "subtitle_url": "//aisubtitle.hdslb.com/..." } ] } }
//! ```
//! `subtitle_url` 指向的 JSON 结构：
//! ```json
//! { "font_size": 0.4, "body": [ { "from": 0.0, "to": 2.5, "location": 2, "content": "文本" }, ... ] }
//! ```
//!
//! 注意：字幕列表需要登录 Cookie（SESSDATA）才返回，未登录时 `subtitles` 为空数组。

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use tracing::info;

use crate::http::content_client;

/// CC 字幕文件顶层结构。
#[derive(Debug, Deserialize)]
pub struct CcSubtitle {
    #[serde(default)]
    pub body: Vec<CcLine>,
}

/// 单行字幕。
#[derive(Debug, Deserialize)]
pub struct CcLine {
    /// 起始时间（秒，浮点）。
    pub from: f64,
    /// 结束时间（秒，浮点）。
    pub to: f64,
    /// 内容。
    #[serde(default)]
    pub content: String,
}

/// SRT 时间戳：`HH:MM:SS,mmm`。
pub fn srt_time(secs: f64) -> String {
    let total_ms = (secs.max(0.0) * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

/// 把 CC 字幕 JSON 转为 SRT 文本。
///
/// - 空内容行跳过；
/// - `to <= from` 的异常行跳过；
/// - 输出按 `from` 排序。
pub fn cc_to_srt(sub: &CcSubtitle) -> String {
    let mut lines: Vec<&CcLine> = sub
        .body
        .iter()
        .filter(|l| !l.content.trim().is_empty() && l.to > l.from)
        .collect();
    lines.sort_by(|a, b| a.from.partial_cmp(&b.from).unwrap_or(std::cmp::Ordering::Equal));

    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        out.push_str(&format!("{}\n", i + 1));
        out.push_str(&format!(
            "{} --> {}\n",
            srt_time(line.from),
            srt_time(line.to)
        ));
        out.push_str(line.content.trim());
        out.push_str("\n\n");
    }
    out
}

/// 解析 CC 字幕 JSON 文本。
pub fn parse_cc_json(json: &str) -> Result<CcSubtitle> {
    serde_json::from_str(json).context("CC 字幕 JSON 解析失败")
}

/// 下载 CC 字幕 JSON 并转为 SRT。
///
/// `url` 支持协议相对形式（`//aisubtitle.hdslb.com/...`）。
pub async fn download_subtitle_as_srt(url: &str, dest: &Path) -> Result<u64> {
    let url = if let Some(rest) = url.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        url.to_string()
    };
    if url.is_empty() {
        bail!("字幕 URL 为空");
    }
    info!("下载 CC 字幕: {url}");
    let client = content_client()?;
    let resp = client.get(&url).send().await?.error_for_status()?;
    let json = resp.text().await?;
    let sub = parse_cc_json(&json)?;
    let srt = cc_to_srt(&sub);
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(dest, &srt).await?;
    Ok(srt.len() as u64)
}

/// 把 SRT 文本剥成纯文本（每条字幕一行，去掉序号与时间轴）。
///
/// 原版工具页的「SRT字幕 -> 纯文本」就是这个行为。规则：
/// - 以 `数字` 单独成行的行是序号，丢弃；
/// - 含 `-->` 的行是时间轴，丢弃；
/// - 其余行的 HTML 标签（`<i>`、`{\an8}` 之类）剥掉；
/// - 连续多条字幕合并时用换行分隔，空行压成一个换行。
pub fn srt_to_text(srt: &str) -> String {
    // 记事本 / 部分播放器写出的 SRT 带 UTF-8 BOM；不剥掉的话首行序号
    // `\u{FEFF}1` 不是纯数字，会被当成正文留下（实测「1」出现在输出第一行）。
    let srt = srt.strip_prefix('\u{feff}').unwrap_or(srt);
    let mut out = String::new();
    for line in srt.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        // 序号行：纯数字
        if t.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        // 时间轴行
        if t.contains("-->") {
            continue;
        }
        let cleaned = strip_tags(t);
        if !cleaned.is_empty() {
            out.push_str(&cleaned);
            out.push('\n');
        }
    }
    out
}

/// 去掉 `<...>` HTML 标签和 `{...}` ASS 覆盖码。
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth_angle = 0usize;
    let mut depth_brace = 0usize;
    for ch in s.chars() {
        match ch {
            '<' => depth_angle += 1,
            '>' if depth_angle > 0 => depth_angle -= 1,
            '{' => depth_brace += 1,
            '}' if depth_brace > 0 => depth_brace -= 1,
            c if depth_angle == 0 && depth_brace == 0 => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    // 注意：内容含 `"#FFFFFF"`，其中的 `"#` 会提前闭合 r#"..."#，故用 r##"..."##
    const SAMPLE: &str = r##"{
        "font_size": 0.4,
        "font_color": "#FFFFFF",
        "body": [
            {"from": 3.5, "to": 1.0, "location": 2, "content": "非法行(to<from)"},
            {"from": 0.0, "to": 2.5, "location": 2, "content": "第一句"},
            {"from": 2.5, "to": 5.0, "location": 2, "content": "第二句"},
            {"from": 5.0, "to": 7.0, "location": 2, "content": "   "},
            {"from": 3661.25, "to": 3663.5, "location": 2, "content": "一小时后的字幕"}
        ]
    }"##;

    #[test]
    fn srt_time_format() {
        assert_eq!(srt_time(0.0), "00:00:00,000");
        assert_eq!(srt_time(2.5), "00:00:02,500");
        assert_eq!(srt_time(3661.25), "01:01:01,250");
        assert_eq!(srt_time(0.0004), "00:00:00,000");
    }

    #[test]
    fn converts_to_srt() {
        let sub = parse_cc_json(SAMPLE).unwrap();
        let srt = cc_to_srt(&sub);
        // 3 条有效（跳过 to<from 和空白行）
        assert_eq!(srt.matches("-->").count(), 3);
        assert!(srt.starts_with("1\n00:00:00,000 --> 00:00:02,500\n第一句"));
        assert!(srt.contains("3\n01:01:01,250 --> 01:01:03,500\n一小时后的字幕"));
        // 序号连续（第一条在文件开头，其后每条前有空行）
        assert!(srt.starts_with("1\n"), "SRT 应从序号 1 开头, got: {srt}");
        assert!(srt.contains("\n\n2\n"), "应含序号 2, got: {srt}");
        assert!(srt.contains("\n\n3\n"), "应含序号 3, got: {srt}");
    }

    #[test]
    fn empty_body_gives_empty_srt() {
        let sub = parse_cc_json(r#"{"body":[]}"#).unwrap();
        assert_eq!(cc_to_srt(&sub), "");
    }

    #[test]
    fn missing_body_field_is_tolerated() {
        let sub = parse_cc_json("{}").unwrap();
        assert!(sub.body.is_empty());
    }

    #[test]
    fn srt_to_text_drops_index_and_timeline() {
        let srt = "1\n00:00:00,000 --> 00:00:02,500\n第一句\n\n2\n00:00:02,500 --> 00:00:05,000\n<i>第二句</i>\n\n";
        let text = srt_to_text(srt);
        assert_eq!(text, "第一句\n第二句\n");
    }

    #[test]
    fn srt_to_text_strips_ass_override() {
        let srt = "1\n00:00:01,000 --> 00:00:02,000\n{\\an8}上方字幕\n";
        assert_eq!(srt_to_text(srt), "上方字幕\n");
    }

    #[test]
    fn srt_to_text_keeps_text_with_digits_inside() {
        // 只丢弃「整行都是数字」的序号行；正文里的数字必须保留。
        let srt = "1\n00:00:01,000 --> 00:00:02,000\n2024 年了\n";
        assert_eq!(srt_to_text(srt), "2024 年了\n");
    }

    #[test]
    fn srt_to_text_on_empty_input() {
        assert_eq!(srt_to_text(""), "");
    }

    #[test]
    fn srt_to_text_strips_bom_on_first_index() {
        // 带 BOM 时首行序号会被误当正文（实测输出多出一行 "1"）。
        let srt = "\u{feff}1\n00:00:00,000 --> 00:00:01,000\n第一句\n";
        assert_eq!(srt_to_text(srt), "第一句\n");
    }
}
