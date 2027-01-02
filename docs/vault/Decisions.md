# VexLang — Architecture Decisions (`D-001`–`D-041`)

> ห้ามรื้อการตัดสินใจที่บันทึกไว้แล้ว หากเห็นว่าควรเปลี่ยน ให้เสนอเป็น decision ใหม่ต่อท้ายรายการ

## D-001 — Host Language & Dual Backend (Option A)
- **สถานะ:** Accepted
- **ตัดสินใจ:** เขียนคอมไพเลอร์ด้วย **Rust (Cargo workspace)** ใช้ **Cranelift** เป็น fast dev backend (`cranelift-jit` สำหรับ `vex run`/`vex test`, `cranelift-object` + `lld`/`cc` สำหรับ `vex build`) และ **LLVM** สำหรับ `--release` (SIMD / auto-vectorization / cross-compilation) สลับระดับทั้ง build profile (ไม่ผสม per-function ABI ใน v1)

## D-002 — Go-Style Minimal Syntax & Visibility
- **สถานะ:** Accepted
- **ตัดสินใจ:** ใช้ไวยากรณ์แนว Go (`package`, `func`, `type ... struct/enum/interface`, `[]T`, `:=` immutable vs `var` mutable, `u64(x)` explicit cast, ไม่มี `;`, ไม่มี `->`, ไม่มี `:` ในพารามิเตอร์) ใช้ **`pub`** คุม visibility แทนตัวพิมพ์ใหญ่ (เพราะภาษาไทยไม่มีตัวพิมพ์ใหญ่-เล็ก) และใช้ **`Result[T, E]` + `?`** แทน `(T, error)`

## D-003 — Separated `*_test.vex` & Positive Evidence on Green
- **สถานะ:** Accepted
- **ตัดสินใจ:** แยกไฟล์เทสต์เป็น `*_test.vex` แบบ Go (รองรับทั้ง `package foo` white-box และ `package foo_test` black-box) เพื่อให้ `vex build` ข้ามไฟล์เทสต์ได้เร็วและเข้ากับเกต `TesWayAiHa` `L2a` (`vac-check --lang vex`) โดยตรง และให้ `vex test --format=json` บังคับ **Positive Evidence on Green** (ห้ามแปล `0 tests ran` เป็น `passed`)

## D-004 — Memory Safety via Local Ownership + Second-Class Refs + Exclusivity
- **สถานะ:** Accepted
- **ตัดสินใจ:** ไม่ใช้ GC และไม่ใช้ lifetime annotations แบบ Rust แต่บังคับ Local Ownership + Second-Class References (ห้ามเก็บ ref ใน struct, ห้าม return ref, ห้าม closure จับ ref ออกนอก scope) + Law of Exclusivity ภายใน 1 ฟังก์ชัน ($O(n)$) พารามิเตอร์เริ่มต้นเป็น `let` และบังคับเขียน `inout` / `move` ทั้งหัวฟังก์ชันและจุดเรียก

## D-005 — Explicit Memory, `zero_on_free`, `defer` & `unsafe` Boundary
- **สถานะ:** Accepted
- **ตัดสินใจ:** จอง heap ผ่าน lexical `@arena` (รวม **`@arena(..., zero_on_free)`** สำหรับล้างข้อมูลลับตอนจบ scope) และ `SlotMap[T]` + `Handle[T]` สำหรับกราฟ/การอ้างอิงข้ามเจ้าของ ใช้ `defer` คืน non-memory resources แทน hidden destructor และจำกัด raw pointer/`extern "C"` ให้อยู่ใน `unsafe { ... }` ที่ตรวจสอบได้ผ่าน `vex inspect --unsafe --json`

## D-006 — Numeric Safety
- **สถานะ:** Accepted
- **ตัดสินใจ:** ใช้ fixed-width types (`i8..i64`, `u8..u64`, `f32`, `f64`, `usize`) ห้าม implicit numeric conversion (แปลงชัดเจนด้วย `u64(x)`) ใช้ checked overflow ใน dev build และมี explicit wrapping operators (เช่น `+%`, `*%`)

## D-007 — AI-Agent-Friendly Diagnostics & Semantic Query CLI
- **สถานะ:** Accepted
- **ตัดสินใจ:** รองรับ `--format=json` พร้อม error code คงที่, exact spans, และ `suggested_edits` รวมถึงคำสั่ง query (`vex inspect --json`, `vex inspect --unsafe --json`, `vex graph --json`), zero-config `vex fmt`, และ standard manifest `vex.toml` + `vex.lock` (Phase 3)

## D-008 — First-Class UTF-8 & Thai Language Support (Level 2)
- **สถานะ:** Accepted
- **ตัดสินใจ:** `str` เป็น valid UTF-8 แท้ พร้อมแยก API `bytes` / `codepoints` / Grapheme Clusters + NFC normalization (`std/text`) รองรับ Unicode / Thai Identifiers (`UAX #31` + NFC) และข้อความ diagnostic ภาษาไทย (`--lang=th`) โดยคง **English keywords** เป็น canonical syntax หลัก (ไม่ใช้ Thai keywords ใน syntax หลัก)

## D-009 — Compiler Type-State, Fail-Closed & Zero-Dep Foundation
- **สถานะ:** Accepted
- **ตัดสินใจ:** บังคับ type-state ในคอมไพเลอร์ (`Ast<Unchecked>` → `Ast<Typed>` → `IrModule<Verified>`) ให้ compiler ของ Rust ป้องกันโค้ดที่ไม่ผ่านการตรวจหลุดเข้า backend (`P8`), ยึดหลัก fail-closed (`P1`, ไม่ derive `Default` ใน `DiagnosticsReport`), และวางโครง Phase 1 ด้วย 0 external crates พร้อม strict workspace lints และ `auto-audit.sh` (นำแนวทางจาก `TesWayAiHa`, MIT)

## D-010 — First-Class & Fast Debugging
- **สถานะ:** Accepted
- **ตัดสินใจ:** วางระบบ debug 5 ส่วนกระจายตาม Phase 1–4 เพื่อลดรอบการไล่บั๊กทั้งสำหรับคนและ AI Agent โดยไม่ละเมิด Zero Hidden Allocation และ `INH-002`:
  1. **Source-Mapped Panics & `dbg(expr)`** (Phase 1): panic แสดง `file:line:col`, โค้ด, ค่าจริง และ stack trace (`--lang=en|th`, `--format=json`); `dbg(expr)` ใช้ได้เฉพาะ dev และถูกบล็อกใน `--release`
  2. **Zero-Alloc Error Return Trace** (Phase 2): บันทึกจุดเกิด `Err(...)` และทุกจุด `?` ใน fixed stack ring buffer
  3. **Arena & SlotMap Telemetry** (Phase 2): `--trace-arena` รายงานยอดจอง/peak/`zero_on_free` และ dev `SlotMap` บอกตำแหน่งสร้าง/ลบเมื่อพบ stale handle
  4. **IR-Level Structured Trace** (Phase 3): `vex test -f <name> --trace --format=json` instrument ที่ `vex-ir` ด้วย bounded ring buffer โดย **ห้าม log ข้อมูลภายใน `@arena(..., zero_on_free)`** (`INH-002`)
  5. **Native Debugger Support** (Phase 1 & 4): DWARF line table ใน dev (`cranelift-object`), `gdb`/`lldb` pretty-printers (Phase 3), และ DWARF เต็มรูปแบบเมื่อระบุ `--release --debug` (LLVM, Phase 4)

## D-011 — Mandatory `vac-check --lang rust` Gate After Each Milestone
- **สถานะ:** Accepted
- **ตัดสินใจ:** เพิ่ม target `make vac-check` (ค่าเริ่มต้น `VAC_BASE=HEAD~1`, override ได้ด้วย `VAC_BASE=<commit>` และ `VAC_CHECK=<path>`) เพื่อรัน `vac-check --lang rust` จาก `TesWayAiHa` ตรวจแต่ละชิ้นงานหลัง commit โดย:
  - **Fail-closed (`D-054`):** หากไม่พบ executable `vac-check` ต้องคืน `exit 1` ห้ามข้ามเงียบ
  - **คงความ hermetic ของ `make verify`:** `make verify` ยังรันจบได้ภายใน repo โดยไม่ผูก path ภายนอก ส่วน `make vac-check` เป็นด่านเสริมหลัง commit ทุกชิ้นงานเพื่อตรวจ `L1:suppression`/`L1:sniff`/`L1:ast`/`L1:test-forgery` และ `L2a`/`L2b`/`L2c`

## D-012 — Cranelift 0.118 Backend Pin & Scoped JIT `unsafe` Boundary
- **สถานะ:** Accepted
- **ตัดสินใจ:**
  - ปักหมุด Cranelift (`cranelift-codegen`, `cranelift-frontend`, `cranelift-module`, `cranelift-jit`, `cranelift-object`, `cranelift-native`) ที่เวอร์ชัน `"0.118"` ใน `[workspace.dependencies]` (รองรับ MSRV `1.83 <= 1.85`, `resolver = "3"` และ `rust-toolchain.toml` `1.100.1`)
  - จำกัดให้เฉพาะ `vex-backend-cranelift` พึ่งพา Cranelift เท่านั้น ส่วน `vex-diag`, `vex-lexer`, `vex-parser`, `vex-sema`, `vex-ir` และ `vex-cli` คงเป็น 0 third-party crates
  - ย้าย `unsafe_code = "forbid"` จาก `[workspace.lints.rust]` ไปเป็น `#![forbid(unsafe_code)]` ราย crate (ทั้ง 6 safe crates: `vex-diag`, `vex-lexer`, `vex-parser`, `vex-sema`, `vex-ir`, `vex-cli`) และ `#[forbid(unsafe_code)]` บนโมดูลที่ปลอดภัย (`lower`, `object`, `dwarf`) ใน `vex-backend-cranelift` โดยคง `[workspace.lints.clippy] undocumented_unsafe_blocks = "deny"` เพื่อให้ทุก `unsafe` block ใน `vex-backend-cranelift/{jit,runtime}.rs` ต้องมีคอมเมนต์ `// SAFETY:` กำกับชัดเจน และ **ห้ามใช้ `#[allow(unsafe_code)]`** (เพื่อให้ `vac-check` `L1:suppression` ผ่านสะอาด)

