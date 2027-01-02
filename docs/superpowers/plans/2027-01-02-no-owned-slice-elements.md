# slice ที่สมาชิกเป็นเจ้าของ container ไม่ได้ — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `[]T` ที่ `T` เป็นเจ้าของ container เป็น `E0204` ที่ชนิดซึ่งเขียนไว้ เพื่อปิด `KL-009` พร้อมปัญหาหน่วยความจำรั่วและข้อมูลหายเงียบ

**Architecture:** slice ทุกชนิดที่ผู้ใช้เขียนผ่าน `TypeKind::Slice` ใน `Checker::resolve_type_expr` จุดเดียว จึงจดชนิดสมาชิกกับตำแหน่งไว้ตรงนั้น แล้วตรวจด้วย `Type::owns_container` เมื่อรู้ฟิลด์ของทุกชนิดแล้ว ตรวจทันทีไม่ได้เพราะฟิลด์ของ struct ที่ประกาศทีหลังยังว่างอยู่ (Task 1) เมื่อ slice ถือ container ไม่ได้ การเทียบช่วงของ slice ใน `BUG-071` ก็ไม่มีทางถูกใช้ จึงลบออก (Task 2)

**Tech Stack:** Rust (`vex-sema`, `vex-diag`)

**Spec:** `docs/vault/Decisions.md` `D-058`

## Global Constraints

- พฤติกรรมตรงกับตารางใน `D-058` ทุกแถว; ไม่แตะ IR, backend และ runtime
- error เป็น `E0204` kind `owned_container_element` มีข้อความ EN และ TH; แต่ละความผิดรายงานครั้งเดียว
- ไม่เพิ่ม dependency; comment เป็นภาษาไทย identifier เป็นภาษาอังกฤษ
- ทุก commit: รันเทสต์ของ task, `make lint`, `graphify update .`, commit แล้ว `make vac-check`; ปิดงานด้วย `make verify`
- รันเทสต์ชุดใหญ่โดย build ครั้งเดียวก่อน แล้วรันแต่ละ package พร้อมกัน

## Review Focus

1. struct ที่ใช้ใน `[]S` ก่อนประกาศ `S` หรือฟิลด์ `Vec` อยู่ลึกหลายชั้น: ต้องเป็น error ไม่ว่าจะเรียงประกาศอย่างไร (Task 1)
2. ชนิดที่อ้างตัวเอง: `Node { kids []Node }` ใช้ได้ แต่ `Node { kids []Node, v Vec[u8] }` เป็น error และตัวตรวจต้องไม่วนไม่จบ (Task 1)
3. slice ที่เกิดจาก generic เท่านั้น เช่น `Box[T] { items []T }` เป็น `Box[S]` หรือ `var a []T` ในตัวฟังก์ชัน: ต้องเป็น error ที่ผู้ใช้เห็นว่ามาจากชนิดใด (Task 1)
4. ความผิดเดียวขึ้นหลาย error เช่น ประกาศ `var a []Vec[i64]` แล้วส่งให้ `slices.reverse`: ต้องเหลือรายการเดียวที่บรรทัดประกาศ (Task 1)
5. ชนิดที่ไม่ได้เป็นเจ้าของ เช่น `[]*mut S`, `[]Handle[S]`, `[][]i64`: ต้องใช้ได้เหมือนเดิม (Task 1)

---

### Task 1: ปฏิเสธ `[]T` ที่ `T` เป็นเจ้าของ container

**Files:**
- Modify: `crates/vex-sema/src/lib.rs` (`Checker`, `resolve_type_expr`, `instantiate_generic_type`, `check_generic_call`, `typecheck`, `pass2_check_bodies`)
- Modify: `crates/vex-sema/src/types.rs`
- Modify: `crates/vex-cli/tests/{append_str,runtime_parity,bug071,std_in_vex}_acceptance.rs`
- Modify: `crates/vex-diag/src/explain.rs`, `crates/vex-diag/src/guide.rs`, `skills/vex/SKILL.md`, `docs/spec/02-safety.md`, `docs/spec/03-usability.md`
- Modify: `docs/vault/Known-Limitations.md`, `docs/vault/Bug-Playbook.md`
- Test: `crates/vex-cli/tests/slice_elements_acceptance.rs` (ใหม่)

**Interfaces:**
- Consumes: `Type::owns_container(&structs, &enums) -> bool`, `Checker::emit_with_edits`
- Produces:

