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

## KL-002 — `slotmap_new(cap)` ไม่มี flag `zero_on_free` แบบระบุเอง
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-sema/src/lib.rs](../../crates/vex-sema/src/lib.rs), [crates/vex-ir/src/lower.rs](../../crates/vex-ir/src/lower.rs)
- **ข้อจำกัด:** ใน Phase 2 `slotmap_new(cap)` รับเฉพาะความจุเริ่มต้น 1 อาร์กิวเมนต์ หากต้องการ `zero_on_free` ต้องสร้างภายในบล็อก `@arena(..., zero_on_free)` (คอมไพเลอร์สืบทอด flag ให้อัตโนมัติ)
- **แผนแก้ไข:** Phase 3 พิจารณาเปิด option `slotmap_new(cap, zero_on_free)` หรือ allocator config ใน `std/collections`

## KL-003 — ไม่มีตัวแปร Global (`var` ระดับบนสุด) ใน Phase 1–2
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-parser/src/lib.rs](../../crates/vex-parser/src/lib.rs)
- **ข้อจำกัด:** การประกาศ `var` นอกฟังก์ชันถูกปฏิเสธแบบ fail-closed ด้วย `E0151` ส่งผลให้ไม่มีเส้นทาง region escape ผ่าน global variable
- **แผนแก้ไข:** หาก Phase 3 ต้องการค่าคงที่ระดับโมดูล ให้เสนอ `const` แบบ compile-time ก่อน (หลีกเลี่ยง mutable global state)

## KL-004 — `--release` ปิด Overflow Check แต่ยังคง Slice Bounds Check (`E0910`)
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-backend-cranelift/src/lower.rs](../../crates/vex-backend-cranelift/src/lower.rs)
- **ข้อจำกัด:** ใน Phase 2 `--release` ปิด checked integer overflow (ใช้ wrapping) แต่ยังคงตรวจ slice bounds check (`E0910`) เสมอเพื่อความปลอดภัยทางหน่วยความจำ (fail-safe)
- **แผนแก้ไข:** Phase 4 (`vex-backend-llvm`) จะใช้การพิสูจน์ช่วงดัชนีเพื่อตัด bounds check ที่พิสูจน์ได้ว่าปลอดภัยโดยไม่ลดความปลอดภัย

## KL-005 — ยังไม่มี Syntax สำหรับ Explicit Pointer Cast (`*mut T → *const T`)
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-sema/src/types.rs](../../crates/vex-sema/src/types.rs)
- **ข้อจำกัด:** Branch pointer-to-pointer cast ที่เข้าไม่ถึงใน `Type::can_explicitly_cast` และ `Type::is_pointer()` ถูกลบออกแล้วใน `53496eb`/`4249e88`; ใน Phase 1–2 ยังไม่มี syntax แปลง `*mut T` เป็น `*const T`
- **แผนแก้ไข:** Phase 3 ออกแบบ syntax แปลงชนิด pointer ที่ชัดเจนและรองรับใน parser/sema/IR ครบชุด
