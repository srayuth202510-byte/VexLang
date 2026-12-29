//! Unicode identifier classification (`UAX #31`) และ NFC normalization ขั้นต้นสำหรับ `vex-lexer`
//!
//! หมายเหตุ: ตาราง `normalize_nfc` ใน Phase 1 ครอบคลุมการจัดลำดับ Canonical Combining Class (CCC)
//! ของช่วงภาษาไทยตาม Unicode Standard และคู่สระ/วรรณยุกต์ละตินที่พบบ่อย (ไม่แยก `U+0E33` `ำ`
//! เพราะเป็น NFKC ไม่ใช่ NFC) — ตาราง Unicode 16 NFC เต็มรูปแบบจะนำมาเสียบแทนใน Phase 3

/// ตรวจว่าอักขระขึ้นต้น identifier ได้หรือไม่ (`UAX #31` `XID_Start` + `_`)
#[must_use]
pub fn is_ident_start(ch: char) -> bool {
    if ch.is_ascii() {
        return ch.is_ascii_alphabetic() || ch == '_';
    }
    if ('\u{0E00}'..='\u{0E7F}').contains(&ch) {
        // ช่วง Thai XID_Start: พยัญชนะ ก–ฮ, ฯ, ะ, า, ำ, เ–ๆ (ไม่รวม ฿, วรรณยุกต์, สระบน/ล่าง, ตัวเลข, ๏/๚/๛)
        return matches!(
            ch,
            '\u{0E01}'..='\u{0E30}' | '\u{0E32}'..='\u{0E33}' | '\u{0E40}'..='\u{0E46}'
        );
    }
    ch.is_alphabetic()
}

/// ตรวจว่าอักขระต่อท้ายใน identifier ได้หรือไม่ (`UAX #31` `XID_Continue` + `_`)
#[must_use]
pub fn is_ident_continue(ch: char) -> bool {
    if is_ident_start(ch) || ch.is_ascii_digit() {
        return true;
    }
    if ('\u{0E00}'..='\u{0E7F}').contains(&ch) {
        // สระบน/ล่าง/วรรณยุกต์/ทัณฑฆาต และตัวเลขไทย ๐–๙
        return matches!(
            ch,
            '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}'..='\u{0E4E}' | '\u{0E50}'..='\u{0E59}'
        );
    }
    // เครื่องหมายเสริมละติน (Combining Diacritical Marks)
    ('\u{0300}'..='\u{036F}').contains(&ch)
}

/// คืนค่า Canonical Combining Class (`ccc`) ที่จำเป็นสำหรับ Phase 1
fn combining_class(ch: char) -> u8 {
    match ch {
        '\u{0E3A}' => 9,                // พินทุ (ภาษาไทย)
        '\u{0E38}'..='\u{0E39}' => 103, // สระอุ / สระอู
        '\u{0E48}'..='\u{0E4B}' => 107, // วรรณยุกต์ไทย (เอก โท ตรี จัตวา)
        '\u{0327}' => 202,              // เครื่องหมาย cedilla
        '\u{0316}'..='\u{0333}' => 220, // เครื่องหมายกำกับด้านล่าง (ละติน)
        '\u{0300}'..='\u{0314}' | '\u{033E}'..='\u{0344}' | '\u{0346}'..='\u{034E}' => 230, // เครื่องหมายกำกับด้านบน (ละติน)
        _ => 0,
    }
}

