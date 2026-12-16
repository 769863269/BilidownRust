//! AV/BV number conversion.
//!
//! B 站自 2020 年起使用 BV 号，内部仍以 aid（av 号）为核心标识。
//! 两套算法互为逆运算，这里使用官方前端同款 bigint 算法。

use thiserror::Error;

const XOR_CODE: u64 = 23_442_827_791_579;
const MASK_CODE: u64 = 2_251_799_813_685_247; // (1 << 51) - 1
const TABLE: &[u8; 58] = b"FcwAPNKTMug3GV5Lj7EJnHpWsx4tb8haYeviqBz6rkCy12mUSDQX9RdoZf";
const BV_LEN: usize = 12;

#[derive(Debug, Error)]
pub enum BvidError {
    #[error("BV 号长度必须为 {BV_LEN} 位，实际为 {0} 位")]
    InvalidLength(usize),
    #[error("BV 号含有非法字符 '{0}'（第 {1} 位）")]
    InvalidChar(char, usize),
    #[error("av 号超出有效范围 (<= 2^51 - 1)")]
    AidOutOfRange,
}

/// av 号（十进制 aid）转 BV 号。
pub fn av_to_bv(aid: u64) -> Result<String, BvidError> {
    if aid > MASK_CODE {
        return Err(BvidError::AidOutOfRange);
    }
    let mut chars = *b"BV1000000000";
    let mut value = (aid | (1u64 << 51)) ^ XOR_CODE;
    for i in (3..BV_LEN).rev() {
        chars[i] = TABLE[(value % 58) as usize];
        value /= 58;
    }
    // 官方算法在 base58 编码后固定交换两对位置
    chars.swap(3, 9);
    chars.swap(4, 7);
    Ok(String::from_utf8(chars.to_vec()).expect("ASCII only"))
}

/// BV 号转 av 号（十进制 aid）。
pub fn bv_to_av(bvid: &str) -> Result<u64, BvidError> {
    let bvid = bvid.trim();
    if bvid.len() != BV_LEN {
        return Err(BvidError::InvalidLength(bvid.len()));
    }
    let bytes = bvid.as_bytes();
    if &bytes[..2] != b"BV" || bytes[2] != b'1' {
        return Err(BvidError::InvalidChar(bytes[0] as char, 0));
    }
    let mut digits = [0u8; BV_LEN];
    digits.copy_from_slice(bytes);
    // 解码前按相反顺序交换回来
    digits.swap(3, 9);
    digits.swap(4, 7);
    let mut value: u64 = 0;
    let mut multiplier: u64 = 1;
    for i in (3..BV_LEN).rev() {
        let ch = digits[i] as char;
        let digit = TABLE
            .iter()
            .position(|&c| c == digits[i])
            .ok_or(BvidError::InvalidChar(ch, i))? as u64;
        value = value
            .checked_add(digit * multiplier)
            .ok_or(BvidError::AidOutOfRange)?;
        multiplier = multiplier.saturating_mul(58);
    }
    Ok((value ^ XOR_CODE) & MASK_CODE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_pairs() {
        // 社区广泛验证的对照向量
        assert_eq!(av_to_bv(170001).unwrap(), "BV17x411w7KC");
        assert_eq!(bv_to_av("BV17x411w7KC").unwrap(), 170001);
        assert_eq!(av_to_bv(2).unwrap(), "BV1xx411c7mD");
        assert_eq!(bv_to_av("BV1xx411c7mD").unwrap(), 2);
    }

    #[test]
    fn roundtrip_boundaries() {
        for aid in [1u64, 42, 170001, 9_000_000, 100_000_000_000, MASK_CODE] {
            let bv = av_to_bv(aid).unwrap();
            assert_eq!(bv_to_av(&bv).unwrap(), aid, "roundtrip failed for {aid}");
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(bv_to_av("BV1").is_err());
        assert!(bv_to_av("BV17x411w7KC!").is_err());
        assert!(av_to_bv(MASK_CODE + 1).is_err());
    }
}