```rust
// types.rs — container ตัวแรกที่พบในค่าชนิดนี้ (ตัวมันเองหรือข้างใน); None เมื่อ owns_container เป็น false
pub fn owned_container(&self, structs: &BTreeMap<String, StructInfo>, enums: &BTreeMap<String, EnumInfo>) -> Option<Type>

// lib.rs
struct SliceUse {
    elem: Type,
    span: Span,
    /// มาจากการแทนชนิดใน generic ไม่ใช่ชนิดที่ผู้ใช้เขียนตรงๆ
    from_generic: bool,
}
// ฟิลด์ใหม่ของ Checker
slice_uses: Vec<SliceUse>,
/// ตำแหน่งที่ใช้แทนตำแหน่งใน template ระหว่างแทนชนิดของ generic
generic_site: Option<Span>,
/// ชื่อชนิดสมาชิกที่รายงานแล้ว
reported_elems: BTreeSet<String>,
fn check_slice_uses(&mut self)
```

- [ ] **Step 1: เขียนเทสต์ที่ต้องไม่ผ่านใน `slice_elements_acceptance.rs`**

ใช้ `TempDir`, `must`, `text` แบบเดียวกับ `bug071_acceptance.rs` ทุกโปรแกรมมีส่วนหัว:

```vex
type S struct {
    v Vec[u8]
    n usize
}
type Deep enum {
    Some(S)
    None
}
func mk() Vec[u8] { ... }          // Vec ที่มี 65 หนึ่งตัว
func two(v Vec[u8], n usize) usize { return v.len() * 10 + n }
func rep(inout v Vec[u8]) usize { v = mk()  return 3 }
```

`owned_elements_are_rejected_where_the_type_is_written`: แต่ละแถวคือ (โค้ด, ข้อความที่ error ต้องชี้ถึง) ตรวจว่ามี error หนึ่งรายการพอดี เป็น `E0204` `owned_container_element` และ span ตัดจากซอร์สได้ข้อความในช่องสอง

| โค้ด | span |
|---|---|
| `var hs []S = arena_alloc(2)` ใน `main` | `[]S` |
| `func f(hs []S) usize { return hs.len }` | `[]S` |
| `func f(hs []S) []S { return hs }` | สองรายการ: ทั้งสอง `[]S` (ข้อยกเว้นของกฎหนึ่งรายการ) |
| `type T struct { hs []S }` | `[]S` |
| `type T struct { hs []Late }` แล้ว `type Late struct { v Vec[u8] }` | `[]Late` |
| `type V enum { A([]S) }` | `[]S` |
| `func f(a []Vec[i64]) {}` | `[]Vec[i64]` |
| `func f(a []Map[i64, i64]) {}` | `[]Map[i64, i64]` |
| `func f(a []SlotMap[i64]) {}` | `[]SlotMap[i64]` |
| `func f(a []Channel[i64]) {}` | `[]Channel[i64]` |
| `func f(a []Result[Vec[u8], str]) {}` | `[]Result[Vec[u8], str]` |
| `func f(a []Deep) {}` | `[]Deep` |
| `func f(a [][]S) {}` | `[]S` |
| `func f(v Vec[[]S]) {}` | `[]S` |
| `type Node struct { kids []Node  v Vec[u8] }` | `[]Node` |
| `type Box[T] struct { items []T }` กับ `func f(b Box[S]) {}` | `Box[S]` |
| `func g[T](x T) []T { ... }` เรียก `g(mk())` ใน `main` | การเรียก `g(mk())` |

`generic_bodies_report_the_element_type`: `func g[T](x T) usize { @arena(64) { var a []T = arena_alloc(1)  return a.len } }` เรียก `g(mk())` ได้ `E0204` หนึ่งรายการ ข้อความ EN มี `Vec[u8]` ตำแหน่งอยู่ที่ `[]T` ในตัวฟังก์ชัน เหมือน error อื่นในตัว generic ของผู้ใช้

`slice_alias_programs_no_longer_compile`: โปรแกรมทั้งสี่แบบของ `KL-009` (ฟังก์ชันที่รับ `hs []S`, ในแขน `match`, `g(hs[0], hs)`, `a := hs`) ได้ `E0204` จาก `vex check`

