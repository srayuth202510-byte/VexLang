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

## BUG-007 — `t.eq` บน `enum` เปรียบเทียบเฉพาะ tag แล้วรายงานผ่านแบบ False-Green (`INH-001`)
- **อาการ:** `t.eq(Value.Int(1), Value.Int(2))` และ `t.eq(Value.Text("ก"), Value.Text("ข"))` ผ่านใน `vex test` ทั้งที่ payload ต่างกัน
- **สาเหตุ:** `crates/vex-ir/src/lower.rs` ในแขน `"eq"` สำหรับ `IrType::Enum(eid)` ปล่อยเฉพาะ `EnumTag(lhs) == EnumTag(rhs)` และไม่เคยเปรียบเทียบฟิลด์ payload ของ variant
- **การแก้ไข:**
  - เพิ่มคำสั่ง `IrInstKind::EnumFieldGet { val, enum_id, variant, field_idx }` พร้อม verifier ใน `crates/vex-ir/src/verify.rs` และ lowering ใน `crates/vex-backend-cranelift/src/lower.rs`
  - เพิ่ม `is_eq_comparable_type` ใน `crates/vex-sema/src/lib.rs` ปฏิเสธ enum ที่มีฟิลด์เทียบไม่ได้ (เช่น `struct`/slice/container) ด้วย `E0202`
  - เพิ่ม `lower_eq_values` ใน `crates/vex-ir/src/lower.rs` เทียบ tag ก่อนแล้วแตกกิ่งเทียบทุกฟิลด์ payload แบบ recursive (ไม่ `memcmp` byte ดิบเพื่อกัน padding และ pointer ของ `str`)

## BUG-008 — Region Escape, `zero_on_free` Taint และ Local-Ref Escape หลุดผ่าน `EnumVariant` / `PointerCast` (`P1`, `INH-002`)
- **อาการ:** คืนค่าจาก `@arena` หรือ `&local` ผ่าน `Value.Text(s)` หรือ `(*const u8)(p)` และเรียก `dbg(Value.Text(secret))` ภายใต้ `@arena(..., zero_on_free)` ผ่าน `vex check` โดยไม่ติด `E0209` / `E0221`
- **สาเหตุ:** ใน `crates/vex-sema/src/ownership.rs` ฟังก์ชัน `expr_escape_region`, `expr_zero_on_free_tainted` และ `expr_local_ref_origin` ตกลง `_ => None` / `_ => false` สำหรับ `ExprKind::EnumVariant`, `ExprKind::PointerCast` และ `ExprKind::GenericStructLit`
- **การแก้ไข:** เพิ่มแขน `EnumVariant`, `GenericStructLit` และ `PointerCast` ในทั้งสามฟังก์ชันให้ propagate region, taint และ `LocalRefOrigin` ครบทุกอาร์กิวเมนต์/ฟิลด์

## BUG-009 — `os.exit(...)` ใน `vex test` ปิด runner ด้วย exit 0 และไม่มี JSON (`INH-001`)
- **อาการ:** เทสต์ที่เรียก `os.exit(i32(0))` ทำให้ `vex test --format=json` จบด้วย exit 0, `stdout` ว่าง และข้ามเทสต์ที่เหลือทั้งหมด
- **สาเหตุ:** `vex_os_exit_jit` ใน `crates/vex-backend-cranelift/src/runtime.rs` เรียก `std::process::exit(code)` โดยตรงภายในกระบวนการ JIT test runner
- **การแก้ไข:**
  - เพิ่ม TLS flag `IN_TEST_RUNNER` ใน `runtime.rs` (เปิดใน `run_jit_test_fn_with_trace`, ปิดหลังจบและใน `run_jit_with_trace`)
  - เมื่อ `IN_TEST_RUNNER == true` ให้ `vex_os_exit_jit` บันทึก `Diagnostic` (`E0910`, `forbidden_os_exit_in_test`) ลง `LAST_PANIC` แทนการเรียก `process::exit`
  - ใน `crates/vex-backend-cranelift/src/lower.rs` (`StdOp::OsExit` โหมด JIT) ตรวจ `__vex_panicked()` แล้ว abort ด้วย `emit_zero_return()` พร้อมผูก `span` ที่แม่นยำ

## BUG-010 — Import จาก `target/`, hidden dir หรือ path escape เลี่ยงการตรวจ `--locked` (`D-054`)
- **อาการ:** แก้ไฟล์ `.vex` ที่ dependency import จาก `target/` แล้วผลรันเปลี่ยนได้ทั้งที่ `--locked` ยังผ่าน
- **สาเหตุ:** `crates/vex-cli/src/manifest.rs` (`collect_dep_files`) ข้าม `target/` และโฟลเดอร์ขึ้นต้นด้วย `.` ตอน hash `vex.lock` แต่ `crates/vex-cli/src/modules.rs` (`resolve_non_std_path`) ยังยอม resolve import เข้า `target/`, hidden dir, `..` และ symlink ที่หลุดนอก dependency root
- **การแก้ไข:** เพิ่ม `validate_import_path` (ปฏิเสธ absolute path, `..`, `.`, `target` และ segment ขึ้นต้นด้วย `.`) และ `verify_dep_containment` บน canonical path ทั้งใน `Loader::visit` และ `GraphCollector::visit` คืน `E0201` (`invalid_import`) แบบ fail-closed

## BUG-011 — `Vec` / `Map` / `SlotMap` เกิด Use-After-Free และ Double-Free ตอน `return` / move / reassign (`P1`)
- **อาการ:** โค้ดที่ `vex build` สร้างขึ้นเรียก `free` container ก่อนส่งค่ากลับใน `Stmt::Return` และผู้เรียกเรียก `free` พื้นที่เดิมซ้ำตอนออก scope รวมถึงกรณี move (`b := a`) และ reassign (`b = make_vec()`)
- **สาเหตุ:** `crates/vex-ir/src/lower.rs` ไม่ได้ตั้งค่า source slot ของ owned container เป็น null หลังย้ายความเป็นเจ้าของ, ไม่ได้ free ค่าเดิมก่อนเขียนทับใน `Assign`, และไม่ได้ลงทะเบียน `ParamMode::Move` container parameter ใน `cleanup_scopes`
- **การแก้ไข:**
  - เพิ่ม `emit_null_slot`, `is_owned_container`, `emit_container_free` และ `null_moved_owned_slot` (recursive ผ่าน `Ok`/`Err`, `StructLit`, `EnumVariant`)
  - เรียกใช้ใน `Stmt::Return` (ก่อน `emit_defers_down_to(0)`), `ShortVarDecl`, `VarDecl`, `Assign` (free handle เดิมเมื่อไม่ self-assign), และ `ParamMode::Move` พร้อมลงทะเบียน `ParamMode::Move` container param ใน `cleanup_scopes` และ free ทันทีเมื่อทิ้งลง `_`

## BUG-012 — AOT `io.read_line()` ตัดบรรทัดยาวกลางตัวอักษร UTF-8 และ JIT EOF ไม่สอดคล้อง (`D-022`)
- **อาการ:** บรรทัดภาษาไทยยาวเกิน 4095 ไบต์ในไบนารีจาก `vex build` ถูกตัดกลาง UTF-8 กลายเป็นข้อมูลเสีย, ไม่ตรวจความถูกต้องของ UTF-8 และ JIT `vex_io_read_line_jit` คืน `Ok("")` เมื่อเจอ EOF
- **สาเหตุ:** `__vex_io_read_line` ใน `crates/vex-backend-cranelift/src/object.rs` ใช้ fixed buffer `char buf[4096]` + `fgets` + `strlen` และ `__vex_text_is_valid_utf8` ยังยอมรับ overlong/surrogate ส่วน `runtime.rs` จับ `Ok(_)` แทนการแยก `Ok(0)`
- **การแก้ไข:** เขียน `__vex_io_read_line` ใหม่ด้วย growing heap buffer (`fgetc`/`realloc`), คืน `Err("eof")` เมื่อ EOF, และตรวจด้วย `__vex_text_is_valid_utf8` แบบ strict RFC 3629 พร้อมให้ `vex_io_read_line_jit` คืน `Err("eof")` เมื่อ `read_line()` คืน `Ok(0)`

## BUG-013 — โมดูลที่ถูก import เรียก symbol private ของไฟล์หลักได้โดยไม่ต้อง import กลับ (`D-018`)
- **อาการ:** ไฟล์ที่ถูก import เรียกฟังก์ชัน/ชนิด/enum หรือ `extern "C"` ที่ไม่ได้ประกาศเป็น `pub` ในไฟล์หลัก (`id = 0`) ได้ตรงๆ
- **สาเหตุ:** `crates/vex-sema/src/modules.rs` ใช้ prefix ว่าง `""` สำหรับไฟล์หลัก เมื่อโมดูลลูก (`unit.id > 0`) อ้างถึงชื่อที่ไม่พบในตัวเอง merger ปล่อยชื่อเดิมไว้จน `vex-sema` ไปจับคู่กับ symbol ของไฟล์หลัก
- **การแก้ไข:** เก็บ `externs` ใน `ModuleIndex` และบังคับ module-local scoping สำหรับ `unit.id > 0` ใน `resolve_type_name`, `resolve_struct_lit_name`, `rewrite_call_callee` และ `rewrite_expr` โดยคืน `E0201` สำหรับชื่อที่ไม่ประกาศในโมดูลตัวเอง (ยกเว้น local vars, generic params, primitives/built-ins, `own.externs` และ `std/*` ที่ import จริง)

