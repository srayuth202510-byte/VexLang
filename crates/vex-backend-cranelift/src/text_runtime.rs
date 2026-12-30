//! Pure-Rust Thai/Latin UTF-8, Grapheme Cluster และ NFC normalization engine สำหรับ `std/text` (`D-022`)
//!
//! ครอบคลุมช่วงภาษาไทย + ลาว + combining marks ละตินพื้นฐาน และไม่แยก `U+0E33` (`ำ`) ใน NFC
//! ส่วนที่อยู่นอกตารางบันทึกไว้ใน `docs/vault/Known-Limitations.md` (`KL-001`)

/// คืนจำนวนไบต์ของ slice
#[must_use]
pub const fn utf8_byte_len(s: &[u8]) -> usize {
    s.len()
}

/// ตรวจว่าเป็น UTF-8 ที่ถูกต้องหรือไม่
#[must_use]
pub fn is_valid_utf8(s: &[u8]) -> bool {
    std::str::from_utf8(s).is_ok()
}

/// คืนจำนวน Unicode scalar values (`char`)
#[must_use]
pub fn utf8_codepoint_count(s: &str) -> usize {
    s.chars().count()
}

/// ช่วงอักขระขยาย grapheme cluster แบบ inclusive (combining marks ไทย/ลาว/ละติน, `ำ`, ZWJ, VS)
///
/// ตารางทั้งสามในไฟล์นี้เป็นแหล่งความจริงเดียวของ JIT และ AOT (`c_tables`) เพื่อไม่ให้สองฝั่งเพี้ยนจากกัน (`D-054`)
const GRAPHEME_EXTENDERS: &[(char, char)] = &[
    // Thai combining marks + SARA AM (U+0E33 ไม่ให้แยกจากพยัญชนะฐาน เช่น `กำ` = 1 cluster)
    ('\u{0E31}', '\u{0E31}'),
    ('\u{0E33}', '\u{0E3A}'),
    ('\u{0E47}', '\u{0E4E}'),
    // Lao equivalents
    ('\u{0EB1}', '\u{0EB1}'),
    ('\u{0EB3}', '\u{0EBC}'),
    ('\u{0EC8}', '\u{0ECD}'),
    // Latin & general Unicode combining marks
    ('\u{0300}', '\u{036F}'),
    ('\u{1AB0}', '\u{1AFF}'),
    ('\u{1DC0}', '\u{1DFF}'),
    ('\u{20D0}', '\u{20FF}'),
    ('\u{FE20}', '\u{FE2F}'),
    // Variation selectors & Zero-Width Joiner
    ('\u{FE00}', '\u{FE0F}'),
    ('\u{200D}', '\u{200D}'),
];

/// ตรวจว่าเป็นอักขระขยาย grapheme cluster หรือไม่
#[must_use]
pub fn is_grapheme_extender(ch: char) -> bool {
    GRAPHEME_EXTENDERS
        .iter()
        .any(|&(lo, hi)| (lo..=hi).contains(&ch))
}

/// คืน byte index ของขอบเขต grapheme cluster ถัดไปเริ่มจาก `byte_idx`
#[must_use]
pub fn grapheme_next(s: &str, byte_idx: usize) -> usize {
    if byte_idx >= s.len() {
        return s.len();
    }
    let mut start = byte_idx;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    if start >= s.len() {
        return s.len();
    }
    let mut iter = s[start..].char_indices();
    let Some((_, first)) = iter.next() else {
        return s.len();
    };
    let mut end = start + first.len_utf8();

    // CRLF นับเป็น 1 grapheme cluster
    if first == '\r'
        && let Some((_, '\n')) = iter.next()
    {
        return end + 1;
    }

    let mut pending_zwj = first == '\u{200D}';
    for (rel_idx, ch) in iter {
        if pending_zwj {
            end = start + rel_idx + ch.len_utf8();
            pending_zwj = ch == '\u{200D}';
            continue;
        }
        if is_grapheme_extender(ch) {
            end = start + rel_idx + ch.len_utf8();
            pending_zwj = ch == '\u{200D}';
        } else {
            break;
        }
    }
    end
}