`other_elements_still_work`: `[]P` (`P` มีตัวเลข, `str`, `[]i64`), `[]Handle[S]`, `[][]i64`, `Node { kids []Node }`, `Box[i64]`, struct ที่มีทั้ง `Vec[u8]` และ `[]u8` ใช้งานจริงแล้วพิมพ์ผลถูกทั้ง `vex run` และ `--release`; `[]*mut S` ผ่าน `vex check`

`message_names_the_container`: ข้อความของ `[]S` ตรงกับ

```text
EN: `[]S` is not allowed because `S` owns a `Vec[u8]`; `@arena` would never free it
TH: ใช้ `[]S` ไม่ได้ เพราะ `S` เป็นเจ้าของ `Vec[u8]` ซึ่ง `@arena` ไม่คืนให้
```

และของ `[]Vec[i64]` ตรงกับ

```text
EN: `[]Vec[i64]` is not allowed because `Vec[i64]` owns memory; `@arena` would never free it
TH: ใช้ `[]Vec[i64]` ไม่ได้ เพราะ `Vec[i64]` เป็นเจ้าของหน่วยความจำซึ่ง `@arena` ไม่คืนให้
```

`suggested_edits` มีคำอธิบายให้รวมข้อมูลไว้ใน `Vec` ตัวเดียว แล้วให้ slice เก็บ struct `{ start, len }`

- [ ] **Step 2: รันให้เห็นว่าไม่ผ่าน**

Run: `cargo test -p vex-cli --test slice_elements_acceptance`
Expected: `other_elements_still_work` ผ่าน อีกสี่ตัว FAIL เพราะไม่มี error

- [ ] **Step 3: ทำ `Type::owned_container` ใน `types.rs`**

ให้ `owns_container` เรียกตัวนี้แล้วดู `is_some()` เพื่อให้มีนิยามเดียว (`D-025` ข้อ 1) และคงเซตกันวงจรเดิม

- [ ] **Step 4: จดและตรวจ slice ใน `lib.rs`**

  - `resolve_type_expr` สาขา `TypeKind::Slice`: push `SliceUse` โดยใช้ `generic_site` เป็น span ถ้ามี แล้วคืนชนิดตามเดิม เพื่อไม่ให้เกิด error ต่อเนื่อง
  - `instantiate_generic_type`: ระหว่าง resolve ฟิลด์ ตั้ง `generic_site` เป็น `span` ของผู้เรียก ถ้ายังไม่มีค่า (ซ้อนกันให้ชี้ชั้นนอกสุด) แล้วคืนค่าเดิม
  - `check_generic_call`: ตั้งแบบเดียวกันระหว่าง resolve `spec.params` และ `spec.return_type`
  - `check_slice_uses`: take `slice_uses` ออก รายงานรายการที่ `from_generic` เป็น false ก่อนทุกตัว จากนั้นรายงานรายการจาก generic เฉพาะ `elem.display_name()` ที่ยังไม่อยู่ใน `reported_elems`
  - `from_generic` เป็น true เมื่อมี `generic_site` หรือกำลังตรวจ body ของ specialization จาก `pending_order`
  - เรียกหลัง `check_recursive_types` และหลัง `check_func_body` ทั้งสองจุดใน `pass2_check_bodies`; จุดของ specialization ต้องอยู่ก่อน `std_errors.leave` เพื่อให้ error ในตัว `std` ย้ายไปที่จุดเรียก (`BUG-069`)

- [ ] **Step 5: รันให้ผ่าน**

Run: `cargo test -p vex-cli --test slice_elements_acceptance`
Expected: 5 passed

- [ ] **Step 6: เปลี่ยนเทสต์เดิมสี่ไฟล์**

ก่อนแก้ รันทั้ง workspace ต้องตกพอดี 5 ตัว (ลองแล้วตอนเขียนแผน): `vec_bytes_reach_files_and_text`, `collections_match`, `vecs_match_in_release`, `changing_something_else_is_still_allowed`, `std_type_errors_point_at_the_user_call` ถ้ามีตัวอื่นให้หาสาเหตุก่อน

  - `append_str_acceptance`: ลบ `unmade []Holder` กับบรรทัดที่ใช้ และ `0` หนึ่งบรรทัดจากผลที่คาด
  - `runtime_parity_acceptance`: ลบ `none []Holder` กับสามคำสั่งที่ใช้ เทสต์ Zig ของ `Vec` ที่เป็น null ยังอยู่
  - `bug071_acceptance`: ลบส่วน `@arena` และลูป `["0", "j"]` จาก `changing_something_else_is_still_allowed` ผลที่คาดเหลือ `3\n6\n`
  - `std_in_vex_acceptance`: error เดียวอยู่ที่ชนิดในบรรทัดประกาศ `main.vex:5:15` ข้อความมี `` `[]Vec[i64]` is not allowed ``; เพิ่มกรณี `slices.sort` กับ `P` ไว้ตามเดิมเพื่อยืนยันว่าการย้ายตำแหน่งไปจุดเรียกยังทำงาน

