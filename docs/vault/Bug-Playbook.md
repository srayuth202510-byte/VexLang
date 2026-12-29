# VexLang — Bug Playbook

บันทึกบทเรียนที่สืบทอดมาจาก `TesWayAiHa` (`INH-*`) และบั๊กที่พบจริงระหว่างพัฒนา VexLang (`BUG-*`)

## INH-001 — ตัววัดพังหน้าตาเหมือนผ่าน (Self-Test Mandatory)
- **อาการ:** สคริปต์ตรวจสอบหรือเทสต์คืน `exit 0` ทั้งที่ไม่ได้ตรวจอะไรเลย หรือเปิด retry จนกลบผลตก
- **แนวทางป้องกัน:**
  - สคริปต์ audit / toolchain ทุกตัวต้องมี `--self-test` ที่ฉีดเคสเสียจริงและบังคับให้จับได้
  - `.config/nextest.toml` ล็อก `retries = 0` เสมอ (ตรวจโดย `scripts/auto-audit.sh`)
  - ใน `vex test --format=json` ให้ถือว่า `0 tests ran` ไม่เท่ากับ `passed`

## INH-002 — ห้าม Log ค่า Secret แบบ Verbatim
- **อาการ:** ค่าลับ/token หลุดออก log หรือรายงาน audit
- **แนวทางป้องกัน:**
  - `scripts/auto-audit.sh` รายงานเฉพาะ `path:line` เมื่อเจอ pattern ที่คล้าย secret
  - ในภาษา Vex เตรียม `@arena(size, zero_on_free)` สำหรับข้อมูลลับในหน่วยความจำ

## INH-003 — Fail-Closed on Untrusted Input
- **อาการ:** parse error, IO error, หรือข้อมูลไม่ครบถูกแปลเป็นค่าเริ่มต้นที่ "ผ่าน"
- **แนวทางป้องกัน:**
  - ห้ามใช้ `unwrap_or(true)` หรือ `unwrap_or(...::Pass|Passed|Allow|Allowed|Clean)`
  - `DiagnosticsReport` ไม่ derive `Default` และต้องมี `ok = false` ทันทีที่มี `Severity::Error`

## BUG-001 — `auto-audit.sh` False-Green เมื่อลบ `retries = 0` หรือ `git ls-files` พัง
- **อาการ:**
  1. `check_retries` ตรวจเฉพาะบรรทัด `retries != 0` ดังนั้นถ้าลบบรรทัด `retries = 0` ทิ้งทั้งหมด ผลกลับเป็น `OK [retries]`
  2. `scan` และ `check_lints` ใช้ process substitution `< <(list_files)` ทำให้ bash กลืน exit status ของ `git ls-files` ส่งผลให้โฟลเดอร์ที่ไม่ใช่ git repo (แม้มี secret จริง) ได้ `OK` ทุกกฎสแกน
  3. Regex `default-allow` จับเฉพาะ `unwrap_or(...)` ยังไม่จับ `unwrap_or_else(|| true)` หรือ `#[derive(Default)]` บน `DiagnosticsReport`/`Verdict`
- **สาเหตุ:** ขาด Positive Evidence on Green และไม่แยกสถานะ "ตรวจไม่ได้" ออกจาก "สะอาด" (`D-054` / `INH-001`)
- **การแก้ไข:**
  - `collect_files()` เช็ก `git rev-parse --is-inside-work-tree`, exit code ของ `git ls-files` และความไม่ว่างของไฟล์รายการก่อนทุกกฎ; หากล้มเหลวทุกกฎสแกนต้องรายงาน `FAIL`
  - `check_retries()` ใช้ `awk` บังคับว่าทั้ง `[profile.default]` และ `[profile.ci]` ต้องมี `retries = 0` ชัดเจน และห้ามมีค่าอื่น
  - ขยาย `check_default_allow()` ให้จับ `unwrap_or_else` และ `#[derive(...Default...)]` บน `DiagnosticsReport`/`Verdict` พร้อมเพิ่ม `--self-test` ครบทั้ง 10 เคสเสีย (รวม non-git dir ที่มี secret)

## BUG-002 — `vex-sema` ยอมแก้ฟิลด์ผ่าน `*const`, const→mut laundering และประกาศ `var` ซ้ำเงียบ
- **อาการ:**
  1. `(*p).x = 1` บน `p *const P` ผ่าน `vex-sema` ทั้งที่ `*p = ...` ถูกปฏิเสธด้วย `E0205`
  2. `q := &(*p); var r *mut P = q` บน `p *const P` ผ่าน `vex-sema` (const→mut laundering)
  3. `var x i32 = 1; var x i32 = 2` ใน scope เดียวกันผ่านเงียบโดยไม่คืน `E0201` (ไม่สอดคล้องกับ `:=`)