## BUG-014 — `vex graph` รวมไฟล์ชื่อเดียวกันจากคนละโฟลเดอร์เป็นโหนดเดียว (`D-020`)
- **อาการ:** เมื่อมี `a/util.vex` และ `b/util.vex` ผลของ `vex graph` เหลือเพียงโหนด `util.vex` เดียวและรวมขอบ/ฟังก์ชันชนกัน
- **สาเหตุ:** `node_label` ใน `crates/vex-cli/src/modules.rs` ใช้เฉพาะ `file_name()` และ `seen_nodes` ใช้ชื่อสั้นเป็น key เช่นเดียวกับ `crates/vex-cli/src/graph.rs` ที่ dedup โหนดโดยไม่รวม `span.file`
- **การแก้ไข:** ส่ง `base_dir` (canonical) เข้า `collect_module_graph` เพื่อสร้าง label แบบ relative path (`a/util.vex`, `b/util.vex`), เปลี่ยน `GraphCollector::seen_nodes` เป็น key ด้วย `PathBuf` และเปลี่ยน `graph.rs::seen_nodes` เป็น `(kind, name, span.file)`

## BUG-015 — Use-After-Move ของ container ผ่าน `:=` / `var` / `=` / wrapper กลายเป็น NULL เงียบ (`P1`)
- **อาการ:** `v2 := v1; v1.push(99); v1.len()` ผ่าน `vex check` แล้ว `push` หายและ `len()` ได้ 0; `w := h.v` และการโอนพารามิเตอร์ `let`/`inout` ทำให้มีเจ้าของสองราย; `__vex_map_get(NULL, ...)` คืน `Err` โดยไม่เขียนข้อความ ผู้เรียกจึงอ่านขยะบน stack
- **สาเหตุ:** `vex-ir` null slot ต้นทางแล้ว แต่ `ownership.rs` ตั้ง `Moved` เฉพาะ `move x` ที่จุดเรียก
- **การแก้ไข:** `consume_owned` ใน `ownership.rs` คู่กับ `mark_moved` ใน `lower.rs` (`D-025`), ติดตามการโอนใน `defer` จนจบ scope, นับ receiver ของเมธอดเป็นการอ่านใน `defer`, และให้ `get` บน NULL เขียนข้อความ `Err` เสมอทั้ง JIT/AOT

## BUG-016 — Region/Taint หลุดผ่าน `collections.*_new`, `text.nfc` และ `t.must` (`P1`, `INH-002`)
- **อาการ:** คืน `text.nfc(arena_str(..))` ออกนอก `@arena` ผ่าน `vex check` แล้วไบนารีอ่านหน่วยความจำที่คืนไปแล้ว; `t.must(...)` และ `collections.vec_new(...)` ไม่สืบทอด region
- **สาเหตุ:** แขน `ExprKind::Field` ใน `expr_escape_region`/`expr_local_ref_origin` รู้จักเฉพาะ `Get`/`get`
- **การแก้ไข:** รวมการรู้จักโมดูล std ไว้ที่ `std_module_alias` และเพิ่มแขน `vec_new`/`map_new`/`nfc`/`must`

## BUG-017 — Container ใน `Result`/`struct`/`enum` ไม่ถูก free และ double-free เมื่อ `?` ซ้ำ (`P1`)
- **อาการ:** `a := vr?; b := vr?` จบด้วย `free(): invalid pointer` ทั้ง JIT และ AOT; container ใน aggregate, ค่าชั่วคราวที่ถูกทิ้ง และตัวแปรใน `unsafe { }`/`defer { }` leak
- **สาเหตุ:** `cleanup_scopes` ลงทะเบียนเฉพาะตัวแปรที่ชนิดเป็น container ตรงๆ
- **การแก้ไข:** `OwnedSlot` + `emit_drop_value` แบบ recursive พร้อม drop flag (`D-025`); ตรวจด้วยการวนจองภายใต้ `ulimit -v`

## BUG-018 — AOT `text.nfc` เป็น no-op และ grapheme ไม่ตรงกับ JIT (`D-022`, `D-054`)
- **สาเหตุ:** C shim มีตาราง/อัลกอริทึมย่อของตัวเองแยกจาก `text_runtime.rs`
- **การแก้ไข:** ให้ `text_runtime.rs` เป็นแหล่งความจริงเดียวและสร้าง `vex_text_tables.h` จากตารางชุดเดียวกัน; เทสต์เทียบ stdout ของ JIT กับ AOT ทุก byte index

## BUG-019 — AOT `os.args()` ว่างเสมอ และ `clock.now_ms()` คืน 0 เสมอ (`D-054`)
- **สาเหตุ:** เป็น stub ที่คืนค่าปลอมซึ่งดูเหมือนสำเร็จ
- **การแก้ไข:** `main` ย้ายไปอยู่ใน C shim เพื่อเก็บ argc/argv แล้วเรียก `__vex_entry`; ใช้ `clock_gettime`; อาร์กิวเมนต์ที่ไม่ใช่ UTF-8 หรืออ่านนาฬิกาไม่ได้จบด้วย `E0910`

## BUG-020 — AOT `Vec`/`Map` ไม่ตรวจการจองล้มเหลวและ overflow (`P1`)
- **การแก้ไข:** ทุกการจองของ `Vec`/`Map` ผ่าน `vex_xrealloc`/`vex_grow_cap` ที่จบด้วย `E0910: out of memory` (exit 1) แทนการคืน NULL

## BUG-021 — `collect_dep_files` เดินตาม directory symlink ที่วนหรือชี้ออกนอก dependency
- **อาการ:** loop เดียวถูกระบบปฏิบัติการตัดด้วย `ELOOP` แต่หลาย loop แตกแขนงแบบ exponential และ symlink ออกนอกรากทำให้สแกนไฟล์นอก dependency
- **การแก้ไข:** ติดตาม canonical path ของโฟลเดอร์แม่และคืน `E0003` ทันทีเมื่อวนหรือออกนอกราก

## BUG-022 — dependency แบบไฟล์เดียวโหลดไฟล์ที่ไม่ใช่ `.vex` ได้ (`P1`)
- **อาการ:** `calc = { path = "evil.txt" }` หรือ symlink `x.vex -> evil.txt` ถูกคอมไพล์เป็นโมดูล ตัวตรวจที่สแกนเฉพาะ `*.vex` จึงมองไม่เห็นโค้ดที่รันจริง
- **การแก้ไข:** `modules.rs` ตรวจนามสกุลของ canonical path ของทุกโมดูลที่ import และคืน `E0201` · path ออกนอกโปรเจกต์ (`../util`) ยังอนุญาตตาม `D-019`

## BUG-023 — literal ที่ส่งให้ฟังก์ชัน `std/*` กลายเป็น `i64` (`P1`)
- **อาการ:** `os.exit(3)` ผ่าน `vex check` แต่ `vex run`/`build` ล้มด้วย `E0401: Verifier errors` ต้องเขียน `os.exit(i32(3))`
- **สาเหตุ:** `lower_std_call` lower อาร์กิวเมนต์โดยไม่บอกชนิดที่คาดไว้ และ verifier ของ IR ไม่ตรวจชนิด/จำนวนอาร์กิวเมนต์ของ `StdCall` ข้อผิดพลาดจึงไปโผล่ใน Cranelift
- **การแก้ไข:** `StdOp::param_types` เป็นตารางเดียวที่ lowering และ verifier ใช้ร่วมกัน; ผิดชนิดหรือจำนวนเป็น `E0301`

## BUG-024 — `ensures` และตัวตรวจ `defer` ข้ามโค้ดที่ซ้อนลึก (`P1`, `D-018`, `D-054`)
- **อาการ:** ฟังก์ชันที่ผิด `ensures` จบด้วย exit 0 แทน `E0214` เมื่อ `return` อยู่ใน `else` หลัง `else if` สองชั้นขึ้นไป, ใน `x := unsafe { ... }` หรือเป็นฟังก์ชัน `void` ที่จบโดยไม่เขียน `return`; ใน `defer` การอ่านตัวแปรที่ย้ายไปแล้วหลุด `E0208` เมื่ออยู่ใน `else if` ชั้นลึก, `defer` ซ้อน หรือ init/post ของ `for`
- **สาเหตุ:** แต่ละ pass เขียนการเดิน AST เองแบบจำกัดชั้น และใช้ `_ =>` กลืนกรณีที่ลืม
- **การแก้ไข:** `ensures` ใช้ `rewrite_block` ตัวเดียวกับ rewrite อื่น; `collect_stmt_reads` เรียกซ้ำและระบุทุกคำสั่งโดยไม่มี `_ =>`

## BUG-025 — `ensures` อ่านตัวแปรผิดตัว และไม่ถูกตรวจเมื่อออกด้วย `?` (`P1`, `D-018`)
- **อาการ:** ประกาศตัวแปรชื่อซ้ำกับพารามิเตอร์ในบล็อกที่มี `return` แล้ว `ensures` ไปตรวจตัวแปรใหม่; `?` ที่คืน `Err` ข้าม `ensures` ทั้งที่ `return Err(...)` ถูกตรวจ
- **สาเหตุ:** เงื่อนไขถูกฝังที่จุด `return` แล้วค้นชื่อจาก scope ของจุดนั้น และการฝังมองเฉพาะ `Stmt::Return`
- **การแก้ไข:** `lower_contract`/`check_contract` เห็นเฉพาะ scope ของพารามิเตอร์ และถูกเรียกที่แขน `Err` ของ `?` ด้วย

