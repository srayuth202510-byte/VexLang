# `Vec[u8].append_str` — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** ต่อข้อความยาวเท่าไรก็ได้ลง `Vec[u8]` แล้วเขียนลงไฟล์หรือแปลงเป็น `str` ได้โดยตรง

**Architecture:** ปิดช่องโหว่ของลำดับอาร์กิวเมนต์ก่อน (Task 1) เพราะ `append_str` และการยืมอ่าน `Vec` จะเพิ่มทางไปถึงช่องโหว่เดิม จากนั้นเพิ่ม `append_str` เป็นคำสั่ง IR ที่เรียก runtime หนึ่งตัวโดยใช้ `TextPart` ร่วมกับ `arena_str` ส่วน `fs.write_file` และ `text.from_utf8` ใช้คำสั่ง IR ที่อ่าน `Vec[u8]` เป็น slice ชั่วคราว ฟังก์ชัน runtime เดิมของทั้งสองจึงไม่ต้องแก้

**Tech Stack:** Rust (`vex-sema`, `vex-ir`, สอง backend, `vex-diag`), Zig 0.17.1, Vex

**Spec:** `docs/vault/Decisions.md` `D-057`

## Global Constraints

- พฤติกรรมตรงกับตารางใน `D-057` ทุกแถว และผลตรงกันทั้ง `vex run`, `vex build` และ `vex build --release`
- ไม่มี view เข้า `Vec` ที่โค้ดผู้ใช้เก็บไว้ได้: `v[:]` และการส่ง `v` ให้พารามิเตอร์ `[]u8` ของฟังก์ชันผู้ใช้ยังเป็น `E0202`
- `append_str` ขยายที่เก็บไม่เกินหนึ่งครั้งต่อการเรียก เป็นอย่างน้อยสองเท่า; หน่วยความจำไม่พอหยุดด้วย `out of memory`
- ไม่เพิ่ม dependency; comment เป็นภาษาไทย identifier เป็นภาษาอังกฤษ; diagnostic ใหม่มีทั้ง EN และ TH
- ทุก commit: รันเทสต์ของ task, `make lint`, `graphify update .`, commit แล้ว `make vac-check`; ปิดงานด้วย `make verify`

## Review Focus

1. อาร์กิวเมนต์ตัวหลังย้ายหรือแทนที่ `v` ที่ตัวหน้าถืออยู่ เช่น `v.append_str(eat(move v))`: ต้องเป็น error ตอนนี้ `push` แบบเดียวกันผ่าน `vex check` แล้วล่ม (Task 1)
2. อาร์กิวเมนต์ตัวหลังทำให้ `v` เปลี่ยนโดยไม่แทนที่ เช่น `text.from_utf8(v, 0, v.pop()? ...)`: ต้องอ่านที่เก็บหลังคำนวณครบทุกค่า ไม่ใช่ที่เก็บเก่า (Task 3)
3. `Vec` ที่เป็นค่าชั่วคราว เช่น `fs.write_file("a", make())`: ไบต์ต้องยังอยู่ระหว่างเขียน และต้องคืนหน่วยความจำหลังจบ statement (Task 3)
4. task หนึ่งเขียนไฟล์จาก `v` ขณะที่ตัวแม่ `append_str`: ต้องเป็น `E0204` ทั้งเรียกตรงและผ่านฟังก์ชันห่อ (Task 2, 3)
5. ค่าเดียวที่ยาวกว่าความจุสองเท่า และหลายค่าที่รวมกันเกิน: ต้องไม่เขียนเกินที่เก็บ (Task 2)

## Interfaces ที่ใช้ร่วมกัน

```zig
// vexrt.zig — คืน 1 เมื่อหน่วยความจำไม่พอ โดย `v` ไม่เปลี่ยน
export fn __vex_vec_append_text(vec: ?*Vec, parts: ?[*]const TextPart, count: u64) u8
```

```rust
// vex-ir IrInstKind
VecAppendText { vec: ValueId, parts: Vec<(TextKind, ValueId)> },  // ผล Void
VecBytes { vec: ValueId },  // ผล Slice ของ Vec[u8]; vec เป็น null ได้ความยาว 0
```

---

### Task 1: `BUG-071` — ห้ามย้ายหรือแทนที่ container ที่อาร์กิวเมนต์ตัวหน้ายังถืออยู่

ช่องโหว่เดิมใน safe Vex ที่พบระหว่างเขียนแผน ทุกแถวผ่าน `vex check` วันนี้ โดย `eat(move v)`, `rep(inout v)` (ตัวฟังก์ชันทำ `v = mk()`) และ `two(v Vec[u8], n usize)`:

