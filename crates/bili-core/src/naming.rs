//! 文件/文件夹命名引擎，兼容原版 Bilidown 的变量体系。
//!
//! 原版把命名规则当成卖点：用户用 `%title%-%upnn%-%dd:YYYY%` 这类模板
//! 决定归档结构。这里把模板渲染实现成纯函数（不碰文件系统），
//! 因为「哪个变量渲染成什么」是用户可见的行为契约，必须有测试锁住。
//!
//! 支持两类变量：
//! - 普通变量：`%title%`、`%upnn%`、`%index%`……
//! - 带参数变量：`%dd:YYYYMMDD%`（日期格式）、`%index:00%`（补零）

use std::collections::HashMap;

use chrono::{DateTime, Local, TimeZone};
use serde::{Deserialize, Serialize};

/// 非法文件名字符（Windows 与通用平台交集）。
const ILLEGAL_CHARS: &[char] = &['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// Windows 保留设备名：即使加了扩展名也无法创建文件。
const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 单段文件名/文件夹名的最大长度（字节）。
///
/// Windows 单个组件上限 255 字节，但中文标题占 3 字节，B 站标题又常有整句，
/// 因此留出余量截断到 120 字符，避免 `os error 206`（文件名过长）。
pub const MAX_NAME_CHARS: usize = 120;

pub fn sanitize(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| if ILLEGAL_CHARS.contains(&c) { '_' } else { c })
        // 控制字符会破坏文件系统与终端输出
        .map(|c| if c.is_control() { '_' } else { c })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .to_string();

    let truncated = truncate_chars(&cleaned, MAX_NAME_CHARS);
    let result = truncated.trim().to_string();

    // 空名或纯点号会让路径变成「目录/」「.」「..」，必须兜底。
    if result.is_empty() || result.chars().all(|c| c == '.') {
        return "_".to_string();
    }
    // `CON` 之类保留名加下划线，否则 Windows 直接拒绝创建。
    let stem_upper = result
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if RESERVED_NAMES.contains(&stem_upper.as_str()) {
        return format!("_{result}");
    }
    result
}

/// 按字符（非字节）截断，避免把多字节字符切一半导致乱码。
fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    s.chars().take(max_chars).collect()
}

/// 命名上下文：模板里每个变量都从这里取值。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NamingContext {
    /// 视频 / 分P / 单集的标题。
    pub title: String,
    /// 合集（分节）名，用于归档到合集文件夹。
    pub season: String,
    /// UP 主昵称。
    pub upnn: String,
    pub uid: u64,
    pub bv: String,
    pub cid: u64,
    /// 计划内序号（1 起）。
    pub index: usize,
    /// 画质名（`1080P` / `4K`），未知留空。
    pub vqn: String,
    /// 音质名（`192K`），未知留空。
    pub aqn: String,
    /// 类型：`单视频` / `分P` / `合集`。
    pub vtype: String,
    /// 分 P 名（`MultiPart` 时有值）。
    pub part: String,
    /// 发布日期（Unix 秒），`None` 表示未知。
    pub pubdate: Option<i64>,
}

impl NamingContext {
    /// 展开成变量名 → 值映射，交给 `render` 使用。
    pub fn to_map(&self) -> HashMap<String, String> {
        let mut m = HashMap::new();
        m.insert("title".to_string(), self.title.clone());
        m.insert("season".to_string(), self.season.clone());
        m.insert("upnn".to_string(), self.upnn.clone());
        m.insert("uid".to_string(), self.uid.to_string());
        m.insert("bv".to_string(), self.bv.clone());
        m.insert("cid".to_string(), self.cid.to_string());
        m.insert("index".to_string(), self.index.to_string());
        m.insert("vqn".to_string(), self.vqn.clone());
        m.insert("aqn".to_string(), self.aqn.clone());
        m.insert("vtype".to_string(), self.vtype.clone());
        m.insert("part".to_string(), self.part.clone());
        // 组合变量：原版用它们直接拼出「UP主-UID」式文件夹名。
        m.insert("upnn-uid".to_string(), format!("{}-{}", self.upnn, self.uid));
        m.insert("uid-upnn".to_string(), format!("{}-{}", self.uid, self.upnn));
        m
    }
}