- **สาเหตุ:** `is_mutable_place` คืน `true` สำหรับ `UnaryOp::Deref` ทั้งหมดโดยไม่ดูชนิด pointer จริง และ `Stmt::VarDecl` ขาดการเช็ก `scopes.last().contains_key(name)`
- **การแก้ไข:**
  - แทนที่ `is_mutable_place` ด้วย `check_place(&mut self, expr) -> Option<(Type, bool)>` เป็นแหล่งความจริงเดียวสำหรับทั้ง `check_assign_target` และ `UnaryOp::AddrOf` (คืน `mutable = true` เฉพาะ `Type::MutPtr(_)`)
  - เพิ่มการตรวจ `redeclared_variable` (`E0201`) ใน `Stmt::VarDecl` ให้ตรงกับ `ShortVarDecl`
  - เพิ่ม regression unit tests (`const_ptr_cannot_mutate_field_or_launder_to_mut`, `duplicate_var_in_same_scope_fails_e0201`) ใน `crates/vex-sema/src/lib.rs`

## BUG-003 — Region Escape & `zero_on_free` Taint หลุดผ่าน Call และ `inout` (`P1`, `INH-002`)
- **อาการ:**
  1. `return echo(s)` และ `return Ok(echo(s))` บนค่าจาก `@arena` ผ่าน `vex check` แล้วเกิด UAF ใน runtime
  2. `dbg(echo(secret))` บนข้อมูลจาก `@arena(..., zero_on_free)` ผ่าน `vex check` แล้วพิมพ์ค่าลับออก `stderr` (`INH-002`)
  3. `stash(inout escaped, s)` หรือ `outer_map.Insert(s)` ส่งค่าจาก `@arena` ออกไปยังตัวแปรนอกขอบเขตได้โดยไม่ติด `E0209`
- **สาเหตุ:** `expr_escape_region` และ `expr_zero_on_free_tainted` ไม่ propagate ผ่านฟังก์ชัน/เมธอดทั่วไป และ `check_call` ไม่ตรวจ `inout` / `SlotMap.Insert` กับ `RegionTag` ของอาร์กิวเมนต์
- **การแก้ไข (`D-016`):**
  - เพิ่ม `Type::can_hold_region_ref` และใช้ Local O(n) Type-Directed propagation ใน `crates/vex-sema/src/ownership.rs`
  - Propagate `zero_on_free_tainted` ผ่านทุก call/method และ `inout` root var โดยยกเว้นเฉพาะ metadata fields (`.len`, `.is_ok`, `.is_err`, `.index`, `.generation`)
  - เพิ่ม unit tests และ fixtures `arena_escape_via_call.vex`, `arena_escape_via_inout.vex`, `dbg_zero_on_free_via_call.vex`
  - **เก็บตกรอยรั่วพี่น้องของ `D-016`:** ปิด region escape ผ่าน `s[i]` บน `[]str` และ `*p` (คงอนุญาต Copy scalar เช่น `[]i32[0]`, `SlotMap[i64].Get(h)`), และขยาย `expr_local_ref_origin` ให้จับ `return id(&local)`, `return w.p`, `out = &local`, `stash(inout out, &local)` ด้วย `LocalStack(scope_depth)` + fixtures `arena_escape_via_index_str.vex`, `local_ref_escape_via_call.vex`, `local_ref_escape_via_inout_param.vex`

## BUG-004 — Exclusivity ข้าม `Index`/`Deref` เงียบ และ `lower_place_addr` ขาด `SliceIndexAddr` (`P1`)
- **อาการ:**
  1. `f(inout s[i], inout s[i])` และ `f(inout *p, inout *p)` ผ่าน `vex check` โดยไม่ยิง `E0204`
  2. `lower_place_addr` ใน `crates/vex-ir/src/lower.rs` ไม่มีแขน `ExprKind::Index` ทำให้ `bump(inout s[i])` คัดลอกลง `$addr_tmp` แทนการแก้สมาชิกจริงใน slice
- **สาเหตุ:** `extract_place_path` คืน `None` ให้ `Index`/`Deref` แล้ว `check_call` ข้ามเงียบ และ IR ไม่มีคำสั่งคืนที่อยู่ของสมาชิก slice
- **การแก้ไข:**
  - ขยาย `extract_place_path` ให้แมพ `Index`/`Deref` กลับไปยังตัวแปรรากแบบ conservative, ปฏิเสธ partial `move` บน `Index`/`Deref`, และ fail-closed ด้วย `E0204` เมื่อ unresolved `inout` place
  - เพิ่ม `IrInstKind::SliceIndexAddr` พร้อม verifier และ lowering ใน Cranelift backend
  - เพิ่ม fixtures `exclusivity_slice_index_alias.vex`, `exclusivity_deref_alias.vex` และ `tests/spec/inout_slice_index_mut.vex`