## BUG-026 — `arena_str` ล้าง taint ของข้อมูลลับเมื่อคัดลอกลง `@arena` ธรรมดา (`P1`, `INH-002`)
- **อาการ:** ใน `@arena(.., zero_on_free)` ที่มี `@arena(..)` ซ้อนอยู่ `dbg(arena_str(secret))` พิมพ์ข้อมูลลับออกมาแทนที่จะเป็น `E0221`
- **สาเหตุ:** `expr_zero_on_free_tainted` ดูเฉพาะ flag ของ arena ปลายทางแล้วคืนค่าทันที ไม่ดูอาร์กิวเมนต์
- **การแก้ไข:** ติด taint เมื่อ arena ปลายทางเป็น `zero_on_free` **หรือ** อาร์กิวเมนต์มี taint อยู่แล้ว; `text.from_utf8` (`D-029`) ใช้กฎเดียวกัน

## BUG-027 — `dbg` ของทศนิยมใน AOT ปัดตัวเลขทิ้งและไม่ตรงกับ JIT (`D-054`)
- **อาการ:** `dbg(1234567.5)` แสดง `1.23457e+06` และ `dbg(0.1 + 0.2)` แสดง `0.3` ในไบนารีที่ build แต่ `vex run` แสดงค่าเต็ม; `NaN` แสดงเป็น `-nan`
- **สาเหตุ:** C shim ใช้ `%g` (6 หลัก) ส่วน JIT ใช้ `{}` ของ Rust และไม่มีเทสต์เทียบทศนิยมของสองฝั่ง
- **การแก้ไข:** ทั้งสองฝั่งใช้รูปแบบของ `D-031`; เทสต์เทียบกำลังของ 2 ทั้งช่วงและค่ากระจายทั่วไป

## BUG-028 — ค่าจาก `@arena` ชั้นในหลุดออกไปผ่านชื่ออื่นของหน่วยความจำชั้นนอก (`P1`, `D-016`)
- **อาการ:** `c := o` แล้ว `c[0] = arena_str(..)` ใน arena ชั้นในผ่าน `vex check` แต่หลังจบ arena `o[0]` อ่านหน่วยความจำที่คืนไปแล้ว; struct, pointer, ค่าคืนของฟังก์ชัน, `match`, `inout` และรอบถัดไปของลูปหลุดแบบเดียวกัน และ `dbg` ของชื่อเดิมพิมพ์ข้อมูลลับที่เขียนผ่านอีกชื่อได้
- **สาเหตุ:** ตัวตรวจเทียบอายุของค่ากับ scope ที่ประกาศตัวแปรที่ใช้เขียน ไม่ใช่อายุของหน่วยความจำที่ตัวแปรนั้นชี้ และตรวจ body ของลูปรอบเดียว
- **การแก้ไข:** ตัวแปรทุกตัวจำอายุที่ยืนที่สุดของหน่วยความจำที่เขียนถึงได้ผ่านมัน และส่งต่อเมื่อคัดลอก ตัดช่วง เก็บ หรือเรียกฟังก์ชัน; ลูปตรวจซ้ำเมื่อข้อมูลท้ายรอบทำให้ต้นรอบเปลี่ยน
- **ข้อจำกัด:** ยังตรวจทีละฟังก์ชัน `func put(b []str, s str) { b[0] = s }` ที่ผู้เรียกส่ง `b` ชั้นนอกกับ `s` ชั้นในถูกปิดด้วย `D-033`; ในทางกลับกัน ฟังก์ชันที่รับ slice ชั้นนอกถือว่าอาจคืนหรือเก็บมันไว้ จึงอาจปฏิเสธโค้ดที่ปลอดภัยบางแบบ

## BUG-029 — `[][]str` ที่เก็บของหลายอายุปนกันถูกปฏิเสธ และเขียนผ่าน `&x` หลุดการตรวจ (`P1`)
- **อาการ:** `n[0] = outer` แล้ว `n[1] = inner` เป็น `E0209` ทั้งที่ปลอดภัย; กลับกัน `p := &t` แล้ว `*p = arena_str(..)` ใน `unsafe` ตามด้วย `outer[0] = t` ผ่านการตรวจและอ่านหน่วยความจำที่คืนไปแล้ว
- **สาเหตุ:** `BUG-028` จำอายุค่าเดียวต่อตัวแปร จึงแยกตัว `n` ออกจากสิ่งที่อยู่ใน `n` ไม่ได้ และการเขียนผ่าน pointer ไม่ปรับข้อมูลของตัวแปรที่มันชี้
- **การแก้ไข:** อายุอยู่กับที่มาแต่ละรายการใน `provenance.rs` แยกทีละชั้น และ `&x` เป็นที่มาแบบหนึ่ง การเขียนผ่านมันจึงปรับ `x` ด้วย

## BUG-030 — `?` พา error ที่อยู่ใน `@arena` ออกจากฟังก์ชันหลัง arena ถูกคืนแล้ว (`P1`)
- **อาการ:** `x := fail(arena_str("..."))?` ใน `@arena` ผ่านการตรวจ ผู้เรียกที่พิมพ์ error ได้ข้อมูลขยะทั้ง JIT และ AOT แต่ `return fail(..)` เป็น `E0209`
- **สาเหตุ:** `ownership.rs` ตรวจเฉพาะค่า `Ok` ที่ได้จาก `?` ไม่ได้ตรวจ `Err` ที่ถูกคืนออกไป และ `D-029` บันทึกพฤติกรรมนี้ไว้เป็นข้อยกเว้น
- **การแก้ไข:** `?` และแขนง `Err` ของ `match` ใช้ `error_payload_refs` ตัวเดียวกันตาม `D-036`

## BUG-031 — ค่าท้าย `unsafe { }` ที่เป็นตัวแปรในบล็อกหลุดการตรวจอายุและข้อมูลลับ (`P1`, `INH-002`)
- **อาการ:** `out = unsafe {` `t := s` แล้วลงท้ายด้วย `t` `}` เมื่อ `s` อยู่ใน `@arena` ชั้นใน ผ่านการตรวจและอ่านหน่วยความจำที่คืนไปแล้ว แต่ `unsafe { s }` เป็น `E0209`
- **สาเหตุ:** checker คำนวณอายุของบล็อกหลังตัวแปรในบล็อกออกจาก scope จึงหา `t` ไม่พบและถือว่าไม่มีอายุ
- **การแก้ไข:** จดที่มาและ taint ของค่าท้ายบล็อกไว้ก่อนบล็อกจบ (`block_values`) และชื่อที่หาไม่พบถือว่าหลุดเสมอ

## BUG-032 — `vex check` ช้าผิดปกติเมื่อฟังก์ชันเดียวเรียก `inout` หลายครั้ง
- **อาการ:** เรียก `x = join(inout b, x, arena_str(..))` ต่อกัน 150 ครั้งใช้เวลาตรวจราว 1 วินาที และ 600 ครั้งเกิน 20 วินาที
- **สาเหตุ:** `arena_str` ทุกจุดถูกจำเป็นที่มาคนละชิ้น และทุกครั้งที่เขียนจะคัดลอกค่าที่เก็บซ้ำต่อที่มาของทุกตัวแปร
- **การแก้ไข:** `str` เก็บอะไรลงไปไม่ได้ จึงใช้ที่มาร่วมกันต่อหนึ่งอายุ และ `store_sources` หาความลึกที่ต้องเพิ่มก่อนแล้วคัดลอกครั้งเดียวต่อความลึก