| โค้ด | ผลวันนี้ |
|---|---|
| `two(v, eat(move v))`, `two(v, rep(inout v))`, `two(v, unsafe { eat(move v) })` | ได้ค่าขยะ |
| `v.push(u8(eat(move v)))`, `v.push(u8(rep(inout v)))`, `v.get(eat(move v))`, `m.Insert(eats(move m))` (`SlotMap`) | โปรแกรมล่ม |
| `m.insert(1, eatm(move m))`, `twom(m, eatm(move m))` (`Map`) | อ่านหรือเขียนที่ที่คืนแล้วโดยไม่มีอาการ |
| `twos(s, eats(move s))` เมื่อ struct ถือ `Vec` | ได้ค่าขยะ |

**Files:**
- Create: `crates/vex-cli/tests/bug071_acceptance.rs`
- Modify: `crates/vex-sema/src/ownership.rs` (`check_call`, `check_call_exclusivity`, `collect_access_paths`), `docs/vault/Bug-Playbook.md` (เพิ่ม `BUG-071`), `docs/vault/00-Index.md` (ช่วงเลข `BUG`), `docs/spec/02-safety.md` (กฎ exclusivity)

**Interfaces:**
- Produces: การตรวจที่ใช้ร่วมกันทั้งฟังก์ชันผู้ใช้, เมธอดของ container และ std: receiver หรืออาร์กิวเมนต์ที่ชนิดเป็นเจ้าของ container ต้องไม่ถูก `move`, ส่งเป็น `inout` หรือกำหนดค่าใหม่ ในอาร์กิวเมนต์ตัวหลังของการเรียกเดียวกัน

- [ ] **Step 1: เขียนเทสต์ที่ยังไม่ผ่าน**
  - `later_argument_cannot_take_a_held_container`: ทุกแถวของตาราง แยกโปรแกรมละแถว `vex check` ต้องล้มด้วย `E0204` ชนิด `exclusivity_violation` ที่ชี้อาร์กิวเมนต์ตัวหลัง; เพิ่ม `spawn two(v, eat(move v))` ใน `@scope` และ `two(v, unsafe { v = mk() ... })`
  - `safe_argument_orders_still_work`: โปรแกรมเดียวที่ต้องผ่านและได้ค่าถูกทั้ง dev และ `--release`: `two(v, v.len())`, `v.push(v.pop()? + v.pop()?)`, `v.len() + eat(move v)`, `two(v, eat(move w))`, `two(s.a, eat(move s.b))` เมื่อเป็นคนละฟิลด์ และ slice `f(b, g(inout b))`
- [ ] **Step 2:** `cargo test -p vex-cli --test bug071_acceptance` ต้องตกที่เทสต์แรก และเทสต์ที่สองต้องผ่านตั้งแต่แรก (ถ้า `s.a`/`s.b` ติดกฎเดิมของ `KL-006` ให้ตัดกรณีนั้นออกและจด ruling)
- [ ] **Step 3: แก้ ownership** ตรวจเฉพาะค่าที่ `type_owns_container` เพราะ slice ไม่ถูกคืนก่อนจบ `@arena`; `pop`, `push` และเมธอดอื่นที่แก้ container โดยตรงไม่นับ เพราะหัวของ `Vec` ไม่ย้าย; ต้องมองเห็นการย้ายใน `unsafe { ... }` ซึ่ง `collect_access_paths` ข้ามอยู่วันนี้
- [ ] **Step 4:** คำสั่งใน Step 2 ต้องผ่าน แล้ว `cargo test -p vex-sema -p vex-cli` ต้องไม่มีตัวใดตก ถ้าเทสต์เดิมใช้รูป `f(v, g(inout v))` ให้หยุดดูว่าเป็นกฎที่ตั้งใจไว้หรือไม่ ก่อนแก้เทสต์
- [ ] **Step 5: Commit** `fix(sema): reject arguments that free a container an earlier one holds (BUG-071)`

### Task 2: `v.append_str(a, b, ...)`

**Files:**
- Create: `crates/vex-cli/tests/append_str_acceptance.rs`
- Modify: `crates/vex-sema/src/lib.rs` (`check_slotmap_method`), `crates/vex-sema/src/ownership.rs` (รายชื่อเมธอดที่เขียน container ใน `check_call` และชนิดคืนของ `Type::Vec`)
- Modify: `crates/vex-ir/src/{ir,lower,verify}.rs`, `crates/vex-backend-cranelift/rt/vexrt.zig`, `crates/vex-backend-cranelift/src/{runtime,jit,lower}.rs`, `crates/vex-backend-llvm/src/lower.rs`
- Test: `crates/vex-cli/tests/runtime_parity_acceptance.rs`