/// 使用变量上下文渲染模板，例如 `%title%-%upnn%-%dd:YYYY%`。
///
/// 渲染顺序很重要：带参数的变量（`%index:00%`）必须先替换，
/// 否则 `%index%` 规则会把 `%index:00%` 的前半截吃掉，留下 `00%` 垃圾。
pub fn render(template: &str, ctx: &HashMap<String, String>, now: DateTime<Local>) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;

    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            // 落单的 `%` 原样保留，别静默吞掉用户输入。
            out.push('%');
            rest = after;
            continue;
        };
        let token = &after[..end];
        match expand_token(token, ctx, now) {
            Some(value) => out.push_str(&value),
            // 未知变量原样保留，方便用户看出模板拼错在哪。
            None => {
                out.push('%');
                out.push_str(token);
                out.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    sanitize(&out)
}

fn expand_token(token: &str, ctx: &HashMap<String, String>, now: DateTime<Local>) -> Option<String> {
    let (name, arg) = match token.split_once(':') {
        Some((n, a)) => (n, Some(a)),
        None => (token, None),
    };

    match (name, arg) {
        // 下载日期 dd / 发布日期 pd，带日期格式参数。
        ("dd", Some(fmt)) => format_date(now, fmt),
        ("pd", Some(fmt)) => ctx
            .get("__pd_ts")
            .and_then(|s| s.parse::<i64>().ok())
            .and_then(|ts| Local.timestamp_opt(ts, 0).single())
            .and_then(|dt| format_date(dt, fmt))
            .or_else(|| format_date(now, fmt)),
        ("dd", None) => Some(format_date(now, "YYYYMMDD")?),
        ("pd", None) => ctx
            .get("__pd_ts")
            .and_then(|s| s.parse::<i64>().ok())
            .and_then(|ts| Local.timestamp_opt(ts, 0).single())
            .map(|dt| format_date(dt, "YYYYMMDD").unwrap_or_default())
            .or_else(|| format_date(now, "YYYYMMDD")),

        // 序号补零：`%index%`=1 / `%index:0%`=1 / `%index:00%`=01 / `%index:01%`=02（原版语义）
        ("index", Some(width)) => {
            let idx: usize = ctx.get("index")?.parse().ok()?;
            Some(match width {
                "00" => format!("{idx:02}"),
                "01" => format!("{:02}", idx + 1),
                _ => idx.to_string(),
            })
        }
        // 隐藏彩蛋：版本号
        ("v", None) => Some(env!("CARGO_PKG_VERSION").to_string()),
        (name, None) => ctx.get(name).cloned(),
        _ => None,
    }
}

fn format_date(now: DateTime<Local>, fmt: &str) -> Option<String> {
    Some(match fmt {
        "YYYY" => now.format("%Y").to_string(),
        "MM" => now.format("%m").to_string(),
        "DD" => now.format("%d").to_string(),
        "YYYYMMDD" => now.format("%Y%m%d").to_string(),
        "YYYY-MM-DD" => now.format("%Y-%m-%d").to_string(),
        "HHMMSS" => now.format("%H%M%S").to_string(),
        _ => return None,
    })
}

/// 渲染一个**路径**模板（文件或文件夹），按 `/` 拆成多级并逐级净化。
///
/// 不能整体 `sanitize` 后再建目录：那样会把用户写的层级分隔符
/// 一起转成 `_`，`%upnn%/%title%` 就退化成单个超长文件名。
pub fn render_path(template: &str, ctx: &HashMap<String, String>, now: DateTime<Local>) -> Vec<String> {
    template
        .split(['/', '\\'])
        .map(|seg| seg.trim())
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .map(|seg| render(seg, ctx, now))
        .filter(|seg| !seg.is_empty())
        .collect()
}

/// 名字冲突时的候选名生成器：`原名` → `原名_20261214_153000` → `原名_2`……
///
/// 原版做法是重名加时间戳；这里先试时间戳，还撞就加序号，
/// 保证多次同名下载不会互相覆盖（也不会无限循环）。
pub fn dedup_candidates(stem: &str, now: DateTime<Local>, limit: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(limit);
    out.push(stem.to_string());
    if limit <= 1 {
        return out;
    }
    let ts = now.format("%Y%m%d_%H%M%S").to_string();
    out.push(format!("{stem}_{ts}"));
    for i in 2..limit {
        out.push(format!("{stem}_{ts}_{i}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> HashMap<String, String> {
        let mut c = NamingContext {
            title: "测试视频".into(),
            season: "某合集".into(),
            upnn: "UP主".into(),
            uid: 42,
            bv: "BV17x411w7KC".into(),
            cid: 7,
            index: 3,
            vqn: "1080P".into(),
            aqn: "192K".into(),
            vtype: "合集".into(),
            part: "第一话".into(),
            pubdate: Some(1_700_000_000),
        }
        .to_map();
        c.insert("__pd_ts".into(), "1700000000".into());
        c
    }

    fn at(y: i32, m: u32, d: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
    }

    #[test]
    fn sanitizes_illegal_chars() {
        assert_eq!(sanitize("a/b:c*d?e\"f<g>h|i"), "a_b_c_d_e_f_g_h_i");
    }

    #[test]
    fn renders_template() {
        let out = render("%title%-%upnn%-%index:00%-%dd:YYYY%", &ctx(), at(2026, 12, 14));
        assert_eq!(out, "测试视频-UP主-03-2026");
    }

    #[test]
    fn index_padding_matches_original() {
        // 原版语义：%index% 与 %index:0% 都输出原值，%index:01% 输出 index+1
        assert_eq!(render("%index%", &ctx(), at(2026, 12, 14)), "3");
        assert_eq!(render("%index:0%", &ctx(), at(2026, 12, 14)), "3");
        assert_eq!(render("%index:00%", &ctx(), at(2026, 12, 14)), "03");
        assert_eq!(render("%index:01%", &ctx(), at(2026, 12, 14)), "04");
    }

    #[test]
    fn parameterised_vars_win_over_bare_name() {
        // 若先替换 %index%，会留下 "00%" 这样的垃圾
        assert_eq!(render("%index:00%", &ctx(), at(2026, 12, 14)), "03");
        assert_eq!(render("%dd:YYYYMMDD%", &ctx(), at(2026, 12, 14)), "20261214");
        assert_eq!(render("%dd:YYYY-MM-DD%", &ctx(), at(2026, 12, 14)), "2026-12-14");
    }

    #[test]
    fn publish_date_uses_given_timestamp() {
        // pd 必须用发布日期而不是当前时间，否则归档文件夹会按今天建。
        let out = render("%pd:YYYY%", &ctx(), at(2026, 12, 14));
        assert_eq!(out, "2023", "1700000000 = 2023-11-15 (本地时区)");
    }

    #[test]
    fn unknown_variable_is_kept_verbatim() {
        assert_eq!(render("%nope%", &ctx(), at(2026, 12, 14)), "%nope%");
        assert_eq!(render("50%", &ctx(), at(2026, 12, 14)), "50%");
    }

    #[test]
    fn combined_folder_vars() {
        assert_eq!(render("%upnn-uid%", &ctx(), at(2026, 12, 14)), "UP主-42");
        assert_eq!(render("%uid-upnn%", &ctx(), at(2026, 12, 14)), "42-UP主");
    }

    #[test]
    fn version_easter_egg() {
        assert!(render("%v%", &ctx(), at(2026, 12, 14)).starts_with("0."));
    }

    #[test]
    fn render_path_keeps_hierarchy() {
        let segs = render_path("%upnn%/%season%/%title%", &ctx(), at(2026, 12, 14));
        assert_eq!(segs, vec!["UP主", "某合集", "测试视频"]);
    }

    #[test]
    fn render_path_drops_unsafe_segments() {
        // `..` 与非空校验：不能让模板把文件写到上级目录
        let segs = render_path("../%title%/./", &ctx(), at(2026, 12, 14));
        assert_eq!(segs, vec!["测试视频"]);
    }

    #[test]
    fn long_title_is_truncated_by_chars() {
        let long = "中".repeat(300);
        let out = sanitize(&long);
        assert_eq!(out.chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn reserved_windows_names_are_prefixed() {
        assert_eq!(sanitize("CON"), "_CON");
        assert_eq!(sanitize("nul.txt"), "_nul.txt");
    }

    #[test]
    fn empty_or_dots_falls_back() {
        assert_eq!(sanitize("   "), "_");
        assert_eq!(sanitize("..."), "_");
    }

    #[test]
    fn dedup_candidates_are_distinct() {
        let c = dedup_candidates("名字", at(2026, 12, 14), 3);
        assert_eq!(c.len(), 3);
        assert_eq!(c[0], "名字");
        assert!(c[1].starts_with("名字_2026"));
        assert_ne!(c[1], c[2]);
    }
}