## BUG-033 — `vex run` กับ `vex build` ให้ผลไม่ตรงกัน 15 จุด (แก้แล้วทั้งหมด, `D-039`)
- **อาการ:** พบจาก `runtime_parity_acceptance.rs` ซึ่งจดจุดที่ยังไม่แก้ไว้ใน `KNOWN_DIFFERENCES` (ตอนนี้ว่าง)
  1. **(แก้แล้ว)** `collections.vec_new` และ `map_new` ที่ขนาดใหญ่เกินจองได้: `run` ล้มด้วย panic ภายในของ Rust ส่วน `build` จบด้วย `E0910` (`P1`)
  2. **(แก้แล้ว)** `io.read_line` บรรทัดสุดท้ายที่จบด้วย `\r` โดยไม่มี `\n`: `run` ไม่ตัด `\r`; ตอนนี้ตัดทั้งคู่
  3. **(แก้แล้ว)** `io.read_line` ที่ไม่ใช่ UTF-8 และ `os.getenv` ที่ไม่พบตัวแปร: ข้อความ error คนละแบบ; ตอนนี้เป็น `invalid utf-8` และ `env var not set`
  4. **(แก้แล้ว)** `os.args()`: `run` ได้อาร์กิวเมนต์ของคำสั่ง `vex` เอง; ตอนนี้ได้ไฟล์ `.vex` ตามด้วยสิ่งที่อยู่หลัง `--` เทสต์คือ `program_arguments_match`
  5. **(แก้แล้ว)** handle ของ `SlotMap` ที่ช่องถูกใช้ซ้ำแล้ว: `run` บอกที่ลบเป็น `<unknown>` ส่วน `build` บอก `:0:0`; ตอนนี้เป็น `<unknown>` ทั้งคู่ กรณีเทียบคือ `slotmap_reused`
  6. **(แก้แล้ว)** `text.utf8_grapheme_count`/`grapheme_next`: `run` ข้ามตัวที่ตามหลัง `\r` ที่ไม่มี `\n` จึงนับ `"\rกำ"` เป็น 1 ส่วน `build` นับเป็น 2; พบตอนเทียบโค้ด Rust เดิมกับ Zig และหายไปเมื่อใช้ Zig ชุดเดียว เทสต์คือ `lone_cr_does_not_swallow_the_next_letter`
  7. **(แก้แล้ว)** `dbg` ของข้อความที่มี NUL: `build` ตัดตั้งแต่ NUL เพราะใช้ `%.*s` ส่วน `run` พิมพ์ครบ; หายไปเมื่อใช้ Zig ชุดเดียว กรณีเทียบคือ `print_nul`
  8. **(แก้แล้ว)** handle ของ `SlotMap` ที่เกินขอบเขต: `build` ไม่มีข้อความไทย; กรณีเทียบคือ `slotmap_foreign_handle_thai`
  9. **(แก้แล้ว)** `Vec.push` และ `Map.insert` ที่ขยายไม่ได้: `run` ล้มด้วย abort ของ Rust ส่วน `build` จบโดยไม่บอกตำแหน่ง; ตอนนี้คืนสถานะให้โค้ดที่คอมไพล์รายงาน `E0910` เทสต์คือ `growing_past_memory_reports_where_it_failed`
  10. **(แก้แล้ว)** JSON ของ `VEX_TRACE_ARENA=1`: `build` ไม่ escape ชื่อไฟล์ที่มี `"` หรือ `\` จึงได้ JSON เสีย; กรณีเทียบอยู่ใน `ARENA` ที่ชื่อมีเครื่องหมายคำพูด
  11. **(แก้แล้ว)** `os.getenv` ที่ค่าไม่ใช่ UTF-8: `build` คืนเป็น `str` ที่ผิดรูปแบบ (`P1`) ส่วน `run` บอกว่าไม่พบตัวแปร; ตอนนี้เป็น `Err("invalid utf-8")` เทสต์คือ `invalid_utf8_from_the_system_is_rejected`
  12. **(แก้แล้ว)** `os.getenv` ที่ชื่อมี NUL: `build` อ่านชื่อถึงแค่ NUL จึงได้ค่าของตัวแปรอื่น; กรณีเทียบคือ `getenv_odd_names`
  13. **(แก้แล้ว)** `io.println` สลับลำดับกับ `puts`/`printf` ที่เรียกผ่าน `extern "C"` เมื่อ stdout ไม่ใช่จอ: เดิมเป็นเฉพาะ `run` และ `build` เป็นด้วยตั้งแต่ย้ายการพิมพ์ไป Zig เพราะเลิกใช้ buffer ของ C; ตอนนี้ `fflush` ก่อนพิมพ์ เทสต์คือ `printing_keeps_order_with_c_functions`
- **สาเหตุ:** runtime สองชุดเขียนแยกกัน
- **การแก้ไขข้อ 1:** `vec_new`/`map_new` ของทั้งสอง runtime คืน null เมื่อจองไม่ได้ แล้วโค้ดที่คอมไพล์รายงาน `E0910` พร้อมตำแหน่ง เหมือน `slotmap_new`; เทสต์คือ `huge_capacity_reports_where_it_failed`
- **การแก้ไขข้ออื่น:** ใช้ `rt/vexrt.zig` ชุดเดียว และ `runtime_parity_acceptance.rs` กันไม่ให้เพี้ยนอีก

## BUG-034 — `Map` ช้าลงเป็นกำลังสองของจำนวน key
- **อาการ:** ใส่และค้น `Map[i64, i64]` 40,000 key ใช้ 4.5 วินาที และ 1 ล้าน key ไม่จบใน 60 วินาที พบตอนลองเขียน Two Sum
- **สาเหตุ:** `insert` และ `get` ไล่เทียบ key ทีละตัว ตั้งแต่ runtime ภาษา Rust และ C ชุดเดิม
- **การแก้ไข:** `Map` ใน `rt/vexrt.zig` มีตารางแฮช (Wyhash, open addressing) ชี้ไปยังรายการที่เก็บค่าและ key ติดกัน (key แบบ `str` เก็บตัวชี้กับแฮช) ผลที่โปรแกรมเห็นไม่เปลี่ยน เทสต์คือ `big_maps_find_every_key_quickly` และ `maps_keep_keys_and_values_of_every_size`

## BUG-035 — ค่าติดลบฝั่งซ้ายไม่รับชนิดจากฝั่งขวา
- **อาการ:** `-1 ^ a` เมื่อ `a` เป็น `i8` ได้ `E0202` ทั้งที่ `1 ^ a` และ `a ^ -1` ผ่าน เป็นกับทุกตัวดำเนินการรวมถึงการเปรียบเทียบ และกับ `f32` (`-1.5 * f`) พบตอนร่าง `D-042`
- **สาเหตุ:** `is_untyped_literal` นับเฉพาะตัวเลขเปล่า `-1` จึงกลายเป็น `i64` ก่อนดูฝั่งขวา
- **การแก้ไข:** นับ `-` และ `~` ที่ครอบตัวเลขด้วย ฟังก์ชันนี้มีทั้งใน `vex-sema` และ `vex-ir` ต้องแก้ให้ตรงกันเสมอ เทสต์คือ `negative_literals_take_the_type_of_the_other_side`

## BUG-036 — ตัวแม่แก้หรือคืนค่าที่ `spawn` ยังยืมอยู่ได้
- **อาการ:** `spawn sum(v)` แล้ว `v.push(x)` ผ่าน `vex check` แต่ล้มด้วย segfault; `var u` ในลูปหรือ `if` ข้างใน `@scope` ที่ `spawn` ยืมไป ถูกคืนตอนจบบล็อก task จึงอ่านได้ค่าขยะโดยโปรแกรมไม่ล้ม พบตอนร่าง `D-044`
- **สาเหตุ:** ตัวตรวจข้าม `spawn` นับเฉพาะ `=` และ `inout`/`move` ในอาร์กิวเมนต์เป็นการเขียน ไม่นับเมธอดที่แก้ container, การย้าย, การเขียนในอาร์กิวเมนต์ของ `spawn`, รอบถัดไปของลูป, `defer` ของบล็อกข้างใน และการคืนตอนจบบล็อก
- **การแก้ไข:** การเขียนของตัวแม่ทุกแบบผ่าน `check_parent_write` และ `spawn` ตรวจอายุของที่ยืมใน `check_spawn_outlives`; เมธอดใหม่ที่แก้ container ต้องเพิ่มในรายชื่อที่ `check_call` เทสต์คือ `spawn_borrow_acceptance.rs`

## BUG-037 — `spawn` แก้ข้อมูลเดียวกันพร้อมกันได้เมื่อชื่อต่างกันหรือไม่มี `inout`
- **อาการ:** สอง task บวก `xs[0]` ฝั่งละ 3,000,000 ครั้ง ได้ราว 2.8–3.1 ล้าน และเปลี่ยนทุกครั้งที่รัน โดย `vex check` ผ่าน; ในทางกลับกัน `var n = arena_alloc(1)` แล้ว `n[0] = i` ก่อน `spawn` ในลูปถูกปฏิเสธทั้งที่จองใหม่ทุกรอบ
- **สาเหตุ:** ตัวตรวจข้าม `spawn` เทียบชื่อตัวแปรกับโหมดพารามิเตอร์ ไม่ใช่หน่วยความจำ (`D-045`); ส่วนกฎรอบถัดไปของ `BUG-036` ไม่ได้ดูว่าตัวแปรประกาศอยู่ในลูป
- **การแก้ไข:** `ownership/races.rs` เทียบที่มา (`Sources`) และสรุปการเขียนของแต่ละฟังก์ชัน; การเข้าถึงหน่วยความจำแบบใหม่ใน `check_expr` หรือ `check_call` ต้องเรียก `touch_*` ด้วย เทสต์คือ `memory_race_acceptance.rs`

## BUG-038 — `vex check` ค้างเมื่อลูปสลับค่าระหว่าง struct กับ slice ซ้อน
- **อาการ:** ลูปที่ทำ `t = Two { xs: rows[1], ys: t.ys }` แล้วเก็บ `t.xs` ลง `rows` ผ่านฟังก์ชัน ใช้เวลาตรวจ 11 วินาทีแบบ release และเกิน 40 วินาทีหลัง `D-045`
- **สาเหตุ:** `Source` จำเส้นทางเต็มแม้ไม่รู้ตำแหน่งแน่ (`vague`) จำนวนรายการจึงคูณกันทุกชั้น และ `D-045` เพิ่มตำแหน่งใน struct (`held`) เป็นตัวคูณอีกตัว
- **การแก้ไข:** `Source::compact` ตัดเส้นทางที่ไม่บอกอะไรแล้ว; ฟิลด์ใหม่ใน `Source` ต้องมีค่าได้จำกัดและตัดทิ้งเมื่อหมดความหมาย

## BUG-039 — โปรแกรมสุ่มที่ซับซ้อนผิดปกติยังตรวจช้าเกิน 3 วินาทีใน dev build
- **อาการ:** โปรแกรมที่สลับ struct กับ slice ในหลายฟังก์ชัน/ลูป พร้อม `spawn` และ `Channel` ราว 0.4% ใช้เวลา 8 ถึง 30+ วินาที (เช่น `fn0..fn7` แต่ละตัวยาวร้อยบรรทัด) ทั้งที่ `BUG-038` แก้แล้ว
- **สาเหตุ:** แม้ตัดเส้นทางของ `vague` แล้ว จำนวน `Source` ต่อรากเดียวกันยังโตเป็นหลายร้อยรายการเมื่อรวมผ่าน `absorb` ในลูป fixpoint และทุกการเปรียบเทียบ/คัดลอกใช้ `BTreeSet<Source>` ที่มี `String` กับ `Vec<Step>` ยาวๆ
- **การแก้ไข:** `Sources` เก็บเป็น `Vec<Source>` ที่เรียงและไม่ซ้ำ (ลดค่าใช้จ่าย `BTreeSet` ใน dev build) และ `Sources::compact_set` จำกัดที่มาต่อรากเดียวกัน (แยกตาม `absent`, `skip` และ `reach`) ด้วยสรุป `vague` ที่ติดสถานะ `summary` ถาวรและขอบเขตหน่วยความจำกว้างสุด จึง monotone ในลูป fixpoint; ตัวเลือกที่ยุบข้าม `skip` หรือลด `MAX_VAGUE_STEPS`/`MAX_PER_ROOT` เกินไปทำให้ diagnostic หายหรือเพิ่ม จึงไม่ใช้; เทสต์คือ `bug039_acceptance.rs` (ตรวจเวลาและจำนวน diagnostic `E0204`/`E0208`/`E0209` ตรงกับก่อนแก้)
- **ข้อควรระวัง:** รุ่นแรกของการยุบทำให้ error หายสองทาง (1) ข้อความจากทุก `@arena` ใช้ราก `#` ร่วมกัน การยุบเหลืออายุเดียวจึงปล่อย `E0209`; (2) สรุปไม่มีเส้นทาง `levels_to` จึงนับชั้นลึกเกินจริงและปล่อย `E0204`; การยุบที่มาต้องเทียบกับคอมไพเลอร์ก่อนยุบด้วยโปรแกรมสุ่มว่าไม่มี error ใดหาย