**Interfaces:**
- Consumes: การตรวจของ Task 1
- Produces: `VecAppendText`, `__vex_vec_append_text`
- Produces (แต่ละ backend): `lower_text_parts(parts, span)` คืนที่อยู่ของ `TextPart` กับจำนวน แยกออกจากโค้ด `ArenaConcat` เดิม แล้วใช้ร่วมกันทั้งสองคำสั่ง
- Produces (เทสต์): `fn check_all(src: &str, expected_stdout: &str)` รันทั้งสามโหมด

- [ ] **Step 1: เขียนเทสต์ที่ยังไม่ผ่าน** อ่านผลกลับด้วย `v.get(i)` เพราะ Task 3 ยังไม่มี
  - `append_str_adds_text_numbers_and_bools`: `("row ", 7, "\n")`, `(-1, " ", 1.5, " ", true)`, `"สวัสดี"` ได้ไบต์เดียวกับ `arena_str` ของค่าเดียวกัน; `append_str(65)` เพิ่ม `54 53` ส่วน `push(65)` เพิ่ม `65`; `append_str("")` ไม่เปลี่ยน `len`
  - `append_str_grows_past_double`: `vec_new(0)` และ `vec_new(1)` ต่อ `str` ยาว 1,000 ไบต์ในครั้งเดียว และต่อสามค่าค่าละ 300 ไบต์ ได้ไบต์ตรงทุกตำแหน่ง
  - `append_str_evaluates_before_writing`: ใน `func add(inout v Vec[u8]) Result[i64, str]` ที่ทำ `v.append_str("a", fail()?)` แล้วได้ `Err` `v.len()` เท่าเดิม; `v.append_str(v.len(), v.pop()?)` บน `[65, 66]` ได้ `65`, `50`, `54`, `54`
  - `append_str_follows_the_container_rules`: ตารางนี้ด้วย `vex check --format=json`

    | โค้ด | ผล |
    |---|---|
    | `v.append_str()`, ส่ง `[]u8`, ส่ง `Vec[u8]`, เรียกบน `Vec[i64]` | `E0202` |
    | `v` เป็น `:=` หรือพารามิเตอร์ `let` | `E0205` |
    | `spawn read(v)` แล้ว `v.append_str("a")` ใน `@scope` เดียวกัน | `E0204` |
    | `v.append_str(eat(move v))` | `E0204` |
    | ต่อ `str` จาก `@arena(64, zero_on_free)` แล้ว `dbg(v.get(0))` | `E0221` |
    | ต่อ `str` จาก `@arena` ชั้นในลง `v` ชั้นนอก | ผ่าน เพราะคัดลอกไบต์ ไม่เก็บ `str` |

- [ ] **Step 2:** `cargo test -p vex-cli --test append_str_acceptance` ต้องตกด้วย ``has no method `append_str` ``
- [ ] **Step 3: runtime** รวมความยาวด้วยการบวกที่ตรวจ overflow ความจุใหม่คือค่ามากกว่าระหว่างสองเท่าของเดิมกับความยาวที่ต้องใช้ เพิ่ม Zig test `append_text grows a logarithmic number of times`: ต่อ 1 ไบต์ 1,000,000 ครั้งจากความจุ 1 แล้ว `cap` เปลี่ยนไม่เกิน 20 ครั้ง
- [ ] **Step 4: compiler** sema ใช้ `check_text_args` เดิม; ownership นับเป็นการเขียนแบบ `push` แต่ไม่ตรวจการเก็บ reference เพราะคัดลอกไบต์; IR ใช้ `lower_text_value` เดิม
- [ ] **Step 5:** เพิ่มกรณี parity `vec_append_text` แล้วรัน `cargo test -p vex-backend-cranelift -p vex-backend-llvm` และ `cargo test -p vex-cli --test append_str_acceptance --test runtime_parity_acceptance --test slice_concat_acceptance` ต้องผ่านทั้งหมด
- [ ] **Step 6: Commit** `feat(std): append text to Vec[u8] with append_str (D-057)` พร้อมบรรทัด `Spec-Change:` เพราะ `every_runtime_function_is_compared` เดิมต้องตกเมื่อมีฟังก์ชัน runtime ใหม่

### Task 3: `fs.write_file` และ `text.from_utf8` รับ `Vec[u8]`

**Files:**
- Modify: `crates/vex-sema/src/lib.rs` (`check_std_call`), `crates/vex-sema/src/ownership.rs`, `crates/vex-ir/src/{ir,lower,verify}.rs`, สอง backend (`lower.rs`)
- Test: `append_str_acceptance.rs`, `std_fs_acceptance.rs` (`write_file_rejects_other_types`)

**Interfaces:**
- Consumes: การตรวจของ Task 1, `check_all`
- Produces: `VecBytes`