- [ ] **Step 7: เอกสาร**

  - `explain.rs` `E0204`, `guide.rs` (EN บรรทัด 203, TH บรรทัด 214), `SKILL.md`, `02-safety.md` ข้อ 2 ใกล้บรรทัด 118, `03-usability.md` หัวข้อ slice: บอกกฎหนึ่งประโยคกับวิธีใช้ `Vec` ตัวเดียวคู่กับ `{ start, len }`
  - `KL-009`: หัวข้อเติม `(ปิดแล้ว)` เนื้อหาเหลือ "ปิดด้วย `D-058`" แบบเดียวกับ `KL-007`; `KL-006` ข้อแรกอ้าง `D-058`
  - `BUG-071`: ลบข้อ "ยังไม่ปิด" และข้อความเรื่อง `hs[0]` กับ `hs[1]`

- [ ] **Step 8: รันเทสต์ทั้งหมดแล้ว commit**

Run: `cargo test --workspace --no-run` แล้วรัน `cargo test -p vex-cli`, `cargo test -p vex-sema -p vex-ir -p vex-diag`, `cargo test -p vex-backend-cranelift -p vex-backend-llvm` พร้อมกัน ตามด้วย `make lint`
Expected: ผ่านทั้งหมด

```bash
git commit -m "feat(sema): reject slices whose elements own a container (D-058, KL-009)" \
  -m "Spec-Change: tests that used []Holder, []S and []Vec[i64] now expect E0204 or drop that part (D-058)"
```

`make vac-check` คาดว่าได้ `NEEDS_HUMAN` จากเทสต์ 5 ตัวใน Step 6 เท่านั้น ต้องให้ผู้ใช้อนุมัติก่อน merge

---

### Task 2: ลบการเทียบช่วงของ slice ใน `BUG-071`

**Files:**
- Modify: `crates/vex-sema/src/ownership.rs` (`HeldPlace`, `hold_containers`, `check_place_unchanged`)
- Modify: `crates/vex-sema/src/ownership/ranges.rs` (`compare_places`)

**Interfaces:**
- Consumes: กฎจาก Task 1: ตำแหน่งที่ถือ container ไม่มี index ของ slice อยู่ในทาง
- Produces: `held_places: Vec<MatchSource>`; `compare_in_call` มีเนื้อหาแบบก่อน `a1becb1`

- [ ] **Step 1: ยืนยันว่าไม่มีทางถูกใช้**

ใส่ `panic!` ชั่วคราวในสาขาที่ `compare_places` คืน `Ok` ภายใน `check_place_unchanged` แล้วรัน `cargo test -p vex-cli` และ `cargo test -p vex-sema` พร้อมกัน
Expected: ผ่านทั้งหมด ถ้ามีตัวใดล่ม ให้หยุดและคงโค้ดเดิมไว้ เพราะแปลว่ายังมีทางสร้าง slice แบบนี้

- [ ] **Step 2: ลบ `HeldPlace` และ `compare_places`**

`check_place_unchanged` เหลือเงื่อนไขทับกัน (`is_same`) กับ `reaches_container` ซึ่งยังจำเป็นสำหรับ `inout s.n`

- [ ] **Step 3: รันเทสต์แล้ว commit**

Run: เหมือน Task 1 Step 8
Expected: ผ่านทั้งหมด โดยไม่แก้เทสต์ใด

```bash
git commit -m "refactor(sema): drop slice ranges from the held container check (D-058)"
```

---

## ปิดงาน

- [ ] วัดซ้ำตามเหตุผลใน `D-058`: โปรแกรมที่รั่วและโปรแกรมที่ `push` แล้วหายเป็น `E0204`; เขียนผลไว้ท้าย `D-058` พร้อมจำนวนเทสต์ที่เปลี่ยน
- [ ] `make verify` ได้ exit 0
- [ ] `make vac-check` ของทั้ง branch: `NEEDS_HUMAN` จากเทสต์ 5 ตัวเท่านั้น