## BUG-040 — data race หลุดเมื่อตัวแปรได้ค่าคนละก้อนในแต่ละแขน
- **อาการ:** `match ch.recv()` ที่แขน `Ok(p)` เก็บค่าไว้ใน `b` นอก `match` แล้วส่งต่อ ใช้ `b` หลังจบ `match` ผ่านการตรวจทั้งที่ควรเป็น `E0204`; `if/else` และ `spawn` หลุดแบบเดียวกัน รวมถึง task ที่ใช้ก้อนเดิมของ `b` เมื่อ `if`, `match` หรือลูปเปลี่ยน `b` แค่บางเส้นทาง
- **สาเหตุ:** `forget_unreachable` ลืมการเข้าถึงเมื่อไม่มีตัวแปรใดถึงก้อนนั้น แต่ดูแค่สถานะของแขนที่กำลังตรวจ ไม่เห็นแขนที่ตรวจเสร็จแล้วและเส้นทางที่ข้ามบล็อกไป
- **การแก้ไข:** `other_paths` เก็บสถานะของทุกเส้นทางที่จะมารวมกัน และ `forget_unreachable` นับด้วย; โค้ดใหม่ที่พัก `self.scopes` ไว้ระหว่างตรวจบล็อกอื่นต้องใส่ไว้ที่นี่ เทสต์คือ `bug040_acceptance.rs`

## BUG-041 — ผู้ส่งค้างทั้งที่ `Channel` ว่าง เมื่อผู้ส่งอีกตัวถูกยกเลิกพร้อมกัน
- **อาการ:** ผู้ส่งสองตัวจากคนละ `@scope` รอ channel ที่เต็ม เมื่อมีการรับหนึ่งครั้งพร้อมกับ `@scope` หนึ่งถูกยกเลิก ผู้ส่งอีกตัวหลับต่อจนกว่าจะมีการรับครั้งถัดไปหรือปิด channel; เทสต์ที่เล็งจังหวะนี้เกิด 33 จาก 20,000 ครั้ง
- **สาเหตุ:** การรับปลุกผู้ส่งแค่ตัวเดียว ถ้าตัวนั้นถูกยกเลิกแล้วจะคืน `cancelled` โดยไม่ใช้ช่องที่ว่าง การปลุกจึงหายไป; `recv` ไม่เป็น เพราะตรวจว่ามีค่าก่อนตรวจการยกเลิก
- **การแก้ไข:** ผู้ส่งที่ถูกยกเลิกปลุกผู้ส่งตัวถัดไปเมื่อยังมีช่องว่าง; โค้ดที่ออกจากการรอโดยไม่ใช้สิ่งที่ถูกปลุกมาให้ต้องส่งการปลุกต่อเสมอ เทสต์คือ `a cancelled sender passes its wakeup on` ใน `rt/vexrt.zig`

## BUG-042 — `Task` ที่เก็บในฟิลด์หรือเปลี่ยนค่าในแขนหลุดการตรวจ และ `join` ซ้ำได้ (`D-041`)
- **อาการ:** `j.t.join()` สองครั้งทำให้ free ผลลัพธ์สองครั้งจนโปรแกรมล่ม; ข้อความใน `@arena` หลุดออกนอกบล็อกโดยไม่มี `E0209` และ `dbg` พิมพ์ข้อมูลของ `zero_on_free` โดยไม่มี `E0221` เมื่อ `Task` อยู่ในฟิลด์ เป็นพารามิเตอร์ หรือถูกกำหนดใน `else`
- **สาเหตุ:** ที่มาของผลลัพธ์จำไว้เฉพาะตัวแปร `Task` ตรง ๆ ถ้าไม่พบก็ถือว่าไม่ชี้อะไรเลย (fail-open), การรวมแขนไม่รวมข้อมูลนี้ และ `join` ทำเครื่องหมาย `Moved` เฉพาะตัวแปร
- **การแก้ไข:** เมื่อไม่รู้ที่มาให้ใช้อายุของ `Task` เอง, `absorb_task_meta` รวมทุกเส้นทาง และ `join` ใช้ `consume_owned` เหมือนการโอนอื่น; ข้อมูลใหม่ใน `OwnVar` ต้องรวมใน `join_snapshots` กับ `absorb_flow_facts` และค่าเริ่มต้นเมื่อไม่รู้ต้องเข้มกว่าเสมอ เทสต์คือ `review_fixes_acceptance.rs`

## BUG-043 — `defer` อ่านค่าที่ `move` ไปแล้วเมื่อออกลูปด้วย `break` หรือ `continue`
- **อาการ:** `defer io.println(v.len())` ตามด้วย `eat(move v)` แล้ว `break` ผ่านการตรวจ ทั้งที่จบบล็อกปกติได้ `E0208`
- **สาเหตุ:** ทางออกสองแบบนี้นำผล `move` ใน `defer` มาใช้ แต่ไม่ตรวจสิ่งที่ `defer` อ่าน
- **การแก้ไข:** `leave_loop_scopes` ทำทั้งสองอย่าง; ทางออกใหม่ของ scope ต้องเรียก `check_defer_reads_down_to` ด้วย

## BUG-044 — data race หลุดเมื่อส่ง `&a[0]` ให้ C เขียน
- **อาการ:** เรียกฟังก์ชัน C ที่รับ `*mut T` ขณะ task อ่านหน่วยความจำเดียวกันได้โดยไม่มี `E0204`
- **สาเหตุ:** ชนิดของ `&x` ที่ Stage 2 อนุมานซ้ำเป็น `*const` เสมอ จึงนับเป็นการอ่าน
- **การแก้ไข:** ยึดชนิดที่ `extern "C"` ประกาศ ส่วนอาร์กิวเมนต์ของ `...` ที่เป็นตัวชี้และไม่ใช่ `s.ptr` นับเป็นการเขียน

## BUG-045 — เก็บผลของ `is_cancelled()` แล้ว `--release` build ไม่ผ่าน
- **อาการ:** `b := tok.is_cancelled()` ได้ `E0402` จาก `clang` แต่ dev build ปกติ
- **สาเหตุ:** LLVM backend คืน `i1` ทั้งที่ `bool` ทุกตัวเป็น `i8`; เทสต์เดิมใช้ใน `if` โดยตรงเท่านั้น
- **การแก้ไข:** คืน `i8` ตรงจาก runtime

## BUG-046 — `--trace` ใช้กับโปรแกรมที่อ่านค่าใน enum ไม่ได้
- **อาการ:** ได้ `E0301` ว่า enum id เกินขอบเขตทุกครั้ง
- **สาเหตุ:** `instrument_trace` ตรวจ IR รอบแรกโดยไม่ส่งตาราง enum และตัวตรวจข้าม `EnumInit`/`EnumTag` เมื่อตารางว่าง จึงซ่อนความผิดไว้
- **การแก้ไข:** ตรวจพร้อมตารางจริงรอบเดียว และเลิกข้ามเมื่อตารางว่าง

