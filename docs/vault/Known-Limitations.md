# VexLang — Known Limitations (`KL-*`)

บันทึกข้อจำกัดที่รับรู้แล้วในแต่ละ Phase เพื่อให้คนและ AI Agent วางแผนต่อยอดได้แม่นยำโดยไม่เดา

## KL-001 — Unicode NFC & Grapheme Table Scope (`std/text`)
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-lexer/src/unicode.rs](../../crates/vex-lexer/src/unicode.rs), [crates/vex-backend-cranelift/rt/vexrt.zig](../../crates/vex-backend-cranelift/rt/vexrt.zig)
- **สิ่งที่รองรับแล้วใน Phase 3 (`D-022`):**
  - `std/text` ให้ `utf8_byte_len`, `utf8_codepoint_count`, `utf8_grapheme_count`, `grapheme_next`, `nfc`, `is_valid_utf8`
  - การจัดลำดับ Canonical Combining Class (CCC) ของภาษาไทย (`U+0E3A` พินทุ `ccc=9`, `U+0E38..U+0E39` สระอุ/อู `ccc=103`, `U+0E48..U+0E4B` วรรณยุกต์ไทย `ccc=107`) ทำให้ `ผ\u{0E39}\u{0E49}ใช้` และ `ผ\u{0E49}\u{0E39}ใช้` ถือเป็น identifier เดียวกัน
  - การนับ/เลื่อนขอบเขต Grapheme Cluster สำหรับภาษาไทย/ลาว/ละติน โดยไม่แยก `U+0E33` (`ำ`) และรองรับ CRLF/ZWJ
  - คู่ base + combining mark ที่พบบ่อยในอักษรละติน (เช่น `caf\u{00E9}` vs `cafe\u{0301}`)
- **ข้อจำกัดที่ยังไม่ครอบคลุม:**
  - ยังไม่ใช่ตาราง Unicode 16 multi-script decomposition/composition เต็มรูปแบบ (อักขระสคริปต์อื่นนอกช่วงภาษาไทย/ลาวและละตินพื้นฐานยังคืนผลตาม Canonical Ordering ที่รู้จักโดยไม่ทำข้อมูลเสียหาย)
  - buffer ที่ `text.nfc` คืน (เช่นเดียวกับ `io.read_line`) ไม่มีเจ้าของในระบบชนิดเพราะ `str` เป็น view จึงคงอยู่จนจบโปรแกรมใน AOT
  - การคำนวณ `span.col` ใน `--format=text` นับตาม Unicode scalar value (`char`) ยังไม่ได้คำนวณ display width แบบ Grapheme Cluster สำหรับการจัดแนว caret บน terminal ภาษาไทย
- **แผนแก้ไข:**
  - Phase 4 ขยายตาราง Unicode 16 เต็มรูปแบบ (รวม runtime เป็นไลบรารีเดียวแล้วใน `D-039`)
  - คง `span.col` และ `byte_start..byte_end` ใน JSON ตามสัญญา `P4` เพื่อไม่ให้ editor/agent เพี้ยน หากจะเพิ่ม `display_col` ให้เสนอเป็น decision ใหม่ก่อน

## KL-002 — `slotmap_new(cap)` flag `zero_on_free`
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-sema/src/lib.rs](../../crates/vex-sema/src/lib.rs), [crates/vex-ir/src/lower.rs](../../crates/vex-ir/src/lower.rs)
- **สถานะ:** ปิดแล้ว (`D-024`): `slotmap_new(cap, zero_on_free)` รองรับ flag `zero_on_free` เป็น identifier เท่านั้น อื่น `E0202`

