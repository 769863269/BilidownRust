//! 下载计划：把「单视频 / 分P / 合集」归一化成待下载条目列表。
//!
//! 这里刻意保持纯逻辑（不碰网络、不碰文件系统），因为判定规则是原版 Bilidown
//! 的行为契约，必须有测试锁住：
//!
//! - 有多个分 P 且属于合集时 → **分P优先**，合集被忽略（原版 `app.js` 里
//!   `pages.length>1 && ugc_season` 的分支会把 heji 列表清空）；
//! - 只有一个分 P 但属于合集 → 合集模式；
//! - 其余 → 单视频。

use crate::models::{DownloadKind, SeasonEpisode, VideoInfo};

/// 超过该条目数时提示「建议分几次下载」，与原版 120 集提示一致。
pub const MAX_RECOMMENDED_ITEMS: usize = 120;

/// 计划里的一个待下载条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    /// 计划内序号，从 1 开始（用于 `%index:00%` 与进度显示）。
    pub index: usize,
    pub bvid: String,
    pub cid: u64,
    pub title: String,
    pub duration: u64,
    /// 分 P 序号（`MultiPart` 时有值）。
    pub page: Option<u32>,
    /// 合集内序号（`Collection` 时有值）。
    pub episode: Option<usize>,
}

/// 一个完整的下载计划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadPlan {
    pub kind: DownloadKind,
    /// 用户本次要下载的条目（已按 `Selection` 过滤）。
    pub items: Vec<PlanItem>,
    /// 过滤**之前**的可用条目总数。
    ///
    /// 必须与 `items.len()` 分开存：`--pages 9` 只下 1 条，
    /// 但“服务端有没有给全”要看可用总数，否则会误报截断。
    pub available: usize,
    /// 服务端声明的总集数（合集才有），可能大于 `items.len()`。
    pub declared_total: Option<usize>,
}

/// 用户勾选方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// 全部条目。
    All,
    /// 指定序号（**1 开始**，调用方需已校验范围）。
    Only(Vec<usize>),
}

impl Selection {
    /// 判断某个 1-based 序号是否被选中。
    fn includes(&self, index: usize) -> bool {
        match self {
            Self::All => true,
            Self::Only(v) => v.contains(&index),
        }
    }
}

impl DownloadPlan {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 条目过多，建议分批（原版在 >120 时弹警告）。
    pub fn needs_split_hint(&self) -> bool {
        self.items.len() > MAX_RECOMMENDED_ITEMS
    }

    /// 合集预览被服务端截断（真值见 `declared_total`）。
    pub fn is_truncated(&self) -> bool {
        match self.declared_total {
            Some(total) => total > self.available,
            None => false,
        }
    }

    pub fn total_duration(&self) -> u64 {
        self.items.iter().map(|i| i.duration).sum()
    }

    /// 按勾选过滤，保持原顺序。
    pub fn selected(&self, sel: &Selection) -> Vec<&PlanItem> {
        self.items.iter().filter(|i| sel.includes(i.index)).collect()
    }
}

