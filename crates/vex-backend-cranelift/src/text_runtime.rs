//! เทสต์ของฟังก์ชันข้อความใน runtime ภาษา Zig (`rt/vexrt.zig`, `D-022`, `D-039`)
//!
//! ส่วนที่อยู่นอกตาราง Unicode บันทึกไว้ใน `docs/vault/Known-Limitations.md` (`KL-001`)

#[cfg(test)]
mod tests {
    use crate::runtime::text::*;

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

    /// เดิม `vex run` ข้ามตัวที่ตามหลัง `\r` จนรวม `\rกำ` เป็นตัวเดียว (`BUG-033`)
    #[test]
    fn lone_cr_does_not_swallow_the_next_letter() {
        assert_eq!(utf8_grapheme_count("\rกำ"), 2);
        assert_eq!(grapheme_next("\rกำ", 0), 1);
        assert_eq!(grapheme_next("\r\n", 0), 2);
    }

    /// สองทางใช้โค้ดเดียวกันแล้ว การเทียบกันจึงไม่จับค่าที่ผิด ต้องตรึงค่าจริงไว้ที่นี่
    #[test]
    fn clusters_and_nfc_have_exact_values() {
        assert_eq!(utf8_grapheme_count("\u{1F468}\u{200D}\u{1F469}x"), 2);
        assert_eq!(
            utf8_grapheme_count("ກ\u{0EB3}\u{0EC9}e\u{1AB0}\u{20D0}\u{FE20}\u{1DC0}\u{FE0F}"),
            2
        );
        assert_eq!(grapheme_next("กข", 1), 6);
        assert_eq!(grapheme_next("ก", 99), 3);
        for (input, expected) in [
            ("", ""),
            ("x\u{0301}\u{0327}", "x\u{0327}\u{0301}"),
            ("\u{0327}\u{0301}a\u{0301}", "\u{0327}\u{0301}\u{00E1}"),
            ("a\u{0316}\u{0301}", "\u{00E1}\u{0316}"),
            ("a\u{0305}\u{0301}", "a\u{0305}\u{0301}"),
            ("a\u{0301}\u{0327}", "\u{00E1}\u{0327}"),
            ("C\u{0327}\u{0301}", "\u{00C7}\u{0301}"),
            ("\u{0301}a", "\u{0301}a"),
            (
                "ก\u{0E48}\u{0E3A}\u{0E39}\u{0E38}",
                "ก\u{0E3A}\u{0E39}\u{0E38}\u{0E48}",
            ),
            ("\u{1F468}\u{FFFD}", "\u{1F468}\u{FFFD}"),
        ] {
            assert_eq!(normalize_nfc(input), expected, "{input:?}");
        }
    }

    #[test]
    fn text_equality_compares_length_and_bytes() {
        for (a, b, expected) in [
            ("", "", true),
            ("ก", "ก", true),
            ("ก", "ข", false),
            ("a", "ab", false),
            ("ab", "a", false),
        ] {
            assert_eq!(str_eq(a, b), expected, "{a:?} {b:?}");
        }
    }

    #[test]
    fn utf8_validation_matches_the_standard_library() {
        // ค่าขอบของทุกช่วงในนิยาม UTF-8
        let edges = [
            0x00, 0x7F, 0x80, 0x8F, 0x90, 0x9F, 0xA0, 0xBF, 0xC1, 0xC2, 0xDF, 0xE0, 0xE1, 0xED,
            0xEE, 0xEF, 0xF0, 0xF1, 0xF4, 0xF5, 0xFF,
        ];
        for a in edges {
            for b in edges {
                for c in edges {
                    for d in edges {
                        for bytes in [&[a, b, c, d][..], &[a, b, c], &[a, b], &[a]] {
                            assert_eq!(
                                is_valid_utf8(bytes),
                                std::str::from_utf8(bytes).is_ok(),
                                "{bytes:x?}"
                            );
                        }
                    }
                }
            }
        }
    }
}
