//! 终端二维码渲染：把 `qrcode::QrCode` 画成 Unicode 半块字符。
//!
//! 每个字符格用「▀ ▄ █ 空格」表示上下两个模块，纵向尺寸减半，
//! 再加 `quiet` 圈空白边框，保证在等宽终端里可被手机扫到。

use anyhow::{Context, Result};

/// 把一个字符格内的「上/下两个模块」映射为半块字符。
///
/// 提取成独立函数，测试才能验证**真实实现**，
/// 而不是在测试里复制一份同样的 match（那样永远通过，毫无价值）。
pub fn glyph_of(top: bool, bottom: bool) -> char {
    match (top, bottom) {
        (true, true) => '█',
        (true, false) => '▀',
        (false, true) => '▄',
        (false, false) => ' ',
    }
}

/// 把文本编码成二维码并在终端打印。
///
/// `quiet` 是四周留白模块数（规范建议 4）。
pub fn print_qr(text: &str, quiet: u32) -> Result<()> {
    let code = qrcode::QrCode::new(text.as_bytes()).context("生成二维码失败")?;
    let width = code.width() as u32;
    let colors = code.to_colors();

    let total = width + quiet * 2;
    // 逐模块取色，越界（留白区）视为白。
    let dark = |x: u32, y: u32| -> bool {
        if x < quiet || y < quiet || x >= quiet + width || y >= quiet + width {
            return false;
        }
        let idx = ((y - quiet) * width + (x - quiet)) as usize;
        colors[idx] == qrcode::Color::Dark
    };

    // 上下成对渲染；行数为奇数时最后一行只有上半块。
    let mut y = 0;
    while y < total {
        let mut line = String::with_capacity(total as usize * 3);
        for x in 0..total {
            let top = dark(x, y);
            let bottom = if y + 1 < total { dark(x, y + 1) } else { false };
            line.push(glyph_of(top, bottom));
        }
        println!("{line}");
        y += 2;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::glyph_of;

    #[test]
    fn glyph_mapping_is_exhaustive() {
        assert_eq!(glyph_of(true, true), '█');
        assert_eq!(glyph_of(true, false), '▀');
        assert_eq!(glyph_of(false, true), '▄');
        assert_eq!(glyph_of(false, false), ' ');
    }

    #[test]
    fn qr_encodes_arbitrary_url() {
        // 只验证能成功编码（真实登录 URL 很长，必须不被容量限制拒绝）
        let url = "https://account.bilibili.com/h5/account-h5/auth/scan-web?navhide=1&callback=close&qrcode_key=0123456789abcdef0123456789abcdef&from=";
        let code = qrcode::QrCode::new(url.as_bytes()).unwrap();
        assert!(code.width() >= 21, "最小 QR 版本为 21x21");
    }
}