/// 构建下载计划。
///
/// `episodes` 是从 `seasons_archives_list` 分页拉到的**全集**（可能为空，
/// 表示没去拉或该视频不属于合集）。为空时退回 `info.season` 里的预览条目。
pub fn build(info: &VideoInfo, episodes: Option<&[SeasonEpisode]>, sel: Selection) -> DownloadPlan {
    // 1. 分P优先：多分P时合集只作为元信息，不进计划。
    if info.pages.len() > 1 {
        let available = info.pages.len();
        let items = info
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| PlanItem {
                index: i + 1,
                bvid: info.bvid.clone(),
                cid: p.cid,
                title: if p.part.trim().is_empty() { info.title.clone() } else { p.part.clone() },
                duration: p.duration,
                page: Some(p.page),
                episode: None,
            })
            .filter(|it| sel.includes(it.index))
            .collect();
        return DownloadPlan { kind: DownloadKind::MultiPart, items, available, declared_total: None };
    }

    // 2. 合集：优先用分页接口拿到的全集。
    let eps: Vec<SeasonEpisode> = match episodes {
        Some(list) if !list.is_empty() => list.to_vec(),
        _ => info
            .season
            .as_ref()
            .map(|s| s.sections.iter().flat_map(|sec| sec.episodes.clone()).collect())
            .unwrap_or_default(),
    };
    if !eps.is_empty() {
        let available = eps.len();
        let items = eps
            .iter()
            .enumerate()
            .map(|(i, e)| PlanItem {
                index: i + 1,
                bvid: e.bvid.clone(),
                cid: e.cid,
                title: e.title.clone(),
                duration: e.duration,
                page: None,
                episode: Some(i + 1),
            })
            .filter(|it| sel.includes(it.index))
            .collect();
        return DownloadPlan {
            kind: DownloadKind::Collection,
            items,
            available,
            declared_total: info.season.as_ref().map(|s| s.ep_count as usize),
        };
    }

    // 3. 单视频。
    let items = vec![PlanItem {
        index: 1,
        bvid: info.bvid.clone(),
        cid: info.cid,
        title: info.title.clone(),
        duration: info.duration,
        page: None,
        episode: None,
    }]
    .into_iter()
    .filter(|it| sel.includes(it.index))
    .collect::<Vec<_>>();
    DownloadPlan { kind: DownloadKind::Single, available: 1, items, declared_total: None }
}

impl DownloadKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "单视频",
            Self::MultiPart => "分P",
            Self::Collection => "合集",
        }
    }
}