## BUG-005 — `vex run` ไม่เคารพ `--format=json`/`--lang=th` ตอน `main` คืน `Err` และ Trace เขี่ยเฟรม `Err` ทิ้งก่อน
- **อาการ:**
  1. `vex run` ที่ `main` คืน `Err(...)` พิมพ์ข้อความภาษาอังกฤษคงที่ลง `stderr` โดยตรง ทำให้ `--format=json` ได้ `stdout` ว่าง และ `--lang=th` ไม่ถูกใช้
  2. เมื่อ chain การส่งต่อ `?` ยาวเกิน 16 เฟรม เฟรมต้นทาง `(Err)` ถูก evict ทิ้งก่อนใน ring buffer
- **สาเหตุ:** `vex_err_trace_report_jit` เขียนลง `stderr` แทนการบันทึกเป็น `Diagnostic` ใน `LAST_PANIC`, และ ring buffer ใช้ buffer เดียวแทนการปักหมุดเฟรม `Err` แยกจากเฟรม `?`
- **การแก้ไข:**
  - ปักหมุด `origin` (`Err`) ไว้ที่ slot 0 และใช้ 15-slot ring buffer สำหรับเฟรม `?` (รวม 16 เฟรม) ทั้งใน `runtime.rs` และ C99 shim (`object.rs`)
  - ให้ `vex_err_trace_report_jit` บันทึก `Diagnostic` (`E0910`, EN/TH, zero payload ตาม `INH-002`) ลง `LAST_PANIC` เพื่อให้ `vex-cli` เรนเดอร์ผ่าน `render_diagnostics`
  - เพิ่ม `--lang=th` (`vex_use_thai()`) ใน `__vex_err_trace_report` ของ AOT C99 shim และเพิ่ม golden spec `tests/spec/err_trace_overflow_pin_origin.vex`

## BUG-006 — `Stmt::Defer` ข้าม Stage-2 Ownership, Region Escape, `INH-002` Taint และ Exclusivity (`P1`, `INH-002`)
- **อาการ:**
  1. `defer { escaped = s }` (ตัวแปร `escaped` ประกาศนอก `@arena`) ผ่าน `vex check` → UAF (`<invalid-utf8>`)
  2. `defer { stash(inout escaped, s) }` ผ่าน `vex check` → UAF (`<invalid-utf8>`)
  3. `defer { _ = dbg(s) }` บน `@arena(..., zero_on_free)` ผ่าน `vex check` → พิมพ์ค่าลับออก `stderr` (ละเมิด `INH-002`)
  4. `defer { f(inout x, inout x) }` และ `defer { f(inout s[0], inout s[0]) }` ผ่าน `vex check` โดยไม่ยิง `E0204`
  5. เมื่อฟังก์ชันมี `return` หลัง `move` ตัวแปรที่ `defer` อ่าน `E0208` ถูกรายงานซ้ำ 2 ครั้งที่ตำแหน่งเดียวกัน
- **สาเหตุ:**
  - `crates/vex-sema/src/ownership.rs:521-534` ตรวจ `Stmt::Defer` เฉพาะ `check_var_live` โดยไม่เคยเรียก `check_block`/`check_expr` จึงข้าม region escape, `zero_on_free` taint และ exclusivity ทั้งหมด
  - `check_func` เรียก `check_defer_reads_down_to(0)` ซ้ำแม้ `Stmt::Return` เรียกไปแล้ว
- **การแก้ไข:**
  - ให้ `Stmt::Defer` รัน `check_block(block, true)` / `check_expr(expr)` ภายใต้ `region_stack` ปัจจุบัน (ตรงตาม §5.1) พร้อม snapshot/restore เฉพาะ `MoveState` ของตัวแปรรอบนอกเพื่อไม่ให้ `move` ใน `defer` กระทบคำสั่งถัดไปใน body แต่คง propagated `escape_region`/`local_ref_origin`/`zero_on_free_tainted` และคง `defer_reads` สำหรับตรวจตอนจบ scope
  - ให้ `check_func` เรียก `check_defer_reads_down_to(0)` เฉพาะเมื่อ `!terminated` และเพิ่ม deduplication สำหรับ diagnostic ที่ซ้ำกันใน `vex-sema`
  - เพิ่ม fixtures `defer_arena_escape_assign.vex`, `defer_arena_escape_inout.vex`, `defer_dbg_zero_on_free.vex`, `defer_exclusivity_alias.vex` และ `move_let_param_noncopy.vex` (`D-017`)