- [ ] **Step 1: เขียนเทสต์ที่ยังไม่ผ่าน**
  - `vec_bytes_reach_files_and_text`: ตัวอย่างใน `D-057` (2,000 แถว) ได้ไฟล์ตรงทุกไบต์ และใช้ `v` ต่อได้หลังเขียน; `v` ว่างได้ `Ok(0)` และไฟล์ว่าง; `text.from_utf8(v, 0, v.len())` ได้ `สวัสดี`; `v.len() + 1` และไบต์ `255` ได้ `Err` ข้อความเดียวกับ `[]u8`
  - `one_million_appends_write_the_right_file`: ต่อ `i % 10` 1,000,000 ครั้งแล้วไฟล์ตรงทุกไบต์
  - `vec_is_read_after_every_argument`: `text.from_utf8(v, 0, cut(v.pop()?))` เมื่อ `v` เป็น `abc` และ `cut` คืน `2` ได้ `ab`; ให้ `cut(..)` คืน `3` แล้วได้ `Err` เพราะเหลือสองไบต์
  - `temporary_vec_lives_through_the_call`: `fs.write_file("a", make())?` ในลูป 1,000 รอบได้ไฟล์ตรง
  - `reading_a_vec_keeps_its_rules`: `fs.write_file("a", v)` เมื่อเป็น `Vec[i64]` และ `text.from_utf8` กับ `Vec[i64]` เป็น `E0202`; `v[:]` และ `takes_slice(v)` ยังเป็น `E0202`; `text.from_utf8(v, 0, eat(move v))` เป็น `E0204`; `spawn save(v)` ที่ `save` เรียก `fs.write_file` แล้วตัวแม่ `v.append_str("x")` เป็น `E0204`; ใช้ `v` ที่ย้ายแล้วเป็น `E0208`; `str` จาก `v` ที่ติด taint แล้ว `dbg` เป็น `E0221`
- [ ] **Step 2:** `cargo test -p vex-cli --test append_str_acceptance` ต้องตกเฉพาะเทสต์ใหม่ ด้วย `E0202`
- [ ] **Step 3: compiler** ข้อความ EN ของ `fs.write_file` เป็น `` writes `str`, `[]u8` or `Vec[u8]` `` และแก้เทสต์เดิมที่ตรึงข้อความนี้; `text.from_utf8` รับอาร์กิวเมนต์แรกสองชนิดโดยข้อความบอกทั้งคู่
- [ ] **Step 4: IR** ใน `lower_std_call` ออก `VecBytes` หลัง lower ครบทุกอาร์กิวเมนต์ แล้วแทนค่าในตำแหน่งเดิม `StdOp` เดิมจึงไม่เปลี่ยน
- [ ] **Step 5:** `cargo test -p vex-sema -p vex-ir -p vex-cli` ต้องไม่มีตัวใดตก
- [ ] **Step 6: Commit** `feat(std): write and decode Vec[u8] directly (D-057)` พร้อม `Spec-Change:` เฉพาะเมื่อ `vac-check` บอกว่าเทสต์ฐานที่ตรึงข้อความเดิมต้องตก

### Task 4: เอกสารและคู่มือ AI

**Files:**
- Modify: `crates/vex-diag/src/guide.rs`, `skills/vex/SKILL.md`, `std/README.md`, `docs/spec/03-usability.md`, `docs/vault/Decisions.md` (ผลหลังทำจริงใน `D-057`)
- Test: `crates/vex-cli/tests/guide_and_skill_acceptance.rs`

- [ ] **Step 1: เขียนเทสต์ที่ยังไม่ผ่าน** `guide_and_skill_teach_append_str`: skill, guide EN และ guide TH มี `` `append_str( `` และบอกว่า `fs.write_file` รับ `Vec[u8]`
- [ ] **Step 2:** `cargo test -p vex-cli --test guide_and_skill_acceptance` ต้องตกที่เทสต์ใหม่
- [ ] **Step 3:** เขียนเอกสาร ทุกที่ต้องบอกสองเรื่อง: ต่อข้อความในลูปให้ใช้ `append_str` ไม่ใช่ `arena_str` ซ้ำ และ `append_str(65)` ต่างจาก `push(65)`; ใส่ตัวอย่างสร้างรายงานแล้วเขียนไฟล์ใน skill
- [ ] **Step 4:** รันคำสั่งใน Step 2 ต้องผ่าน แล้ว `make verify` ต้องเขียวทั้งหมด
- [ ] **Step 5: Commit** `docs(std): teach append_str in the guide, skill and spec (D-057)` แล้ว `make vac-check VAC_BASE=<commit ก่อน Task 1>`
