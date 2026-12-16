//! 节日彩蛋（M7）：在特定日期给 CLI 横幅追加一句节日祝福。
//!
//! 原版用 dayjs + HolidayUtil 在启动时检测节日并显示问候。
//! Rust 侧不引第三方农历库——只覆盖策划案点名的七个公历/ lunar 简化日期：
//! 元旦、清明、劳动、国庆（公历固定）+ 春节、端午、中秋（农历，
//! 用一张 2024–2035 的静态对照表，够用十年，表外年份静默跳过）。

use chrono::Datelike;

/// 节日问候语。
pub fn greeting_for(month: u32, day: u32, lunar_month: u32, lunar_day: u32) -> Option<&'static str> {
    // 公历固定节日
    match (month, day) {
        (1, 1) => return Some("元旦快乐！新的一年也要快乐摸鱼~ 🎉"),
        (4, 4..=6) => return Some("清明时节雨纷纷 ☔"),
        (5, 1) => return Some("劳动节快乐！今天也要好好休息~ 🔧"),
        (10, 1..=7) => return Some("国庆快乐！祝祖国生日快乐 🇨🇳"),
        _ => {}
    }
    // 农历节日（静态表命中才提示）
    match (lunar_month, lunar_day) {
        (1, 1) => Some("春节快乐！恭喜发财 🧧"),
        (1, 15) => Some("元宵节快乐 🏮"),
        (5, 5) => Some("端午节快乐！记得吃粽子 🎏"),
        (8, 15) => Some("中秋节快乐！月亮圆了 🥮"),
        (12, 30) | (12, 29) => Some("除夕快乐！新岁胜旧岁 🎆"),
        _ => None,
    }
}

/// 春节/端午/中秋等农历日期的静态对照表（公历月-日 → 农历月-日）。
/// 覆盖 2024–2035，数据手工核对自万年历；表外年份返回 None（静默跳过）。
fn lunar_md(year: i32) -> Option<(u32, u32, u32, u32)> {
    // (公历month, 公历day, 农历month, 农历day) —— 春节
    let spring = match year {
        2024 => (2, 10),
        2025 => (1, 29),
        2026 => (2, 17),
        2027 => (2, 6),
        2028 => (1, 26),
        2029 => (2, 13),
        2030 => (2, 3),
        2031 => (1, 23),
        2032 => (2, 11),
        2033 => (1, 31),
        2034 => (2, 19),
        2035 => (2, 8),
        _ => return None,
    };
    // 春节即农历正月初一
    Some((spring.0, spring.1, 1, 1))
}

/// 给定当天日期，返回节日问候（没有则 None）。
pub fn greeting_today(now: chrono::DateTime<chrono::Local>) -> Option<&'static str> {
    let (m, d) = (now.month(), now.day());
    // 公历节日直接查；农历节日全部走静态公历对照表（春节/端午/中秋/除夕）。
    // 注意：lunar_md 返回的是春节当天的农历 (1,1)，但公历匹配也必须成立——
    // 简化实现：先做公历匹配，命中春节公历日才给 (1,1)，否则 (0,0)。
    let solar = greeting_for(m, d, 0, 0);
    if solar.is_some() {
        return solar;
    }
    let lunar = lunar_md(now.year())
        .filter(|(sm, sd, _, _)| *sm == m && *sd == d)
        .map(|(_, _, lm, ld)| (lm, ld));
    let (lm, ld) = lunar_extra(now.year(), m, d).or(lunar).unwrap_or((0, 0));
    greeting_for(m, d, lm, ld)
}

/// 端午（五月初五）/中秋（八月十五）/除夕（腊月最后一天）的公历日期
/// 静态表（2024–2035，数据手工核对自万年历；表外年份静默跳过）。
static DUANWU: [(i32, u32, u32); 12] = [
    (2024, 6, 10),
    (2025, 5, 31),
    (2026, 6, 19),
    (2027, 6, 9),
    (2028, 5, 28),
    (2029, 6, 16),
    (2030, 6, 5),
    (2031, 5, 27),
    (2032, 6, 14),
    (2033, 6, 2),
    (2034, 6, 21),
    (2035, 6, 10),
];

static ZHONGQIU: [(i32, u32, u32); 12] = [
    (2024, 9, 17),
    (2025, 10, 6),
    (2026, 9, 25),
    (2027, 9, 15),
    (2028, 10, 3),
    (2029, 9, 22),
    (2030, 9, 12),
    (2031, 10, 1),
    (2032, 9, 19),
    (2033, 9, 8),
    (2034, 9, 27),
    (2035, 9, 16),
];

static CHUXI: [(i32, u32, u32); 12] = [
    (2024, 2, 9),
    (2025, 1, 28),
    (2026, 2, 16),
    (2027, 2, 5),
    (2028, 1, 25),
    (2029, 2, 12),
    (2030, 2, 2),
    (2031, 1, 22),
    (2032, 2, 10),
    (2033, 1, 30),
    (2034, 2, 18),
    (2035, 2, 7),
];

/// 静态节日表条目：(公历年, 公历月, 公历日)。
type SolarDate = (i32, u32, u32);
/// 命中后对应的农历 (月, 日)。
type LunarDate = (u32, u32);

/// 查静态表：当天命中端午/中秋/除夕则返回对应 (农历月, 农历日)。
fn lunar_extra(year: i32, m: u32, d: u32) -> Option<(u32, u32)> {
    const TABLES: [(&[SolarDate], LunarDate); 3] = [
        (&DUANWU, (5, 5)),
        (&ZHONGQIU, (8, 15)),
        (&CHUXI, (12, 30)),
    ];
    for (table, lunar) in TABLES {
        for (y, mm, dd) in table {
            if *y == year && *mm == m && *dd == d {
                return Some(lunar);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn dt(y: i32, m: u32, d: u32) -> chrono::DateTime<chrono::Local> {
        chrono::Local.with_ymd_and_hms(y, m, d, 12, 0, 0).single().unwrap()
    }

    #[test]
    fn solar_holidays() {
        assert!(greeting_today(dt(2026, 1, 1)).unwrap().contains("元旦"));
        assert!(greeting_today(dt(2026, 5, 1)).unwrap().contains("劳动"));
        assert!(greeting_today(dt(2026, 10, 3)).unwrap().contains("国庆"));
        assert!(greeting_today(dt(2026, 4, 5)).unwrap().contains("清明"));
    }

    #[test]
    fn lunar_holidays() {
        assert!(greeting_today(dt(2026, 2, 17)).unwrap().contains("春节"));
        assert!(greeting_today(dt(2026, 6, 19)).unwrap().contains("端午"));
        assert!(greeting_today(dt(2026, 9, 25)).unwrap().contains("中秋"));
        assert!(greeting_today(dt(2026, 2, 16)).unwrap().contains("除夕"));
        // 元宵：春节表只存正月初一，元宵靠 lunar_md 只返回春节——2026 元宵是 3/3，不命中 → 无问候
        assert!(greeting_today(dt(2026, 3, 3)).is_none());
    }

    #[test]
    fn ordinary_day() {
        assert!(greeting_today(dt(2026, 7, 15)).is_none());
    }
}