/// นับจำนวน grapheme cluster ทั้งหมดใน `s`
#[must_use]
pub fn utf8_grapheme_count(s: &str) -> usize {
    let mut count = 0usize;
    let mut idx = 0usize;
    while idx < s.len() {
        let next = grapheme_next(s, idx);
        if next <= idx {
            break;
        }
        count += 1;
        idx = next;
    }
    count
}

/// ช่วง Canonical Combining Class แบบ inclusive: `(ต้น, ท้าย, ccc)`
const COMBINING_CLASSES: &[(char, char, u8)] = &[
    ('\u{0E3A}', '\u{0E3A}', 9),   // พินทุ (ไทย)
    ('\u{0E38}', '\u{0E39}', 103), // สระอุ / สระอู
    ('\u{0E48}', '\u{0E4B}', 107), // วรรณยุกต์ไทย
    ('\u{0327}', '\u{0327}', 202), // cedilla
    ('\u{0316}', '\u{0333}', 220), // Latin below (ยกเว้น cedilla ที่จับก่อนแล้ว)
    ('\u{0300}', '\u{0314}', 230),
    ('\u{033E}', '\u{0344}', 230),
    ('\u{0346}', '\u{034E}', 230),
];

/// คืนค่า Canonical Combining Class (CCC) ของอักขระ (0 เมื่อไม่อยู่ในตาราง)
fn combining_class(ch: char) -> u8 {
    COMBINING_CLASSES
        .iter()
        .find(|&&(lo, hi, _)| (lo..=hi).contains(&ch))
        .map_or(0, |&(_, _, ccc)| ccc)
}

/// คู่ `(base, mark, composed)` ของ NFC composition
const COMPOSE_PAIRS: &[(char, char, char)] = &[
    ('a', '\u{0300}', 'à'),
    ('a', '\u{0301}', 'á'),
    ('a', '\u{0302}', 'â'),
    ('a', '\u{0303}', 'ã'),
    ('a', '\u{0308}', 'ä'),
    ('e', '\u{0300}', 'è'),
    ('e', '\u{0301}', 'é'),
    ('e', '\u{0302}', 'ê'),
    ('e', '\u{0308}', 'ë'),
    ('i', '\u{0300}', 'ì'),
    ('i', '\u{0301}', 'í'),
    ('i', '\u{0302}', 'î'),
    ('i', '\u{0308}', 'ï'),
    ('o', '\u{0300}', 'ò'),
    ('o', '\u{0301}', 'ó'),
    ('o', '\u{0302}', 'ô'),
    ('o', '\u{0303}', 'õ'),
    ('o', '\u{0308}', 'ö'),
    ('u', '\u{0300}', 'ù'),
    ('u', '\u{0301}', 'ú'),
    ('u', '\u{0302}', 'û'),
    ('u', '\u{0308}', 'ü'),
    ('n', '\u{0303}', 'ñ'),
    ('c', '\u{0327}', 'ç'),
    ('A', '\u{0300}', 'À'),
    ('A', '\u{0301}', 'Á'),
    ('A', '\u{0302}', 'Â'),
    ('A', '\u{0303}', 'Ã'),
    ('A', '\u{0308}', 'Ä'),
    ('E', '\u{0300}', 'È'),
    ('E', '\u{0301}', 'É'),
    ('E', '\u{0302}', 'Ê'),
    ('E', '\u{0308}', 'Ë'),
    ('I', '\u{0300}', 'Ì'),
    ('I', '\u{0301}', 'Í'),
    ('I', '\u{0302}', 'Î'),
    ('I', '\u{0308}', 'Ï'),
    ('O', '\u{0300}', 'Ò'),
    ('O', '\u{0301}', 'Ó'),
    ('O', '\u{0302}', 'Ô'),
    ('O', '\u{0303}', 'Õ'),
    ('O', '\u{0308}', 'Ö'),
    ('U', '\u{0300}', 'Ù'),
    ('U', '\u{0301}', 'Ú'),
    ('U', '\u{0302}', 'Û'),
    ('U', '\u{0308}', 'Ü'),
    ('N', '\u{0303}', 'Ñ'),
    ('C', '\u{0327}', 'Ç'),
];

/// ค้นหาอักขระประกอบรูป NFC จากคู่ `(base, mark)` ในตาราง `COMPOSE_PAIRS`
fn compose_pair(base: char, mark: char) -> Option<char> {
    COMPOSE_PAIRS
        .iter()
        .find(|&&(b, m, _)| b == base && m == mark)
        .map(|&(_, _, composed)| composed)
}