## BUG-047 — `==` ของ struct ที่ค่าเท่ากันได้ `false` (`P1`)
- **อาการ:** `P { k: 1 } == P { k: 1 }` คอมไพล์ผ่านแล้วได้ `false`; enum, slice และ container เป็นแบบเดียวกัน
- **สาเหตุ:** sema ตรวจแค่ว่าสองข้างเป็นชนิดเดียวกัน แต่ backend เก็บชนิดเหล่านี้เป็นที่อยู่จึงเทียบที่อยู่
- **การแก้ไข:** ชนิดที่เทียบไม่ได้เป็น `E0202`; ชนิดใหม่ต้องเพิ่มใน `supports_equality` ก่อนจึงใช้ `==` ได้

## BUG-048 — `vex test` และ `vex graph` เดินตาม symlink ออกนอกโปรเจกต์หรือวนซ้ำ
- **อาการ:** รันเทสต์นอกโฟลเดอร์ที่สั่ง และลิงก์ที่วนกลับทำให้เทสต์ 2 ตัวถูกนับเป็น 81
- **สาเหตุ:** ค้นไฟล์ด้วย `is_dir()` ซึ่งตามลิงก์ (`BUG-021` แก้เฉพาะ dependency)
- **การแก้ไข:** ข้าม symlink ที่พบระหว่างค้น ไฟล์ในโปรเจกต์ยังพบจากที่อยู่จริง

## BUG-049 — `join` คืนค่าขยะเมื่อสองงาน panic พร้อมกัน
- **อาการ:** โปรแกรมทำงานต่อด้วยผลลัพธ์ที่ไม่มีใครเขียน พบ 8 จาก 60,000 รอบ
- **สาเหตุ:** งานที่ panic ทีหลังจบก่อนที่งานแรกคัดลอกรายงานเสร็จ `__vex_task_join` เห็นว่ายังไม่มีรายงานจึงกลับไปหาผู้เรียก
- **การแก้ไข:** รอทุกงานใน `finishScope` ก่อนรายงานเสมอ เทสต์คือ `join waits for the report of a panic in another task` ใน `rt/vexrt.zig`

## BUG-050 — จำนวนเต็มเล็กที่ติดลบเพี้ยนเมื่อส่งเข้า `printf`
- **อาการ:** `i8(-1)` พิมพ์เป็น `255` ใน `--release`; dev พิมพ์ถูกโดยบังเอิญเพราะไม่ได้ขยายขนาดเลย
- **สาเหตุ:** LLVM backend ใช้ `zext` กับทุกชนิด เพราะชนิดใน LLVM ไม่บอกเครื่องหมาย ส่วน Cranelift ขยายแค่ `f32`
- **การแก้ไข:** ทั้งสอง backend ขยายเป็น `i32` ตามเครื่องหมายของชนิดใน IR (`IrFunction::is_signed_value`)

## BUG-051 — โค้ดที่ซ้อนลึกทำให้ compiler ล่ม
- **อาการ:** วงเล็บราว 530 ชั้นหรือ `a + b + …` ราว 500 ตัวได้ stack overflow แทน error ทั้งใน `build`, `fmt`, `inspect` และ `graph`
- **สาเหตุ:** ทุกขั้นเดิน AST แบบเรียกตัวเองโดยไม่มีเพดาน บน stack 8 MB ของ main thread
- **การแก้ไข:** parser นับชั้นและคืน `E0151 nesting_too_deep` เมื่อซ้อนเกิน 256 หรือสูงเกิน 1000 และ CLI คอมไพล์บน stack ขนาด `vex_parser::STACK_SIZE`; ไวยากรณ์ใหม่ที่ซ้อนได้ต้องผ่าน `nested` หรือ `grow`

## BUG-052 — generic ที่สร้างชนิดใหม่จากตัวเองทำให้ compiler ค้างหรือล่ม
- **อาการ:** `type A[T] struct { x A[Result[T, i32]] }` ล่ม และ `func f[T](x T) { f(Box[T] { v: x }) }` ไม่จบ
- **สาเหตุ:** ตัวกันการวนซ้ำเทียบชื่อชนิดที่เหมือนกันเท่านั้น แต่กรณีนี้ได้ชื่อใหม่ทุกรอบ
- **การแก้ไข:** ชนิดที่ประกอบจาก generic เกิน 100 ชิ้นเป็น `E0202 recursive_generic_instantiation`

## BUG-053 — โมดูลที่ถูก `use` เรียก `chan_new` ไม่ได้
- **อาการ:** `E0201` ว่าไม่มีฟังก์ชันนี้ในโมดูล ทั้งที่ไฟล์หลักใช้ได้
- **สาเหตุ:** รายชื่อ built-in ใน `modules.rs` ไม่ได้เพิ่มตามตอนทำ concurrency
- **การแก้ไข:** เพิ่ม `chan_new`, `Channel`, `Task` และ `CancelToken`; built-in ใหม่ต้องมีเทสต์จากโมดูลที่ถูก `use`

## BUG-054 — `vex fmt` เปลี่ยน `*p = x` เป็น `* p = x`
- **อาการ:** เกิดเมื่อคำสั่งก่อนหน้าจบด้วยชื่อหรือค่า
- **สาเหตุ:** ตัวจัดรูปแบบดูแค่ token ก่อนหน้า จึงเห็นเป็นการคูณข้ามบรรทัด
- **การแก้ไข:** นอก `()` และ `[]` ตัวดำเนินการต้นบรรทัดเป็นตัวนำหน้า ตามกฎแทรก `;` ของ lexer

## BUG-055 — ไฟล์ symlink ใน dependency ชี้ออกนอกโฟลเดอร์ได้
- **อาการ:** เนื้อหาไฟล์นอก dependency ถูกนับใน `vex.lock`
- **สาเหตุ:** `collect_dep_files` คืนค่าสำหรับไฟล์ก่อนถึงการตรวจราก (`BUG-021` แก้เฉพาะโฟลเดอร์)
- **การแก้ไข:** ตรวจที่อยู่จริงของไฟล์ตอนคำนวณ hash แล้วคืน `E0201` (โฟลเดอร์ยังเป็น `E0003`) ลิงก์ที่ชี้ภายใน dependency ยังใช้ได้

## BUG-056 — `vex check`, `inspect` และ `graph` เขียน `vex.lock`
- **อาการ:** คำสั่งที่แค่ถามข้อมูลสร้างหรือแก้ไฟล์ในโปรเจกต์
- **สาเหตุ:** ทุกคำสั่งใช้ `sync_or_verify_lock` ร่วมกัน
- **การแก้ไข:** สามคำสั่งนี้ตรวจ dependency แต่ไม่เขียน; `build`, `run` และ `test` ยังเขียนเหมือนเดิม และ `--locked` ไม่เปลี่ยน

## BUG-057 — `--release` ช้าผิดปกติเมื่อฟังก์ชันเดียวเรียกฟังก์ชันเล็กหลายครั้ง
- **อาการ:** เรียก 400 ครั้งใช้ 13.7 วินาที และเวลาโตราว 9 เท่าเมื่อจำนวนเพิ่มเท่าตัว
- **สาเหตุ:** ตัวพิสูจน์ขอบเขต (`bounds.rs`) จำทุกคู่ของตัวแปรที่เท่ากัน การแทนฟังก์ชันเล็กเพิ่มตัวแปรชั่วคราวที่เท่ากันเป็นทอด จำนวนคู่จึงเป็นกำลังสองและถูกคัดลอกทุก block
- **การแก้ไข:** จำเฉพาะตัวแปร `usize` และทิ้งตัวแปรที่ไม่มีใครอ่านต่อเมื่อออกจาก block; ข้อมูลใหม่ใน `Facts` ต้องถูกตัดแบบเดียวกัน

## BUG-058 — `--release` ช้าเป็นกำลังสองตามจำนวน `if` ในฟังก์ชันเดียว
- **อาการ:** `if` สั้น 800 / 1600 / 3200 ตัวเรียงกันใช้เวลา build 1.2 / 4.4 / 18.7 วินาที
- **สาเหตุ:** `if_convert` แปลงได้ทีละหนึ่ง `if` แล้วอ่านทั้งฟังก์ชันใหม่หลายเที่ยว (`register_slots`, การใช้ค่านอกแขน, `compact_blocks`) ก่อนหาตัวถัดไป
- **การแก้ไข:** เก็บจำนวนการใช้ต่อค่าและต่อตัวแปรไว้ใน `Facts` ปรับเฉพาะส่วนที่เปลี่ยน และแปลงทุกตัวที่พบในการเดินผ่านเที่ยวเดียว เหลือ 0.3 / 0.8 / 2.9 วินาที โดยไบนารีเหมือนเดิมทุก byte
- **ทดสอบ:** `many_short_ifs_build_quickly_in_release`