/// รวมคู่ base + combining mark ที่พบบ่อยในละตินเป็นรูป NFC
fn compose_pair(base: char, mark: char) -> Option<char> {
    match (base, mark) {
        ('a', '\u{0300}') => Some('à'),
        ('a', '\u{0301}') => Some('á'),
        ('a', '\u{0302}') => Some('â'),
        ('a', '\u{0303}') => Some('ã'),
        ('a', '\u{0308}') => Some('ä'),
        ('e', '\u{0300}') => Some('è'),
        ('e', '\u{0301}') => Some('é'),
        ('e', '\u{0302}') => Some('ê'),
        ('e', '\u{0308}') => Some('ë'),
        ('i', '\u{0300}') => Some('ì'),
        ('i', '\u{0301}') => Some('í'),
        ('i', '\u{0302}') => Some('î'),
        ('i', '\u{0308}') => Some('ï'),
        ('o', '\u{0300}') => Some('ò'),
        ('o', '\u{0301}') => Some('ó'),
        ('o', '\u{0302}') => Some('ô'),
        ('o', '\u{0303}') => Some('õ'),
        ('o', '\u{0308}') => Some('ö'),
        ('u', '\u{0300}') => Some('ù'),
        ('u', '\u{0301}') => Some('ú'),
        ('u', '\u{0302}') => Some('û'),
        ('u', '\u{0308}') => Some('ü'),
        ('n', '\u{0303}') => Some('ñ'),
        ('c', '\u{0327}') => Some('ç'),
        ('A', '\u{0300}') => Some('À'),
        ('A', '\u{0301}') => Some('Á'),
        ('A', '\u{0302}') => Some('Â'),
        ('A', '\u{0303}') => Some('Ã'),
        ('A', '\u{0308}') => Some('Ä'),
        ('E', '\u{0300}') => Some('È'),
        ('E', '\u{0301}') => Some('É'),
        ('E', '\u{0302}') => Some('Ê'),
        ('E', '\u{0308}') => Some('Ë'),
        ('I', '\u{0300}') => Some('Ì'),
        ('I', '\u{0301}') => Some('Í'),
        ('I', '\u{0302}') => Some('Î'),
        ('I', '\u{0308}') => Some('Ï'),
        ('O', '\u{0300}') => Some('Ò'),
        ('O', '\u{0301}') => Some('Ó'),
        ('O', '\u{0302}') => Some('Ô'),
        ('O', '\u{0303}') => Some('Õ'),
        ('O', '\u{0308}') => Some('Ö'),
        ('U', '\u{0300}') => Some('Ù'),
        ('U', '\u{0301}') => Some('Ú'),
        ('U', '\u{0302}') => Some('Û'),
        ('U', '\u{0308}') => Some('Ü'),
        ('N', '\u{0303}') => Some('Ñ'),
        ('C', '\u{0327}') => Some('Ç'),
        _ => None,
    }
}

/// ทำ Canonical Ordering + NFC composition ขั้นต้น (Phase 1)
#[must_use]
pub fn normalize_nfc(input: &str) -> String {
    if input.is_ascii() {
        return input.to_string();
    }

    let mut chars: Vec<char> = input.chars().collect();

    // 1) จัดเรียงลำดับเครื่องหมาย combining ที่มี ccc > 0 แบบ stable sort (Unicode Canonical Ordering)
    let mut i = 0;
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

    // 2) รวมคู่ base + combining mark ที่ไม่ถูกกั้นด้วย ccc เดียวกัน
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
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
    fn thai_ident_classification_matches_uax31() {
        assert!(is_ident_start('ก'));
        assert!(is_ident_start('เ'));
        assert!(is_ident_start('ำ'));
        assert!(is_ident_start('_'));

        // ไม่ควรขึ้นต้นด้วยสระบน/ล่าง, วรรณยุกต์, เลขไทย, บาท หรือเครื่องหมายวรรคตอนไทย
        assert!(!is_ident_start('\u{0E35}')); // ี
        assert!(!is_ident_start('\u{0E49}')); // ้
        assert!(!is_ident_start('๐'));
        assert!(!is_ident_start('฿'));
        assert!(!is_ident_start('๏'));
        assert!(!is_ident_start('๛'));

        // ต่อท้ายได้ทั้งสระ วรรณยุกต์ และเลขไทย
        assert!(is_ident_continue('\u{0E35}')); // ี
        assert!(is_ident_continue('\u{0E49}')); // ้
        assert!(is_ident_continue('\u{0E38}')); // ุ
        assert!(is_ident_continue('\u{0E4C}')); // ์
        assert!(is_ident_continue('๑'));
        assert!(!is_ident_continue('฿'));
    }

    #[test]
    fn normalize_nfc_reorders_thai_combining_marks() {
        let non_canonical = "ป\u{0E48}\u{0E38}"; // ่ (ccc=107) ก่อน ุ (ccc=103)
        let canonical = "ป\u{0E38}\u{0E48}"; // ุ (ccc=103) ก่อน ่ (ccc=107)
        assert_eq!(normalize_nfc(non_canonical), canonical);
        assert_eq!(normalize_nfc(canonical), canonical);
        // ำ (U+0E33) ต้องไม่ถูกแตกเป็น ํ + า ใน NFC
        assert_eq!(normalize_nfc("คำนวณ"), "คำนวณ");
    }

    #[test]
    fn normalize_nfc_composes_latin_diacritics() {
        assert_eq!(normalize_nfc("cafe\u{0301}"), "café");
        assert_eq!(normalize_nfc("n\u{0303}"), "ñ");
    }
}
