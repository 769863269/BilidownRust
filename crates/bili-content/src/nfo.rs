//! M2-e：生成 Kodi / Jellyfin 兼容的 `movie.nfo` 元数据文件。
//!
//! 参考 Kodi movie NFO 规范：
//! <https://kodi.wiki/view/NFO_files/Movies>
//!
//! 输出结构：
//! ```xml
//! <?xml version="1.0" encoding="utf-8" standalone="yes"?>
//! <movie>
//!   <title>标题</title>
//!   <originaltitle>原标题</originaltitle>
//!   <plot>简介</plot>
//!   <runtime>分钟</runtime>
//!   <uniqueid type="bilibili" default="true">BV1xx411c7mD</uniqueid>
//!   <studio>UP主</studio>
//!   <thumb>封面URL</thumb>
//!   <premiered>2024-01-01</premiered>
//!   <genre>分区</genre>
//!   <tag>标签</tag>
//!   ...
//! </movie>
//! ```

use std::path::Path;

use anyhow::Result;
use bili_core::VideoInfo;

/// 把 Unix 秒转成 NFO 需要的 `YYYY-MM-DD` 日期。
///
/// 使用纯算术（不引入 chrono），按 UTC 民用日换算。
pub fn unix_to_date(secs: i64) -> String {
    if secs <= 0 {
        return String::new();
    }
    // Howard Hinnant 的 civil_from_days 算法。
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// XML 文本转义（属性与文本共用，保守地多转义两个引号）。
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// 生成 NFO XML 文本。
pub fn build_nfo(info: &VideoInfo) -> String {
    let mut x = String::new();
    x.push_str("<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\"?>\n");
    x.push_str("<movie>\n");
    x.push_str(&format!("  <title>{}</title>\n", esc(&info.title)));
    x.push_str(&format!("  <originaltitle>{}</originaltitle>\n", esc(&info.title)));
    x.push_str(&format!("  <plot>{}</plot>\n", esc(&info.desc)));
    // runtime 单位为分钟，至少 1 分钟
    let minutes = info.duration.div_ceil(60).max(1);
    x.push_str(&format!("  <runtime>{minutes}</runtime>\n"));
    x.push_str(&format!(
        "  <uniqueid type=\"bilibili\" default=\"true\">{}</uniqueid>\n",
        esc(&info.bvid)
    ));
    x.push_str(&format!("  <studio>{}</studio>\n", esc(&info.up_name)));
    let cover = if info.cover_url.starts_with("//") {
        format!("https:{}", info.cover_url)
    } else {
        info.cover_url.clone()
    };
    x.push_str(&format!("  <thumb>{}</thumb>\n", esc(&cover)));
    let date = unix_to_date(info.pubdate);
    if !date.is_empty() {
        x.push_str(&format!("  <premiered>{date}</premiered>\n"));
        x.push_str(&format!("  <year>{}</year>\n", &date[..4]));
    }
    if !info.tname.is_empty() {
        x.push_str(&format!("  <genre>{}</genre>\n", esc(&info.tname)));
    }
    for tag in &info.tags {
        if !tag.trim().is_empty() {
            x.push_str(&format!("  <tag>{}</tag>\n", esc(tag)));
        }
    }
    // UP 主作为演员/导演条目，便于媒体库归类
    if !info.up_name.is_empty() {
        x.push_str("  <actor>\n");
        x.push_str(&format!("    <name>{}</name>\n", esc(&info.up_name)));
        x.push_str("    <role>UP主</role>\n");
        x.push_str("  </actor>\n");
        x.push_str(&format!("  <director>{}</director>\n", esc(&info.up_name)));
    }
    x.push_str(&format!(
        "  <uniqueid type=\"bilibili-aid\">{}</uniqueid>\n",
        info.aid
    ));
    x.push_str("  <source>Bilibili</source>\n");
    x.push_str("</movie>\n");
    x
}

/// 写入 NFO 文件（UTF-8 无 BOM）。
pub async fn write_nfo(info: &VideoInfo, dest: &Path) -> Result<u64> {
    let xml = build_nfo(info);
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(dest, xml.as_bytes()).await?;
    Ok(xml.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bili_core::PageInfo;

    fn sample() -> VideoInfo {
        VideoInfo {
            bvid: "BV17x411w7KC".into(),
            aid: 170001,
            cid: 279786,
            title: "测试 & <标题>".into(),
            up_name: "UP\"主".into(),
            up_uid: 123,
            duration: 199,
            cover_url: "//i2.hdslb.com/bfs/archive/x.jpg".into(),
            desc: "多行\n简介 & 说明".into(),
            pages: vec![PageInfo { cid: 279786, page: 1, part: "P1".into(), duration: 199 }],
            is_vip: false,
            pubdate: 1_700_000_000,
            tname: "鬼畜调教".into(),
            tags: vec!["鬼畜".into(), "鬼畜调教".into()],
            season: None,
        }
    }

    #[test]
    fn date_conversion() {
        assert_eq!(unix_to_date(0), "");
        assert_eq!(unix_to_date(-5), "");
        // 1970-01-01
        assert_eq!(unix_to_date(86_400), "1970-01-02");
        // 2023-11-14 (1700000000 UTC)
        assert_eq!(unix_to_date(1_700_000_000), "2023-11-14");
        // 闰日 2024-02-29
        assert_eq!(unix_to_date(1_709_164_800), "2024-02-29");
    }

    #[test]
    fn escapes_special_chars() {
        let x = build_nfo(&sample());
        assert!(x.contains("<title>测试 &amp; &lt;标题&gt;</title>"));
        assert!(x.contains("<studio>UP&quot;主</studio>"));
        assert!(x.contains("<plot>多行\n简介 &amp; 说明</plot>"));
    }

    #[test]
    fn includes_key_fields() {
        let x = build_nfo(&sample());
        assert!(x.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\"?>"));
        assert!(x.contains("<runtime>4</runtime>")); // 199s → 4min
        assert!(x.contains("<uniqueid type=\"bilibili\" default=\"true\">BV17x411w7KC</uniqueid>"));
        assert!(x.contains("<uniqueid type=\"bilibili-aid\">170001</uniqueid>"));
        assert!(x.contains("<thumb>https://i2.hdslb.com/bfs/archive/x.jpg</thumb>"));
        assert!(x.contains("<premiered>2023-11-14</premiered>"));
        assert!(x.contains("<year>2023</year>"));
        assert!(x.contains("<genre>鬼畜调教</genre>"));
        assert!(x.contains("<tag>鬼畜</tag>"));
        assert!(x.contains("<director>UP&quot;主</director>"));
        assert!(x.ends_with("</movie>\n"));
    }

    #[test]
    fn omits_optional_fields_when_empty() {
        let mut info = sample();
        info.pubdate = 0;
        info.tname.clear();
        info.tags.clear();
        let x = build_nfo(&info);
        assert!(!x.contains("<premiered>"));
        assert!(!x.contains("<year>"));
        assert!(!x.contains("<genre>"));
        assert!(!x.contains("<tag>"));
    }
}