/// สร้าง C header ของตารางข้างต้นสำหรับ runtime shim ของ `vex build`
#[must_use]
pub fn c_tables() -> String {
    let mut out = String::from(
        "typedef struct { uint32_t lo, hi, ccc; } vex_cp_range_t;\n\
         typedef struct { uint32_t base, mark, composed; } vex_compose_t;\n\
         static const vex_cp_range_t VEX_GRAPHEME_EXT[] = {\n",
    );
    for &(lo, hi) in GRAPHEME_EXTENDERS {
        out.push_str(&format!("{{0x{:X},0x{:X},0}},\n", lo as u32, hi as u32));
    }
    out.push_str("};\nstatic const vex_cp_range_t VEX_CCC[] = {\n");
    for &(lo, hi, ccc) in COMBINING_CLASSES {
        out.push_str(&format!("{{0x{:X},0x{:X},{ccc}}},\n", lo as u32, hi as u32));
    }
    out.push_str("};\nstatic const vex_compose_t VEX_COMPOSE[] = {\n");
    for &(base, mark, composed) in COMPOSE_PAIRS {
        out.push_str(&format!(
            "{{0x{:X},0x{:X},0x{:X}}},\n",
            base as u32, mark as u32, composed as u32
        ));
    }
    out.push_str("};\n");
    out
}

/// Canonical Ordering + NFC composition (ไทย + ละตินพื้นฐาน, ไม่แยก `U+0E33` `ำ`)
#[must_use]
pub fn normalize_nfc(input: &str) -> String {
    if input.is_ascii() {
        return input.to_string();
    }
    let mut chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if combining_class(chars[i]) == 0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && combining_class(chars[i]) > 0 {
            i += 1;
        }
        chars[start..i].sort_by_key(|&c| combining_class(c));
    }

    let mut out = String::with_capacity(input.len());
    let mut idx = 0usize;
    while idx < chars.len() {
        let ch = chars[idx];
        if combining_class(ch) != 0 {
            out.push(ch);
            idx += 1;
            continue;
        }
        let mut base = ch;
        let mut last_ccc = 0u8;
        let mut leftovers = Vec::new();
        idx += 1;
        while idx < chars.len() && combining_class(chars[idx]) > 0 {
            let mark = chars[idx];
            let ccc = combining_class(mark);
            if last_ccc < ccc
                && let Some(composed) = compose_pair(base, mark)
            {
                base = composed;
            } else {
                leftovers.push(mark);
                last_ccc = ccc;
            }
            idx += 1;
        }
        out.push(base);
        for mark in leftovers {
            out.push(mark);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thai_grapheme_clusters_and_sara_am() {
        assert_eq!(utf8_grapheme_count(""), 0);
        assert_eq!(utf8_grapheme_count("ผู้"), 1);
        assert_eq!(utf8_codepoint_count("ผู้"), 3);
        assert_eq!(utf8_byte_len("ผู้".as_bytes()), 9);

        // กำ ต้องไม่แยก ำ ออกจาก ก
        assert_eq!(utf8_grapheme_count("กำ"), 1);
        assert_eq!(utf8_grapheme_count("ไก่"), 2);
        assert_eq!(utf8_grapheme_count("กาแฟ"), 4);
        assert_eq!(utf8_grapheme_count("a\r\nb"), 3);

        let s = "ผู้ดี";
        let g1 = grapheme_next(s, 0);
        assert_eq!(&s[..g1], "ผู้");
        let g2 = grapheme_next(s, g1);
        assert_eq!(&s[g1..g2], "ดี");
        assert_eq!(g2, s.len());
    }

    #[test]
    fn nfc_reorders_thai_and_composes_latin() {
        let non_canon = "ป\u{0E48}\u{0E38}";
        let canon = "ป\u{0E38}\u{0E48}";
        assert_eq!(normalize_nfc(non_canon), canon);
        assert_eq!(normalize_nfc("คำนวณ"), "คำนวณ");
        assert_eq!(normalize_nfc("cafe\u{0301}"), "café");
        assert!(is_valid_utf8("ไทย".as_bytes()));
        assert!(!is_valid_utf8(&[0xff, 0xfe]));
    }
}
