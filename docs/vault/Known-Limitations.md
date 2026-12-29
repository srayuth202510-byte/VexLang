# VexLang — Known Limitations (`KL-*`)

บันทึกข้อจำกัดที่รับรู้แล้วในแต่ละ Phase เพื่อให้คนและ AI Agent วางแผนต่อยอดได้แม่นยำโดยไม่เดา

## KL-001 — Phase 1 Unicode NFC Table Scope
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-lexer/src/unicode.rs](../../crates/vex-lexer/src/unicode.rs)
- **สิ่งที่รองรับแล้วใน Phase 1:**
  - การจัดลำดับ Canonical Combining Class (CCC) ของภาษาไทย (`U+0E3A` พินทุ `ccc=9`, `U+0E38..U+0E39` สระอุ/อู `ccc=103`, `U+0E48..U+0E4B` วรรณยุกต์ไทย `ccc=107`) ทำให้ `ผ\u{0E39}\u{0E49}ใช้` และ `ผ\u{0E49}\u{0E39}ใช้` ถือเป็น identifier เดียวกัน
  - การไม่แยก `U+0E33` (`ำ`) เพราะเป็นการแปลงแบบ NFKC ไม่ใช่ NFC
  - คู่ base + combining mark ที่พบบ่อยในอักษรละติน (เช่น `caf\u{00E9}` vs `cafe\u{0301}`)
- **ข้อจำกัดที่ยังไม่ครอบคลุมใน Phase 1:**
  - ยังไม่ใช่ตาราง Unicode 16 NFC เต็มรูปแบบ (อักขระสคริปต์อื่นนอกช่วงภาษาไทยและละตินพื้นฐานยังไม่ได้ normalize ครบ)
  - การคำนวณ `span.col` ใน `--format=text` นับตาม Unicode scalar value (`char`) ยังไม่ได้คำนวณ display width แบบ Grapheme Cluster สำหรับการจัดแนว caret บน terminal ภาษาไทย
- **แผนแก้ไข:**
  - **Phase 3:** เสียบตาราง Unicode 16 NFC และ API `bytes` / `codepoints` / Grapheme Clusters เต็มรูปแบบผ่าน `std/text` (`D-008`)
  - คง `span.col` และ `byte_start..byte_end` ใน JSON ตามสัญญา `P4` เพื่อไม่ให้ editor/agent เพี้ยน หากจะเพิ่ม `display_col` ให้เสนอเป็น decision ใหม่ก่อน