## KL-003 — ไม่มีตัวแปร Global (`var` ระดับบนสุด) ใน Phase 1–2
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-parser/src/lib.rs](../../crates/vex-parser/src/lib.rs)
- **ข้อจำกัด:** การประกาศ `var` นอกฟังก์ชันถูกปฏิเสธแบบ fail-closed ด้วย `E0151` ส่งผลให้ไม่มีเส้นทาง region escape ผ่าน global variable
- **แผนแก้ไข:** หาก Phase 3 ต้องการค่าคงที่ระดับโมดูล ให้เสนอ `const` แบบ compile-time ก่อน (หลีกเลี่ยง mutable global state)

## KL-004 — `--release` ปิด Overflow Check และตัดเฉพาะ Bounds Check ที่พิสูจน์แล้ว (`E0910`)
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-backend-cranelift/src/bounds.rs](../../crates/vex-backend-cranelift/src/bounds.rs), [crates/vex-backend-llvm/src/lower.rs](../../crates/vex-backend-llvm/src/lower.rs)
- **ข้อจำกัด:** ใน `--release` คอมไพเลอร์ปิด checked integer overflow (ใช้ wrapping) และตัด slice bounds check เฉพาะจุดที่ `bounds::proven_checks` พิสูจน์ได้ว่าปลอดภัย (ใช้ร่วมกันทั้ง Cranelift และ LLVM); ดัชนีที่ยังพิสูจน์ไม่ได้ยังคงตรวจ `E0910` เสมอเพื่อความปลอดภัยทางหน่วยความจำ (fail-safe)
- **แผนแก้ไข:** ขยายการพิสูจน์ช่วงดัชนีให้ครอบคลุมกรณีที่ซับซ้อนขึ้นหากพบคอขวดจริงใน benchmark โดยไม่ลดความปลอดภัย

## KL-005 — Explicit Pointer Cast Syntax (`*mut T → *const T`)
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-sema/src/types.rs](../../crates/vex-sema/src/types.rs)
- **สถานะ:** ปิดแล้ว (`D-024`): syntax `(*const T)(p)` / `(*mut T)(p)` รองรับ pointer↔pointer แบบครอบชนิด pointer และต้องอยู่ใน `unsafe { ... }`

## KL-006 — ขอบเขตของ Drop สำหรับค่า Owned (`D-025`, `D-026`)
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-ir/src/lower.rs](../../crates/vex-ir/src/lower.rs), [crates/vex-sema/src/ownership.rs](../../crates/vex-sema/src/ownership.rs)
- **ข้อจำกัด:**
  - ซ้อน container ใน container/slice ไม่ได้ (`Vec[Vec[T]]`, `Map[K, Vec[T]]`) — ปฏิเสธด้วย `E0204`; ให้ใช้ `Vec` แบนตัวเดียวคู่กับ `Vec` ของ struct `{ start, len }`
  - ย้ายฟิลด์ที่มี `Result`/`enum` ถือ container อยู่ หรือย้าย payload ของ `enum` ไม่ได้ และย้ายสองฟิลด์จาก struct เดียวกันไม่ได้
  - ค่าชั่วคราวที่ถูกอ้างด้วย `&` เช่น `&mkv()` ยัง leak (ไม่ใช่ UAF) เพราะ pointer อาจอยู่นานกว่า statement
  - เขียนทับ aggregate ผ่าน raw pointer (`*p = ...`) ไม่คืนค่าเดิม เพราะพิสูจน์ไม่ได้ว่ายังมีชีวิต
- **แผนแก้ไข:** Phase 4 เพิ่ม element drop glue ใน runtime

## KL-007 — แปลง `[]u8` เป็น `str` ไม่ได้ (ปิดแล้ว)
- **สถานะ:** ปิดด้วย `match` (`D-028`) และ `text.from_utf8` (`D-029`); การย้าย container ออกจาก payload ยังอยู่ใน `KL-006`