## BUG-059 — `--release` ช้าเมื่อมีตัวแปร `usize` ที่เท่ากันจำนวนมากใน block เดียว
- **อาการ:** คัดลอกตัวแปร `usize` ต่อกัน 800 คู่ใช้ 8.2 วินาที ตัวแปรเท่ากัน 800 ตัวที่ยังใช้อยู่พร้อมกันใช้เกิน 15 วินาที
- **สาเหตุ:** `BUG-057` ทิ้งตัวแปรที่เลิกใช้แล้วเฉพาะตอนออกจาก block ภายใน block เดียวคู่ที่เท่ากันจึงยังเพิ่มเป็นกำลังสอง
- **การแก้ไข:** `Ends` หาจุดที่แต่ละตัวแปรถูกใช้ครั้งสุดท้าย แล้ว `Facts::forget` ส่งต่อสิ่งที่รู้ผ่านตัวแปรนั้นก่อนทิ้ง และ `MAX_ORDER_PAIRS` จำกัดจำนวนคู่เมื่อตัวแปรยังใช้อยู่จริง
- **ทดสอบ:** `many_equal_usize_variables_build_quickly_in_release`, `keeps_what_was_learned_through_dead_variables`, `reused_variable_does_not_keep_old_facts`
- **ระวัง:** จุดทิ้งต้องไม่เลย `Store` ถัดไปของตัวแปรเดียวกัน ไม่เช่นนั้นจะทิ้งเรื่องของค่าใหม่

## BUG-060 — `check` และ build ช้าเป็นกำลังสองตามจำนวน block ของฟังก์ชัน
- **อาการ:** `if` 3200 ตัวในฟังก์ชันเดียวใช้ 2.7 วินาทีใน `vex check` ทั้งที่ parse และ sema ใช้ไม่ถึง 0.1 วินาที
- **สาเหตุ:** ตัวตรวจ IR (`verify.rs`) เก็บเซ็ตของ dominator ทั้งหมดแยกให้ทุก block
- **การแก้ไข:** `Dominators` เก็บเฉพาะ dominator ที่ใกล้ที่สุดเป็นต้นไม้ แล้วตอบด้วยช่วงเลขลำดับ เหลือ 0.08 วินาที
- **ทดสอบ:** `function_with_many_blocks_checks_quickly`, `dominator_tree_matches_full_sets_on_random_graphs` (เทียบกับวิธีเดิมที่เก็บไว้เป็นตัวเฉลย)

## BUG-061 — generic ที่โตผ่าน pointer หรือแตกหลายกิ่งยังทำให้ compiler ค้าง
- **อาการ:** `func f[T](x T) i64 { return f(&x) }` และ `type A[T] struct { p *const A[*const T] }` กินหน่วยความจำจนหมด; `f(P[T])` คู่กับ `f(Q[T])` ไม่จบ
- **สาเหตุ:** `BUG-052` นับความลึกจาก `$` และ `[` แต่ pointer ใช้ `*` และเมื่อแตกสองกิ่งจำนวนชนิดโตทวีคูณก่อนถึงเพดานความลึก
- **การแก้ไข:** นับ `*` ด้วย และจำกัด generic หนึ่งตัวไว้ที่ 2,000 ชนิด; เมื่อรายงานแล้วหยุดทุกกิ่งที่เหลือ

## BUG-062 — enum ที่ฝังตัวเองเป็นค่าผ่าน `vex check`
- **อาการ:** `type E enum { V(E) }` ไม่ได้ error รวมถึงวงจรผ่าน struct, `Result` และ generic
- **สาเหตุ:** การตรวจขนาดไม่สิ้นสุดเดินเฉพาะ struct
- **การแก้ไข:** เดิน struct และ enum ในกราฟเดียวกัน ได้ `E0202 recursive_enum`; ผ่าน pointer, slice หรือ `Vec` ยังใช้ได้

## BUG-063 — symlink พา `use` แบบ relative ออกนอกโปรเจกต์ได้
- **อาการ:** `use away` ที่ `away.vex` เป็น symlink ไปนอกโปรเจกต์คอมไพล์ผ่าน แม้ไฟล์นั้นไม่อยู่ใน `vex.lock`
- **สาเหตุ:** ตรวจขอบเขตเฉพาะโมดูลที่มาจาก dependency
- **การแก้ไข:** โมดูลอื่นต้องอยู่ใต้โฟลเดอร์ของ `vex.toml` หรือของไฟล์หลักเมื่อไม่มี manifest; symlink ภายในโปรเจกต์ยังใช้ได้

## BUG-064 — ชื่อ package เพิ่มบรรทัดใน `vex.lock` ได้
- **อาการ:** ชื่อที่มี `\"` หรือ `\n` ทำให้ได้คีย์ปลอมหรือไฟล์ที่ผิดรูปแบบ
- **การแก้ไข:** `escape_quoted` กลับด้านของ `parse_quoted_string`; ชื่อปกติได้ไฟล์เดิมทุก byte

## BUG-065 — สัญญากับ LLVM ว่า panic ไม่คืนหน่วยความจำและไม่ประสานกับ thread อื่น
- **อาการ:** ยังไม่พบโปรแกรมที่ผิด แต่ `nofree nosync` ที่ไม่จริงเป็น undefined behavior ของ LLVM
- **สาเหตุ:** panic ใน task เรียก `cancelScope` (ล็อก mutex) และ `__vex_rt_cleanup` (คืนหน่วยความจำ) ก่อนจบ thread
- **การแก้ไข:** เหลือ `cold noreturn`; merge sort ของ LeetCode 912 ช้าลงราว 3% โปรแกรมอื่นที่เทียบได้ไบนารีเดิม

## BUG-066 — `--release` ช้าเมื่อ block ยาวมีค่าชั่วคราว `usize` จำนวนมาก
- **อาการ:** `s += xs[j]` สลับกับ `j = (j + 1) % xs.len` 1,600 ชุดใช้เวลาใน `bounds.rs` ราว 0.7 วินาที และเพิ่มเป็นกำลังสอง
- **สาเหตุ:** `BUG-059` ทิ้งเฉพาะตัวแปรที่เลิกใช้แล้ว แต่ค่าชั่วคราว (`Key::Value`) และ `Walk::holds` สะสมจนจบ block ซึ่ง `if_convert` รวมให้ยาวได้มาก
- **การแก้ไข:** `Ends::dead` บอกจุดที่แต่ละค่าถูกใช้ครั้งสุดท้าย แล้วทิ้งด้วย `Facts::forget` แบบเดียวกับตัวแปร
- **ทดสอบ:** `long_block_of_temporaries_is_checked_quickly`, `keeps_what_was_learned_through_dead_values`
- **ระวัง:** ค่าที่ใช้คำนวณค่าอื่นต้องอยู่จนค่านั้นเลิกใช้ เวลาที่เหลือของโค้ดแบบนี้อยู่ใน `InstCombine` ของ LLVM และการรวม snapshot ใน `ownership.rs`

## BUG-067 — `check` ช้าเป็นกำลังสองเมื่อฟังก์ชันมีทั้งตัวแปรและทางแยกมาก
- **อาการ:** ตัวแปร 3,200 ตัวกับ `if`, `for` หรือ `match` 3,200 จุดในฟังก์ชันเดียวใช้ 3–5 วินาทีใน `vex check`
- **สาเหตุ:** ทุกทางแยกคัดลอกและรวมสถานะของตัวแปรทุกตัว 3–5 ชุด แม้เปลี่ยนแค่ตัวเดียว
- **การแก้ไข:** `ownership/scope.rs` เก็บตัวแปรเป็นก้อนละ 16 ตัวที่หลายชุดใช้ร่วมกัน คัดลอกเฉพาะก้อนที่ถูกแก้ และ `merge_changed` ข้ามก้อนที่ยังเป็นก้อนเดียวกัน
- **ทดสอบ:** `many_branches_with_many_variables_check_quickly`
- **ระวัง:** แก้ตัวแปรหลายตัวผ่าน `update_where` เท่านั้น การขอแก้ทุกตัวทำให้ทุกก้อนถูกคัดลอก

## BUG-068 — `vex run` ล่มเมื่อเรียกฟังก์ชัน C ที่ไม่มีอยู่
- **อาการ:** `extern "C" { func sqrt(x f64) f64 }` แล้วเรียกใน `vex run` หรือ `vex test` ได้ Rust panic `can't resolve symbol` และ exit 101 ทั้งที่ `vex build` ได้ `E0402`
- **สาเหตุ:** `cranelift-jit` panic เองเมื่อหาชื่อไม่เจอ และไม่มีทางให้คืน error
- **การแก้ไข:** ตัวค้นชื่อใน `jit.rs` จดชื่อที่หาไม่เจอแล้วคืนที่อยู่แทน จากนั้น `finalize` คืน `E0402 unresolved_extern` ก่อนรันโปรแกรม
- **ทดสอบ:** `missing_c_function_is_an_error_when_running`
- **ระวัง:** `extern` ที่ประกาศไว้แต่ไม่ได้เรียกต้องยังรันได้ จึงห้ามตรวจจากรายการประกาศทั้งหมด

## BUG-069 — error ของ generic ใน `std` ชี้เข้าไปในไฟล์ที่ผู้ใช้แก้ไม่ได้
- **อาการ:** `math.abs(u8(3))` ได้ `E0202` ที่ `std/math.vex:36` สองรายการ และ `slices.sort` กับ struct ได้ 14 รายการใน `std/slices.vex` โดยไม่มีรายการใดบอกบรรทัดที่เรียก
- **สาเหตุ:** ตัวฟังก์ชัน generic ถูกตรวจหลังแทนชนิดแล้ว ทุก error จึงใช้ตำแหน่งของ template
- **การแก้ไข:** `std_errors.rs` จดว่าใครเรียก specialization ของ `std` แต่ละตัว แล้วรายงาน error แรกที่จุดเรียกของผู้ใช้ จุดละหนึ่งรายการ ทั้งขั้นตรวจชนิดและขั้น ownership
- **ทดสอบ:** `std_type_errors_point_at_the_user_call`
- **ระวัง:** generic ที่ผู้ใช้เขียนเองยังชี้ในตัวฟังก์ชัน เพราะผู้ใช้แก้ตรงนั้นได้; ถ้าหาจุดเรียกไม่เจอต้องรายงานตำแหน่งเดิม ห้ามทิ้ง error