/// 解析 `1,3,5-8` 形式的选集表达式（1 开始）。
///
/// 返回去重并按升序排列的序号；`len` 用于范围校验。
pub fn parse_selection(spec: &str, len: usize) -> Result<Vec<usize>, String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("选集表达式为空".to_string());
    }
    let mut out: Vec<usize> = Vec::new();
    for token in spec.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        match token.split_once('-') {
            Some((a, b)) => {
                let a: usize = a.trim().parse().map_err(|_| format!("无法解析起始序号: {a}"))?;
                let b: usize = b.trim().parse().map_err(|_| format!("无法解析结束序号: {b}"))?;
                if a == 0 || b == 0 {
                    return Err("序号从 1 开始，不接受 0".to_string());
                }
                if a > b {
                    return Err(format!("区间 {a}-{b} 的起点大于终点"));
                }
                for i in a..=b {
                    out.push(i);
                }
            }
            None => {
                let n: usize =
                    token.parse().map_err(|_| format!("无法解析序号: {token}"))?;
                if n == 0 {
                    return Err("序号从 1 开始，不接受 0".to_string());
                }
                out.push(n);
            }
        }
    }
    if out.is_empty() {
        return Err("没有解析出任何序号".to_string());
    }
    let overflow: Vec<usize> = out.iter().copied().filter(|&i| i > len).collect();
    if !overflow.is_empty() {
        return Err(format!(
            "序号越界: {} (当前共 {len} 项)",
            overflow.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
        ));
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PageInfo, SeasonInfo, SeasonSection};

    fn base_info() -> VideoInfo {
        VideoInfo {
            bvid: "BV1aa411c7dd".into(),
            aid: 1,
            cid: 100,
            title: "总标题".into(),
            up_name: "UP".into(),
            up_uid: 9,
            duration: 600,
            cover_url: String::new(),
            desc: String::new(),
            pages: vec![PageInfo { cid: 100, page: 1, part: "正片".into(), duration: 600 }],
            is_vip: false,
            pubdate: 0,
            tname: String::new(),
            tags: vec![],
            season: None,
        }
    }

    fn season_info(ep_count: u64, preview: usize) -> SeasonInfo {
        SeasonInfo {
            id: 7,
            mid: 42,
            title: "某合集".into(),
            ep_count,
            sections: vec![SeasonSection {
                id: 1,
                title: "正片".into(),
                episodes: (1..=preview)
                    .map(|i| SeasonEpisode {
                        bvid: format!("BVP{i:010}"),
                        aid: i as u64,
                        cid: 200 + i as u64,
                        title: format!("第{i}集"),
                        duration: 100,
                        cover_url: String::new(),
                    })
                    .collect(),
            }],
        }
    }

    #[test]
    fn single_video_makes_one_item() {
        let p = build(&base_info(), None, Selection::All);
        assert_eq!(p.kind, DownloadKind::Single);
        assert_eq!(p.len(), 1);
        assert_eq!(p.items[0].bvid, "BV1aa411c7dd");
        assert_eq!(p.items[0].cid, 100);
        assert_eq!(p.items[0].page, None);
        assert!(!p.needs_split_hint());
    }

    #[test]
    fn multipart_uses_pages() {
        let mut info = base_info();
        info.pages = vec![
            PageInfo { cid: 1, page: 1, part: "第一集".into(), duration: 10 },
            PageInfo { cid: 2, page: 2, part: "第二集".into(), duration: 20 },
            PageInfo { cid: 3, page: 3, part: "第三集".into(), duration: 30 },
        ];
        let p = build(&info, None, Selection::All);
        assert_eq!(p.kind, DownloadKind::MultiPart);
        assert_eq!(p.len(), 3);
        assert_eq!(p.items[1].title, "第二集");
        assert_eq!(p.items[1].page, Some(2));
        assert_eq!(p.total_duration(), 60);
    }

    #[test]
    fn multipart_wins_over_season() {
        // 原版契约：多分P + 合集 → 走分P，合集被忽略
        let mut info = base_info();
        info.pages = vec![
            PageInfo { cid: 1, page: 1, part: "P1".into(), duration: 10 },
            PageInfo { cid: 2, page: 2, part: "P2".into(), duration: 20 },
        ];
        info.season = Some(season_info(56, 3));
        let p = build(&info, None, Selection::All);
        assert_eq!(p.kind, DownloadKind::MultiPart);
        assert_eq!(p.len(), 2, "合集不得混入分P计划");
        assert_eq!(p.declared_total, None);
    }

    #[test]
    fn single_page_with_season_uses_episodes_from_api() {
        let mut info = base_info();
        info.season = Some(season_info(56, 30));
        let full: Vec<SeasonEpisode> = (1..=56)
            .map(|i| SeasonEpisode {
                bvid: format!("BVF{i:010}"),
                aid: i,
                cid: 900 + i,
                title: format!("集{i}"),
                duration: 200,
                cover_url: String::new(),
            })
            .collect();
        let p = build(&info, Some(&full), Selection::All);
        assert_eq!(p.kind, DownloadKind::Collection);
        assert_eq!(p.len(), 56, "应使用分页接口的全集");
        assert_eq!(p.declared_total, Some(56));
        assert!(!p.is_truncated());
        assert_eq!(p.items[55].episode, Some(56));
    }

    #[test]
    fn collection_falls_back_to_preview_and_reports_truncation() {
        let mut info = base_info();
        info.season = Some(season_info(56, 3));
        let p = build(&info, None, Selection::All);
        assert_eq!(p.kind, DownloadKind::Collection);
        assert_eq!(p.len(), 3, "没有全集时退回预览");
        assert!(p.is_truncated(), "56 集只有 3 条预览，必须报告截断");
        assert_eq!(p.declared_total, Some(56));
    }

    #[test]
    fn empty_episode_list_falls_back_to_preview() {
        let mut info = base_info();
        info.season = Some(season_info(10, 4));
        let p = build(&info, Some(&[]), Selection::All);
        assert_eq!(p.len(), 4, "空列表等同没拉到");
    }

    #[test]
    fn selecting_one_item_does_not_fake_truncation() {
        // 回归：`--pages 9` 只下 1 条，但全集 56 条都拿到了，
        // 不能因为「选中 1 条」就误报「只拿到 1 集」。
        let mut info = base_info();
        info.season = Some(season_info(56, 30));
        let full: Vec<SeasonEpisode> = (1..=56)
            .map(|i| SeasonEpisode {
                bvid: format!("BVF{i:010}"),
                aid: i,
                cid: 900 + i,
                title: format!("集{i}"),
                duration: 100,
                cover_url: String::new(),
            })
            .collect();
        let p = build(&info, Some(&full), Selection::Only(vec![9]));
        assert_eq!(p.len(), 1);
        assert_eq!(p.available, 56);
        assert!(!p.is_truncated(), "选中 1 条不代表预览被截断");
        assert_eq!(p.items[0].episode, Some(9));

        // 预览确实不完整时才报告
        let preview = build(&info, None, Selection::Only(vec![2]));
        assert_eq!(preview.available, 30);
        assert!(preview.is_truncated());
    }

    #[test]
    fn selection_only_keeps_requested_items() {
        let mut info = base_info();
        info.pages = (1..=5)
            .map(|i| PageInfo { cid: i, page: i as u32, part: format!("P{i}"), duration: 1 })
            .collect();
        let p = build(&info, None, Selection::Only(vec![2, 4]));
        assert_eq!(p.kind, DownloadKind::MultiPart);
        assert_eq!(p.len(), 2);
        assert_eq!(p.items[0].index, 2);
        assert_eq!(p.items[1].index, 4);
        assert_eq!(p.items[0].title, "P2");

        // 序号仍是计划内的真实序号，不会被重排成 1、2
        assert_eq!(p.items[1].page, Some(4));
    }

    #[test]
    fn selected_preserves_order() {
        let mut info = base_info();
        info.pages = (1..=4)
            .map(|i| PageInfo { cid: i, page: i as u32, part: format!("P{i}"), duration: 1 })
            .collect();
        let p = build(&info, None, Selection::All);
        let picked = p.selected(&Selection::Only(vec![4, 1]));
        assert_eq!(picked.iter().map(|i| i.index).collect::<Vec<_>>(), vec![1, 4]);
    }

    #[test]
    fn split_hint_at_120_boundary() {
        let mut info = base_info();
        info.pages = (1..=120)
            .map(|i| PageInfo { cid: i, page: i as u32, part: format!("P{i}"), duration: 1 })
            .collect();
        let p = build(&info, None, Selection::All);
        assert_eq!(p.len(), 120);
        assert!(!p.needs_split_hint(), "恰好 120 不提示");

        info.pages.push(PageInfo { cid: 121, page: 121, part: "P121".into(), duration: 1 });
        let p = build(&info, None, Selection::All);
        assert_eq!(p.len(), 121);
        assert!(p.needs_split_hint(), "121 才提示分批");
    }

    #[test]
    fn empty_part_falls_back_to_title() {
        let mut info = base_info();
        info.pages = vec![
            PageInfo { cid: 1, page: 1, part: "".into(), duration: 5 },
            PageInfo { cid: 2, page: 2, part: "  ".into(), duration: 5 },
        ];
        let p = build(&info, None, Selection::All);
        assert_eq!(p.items[0].title, "总标题");
    }

    // ---- parse_selection ----

    #[test]
    fn parses_list_and_ranges() {
        assert_eq!(parse_selection("1,3,5-8", 10).unwrap(), vec![1, 3, 5, 6, 7, 8]);
        assert_eq!(parse_selection("2", 10).unwrap(), vec![2]);
        assert_eq!(parse_selection("1-3", 3).unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn dedups_and_sorts() {
        assert_eq!(parse_selection("5,1,1,3-4,5", 10).unwrap(), vec![1, 3, 4, 5]);
    }

    #[test]
    fn rejects_out_of_range() {
        let e = parse_selection("1,99", 10).unwrap_err();
        assert!(e.contains("越界"), "错误信息应指出越界: {e}");
        assert!(e.contains("99"));
    }

    #[test]
    fn rejects_zero_and_bad_input() {
        assert!(parse_selection("0", 10).is_err());
        assert!(parse_selection("0-2", 10).is_err());
        assert!(parse_selection("x", 10).is_err());
        assert!(parse_selection("", 10).is_err());
        assert!(parse_selection("   ", 10).is_err());
        assert!(parse_selection("8-3", 10).is_err(), "起点大于终点应报错");
    }

    #[test]
    fn tolerates_spaces_and_trailing_commas() {
        assert_eq!(parse_selection(" 1 , 2-3 ,, ", 5).unwrap(), vec![1, 2, 3]);
    }
}