## D-013 — Phase 2 Safety Model Contracts (Built-in Parameterized Types, LIFO Cleanup, Telemetry/Test Schemas & P8 Ownership Type-State)
- **สถานะ:** Accepted
- **ตัดสินใจ:** ล็อกสัญญากลาง 4 ข้อก่อนเริ่มพัฒนา Phase 2 (`docs/spec/02-safety.md`) เพื่อกันทางตันด้านชนิดข้อมูล, ลำดับคืนทรัพยากร, รูปแบบรายงาน และความต่อเนื่องของ P8:
  1. **Built-in Parameterized Types (ก่อน User-Facing Generics Phase 3):** คอมไพเลอร์ใน Phase 2 รู้จักชนิดพารามิเตอร์แบบ built-in โดยตรง ได้แก่ `Result[T, E]`, `SlotMap[T]`, `Handle[T]` และ `[]T` (slice view ที่จองจาก `@arena`); การประกาศ generic type/func โดยผู้ใช้ (`type Foo[T] struct`, `func f[T](...)`) ยังคงปฏิเสธแบบ fail-closed (`E0212`) จนกว่าจะเปิดใช้ใน Phase 3
  2. **ลำดับ Cleanup `defer × @arena × ?` แบบ LIFO ตาม lexical scope:** เมื่อออกจาก scope (จบ block, `return`, `?`, `break`, `continue`) ให้รัน `defer` ทั้งหมดใน scope นั้นแบบ LIFO ก่อน (ระหว่าง `defer` รัน `@arena` ของ scope นั้นยังมีชีวิตอยู่จึงใช้งานข้อมูลได้ปลอดภัย) แล้วจึงคืนพื้นที่และล้างหน่วยความจำ (`zero_on_free` แบบ volatile wipe ที่ optimizer ลบทิ้งไม่ได้) ของ `@arena` ใน scope นั้น จากนั้นไล่ออกไปยัง scope ชั้นนอกจนจบฟังก์ชัน; ห้ามใช้ `return`, `?`, `break`, `continue` ข้ามออกจากบล็อก `defer { ... }` (`E0213`)
  3. **Schema คงที่ของ `vex test --format=json` & Error Return Trace Ring Buffer:**
     - `vex test --format=json` ล็อกโครงสร้าง `{ "ok", "tests_discovered", "tests_ran", "passed", "failed", "skipped", "cases": [...] }` พร้อม **Positive Evidence on Green (`D-003`/`INH-001`)**: หาก `tests_ran == 0` ต้องคืน `ok: false` และ exit non-zero เสมอ
     - Error Return Trace (`?`, `D-010` #2) ใช้ fixed stack ring buffer ขนาดคงที่ **16 เฟรม** เก็บเฉพาะ `file:line:col` ของจุดสร้าง `Err` และทุกจุด `?` (zero heap allocation) และ **ห้ามเก็บค่า payload หรือข้อมูลใดๆ จาก `@arena(..., zero_on_free)`** (`INH-002`)
  4. **P8 Type-State ภายใน `vex-sema` (`Ast<Unchecked>` → `TypeCheckedAst` → `OwnedAst` / `TypedAst` → `IrModule<Verified>`):** บังคับให้ทุก AST ที่ส่งเข้า `vex_ir::lower` ต้องผ่านทั้ง type-check และ ownership/exclusivity + arena-escape + defer verifier โดยให้ `TypeCheckedAst` เป็น private ภายใน `vex-sema` เพื่อกันการข้าม ownership pass และคงความเข้ากันได้ของ `vex_ir::lower` กับเทสต์เดิมใน `vac-check` `L2a`

## D-014 — Supply Chain Hardening (Host Compiler & Language Package Capabilities)
- **สถานะ:** Accepted
- **ตัดสินใจ:** ป้องกัน Supply Chain Attack ทั้ง 2 ชั้น (ตัวคอมไพเลอร์และระบบแพ็กเกจของภาษา Vex):
  1. **ฝั่งตัวคอมไพเลอร์ VexLang (Rust workspace — มีผลทันที):**
     - บังคับใช้ `--locked` กับคำสั่ง `cargo check`, `cargo test` และ `cargo clippy` ใน `Makefile` เพื่อยึด `Cargo.lock` เป็นแหล่งความจริงเดียว ห้ามเปลี่ยนเวอร์ชัน transitive crate เงียบๆ
     - ห้ามเพิ่ม `build.rs` หรือ `proc-macro = true` ใน `crates/*` โดยไม่ผ่านการอนุมัติเป็น decision ใหม่ (บังคับตรวจด้วยกฎ `supply-chain` ใน `scripts/auto-audit.sh` พร้อม `--self-test` ตาม `P5`)
     - คงนโยบาย 0 third-party crates ใน 6 safe crates (`vex-diag`, `vex-lexer`, `vex-parser`, `vex-sema`, `vex-ir`, `vex-cli`) ตาม `D-012`
  2. **ฝั่งภาษาและ Toolchain VexLang (`vex.toml` / `vex.lock` — Phase 3):**
     - **Zero Build-Time Code Execution:** ห้าม dependency รันสคริปต์ใดๆ ระหว่าง `vex fetch` หรือ `vex build` (ไม่มี install scripts, ไม่มี `build.rs`, ไม่มี AST-mutating macros)
     - **Capability-Based Permissions (Fail-Closed `P1`):** ค่าเริ่มต้นของทุก dependency คือ Pure Safe Vex (`allow = []`); ห้ามใช้ `unsafe`, `extern "C"`, `std/net`, `std/os` เว้นแต่ผู้ใช้ระบุสิทธิ์ใน `vex.toml` อย่างชัดเจน และตรวจสอบ diff สิทธิ์ได้ผ่าน `vex inspect --unsafe --json`
     - **Content-Addressed `vex.lock`:** ตรวจ SHA-256 ทั้ง source tree ของทุก dependency และบังคับ `--locked` ใน CI

## D-015 — AI-Agent DX & Contracts Inspiration (`anthropics/rattle` & `anomalyco/blood`)
- **สถานะ:** Accepted (แนวทางต่อยอดสำหรับปลาย Phase 2 และ Phase 3 โดยไม่รื้อ `D-001`–`D-014`)
- **ตัดสินใจ:** รับแนวคิดที่คุ้มค่าสูงจากงานวิจัยทั้งสองโดยรักษาความเร็วและเอกลักษณ์ Go-style ของ VexLang:
  1. **`vex guide [topic]` + `skills/vex/SKILL.md` (ปลาย Phase 2):** เพิ่มคำสั่ง `vex guide` (`--lang=en|th`, `--format=text|json`) คู่กับ `vex explain <code>` และแนบ Agent Skill สำหรับผู้ใช้/AI Agent ที่เขียนโค้ดภาษา Vex (แยกจาก `AGENTS.md` ของตัวคอมไพเลอร์)
  2. **Lightweight Dev Function Contracts (`requires` / `ensures`, Phase 3):** คอมไพล์เป็น checked runtime assertions พร้อม exact `Span` ใน dev build และเปิดเผยสัญญาผ่าน `vex inspect --json` (แรงบันดาลใจจาก Rattle โดยไม่แบก formal proof assistant)
  3. **Static Service Capabilities บน `std` (Phase 3 — ต่อยอด `D-014`):** ให้ `std/os`, `std/net`, `std/clock` รับสิทธิ์/บริการอย่างชัดเจน (แรงบันดาลใจจาก Blood `needs`) เพื่อผสาน Supply Chain Hardening กับ deterministic mocking ใน `vex test`
  4. **Incremental Query Cache & Impact-Based `vex test` (Phase 3–4):** เก็บ cache ระดับ query เพื่อตอบกลับ `vex check` ระดับมิลลิวินาที และเมื่อข้ามเทสต์ที่ไม่กระทบต้องแยกฟิลด์ `"cached_passed"` ออกจาก `"tests_ran"` เพื่อคง Positive Evidence (`D-003` / `INH-001`)
- **สิ่งที่ปฏิเสธไม่นำมาใช้ (กัน scope creep):**
  - ไม่สร้าง Cubical Proof Assistant (`AnTT`) หรือ formal x86-64 machine-code verification (ขัดเป้าหมาย Go-level dev compile speed ตาม `D-001`)
  - ไม่เปลี่ยน `Result[T, E]` + `?` เป็น `fails { ... }` หรือเปลี่ยน syntax `let`/`inout`/`move` เป็น `view` (คง Go-style ตาม `D-002`, `D-004`, `D-013`)

## D-016 — Local O(n) Type-Directed Region & Taint Propagation
- **สถานะ:** Accepted (ปิด fail-open จากรีวิว Phase 2 โดยคงขอบเขต intra-function O(n) ตาม `D-004` และ `docs/spec/02-safety.md` §4.3)
- **ตัดสินใจ:** ไม่ทำ interprocedural fixpoint / global borrow inference แต่ใช้กฎ Local O(n) Type-Directed ภายในฟังก์ชันเดียวดังนี้:
  1. **Call Return Region Propagation (`E0209`):** การเรียกฟังก์ชันที่มีชนิดคืนค่าซึ่งเก็บการอ้างอิงได้ (`can_hold_region_ref`: `str`, `[]T`, `*const T`, `*mut T`, `SlotMap[T]`, `Result` ที่มีฝั่งใดฝั่งหนึ่งถือ ref ได้, หรือ `struct` ที่มีฟิลด์ดังกล่าว) จะสืบทอด `RegionTag` ที่ลึกที่สุดจากอาร์กิวเมนต์; ฟังก์ชันที่คืนค่า Copy scalar ล้วน (`i32`, `usize`, `bool`, `Handle[T]` ฯลฯ) ไม่สืบทอด `RegionTag` (คงกฎ §4.5)
  2. **`inout` & `SlotMap.Insert` Region Escape (`E0209`):** หากเรียกฟังก์ชันโดยส่งอาร์กิวเมนต์ที่ติด `RegionTag` ร่วมกับพารามิเตอร์ `inout` ที่ชนิด `can_hold_region_ref` (หรือเรียก `m.Insert(...)` บน `SlotMap` ที่ประกาศนอก region) และตัวแปรรากของ `inout`/`SlotMap` ประกาศอยู่นอกขอบเขต `@arena` นั้น ให้คืน `E0209`; หากอยู่ในขอบเขตเดียวกันหรือลึกกว่า ให้สืบทอด `RegionTag` ไปยังตัวแปรรากนั้น
  3. **`zero_on_free` Call Taint Propagation (`INH-002` / `E0221`):** การเรียกฟังก์ชันหรือเมธอดใดๆ ที่มีอาร์กิวเมนต์ (หรือ receiver) ติดแท็ก `zero_on_free` จะส่งต่อ taint ไปยังค่าคืนกลับและตัวแปรรากของพารามิเตอร์ `inout` ทุกตัว; ฟิลด์ metadata ล้วน (`.len`, `.is_ok`, `.is_err`, `.index`, `.generation`) ไม่ติด taint (ตรงกับตัวอย่าง `vex explain E0221`)
  4. **Conservative Place Exclusivity (`E0204`):** `Index` (`s[i]`) และ `Deref` (`*p`) แมพกลับไปยังตัวแปรรากเพื่อตรวจ Exclusivity แบบ conservative; กรณี `inout` ที่ระบุ place รากไม่ได้ให้ fail-closed ด้วย `E0204` (`unverifiable_inout_place`) แทนการข้ามเงียบ

## D-017 — ห้าม `move` พารามิเตอร์ `let` ของชนิด non-Copy (`E0204`)
- **สถานะ:** Accepted (ปิดความไม่สอดคล้องกับ `D-004` และ `docs/spec/02-safety.md` §4.2 จากรีวิว Phase 2 รอบ 2)
- **ตัดสินใจ:**
  1. พารามิเตอร์โหมด `let` เป็น immutable view ของผู้เรียก จึง **ห้าม** ส่งต่อไปยังตำแหน่ง `move` เมื่อชนิดของพารามิเตอร์นั้นเป็น non-Copy (`!ty.is_copy(structs)` เช่น `[]T`, `SlotMap[T]`, หรือ `struct` ที่มีฟิลด์ non-Copy) → คืน **`E0204`** (`cannot_move_let_param`) พร้อม `suggested_edits` แนะนำให้เปลี่ยนหัวฟังก์ชันเป็น `move <name> <Type>`
  2. พารามิเตอร์ `let` ที่เป็นชนิด **Copy** (เช่น `i32`, `Point`, `str`, `Handle[T]`) ยังคงอนุญาตให้ส่งเข้า `move` ได้เพราะเป็นการคัดลอกค่าโดยไม่ทำให้ค่าของผู้เรียกใช้ไม่ได้ (รักษาความเข้ากันได้กับโค้ดเดิม)

## D-018 — Phase 3 Language Surface: Generics, Enums, Imports & Contracts
- **สถานะ:** Accepted (Phase 3)
- **ตัดสินใจ:**
  1. **User Generics (`[T]`):** รองรับ generic `type Name[T] struct`, `type Name[T] enum` และ `func name[T](...)` โดยใช้ **monomorphization** ที่ระดับ `vex-sema` ก่อนส่ง AST ที่เป็น concrete ให้ Stage 2 Ownership และ `vex-ir`; ชื่อ specialization ภายในเป็น deterministic (`Name$u64`) ไม่เปิดเป็น symbol ที่ผู้ใช้ตั้งเอง; generic function ต้องอนุมาน type argument ได้จากอาร์กิวเมนต์อย่างชัดเจน มิฉะนั้น fail-closed (`E0212`)
  2. **Tagged Unions (`enum`):** `type Name enum { Unit Variant(T1, T2) }` มี layout `{ tag: u8, payload: union สูงสุด }` ใน IR (`IrEnum`) สร้างด้วย `Name.Variant(args)` และอ่านแท็กด้วย `.tag` (`u32`); ทุก variant ต้องไม่ตั้งชื่อซ้ำและไม่มี type parameter ค้างหลัง monomorphization (`E0202`)
  3. **Module System** (รูปแบบการเขียนแทนด้วย `use path` ใน `D-027`)**:** `import "path"` (relative `.vex` หรือ `std/<name>`) โหลดเฉพาะ `pub` symbols ออกนอกโมดูล และ **ปฏิเสธ circular dependency** ทุกกรณีด้วย `E0230` พร้อม `Span` ของ import ที่ทำให้เกิดวงจร; ไม่มี mutable global state (คง `KL-003`, ไม่เพิ่ม `var` ระดับบนสุด)
  4. **Dev Function Contracts (`D-015`):** ฟังก์ชันระบุ `requires <expr>` และ `ensures <expr>` หลังชนิดคืนค่าได้หลายบรรทัด ตรวจเป็น runtime assertion ใน dev build ด้วย `E0214` และเก็บรายการสัญญาไว้ใน `vex inspect --json`; `--release` ไม่ตรวจ contract (ตาม `D-015` "dev build") แต่ยังคงตรวจ type ของ expression เสมอ
  5. **Pointer Cast (`KL-005`):** รองรับ explicit cast `(*const T)(*mut_expr)` และ `(*mut T)(*const_expr)` ผ่าน syntax ชนิดในวงเล็บOnly นอกเหนือจาก cast ชนิดพื้นฐาน; ต้องอยู่ใน `unsafe { ... }` เพราะเป็นการแตะ raw pointer

## D-019 — Project Manifest `vex.toml`, Deterministic `vex.lock` & Capabilities
- **สถานะ:** Accepted (Phase 3)
- **ตัดสินใจ:**
  1. `vex.toml` เป็น TOML subset แบบ deterministic ที่ parser ภายใน (zero-dep) รองรับคีย์ `name`, `version`, `edition`, `capabilities = [...]`, `dependencies = [...]` และ sections `[capabilities]`/`[dependencies]` แบบรายการ; ข้อมูลผิดรูปแบบหรือคีย์ไม่รู้จักคืน `E0240` (fail-closed)
  2. `vex.lock` เก็บ SHA-256 ของ **source tree ทั้งหมด** ของทุก dependency ในรูปแบบ canonical (เรียง path, hash ต่อ file + tree digest) และ hash ของ manifest; เขียน/ตรวจด้วย SHA-256 ที่ implement ภายใน workspace (zero-dep)
  3. `--locked` บังคับให้ตรงกับ `vex.lock` เดิมทุกไบต์: ถ้า lock หาย, manifest เปลี่ยน หรือ digest ไม่ตรง → `E0241` และไม่แก้ไขไฟล์
  4. **Capabilities (fail-closed, `P1`/`D-014`):** ค่าเริ่มต้น `allow = []`; การใช้ `unsafe`, `extern "C"`, `std/os`, `std/net`, `std/clock` ต้องมีสิทธิ์ใน `vex.toml` อย่างชัดเจน (`unsafe`, `ffi`, `os`, `net`, `clock`) มิฉะนั้น `E0242` พร้อม `suggested_edits`; `vex inspect --unsafe --json` รายงานทั้งที่ใช้และที่ได้รับอนุญาต

## D-020 — Canonical `vex fmt`, `vex inspect` & `vex graph` Schemas
- **สถานะ:** Accepted (Phase 3)
- **ตัดสินใจ:**
  1. `vex fmt [file...]` เป็น formatter เดียวแบบ zero-config: จัด indent 4 ช่อง, เว้นวรรค operator/`,`/`:` ตามแบบแผนเดียว, คงคอมเมนต์และ string literal ทุกตัว, รองรับ `--check` (exit 1 เมื่อต้องแก้, ไม่เขียนไฟล์) และ `-w/--write` (เขียนกลับ); ค่าเริ่มต้นพิมพ์ผลลัพธ์ไป stdout; ต้อง idempotent และ fail-closed เมื่อ lexer error
  2. `vex inspect <file> --json` พ่น schema คงที่ `{ok,package,functions,structs,enums,contracts,capabilities,unsafe_blocks,spans}` โดยฟังก์ชันมี `{name,params,return,contracts,span}`, struct มี layout offset/size/align; `vex inspect --unsafe --json` เพิ่มรายการ unsafe/extern/`@arena(zero_on_free)` พร้อม `file:line:col` และ byte span
  3. `vex graph <file|dir> --json` พ่น `{ok,nodes,edges,cycles}` จาก call graph ของ IR (`nodes` มี `name,kind,span`, `edges` มี `caller,callee,span`) และ module graph; ถ้าพบ module cycle ต้อง `ok:false` + `E0230` (ไม่ใช่ graph ที่ Declare ผ่าน)

## D-021 — IR-Level Structured Trace (`--trace`) & Bounded Ring Buffer
- **สถานะ:** Accepted (Phase 3)
- **ตัดสินใจ:**
  1. `vex test -f <name> --trace --format=json` (และ `vex run --trace`) instrument ที่ระดับ `vex-ir` ก่อน backend: ฟังก์ชัน `vex_ir::instrument_trace` เพิ่ม event `FuncEnter`/`FuncExit`/`Branch` (block id, function id, span) โดยไม่แตะค่าตัวแปรหรือ payload (`INH-002`)
  2. runtime เก็บ event ใน fixed ring buffer ขนาด 256 รายการบน thread-local (zero hidden allocation ต่อ event; overflow รายงาน `dropped` แยก) และ **ห้ามบันทึกค่าภายใน `@arena(..., zero_on_free)`** เพราะ event มีเฉพาะ metadata
  3. JSON test schema เดิมยังคงฟิลด์หลักทั้ง 8 (`ok,tests_discovered,tests_ran,passed,failed,skipped,cases,diagnostics`) และเพิ่ม `"trace"` ต่อ case เมื่อเปิด `--trace`: `{ "events": [...], "dropped": n }` โดยแต่ละ event มี `kind,function,block,file,line,col`
  4. Pretty-printers อยู่ที่ `scripts/pretty/vex_gdb.py` และ `scripts/pretty/vex_lldb.py` (โหลดผ่าน `source`/`command script import`) แสดง `str` เป็น UTF-8, `[]T` เป็น `{ptr,len}`, `Result` เป็น tag+payload และ `SlotMap` เป็น metadata เท่านั้น

## D-022 — Standard Library Surface (`std/text`, `std/io`, `std/os`, `std/collections`, `std/testing`) & Thai Text
- **สถานะ:** Accepted (Phase 3)
- **ตัดสินใจ:**
  1. `std/text` ให้ฟังก์ชัน `utf8_byte_len`, `utf8_codepoint_count`, `utf8_grapheme_count`, `grapheme_next`, `nfc` และ `is_valid_utf8` โดย Thai Grapheme Cluster ใช้ขอบเขตอิง UAX #29 แบบตารางช่วงที่ครอบคลุม combining marks ไทย/ละติน และผลลัพธ์ `nfc` ต้อง normalize ภาษาไทย/ละตินและไม่แยก `ำ` (`U+0E33`)
  2. `std/io` ให้ `print`, `println`, `eprint` (ผูกกับ libc ผ่าน runtime ที่ compiler รู้จัก) และ `read_line` แบบ fail-closed; `std/testing` คง `testing.T` (`Fail`, `Assert`) และเพิ่ม `t.eq`/`t.must` ตามตัวอย่าง Taste of Vex; `std/collections` มี `Vec[T]`/`Map[K,V]` แบบ `@arena`-friendly อย่างน้อย operation พื้นฐาน (`push`, `len`, `get`, `insert`); `std/os` เปิดเฉพาะเมื่อมี capability `os` (args/env/exit)
  3. `std/net` และ `std/clock` มี modulus/capability declaration ชัดเจนและ fail-closed (`E0242` เมื่อไม่มีสิทธิ์); `std/clock` ให้ `now_ms` แบบ deterministic ใน test runner ผ่าน virtual clock
  4. ข้อจำกัด Unicode: ตาราง NFC/grapheme ใน `std/text` ครอบคลุมช่วงไทย + ละตินพื้นฐานและ combining mark ที่ทดสอบ; ส่วนที่อยู่นอกตารางต้องคืนผลตาม Canonical Ordering ที่รู้จักโดยไม่ทำข้อมูลเสียหาย และบันทึกส่วนที่ยังไม่ครอบคลุมใน `KL-001` ให้ตรงความจริง

## D-023 — Vex CLI, `vac-check --lang vex` Readiness & Compile-Throughput Baseline
- **สถานะ:** Accepted (Phase 3)
- **ตัดสินใจ:**
  1. เพิ่มเครื่องมือ CLI ใช้งานจริงที่เขียนด้วยภาษา Vex ใน `tools/vexctl/` (manifest-aware build/test wrapper) พร้อม Makefile target `bench-compile` และ `vex-vac-check` readiness script; benchmark วัด LOC/sec จาก `vex check` จริงกับ fixture ขนาดคงที่และบันทึกผลที่วัดได้จริงใน `docs/benchmarks/phase3.md`
  2. `scripts/vac-check-vex.sh` (มี `--self-test` ตาม `P5`) ตรวจว่า repo มีไฟล์ `*_test.vex`, `vex test --format=json` คืน Positive Evidence (`tests_ran > 0`, `ok: true`) และ golden fixture ผ่าน `vac-check --lang vex` เมื่อเครื่องมือมี; ไม่ผ่านต้อง exit non-zero fail-closed
  3. คง schema/exit code เดิมของ CLI (`EXIT_COMPILE_ERROR=1`, `EXIT_USAGE=64`, `EXIT_SOFTWARE=70`) และอัปเดตเทสต์เดิมที่ล็อก `E0900` ของ `fmt` อย่างตั้งใจตาม Phase 3

## D-024 — Pointer Cast Syntax & `slotmap_new(cap, zero_on_free)` (ปิด `KL-002`/`KL-005`)
- **สถานะ:** Accepted (Phase 3)
- **ตัดสินใจ:**
  1. `slotmap_new(cap)` คงเดิม และรองรับ `slotmap_new(cap, zero_on_free)` (2 อาร์กิวเมนต์) โดยตั้ง flag `zero_on_free` ของ SlotMap โดยตรง; flag ต้องเป็น identifier `zero_on_free` เท่านั้น มิฉะนั้น `E0202`
  2. pointer cast ใช้รูป `(*const T)(expr)` / `(*mut T)(expr)` (มีวงเล็บครอบชนิด pointer) แปลงได้เฉพาะ `*mut T -> *const T`, `*const T -> *mut T` (ต้องอยู่ใน `unsafe`) และ pointer ชนิดเดียวกัน; ห้ามตัวเลข→pointer หรือ pointer→ตัวเลขใน safe phase นี้ (`E0202`); ตรวจ ownership/region ตามกฎเดิม

## D-025 — Implicit Move & Recursive Drop ของค่าที่เป็นเจ้าของ Container
- **สถานะ:** Accepted (Phase 3 — ปิด `BUG-015`/`BUG-017` โดยต่อยอด `D-004`, `D-013`, `D-017`)
- **ตัดสินใจ:**
  1. **นิยาม owned:** ชนิดที่ `Type::owns_container` เป็นจริง คือ `Vec`/`Map`/`SlotMap` หรือ `Result`/`struct`/`enum` ที่มีชนิดเหล่านี้ซ้อนอยู่ ใช้ฟังก์ชันเดียวกันทั้ง `vex-sema` และ `vex-ir`
  2. **Implicit move:** `:=`, `var`, `=`, `return`, `Ok`/`Err`, struct literal, enum variant, `?` และ `t.must` บนค่า owned ทำให้ตัวแปรต้นทางเป็น `Moved` (`E0208` เมื่อใช้ซ้ำ) การทิ้งตัวแปรลง `_` ไม่ถือเป็นการโอน; `[]T` และ `enum`/`struct` ที่ไม่มี container ข้างในคงพฤติกรรมเดิม
  3. **ห้ามโอนบางส่วน:** โอนออกจากฟิลด์/สมาชิก/pointer และจากพารามิเตอร์ `let`/`inout` เป็น `E0204`
  4. **Drop:** `vex-ir` คืน container ทุกตัวแบบ recursive เมื่อออก scope หรือถูกเขียนทับ โดย container ตรงๆ ใช้ null และ aggregate ใช้ drop flag บน stack (ไม่เปลี่ยน layout ของค่า)
  5. **ห้ามซ้อน container ใน container/slice:** `push`/`insert`/`Insert`/`s[i] =` ด้วยค่า owned เป็น `E0204` เพราะ `get` คัดลอกแบบ bitwise (`KL-006`)

## D-026 — ย้าย Container ออกจากฟิลด์ และคืนค่าชั่วคราวเมื่อจบ Statement
- **สถานะ:** Accepted (Phase 3 — ผ่อน `D-025` ข้อ 3 เฉพาะกรณีที่พิสูจน์ได้ว่าปลอดภัย)
- **ตัดสินใจ:**
  1. **ย้ายออกจากฟิลด์:** `w := h.v`, `return h.v`, `f(move h.v)` ทำได้เมื่อ `h` เป็นตัวแปรท้องถิ่นหรือพารามิเตอร์ `move` หลังย้ายแล้ว `h` ทั้งตัวเป็น `Moved` (กำหนดค่าใหม่ทั้งตัวได้) และฟิลด์ที่เหลือยังถูกคืนตามปกติ
  2. **ยังคงเป็น `E0204`:** การย้ายผ่าน pointer/index, จากพารามิเตอร์ `let`/`inout` (`D-017`) และฟิลด์ที่มี `Result`/`enum` ถือ container อยู่ เพราะแทนสถานะ "ย้ายออกแล้ว" ด้วย null ไม่ได้
  3. **ค่าชั่วคราว:** ค่า owned ที่ใช้เป็น receiver, อ่านฟิลด์ หรืออาร์กิวเมนต์ `let` ถูกคืนเมื่อจบ statement; เงื่อนไขของ `if`/`for` และฝั่งขวาของ `&&`/`||` คืนทันทีหลังคำนวณ; ตัวแปรที่ห่อในค่าชั่วคราว เช่น `f(Ok(v))` ถือว่าถูกโอน

## D-027 — ใช้ `use path/name` แทน `import "path"`
- **สถานะ:** Accepted (แทนเฉพาะรูปแบบการเขียนใน `D-018` ข้อ 3)
- **เหตุผล:** ให้ Vex มีเอกลักษณ์ของตัวเอง และสื่อว่าเป็นการใช้โมดูล ไม่ใช่แปะไฟล์แบบ `#include`; เปลี่ยนตอนที่โค้ดที่ต้องย้ายยังน้อย
- **ตัดสินใจ:**
  1. **รูปแบบ:** `use std/io`, `use calc`, `use lib/math` บรรทัดละหนึ่งโมดูล อยู่หลัง `package` และก่อนประกาศอื่น ไม่มีเครื่องหมายคำพูดและไม่ใส่ `.vex`
  2. **ชื่อใน path:** แต่ละส่วนเป็น identifier คั่นด้วย `/` และต้องติดกัน จึงเขียน `..`, `.`, absolute path หรือโฟลเดอร์ซ่อนไม่ได้ตั้งแต่ไวยากรณ์; การตรวจ `target/` และ symlink ใน loader คงเดิม
  3. **ความหมายไม่เปลี่ยน:** เรียกผ่านชื่อท้าย, เห็นเฉพาะ `pub`, หา dependency ใน `vex.toml` ก่อน และใช้ `E0201`/`E0230` เดิม
  4. **คำสงวน:** เพิ่ม `use` และคง `import` เป็นคำสงวน
  5. **โค้ดเก่า:** `import "path"` เป็น `E0151` (`legacy_import`) พร้อม `suggested_edits` เมื่อ path เขียนแบบใหม่ได้; ไม่รองรับสองแบบพร้อมกัน
  6. **JSON คงเดิม:** `vex graph --json` ยังใช้ `kind: "import"`
- **ยังไม่ทำ:** ชื่อย่อ (`as`), เลือกบางชื่อ, หลายโมดูลในบรรทัดเดียว
- **ผลเสียที่ยอมรับ:** โฟลเดอร์/ไฟล์/dependency ที่ชื่อมี `-` หรือตรงกับคำสงวน `use` ไม่ได้

## D-028 — `match` สำหรับ `enum` และ `Result`
- **สถานะ:** Accepted (ปิด `KL-007` ส่วนการอ่าน payload)
- **ตัดสินใจ:**
  1. **รูปแบบ:** `match value { Ok(n) { ... } Err(msg) { ... } }` แต่ละแขนคือชื่อ variant ตามด้วยบล็อกเหมือน `if` ไม่มี `=>`, `case`, `:` และไม่ต้องเขียนชื่อชนิดนำหน้า
  2. **ชื่อที่รับค่า:** จำนวนเท่ากับ field, ใช้ `_` ข้ามได้, แก้ค่าไม่ได้ และใช้ได้เฉพาะในแขนนั้น; variant ที่ไม่มีค่าเขียนแค่ชื่อ เช่น `Empty { }` รวมถึง `Ok { }` ของ `Result[void, E]`
  3. **ต้องครบทุกกรณี:** ขาด variant เป็น `E0215` พร้อมบอกชื่อที่ขาด; `else` รับที่เหลือและต้องอยู่ท้ายสุด; แขนซ้ำ หรือ `else` ที่ไม่มีอะไรเหลือให้รับ ก็เป็น error
  4. **เป็นคำสั่ง ไม่ใช่ค่า:** `x := match ...` ไม่ได้; ถ้าทุกแขน `return` ถือว่าฟังก์ชันคืนค่าครบแล้ว
  5. **ความปลอดภัย:** ค่าที่แกะออกมาสืบทอดกฎ arena (`E0209`) และ taint `zero_on_free` (`E0221`) จากค่าเดิม; คำนวณค่าที่ match ครั้งเดียว
  6. **ค่าที่ถือ container** เช่น `Result[Vec[i64], str]`: ในแขนอ่านได้อย่างเดียว ย้ายออกเป็น `E0204`; ระหว่างนั้นห้ามแก้หรือย้ายตัวแปรต้นทาง; ค่าชั่วคราวถูกคืนเมื่อจบ `match`
  7. **คำสงวน:** เพิ่ม `match`; `switch`/`case`/`default` ยังสงวนตามเดิม
- **ยังไม่ทำ:** match กับตัวเลข/`str`/`bool`, เงื่อนไขเสริม (guard), pattern ซ้อนชั้น, รวมหลาย variant ในแขนเดียว, การย้าย container ออกจาก payload (อนาคต `match move r { ... }`)
- **ผลเสียที่ยอมรับ:** โค้ดที่ตั้งชื่อตัวแปร `match` จะคอมไพล์ไม่ผ่าน

## D-029 — พิมพ์หลายค่า/ตัวเลข และแปลง `[]u8` เป็น `str`
- **สถานะ:** Accepted (ต่อยอด `D-022`, ปิด `KL-007`)
- **ตัดสินใจ:**
  1. **หลายค่าในครั้งเดียว:** `io.print`/`println`/`eprint` รับ 1 ค่าขึ้นไป พิมพ์ต่อกันโดยไม่เติมช่องว่าง; `println` ขึ้นบรรทัดใหม่ตอนท้าย
  2. **ชนิดที่รับ:** `str`, จำนวนเต็มทุกขนาด (`u8` พิมพ์เป็นตัวเลข) และ `bool`; ชนิดอื่นเป็น `E0202`
  3. **ลำดับ:** คำนวณทุกค่าจากซ้ายไปขวาให้เสร็จก่อนพิมพ์ชิ้นแรก จึงไม่มีข้อความค้างครึ่งบรรทัดเมื่อคำนวณพลาด
  4. **ไม่จอง heap ต่อค่า:** แปลงตัวเลขตอนเขียนออก และ JIT/AOT ต้องพิมพ์ตรงกันทุกไบต์
  5. **`text.from_utf8(buf []u8, start usize, end usize) Result[str, str]`:** แปลงไบต์ `start` ถึงก่อน `end`; ช่วงผิดหรือไม่ใช่ UTF-8 เป็น `Err` ไม่แทนที่หรือตัดทิ้งเงียบๆ
  6. **คัดลอกลง `@arena`:** เรียกนอก `@arena` เป็น `E0202` และ arena เต็มเป็น `E0910` เหมือน `arena_str`; การแก้ `buf` ทีหลังจึงไม่กระทบ `str`
  7. **ความปลอดภัย:** ผลลัพธ์ผูกกับ arena ที่ครอบอยู่ (`E0209`) และติด taint จากทั้ง arena นั้นและ `buf` (`E0221`)
- **ยังไม่ทำ:** พิมพ์ `f32`/`f64` (ต้องตกลงรูปแบบทศนิยมก่อน), จัดรูปแบบ, แปลงตัวเลขเป็น `str`, ต่อ `str` ด้วย `+`, ตัด slice แบบ `buf[a:b]`
- **ผลเสียที่ยอมรับ:** `from_utf8` ใช้พื้นที่ arena เพิ่มเท่าจำนวนไบต์ที่แปลงบวก NUL หนึ่งไบต์; ผู้ที่คุ้นกับ Go อาจคาดว่า `println` เติมช่องว่างระหว่างค่า (กฎของข้อความใน `Err` แก้ใน `D-036`)

## D-030 — รัน `vac-check` ใน GitHub CI ด้วยไบนารีที่ตรึงไว้
- **สถานะ:** Accepted (เสริม `D-011`)
- **เหตุผล:** `vac-check` รันแค่ในเครื่อง ถ้าลืมก็ไม่มีอะไรจับ; TesWayAiHa เป็น repo ส่วนตัวแต่ VexLang เป็นสาธารณะ จึงแจกเฉพาะไบนารี ไม่ต้องมี secret และ PR จาก fork รันได้
- **ตัดสินใจ:**
  1. **job แยก:** job `vac-check` ใน `verify.yml` รันคู่กับ `verify` ผ่าน `scripts/ci-vac-check.sh`
  2. **ที่มา:** ไบนารี static (`x86_64-unknown-linux-musl`) อยู่ใน GitHub Release ของ VexLang ใต้ tag `vac-check-<commit ของ TesWayAiHa>` พร้อม `LICENSE` (MIT)
  3. **ตรึงเวอร์ชัน:** tag และ sha256 อยู่ใน `scripts/ci-vac-check.sh`; ดาวน์โหลดไม่ได้หรือ sha256 ไม่ตรงคือไม่ผ่าน
  4. **commit ที่ใช้เทียบ:** PR ใช้ parent แรกของ merge commit; push เข้า `main` ใช้ `main` ก่อน push; branch อื่นใช้จุดที่แยกจาก `main`; หาไม่ได้หรือ `main` ถูก force push คือไม่ผ่าน
  5. **ผ่านเฉพาะ `PASS`:** `DENY` และ `NEEDS_HUMAN` คือไม่ผ่าน (การเปลี่ยนสเปกดู `D-035`); ref ที่ไม่มี commit ใหม่เทียบกับ `main` ไม่มีอะไรให้ตรวจ จึงผ่านพร้อมข้อความบอก
  6. **คงเดิม:** ยังต้องรัน `make vac-check` ในเครื่องตาม `D-011` และ `make verify` ไม่ดาวน์โหลดอะไร
- **วิธีออกไบนารีใหม่:** ใน clone สะอาดของ TesWayAiHa ที่ `$SRC` รัน `RUSTFLAGS="--remap-path-prefix=$SRC=/src --remap-path-prefix=$HOME=/home -C strip=symbols" cargo +1.100.1 build --release --locked --offline --target x86_64-unknown-linux-musl -p vac-check` ตรวจว่าไม่มีข้อมูลส่วนตัวติดไป อัปโหลด แล้วแก้ tag กับ sha256
- **ยังไม่ทำ:** `--lang vex` และ `--sandbox` ใน CI, การลงนามหลักฐาน, branch protection
- **ผลเสียที่ยอมรับ:** ไบนารีเป็นสาธารณะ; ต้องออก release ทุกครั้งที่อัปเดต; push เข้า `main` ตรงๆ ถูกจับหลังโค้ดเข้าไปแล้ว; PR แก้ workflow หรือสคริปต์นี้เองได้ จึงต้องอ่าน diff ของสองไฟล์นี้ก่อน merge

## D-031 — รูปแบบการพิมพ์ `f32`/`f64`
- **สถานะ:** Accepted (ต่อยอด `D-029`)
- **ตัดสินใจ:**
  1. **พิมพ์ได้ตรงๆ:** `io.print`/`println`/`eprint` รับ `f32`/`f64` ปนกับค่าชนิดอื่นได้
  2. **สั้นที่สุดที่ไม่เสียค่า:** ใช้จำนวนหลักน้อยที่สุดที่อ่านกลับแล้วได้ค่าเดิมในชนิดของตัวเอง เช่น `f32(0.1)` พิมพ์ `0.1`
  3. **มีจุดทศนิยมเสมอ:** `1.0` พิมพ์ `1.0`
  4. **เลขยกกำลัง:** ใช้เมื่อค่าสัมบูรณ์ตั้งแต่ 10^16 หรือเล็กกว่า 0.0001 (ไม่ใช่ศูนย์) เช่น `1e+17`, `1e-08`
  5. **ค่าพิเศษ:** `inf`, `-inf`, `NaN` (ไม่มีเครื่องหมาย) และ `-0.0`
  6. **ที่เดียว:** `formatFloat` ใน `rt/vexrt.zig` (`D-039`) ใช้ทั้ง `vex run` และ `vex build` และไม่จอง heap
  7. **`dbg` ใช้รูปแบบเดียวกัน** (`BUG-027`)
- **ยังไม่ทำ:** กำหนดจำนวนทศนิยม, แปลงทศนิยมเป็น `str`, เขียนเลขยกกำลังในโค้ด (`1e17` เป็น `E0104`)
- **ผลเสียที่ยอมรับ:** `0.1 + 0.2` พิมพ์ `0.30000000000000004` ตามค่าจริง; เลขยกกำลังที่พิมพ์ออกมาวางกลับในโค้ดไม่ได้; กำลังของ 2 บางค่าเคยยาวกว่าแบบสั้นที่สุดจริงหนึ่งหลัก ซึ่งหายไปเมื่อย้ายไป Zig (ต่างจากเดิม 49 จาก 3.0 ล้านค่าที่ลอง ทุกค่าสั้นลงและอ่านกลับได้ค่าเดิม)

## D-032 — ตัดช่วง `x[a:b]` และต่อข้อความด้วย `arena_str(a, b, ...)`
- **สถานะ:** Accepted (ต่อยอด `D-029`, `D-031`)
- **ตัดช่วง:**
  1. **`str` และ `[]T`:** `x[a:b]` คือตำแหน่ง `a` ถึงก่อน `b` เว้นขอบได้ (`x[a:]`, `x[:b]`, `x[:]`) และผลมีชนิดเดียวกับค่าเดิม
  2. **ไม่คัดลอก:** ผลชี้หน่วยความจำเดิม จึงไม่จองพื้นที่และใช้นอก `@arena` ได้
  3. **หน่วยของ `str` คือไบต์:** เหมือน `.len` และ `s[i]`
  4. **ช่วงผิดหยุดโปรแกรม:** เกินขอบเขตหรือ `a > b` เป็น `E0910` ทุก build
  5. **ห้ามตัดกลางตัวอักษร UTF-8:** เป็น `E0910` เพื่อให้ `str` ถูกต้องเสมอ
  6. **ความปลอดภัย:** สืบทอด region (`E0209`) และ taint (`E0221`) จากค่าเดิม และนับเป็นการเข้าถึงตัวแปรเดิมตอนตรวจ `inout` ซ้อนทับ (`E0204`)
  7. **ไม่ใช่เป้าหมายของ `=` หรือ `inout`:** `x[a:b] = y` เป็น `E0151` ส่วน `f(inout x[a:b])` ดู `D-034`
- **ต่อข้อความ:**
  8. **รับหลายค่า:** `arena_str` รับชนิดและใช้รูปแบบเดียวกับ `io.println` จึงแปลงตัวเลขเป็น `str` ได้ด้วย
  9. **จองครั้งเดียว:** คำนวณทุกค่าและความยาวรวมก่อน แล้วจองพอดีบวก NUL ท้าย
  10. **ความปลอดภัย:** ถ้ามีค่าใดติด taint ผลก็ติดด้วย
  11. **ไม่มี `"a" + "b"`:** ซ่อนการจองหน่วยความจำ จึงเป็น `E0202` ที่แนะนำ `arena_str`
- **ยังไม่ทำ:** กำหนดจำนวนทศนิยมหรือเติมศูนย์, ตัวต่อข้อความที่ขยายได้, ค้นหา/แทนที่/แยกข้อความ
- **ผลเสียที่ยอมรับ:** แก้ค่าเดิมแล้วช่วงที่ตัดไว้เปลี่ยนตาม (เหมือน `c := buf`); ช่วงของ `str` ไม่มี NUL ท้าย ต้องผ่าน `arena_str` ก่อนส่ง `.ptr` ให้ C; ต่อข้อความในลูปใช้พื้นที่จนกว่าจะจบ `@arena`

## D-033 — เก็บค่าจากพารามิเตอร์อื่นลงใน slice ต้องประกาศ `inout`
- **สถานะ:** Accepted (ต่อยอด `D-016`, ปิดช่องโหว่ข้ามฟังก์ชันที่เหลือจาก `BUG-028`)
- **ตัดสินใจ:**
  1. **ต้องใช้ `inout`:** ฟังก์ชันที่เก็บค่าที่มีอายุ (`str`, `[]T`, pointer หรือ struct/enum ที่มีของเหล่านี้) ลงในหน่วยความจำของพารามิเตอร์ `b` โดยค่านั้นมาจากพารามิเตอร์อื่น ต้องประกาศ `inout b` ไม่เช่นนั้นเป็น `E0209`
  2. **ไม่ต้องใช้ `inout`:** ตัวเลขและ `bool`, ข้อความคงที่ และการย้ายสมาชิกภายใน slice เดียวกัน (สลับ, เรียงลำดับ)
  3. **ตามผ่านชื่ออื่น:** ชื่อที่สอง, ช่วง, ค่าคืนของฟังก์ชัน, slice ชั่วคราว และการส่งต่อเป็น `inout` นับเป็นหน่วยความจำเดิม
  4. **struct ดูทีละฟิลด์:** `p.b[0] = p.s` ต้องใช้ `inout p` เพราะสองฟิลด์อาจมาจากคนละ arena; `n[0][0] = n[1][0]` ก็เช่นกัน
  5. **ผู้เรียก:** กฎ `inout` ของ `D-016` ตรวจอายุที่จุดเรียก จึงยังตรวจทีละฟังก์ชัน
  6. **`os.args()`** อยู่ตลอดโปรแกรม จึงเก็บค่าจากพารามิเตอร์ลงไปไม่ได้
- **ทางที่ไม่เลือก:** วิเคราะห์ข้ามฟังก์ชัน (ขัด `D-016` และแก้ในฟังก์ชันหนึ่งทำให้ผู้เรียกพังได้); ห้ามส่ง slice ชั้นนอกคู่กับข้อความชั้นใน (ปฏิเสธโค้ดปกติ เช่น `contains(words, key)`)
- **ผลเสียที่ยอมรับ:** (ช่วงและ raw pointer แก้ใน `D-034`) เมื่อฟังก์ชันรับ `inout a` คู่กับ `b` ถือว่า `a` อาจชี้ `b` หลังจากนั้น

## D-034 — `inout` กับช่วงของ slice และ raw pointer
- **สถานะ:** Accepted (แก้ `D-032` ข้อ 7 และข้อยกเว้น raw pointer ของ `D-033`)
- **ตัดสินใจ:**
  1. **ส่งช่วงได้ตรงๆ:** `put(inout words[0:2], s)` คอมไพเลอร์เก็บช่วงไว้ในตัวแปรชั่วคราวระหว่างการเรียก สมาชิกที่แก้คือของเดิม
  2. **เงื่อนไขเท่ากับส่งทั้งตัว:** `words` ต้องแก้ไขได้ (`E0205`), อายุ (`E0209`) และการเข้าถึงซ้อนทับ (`E0204`) ตรวจจาก `words`; ช่วงผิดเป็น `E0910`; ช่วงของ `str` เป็น `E0205`
  3. **raw pointer ใช้กฎเดียวกับ slice:** `func set(p *mut str, s str)` ที่ทำ `*p = s` ต้องประกาศ `inout p` แม้อยู่ใน `unsafe`; ผู้เรียกเขียน `var q = &words[0]` แล้ว `set(inout q, s)`
- **ผลเสียที่ยอมรับ:** ถ้าฟังก์ชันกำหนดค่าใหม่ให้พารามิเตอร์ทั้งตัว (`b = b[1:]`) มีผลกับตัวแปรชั่วคราวเท่านั้น; pointer ที่ได้จากฟังก์ชัน C ไม่รู้ที่มา จึงใช้อายุของตัวแปรที่ถือมันไว้

## D-035 — อนุมัติการเปลี่ยนสเปกบน GitHub
- **สถานะ:** Accepted (แก้ `D-030` ข้อ 5)
- **เหตุผล:** commit ที่ตั้งใจเปลี่ยนสเปก (`Spec-Change:`) ทำให้ CI แดงเสมอ จึงแยกไม่ออกจากของที่พังจริง
- **ตัดสินใจ:**
  1. **`PASS`** เขียวทันที; **`DENY`** แดงเสมอ
  2. **`NEEDS_HUMAN` ที่กดอนุมัติได้:** เฉพาะที่ประกาศ `Spec-Change:` และผ่านทุกชั้นที่บล็อกได้ จะรอที่ job `approve-spec-change` จนผู้อนุมัติของ environment `spec-change` กดอนุมัติ; กดปฏิเสธคือแดง
  3. **ตรวจไม่ครบคือแดง:** `NEEDS_HUMAN` แบบอื่นไม่ใช่เรื่องที่คนกดผ่านแทนการตรวจได้ (`P1`)
  4. **ต้องมีผู้อนุมัติจริง:** GitHub สร้าง environment ที่ไม่มีให้เองและปล่อยผ่านทันที สคริปต์จึงตรวจว่าตั้ง Required reviewers แล้ว ไม่เช่นนั้นแดง
  5. **`main` แยกกลุ่ม concurrency ตาม commit:** รอบที่รออนุมัติไม่ขวางรอบถัดไป
- **ตั้งค่าครั้งเดียว:** Settings → Environments → New environment ชื่อ `spec-change` → Required reviewers → ใส่ผู้อนุมัติ (ถ้าผู้ push อนุมัติเอง อย่าเปิด Prevent self-review)
- **ผลเสียที่ยอมรับ:** ถ้า push เข้า `main` ตรงๆ การอนุมัติเกิดหลังโค้ดเข้าไปแล้ว

## D-036 — error ที่ออกจากฟังก์ชันใช้กฎเดียวกันทุกทาง
- **สถานะ:** Accepted (แก้ `D-016` ข้อ 1 และผลเสียของ `D-029`; ปิด `BUG-030`)
- **ตัดสินใจ:**
  1. **`?` เท่ากับ `return Err(..)`:** ถ้า error อาจชี้หน่วยความจำใน `@arena` หรือตัวแปรของฟังก์ชัน `x := f(s)?` เป็น `E0209` เหมือน `match` แล้ว `return Err(e)`
  2. **ดูจากชนิด:** ผลของฟังก์ชันชี้ของอาร์กิวเมนต์ได้เมื่อมีชนิดที่ถือหน่วยความจำร่วมกัน เช่น `f(b []u8) Result[i64, str]` คืนข้อความจาก `b` ไม่ได้เพราะต้องคัดลอกก่อน จึงไม่ถูกปฏิเสธ
  3. **ไม่แน่ใจคือปฏิเสธ:** raw pointer, `extern` และชนิดที่ไม่รู้จักถือว่าชี้ได้เสมอ (`P1`)
  4. **error ของ std เป็นข้อความคงที่:** `text.from_utf8`, `io.read_line`, `Get`/`get` ฯลฯ ส่งต่อได้ทั้งด้วย `?` และ `match` เมื่อใช้กับการเรียกโดยตรง
- **วิธีแก้โค้ดที่ติด:** ใช้ `match` แล้วคืนข้อความคงที่ หรือให้ผู้เรียกเป็นคนเปิด `@arena`
- **ผลเสียที่ยอมรับ:** ฟังก์ชันที่รับ `str` จาก arena แล้วคืน error เป็นข้อความคงที่เสมอยังติด `E0209` เพราะ checker ดูเฉพาะหัวฟังก์ชัน; เก็บ `r := text.from_utf8(..)` ก่อนแล้วค่อย `r?` ก็ยังติด

## D-037 — กฎอายุหน่วยความจำฉบับเดียว
- **สถานะ:** Accepted (รวม `D-004`, `D-016`, `D-033`, `D-034`, `D-036`)
- **เหตุผล:** `BUG-028`–`BUG-030` เป็นช่องโหว่แบบเดียวกันที่พบทีละทางออก เพราะไม่มีกฎรวมและไม่มีเทสต์ที่ไล่ครบทุกทาง
- **ตัดสินใจ:**
  1. **กฎเดียว:** ค่าต้องไม่ไปอยู่ในที่ที่อยู่นานกว่าหน่วยความจำที่ค่านั้นชี้ รายละเอียดอยู่ใน `docs/spec/04-lifetimes.md`
  2. **ทุกทางออกใช้การตรวจเดียวกัน:** ออกจากฟังก์ชัน, เก็บลงที่อื่น และส่งให้ฟังก์ชันที่อาจเก็บไว้
  3. **ตารางเทสต์:** `lifetime_matrix.rs` ไล่ทุกชนิด × เส้นทาง × ทางออก แต่ละกรณีมีคู่ปลอดภัยที่ต่างกันแค่ค่าเริ่มต้น
  4. **ฟีเจอร์ใหม่ต้องเพิ่มแถวก่อน merge** ถ้าเพิ่มชนิดที่ชี้หน่วยความจำได้หรือเพิ่มทางออก
  5. **โค้ดมีแหล่งเดียว:** อายุของทุกค่ามาจาก `Sources` ใน `provenance.rs` ซึ่งแยกทีละชั้น และทุกทางออกถามคำถามเดียวคือ `Sources::escaping(อายุของปลายทาง)`; ไม่มีป้าย region หรือป้าย `&local` แยกต่างหากอีก; การตามข้อมูลลับ (`zero_on_free`) แยกไว้ตามเดิมเพราะตามถึงตัวเลขด้วย
- **ทางที่ไม่เลือก:** เขียน lifetime แบบ `'a` (ขัด `D-004`); วิเคราะห์ข้ามฟังก์ชัน (แก้ฟังก์ชันหนึ่งแล้วผู้เรียกอาจพัง)
- **ผลเสียที่ยอมรับ:** ฟังก์ชันที่รับ `str` แต่คืนข้อความคงที่เสมอยังติด `E0209`

## D-038 — `'a'`, `0o755` และ `+=`
- **สถานะ:** Accepted
- **เหตุผล:** `vexctl` ต้องเขียน `b == 45` แทน `-`, `mkdir("target", 493)` แทนสิทธิ์ 755 และ `i = i + usize(1)`
- **ตัดสินใจ:**
  1. **`'a'` คือ 1 ไบต์ ชนิด `u8`** ตรงกับ `s[i]`; รับ ASCII หนึ่งตัวหรือ `\n` `\r` `\t` `\0` `\\` `\'` `\xNN`; `'ก'`, `''`, `'ab'` เป็น `E0103` พร้อมบอกให้ใช้ `"..."`
  2. **`0o755` คือฐานแปด** ใช้ `o` ตัวเล็กเท่านั้น; จำนวนเต็มที่ขึ้นต้นด้วย `0` เช่น `0755` เป็น `E0104` เพราะเดิมได้ 755 ฐานสิบแบบเงียบๆ
  3. **`x op= y`** ใช้กับ `+ - * / % & | ^ << >> +% -% *%`; ตรวจเหมือน `x = x op y` ทุกข้อ แต่หาตำแหน่งครั้งเดียว ลำดับคือ ตำแหน่ง → ค่าเดิม → ฝั่งขวา; เป็นคำสั่ง ไม่ใช่นิพจน์
- **ทางที่ไม่เลือก:** `'a'` เป็นตัวเลขไม่มีชนิด (`x := 'a'` จะเป็น `i64`); ชนิด `char` แบบ Unicode; `i++`; แปลง `+=` เป็น `x = x + y` ตรงๆ (`b[next()] += 1` จะเรียก `next()` สองครั้ง)
- **ผลเสียที่ยอมรับ:** โค้ดที่เขียนเลขฐานสิบนำหน้าด้วย `0` คอมไพล์ไม่ผ่าน

## D-039 — runtime ชุดเดียวเขียนด้วย Zig
- **สถานะ:** Accepted (ย้ายครบแล้ว รวม `io.read_line`, `os`, `clock` และ `net` ที่ข้อ 5 ไม่ได้จัดกลุ่มไว้; C เหลือเฉพาะ `main` ที่เรียก `__vex_rt_main`)
- **เหตุผล:** `vex run` ใช้ runtime ภาษา Rust ส่วน `vex build` ใช้ภาษา C จึงต้องเขียนทุกอย่างสองครั้งและเพี้ยนจากกัน (`BUG-012`, `BUG-018`, `BUG-019`, `BUG-020`, `BUG-027`)
- **ตัดสินใจ:**
  1. **Zig ชุดเดียว:** JIT ลิงก์ static library ตรง ส่วน `vex build` ใช้ไฟล์เดียวกันที่ฝังมากับตัว `vex`; สร้างด้วย `ReleaseSafe` เพื่อให้หยุดเมื่อเข้าถึงเกินขอบเขต (`P1`)
  2. **ตรึง Zig 0.17.1** และตรวจ sha256 ก่อนใช้; CI กับเครื่องพัฒนาใช้เวอร์ชันเดียวกัน; ใช้ `std` ของ Zig เท่าที่จำเป็นเพราะยังไม่ถึง 1.0
  3. **ส่วนที่ต่างกันอยู่ชั้นเดียว:** วิธีหยุดเมื่อ panic, ที่เก็บสถานะ และนาฬิกาจำลองของ `vex test`
     - ทำแล้วสำหรับ panic: `vex run` ลงทะเบียนตัวรับรายงานผ่าน `__vex_rt_begin` ส่วนโปรแกรมจาก `vex build` ไม่มีตัวรับ จึงพิมพ์แล้วจบทันที
     - `os.args()`: ตัวแรกคือตัวโปรแกรม ซึ่ง `vex run` ใช้ไฟล์ `.vex`; `vex run app.vex -- a b` ส่ง `a`, `b` ให้โปรแกรม
  4. **เทสต์เทียบมาก่อน:** รันโปรแกรมเดียวกันทั้ง `vex run` และ `vex build` แล้วเทียบ stdout, stderr และ exit code
  5. **ย้ายทีละกลุ่ม:** ข้อความ → การพิมพ์ → `Vec`/`Map`/`SlotMap` → arena → panic กับ trace; แต่ละกลุ่มลบโค้ด Rust และ C ของตัวเองใน commit เดียวกัน
  6. **ฟังก์ชัน runtime ใหม่ห้ามเขียนสองชุด** และ backend อื่น เช่น LLVM ต้องใช้ชุดนี้
- **หลักฐาน:** ต้นแบบย้าย 20 ฟังก์ชัน ผ่านเทสต์ครบ 262 ตัว ไลบรารี 51 KB; ทศนิยมต่างจากเดิม 50 จาก 1.2 ล้านค่าที่ลอง ตัวอย่างที่ดูสั้นลงหนึ่งหลักและอ่านกลับได้ค่าเดิม ตรงกับข้อจำกัดเรื่องกำลังของ 2 ที่ `D-031` ยอมรับไว้
- **การติดตั้ง:** `make setup-zig` ดาวน์โหลดและตรวจ sha256 ลง `~/.cache/vexlang`; `build.rs` ไม่ต่อเน็ตและรับเฉพาะเวอร์ชันที่ตรึงไว้
- **ข้อยกเว้นของ `D-014`:** อนุมัติ `build.rs` เฉพาะ `crates/vex-backend-cranelift/build.rs`
- **ทางที่ไม่เลือก:** Rust `no_std` (ไลบรารีต้นแบบราว 5 MB); Rust แบบมี `std` (โปรแกรมที่สร้างใหญ่ราว 1.9 MB); C ชุดเดียว (ไม่มีการตรวจขอบเขต)
- **ผลเสียที่ยอมรับ:** ผู้คอมไพล์ `vex` ต้องมี Zig (แตกแล้วราว 400 MB); vac-check ไม่ตรวจการลดความเข้มงวดในโค้ด Zig จึงต้องพึ่งเทสต์เทียบ; การเพิ่มหรือแก้ `build.rs` ทำให้ vac-check เป็น `NEEDS_HUMAN`; `vex build` ยังต้องมี `cc` เพื่อลิงก์

## D-040 — LLVM Release Backend (Textual IR + `clang`, Full DWARF, Cross-Compilation via Zig)
- **สถานะ:** Accepted (Phase 4)
- **ตัดสินใจ:**
  1. **Textual LLVM IR + `clang` แทน `inkwell`/`llvm-sys`:** `crates/vex-backend-llvm` สร้างข้อความ LLVM IR แบบ opaque pointers (`ptr`, รองรับ LLVM 15–23) แล้วคอมไพล์ด้วย `clang -O3` (dev: `-O0`) และลิงก์กับ `libvexrt.a` ชุดเดียวกับ Cranelift (`D-039`); คง `#![forbid(unsafe_code)]`, 0 external Rust crates และไม่มี `build.rs` เพิ่ม (`D-012`, `D-014`)
  2. **DWARF เต็มรูปแบบ (`vex build --release --debug`):** ออก metadata `!DICompileUnit`, `!DISubprogram`, `!DILocation`, `!DILocalVariable` และ `!DICompositeType` (`vex_str`/`vex_slice`/struct/Result/enum) พร้อม `call void @llvm.dbg.declare(...)` เพื่อให้ใช้งานได้ทั้งบน LLVM 18 (CI Ubuntu 24.04) และ LLVM 23; แนบ `!dbg` ให้ `@__vex_entry()` ด้วยเพื่อไม่ให้ LLVM ลบ debug unit เมื่อ inline `main`
  3. **Cross-Compilation (`vex build --release --target <triple>`):** รองรับ 6 target 64-bit ตรงกับ `crates/vex-backend-cranelift/build.rs` (`x86_64`/`aarch64` × `linux-gnu`/`linux-musl`/`apple-darwin`); คอมไพล์ `.ll` ด้วย `clang --target=<llvm_triple> -fPIC -c`, คอมไพล์ `rt/vexrt.zig` (ดึงจาก `RUNTIME_ZIG_SOURCE` ของ `vex-backend-cranelift` โดยไม่คัดลอกซ้ำ) ด้วย Zig เวอร์ชันที่ตรึงไว้ (`RUNTIME_ZIG_VERSION = "0.17.1"`) และลิงก์ด้วย `zig cc -target <zig_target>` โดยเก็บ cache ถาวรไว้ที่ `$XDG_CACHE_HOME/vexlang/zig-cross-cache` (หรือ `~/.cache/vexlang/zig-cross-cache`)
  4. **Fail-Closed CLI (`P1`):** `--debug` ใช้ได้เฉพาะกับ `vex build`; `--target` ใช้ได้เฉพาะกับ `vex build --release` และตรวจรายชื่อ target ทันที (`E0001`); ไม่พบ `clang`/Zig หรือเวอร์ชัน Zig ไม่ตรงคืน `E0402`
  5. **Baseline Runtime Benchmark:** เพิ่ม `scripts/bench-runtime.sh` (มี `--self-test` ตาม `P5`, ตรวจ checksum ทุก workload) และบันทึกผลจริงเทียบ Cranelift dev vs LLVM `-O3` vs `clang -O3` ใน [phase4.md](../benchmarks/phase4.md)
- **ทางที่ไม่เลือก:** ใช้ `inkwell`/`llvm-sys` (ผูกเวอร์ชัน LLVM เฉพาะเครื่องและเพิ่ม `unsafe` + dependency หนัก); ใช้ `zig cc -x ir` (Zig cc ไม่รองรับ `-x ir`)
- **ผลเสียที่ยอมรับ:** ต้องมี `clang` ในเครื่องสำหรับ `--release` และต้องมี Zig `0.17.1` สำหรับ `--target` (cross-compile รอบแรกสร้าง sysroot cache); บน CI Linux ตรวจ cross-build `aarch64-linux-musl` จาก header ELF64 ได้ แต่ยังไม่ได้รันไบนารี AArch64 จริง (ใช้ `x86_64-linux-musl` รันจริงแทน)

## D-041 — Structured Concurrency: Lexical Scoped OS Threads (`@scope`, `spawn`, `Task[T]`, Bounded `Channel[T]`)
- **สถานะ:** Accepted (สเปก Phase 4 — [05-concurrency.md](../spec/05-concurrency.md))
- **ตัดสินใจ:**
  1. **โมเดลหลักเป็น Lexical Scoped OS Threads:** ใช้ `@scope { ... }` / `@scope(tok) { ... }` (directive แบบเดียวกับ `@arena` เพื่อไม่ยึด `scope` เป็น keyword) และเพิ่ม keyword เดียวคือ `spawn` รับเฉพาะการเรียกฟังก์ชันตรงๆ คืน `Task[T]` ซึ่งต้อง join จบครบก่อนออกจาก `@scope` (ห้าม detached/orphan thread และห้าม kill thread กลางคัน)
  2. **Data-Race Safety แบบ $O(n)$ ต่อยอด `D-004`:** ถือว่าทุก `spawn` และโค้ดตัวแม่หลังจุด `spawn` ทำงานพร้อมกันจนจบ `@scope`; `let` อ่านร่วมได้, `inout` ซ้อนทับเป็น `E0204` (รวม slice root เดียวกันแบบ conservative), `move` ทำให้เป็น `Moved` (`E0208`), raw pointer นอก `unsafe` เป็น `E0251`, และ `Channel[T]` เป็น built-in เดียวที่แชร์แบบ interior-synchronized `let` ข้าม `spawn` ได้ใน v1
  3. **`@arena`, Lifetimes & `INH-002`:** อ่าน `let` จาก `@arena` ชั้นนอกได้ฟรี แต่ห้ามจองจาก `@arena` ชั้นนอกใน child task (bump pointer เป็น `threadlocal`); `Task[T]` และ `CancelToken` ผูกอายุกับ `@scope` (`E0209`); `t.join()` สืบทอดอายุตาม [04-lifetimes.md](../spec/04-lifetimes.md) §3; taint `zero_on_free` ส่งต่อข้าม `spawn`/`join`/`Channel` (`E0221`); ต้องเพิ่มแถวใหม่ใน `lifetime_matrix.rs` ก่อน merge โค้ด M1/M2
  4. **Cleanup, Cancellation & Runtime (`D-039`):** ออกก่อนกำหนดหรือ child panic ตั้ง atomic cancel flag, รอทุก child จบและรัน `defer` → `@arena` (`zero_on_free`) ของตัวเองครบ แล้วค่อยส่งต่อ panic แรกกลับ parent (ตรงกันทั้ง JIT/AOT/`vex test`); การ `move` container ข้าม thread ต้อง detach/reattach node ของ `threadlocal var live` ใน `rt/vexrt.zig`; `Channel[T]` เป็น bounded เท่านั้น (`chan_new(cap)`, `cap > 0`, Zero Hidden Allocation)
  5. **แบ่งเป็น 2 Milestone:** **M1** (`@scope`, `spawn`, `Task[T]`, exclusivity, `Live` transfer, child-panic parity) และ **M2** (`CancelToken`, bounded `Channel[T]`)
- **ทางที่ไม่เลือก:** M:N green-thread scheduler + epoll/kqueue (ต้องสร้าง runtime/non-blocking I/O ขนาดใหญ่ใน `vexrt.zig` และจัดการ allocation ของ stack/frame); `async`/`await` (แบ่งสีฟังก์ชัน); detached thread (ขัดกับความปลอดภัยของ `@arena` และ `defer`); unbounded channel (ขัด Zero Hidden Allocation)
- **ผลเสียที่ยอมรับ:** เหมาะกับ CPU-bound parallelism และ I/O หลักสิบ–หลักร้อย OS threads ไม่ใช่ระดับแสน connections แบบ goroutine; slice ช่วงไม่ซ้อนทับของตัวแปรเดียวกันยังส่ง `inout` ข้าม `spawn` พร้อมกันไม่ได้ใน v1 (`E0204`)

## D-042 — `~x` กลับบิตของจำนวนเต็ม
- **สถานะ:** Accepted
- **เหตุผล:** ภาษามี `&`, `|`, `^`, `<<`, `>>` แต่ไม่มีตัวกลับบิต โค้ด bitmask เช่น N-Queens จึงต้องเขียน `full ^ (full & x)` แทน `full & ~x` และ `~` คืน `E0105`
- **ตัดสินใจ:**
  1. **ไวยากรณ์:** `~` เป็น token 1 ตัวอักษร ใช้เป็น unary นำหน้าเท่านั้น ระดับเดียวกับ `-`, `!`, `*`, `&` (ระดับ 6 ใน [01-mvp.md](../spec/01-mvp.md) §3.3); `~a & b` คือ `(~a) & b`, `~a.b` คือ `~(a.b)` และ `~~x` ใช้ได้
  2. **ชนิด:** รับ `i8`–`i64`, `u8`–`u64`, `isize`, `usize` และคืนชนิดเดิม; `bool`, `f32`, `f64` และชนิดอื่นเป็น `E0202` (`invalid_unary_op`) โดย `bool` ต้องบอกให้ใช้ `!`
  3. **ความหมาย:** กลับทุกบิตตามความกว้างของชนิด เท่ากับ `x ^ M` เมื่อ `M` เป็น 1 ทุกบิต; ไม่มี overflow และไม่ panic ผลจึงเหมือนกันทั้ง dev และ `--release`
  4. **ตัวเลขที่ยังไม่มีชนิด:** `~5` รับชนิดจากบริบทเหมือน `5` ไม่ว่าอยู่ฝั่งใดของตัวดำเนินการ และตรวจช่วงของ `5` ก่อนกลับบิต; ไม่มีบริบทเป็น `i64`
  5. **IR:** แปลงเป็น `BitXor` กับค่าคงที่ ไม่เพิ่มคำสั่ง IR จึงไม่ต้องแก้ verifier และ backend ทั้งสองตัว

  | โค้ด | ผล |
  |---|---|
  | `var a u8 = 5` แล้ว `~a` | `250` |
  | `var b i8 = 5` แล้ว `~b` | `-6` |
  | `var m u8 = ~0` | `255` |
  | `a & ~0x0f` และ `~0x0f & a` เมื่อ `a` เป็น `u8` | ใช้ `~0x0f` เป็น `u8` (`240`) |
  | `x := ~0` | `-1` ชนิด `i64` |
  | `var m u8 = ~0x1ff` | `E0202` เพราะ `0x1ff` เกิน `u8` |
  | `~true`, `~1.5` | `E0202` |
  | `a ~ b`, `a ~= b` | parse error |

- **ทางที่ไม่เลือก:** `^x` แบบ Go (อ่านสับสนกับ XOR); `!x` กับจำนวนเต็มแบบ Rust (ปนกับตรรกะ `bool`); ตัวดำเนินการ `&^` แบบ Go (`a & ~b` สั้นพอแล้ว); ฟังก์ชันใน `std`; คำสั่ง `UnaryBitNot` ใน IR (backend ยุบ XOR กับค่าคงที่ให้อยู่แล้ว)
- **ผลเสียที่ยอมรับ:** `x := ~0` ได้ค่าลบ ผู้ที่ต้องการ mask แบบ unsigned ต้องระบุชนิด
- **ขอบเขตงาน:** แก้ 01-mvp §2.5 และ §3.3; `vex-lexer`, `vex-parser`, `vex-sema` (ชนิดและ ownership), `vex-ir` (lower), `vex fmt` (ติดกับตัวถูกดำเนินการ) และ `vex guide`; เทสต์ทุกแถวในตารางทั้ง `vex run`, `vex build` และ `--release` ครบทุกความกว้างของชนิด

## D-043 — อ่าน `a.len` คู่กับ `inout a` ในการเรียกเดียวกันได้
- **สถานะ:** Accepted
- **เหตุผล:** `sift(inout a, i, a.len)` ได้ `E0204` ต้องเขียน `n := a.len` ก่อนทุกครั้ง พบบ่อยในโค้ดเรียงลำดับ ทั้งที่ `a.len` เป็น `usize` ซึ่งถูกคัดลอกก่อนเริ่มฟังก์ชัน จึงไม่มีทาง alias และ `push(inout v, v.len())` ของ `Vec` ก็ผ่านอยู่แล้ว
- **ตัดสินใจ:**
  1. **กฎ:** การอ่าน `P.len` เมื่อ `P` เป็น `[]T` หรือ `str` ไม่นับเป็นการซ้อนทับกับ `inout` ของอาร์กิวเมนต์อื่นในการเรียกเดียวกัน ไม่ว่าอยู่ก่อนหรือหลัง และอยู่ในนิพจน์ได้ เช่น `a.len - 1`, `id(a.len)`
  2. **ลำดับ:** คำนวณอาร์กิวเมนต์จากซ้ายไปขวาครบทุกตัวก่อนเรียก `a.len` จึงเป็นความยาวก่อนฟังก์ชันเริ่มเสมอ
  3. **ดูจากชนิด ไม่ใช่ชื่อ:** ฟิลด์ชื่อ `len` ของ `struct` ยังเป็น `E0204`; ถ้าหาชนิดของ `P` ไม่ได้ให้ปฏิเสธ (`P1`)
  4. **ที่ไม่เปลี่ยน:** `move` คู่กับ `.len`, `spawn f(inout a, a.len)` และการอ่าน `a.len` ขณะที่ task อื่นถือ `inout a` ยังเป็น `E0204` ตาม [05-concurrency.md](../spec/05-concurrency.md) §3

  | โค้ด | ผล |
  |---|---|
  | `f(inout a, a.len)`, `g(a.len, inout a)`, `f(inout a, a.len - 1)` | ใช้ได้ |
  | `f(inout p.s, p.s.len)`, `k(inout a[0], a.len)`, `f(inout a, a[1:3].len)` | ใช้ได้ |
  | `f(inout a, shrink(inout a))` | `E0204` เพราะมี `inout a` สองตัว |
  | `view(inout a, a)`, `view(inout a, a[1:2])` | `E0204` เพราะชี้หน่วยความจำเดียวกัน |
  | `e(inout a, a[1])`, `h(inout p, p.x)`, `k(inout x, x)` | `E0204` เหมือนเดิม |
  | `h(inout p, p.len)` เมื่อ `len` เป็นฟิลด์ของ `struct` | `E0204` เหมือนเดิม |

- **ทางที่ไม่เลือก:** อนุญาตการอ่านตัวเลขทุกแบบ เช่น `f(inout p, p.x)` ปลอดภัยด้านหน่วยความจำเหมือนกัน แต่ขัดกับ 02-safety §4.3 และเทสต์ `exclusivity_prefix_overlap.vex` ที่ล็อก `E0204` ไว้ และซ่อนว่าค่าที่ส่งเป็นค่าก่อนแก้; ให้คอมไพเลอร์สร้างตัวแปรชั่วคราวให้เอง (ผลเหมือนข้อ 1 แต่กฎอธิบายยากกว่า)
- **ผลเสียที่ยอมรับ:** กฎ `E0204` มีข้อยกเว้นหนึ่งข้อ และถ้าฟังก์ชันย่อ `a` ค่าความยาวที่ส่งไปจะเป็นค่าเดิม ซึ่งเหมือนกับ `n := a.len` ในปัจจุบัน และการเข้าถึงเกินขอบเขตยังถูกตรวจ
- **ขอบเขตงาน:** `vex-sema` (`ownership.rs` จุดตรวจ `E0204` ของการเรียก), 02-safety §4.3, `vex guide` และเทสต์ทุกแถวในตารางพร้อมกรณี `move` กับ `spawn`; ไม่แตะ IR และ backend

## D-044 — `v.pop()` เอาตัวท้ายของ `Vec` ออก
- **สถานะ:** Accepted
- **เหตุผล:** `Vec` มีแค่ `push`, `get`, `len` จึงใช้เป็น stack ไม่ได้ โค้ดที่ต้องใช้ stack ต้องจอง slice และนับตำแหน่งเอง
- **ตัดสินใจ:**
  1. **รูปแบบ:** `v.pop()` ไม่รับอาร์กิวเมนต์ คืน `Result[T, str]`; มีสมาชิกได้ `Ok(ตัวท้าย)` และ `len` ลดลง 1; ว่างได้ `Err("vec is empty")` โดย `v` ไม่เปลี่ยน ไม่ panic ทั้ง dev และ `--release`
  2. **การแก้ไข:** `pop` เป็นการแก้ `v` เหมือน `push` ต้องเรียกบน `var` หรือพารามิเตอร์ `inout` ไม่เช่นนั้นเป็น `E0205`
  3. **ค่าที่ได้:** เป็นสำเนา ใช้ต่อได้แม้ `v` จะ `push` ทับหรือถูกคืนแล้ว; ถ้า `T` เป็น `str`, slice หรือ pointer ให้ถือที่มาเดียวกับ `get` จึงออกนอก `@arena` ไม่ได้ (`E0209`); `Vec` เก็บค่าที่เป็นเจ้าของ container ไม่ได้อยู่แล้ว จึงไม่มีการคืนซ้ำ
  4. **ลำดับ:** ทำงานจากซ้ายไปขวา `v.pop()? - v.pop()?` คือตัวท้ายลบตัวรองท้าย
  5. **Exclusivity:** นับเป็นการเขียน `v` ดังนั้น `f(inout v, v.pop())` เป็น `E0204` และห้าม `pop` ขณะที่ `spawn` ยังยืม `v` อยู่ใน `@scope`
  6. **หน่วยความจำ:** ไม่ย่อความจุ `push` ครั้งถัดไปใช้ที่เดิม

  | โค้ด | ผล |
  |---|---|
  | `push(1)`, `push(2)` แล้ว `v.pop()?` | `2` และ `v.len()` เป็น `1` |
  | `v.pop()` เมื่อว่าง | `Err("vec is empty")` |
  | `match v.pop() { Ok(x) { v.push(x) } Err(_) {} }` | ใช้ได้ |
  | `v.push(v.pop()? + v.pop()?)` | ใช้ได้ |
  | `v.pop()` โดยไม่ใช้ผล | ใช้ได้ เหมือน `v.get(i)` |
  | `v.pop()` เมื่อ `v` เป็น `:=` หรือพารามิเตอร์ `let` | `E0205` |
  | `v.pop(1)` | `E0202` |
  | `f(inout v, v.pop())` | `E0204` |
  | `spawn read(v)` แล้ว `v.pop()` ใน `@scope` เดียวกัน | `E0204` |

- **ต้องแก้ก่อน:** ตอนนี้ `spawn read(v)` แล้ว `v.push(x)` ผ่าน `vex check` เพราะตัวตรวจนับ `push`, `Map.insert` และ `SlotMap.Insert` เป็นการอ่าน ขัดกับ [05-concurrency.md](../spec/05-concurrency.md) §3 และโปรแกรมทดสอบล้มด้วย segfault จากการอ่านที่ที่ถูกคืนแล้ว ให้แก้เป็นบั๊กแยก แล้ว `pop` ใช้กฎเดียวกัน
- **ทางที่ไม่เลือก:** panic เมื่อว่าง (ต้องเช็ก `len` เองทุกครั้ง และไม่เหมือน `get`); คืน `T` กับ `bool` แบบ Go (ภาษาไม่มีการคืนหลายค่า และลืมเช็กได้); เพิ่มชนิด `Option[T]` (ใหญ่เกินงานนี้); เพิ่ม `Stack[T]` แยก; เพิ่ม `last`, `clear`, `truncate` พร้อมกัน (`v.get(v.len() - 1)` ใช้แทน `last` ได้ ที่เหลือรอให้มีคนใช้จริง)
- **ผลเสียที่ยอมรับ:** ต้องเขียน `?` หรือ `match` แม้รู้ว่าไม่ว่าง; การไม่ใช้ผลของ `pop` ไม่มีคำเตือน; มีคำสั่ง IR เพิ่มหนึ่งตัว
- **ขอบเขตงาน:** `vex-sema` (ชนิด, การเขียน, ที่มา), `vex-ir` (`VecPop` และ verifier), backend ทั้งสองตัว, `vexrt.zig`, 03-usability, `vex guide` และคู่มือ skill; เทสต์ทุกแถวในตารางทั้ง dev และ `--release` พร้อม `T` เป็น `struct` และ `str`

## D-045 — ตรวจ data race จากหน่วยความจำจริง ไม่ใช่จากชื่อตัวแปร
- **สถานะ:** Accepted (ต่อยอด `D-041` ข้อ 2 และ `BUG-036`; เพิ่มข้อยกเว้นให้ `D-016`)
- **เหตุผล:** ตัวตรวจ `spawn` เทียบแค่ชื่อตัวแปรและโหมดพารามิเตอร์ จึงปล่อย data race ผ่าน 3 ทาง
  1. **ชื่ออื่นของข้อมูลเดิม:** `var b = a` แล้ว `spawn read(a)` กับ `b[0] = 3`
  2. **ฟังก์ชันที่แก้ slice โดยไม่ประกาศ `inout`** (`D-033` ข้อ 2 อนุญาต): `spawn fill(a)` สองครั้งนับเป็นการอ่านทั้งคู่
  3. **ผู้เรียกส่งข้อมูลเดียวกันเป็นสองพารามิเตอร์:** `par(a, inout b)` เมื่อ `b` ชี้ข้อมูลเดียวกับ `a` และ `par` ใช้ `spawn` ข้างใน

  วัดแล้ว: สอง task บวก `xs[0]` ฝั่งละ 3,000,000 ครั้ง ทั้งทาง 1 และ 2 ได้ราว 2.8–3.1 ล้านแทน 6,000,000 และเปลี่ยนทุกครั้งที่รัน
- **ตัดสินใจ:**
  1. **เทียบหน่วยความจำ:** ภายใน `@scope` การเข้าถึงสองครั้งชนกันเมื่ออาจชี้หน่วยความจำก้อนเดียวกันและมีฝั่งหนึ่งเขียน ใช้ที่มา (`Sources`) ที่ตามผ่านชื่อที่สอง, ช่วง, ฟิลด์, `rows[i]`, pointer และค่าคืนอยู่แล้ว; ไม่รู้ที่มาถือว่าชน (`P1`)
  2. **การเขียนของฟังก์ชันที่ถูกเรียก:** คอมไพเลอร์สรุปให้แต่ละฟังก์ชันว่าเขียนหน่วยความจำของพารามิเตอร์ใดบ้าง รวมที่เขียนผ่านฟังก์ชันอื่น แล้วใช้กับ `spawn` และการเรียกของตัวแม่ใน `@scope`
  3. **พารามิเตอร์ที่ต้องแยกกัน:** ถ้าสองพารามิเตอร์จะชนกันใน `@scope` ของฟังก์ชันเมื่อชี้ก้อนเดียวกัน ให้สรุปเป็นคู่ที่ต้องแยก ส่งต่อไปยังผู้เรียก และตรวจที่จุดเรียก
  4. **โค้ดที่ไม่ขนานไม่เปลี่ยน:** `D-033` ข้อ 2 คงเดิม และ `f(inout a, b)` ที่ `b` เป็นชื่ออื่นของ `a` ยังใช้ได้ถ้า `f` ไม่ได้ใช้ข้อ 3
  5. **error:** ใช้ `E0204` เดิม ข้อความบอกทั้งสองชื่อและฟังก์ชันที่เขียน เช่น "`b` ชี้ข้อมูลเดียวกับ `a`" หรือ "`fill` แก้ `xs`"

  | โค้ดใน `@scope` | ตอนนี้ | ใหม่ |
  |---|---|---|
  | `var b = a`; `spawn read(a)`; `b[0] = 3` (รวม `b = a[0:4]`, `b = same(a)`, `b.xs`, `rows[0]`, `&a[0]`) | ผ่าน | `E0204` |
  | `spawn bump(inout a)`; `spawn bump(inout b)` เมื่อ `b` คือ `a` | ผ่าน | `E0204` |
  | `spawn fill(a)`; `spawn fill(a)` หรือ `spawn read(a)` หรือ `io.println(a[0])` | ผ่าน | `E0204` |
  | `spawn read(a)`; `fill(a)` | ผ่าน | `E0204` |
  | `par(a, inout b)` เมื่อ `b` คือ `a` (เรียกจากนอก `@scope`) | ผ่าน | `E0204` |
  | `spawn fill(a[0:4])`; `spawn fill(a[4:])` | ผ่าน | `E0204` |
  | `spawn read(a)`; `spawn read(b)` | ผ่าน | ผ่าน |
  | `spawn fill(a)` ครั้งเดียว โดยไม่มีใครใช้ `a` ก่อนจบ `@scope` | ผ่าน | ผ่าน |
  | `spawn read(a)`; `c[0] = 3` เมื่อ `c` จองแยก | ผ่าน | ผ่าน |
  | `spawn read(a)`; `b = c` เมื่อ `b` คือ `a` (เปลี่ยนแค่ตัวแปร) | ผ่าน | ผ่าน |

- **ข้อยกเว้นของ `D-016`:** ข้อ 2 และ 3 ดูข้ามฟังก์ชัน ซึ่ง `D-016` และ `D-033` เลี่ยงไว้เพราะการแก้ฟังก์ชันหนึ่งทำให้ผู้เรียกพังได้ จึงจำกัดให้มีผลเฉพาะโค้ดที่ไปถึง `spawn`
- **ทางที่ไม่เลือก:**
  - บังคับ `inout` ทุกครั้งที่แก้ slice: หัวฟังก์ชันบอกครบและไม่ต้องดูข้ามฟังก์ชัน แต่กลับ `D-033` ข้อ 2, ทำให้โค้ดเดิมที่ไม่ขนานพัง และยังไม่ปิดทาง 1 กับ 3
  - ห้ามชื่อซ้ำของ slice ทั้งภาษา: ปฏิเสธการสลับบัฟเฟอร์ `t := a; a = b; b = t` ซึ่งใช้บ่อย
  - ตรวจช่วงที่อยู่ตอนรัน: แม่นกว่า แต่ตาม slice ซ้อน slice ไม่คุ้ม และพบปัญหาช้าเกินไป
- **ผลเสียที่ยอมรับ:**
  - แบ่ง slice ก้อนเดียวให้หลาย task เขียนคนละช่วงไม่ได้ แม้ช่วงไม่ทับกัน (`D-041` ห้ามแบบ `inout` อยู่แล้ว แต่แบบไม่มี `inout` เคยผ่าน) ให้จองแยกต่อ task; การอนุญาตช่วงที่พิสูจน์ได้ว่าไม่ทับเป็นงานแยก
  - `rows[0]` กับ `rows[1]` และการจองซ้ำบรรทัดเดียวกันในลูปถือเป็นก้อนเดียวกัน
  - หลังสลับบัฟเฟอร์ในลูป คอมไพเลอร์แยก `a` กับ `b` ไม่ออก ฟังก์ชันขนาน `par_step(inout b, a)` จึงเป็น `E0204`; เลี่ยงได้โดยไม่สลับ แต่เรียกสองครั้งต่อรอบ `par_step(inout b, a)` แล้ว `par_step(inout a, b)`
- **ขอบเขตงาน:** `vex-sema` (`ownership.rs`, `provenance.rs`), 05-concurrency §3, `vex guide` และคู่มือ skill; เทสต์ทุกแถวในตาราง และตรวจว่าโปรแกรมที่ไม่มี `spawn` ได้ผลเหมือนเดิม; ไม่แตะ IR, backend และ runtime

## D-046 — ส่งเข้า `Channel` แล้วห้ามใช้ข้อมูลนั้นผ่านชื่ออื่น
- **สถานะ:** Accepted (ต่อยอด `D-017`, `D-041`, `D-045`)
- **เหตุผล:** `ch.send(move a)` ทำให้ใช้ `a` ต่อไม่ได้ (`E0208`) แต่ชื่ออื่นของข้อมูลเดียวกันยังใช้ได้ ผู้รับกับผู้ส่งจึงแก้พร้อมกันได้ วัดแล้ว: สองฝั่งบวก `b[0]` ฝั่งละ 3,000,000 ครั้ง ได้ราว 3.0 ล้านแทน 6,000,000
- **ตัดสินใจ:**
  1. **ส่งคือยกให้:** หลัง `send` ข้อมูลที่ slice หรือ pointer ในค่านั้นชี้ถือว่าผู้รับกำลังเขียนอยู่ การอ่าน เขียน `spawn` หรือ `send` ซ้ำผ่านชื่ออื่นเป็น `E0204`; มีชื่ออื่นอยู่เฉยๆ โดยไม่ใช้ไม่ผิด และ `send` สิ่งที่ task ใช้อยู่ก็เป็น `E0204`
  2. **ห้ามถึงเมื่อใด:** จนกว่าทั้งบล็อกที่ประกาศ `ch` และ `@scope` ที่ครอบ `send` จะจบ; ถ้า `ch` เป็นพารามิเตอร์หรือไม่รู้ที่มา ให้ห้ามจนจบฟังก์ชัน (`P1`)
  3. **ส่งของผู้เรียกต้องประกาศ `move`:** ข้อมูลของพารามิเตอร์ `let` หรือ `inout` ส่งไม่ได้แม้ผ่านชื่ออื่น เช่น `y := x` แล้ว `ch.send(move y)` เป็น `E0204` ที่แนะนำ `move x`; `D-017` ห้ามแบบตรงๆ อยู่แล้ว
  4. **ผู้เรียก:** สรุปของฟังก์ชัน (`D-045`) เพิ่มว่าส่งพารามิเตอร์ `move` ใดออกไป การเรียกจึงมีผลเหมือน `send` เอง; `f(move a)` ที่ไม่ได้ส่งต่อไม่เปลี่ยน
  5. **ผู้รับ:** ค่าจาก `recv` เป็นของผู้รับคนเดียว อ่าน เขียน และส่งต่อได้ แม้ผู้ส่งกับผู้รับอยู่ในฟังก์ชันเดียวกัน
  6. **ที่ไม่เกี่ยว:** ตัวเลข `str` และ container (`Vec`, `Map`, `SlotMap`) ที่ไม่ได้เก็บ slice หรือ pointer

  | โค้ด (`b` คือชื่ออื่นของ `a`) | ตอนนี้ | ใหม่ |
  |---|---|---|
  | `ch.send(move a)`; `b[0] = 3` หรือ `io.println(b[0])` หรือ `spawn fill(b)` | ผ่าน | `E0204` |
  | `ch.send(move a)`; `ch.send(move b)` | ผ่าน | `E0204` |
  | `spawn fill(a)`; `ch.send(move b)` | ผ่าน | `E0204` |
  | ลูปที่ส่ง `var b = a` ทุกรอบ | ผ่าน | `E0204` |
  | `relay(ch, move a)` ซึ่ง `send` ข้างใน; `b[0] = 1` | ผ่าน | `E0204` |
  | `func f(ch Channel[[]i64], x []i64) { y := x; ch.send(move y) }` | ผ่าน | `E0204` ให้ประกาศ `move x` |
  | `l := a[0:2]`, `r := a[2:4]`; ส่งทั้งสอง | ผ่าน | `E0204` |
  | `ch.send(move a)` โดยไม่ใช้ `b` อีก | ผ่าน | ผ่าน |
  | ลูปที่ `arena_alloc` ใหม่ทุกรอบ เขียน แล้วส่ง | ผ่าน | ผ่าน |
  | ใช้ `b` หลัง `@scope` ที่ประกาศ `ch` จบ | ผ่าน | ผ่าน |
  | รับ `q` จาก `recv`; `q[0] = 1`; ส่ง `q` ต่อ | ผ่าน | ผ่าน |

- **ทางที่ไม่เลือก:**
  - ห้าม `send` ทันทีที่ยังมีชื่ออื่น: กฎสั้นกว่า แต่ปฏิเสธ `r := rows[i]` แล้วส่ง `r` แม้ไม่ใช้ `rows[i]` อีก
  - ถือว่าผู้รับแค่อ่าน ถ้าไม่มีฟังก์ชันใดในโปรแกรมเขียนค่าที่ได้จาก `recv`: ทำให้แบ่งข้อมูลส่งไปอ่านได้ แต่การแก้ผู้รับหนึ่งตัวทำให้ผู้ส่งที่อยู่ไกลกันพัง เพิ่มทีหลังได้ถ้ามีคนใช้จริง
  - คัดลอกข้อมูลตอน `send`: จองหน่วยความจำโดยไม่บอก (ขัด Zero Hidden Allocation)
- **ผลเสียที่ยอมรับ:**
  - แบ่ง slice ก้อนเดียวเป็นช่วงแล้วส่งให้หลาย task ไม่ได้ แม้ทุกตัวแค่อ่าน ซึ่งตอนนี้ทำงานถูกต้อง; ให้ใช้ `spawn read(a[x:y])` ตรงๆ หรือจองแยกต่อชิ้น
  - ส่ง `ch` ที่ประกาศนอก `@scope` ทำให้ห้ามนานกว่าที่จำเป็น; ประกาศ `ch` ใน `@scope` แทน
- **ขอบเขตงาน:** `vex-sema` (`ownership/races.rs`, จุด `send`/`recv` ใน `ownership.rs`), 05-concurrency §3.2, `vex guide` และคู่มือ skill; เทสต์ทุกแถวในตาราง และชุดสุ่มเทียบแบบจำลองที่เพิ่ม `Channel`; ไม่แตะ IR, backend และ runtime

## D-047 — หลาย task ใช้ slice ก้อนเดียวคนละช่วงได้เมื่อพิสูจน์ได้ว่าไม่ทับกัน
- **สถานะ:** Accepted (ผ่อนข้อจำกัดของ `D-041`, `D-045` และ `D-046`)
- **เหตุผล:** การแบ่งงานบน slice ก้อนเดียว เช่น `spawn fill(a[:n])` คู่กับ `spawn fill(a[n:])` ถูกต้องและพบบ่อย แต่เป็น `E0204` เพราะถือว่าทุกช่วงของ `a` คือก้อนเดียวกัน
- **ตัดสินใจ:**
  1. **กฎ:** สองช่วงของ slice ตัวเดียวกันไม่ชนกัน ถ้าพิสูจน์ได้ว่าจุดจบของช่วงหนึ่งไม่เกินจุดเริ่มของอีกช่วง ใช้กับ `spawn`, การอ่านเขียนของตัวแม่, `send` และพารามิเตอร์ที่ต้องแยกกันของ `D-045`; พิสูจน์ไม่ได้ยังเป็น `E0204` (`P1`)
  2. **ขอบที่ใช้ได้:** ตัวเลขคงที่, ชื่อที่เปลี่ยนค่าไม่ได้ (`:=` หรือพารามิเตอร์ `let`), การคำนวณจากสองอย่างนี้, `a.len` และขอบที่เว้นไว้
  3. **ลำดับของขอบรู้จาก:** ตัวเลขคงที่, นิพจน์ที่เขียนเหมือนกัน, `n` กับ `n + ตัวเลขคงที่` และช่วงที่ตัดไปแล้วก่อนหน้าในบล็อกเดียวกันหรือบล็อกที่ครอบอยู่ (`a[x:y]` ผ่านมาได้แปลว่า `x <= y` เพราะช่วงผิดหยุดโปรแกรมทุก build ตาม `D-032`)
  4. **ในลูป:** `for var i usize = S; เงื่อนไข; i += k` ที่ใช้ `a[i:i+k]` ได้คนละช่วงทุกรอบ เมื่อ `k` เปลี่ยนไม่ได้, body ไม่แก้ `i` และการตัดช่วงอยู่ชั้นนอกสุดของ body โดยไม่มี `continue` ก่อนหน้า; ถ้าเงื่อนไขคือ `i + k <= E` ทุกช่วงของลูปอยู่ก่อน `E` จึงใช้ `a[E:]` กับเศษที่เหลือได้
  5. **slice ตัวเดียวกัน:** ต้องตัดจากตัวแปรหรือฟิลด์ชื่อเดียวกันที่ไม่ถูกกำหนดค่าใหม่ใน `@scope`; `l := a[:n]` จำช่วงไว้ด้วย แต่ช่วงของช่วงและ `var` ไม่จำ
  6. **ชนิดสมาชิก:** ใช้ได้เมื่อสมาชิกไม่มี slice หรือ pointer ข้างใน เพราะ `rows[0]` กับ `rows[1]` อาจชี้ก้อนเดียวกันแม้อยู่คนละช่วง
  7. **สมาชิกเดียว:** `a[n]` คือช่วง `a[n:n+1]`

  ```vex
  full := a.len / k * k
  @scope {
      for var i usize = 0; i + k <= full; i += k {
          spawn fill(a[i:i+k])
      }
      spawn fill(a[full:])
  }
  ```

  | โค้ดใน `@scope` (`n`, `q`, `k` ประกาศด้วย `:=`) | ตอนนี้ | ใหม่ |
  |---|---|---|
  | `spawn fill(a[0:4])`; `spawn fill(a[4:])` | `E0204` | ผ่าน |
  | `spawn fill(a[:n])`; `spawn fill(a[n:])` (รวมแบบ `inout`) | `E0204` | ผ่าน |
  | `a[:q]`, `a[q:2*q]`, `a[2*q:3*q]`, `a[3*q:]` ตามลำดับ | `E0204` | ผ่าน |
  | `spawn fill(a[:n])`; `a[n] = 3` | `E0204` | ผ่าน |
  | ลูปตัวอย่างข้างบน (รวมแบบ `inout a[i:i+k]`) | `E0204` | ผ่าน |
  | `part := a[i:i+k]` แล้ว `ch.send(move part)` ในลูปแบบเดียวกัน | `E0204` | ผ่าน |
  | `par2(a[:n], a[n:])` | `E0204` | ผ่าน |
  | `spawn fill(a[0:5])`; `spawn fill(a[4:])` | `E0204` | `E0204` |
  | `spawn fill(a[:m])`; `spawn fill(a[m:])` เมื่อ `m` เป็น `var` | `E0204` | `E0204` |
  | `spawn fill(a[:n])`; `spawn fill(b[n:])` เมื่อ `b` เป็นชื่ออื่นของ `a` | `E0204` | `E0204` |
  | `spawn fill(a[i:i+2*k])` ในลูปที่ `i += k` | `E0204` | `E0204` |
  | `rows[:1]` กับ `rows[1:]` เมื่อสมาชิกเป็น slice | `E0204` | `E0204` |

- **ทางที่ไม่เลือก:**
  - เพิ่มเมธอดแบ่ง slice เช่น `a.chunk(i, k)`: จัดการเศษให้เอง แต่เพิ่มคำสั่งใน IR และ backend ทั้งสองตัว ทั้งที่ `i + k <= full` เขียนได้อยู่แล้ว เพิ่มทีหลังได้โดยไม่ขัดกับข้อนี้
  - ตรวจตอนรันว่าช่วงทับกันไหม: รับขอบได้ทุกแบบ แต่ผู้ใช้เจอปัญหาตอนรันแทนตอนคอมไพล์ และต้องจำช่วงของทุก task
  - พิสูจน์สมการทั่วไป เช่น `a[i*k:(i+1)*k]`: ต้องมีตัวแก้อสมการ และ `*` ล้นได้โดยไม่แจ้งใน `--release`
- **ผลเสียที่ยอมรับ:** ต้องเขียนขอบให้ตรงรูปแบบ โค้ดที่ถูกแต่เขียนอีกแบบยังเป็น `E0204`; ข้อความ error จึงต้องบอกว่าพิสูจน์ช่วงใดไม่ได้และเพราะอะไร เช่น "`m` เปลี่ยนค่าได้ ให้ใช้ `:=`"
- **เทสต์เดิม:** `memory_race_acceptance`, `channel_race_acceptance` และ `slice_root_overlap` ใน `vex-sema` ล็อก `E0204` ของช่วงที่ไม่ทับกันไว้อย่างละหนึ่งกรณี ต้องย้ายไปกลุ่มที่ผ่าน และใส่ `Spec-Change:` ใน commit
- **แก้ขอบเขตงาน (อนุมัติแล้ว):** `spawn f(inout a[i:i+k])` ในลูปต้องแก้ `lower_spawn` ใน `vex-ir` ด้วย เพราะเดิมพักช่วงไว้ในช่องเดียวที่ทุกรอบใช้ร่วมกัน task จึงได้ช่วงของรอบอื่น ตอนนี้เก็บช่วงไว้ใน payload ของแต่ละ task
- **ขอบเขตงาน:** `vex-sema` (`ownership/races.rs` และกฎชื่อของ `inout` ใน `ownership.rs`), 05-concurrency §3, `vex guide` และคู่มือ skill; เทสต์ทุกแถวในตารางทั้ง dev และ `--release` และชุดสุ่มที่เทียบกับช่วงจริงตอนรัน; `lower_spawn` ใน `vex-ir`; ไม่แตะ backend และ runtime

## D-048 — ค่าที่คัดลอกเข้า task แล้ว ตัวแม่แก้ต้นฉบับต่อได้
- **สถานะ:** Accepted (ผ่อนข้อจำกัดของ `D-041`)
- **เหตุผล:** `for var i = 0; i < n; i += 1 { spawn work(i) }` เป็น `E0204` ว่า "cannot mutate `i` while a spawned task borrows `i`" ทั้งที่ค่าของอาร์กิวเมนต์ `let` ถูกคัดลอกลง payload ก่อน task เริ่ม ผู้ใช้ต้องเขียน `at := i` คั่นทุกครั้ง และกฎยังขัดกันเอง: ในลูป `x = 2` ก่อน `spawn num(x)` ผ่าน (`BUG-036`) แต่หลัง `spawn` ไม่ผ่าน
- **ตัดสินใจ:** อาร์กิวเมนต์ `let` ของ `spawn` แบ่งตามสิ่งที่ task ได้ไป
  1. **ค่าล้วน:** ชนิดที่ไม่มี slice, pointer, container, `Channel` หรือ `Task` ข้างใน (ตัวเลข, `bool`, `str`, และ struct/enum ของสิ่งเหล่านี้) task ไม่ได้ยืมอะไร นับเป็นการอ่านของตัวแม่ ณ จุด `spawn` เท่านั้น หลังจากนั้นแก้ต้นฉบับหรือส่งเป็น `inout` ให้ task อื่นได้ ดูจากชนิดของอาร์กิวเมนต์ทั้งตัว จึงรวม `a[0]`, `i * 2` และ `i64(a.len)`
  2. **ค่าที่มี slice ข้างใน:** task ได้สำเนาของตัว slice แต่ใช้สมาชิกร่วมกัน ตัวแม่จึงให้ตัวแปรหรือฟิลด์ชี้ที่อื่นได้ (`a = c`, `q.n = 5`) ส่วนการแก้สมาชิก (`a[0] = 5`) ยังตัดสินตาม `D-045` และ `D-047`
  3. **ไม่เปลี่ยน:** `inout`, `move`, container (`Vec`, `Map`, `SlotMap`) และ `Channel` เพราะ task ถือตัวจริง การให้ค่าใหม่จะคืนของเดิมทั้งที่ task ยังใช้
  4. **ยังเป็น race:** การอ่านเพื่อคัดลอกเกิดในตัวแม่ จึงชนกับ task ก่อนหน้าที่ถือ `inout` หรือแก้ช่องนั้นอยู่ รวมถึง task ของรอบก่อนในลูป

  | โค้ดใน `@scope` | ตอนนี้ | ใหม่ |
  |---|---|---|
  | `for var i = 0; ...; i += 1 { spawn num(i) }` (รวม `i * 2 + 1`) | `E0204` | ผ่าน |
  | `spawn num(x)`; `x = 5` (รวม `bool`, `str`, struct ของตัวเลข, enum) | `E0204` | ผ่าน |
  | `spawn num(a[0])`; `a[0] = 5` | `E0204` | ผ่าน |
  | `spawn num(i64(a.len))`; `a = c` | `E0204` | ผ่าน |
  | `spawn num(x)`; `spawn inc(inout x)` | `E0204` | ผ่าน |
  | ลูป `i += 1` ที่ `spawn num(a[i])`; `spawn inc(inout a[i])` | `E0204` | ผ่าน |
  | `spawn rd(a)`; `a = c` และ `spawn qq(q)`; `q.n = 5` | `E0204` | ผ่าน |
  | `spawn inc(inout x)`; `spawn num(x)` หรืออ่าน `x` | `E0204` | `E0204` |
  | ลูป `i += 1` ที่ `spawn num(a[0])`; `spawn inc(inout a[i])` | `E0204` | `E0204` |
  | `spawn fill(a)`; `spawn num(a[0])` | `E0204` | `E0204` |
  | `spawn rd(a)`; `a[0] = 5` และ `spawn qq(q)`; `q.xs[0] = 5` | `E0204` | `E0204` |
  | `spawn ro(v)`; `v = mk()` (`Vec`) และ `spawn work(ch)`; `ch = chan_new(1)` | `E0204` | `E0204` |
  | `spawn two(x, inout x)` ในการเรียกเดียว | `E0204` | `E0204` |

- **ทางที่ไม่เลือก:**
  - ยกเว้นเฉพาะตัวแปรของ `for`: แก้เคสที่พบบ่อยที่สุด แต่ `x = 5` ยังขัดกับกฎของการเขียนก่อน `spawn`
  - สร้าง `i` ใหม่ทุกรอบแบบ Go 1.22: ไม่จำเป็นเพราะ Vex ไม่มี closure ที่จับตัวแปร
  - ติดตามว่า `t.join()` แล้ว: ได้ประโยชน์กว้างกว่า แต่ต้องวิเคราะห์ตามลำดับการทำงาน ซึ่ง `D-041` ตั้งใจเลี่ยง
- **ผลเสียที่ยอมรับ:** task อาจทำงานด้วยค่าเก่าหลังตัวแม่แก้ต้นฉบับแล้ว ตรงกับความหมายของการส่งค่า; หลัง `a = c` การเขียน `a[0]` ขณะ task ยังอ่านก้อนเดิมอาจยังเป็น `E0204` แม้เป็นคนละก้อน เพราะกฎชื่อไม่รู้ว่า `a` ย้ายไปแล้ว
- **เทสต์เดิม:** `parent_assign_after_let` ใน `vex-sema` ล็อก `spawn r(x)`; `x = 5` เป็น `E0204` ต้องย้ายไปกลุ่มที่ผ่าน และใส่ `Spec-Change:` ใน commit
- **ขอบเขตงาน:** `vex-sema` (กฎชื่อใน `ownership.rs` และการอ่านอาร์กิวเมนต์ใน `ownership/races.rs`), 05-concurrency §3.1, `vex guide` และคู่มือ skill; เทสต์ทุกแถวในตารางทั้ง dev และ `--release`, รันจริงว่า task ได้ค่า ณ จุด `spawn` และเพิ่มรูปแบบนี้ในชุดสุ่ม `range_fuzz`; ไม่แตะ IR, backend และ runtime

## D-049 — ลูปที่ไม่มีทางออกไม่ต้องมี `return` ต่อท้าย
- **สถานะ:** Accepted
- **เหตุผล:** ฟังก์ชันที่ออกจากลูปด้วย `return` เท่านั้น เช่น `for { n += 1; if n > 5 { return n } }` เป็น `E0203` ผู้ใช้ต้องเติม `return 0` ที่ไม่มีวันทำงาน ซึ่งคนอ่านเข้าใจผิดว่าเป็นผลลัพธ์ที่เป็นไปได้ และถ้าภายหลังเพิ่ม `break` โดยพลาด ค่าหลอกนั้นจะถูกคืนเงียบๆ แทนที่จะเป็น error; ตัวตรวจ ownership ก็คิดว่าโค้ดหลังลูปทำงานต่อ จึงรายงาน `E0208` กับค่าที่ย้ายไปก่อนลูปในแขน `if` ที่ไม่มีวันกลับมา
- **ตัดสินใจ:**
  1. **ลูปไม่มีทางออก** คือลูปที่ไม่มีเงื่อนไข (`for { }` และ `for init; ; post { }`) และไม่มี `break` ของลูปนั้นเอง `break` ของลูปที่ซ้อนข้างในไม่นับ
  2. หลังลูปแบบนี้ถือว่าเส้นทางจบแล้วเหมือน `return` ทั้งการตรวจ `E0203` และ ownership (`E0208`)
  3. ดูจากรูปของโค้ดเท่านั้น ไม่คำนวณเงื่อนไข: `for true { }` ยังถือว่าจบได้ และ `break` นับเสมอแม้อยู่ในจุดที่ไม่มีวันถึง
  4. โค้ดหลังลูปยังเขียนได้และไม่เป็น error `return` ปิดท้ายที่มีอยู่เดิมจึงไม่ต้องลบ

  | ตัวฟังก์ชันที่คืน `i64` | ตอนนี้ | ใหม่ |
  |---|---|---|
  | `for { if n > 5 { return n } }` | `E0203` | ผ่าน |
  | `for var i = 0; ; i += 1 { if i > 5 { return i } }` | `E0203` | ผ่าน |
  | `for { }` ที่ไม่มี `return` เลย เช่นลูปของเซิร์ฟเวอร์ | `E0203` | ผ่าน |
  | `for { n += next()? }` (คืน `Result`) | `E0203` | ผ่าน |
  | `for { for { break }` แล้ว `if n > 5 { return n } }` | `E0203` | ผ่าน |
  | ลูปแบบนี้ใน `@arena`, `@scope`, `unsafe`, แขน `else` หรือแขน `match` | `E0203` | ผ่าน |
  | `if c { eat(move v)` แล้ว `for { ... return 1 } }` แล้วใช้ `v` ต่อ | `E0208` | ผ่าน |
  | `for { if n > 5 { break } }` | `E0203` | `E0203` |
  | `for { match r { Ok(v) { return v } Err(_) { break } } }` | `E0203` | `E0203` |
  | `for { @arena(1KB) { break } }` | `E0203` | `E0203` |
  | `for true { if n > 5 { return n } }` | `E0203` | `E0203` |
  | `for { return 1` แล้ว `break }` | `E0203` | `E0203` |
  | ลูปแบบนี้แล้วตามด้วย `return 0` | ผ่าน | ผ่าน |

- **ทางที่ไม่เลือก:**
  - นับ `for true` ด้วย: ต้องกำหนดว่าคำนวณเงื่อนไขลึกแค่ไหน (`1 == 1`, ค่าคงที่) ทั้งที่ `for { }` เขียนสั้นกว่า
  - ไม่นับ `break` ที่ไม่มีวันถึง: ต้องวิเคราะห์ลำดับการทำงานเพิ่ม เพื่อโค้ดที่ควรลบทิ้งอยู่แล้ว
  - นับ `os.exit(...)` เป็นจุดจบด้วย: ต้องมีชนิดหรือป้ายบอกว่าฟังก์ชันไม่กลับมา เป็นเรื่องแยก
  - ให้โค้ดหลังลูปเป็น error: โปรแกรมเดิมที่เติม `return 0` ไว้จะคอมไพล์ไม่ผ่าน
- **ผลเสียที่ยอมรับ:** ลูปที่ลืม `return` และไม่มี `break` จะผ่านการตรวจแล้ววนไม่จบตอนรัน แทนที่จะเตือนด้วย `E0203`; โค้ดหลังลูปแบบนี้ไม่ผ่านการตรวจ ownership เหมือนโค้ดหลัง `return` ในปัจจุบัน
- **เทสต์เดิม:** ไม่มีตัวใดล็อกกรณีนี้ จึงไม่คาดว่าต้องใช้ `Spec-Change:`
- **ขอบเขตงาน:** `vex-sema` (`check_for_stmt` ใน `lib.rs` และ `check_for` ใน `ownership.rs`), 01-mvp ข้อ 6, `vex guide` (ไทย/อังกฤษ) และคู่มือ skill; เทสต์ทุกแถวในตาราง โดยแถวที่ผ่านต้องรันจริงทั้ง dev และ `--release`; ไม่แตะ IR, backend และ runtime เพราะปลายฟังก์ชันที่ไม่มี `return` ถูกปิดด้วย panic `E0910` อยู่แล้ว

## D-050 — ลูปที่ไม่มีทางออกต้องมีจุดคืนค่า จึงจะแทน `return` ได้
- **สถานะ:** Accepted (แก้ข้อ 2 และแถว "ไม่มี `return` เลย" ของ `D-049`)
- **เหตุผล:** `D-049` ให้ลูปที่ไม่มีทางออกแทน `return` ท้ายฟังก์ชันได้เสมอ ฟังก์ชันที่ลืม `return` ในลูป เช่น `func f(m i64) i64 { var n = m; for { n += 1 } }` จึงผ่านการตรวจแล้ววนไม่จบตอนรัน ทั้งที่ไม่มีทางคืน `i64` ได้เลย เดิมก่อน `D-049` กรณีนี้เป็น `E0203`
- **ตัดสินใจ:**
  1. ในการตรวจ `E0203` ลูปที่ไม่มีทางออก (นิยามตาม `D-049` ข้อ 1) นับเป็นจุดจบของเส้นทางเมื่อข้างในมี `return` หรือ `?` อย่างน้อยหนึ่งจุด รวมที่อยู่ในลูปหรือบล็อกที่ซ้อนข้างใน
  2. ถ้าไม่มี ให้ถือเหมือนลูปทั่วไป: ต้องมี `return` ต่อท้าย มิฉะนั้น `E0203` โค้ดที่มี `return` ต่อท้ายอยู่แล้วจึงไม่กระทบ
  3. `E0203` แบบนี้ชี้ที่ลูป ไม่ใช่ชื่อฟังก์ชัน และบอกทางแก้: เพิ่ม `return` ในลูป เพิ่ม `break` แล้ว `return` หลังลูป หรือเอาชนิดที่คืนออกถ้าตั้งใจให้วนตลอด
  4. ดูจากรูปของโค้ดเท่านั้น `return` ที่เงื่อนไขไม่มีวันเป็นจริงก็นับ
  5. **ไม่เปลี่ยน:** ฟังก์ชันที่ไม่คืนค่า และการตรวจ ownership (`E0208`) เพราะโค้ดหลังลูปยังไม่มีวันทำงานไม่ว่าในลูปจะมี `return` หรือไม่

  | ตัวฟังก์ชันที่คืน `i64` | ตอนนี้ | ใหม่ |
  |---|---|---|
  | `for { n += 1 }` | ผ่าน | `E0203` |
  | `for { }` | ผ่าน | `E0203` |
  | `for var i = 0; ; i += 1 { n += i }` | ผ่าน | `E0203` |
  | `for { for { n += 1 } }` และ `for { for { break } }` | ผ่าน | `E0203` |
  | `if n > 5 { return n }` แล้ว `for { n += 1 }` | ผ่าน | `E0203` |
  | `for { os.exit(0) }` | ผ่าน | `E0203` |
  | `for { if n > 5 { return n } }` | ผ่าน | ผ่าน |
  | `for { for { if n > 5 { return n } } }` | ผ่าน | ผ่าน |
  | `for { n += next()? }` และ `for { _ = g(next()?) }` (คืน `Result`) | ผ่าน | ผ่าน |
  | `for { n += 1 }` แล้ว `return 0` | ผ่าน | ผ่าน |
  | `if n > 5 { for { } }` แล้ว `return 0` | ผ่าน | ผ่าน |
  | `if c { eat(move v)` แล้ว `for { } }` แล้วใช้ `v` ต่อและ `return` | ผ่าน | ผ่าน |
  | `for { }` ในฟังก์ชันที่ไม่คืนค่า | ผ่าน | ผ่าน |

- **ทางที่ไม่เลือก:**
  - คงตาม `D-049`: ลูปที่ลืม `return` รู้ตัวตอนโปรแกรมค้างเท่านั้น
  - ให้เป็นคำเตือน: ยังไม่มีกฎภาษาข้อใดใช้คำเตือน และมองข้ามได้ง่าย
  - ให้ลูปที่ไม่มีจุดคืนค่าเป็น error ทุกที่ แม้มี `return` ต่อท้าย: โค้ดที่เคยผ่านก่อน `D-049` จะคอมไพล์ไม่ผ่าน
  - เพิ่มชนิด "ไม่มีวันคืนค่า" แบบ `!` ของ Rust: รองรับ `os.exit` ได้ด้วย แต่เพิ่มชนิดใหม่ในภาษา ใหญ่เกินงานนี้
- **ผลเสียที่ยอมรับ:** ฟังก์ชันที่ตั้งใจวนตลอดหรือออกด้วย `os.exit` เท่านั้น จะประกาศชนิดที่คืนไม่ได้ถ้าไม่มี `return` ต่อท้าย; ยังจับไม่ได้เมื่อมี `return` แล้วแต่ลืมบางแขน หรือเงื่อนไขไม่มีวันเป็นจริง
- **เทสต์เดิม:** `a_loop_with_no_way_out_ends_the_function` ใน `endless_loop_acceptance.rs` มี `func serve() i64 { for { } }` ที่ต้องคอมไพล์ผ่าน ต้องย้ายไปกลุ่มที่เป็น error และใส่ `Spec-Change:` ใน commit
- **ขอบเขตงาน:** `vex-sema` (`lib.rs` เท่านั้น ไม่แตะ `ownership.rs`), 01-mvp ข้อ 6, `vex guide` (ไทย/อังกฤษ) และคู่มือ skill; เทสต์ทุกแถวในตาราง และข้อความกับตำแหน่งของ error; ไม่แตะ IR, backend และ runtime

## D-051 — ส่งสองช่วงของ slice ก้อนเดียวกันในการเรียกเดียวได้เมื่อพิสูจน์ได้ว่าไม่ทับกัน
- **สถานะ:** Accepted (ขยายกฎของ `D-047` ไปที่การเรียกฟังก์ชัน และผ่อนข้อ 4 ของ `D-016` ที่ถือว่า `s[i]` คือทั้ง `s`)
- **เหตุผล:** `merge(inout a[:n], inout a[n:])` และ `swap(inout a[i], inout a[i + 1])` เป็น `E0204` เพราะการตรวจในจุดเรียกดูแค่ชื่อตัวแปร ทั้งที่สองช่วงไม่ทับกัน `D-047` พิสูจน์เรื่องนี้ได้แล้วแต่ใช้เฉพาะข้าม task จึงขัดกันเอง: `spawn fill(inout a[:n])` คู่กับ `spawn fill(inout a[n:])` ผ่าน แต่ส่งสองช่วงเดียวกันในการเรียกเดียวไม่ผ่าน
- **ตัดสินใจ:**
  1. **กฎ:** สองอาร์กิวเมนต์ที่เป็นช่วงหรือสมาชิกของ slice ตัวเดียวกันไม่ซ้อนทับกัน เมื่อพิสูจน์ได้ตาม `D-047` ข้อ 1–3 และ 5–7 ว่าช่วงหนึ่งจบไม่เกินจุดเริ่มของอีกช่วง ใช้กับ `inout` คู่ `inout` และ `inout` คู่ `let` ทั้งการเรียกธรรมดาและ `spawn f(...)`; พิสูจน์ไม่ได้ยังเป็น `E0204` (`P1`)
  2. **ขอบที่เป็น `var` ใช้ได้ในกรณีนี้:** อาร์กิวเมนต์คำนวณครบก่อนเริ่มฟังก์ชัน `i` จึงมีค่าเดียวตลอดการเรียก ยกเว้นเมื่อในการเรียกเดียวกันมี `inout i` (รวมในการเรียกที่ซ้อนอยู่) หรือเคยใช้ `&i`; การเทียบข้าม task ยังต้องเป็น `:=` ตาม `D-047`
  3. **ไม่เปลี่ยน:** `move`, การส่ง `a` ทั้งตัวคู่กับช่วงของ `a`, ช่วงของช่วง (`a[1:][:2]`) และ slice ที่สมาชิกมี slice หรือ pointer ข้างใน
  4. **ข้อความ error:** เมื่อทั้งคู่เป็นช่วง ให้บอกว่าช่วงใดพิสูจน์ไม่ได้และเพราะอะไร แบบเดียวกับ `D-047`

  | การเรียก (`n`, `k` เป็นพารามิเตอร์ `let`, `i`, `m` เป็น `var`) | ตอนนี้ | ใหม่ |
  |---|---|---|
  | `two(inout a[:n], inout a[n:])` และสลับลำดับ | `E0204` | ผ่าน |
  | `two(inout a[:4], inout a[4:])`, `two(inout a[0:2], inout a[3:4])` | `E0204` | ผ่าน |
  | `two(inout a[:a.len / 2], inout a[a.len / 2:])` | `E0204` | ผ่าน |
  | `two(inout a[:n], inout a[n + 1:])`, `er(inout a[n], inout a[n + 1:])` | `E0204` | ผ่าน |
  | `three(inout a[:2], inout a[2:n], inout a[n:])` | `E0204` | ผ่าน |
  | `swap(inout a[0], inout a[1])`, `swap(inout a[i], inout a[i + 1])`, `swap(inout a[i - 1], inout a[i])` | `E0204` | ผ่าน |
  | `two(inout a[:m], inout a[m:])` | `E0204` | ผ่าน |
  | `mix(a[:n], inout a[n:])` | `E0204` | ผ่าน |
  | `two(inout q.xs[:n], inout q.xs[n:])` | `E0204` | ผ่าน |
  | `spawn two(inout a[:n], inout a[n:])` | `E0204` | ผ่าน |
  | `two(inout a[:5], inout a[4:])`, `two(inout a[:n + 1], inout a[n:])` | `E0204` | `E0204` |
  | `swap(inout a[i], inout a[i])`, `swap(inout a[i], inout a[k])` | `E0204` | `E0204` |
  | `two(inout a[:n], inout a[k:])`, `two(inout a[:g(n)], inout a[g(n):])` | `E0204` | `E0204` |
  | `tri(inout a[:m], bump(inout m), inout a[m:])` | `E0204` | `E0204` |
  | `two(inout a[:n], inout a)`, `two(inout a[1:][:2], inout a[4:])` | `E0204` | `E0204` |
  | `rw(inout rows[:1], inout rows[1:])` เมื่อสมาชิกเป็น slice | `E0204` | `E0204` |

- **ทางที่ไม่เลือก:**
  - บังคับขอบเป็น `:=` เหมือน `D-047`: กฎเดียวกันทุกที่ แต่ `swap(inout a[i], inout a[i + 1])` ในลูปที่ `i` เป็น `var` ยังต้องเขียน `at := i` คั่น
  - ให้ `swap(inout a[i], inout a[k])` ผ่านแล้วตรวจตอนรันว่า `i != k`: ผู้ใช้เจอปัญหาตอนรันแทนตอนคอมไพล์
  - เพิ่ม `a.split(n)` ที่คืนสอง slice: ภาษาไม่มีการคืนหลายค่า และ `a[:n]` กับ `a[n:]` เขียนได้อยู่แล้ว
- **ผลเสียที่ยอมรับ:** สลับสมาชิกสองตำแหน่งใดๆ (`a[i]`, `a[k]`) ด้วยฟังก์ชันยังทำไม่ได้ ต้องสลับตรงๆ ผ่านตัวแปรพัก; กฎของขอบต่างกันระหว่างในการเรียกกับข้าม task; ต้องติดตามช่วงในฟังก์ชันที่ไม่มี `spawn` ด้วย จึงต้องวัดเวลาคอมไพล์ก่อนและหลัง
- **เทสต์เดิม:** `exclusivity_rejects_slice_index_and_deref_aliasing` ใน `vex-sema` ล็อก `swap_i32(inout s[0], inout s[1])` เป็น `E0204` ต้องย้ายไปกลุ่มที่ผ่าน; `two(inout o[0:1], o[1:])` ของ `[]str` ใน `inout_store_acceptance` อาจต้องย้ายด้วย; ใส่ `Spec-Change:` ใน commit
- **ขอบเขตงาน:** `vex-sema` (จุดตรวจ `E0204` ของการเรียกใน `ownership.rs` และ `ownership/ranges.rs`), 02-safety §4.3 และข้อที่แมพ `s[i]` กลับไปที่ตัวแปรราก, 05-concurrency §3.4, `vex guide` และคู่มือ skill; เทสต์ทุกแถวในตาราง โดยแถวที่ผ่านต้องรันจริงทั้ง dev และ `--release` และชุดสุ่มที่เทียบกับช่วงจริงตอนรัน; ไม่แตะ IR, backend และ runtime

## D-052 — เขียน `std/slices` และ `std/strings` ด้วย Vex แล้วฝังซอร์สไปกับ compiler
- **สถานะ:** Accepted (ต่อจาก `D-022` ซึ่ง std ทุกโมดูลเป็น intrinsic ในตัว compiler)
- **เหตุผล:** ทุกโปรแกรมต้องเขียน `sort` กับ `find` เอง ทั้งที่ generics และโมดูลพอจะเขียนเป็น Vex ได้แล้ว การเพิ่มฟังก์ชัน std หนึ่งตัวตอนนี้ต้องแก้ sema, IR และ runtime และ AI ที่เขียน Vex ต้องแต่งโค้ดพื้นฐานใหม่ทุกครั้ง ซึ่งช้าและเสี่ยงผิด
- **ตัดสินใจ:**
  1. **ที่อยู่:** ซอร์สคือ `std/slices.vex` และ `std/strings.vex` ฝังด้วย `include_str!` จึงใช้ได้ทันทีหลังติดตั้ง โมดูลฝังผ่าน parser, sema และการรวมโมดูลเส้นเดียวกับโมดูลของผู้ใช้ ไม่มีสิทธิ์พิเศษ และห้ามใช้ `unsafe`
  2. **ขอบเขตของ runtime:** `Vec`, `Map`, I/O, thread และส่วนอื่นที่คุยกับระบบปฏิบัติการคงอยู่ใน Zig ตาม `D-039`
  3. **หน่วยความจำ:** ไม่จองเอง ถ้าต้องใช้ที่เก็บ ผู้เรียกส่งมาเป็น `inout`
  4. **ผลที่อาจไม่มี:** คืน `Result` พร้อมข้อความคงที่ตามตาราง ไม่ panic และไม่คืนค่าแทนเช่น `-1`

  | `std/slices` | ผล |
  |---|---|
  | `sort[T](inout a []T)` | เรียงน้อยไปมาก ไม่รักษาลำดับของค่าที่เท่ากัน; O(n log n) เสมอ; `NaN` ไม่ทำให้ค้างหรือ panic แต่ไม่รับประกันลำดับ |
  | `binary_search[T](a []T, x T) Result[usize, str]` | ตำแหน่งแรกที่เท่ากับ `x`; `Err("not found")` |
  | `min[T](a []T)`, `max[T](a []T)` → `Result[T, str]` | `Err("empty slice")` |
  | `contains[T](a []T, x T) bool` | ใช้กับชนิดที่ `==` รองรับ รวม `str` |
  | `reverse[T](inout a []T)` | กลับลำดับในที่เดิม |

  | `std/strings` (ตำแหน่งเป็นไบต์) | ผล |
  |---|---|
  | `find(s str, part str) Result[usize, str]` | ตำแหน่งแรก; `part` ว่างได้ `Ok(0)`; `Err("not found")` |
  | `contains`, `starts_with`, `ends_with` `(s str, part str) bool` | `part` ว่างเป็น `true` |
  | `trim(s str) str` | ตัดช่องว่าง, `\t`, `\n`, `\r` สองข้าง ไม่คัดลอก |
  | `split(s str, sep str, inout out Vec[str]) Result[usize, str]` | ต่อท้าย `out` แล้วคืนจำนวนชิ้น; `"a,,b"` ได้ 3 ชิ้น; `s` ว่างได้ 1 ชิ้น; `Err("empty separator")` |
  | `parse_i64(s str) Result[i64, str]` | รับ `-` หรือ `+` นำได้หนึ่งตัว ไม่ตัดช่องว่างให้; `Err("empty number")`, `Err("not a number")`, `Err("number out of range")` |

  5. **ความเร็ว:** `sort` บน `i64` สุ่ม 2 ล้านตัวใน `--release` ต้องไม่เกิน 1.6 เท่าของ `sort_unstable` ใน Rust (เดิมตั้งไว้ 1.2 เท่า วัดได้ราว 1.5 เท่า ผู้ใช้อนุมัติให้ปรับเมื่อ 2027-01-01) และข้อมูลที่เรียงแล้วหรือกลับลำดับทั้งชุดต้องจบในการเดินผ่านรอบเดียว ถ้าทำไม่ถึงให้รายงานตัวเลขและตกลงกันก่อน ห้ามลดเกณฑ์เอง
  6. **AI:** `vex guide std` และ `skills/vex/SKILL.md` บอกให้ใช้ std ก่อนเขียนเอง และมีวิธีเขียนให้เร็วเฉพาะข้อที่วัดแล้วเร็วขึ้นจริงอย่างน้อย 10% ตัวอย่างในคู่มือต้องคอมไพล์ผ่านในเทสต์
- **ทางที่ไม่เลือก:**
  - เพิ่มเป็น intrinsic แบบเดิม: เร็วเท่ากันแต่ต้องแก้ compiler ทุกครั้ง และไม่ได้ใช้ภาษาของตัวเอง
  - วางไฟล์ `.vex` ข้างไบนารีแล้วอ่านตอนรัน: แก้ได้ไม่ต้อง build ใหม่ แต่ไฟล์อาจหายหรือไม่ตรงรุ่น
  - ให้ `split` เขียนลง `inout []str`: ไม่ขยายที่เก็บ แต่ผู้เรียกต้องเดาจำนวนชิ้นก่อน
- **ผลเสียที่ยอมรับ:** เรียง `str` และ struct ยังไม่ได้ เพราะ `<` รองรับเฉพาะตัวเลขและยังส่งฟังก์ชันเป็นพารามิเตอร์ไม่ได้ และ error ของกรณีนี้ชี้ใน `std/slices.vex` ไม่ใช่บรรทัดของผู้ใช้; ยังไม่มี API ไฟล์; โปรแกรมที่ `use std/slices` คอมไพล์ซอร์สเพิ่มทุกครั้ง
- **ขอบเขตงาน:** `std/*.vex` กับเทสต์, ตัวโหลดโมดูลใน `vex-cli`, 03-usability §4, `std/README.md`, `vex guide` และคู่มือ skill; ไม่แตะ IR, backend และ runtime

## D-054 — ผลว่างหรือ "ตรวจไม่ได้" ไม่ใช่ "ผ่าน"
- **สถานะ:** Accepted (หลักการจาก `D-054` ของ TesWayAiHa ซึ่งโค้ดและเอกสารของ repo นี้อ้างมาตลอด บันทึกหัวข้อไว้ที่นี่เมื่อ 2027-01-01; เลข `D-053` ไม่ได้ใช้)
- **เหตุผล:** การเชื่อ `exit 0` หรือรายการว่างทำให้ด่านที่ไม่ได้ทำงานดูเหมือนผ่าน
- **ตัดสินใจ:**
  1. ด่านต้องมีหลักฐานว่าตรวจจริง เช่น จำนวนเทสต์ที่รันมากกว่าศูนย์ หรือรายการไฟล์ที่ไม่ว่าง
  2. เครื่องมือหาย อ่านไม่ได้ หรือผลไม่ตรงรูปแบบ ถือว่าไม่ผ่าน
  3. ข้ามได้เฉพาะเครื่องของผู้พัฒนาที่ไม่มีเครื่องมือเสริม ต้องพิมพ์ `SKIP` พร้อมเหตุ และ CI ต้องรันด่านนั้นจริง เช่น `vac-check --lang vex` ที่ `ci-vac-check.sh` บังคับด้วย `VAC_REQUIRED=1`
- **ผลเสียที่ยอมรับ:** CI ล้มเมื่อดาวน์โหลดเครื่องมือไม่ได้ แม้โค้ดไม่ผิด; การแยกด้วย sandbox ยังตรวจได้เฉพาะเครื่องที่มี image

## D-055 — `std/math`: เขียนด้วย Vex ยกเว้น `sqrt` และการปัดเศษ
- **สถานะ:** Accepted (ผู้ใช้อนุมัติ 2027-01-01 ต่อจาก `D-052`; วันเดียวกันผู้ใช้ให้เปลี่ยนการปัดเศษไปใช้คำสั่งของ CPU และให้ทำ `sin`, `cos`, `exp`, `log` ต่อ ส่วนวิธีในข้อ 8 ผู้พัฒนาเลือก; ผู้ใช้ให้เพิ่มคำสั่งอ่าน bit เพื่อแก้ `log` และ `round`)
- **เหตุผล:** โปรแกรม Vex คำนวณรากที่สองไม่ได้ เพราะ `extern "C"` ไปหา `sqrt` ไม่เจอทั้งใน `vex run` และตอน link (ไม่มี `-lm`) ส่วน `min`, `abs` และการปัดเศษต้องเขียนเองทุกครั้ง ซึ่งพลาดง่ายที่ `NaN`, `-0.0` และค่าต่ำสุดของ `i64`
- **ตัดสินใจ:**
  1. **ที่อยู่:** `std/math.vex` ฝังไปกับ compiler ตามกฎของ `D-052` ทุกข้อ ไม่มี `unsafe` ไม่จองหน่วยความจำ และไม่ใช้ libm

  | `std/math` | ผล |
  |---|---|
  | `min[T](a T, b T) T`, `max[T](a T, b T) T` | เท่ากันได้ `a`; ถ้ามี `NaN` ได้ `a` |
  | `clamp[T](x T, lo T, hi T) T` | ถ้า `lo > hi` และ `x < lo` ได้ `lo`; `NaN` ได้ `NaN` |
  | `abs[T](x T) T` | ชนิดที่มีเครื่องหมายและทศนิยม; `-0.0` ได้ `0.0`; ค่าต่ำสุดของจำนวนเต็มเหมือน `-x` คือ panic ใน dev และวนกลับใน `--release` |
  | `gcd(a u64, b u64) u64` | `gcd(0, 0)` ได้ `0` |
  | `isqrt(n u64) u64` | รากที่สองปัดลง แม่นทุกค่าโดยไม่ผ่าน `f64` |
  | `pow(base i64, exp u32) Result[i64, str]` | `pow(0, 0)` ได้ `1`; `Err("number out of range")` ทั้ง dev และ `--release` |
  | `sqrt(x f64) f64` | ปัดถูกต้องตาม IEEE 754; ติดลบได้ `NaN`; `-0.0` ได้ `-0.0` |
  | `floor`, `ceil`, `trunc` `(x f64) f64` | คืน `f64`; `NaN`, `inf` และ `-0.0` ผ่านไปตามเดิม |
  | `round(x f64) f64` | ครึ่งพอดีปัดออกจากศูนย์ เหมือน C และ Rust: `2.5` ได้ `3.0`, `-2.5` ได้ `-3.0` |
  | `exp(x f64) f64`, `log(x f64) f64` | ฐาน e; `exp` ที่ใหญ่เกินได้ `inf`; `log` ของ `0` ได้ `-inf` และของค่าติดลบได้ `NaN` |
  | `sin(x f64) f64`, `cos(x f64) f64` | เรเดียน แม่นทุกขนาดของ `x`; `inf` ได้ `NaN`; `sin(-0.0)` ได้ `-0.0` |
  | `is_nan(x f64) bool`, `is_inf(x f64) bool` | |
  | `pi() f64` | เป็นฟังก์ชันเพราะภาษายังไม่มี `const` ระดับไฟล์ |

  2. **การปัดเศษ:** `floor`, `ceil`, `trunc` เป็นคำสั่งของ CPU ส่วน `round` คือ `trunc` ของ `x` บวกค่าที่น้อยกว่าครึ่งหนึ่งขั้นโดยใช้เครื่องหมายของ `x` เพราะ x86-64 ไม่มีคำสั่งที่ปัดครึ่งออกจากศูนย์
  3. **คำสั่ง IR:** เพิ่มหนึ่งตัว (`FloatUnary`: `Sqrt`, `Floor`, `Ceil`, `Trunc` และ `ToBits`, `FromBits` ที่แปลง `F64` กับ `U64` โดยไม่เปลี่ยน bit) Cranelift ใช้คำสั่งชื่อเดียวกัน และ LLVM ใช้ `llvm.<ชื่อ>.f64` ส่วนการแปลง bit คือ `bitcast` ทั้งคู่ ผลตรงกันทุก bit ยกเว้น bit ภายในของ `NaN`
  4. **ทางเข้าถึง:** ชื่อภายใน `f64_sqrt`, `f64_floor`, `f64_ceil`, `f64_trunc`, `f64_to_bits`, `f64_from_bits` ที่ sema ยอมรับเฉพาะในไฟล์ std ที่ฝังไว้ โค้ดผู้ใช้เรียกตรงไม่ได้ นี่เป็นข้อยกเว้นเดียวของ "ไม่มีสิทธิ์พิเศษ" ใน `D-052`
  5. **`f32`:** แปลงเป็น `f64` ก่อนแล้วแปลงกลับ สำหรับ `sqrt` และการปัดเศษได้ผลเท่ากับคำนวณด้วย `f32` โดยตรง
  6. **เกณฑ์รับงาน:** ค่าขอบทุกแถวข้างบนและค่าสุ่มต้องตรงกับ Rust ทั้ง dev และ `--release`; `sqrt` และ `floor` ในลูปต้องไม่ช้ากว่า C `-O3` เกิน 1.2 เท่า; เพิ่มใน `vex guide std`, `std/README.md` และ `skills/vex/SKILL.md`
  7. **CPU ขั้นต่ำของ `--release` บน x86-64:** `x86-64-v2` (มี SSE4.1, SSE4.2 และ `popcnt`) ทั้ง build ปกติและ `--target x86_64-*` เพราะรุ่นพื้นฐานไม่มีคำสั่งปัดเศษ LLVM จะเรียก `floor` ของ libm ซึ่ง Vex ไม่ได้ link; aarch64 มีคำสั่งนี้อยู่แล้วจึงไม่เปลี่ยน
  8. **`exp`, `log`, `sin`, `cos`:** เขียนด้วย Vex ล้วนตามวิธีของ fdlibm (คงประกาศลิขสิทธิ์ของ Sun ไว้ในไฟล์) อ่านเลขชี้กำลังด้วย `f64_to_bits` และไม่ใช้ libm ผลจึงเหมือนกันทุกเครื่องและทุกโปรไฟล์ แต่ไม่รับประกันว่าหลักท้ายตรงกับ libm ของเครื่อง มุมตั้งแต่ 1,647,099 ใช้วิธี Payne-Hanek กับ 2/pi 1,216 บิต
- **หลักฐานจากต้นแบบ (ก่อนเปลี่ยนข้อ 2):** `abs`, `trunc`, `floor`, `ceil`, `round`, `gcd`, `isqrt`, `pow` ที่เขียนด้วย Vex ล้วนตรงกับ Python ในการคำนวณ 967 ครั้งรวมค่าขอบ ทั้ง dev และ `--release`; `floor` 500 ล้านครั้งใช้ 0.86 วินาที เทียบกับ 1.53 วินาทีของ C `-O3` ที่เรียก libm บนเครื่องเดียวกัน ส่วน `sqrt` ยังไม่ได้ทำต้นแบบ
- **ผลหลังทำจริง:** `sqrt`, `floor`, `ceil`, `trunc`, `round`, `abs` ตรงกับ Rust ทุก bit ใน 313 ค่า ทั้ง dev และ `--release`; ลูป 300 ล้านรอบเทียบกับ C `-O3 -march=native`: `sqrt` 0.64 ต่อ 0.64 วินาที, `floor` 0.27 ต่อ 0.27, `round` 0.35 ต่อ 0.25 (แบบเดิมที่ผ่าน `i64` ใช้ 0.56 และ 0.71); `round` แบบไม่มี `if` ลดจาก 2.9 เหลือ 0.7 ns ต่อครั้งในลูปที่อ่าน slice
- **ผลของข้อ 8:** 132,006 ค่ารวมมุมขนาดใหญ่และจุดใกล้จำนวนเท่าของ pi/2 ผิดไม่เกิน 0.77 หน่วยของหลักท้ายเมื่อเทียบกับเลขจำนวนเต็ม 260 บิต และ dev ตรงกับ `--release` ทุกค่า; เวลาต่อครั้งเทียบกับ C `-O3`: `exp` 5.6 ต่อ 5.1 ns, `sin` 8.5 ต่อ 8.4, `cos` 8.5 ต่อ 8.3, `log` 6.3 ต่อ 5.1 ทุกขนาดของ `x` (ก่อนอ่าน bit ได้ใช้ 10 ถึง 40), `sin` ของมุมเกิน 1.6 ล้าน 24 ต่อ 9 (C ใช้ 89 ขึ้นไปเมื่อเกินราว 105 ล้าน)
- **ยังไม่ทำ:** `tan` และฟังก์ชันผกผัน, `log2`, `log10` และ `pow` ของทศนิยม
- **ทางที่ไม่เลือก:**
  - link `-lm` แล้วเรียก libm: ได้ครบทุกฟังก์ชันทันที แต่ผลขึ้นกับเครื่อง, `vex run` ต้องโหลด libm เอง และช้ากว่าเมื่อเป็น `floor`
  - เขียนทั้งโมดูลเป็น intrinsic: ต้องแก้ sema, IR และสอง backend ทุกฟังก์ชัน ทั้งที่จำเป็นจริงหกตัว
  - เขียน `sqrt` ด้วยวิธีของ Newton ใน Vex: ไม่แตะ compiler แต่ทำให้ bit สุดท้ายถูกเสมอได้ยาก และช้ากว่าคำสั่งเดียวของ CPU
  - ปัดเศษผ่าน `i64` ใน Vex ล้วน: รันบน x86-64 ทุกรุ่นได้ แต่ `floor` และ `round` ช้ากว่าราว 2 เท่า
- **ผลเสียที่ยอมรับ:** โปรแกรม `--release` ทุกตัวบน x86-64 ไม่รันบน CPU ที่ไม่มี SSE4.2 (ส่วนใหญ่ก่อนราวปี 2009–2011) แม้ไม่ใช้ `std/math`; sema มีชื่อภายในเพิ่มหกชื่อที่ต้องกันไม่ให้โค้ดผู้ใช้เรียก; `log` ยังช้ากว่า C ราว 1.2 เท่า

## D-056 — `std/fs`: อ่านและเขียนทั้งไฟล์ลงที่เก็บของผู้เรียก
- **สถานะ:** Accepted (ผู้ใช้อนุมัติ 2027-01-02; ต่อจาก `D-019`, `D-022`, `D-052`)
- **เหตุผล:** std เปิดไฟล์ไม่ได้ โปรแกรมที่อ่านไฟล์จึงต้องขอทั้ง `ffi` และ `unsafe` แล้ววน `read` เอง เช่น `read_file` ใน `tools/vexctl/main.vex` ยาวเกือบ 40 บรรทัด ไม่ลองใหม่เมื่อถูก signal ขัด และปฏิเสธไฟล์ที่พอดี buffer
- **ตัดสินใจ:**
  1. **ฟังก์ชัน:** มีสามตัว

  | `std/fs` | ผล |
  |---|---|
  | `read_file(path str, inout buf []u8) Result[usize, str]` | อ่านทั้งไฟล์ลงต้น `buf` แล้วคืนจำนวนไบต์; ไฟล์ที่พอดี `buf` ผ่าน; ใหญ่กว่าได้ `Err("file too large")` |
  | `write_file(path str, data) Result[usize, str]` | `data` เป็น `str` หรือ `[]u8`; สร้างไฟล์ถ้ายังไม่มี เขียนทับทั้งไฟล์ถ้ามีแล้ว; คืนจำนวนไบต์ ซึ่งเท่ากับ `data.len` เสมอ |
  | `exists(path str) Result[bool, str]` | ไฟล์หรือโฟลเดอร์ โดยตาม symlink; `Ok(false)` เฉพาะเมื่อระบบยืนยันว่าไม่มี ถ้าตรวจไม่ได้เป็น `Err` (`D-054`) |

  2. **ข้อความ error:** เป็นข้อความคงที่ ไม่มี path อยู่ในนั้น และไม่ชี้หน่วยความจำของอาร์กิวเมนต์ จึงใช้ `?` กับ path จาก `arena_str` ได้

  | ข้อความ | เมื่อ |
  |---|---|
  | `"not found"` | ไม่มีไฟล์ หรือไม่มีโฟลเดอร์ที่อยู่เหนือไฟล์ (เฉพาะ `read_file`, `write_file`) |
  | `"permission denied"` | ระบบไม่ให้สิทธิ์ |
  | `"is a directory"` | อ่านหรือเขียนโฟลเดอร์ |
  | `"invalid path"` | path ว่าง มีไบต์ NUL หรือยาวเกินที่ระบบรับได้; ตรวจก่อนเรียก C เพราะ C จะตัดชื่อที่ NUL แล้วไปเปิดไฟล์อื่น |
  | `"file too large"` | ไฟล์ใหญ่กว่า `buf` |
  | `"io error"` | กรณีอื่นทั้งหมด รวมดิสก์เต็มและ `close` ที่ล้มหลังเขียน |

  3. **เมื่อได้ `Err`:** `read_file` อาจเขียน `buf` ไปแล้วบางส่วน และ `write_file` อาจเหลือไฟล์ที่ไม่ครบ ไม่รับประกันว่าเขียนแบบ atomic หรือข้อมูลถึงดิสก์แล้ว (ไม่เรียก `fsync`)
  4. **หน่วยความจำ:** ไม่จอง heap และไม่มีสำเนาของเนื้อหาใน runtime ข้อมูลลับที่อ่านลง `@arena(..., zero_on_free)` จึงไม่ค้างที่อื่นในโปรแกรม (`INH-002`) ส่วน path คัดลอกลง stack เพื่อเติม NUL
  5. **การอ่าน:** อ่านจนจบไฟล์จริง ไม่เชื่อขนาดจาก `stat` จึงใช้กับ `/proc` และ pipe ได้ ลองใหม่เมื่อถูก signal ขัด และเปิดด้วย `O_CLOEXEC` ไม่ตรวจ UTF-8 ให้ ถ้าต้องการ `str` ใช้ `text.from_utf8`
  6. **สิทธิ์:** เพิ่ม capability `fs` ใน `D-019` ไม่มีแล้วได้ `E0242` โดยไม่ต้องมี `ffi` หรือ `unsafe`; `fs` ตัวเดียวครอบคลุมทั้งอ่านและเขียน และไม่จำกัดโฟลเดอร์ ไฟล์เดี่ยวที่ไม่มี `vex.toml` ใช้ได้เลยเหมือน `std/os`
  7. **ที่อยู่ของโค้ด:** เป็น intrinsic ที่เรียก runtime Zig ตาม `D-052` ข้อ 2 เพราะ std ที่เขียนด้วย Vex ห้ามใช้ `unsafe`
  8. **ใน `vex test`:** อ่านและเขียนไฟล์จริง path สัมพัทธ์นับจากโฟลเดอร์ที่สั่งรัน ไม่มีระบบไฟล์จำลอง
  9. **ไฟล์ใหม่:** สิทธิ์ `0o666` หักด้วย umask ของผู้ใช้
- **ตัวอย่างการใช้:**

  ```vex
  @arena(65536) {
      var buf []u8 = arena_alloc(65536)
      used := fs.read_file("vex.toml", inout buf)?
      _ = fs.write_file("copy.toml", buf[:used])?
  }
  ```

- **เกณฑ์รับงาน:**
  1. ทุกแถวของสองตารางมีเทสต์ที่ให้ผลตรงกันทั้ง `vex run`, `vex build` และ `--release` ยกเว้น `"io error"` ที่ทดสอบผ่าน `/dev/full` และ `"permission denied"` ที่ต้องพิมพ์ `SKIP` เมื่อรันด้วย root
  2. มีเทสต์ของไฟล์ว่าง ไฟล์ที่พอดี `buf` ไฟล์ที่เกินไปหนึ่งไบต์ `buf` ยาวศูนย์ ชื่อไฟล์ภาษาไทย และการเขียนทับไฟล์เดิมที่ยาวกว่า
  3. `tools/vexctl` ใช้ `fs.read_file` แทน `read_file` เดิม และลบ `open`, `read`, `close` ออกจาก `extern "C"` ได้ (ยังต้องมี `ffi` และ `unsafe` สำหรับ `fork`, `execvp`, `mkdir`, `chdir`)
  4. `vex inspect` รายงาน `fs` และโปรเจกต์ที่ไม่มีสิทธิ์ได้ `E0242`
- **ขอบเขตงาน:** sema, ownership, IR, สอง backend, runtime, รายการ capability ใน `vex-cli`, 03-usability §2 และ §4, `std/README.md`, `vex guide`, `skills/vex/SKILL.md` และ `tools/vexctl`
- **ผลหลังทำจริง:** ทุกแถวของสองตารางตรงกันทั้ง `vex run`, `vex build` และ `--release`; ไฟล์ 8 MiB เขียนแล้วอ่านกลับได้ตรงทุกไบต์; `/proc/self/status` อ่านได้ และ `/dev/zero` ได้ `"file too large"`; สอง task ที่อ่านลง `buf` ก้อนเดียวกันถูกปฏิเสธด้วย `E0204` ทั้งเรียกตรงและผ่านฟังก์ชันห่อ; `vexctl` รับ `vex.toml` ขนาด 64 KB พอดีได้แล้ว
- **ยังไม่ทำ:** เขียนต่อท้าย, อ่านทีละส่วนหรือทีละบรรทัด, ลบ, เปลี่ยนชื่อ, สร้างและไล่ดูโฟลเดอร์, ขนาดไฟล์, เขียนแบบ atomic
- **ทางที่ไม่เลือก:**
  - คืนเนื้อหาเป็น `str` เหมือน `io.read_line`: เรียกง่ายกว่า แต่จองหน่วยความจำที่ผู้เรียกไม่เห็น และคงอยู่จนจบโปรแกรม (`KL-001`)
  - ให้ `File` กับ `open`, `read`, `close`: อ่านไฟล์ใหญ่ทีละส่วนได้ แต่ต้องให้ระบบ ownership ปิด fd ให้เสมอและห้ามใช้หลังปิด ซึ่งเป็นงานใหญ่กว่ามาก เพิ่มทีหลังได้โดยไม่ต้องแก้สามฟังก์ชันนี้
  - `exists` คืน `bool`: สั้นกว่า แต่ "ไม่มีสิทธิ์ดู" จะกลายเป็น "ไม่มีไฟล์"
  - แยกสิทธิ์เป็น `fs_read` กับ `fs_write`: คุมได้ละเอียดกว่า แต่ capability อื่นทุกตัวเป็นระดับโมดูล
  - เขียนไฟล์ชั่วคราวแล้ว rename: ไม่เหลือไฟล์ครึ่งเดียว แต่เปลี่ยนสิทธิ์เดิม แทนที่ symlink และเขียน `/dev/stdout` ไม่ได้
- **ผลเสียที่ยอมรับ:** ผู้เรียกต้องกำหนดขนาดสูงสุดของไฟล์ก่อนอ่าน; `"file too large"` ไม่บอกขนาดจริง; `write_file` ที่ล้มกลางทางทำให้เนื้อหาเดิมหาย; การเปิด FIFO ที่ไม่มีอีกฝั่งจะรอไม่มีกำหนดและยกเลิกด้วย `CancelToken` ไม่ได้

## D-057 — `Vec[u8]` เป็นตัวต่อข้อความที่ขยายได้ด้วย `v.append_str(a, b, ...)`
- **สถานะ:** Accepted (ผู้ใช้อนุมัติ 2027-01-02; ต่อจาก `D-029`, `D-032`, `D-044`, `D-056`)
- **เหตุผล:** ต่อข้อความในลูปด้วย `s = arena_str(s, "x")` คัดลอกใหม่ทุกรอบ ข้อความ 2,000 ตัวอักษรจึงใช้ arena เกิน 1 MB (`E0910`) ส่วน `Vec[u8]` ขยายเองได้ แต่ใส่ได้ทีละไบต์ และส่งให้ `fs.write_file` หรือ `text.from_utf8` ไม่ได้ (`E0202`)
- **ตัดสินใจ:**
  1. **ต่อท้าย:** `v.append_str(a, b, ...)` ใช้ได้กับ `Vec[u8]` เท่านั้น รับตั้งแต่หนึ่งค่า ใช้ชนิดและรูปแบบเดียวกับ `arena_str` (`str`, ตัวเลข, `bool`) ไม่คืนค่า และใช้นอก `@arena` ได้
  2. **ลำดับ:** คำนวณทุกค่าจากซ้ายไปขวาให้เสร็จ ขยายที่เก็บไม่เกินหนึ่งครั้ง แล้วจึงเขียน ถ้าคำนวณค่าใดไม่สำเร็จ `v` ไม่เปลี่ยน
  3. **หน่วยความจำ:** ขยายอย่างน้อยเท่าตัวเมื่อเต็ม ต้นทุนรวมจึงโตตามความยาวข้อความ; หน่วยความจำไม่พอหยุดโปรแกรมด้วย `out of memory` เหมือน `push`; คืนเมื่อ `v` หมดอายุตามเดิม
  4. **การแก้ไข:** นับเป็นการเขียน `v` เหมือน `push` จึงใช้กฎ `E0205` และ `E0204` ชุดเดียวกัน
  5. **นำไปใช้:** `fs.write_file(path, v)` และ `text.from_utf8(v, start, end)` รับ `Vec[u8]` เพิ่มจากเดิม โดยยืมอ่านเฉพาะระหว่างการเรียก ไม่ย้าย `v` จึงใช้ `v` ต่อได้
  6. **ไม่มี view เข้า `Vec`:** `v[:]` และการส่ง `v` ให้พารามิเตอร์ `[]u8` ทั่วไปยังเป็น `E0202` จึงไม่มี slice ที่ชี้ที่เก็บเก่าหลัง `v` ขยาย และไม่ต้องเพิ่มกฎอายุใหม่
  7. **UTF-8:** `Vec[u8]` เก็บไบต์ใดก็ได้ การแปลงเป็น `str` จึงตรวจและคัดลอกลง `@arena` ตาม `D-029` ข้อ 5–6
  8. **ข้อมูลลับ:** ค่าที่ติด taint `zero_on_free` ทำให้ `v` ติดด้วย เหมือน `push` (`E0221`)

  | โค้ด | ผล |
  |---|---|
  | `v.append_str("row ", 7, "\n")` | ต่อ `row 7` กับขึ้นบรรทัดใหม่ |
  | `v.append_str(65)` | ต่อข้อความ `65` สองไบต์ ส่วน `v.push(65)` ต่อ `A` หนึ่งไบต์ |
  | `v.append_str("")` | ใช้ได้ `v` ไม่เปลี่ยน |
  | `v.append_str()` หรือส่ง `[]u8` | `E0202` |
  | `append_str` บน `Vec[i64]` | `E0202` |
  | `v` เป็น `:=` หรือพารามิเตอร์ `let` | `E0205` |
  | `spawn read(v)` แล้ว `v.append_str(..)` ใน `@scope` เดียวกัน | `E0204` |
  | `fs.write_file(path, v)` เมื่อ `v` ว่าง | `Ok(0)` ได้ไฟล์ว่าง |
  | `fs.write_file(path, v)` เมื่อ `v` เป็น `Vec[i64]` | `E0202` |
  | `text.from_utf8(v, 0, v.len() + 1)` | `Err` เหมือนช่วงผิดของ `[]u8` |

- **ตัวอย่างการใช้:**

  ```vex
  var out Vec[u8] = collections.vec_new(1024)
  for var i i64 = 0; i < 2000; i += 1 {
      out.append_str("row ", i, "\n")
  }
  _ = fs.write_file("report.txt", out)?
  ```

- **เกณฑ์รับงาน:**
  1. ทุกแถวของตารางมีเทสต์ ส่วนแถวที่รันได้ต้องได้ผลตรงกันทั้ง `vex run`, `vex build` และ `--release`
  2. มีเทสต์ของข้อความภาษาไทย, ค่าเดียวที่ยาวกว่าความจุสองเท่า, `vec_new(0)`, ค่าที่คำนวณไม่สำเร็จ และ taint
  3. ต่อ 1,000,000 ครั้งแล้วเขียนไฟล์ได้ตรงทุกไบต์ และจำนวนครั้งที่ขยายที่เก็บโตแบบ log
- **ขอบเขตงาน:** sema, ownership, IR และ verifier, สอง backend, runtime (ใช้ตัวจัดรูปแบบเดียวกับ `arena_str`), 03-usability, `std/README.md`, `vex guide` และ `skills/vex/SKILL.md`; ฟังก์ชัน runtime ใหม่ต้องเพิ่มใน `every_runtime_function_is_compared` ซึ่งต้องประกาศ `Spec-Change` และให้คนอนุมัติ (`D-035`)
- **ผลหลังทำจริง:** ทุกแถวของตารางตรงกันทั้ง `vex run`, `vex build` และ `--release`; ต่อ 1,000,000 ครั้งได้ไฟล์ตรงทุกไบต์โดยขยายที่เก็บไม่เกิน 20 ครั้ง; ค่าชั่วคราว เช่น `fs.write_file("a", make())` คืนหน่วยความจำหลังจบ statement; ระหว่างเขียนแผนพบช่องโหว่เดิมที่อาร์กิวเมนต์ตัวหลังคืน container ที่ตัวหน้าถืออยู่ จึงแก้ก่อนใน `BUG-071`
- **ยังไม่ทำ:** ต่อ `[]u8` ทั้งก้อน, พิมพ์ `Vec[u8]` ด้วย `io.print` โดยตรง, `clear`, อ่านไฟล์ลง `Vec[u8]`, กำหนดจำนวนทศนิยมหรือเติมศูนย์
- **ทางที่ไม่เลือก:**
  - ให้ `v[:]` คืน `[]u8`: ใช้กับทุกฟังก์ชันที่รับ slice ได้ แต่ต้องมีกฎใหม่ที่ห้ามใช้ slice เดิมหลัง `v` ขยาย ย้าย หรือหมดอายุ ถ้ากฎมีช่องโหว่จะอ่านหน่วยความจำที่คืนแล้ว เพิ่มทีหลังได้โดยไม่ต้องแก้ข้อ 1–5
  - เพิ่มชนิด `StringBuilder`: รับประกัน UTF-8 ได้ จึงไม่ต้องตรวจซ้ำ แต่เพิ่มชนิดที่เป็นเจ้าของหน่วยความจำอีกตัว ทั้งที่ `Vec[u8]` มีกฎย้ายและคืนครบแล้ว
  - เขียนด้วย Vex บน `[]u8` ที่ผู้เรียกจอง: ไม่ต้องแก้ compiler แต่ขยายไม่ได้ ผู้เรียกต้องรู้ขนาดก่อน
  - ใช้ชื่อ `append`: สั้นกว่า แต่ `append(65)` กับ `push(65)` ให้ผลต่างกันโดยชื่อไม่บอก
- **ผลเสียที่ยอมรับ:** ฟังก์ชันของผู้ใช้ที่รับ `[]u8` ยังรับ `Vec[u8]` ไม่ได้; การแปลงเป็น `str` ใช้หน่วยความจำเพิ่มเท่าความยาวข้อความ; ที่เก็บของ `Vec` ไม่ถูกล้างเป็นศูนย์ ข้อมูลลับที่ต่อลงไปจึงค้างใน heap ได้ (เป็นอยู่แล้วกับ `push`); มีเมธอดที่ใช้ได้กับ `Vec` ชนิดเดียว

## D-058 — slice มีสมาชิกที่เป็นเจ้าของ container ไม่ได้
- **สถานะ:** Accepted (ทำให้ `D-025` ข้อ 5 ครบ และปิด `KL-009`)
- **เหตุผล:** `D-025` ห้าม `hs[0] = S { v: ... }` อยู่แล้วเมื่อ `S` ถือ `Vec` แต่ยังเขียน `hs[0].v = mk()` และ `rep(inout hs[0].v)` ได้ ช่องนี้ทำให้เกิดปัญหาที่ลองยืนยันแล้วสามอย่าง
  1. **อ่านหน่วยความจำที่คืนแล้ว (`KL-009`):** `two(hs[0].v, repl(hs))`, `g(hs[0], hs)`, ชื่อที่สองของ slice และ `match` ผ่าน `vex check` แต่ได้ค่าขยะหรือโปรแกรมล่ม
  2. **หน่วยความจำรั่วทุกครั้ง:** `@arena` คืนเฉพาะที่เก็บของ slice ไม่คืน `Vec` ในสมาชิก วน 3,000 รอบ รอบละ 1 MiB ใต้เพดาน 1 GiB จึงได้ `out of memory`
  3. **ข้อมูลหายเงียบ:** สมาชิกจาก `arena_alloc` ยังไม่มี `Vec` จริง `hs[0].v.push(1)` จึงไม่ทำอะไร และ `len()` ยังเป็น `0`
- **ตัดสินใจ:**
  1. **กฎ:** ชนิด `[]T` ที่ `T` เป็นเจ้าของ container ตามนิยามใน `D-025` ข้อ 1 (รวม `Channel` และ struct, enum, `Result` ที่มีของเหล่านี้ข้างใน) เป็น `E0204`
  2. **ตรวจที่ชนิด ไม่ใช่ที่การเขียน:** ครอบคลุมพารามิเตอร์, ค่าคืน, ฟิลด์, ตัวแปร, `arena_alloc`, ชนิดที่ซ้อนอยู่ข้างใน และ generic หลังแทนชนิดแล้ว จึงไม่เหลือทางสร้างหรือส่ง slice แบบนี้
  3. **ข้อความ error:** ชี้ตรงชนิดที่เขียน บอกชื่อชนิดกับ container ที่อยู่ข้างใน และแนะนำให้เก็บ `{ start, len }` คู่กับ `Vec` แบนตัวเดียว
  4. **generic ใน `std`:** รายงานที่จุดเรียกของผู้ใช้ตาม `BUG-069`

  | โค้ด | ผล |
  |---|---|
  | `var hs []S = arena_alloc(2)` เมื่อ `S` มี `Vec[u8]` | `E0204` |
  | `func f(hs []S)`, `func f() []S`, ฟิลด์ `hs []S` | `E0204` |
  | `[]Vec[i64]`, `[]Map[i64, i64]`, `[]Channel[i64]`, `[][]S` | `E0204` |
  | `func f[T](a []T)` ที่เรียกด้วย `T` เป็น `S` | `E0204` ที่จุดเรียก |
  | `[]P` เมื่อ `P` มีแต่ตัวเลข, `str`, `[]i64` หรือ `Handle[T]` | ใช้ได้ |
  | `type Node struct { kids []Node }` | ใช้ได้ |
  | struct ที่มีทั้ง `Vec[u8]` และ `[]u8` | ใช้ได้ แต่เป็นสมาชิกของ slice ไม่ได้ |

- **วิธีแก้โค้ดที่ติด:** รวมข้อมูลไว้ใน `Vec` ตัวเดียว แล้วให้ slice เก็บช่วง

  ```vex
  type Row struct {
      start usize
      len usize
  }
  ```

- **เกณฑ์รับงาน:**
  1. ทุกแถวของตารางมีเทสต์ และโปรแกรมทั้งสี่แบบใน `KL-009` เป็น `E0204`
  2. โปรแกรมเดิมใน `std`, `tools`, `skills` และเทสต์ที่ไม่ใช้ slice แบบนี้ให้ผลเดิม
  3. `KL-009` เปลี่ยนเป็นปิดแล้ว และ `BUG-071` ไม่เหลือข้อ "ยังไม่ปิด"
- **ขอบเขตงาน:** sema, `vex explain E0204`, 02-safety, 03-usability, `vex guide`, `skills/vex/SKILL.md`, `KL-006`, `KL-009`; ไม่แตะ IR, backend และ runtime
- **เทสต์เดิมที่ต้องเปลี่ยน:** `runtime_parity_acceptance` และ `append_str_acceptance` ใช้ `[]Holder` เพื่อลอง `Vec` ที่ยังไม่ถูกสร้าง และ `bug071_acceptance` ใช้ `hs []S` เพื่อลองคนละสมาชิก ส่วน `std_in_vex_acceptance` ใช้ `[]Vec[i64]` กับ `slices.reverse` ซึ่งจะได้ error ที่บรรทัดประกาศแทน ต้องประกาศ `Spec-Change` และให้คนอนุมัติ (`D-035`)
- **ทางที่ไม่เลือก:**
  - ให้การแทนที่ container ใน slice ต้องรับเป็น `inout` แบบ `D-033` (ทางที่เสนอไว้ใน `KL-009`): โค้ดเดิมใช้ได้มากกว่า แต่ต้องติดตามชื่ออื่นของ slice ในทุกนิพจน์เพิ่ม และไม่แก้เรื่องหน่วยความจำรั่วกับข้อมูลหายเงียบ
  - ห้ามเฉพาะการเขียน `hs[i].v = ...` และ `inout hs[i].v`: เปลี่ยนน้อยกว่า แต่เหลือ slice ที่ `Vec` ข้างในว่างตลอดและ `push` แล้วหายเงียบ
  - ให้ `@arena` คืน container ในสมาชิกของ slice: ใช้งานได้สะดวกที่สุด แต่ต้องรู้ทุกสมาชิกที่เคยเขียน ต้องเพิ่ม drop ใน runtime (`KL-006`) และยังต้องแก้เรื่องชื่ออื่นของ slice อยู่ดี
- **ผลเสียที่ยอมรับ:** โค้ดที่เก็บ `Vec` ในสมาชิกของ slice และวันนี้ดูเหมือนทำงานได้จะคอมไพล์ไม่ผ่าน ต้องจัดข้อมูลใหม่; ถ้าวันหลังทำ `KL-006` จบ (container ซ้อน container) ต้องกลับมาผ่อนกฎนี้พร้อมกัน
- **ผลที่ได้:**
  - โปรแกรมที่รั่วและโปรแกรมที่ `push` แล้วหายเป็น `E0204` ตรง `[]S` และโปรแกรมทั้งสี่แบบของ `KL-009` ไม่ผ่าน `vex check` (`slice_elements_acceptance.rs`)
  - เทสต์เดิมที่ต้องเปลี่ยนมี 5 ตัวใน 4 ไฟล์ที่ระบุไว้ ไม่มีไฟล์ `.vex` ใดใน repo ติดกฎ
  - generic: ชนิดที่หัวฟังก์ชันหรือฟิลด์ของ struct ชี้จุดที่ผู้ใช้ระบุชนิดจริง ส่วนในตัวฟังก์ชัน generic ของผู้ใช้ชี้ในตัวฟังก์ชันเหมือน error อื่น; ชนิดเดียวกันที่รายงานตรงที่เขียนแล้วไม่รายงานซ้ำจาก generic
  - ลบการเทียบช่วงของ slice ใน `BUG-071` ที่เพิ่มใน `a1becb1` เพราะไม่มีทางถูกใช้แล้ว

## D-059 — `std/fs`: โฟลเดอร์ ลบ เปลี่ยนชื่อ และเขียนต่อท้าย
- **สถานะ:** Accepted (ผู้ใช้อนุมัติ 2027-01-02; ต่อจาก `D-056`, `D-057`)
- **เหตุผล:** `D-056` อ่านและเขียนได้ทีละไฟล์เท่านั้น โปรแกรมที่ต้องสร้างโฟลเดอร์ ไล่ดูไฟล์ ลบ เปลี่ยนชื่อ หรือเขียน log ต่อท้ายยังต้องขอ `ffi` และ `unsafe` เช่น `vexctl` ที่เรียก `mkdir` ของ C แล้วทิ้งผล จึงแยก "มีอยู่แล้ว" กับ "สร้างไม่ได้" ไม่ออก
- **ตัดสินใจ:**
  1. **ฟังก์ชัน:** เพิ่มเจ็ดตัว

  | `std/fs` | ผล |
  |---|---|
  | `append_file(path str, data) Result[usize, str]` | `data` เหมือน `write_file`; เขียนต่อท้ายไฟล์ สร้างไฟล์ถ้ายังไม่มี; คืนจำนวนไบต์ที่ต่อ |
  | `read_dir(path str, inout names Vec[str]) Result[usize, str]` | ต่อชื่อทุกรายการเข้า `names` แล้วคืนจำนวนที่ต่อ; เป็นชื่อเปล่า ไม่มี path นำหน้า ไม่มี `.` กับ `..` |
  | `is_dir(path str) Result[bool, str]` | เป็นโฟลเดอร์หรือไม่ โดยตาม symlink; ไม่มีอยู่ได้ `Ok(false)` เหมือน `exists` |
  | `create_dir(path str) Result[bool, str]` | สร้างหนึ่งชั้น; `Ok(true)` เมื่อสร้าง, `Ok(false)` เมื่อเป็นโฟลเดอร์อยู่แล้ว |
  | `remove_file(path str) Result[bool, str]` | `Ok(true)` เมื่อลบ, `Ok(false)` เมื่อไม่มีอยู่แล้ว; ถ้าเป็น symlink ลบตัว symlink |
  | `remove_dir(path str) Result[bool, str]` | ลบเฉพาะโฟลเดอร์ว่าง; ค่าคืนเหมือน `remove_file` |
  | `rename(from str, to str) Result[void, str]` | ย้ายหรือเปลี่ยนชื่อ; ถ้า `to` เป็นไฟล์อยู่แล้วจะถูกแทนที่ในขั้นเดียว |

  2. **`bool` บอกว่าเปลี่ยนอะไรไหม:** ไม่ต้องเรียก `exists` ก่อน ซึ่งผิดได้เมื่อโปรแกรมอื่นแก้ไฟล์ระหว่างสองคำสั่ง
  3. **ข้อความ error:** ใช้ชุดเดิมของ `D-056` และเพิ่มห้าข้อความ ทั้งหมดเป็นข้อความคงที่

  | ข้อความ | เมื่อ |
  |---|---|
  | `"already exists"` | `create_dir` บน path ที่เป็นไฟล์ |
  | `"not a directory"` | `read_dir` หรือ `remove_dir` บนไฟล์ หรือ `rename` โฟลเดอร์ไปทับไฟล์ |
  | `"directory not empty"` | `remove_dir` บนโฟลเดอร์ที่มีของ หรือ `rename` ไปทับโฟลเดอร์ที่มีของ |
  | `"different filesystem"` | `rename` ข้ามระบบไฟล์ ซึ่งไม่คัดลอกให้เอง |
  | `"invalid utf-8"` | `read_dir` เจอชื่อที่ไม่ใช่ UTF-8 |

  4. **ที่เก็บชื่อ:** `read_dir` คัดลอกชื่อลง `@arena` ชั้นในสุดเหมือน `text.from_utf8` จึงใช้นอก `@arena` ไม่ได้ และส่ง `names` ที่อยู่นอก `@arena` นั้นเป็น `E0209` เหมือน `names.push(arena_str(..))`; arena เต็มหยุดโปรแกรมด้วย `E0910`
  5. **ลำดับ:** ชื่อที่ต่อเข้าไปเรียงตามไบต์ ผลจึงเหมือนกันทุกเครื่อง ส่วนของเดิมใน `names` ไม่ถูกย้าย
  6. **เมื่อได้ `Err`:** `read_dir` ไม่เปลี่ยน `names`; `append_file` อาจต่อไปแล้วบางส่วน; ตัวอื่นไม่เปลี่ยนอะไร
  7. **การเขียนต่อท้าย:** เปิดด้วย `O_APPEND` ทุกครั้งที่เขียนจึงไปต่อท้ายจริงแม้มีหลายโปรแกรมเปิดไฟล์เดียวกัน แต่ข้อมูลก้อนใหญ่จากหลายโปรแกรมอาจสลับกันได้
  8. **สิทธิ์:** ใช้ capability `fs` เดิม; โฟลเดอร์ใหม่ได้ `0o777` หักด้วย umask
  9. **ที่อยู่ของโค้ด และ `vex test`:** ตาม `D-056` ข้อ 7–8

  | โค้ด | ผล |
  |---|---|
  | `fs.create_dir("a/b")` เมื่อไม่มี `a` | `Err("not found")` |
  | `fs.remove_file("dir")` | `Err("is a directory")` ทั้ง Linux และ macOS |
  | `fs.read_dir("empty", inout names)` | `Ok(0)` |
  | `names` เป็น `Vec[u8]` | `E0202` |
  | `names` เป็น `:=` หรือพารามิเตอร์ `let` | `E0205` |
  | `fs.read_dir(..)` นอก `@arena` | `E0202` เหมือน `text.from_utf8` |

- **ตัวอย่างการใช้:**

  ```vex
  @arena(65536) {
      var names Vec[str] = collections.vec_new(16)
      count := fs.read_dir("logs", inout names)?
      for var i usize = 0; i < count; i += 1 {
          name := names.get(i)?
          if strings.ends_with(name, ".tmp") {
              _ = fs.remove_file(arena_str("logs/", name))?
          }
      }
  }

  // เขียนโดยไม่เหลือไฟล์ครึ่งเดียว
  _ = fs.write_file("config.new", data)?
  fs.rename("config.new", "config")?
  ```

- **เกณฑ์รับงาน:**
  1. ทุกแถวของสามตารางมีเทสต์ที่ให้ผลตรงกันทั้ง `vex run`, `vex build` และ `--release`; แถวที่เครื่องทดสอบสร้างสถานการณ์ไม่ได้ต้องพิมพ์ `SKIP` พร้อมเหตุผล
  2. มีเทสต์ของชื่อไฟล์ภาษาไทย, โฟลเดอร์ที่มี 10,000 ไฟล์, symlink ที่ชี้ไฟล์ โฟลเดอร์ และที่ไม่มีอยู่, `names` ที่มีของเดิม และ `names` ไม่เปลี่ยนเมื่อได้ `Err`
  3. `lifetime_matrix.rs` มีแถวของ `read_dir` พร้อมคู่ที่ปลอดภัย (`D-037` ข้อ 4)
  4. `tools/vexctl` ใช้ `fs.create_dir` และลบ `mkdir` ออกจาก `extern "C"` (ยังต้องมี `ffi` และ `unsafe` สำหรับ `chdir`, `fork`, `execvp`, `waitpid`, `_exit`)
- **ขอบเขตงาน:** sema, ownership, IR, สอง backend, runtime, 03-usability, `std/README.md`, `vex guide`, `skills/vex/SKILL.md` และ `tools/vexctl`; ฟังก์ชัน runtime ใหม่ต้องเพิ่มใน `every_runtime_function_is_compared` ซึ่งต้องประกาศ `Spec-Change` และให้คนอนุมัติ (`D-035`)
- **ผลหลังทำจริง:** ทุกแถวของตารางให้ผลตรงกันทั้ง `vex run`, `vex build` และ `--release` บน Linux (`std_fs_acceptance.rs`); สี่โปรแกรมต่อไฟล์เดียวกันพร้อมกัน 2,000 บรรทัดได้ครบทุกบรรทัด; `read_dir` ให้ error รหัสเดียวกับ `names.push(arena_str(..))` ทุกกรณีที่ลอง; ส่วนของ macOS เขียนตามเอกสารของระบบแต่ยังไม่ได้รันจริง เพราะ CI มีแต่ Linux
- **ยังไม่ทำ:** ลบทั้งโฟลเดอร์พร้อมของข้างใน, สร้างหลายชั้นในคำสั่งเดียว, ขนาดและเวลาของไฟล์, เปลี่ยนสิทธิ์, สร้าง symlink, อ่านทีละส่วน, เปลี่ยนโฟลเดอร์ทำงาน (`chdir`)
- **ทางที่ไม่เลือก:**
  - ให้ `read_dir` เขียนชื่อต่อกันลง `Vec[u8]`: ไม่ต้องมี `@arena` และรับชื่อที่ไม่ใช่ UTF-8 ได้ แต่ผู้เรียกต้องตัดชื่อเองทุกครั้ง เพิ่มเป็นอีกฟังก์ชันทีหลังได้
  - ข้ามชื่อที่ไม่ใช่ UTF-8: ใช้ได้กับทุกโฟลเดอร์ แต่โปรแกรมจะไม่รู้ว่ามีไฟล์ที่มองไม่เห็น (ขัด `P1`)
  - ให้ `create_dir` และ `remove_file` เป็น `Err` เมื่อไม่มีอะไรต้องทำ: เหมือนคำสั่งของระบบ แต่ผู้เรียกส่วนใหญ่ต้องการแค่ให้ผลสุดท้ายถูก และจะต้องเทียบข้อความ error เอง
  - เพิ่ม `remove_all`: สะดวก แต่ path ผิดตัวเดียวลบข้อมูลทั้งโฟลเดอร์ และต้องกัน symlink ที่ถูกสลับระหว่างลบ ควรมี decision ของตัวเอง
- **ผลเสียที่ยอมรับ:** ชื่อไฟล์เสียชื่อเดียวทำให้อ่านโฟลเดอร์นั้นไม่ได้เลย; ผู้เรียกต้องเผื่อขนาด arena ให้พอกับชื่อทั้งหมด; ฟังก์ชันช่วยอย่าง `func logs(inout names Vec[str])` เติมชื่อให้ผู้เรียกไม่ได้ เพราะ `read_dir` ต้องอยู่ใน `@arena` ของฟังก์ชันเดียวกัน (กฎเดียวกับ `text.from_utf8`) จึงต้องเรียกตรงที่ใช้ชื่อ; การดูว่าแต่ละรายการเป็นโฟลเดอร์หรือไม่ต้องเรียก `is_dir` ทีละชื่อ; `rename` แทนที่ไฟล์ปลายทางโดยไม่ถาม

## D-060 — `std/process`: รันโปรแกรมและจับผลลัพธ์พร้อมสิทธิ์เข้มงวด
- **สถานะ:** Accepted (ผู้ใช้อนุมัติ 2027-01-02; ต่อจาก `D-019`, `D-022`, `D-056`, `D-059`)
- **เหตุผล:** โปรแกรมที่ต้องรันคำสั่งภายนอกยังต้องเรียก `fork`, `execvp`, `waitpid`, `chdir`, `_exit` ผ่าน `extern "C"` และ `unsafe` เช่น [tools/vexctl/main.vex](../../tools/vexctl/main.vex) ซึ่งไม่ลอง `waitpid` ใหม่เมื่อถูก `EINTR`, เรียก `io.eprint` ใน child หลัง `fork`, และเปลี่ยน cwd ของทั้งโปรเซส
- **ตัดสินใจ:**
  1. **ฟังก์ชัน:** เพิ่มโมดูลมาตรฐาน `std/process` มีสี่ตัว (ไม่ผ่าน shell ส่ง `argv` ตรงเข้า OS; ถ้า `args[0]` มี `/` รันตรง ไม่มี `/` ค้นใน `PATH`)

  | `std/process` | ผล |
  |---|---|
  | `run(args) Result[i32, str]` | รันในโฟลเดอร์ปัจจุบัน ใช้ `stdin`/`stdout`/`stderr` ร่วมกับแม่; `args` รับ `[]str` หรือ `Vec[str]` |
  | `run_in(dir str, args) Result[i32, str]` | เหมือน `run` แต่เริ่มลูกใน `dir` (ไม่เปลี่ยน cwd ของแม่) |
  | `capture(args, inout out Vec[u8], inout err Vec[u8], max_bytes usize) Result[i32, str]` | จับ `stdout` ต่อท้าย `out`, `stderr` ต่อท้าย `err`; `stdin` ของลูกเชื่อม `/dev/null` |
  | `capture_in(dir str, args, inout out Vec[u8], inout err Vec[u8], max_bytes usize) Result[i32, str]` | เหมือน `capture` แต่เริ่มลูกใน `dir` |

  2. **ค่าคืน `Ok(code)`:** จบปกติได้ `0..=255`; ถูก signal ปิดได้ `128 + signal` (เหมือน shell); exit code ที่ไม่ใช่ 0 ยังเป็น `Ok(code)` ส่วน `Err` ใช้เมื่อเริ่มโปรแกรมไม่สำเร็จหรืออินพุตผิด
  3. **เพดาน `max_bytes` และกัน deadlock:** อ่าน `stdout` และ `stderr` พร้อมกันด้วย `poll()`; `max_bytes` คุมยอดไบต์ที่จับได้ใหม่รวม `out + err` ของการเรียกครั้งนั้น (ของเดิมใน `out`/`err` ไม่ถูกนับและไม่ถูกลบ); ถ้าเกิน `max_bytes` ให้ส่ง `SIGKILL`, `waitpid` เก็บกวาด, คืนความยาว `out`/`err` กลับเท่าก่อนเรียก แล้วคืน `Err("output too large")`
  4. **สิทธิ์เข้มงวดกว่า `std/os`/`std/fs`:**
     - เพิ่ม capability `"process"` แยกจาก `"os"` และ `"fs"` ใน `vex.toml` (`E0242`)
     - **Project mode (มี `vex.toml`):** ต้องมี `"process"` ใน `capabilities` ทั้งไฟล์หลักและ dependency; CLI flag `--allow-process` ห้ามข้าม `vex.toml`
     - **Single-file mode (ไม่มี `vex.toml`):** ปิดเป็นค่าเริ่มต้น (`E0242`) เปิดได้เฉพาะเมื่อระบุ `--allow-process` บน CLI (`check`, `run`, `build`, `test`, `inspect`)
  5. **รายงานออดิตใน `vex inspect --unsafe --json` (และ text):** `capabilities.required` มี `"process"` และเพิ่มรายการ `"process_import"` (`use std/process`) กับ `"process_call"` (`process.run`/`run_in`/`capture`/`capture_in`) พร้อม `file:line:col` และ byte span ลงใน `unsafe_blocks` / `spans`
  6. **ข้อมูลลับ (`INH-002`):** ห้ามส่งค่าที่ติด taint จาก `@arena(..., zero_on_free)` เข้า `args` หรือ `dir` (`E0221`) เพราะ `argv` ปรากฏใน `ps`/`/proc/<pid>/cmdline`
  7. **ข้อความ error:** คงที่ ไม่มี path/arg อยู่ข้างใน จึงใช้ `?` กับ `arena_str` ได้

  | ข้อความ | เมื่อ |
  |---|---|
  | `"empty args"` | `args` ว่าง หรือ `args[0]` ว่าง |
  | `"invalid argument"` | สมาชิกใดใน `args` มีไบต์ NUL (`\0`) |
  | `"invalid path"` | `dir` ว่าง, มี NUL, หรือยาวเกินที่ระบบรับได้ |
  | `"directory not found"` | ไม่พบโฟลเดอร์ `dir` |
  | `"not a directory"` | `dir` ไม่ใช่โฟลเดอร์ |
  | `"not found"` | ไม่พบโปรแกรม `args[0]` (หรือใน `PATH`) |
  | `"is a directory"` | `args[0]` เป็นโฟลเดอร์ |
  | `"not executable"` | ไฟล์ไม่ใช่รูปแบบที่รันได้ (`ENOEXEC`) |
  | `"permission denied"` | ไม่มีสิทธิ์เข้า `dir` หรือไม่มีสิทธิ์รันโปรแกรม |
  | `"output too large"` | ยอดไบต์ใหม่รวม `out + err` เกิน `max_bytes` |
  | `"process error"` | กรณีระบบอื่นทั้งหมด |

  8. **ความปลอดภัยใน `@scope`/`spawn`:** เตรียม `argv` และค้น `PATH` ในโปรเซสแม่ก่อน `fork`, `fflush(stdout)` ก่อน `fork`, ใช้ `O_CLOEXEC` กับ pipe ทุกปลาย, ฝั่งลูกเรียกเฉพาะ syscall ที่ async-signal-safe (`dup2`, `chdir`, `execve`, เขียน `errno` กลับทาง pipe, `_exit(127)`), ฝั่งแม่ลอง `waitpid`/`poll`/`read` ใหม่เมื่อถูก `EINTR`; `capture` ที่ส่ง `out` กับ `err` เป็น `Vec` เดียวกันถูกปฏิเสธด้วย `E0204`
  9. **ที่อยู่ของโค้ด:** เป็น intrinsic ที่เรียก runtime Zig ชุดเดียว (`D-039`, `D-052` ข้อ 2)
- **ตัวอย่างการใช้:**

  ```vex
  var args Vec[str] = collections.vec_new(3)
  args.push("git")
  args.push("status")
  args.push("--short")
  var out Vec[u8] = collections.vec_new(256)
  var err Vec[u8] = collections.vec_new(64)
  code := process.capture_in(".", args, inout out, inout err, 65536)?
  ```

- **เกณฑ์รับงาน:**
  1. เทสต์ครอบคลุม 4 ฟังก์ชัน (ทั้ง `[]str` และ `Vec[str]`), ทุกแถวข้อความ error, non-zero exit code และ signal (`128 + sig`) ให้ผลตรงกันทั้ง `vex run`, `vex build` และ `--release`
  2. เทสต์กัน command injection (ช่องว่าง, `;`, `|`, `$(...)`, ภาษาไทย), `capture` ที่ลูกเขียน `stdout`/`stderr` สลับกันเกิน 128 KB ไม่ค้าง, `max_bytes` พอดี/เกิน 1 ไบต์/`0` และลูกที่ไม่จบเองถูก `SIGKILL` ไม่เหลือ zombie
  3. เทสต์สิทธิ์ครบ: project ไม่มี `"process"` (รวมทั้งเมื่อส่ง `--allow-process` และเมื่อมาจาก dependency) → `E0242`, single-file ไม่มี `--allow-process` → `E0242`, single-file มี `--allow-process` → ผ่าน, `zero_on_free` → `E0221`, `inout` ซ้ำ → `E0204`
  4. `vex inspect --unsafe --json` รายงาน `"process_import"` และ `"process_call"` พร้อมตำแหน่งจริง
  5. `tools/vexctl` เลิกใช้ `extern "C"` และ `unsafe` ทั้งหมด, `tools/vexctl/vex.toml` เหลือ `capabilities = ["fs", "os", "process"]` และ `vex check tools/vexctl/main.vex --locked` ผ่าน
- **ขอบเขตงาน:** sema, ownership, IR และ verifier, สอง backend, Zig runtime, `vex-cli` (`manifest.rs`, `main.rs`, `inspect.rs`), `vex-diag` (`explain.rs`, `guide.rs`), `docs/spec/03-usability.md`, `std/README.md`, `skills/vex/SKILL.md`, `tools/vexctl` และชุดเทสต์ (รวม `runtime_parity_acceptance.rs` ที่ประกาศ `Spec-Change:` ตาม `D-035`)
- **ผลหลังทำจริง:** `make verify` ผ่านทั้งหมด (รวม `cargo fmt --all -- --check`, `clippy -D warnings`, `runtime_zig`, `auto-audit` 18/18, `vac-check-vex` 5 ไฟล์ 33 เทสต์); `std_process_acceptance.rs` ผ่านครบ 6/6 (ทั้ง `vex run`, `vex build`, `vex build --release`, `[]str`/`Vec[str]`, `signal 143`, กัน command injection + ภาษาไทย, `stdout`/`stderr` สลับกันเกิน 128 KB ไม่ค้าง, `max_bytes` พอดี/เกิน 1 ไบต์/`0`/`SIGKILL` ลูกไม่จบ, `capture_in` ใน `sub`, `cat` ต่อ `/dev/null`, `run_in("sub", ["./adir"])` คืน `"is a directory"`, `process.capture` ใน `@scope`/`spawn`, ข้อความ error ครบ 11 รายการ, สิทธิ์เข้มงวดทั้ง project/single-file/`--allow-process`/dependency, `E0221`, `E0204`, `E0205`); `runtime_parity_acceptance.rs` ผ่านครบ 25/25 รวม `process_run` และ `process_capture`; `vex test std` ผ่าน 25/25; `tools/vexctl` ปลอด `extern "C"` และ `unsafe` ทั้งหมด (`vex check tools/vexctl/main.vex --locked` ผ่าน และ `vex inspect --unsafe --json` รายงาน `allowed/required: ["fs","os","process"]`, `process_import` ที่บรรทัด 7 และ `process_call` ที่บรรทัด 72)
- **ยังไม่ทำ:** ส่งข้อมูลเข้า `stdin` ของลูก, แก้ไข/ล้าง env ต่อคำสั่ง, รันแบบไม่รอ (`spawn`/`kill`/timeout), ยกเลิกผ่าน `CancelToken`, จำกัดสิทธิ์ราย dependency หรือ allowlist คำสั่งใน `vex.toml`
- **ทางที่ไม่เลือก:**
  - รวมสิทธิ์ไว้ใน `os`: ทำให้โปรแกรมที่แค่ต้องอ่าน `os.args()` หรือ `getenv()` รันคำสั่งอื่นได้ด้วย
  - เปิดไฟล์เดี่ยวให้ใช้ได้โดยไม่ต้องระบุ `--allow-process`: โปรแกรมที่รันคำสั่งอื่นทำได้เกือบทุกอย่าง จึงควร fail-closed (`P1`)
  - ผ่าน `sh -c`: เสี่ยง command injection และพฤติกรรมขึ้นกับ shell ของเครื่อง
  - จับเฉพาะ `stdout` หรืออ่านจนจบทีละ pipe: เสี่ยง deadlock เมื่อลูกเขียน `stdout` และ `stderr` สลับกันเกินขนาด pipe buffer
- **ผลเสียที่ยอมรับ:** สคริปต์ไฟล์เดี่ยวที่ใช้ `std/process` ต้องเติม `--allow-process` ทุกคำสั่ง; โปรแกรมลูกใน `capture` ที่หยุดเขียนแล้วนอนไม่จบยังรอไม่มีกำหนดเพราะไม่มี timeout; `out`/`err` ที่ถูก `append` ใน runtime ยังไม่ถูกล้างเป็นศูนย์ตอนคืน (เป็นอยู่แล้วกับ `Vec`)

## D-061 — `std/fs.read_to_vec`: อ่านไฟล์ลง `Vec[u8]` แบบขยายเองพร้อมเพดาน
- **สถานะ:** Accepted (ผู้ใช้อนุมัติ 2027-01-02; ต่อจาก `D-056`, `D-057`, `D-059`, `D-060`)
- **เหตุผล:** `fs.read_file` เดิมรับ `[]u8` จึงต้องเดาขนาด buffer ก่อนอ่าน ถ้าเล็กไปได้ `Err("file too large")` ส่วนการอ่านข้อมูลไม่ทราบขนาด (เช่น config, รายงาน, `/proc`) สะดวกกว่าเมื่อใช้ `Vec[u8]` ที่ขยายเองได้โดยยังกำหนดเพดาน `max_bytes` ชัดเจน
- **ตัดสินใจ:**
  1. **ฟังก์ชันใหม่ใน `std/fs`:** `read_to_vec(path str, inout out Vec[u8], max_bytes usize) Result[usize, str]` และคง `read_file(path str, inout buf []u8) Result[usize, str]` ไว้ไม่เปลี่ยน
  2. **ต่อท้าย `out`:** อ่านจนจบไฟล์จริง (ไม่เชื่อขนาดจาก `stat` จึงใช้กับ `/proc` และ pipe ได้, เปิดด้วย `O_CLOEXEC`, ลองใหม่เมื่อ `EINTR`) แล้วต่อท้าย `out` คืนจำนวนไบต์ที่อ่านได้ใหม่
  3. **เพดาน `max_bytes`:** คุมเฉพาะยอดไบต์ที่อ่านได้ใหม่จากไฟล์ครั้งนี้ (ของเดิมใน `out` ไม่ถูกนับและไม่ถูกลบ); ไฟล์พอดี `max_bytes` ผ่าน; เกินแม้ 1 ไบต์ (รวม `max_bytes == 0` กับไฟล์ไม่ว่าง) คืน `Err("file too large")`
  4. **คืนสภาพเมื่อได้ `Err`:** คืน `out.len` กลับเท่าก่อนเรียก (เหมือน `fs.read_dir` และ `process.capture`)
  5. **หน่วยความจำไม่พอ (OOM):** หยุดโปรแกรมด้วย `E0910: out of memory` พร้อมตำแหน่งจริง
  6. **ข้อความ error และสิทธิ์:** ใช้ชุดข้อความ error เดิมของ `D-056` (`"not found"`, `"permission denied"`, `"is a directory"`, `"invalid path"`, `"file too large"`, `"io error"`) และ capability `fs` เดิม (`E0242`); ใช้นอก `@arena` ได้; `out` ที่ไม่ mutable เป็น `E0205`; `spawn` แย่ง `inout out` เป็น `E0204`
  7. **ข้อมูลลับ (`INH-002`):** ที่เก็บชั่วคราวบน stack ของ runtime ถูกล้างด้วย `wipe` ก่อนกลับ แต่ที่เก็บของ `Vec[u8]` ไม่ถูกล้างเป็นศูนย์ตอนคืน (เป็นอยู่แล้วกับ `Vec`) ข้อมูลลับจึงควรใช้ `fs.read_file` ลง `[]u8` ใน `@arena(..., zero_on_free)` แทน
  8. **ที่อยู่ของโค้ด:** เป็น intrinsic ที่เรียก runtime Zig ชุดเดียว (`D-039`, `D-052` ข้อ 2)
- **ตัวอย่างการใช้:**

  ```vex
  var out Vec[u8] = collections.vec_new(1024)
  used := fs.read_to_vec("report.txt", inout out, 1048576)?
  ```

- **เกณฑ์รับงาน:**
  1. เทสต์ใน `std_fs_acceptance.rs` ผ่านทั้ง `vex run`, `vex build` และ `--release`: ไฟล์ว่าง, พอดี `max_bytes`, เกิน 1 ไบต์ (rollback), `max_bytes == 0`, ชื่อภาษาไทย, `/proc/self/status`, `/dev/zero`, ไฟล์ 2 MiB ขยายเองตรงทุกไบต์ และชุด error เดิม (`"not found"`, `"is a directory"`, `"invalid path"`, `"permission denied"` โดย `SKIP` ถ้ารันเป็น root)
  2. เทสต์ปฏิเสธ `[]u8`/`Vec[i64]` (`E0202`), `out` ไม่ mutable (`E0205`), `spawn` แย่ง `inout out` (`E0204`) และโปรเจกต์ไม่มี capability `fs` (`E0242`)
  3. มี Zig unit test และเคส `file_read_to_vec` ใน `runtime_parity_acceptance.rs` (ประกาศ `Spec-Change:` ตาม `D-035`)
- **ขอบเขตงาน:** sema, ownership, IR และ verifier, สอง backend, Zig runtime, `std_fs_acceptance.rs`, `runtime_parity_acceptance.rs`, `03-usability.md`, `std/README.md`, `guide.rs` และ `SKILL.md`
- **ผลหลังทำจริง:** `make verify` ผ่านทั้งหมด (รวม `cargo fmt --all -- --check`, `clippy -D warnings`, `runtime_zig` ที่มี Zig unit test ของ `fs_read_to_vec`, `std_fs_acceptance.rs` 45/45, `runtime_parity_acceptance.rs` 25/25 รวม `file_read_to_vec`, `guide_and_skill_acceptance.rs` 10/10, `auto-audit` 18/18 และ `vac-check-vex` 5 ไฟล์ 33 เทสต์)
- **ทางที่ไม่เลือก:**
  - overload `fs.read_file(path, inout out, max_bytes)`: ชื่อเดียวกับของเดิม แต่ชื่อแยก `read_to_vec` สื่อชัดว่าต่อท้าย `Vec` ไม่ทับของเดิม และทำให้ `read_file` มีลายเซ็นเดียว
  - ไม่อั้นขนาด (`max_bytes`): เสี่ยง OOM จากไฟล์ใหญ่หรือไฟล์พิเศษเช่น `/dev/zero`
- **ผลเสียที่ยอมรับ:** ต้องระบุ `max_bytes` ทุกครั้งที่เรียก; `Vec` ไม่ล้าง heap เป็นศูนย์ตอนคืน จึงไม่เหมาะกับข้อมูลลับ

## D-062 — `std/fmt`: จัดรูปแบบตัวเลข (จำนวนทศนิยมและเติมศูนย์)
- **สถานะ:** Accepted (ผู้ใช้อนุมัติ 2027-01-02; ต่อจาก `D-029`, `D-031`, `D-032`, `D-057`)
- **เหตุผล:** รายงานและตารางต้องการทศนิยมจำนวนหลักคงที่ (เช่น `3.14`) และเลขเติมศูนย์ข้างหน้า (เช่น `007`, `-007`, `00ff`) ซึ่งค้างอยู่ในหัวข้อ "ยังไม่ทำ" ของ `D-029`, `D-031`, `D-032` และ `D-057`
- **ตัดสินใจ:**
  1. **โมดูลใหม่ `use std/fmt`:** ไม่ต้องใช้ capability และไม่มี `unsafe`; มี 8 ฟังก์ชัน แบ่งเป็น 2 ชุดสมมาตร (ชุดต่อท้าย `inout Vec[u8]` ที่ใช้นอก `@arena` ได้ และชุดคืน `str` ใน `@arena` ชั้นในสุด)

  | ต่อท้าย `inout out Vec[u8]` (`void`) | คืน `str` ใน `@arena` | ผลตัวอย่าง |
  |---|---|---|
  | `fixed(inout out, x f64, decimals usize)` | `fixed_str(x f64, decimals usize) str` | `3.14159, 2` → `"3.14"` |
  | `int(inout out, n i64, width usize)` | `int_str(n i64, width usize) str` | `7, 3` → `"007"`, `-7, 4` → `"-007"` |
  | `uint(inout out, n u64, width usize)` | `uint_str(n u64, width usize) str` | `7, 3` → `"007"` |
  | `hex(inout out, n u64, width usize)` | `hex_str(n u64, width usize) str` | `255, 4` → `"00ff"` |

  2. **ทศนิยม (`fixed` / `fixed_str`):**
     - ปัดเศษแบบ **round half to even** (`2.5` → `"2"`, `3.5` → `"4"`, `-2.5` → `"-2"`, `-3.5` → `"-4"`) บนค่า binary64 จริง ไม่ผ่าน `x * 10^d` จึงไม่เกิด double-rounding หรือ overflow แม้กับค่าใหญ่ถึง `1e308`
     - `decimals = 0` ไม่มีจุดทศนิยม
     - ค่าพิเศษตรงกับ `D-031`: `NaN` → `"NaN"`, `inf` → `"inf"`, `-inf` → `"-inf"`, `-0.0` → `"-0.00"` (คง signbit)
     - สำหรับ `decimals > 1074` (เกินความละเอียดต่ำสุดของ `f64` ที่ `5e-324`) คำนวณหลักจริงถึง 1074 แล้วเติมศูนย์ต่อท้ายให้ครบ
  3. **จำนวนเต็มและฐานสิบหก (`int`, `uint`, `hex`):**
     - เติม `'0'` นำหน้าจนครบ `width`; ถ้ายาวเกิน `width` ไม่ตัดเลขทิ้ง
     - `int`: เครื่องหมาย `-` อยู่หน้าศูนย์และนับรวมใน `width` (`-7, 4` → `"-007"`, `-7, 2` → `"-7"`); จัดการ `i64::MIN` (`-9223372036854775808`) ได้โดยไม่ overflow
     - `uint`: รองรับ `u64` เต็มช่วงถึง `18446744073709551615`
     - `hex`: ฐาน 16 ตัวพิมพ์เล็ก (`0-9a-f`)
  4. **หน่วยความจำและความปลอดภัย:**
     - ชุด `Vec[u8]`: จองความจุครั้งเดียวก่อนเขียน, OOM หรือความยาวล้นหยุดด้วย `E0910: out of memory`; ตรวจ `inout` (`E0204`/`E0205`); ถ้าอาร์กิวเมนต์ติด taint `zero_on_free` ให้ `out` ติดด้วย (`E0221`)
     - ชุด `*_str`: เรียกนอก `@arena` เป็น `E0202`, arena เต็มเป็น `E0910`, สืบทอดอายุของ `@arena` ชั้นในสุด (`E0209`) และติด taint `zero_on_free` จากทั้ง arena และอาร์กิวเมนต์ (`E0221`)
  5. **ที่อยู่ของโค้ด:** เป็น intrinsic ที่เรียก runtime Zig ชุดเดียว (`D-039`, `D-052` ข้อ 2) ผลตรงกันทุกไบต์ทั้ง `vex run`, `vex build` และ `--release`
- **ตัวอย่างการใช้:**

  ```vex
  var report Vec[u8] = collections.vec_new(64)
  report.append_str("#")
  fmt.uint(inout report, 7, 3)
  report.append_str(" total=")
  fmt.fixed(inout report, 3.14159, 2)

  @arena(256) {
      io.println("id=", fmt.int_str(7, 3), " val=", fmt.fixed_str(3.14159, 2))
  }
  ```

- **เกณฑ์รับงาน:**
  1. เทสต์ใน `std_fmt_acceptance.rs` ผ่านครบทั้ง 8 ฟังก์ชันตรงกันทุกไบต์ทั้ง `vex run`, `vex build` และ `--release` (รวม round half to even, `-0.0`, `NaN`/`inf`/`-inf`, `1e308`, `5e-324` ที่ `decimals = 1074` และ `1100`, `i64::MIN`, `u64::MAX`, `hex`, `width` เล็ก/ใหญ่)
  2. เทสต์ compile-fail ครบ: `*_str` นอก `@arena` (`E0202`), คืน `*_str` ออกนอก `@arena` (`E0209`), taint `zero_on_free` (`E0221`), `inout` ไม่ mutable (`E0205`), `spawn` แย่ง `inout out` (`E0204`), และใช้ได้เมื่อ `capabilities = []`
  3. มี Zig unit test, เทสต์ใน `lifetime_matrix.rs`, และเคส `fmt_numbers` ใน `runtime_parity_acceptance.rs` (ประกาศ `Spec-Change:` ตาม `D-035`)
- **ขอบเขตงาน:** sema, ownership, IR และ verifier, สอง backend, Zig runtime, `std_fmt_acceptance.rs`, `lifetime_matrix.rs`, `runtime_parity_acceptance.rs`, `03-usability.md`, `std/README.md`, `guide.rs` และ `SKILL.md`
- **ผลหลังทำจริง:** ระหว่างทำพบว่า `std.fmt.float.render` ของ Zig 0.17.1 ปัดแบบครึ่งออกจากศูนย์ (`2.5` → `3`) จึงแทนด้วย `formatFixedExact` (exact binary64 round half to even บน fixed stack bigint ใน `rt/vexrt.zig` ไม่มี heap และไม่ขึ้นกับ locale); `make verify` ผ่านทั้งหมด (รวม `cargo fmt --all -- --check`, `clippy -D warnings`, `runtime_zig` 14/14, `std_fmt_acceptance.rs` 2/2, `lifetime_matrix.rs` 14/14, `runtime_parity_acceptance.rs` 25/25 รวม `fmt_numbers`, `guide_and_skill_acceptance.rs` 10/10, `auto-audit` 18/18 และ `vac-check-vex` 5 ไฟล์ 33 เทสต์)
- **ยังไม่ทำ:** เติมช่องว่าง, จัดชิดซ้าย/ขวา, ตัวคั่นหลักพัน (`,`), เลขวิทยาศาสตร์ที่กำหนดหลัก, ฐาน 2/8, และฐาน 16 ตัวพิมพ์ใหญ่ (`HEX`)
- **ทางที่ไม่เลือก:**
  - เฉพาะรุ่น `inout Vec[u8]`: เรียบง่ายกว่า แต่เวลาพิมพ์ค่าสั้นๆ ด้วย `io.println` หรือ `arena_str` ต้องสร้าง `Vec[u8]` แยกทุกครั้ง
  - ปัดแบบ round half away from zero: ตรงกับ `math.round` แต่ผู้ใช้ออกแบบเลือก round half to even ตามมาตรฐาน IEEE 754 / `printf` / Rust / Go / Zig
  - คูณ `x * 10^d` ด้วย `f64` ใน Vex ล้วน: overflow ที่ค่าใหญ่ และเกิด double-rounding ที่จุดกึ่งกลาง
- **ผลเสียที่ยอมรับ:** ต้องจำชื่อคู่ `fixed`/`fixed_str`, `int`/`int_str`, `uint`/`uint_str`, `hex`/`hex_str`; `fixed` ปัดแบบ half-to-even ต่างจาก `math.round` (`D-055`) ที่ปัดครึ่งออกจากศูนย์; `Vec[u8]` ไม่ล้าง heap เป็นศูนย์ตอนคืน (`INH-002`)