## BUG-070 — เทสต์ `sin`/`cos` ผ่านในเครื่องแต่ล้มบน CI เพราะใช้ libm เป็นตัวตัดสิน
- **อาการ:** CI ของ `82357b7` ล้มที่ `cos(6381956970095103 * 2^797)`: Vex ได้ `-4.687165924254628e-19` ส่วน Rust บนเครื่อง CI ได้ `-4.68716592425462e-19`
- **สาเหตุ:** `f64::cos` ของ Rust เรียก libm ของเครื่อง ซึ่งรุ่นบน CI คลาดราว 8 หลักท้ายที่จุดนี้ ค่าจริงตรงกับของ Vex
- **การแก้ไข:** เทียบกับ `tests/data/math_reference.txt` ที่คำนวณด้วยเลขจำนวนเต็ม 260 บิต
- **ทดสอบ:** `transcendental_math_is_within_one_ulp_and_same_in_release`
- **ระวัง:** ใช้ผลของ Rust เป็นค่าอ้างอิงได้เฉพาะที่ IEEE 754 กำหนดทุก bit เช่น `sqrt`, `floor` ห้ามใช้กับ `sin`, `cos`, `exp`, `ln`

## BUG-071 — อาร์กิวเมนต์ตัวหลังคืน container ที่ตัวหน้ายังถืออยู่
- **อาการ:** `two(v, eat(move v))` ผ่าน `vex check` โดยไม่มี `unsafe` แต่ได้ค่าขยะ ส่วน `v.push(u8(eat(move v)))` ทำให้โปรแกรมล่ม; เป็นกับ `inout` ที่แทนที่ `v`, `Map`, `SlotMap`, struct ที่ถือ container, struct literal, enum variant และ `spawn` ด้วย
- **สาเหตุ:** ค่าของอาร์กิวเมนต์คำนวณจากซ้ายไปขวา ตัวหน้าจึงถือที่อยู่ไว้แล้วตอนที่ตัวหลังคืนหน่วยความจำ แต่ตัวตรวจ exclusivity นับการใช้ที่ซ้อนอยู่ในอาร์กิวเมนต์เป็นการอ่านทั้งหมด และไม่ดู receiver
- **การแก้ไข:** `hold_containers` จำ container ที่ส่วนหน้าถือไว้ใน `held_places` แล้ว `check_place_unchanged` ซึ่งทุกการย้ายและแทนที่ต้องผ่าน (จุดเดียวกับที่กัน `match`) รายงาน `E0204`
- **ทดสอบ:** `crates/vex-cli/tests/bug071_acceptance.rs`
- **ระวัง:** นิพจน์ชนิดใหม่ที่คำนวณหลายส่วนและรับ container ได้ต้องเรียก `hold_containers` หลังแต่ละส่วน; `f(v, g(inout v))` ถูกปฏิเสธแม้ `g` ไม่แทนที่ `v` เพราะดูเฉพาะหัวฟังก์ชัน; ถ้าสิ่งที่แก้เข้าถึง container ไม่ได้ (`inout s.n`) ต้องยังใช้ได้; การแทนที่ผ่านชื่ออื่นของ slice ปิดด้วย `D-058`

## BUG-072 — `s.v = f(move s)` ทำให้คืนที่อยู่ที่ไม่ใช่ของ `malloc`
- **อาการ:** `s.v = f(move s)` แล้ว `s = S { ... }` ผ่าน `vex check` แต่ล้มด้วย `free(): invalid pointer` ทั้ง dev และ `--release`
- **สาเหตุ:** ตรวจว่า `s` ยังไม่ถูกย้ายก่อนคำนวณค่าทางขวาเท่านั้น แล้ว `=` คืนค่าเดิมของ `s.v` ซึ่งถูกย้ายไปแล้ว
- **การแก้ไข:** `assigned_owners` จำเจ้าของของฟิลด์ไว้ระหว่างคำนวณค่าทางขวา การย้ายเจ้าของตอนนั้นเป็น `E0208`
- **ทดสอบ:** `assigning_a_field_cannot_move_its_owner`
- **ระวัง:** `s.v = f(move s.v)` ต้องยังใช้ได้ เพราะย้ายแค่ฟิลด์ที่กำลังเขียน

## BUG-073 — ค่าชั่วคราวที่ส่งเข้า `spawn` รั่ว หรือถูกคืนขณะที่ task ยังอ่าน
- **อาการ:** `spawn f(make())` รั่วครั้งละหนึ่ง container ส่วน `spawn f(make_struct().v)` ทำให้โปรแกรมล่ม ทั้งคู่ผ่าน `vex check` โดยไม่มี `unsafe`
- **สาเหตุ:** `lower_spawn` ไม่จดอาร์กิวเมนต์ที่เป็นค่าชั่วคราวไว้คืน ส่วนเจ้าของของฟิลด์ถูกจดไว้ตามปกติ จึงถูกคืนตอนจบคำสั่ง ซึ่งก่อน task เสร็จ
- **การแก้ไข:** ค่าชั่วคราวที่อาร์กิวเมนต์แบบ `let` ใช้ถูกย้ายจาก `temps` ไปไว้ใน payload แล้ว thunk คืนหลังฟังก์ชันจบ; การโอนเกิดหลังคำนวณครบทุกอาร์กิวเมนต์ `?` ในตัวหลังจึงยังคืนค่าก่อนหน้าได้
- **ทดสอบ:** `crates/vex-cli/tests/spawn_temporaries_acceptance.rs`
- **ระวัง:** สิ่งที่ทำงานนานกว่าคำสั่งที่สร้างมันต้องเป็นเจ้าของค่าชั่วคราวเอง ห้ามพึ่งการคืนตอนจบ statement ของ `D-026` ข้อ 3

## BUG-074 — ค่าที่รอโอนรั่วเมื่อออกกลางคำสั่ง และ `f(Ok(v), v.len())` อ่าน `v` ได้ค่าว่าง
- **อาการ:** `own(move make(), g()?)`, `S { v: make(), n: g()? }` และ `E.M(make(), g()?)` รั่วหนึ่ง container เมื่อ `g` คืน `Err`; `f(Ok(v), len(v)?)` ได้ความยาว 0 แบบเงียบๆ ทั้งเรียกตรงและผ่าน `spawn`
- **สาเหตุ:** ค่าที่สร้างแล้วแต่ยังไม่โอนไม่มีใครเป็นเจ้าของ จึงไม่มีใครคืนตอนออก ส่วนตัวแปรที่ห่ออยู่ในอาร์กิวเมนต์ `let` ถูกปลดทันที ก่อนคำนวณอาร์กิวเมนต์ตัวหลัง
- **การแก้ไข:** `hold_moving` จดค่าใหม่ทุกค่าไว้ใน `temps` ตั้งแต่สร้าง และ `mark_moved` เอาออกเมื่อโอนจริง; การเรียกและ `spawn` ปลดตัวแปรหลังคำนวณครบทุกอาร์กิวเมนต์
- **ทดสอบ:** `crates/vex-cli/tests/move_temporaries_acceptance.rs`
- **ระวัง:** จุดใหม่ที่เก็บค่า owned ลงที่อื่นต้องเรียก `mark_moved` เสมอ ไม่เช่นนั้นค่าจะถูกคืนซ้ำตอนจบ statement; สมาชิกของค่าที่ห่อหลายตัวให้คำนวณผ่าน `lower_moving`

## BUG-075 — การชนกันในนิพจน์เดียวถูกรายงานสองครั้ง
- **อาการ:** `ff(inout v, eat(move v))` ได้ `E0204` สองอัน ส่วน `f(Ok(v), eat(move v))` และ `S { v: v, n: eat(move v) }` ได้ `E0208` พ่วงมากับ `E0204`
- **สาเหตุ:** `check_place_unchanged`, การตรวจ exclusivity ของการเรียก และการตรวจใช้หลังย้าย เห็นการชนเดียวกันโดยไม่รู้ว่ามีตัวอื่นรายงานแล้ว
- **การแก้ไข:** `held_conflicts` จำคู่ `(ที่ถือ, ที่ย้ายหรือแทนที่)` ที่รายงานแล้ว การตรวจอื่นข้ามเฉพาะคู่นั้น; ตัวแปรที่ย้ายไปก่อนแล้วไม่ถูกนับว่าถืออยู่ เพราะ `E0208` รายงานแล้ว
- **ทดสอบ:** `one_conflict_is_reported_once` ใน `crates/vex-cli/tests/bug071_acceptance.rs`
- **ระวัง:** ข้าม error ได้เฉพาะเมื่อมี error ของการชนเดียวกันรายงานแล้ว ห้ามข้ามจากชนิดหรือชื่อตัวแปรอย่างเดียว