## KL-008 — กรณีที่กฎอายุหน่วยความจำยังปฏิเสธเกินจริง
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-sema/src/ownership.rs](../../crates/vex-sema/src/ownership.rs) (`picked_sources`)
- **ข้อจำกัด:** ทั้งหมดเป็นการปฏิเสธโค้ดที่ปลอดภัย ไม่ใช่ช่องโหว่
  - ฟังก์ชันที่คืนหรือรับ raw pointer ถือว่าผลลัพธ์อาจชี้ของอาร์กิวเมนต์ใดก็ได้
  - ชนิดที่ซ้อนตัวเอง เช่น `K { kids []K }` เมื่อส่งผ่านฟังก์ชันแล้ว ผลลัพธ์นับรวมที่เก็บชั้นในด้วย
  - slice จำรวมทุกช่อง: `t[0] = "lit"` แล้ว `t[1] = inner` ทำให้ `t[0]` นับเป็นของชั้นในด้วย
  - ฟังก์ชันที่รับ `inout Vec[u8]` คู่กับ `str` จาก `@arena` ชั้นใน เช่น `line(inout out, arena_str("n", 1))` ติด `E0209` แม้ `Vec[u8]` เก็บ `str` ไม่ได้; เรียก `out.append_str("n", 1)` โดยตรง หรือส่งตัวเลขเข้าไปต่อในฟังก์ชันแทน
- **วิธีเลี่ยง:** จองที่เก็บใน `@arena` เดียวกับปลายทาง
- **ปิดแล้ว:** อ่านค่าอายุยาวออกจาก slice, `Vec`, `Map`, `SlotMap` ชั้นในได้ (`D-037` ข้อ 5)

## KL-009 — แทนที่ container ผ่าน slice แล้วผู้ที่ถืออยู่อ่านหน่วยความจำที่คืนแล้ว
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-sema/src/ownership.rs](../../crates/vex-sema/src/ownership.rs) (`hold_containers`, `check_place_unchanged`)
- **ข้อจำกัด:** เป็นช่องโหว่ ไม่ใช่การปฏิเสธเกินจริง เกิดเฉพาะเมื่อ slice มีสมาชิกที่ถือ container (เช่น `hs []S` ที่ `S` มี `Vec`) ทุกแบบผ่าน `vex check` แต่ได้ค่าขยะหรือโปรแกรมล่ม
  - ฟังก์ชันที่ทำ `hs[0].v = mk()` โดยรับ `hs []S` แบบไม่มี `inout` แล้วถูกเรียกเป็นอาร์กิวเมนต์ตัวหลัง: `two(hs[0].v, repl(hs))`
  - ฟังก์ชันแบบเดียวกันที่ถูกเรียกในแขนของ `match hs[0].r { Ok(v) { ... } }`
  - ส่งทั้งสมาชิกและ slice ให้ฟังก์ชันเดียว: `g(hs[0], hs)`
  - ชื่อที่สองของ slice เดิม: `a := hs` แล้ว `two(hs[0].v, rep(inout a[0].v))`
- **วิธีเลี่ยง:** อย่าแทนที่ container ในสมาชิกของ slice ระหว่างที่นิพจน์หรือ `match` เดียวกันยังใช้สมาชิกนั้น ให้เก็บผลในตัวแปรก่อน
- **แผนแก้ไข:** ต้องตกลงกฎภาษาก่อน ทางที่เสนอคือให้การแทนที่ container ผ่าน slice ต้องรับเป็น `inout` แบบ `D-033` แล้วตรวจชื่ออื่นของ slice จากที่มาของหน่วยความจำ

## KL-010 — ค่าชั่วคราวที่ส่งเข้า `spawn` ไม่ถูกคืน
- **ตำแหน่งที่เกี่ยวข้อง:** [crates/vex-ir/src/lower.rs](../../crates/vex-ir/src/lower.rs) (`lower_spawn`)
- **ข้อจำกัด:** `spawn f(make())` ที่ `make` คืน container ทำให้หน่วยความจำรั่วครั้งละหนึ่งตัว (ไม่ใช่ UAF)
- **วิธีเลี่ยง:** เก็บค่าในตัวแปรก่อน `spawn`
