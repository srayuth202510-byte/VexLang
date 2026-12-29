# Vex Programming Language — Project Plan

> **Vision:** Compile เร็วระดับ Go, Memory Safe ระดับ Rust (Zero GC), เห็นต้นทุนฮาร์ดแวร์ชัดเจน (Zero Hidden Allocation), เป็นมิตรกับ AI Agent และรองรับภาษาไทยระดับ First-Class

---

## 1. Core Design Pillars (เสาหลักของภาษา)

1. **Memory Safety without Borrow Checker:**
   - ใช้ระบบ **Local Ownership + Second-Class References + Law of Exclusivity**
   - แยกโหมดพารามิเตอร์ชัดเจน 3 แบบ: `let` (ค่าเริ่มต้น, ยืมอ่าน), `inout` (ยืมแก้แบบ exclusive), `move` (โอนความเป็นเจ้าของ) — บังคับเขียน `inout` / `move` ชัดเจนทั้งหัวฟังก์ชันและจุดเรียก
   - ห้ามเก็บ Reference ลง `struct`, ห้ามคืนค่า Reference จากฟังก์ชัน และห้าม closure จับ Reference แล้วหลุดออกนอก scope
   - ตรวจ Aliasing / Exclusivity ภายใน 1 ฟังก์ชันจบใน $O(n)$ (เช่น ห้ามส่ง `inout` ของตัวแปรเดียวกันซ้ำ และห้ามแก้ไข container ระหว่างถือ reference ข้างใน)

2. **Explicit Memory & Resource Management:**
   - ทุกการจอง Memory ผ่าน lexical `@arena` (คืน memory ทั้งก้อนเมื่อจบ scope) เพื่อรองรับ Cache Locality และหลีกเลี่ยง Pointer Chasing
   - รองรับ **`@arena(4KB, zero_on_free)`** สำหรับข้อมูลลับ/token เพื่อล้าง RAM เป็น `0` อัตโนมัติเมื่อจบ scope
   - ใช้ `SlotMap[T]` + `Handle[T]` (Generational Index) สำหรับโครงสร้างข้อมูลแบบกราฟหรือการอ้างอิงข้ามเจ้าของ
   - ใช้ **`defer`** สำหรับคืน non-memory resource (file, socket, lock) อย่างชัดเจน แทน implicit destructor เพื่อคงหลักการ *Zero Hidden Cost*

3. **Go-like Minimalism & Fast Parsing:**
   - ไวยากรณ์แนว **Go** (`package`, `func`, `type ... struct/enum/interface`, `[]T` slices, `:=` immutable vs `var` mutable, `u64(x)` explicit cast, ไม่มี `;`, ไม่มี `->`, ไม่มี `:` ในพารามิเตอร์)
   - ใช้ **`pub`** คุม visibility แทนตัวพิมพ์ใหญ่ของ Go เพราะภาษาไทยไม่มีตัวพิมพ์ใหญ่-เล็ก
   - Statement grammar แบบ `LL(1)` / `LL(2)` + **Pratt Parsing** สำหรับ expression เพื่อความเร็วและทำ tooling (formatter/LSP) ได้ง่าย
   - ใช้ไวยากรณ์ Generics แบบ `[T]` (เช่น `SlotMap[Node]`, `Slice[u8]`) เพื่อหลีกเลี่ยงความกำกวมกับเครื่องหมาย `<` / `>`
   - ไม่มี Circular Module Dependency และไม่มี Macro ที่แก้ไข AST แบบซับซ้อน

4. **Dual-Backend Architecture (Option A — Rust Compiler):**
   - **Dev / Default (`vex run`, `vex test`):** ใช้ **`cranelift-jit`** รันในหน่วยความจำทันทีโดยไม่ต้องรอ linker เพื่อให้ feedback loop ของคนและ AI Agent ไวระดับหลักสิบมิลลิวินาที
   - **Dev AOT Binary (`vex build`):** ใช้ **`cranelift-object` + system linker (`lld` / `cc`)** เพื่อสร้าง native binary จริง
   - **Production / Release (`vex build --release`):** ใช้ **LLVM** สำหรับ SIMD, auto-vectorization, aggressive optimization และ cross-compilation
   - สลับ Backend **ระดับทั้ง build profile** แทนการระบุระดับฟังก์ชัน เพื่อตัดปัญหา cross-backend ABI mismatch (struct layout, calling convention, debug info)

5. **AI-Agent-Friendly & Deterministic Tooling:**
   - **Structured Machine-Readable Diagnostics (`--format=json`):** พ่น error code คงที่, ตำแหน่ง span แม่นยำ และ **`suggested_edits`** (patch พร้อม apply) เพื่อให้ Agent แก้บั๊กจบได้ในรอบเดียว
   - **Semantic Query Commands (`vex inspect --json`, `vex inspect --unsafe --json`, `vex graph --json`):** ให้ Agent ถาม compiler โดยตรงเพื่อดึง signature, struct layout, จุดใช้ `unsafe`, call graph และจุดใช้ `@arena` โดยไม่เปลือง token grep ทั้ง repo
   - **Separated Test Files (`*_test.vex`):** แยกไฟล์เทสต์แบบ Go (รองรับทั้ง `package foo` white-box และ `package foo_test` black-box) ทำให้ `vex build` ข้ามไฟล์เทสต์ได้เร็วขึ้น และต่อกับระบบกัน AI โกงแบบ **`TesWayAiHa` `L2a` (`vac-check --lang vex`)** ได้โดยตรง
   - **Positive Evidence on Green (`vex test --format=json`):** ห้ามแปล `0 tests ran` เป็น `passed`; ต้องรายงานจำนวนเทสต์, span และ digest ชัดเจนทุกครั้ง
   - **Compiler Type-State & Fail-Closed (`P1`/`P8`):** บังคับในตัวคอมไพเลอร์ด้วย type system ของ Rust (`Ast<Unchecked>` → `Ast<Typed>` → `IrModule<Verified>`) กันโค้ดที่ยังไม่ผ่านการตรวจหลุดเข้า backend
   - **One Canonical Way:** zero-config `vex fmt` และบังคับระบุ type และโหมดพารามิเตอร์ชัดเจน (`let`/`inout`/`move`)

6. **First-Class UTF-8 & Thai Language Support (Level 2):**
   - `str` เป็น valid UTF-8 แท้ พร้อม API แยกชัดเจนระหว่าง `bytes`, `codepoints`, และ **Grapheme Clusters** (จัดการสระ/วรรณยุกต์ไทยไม่ให้ขาดกลางหรือสระลอย) + Unicode NFC normalization ใน `std/text`
   - รองรับ **Unicode / Thai Identifiers (`UAX #31`)** พร้อม NFC normalization ใน lexer (เขียน `type ผู้ใช้ struct`, `func คำนวณภาษี(...)` ได้) โดยคง **English keywords เป็น canonical syntax**
   - รองรับ **Thai Compiler Diagnostics (`--lang=th`)** ควบคู่กับ `--lang=en`

7. **Fast & First-Class Debugging:**
   - **Source-Mapped Panics & `dbg(expr)`:** เมื่อเจอ integer overflow, slice out-of-bounds หรือ `assert` ตกใน dev build จะพิมพ์ `file:line:col`, โค้ดบรรทัดนั้น, ค่าจริงที่ทำให้พัง และ stack trace (`--lang=en|th`, `--format=json`); built-in `dbg(expr)` พิมพ์ชื่อนิพจน์ + ค่า + type แล้วคืนค่าเดิมต่อได้ และ **compiler บล็อก `dbg(...)` ใน `--release`**
   - **Zero-Alloc Error Return Trace:** ใน dev build บันทึกจุดเกิด `Err(...)` และทุกจุด `?` ที่ไหลผ่านลงใน fixed ring buffer บน stack (Zero Hidden Allocation) เพื่อไล่เส้นทาง error ได้ทันทีโดยไม่ต้องเปิด debugger
   - **Arena & SlotMap Telemetry:** `--trace-arena` รายงานยอดจองจริง, peak usage (%) และจำนวน byte ที่ล้างด้วย `zero_on_free` แยกตาม `file:line`; dev-mode `SlotMap` stale-handle diagnostics ชี้ตำแหน่งที่สร้าง/ลบ handle และเลข generation ที่ไม่ตรงกัน
   - **IR-Level Structured Execution Trace (`--trace --format=json`):** instrument ที่ระดับ `vex-ir` ก่อนส่งเข้า `cranelift-jit` ด้วย bounded ring buffer สำหรับ `vex run` / `vex test -f <name>` โดย **ห้าม log ข้อมูลภายใน `@arena(..., zero_on_free)`** (`INH-002`)
   - **Native Debugger Support:** เปิด emit DWARF debug info เป็นค่าเริ่มต้นใน dev (`cranelift-object`), รองรับ `--release --debug` (LLVM), และมี pretty-printers สำหรับ `gdb`/`lldb` เพื่อแสดง UTF-8 `str`, `[]T`, `Result[T, E]` และ `SlotMap[T]`

---

## 2. Core Language Specification Overview (ภาพรวมสเปกภาษา)

- **Type System:** `type ... struct`, Tagged Union (`type ... enum`), `type ... interface` แบบเรียบง่าย และ Generics (`[T]`)
- **Visibility:** ใช้ `pub` สำหรับ symbol ที่เปิดออกนอก package (แทนกติกาตัวพิมพ์ใหญ่ของ Go)
- **Variables & Mutability:** `:=` สำหรับ immutable binding และ `var` สำหรับ mutable binding เพื่อให้ Local Ownership วิเคราะห์ได้แม่นยำ
- **Ergonomics without Returning References:**
  - ใช้ **Scoped Access / Iterator** สำหรับเข้าถึงและวนอ่านข้อมูลใน container แบบ zero-copy
  - ใช้ **`SlotMap[T]` + `Handle[T]`** สำหรับการอ้างอิงระยะยาวหรือข้ามเจ้าของ
- **Error Handling:** ใช้ Explicit `Result[T, E]` คู่กับ operator `?` (ไม่มี Exception และไม่มี hidden control flow)
- **C FFI:** รองรับการประกาศ `extern "C"` โดยตรงตั้งแต่ Phase 1 เพื่อเรียก OS syscall และพัฒนา `std/io`
- **Lexer & Syntax Ergonomics:** รองรับ unit literals (เช่น `64KB`, `4KB`), `@arena`, และ `*_test.vex`
- **String & Thai Text Model:** valid UTF-8 `str`, grapheme-cluster iteration/slicing และ Unicode NFC normalization (`std/text`)
- **Identifiers & Canonical Syntax:** Unicode/Thai identifiers (`UAX #31` + NFC) ควบคู่ English keywords (`package`, `func`, `type`, `struct`, `enum`, `pub`, `var`, `inout`, `move`, `defer`)
- **Separated Tests:** ไฟล์ `*_test.vex` แบบ Go (`package billing` สำหรับ white-box และ `package billing_test` สำหรับ black-box)
- **Diagnostics & Agent Query Interface:** `--format=json` (error codes, spans, `suggested_edits`), `--lang=en|th`, และ `vex inspect` / `vex inspect --unsafe` / `vex graph --json`
- **Numeric Safety:** fixed-width types (`i8..i64`, `u8..u64`, `f32`, `f64`, `usize`), ห้าม implicit numeric conversion (ใช้ `u64(x)` ชัดเจน), ใช้ **checked overflow** ใน dev build และมี explicit wrapping operator (เช่น `+%`, `*%`)
- **`unsafe` Boundary:** จำกัดขอบเขต `unsafe { ... }` เฉพาะ raw pointer, `extern "C"`, และโครงสร้างพื้นฐานใน `std` (`Arena`, `SlotMap`, `Slice`) และตรวจสอบทั้งหมดได้ผ่าน `vex inspect --unsafe --json`
- **First-Class Debugging:** built-in `dbg(expr)` (dev-only, บล็อกใน `--release`), zero-alloc **Error Return Trace** สำหรับ `?`, `--trace` / `--trace-arena` telemetry และ DWARF debug info + `gdb`/`lldb` pretty-printers

### Taste of Vex (ตัวอย่างไวยากรณ์แบบ Go + `*_test.vex`)

`billing.vex`:

```vex
package billing

pub type ข้อผิดพลาด enum {
    จำนวนติดลบ
    ส่วนลดเกินกำหนด(u8)
}

pub type รายการสินค้า struct {
    ชื่อ       str
    ราคาหน่วย u64
    จำนวน     u32
}

pub func คำนวณยอดสุทธิ(สินค้า []รายการสินค้า, ส่วนลด u8) Result[u64, ข้อผิดพลาด] {
    if ส่วนลด > 100 {
        return Err(ข้อผิดพลาด.ส่วนลดเกินกำหนด(ส่วนลด))
    }

    var รวม u64 = 0
    for ชิ้น := range สินค้า {
        ยอดย่อย := ชิ้น.ราคาหน่วย * u64(ชิ้น.จำนวน)
        รวม = รวม + ยอดย่อย
    }

    ยอดลด := (รวม * u64(ส่วนลด)) / 100
    return Ok(รวม - ยอดลด)
}

pub func ตรวจสอบโทเคน(path str) Result[bool, str] {
    @arena(4KB, zero_on_free) {
        f := io.Open(path)?
        defer f.Close()

        token := f.ReadAll()?
        return Ok(token.ByteLen() == 64)
    }
}
```

`billing_test.vex`:

```vex
package billing_test

import "billing"
import "std/testing"

func Testคำนวณยอดสุทธิ(inout t testing.T) {
    ตะกร้า := []billing.รายการสินค้า{
        {ชื่อ: "กาแฟ", ราคาหน่วย: 6500, จำนวน: 2},
        {ชื่อ: "ขนมปัง", ราคาหน่วย: 4500, จำนวน: 1},
    }

    ยอด := t.must(billing.คำนวณยอดสุทธิ(ตะกร้า, 10))
    t.eq(ยอด, 15750)
}
```

---

## 3. Implementation Stack & Repository Architecture (โครงสร้างโปรเจกต์)

**Host Compiler Language:** **Rust (Cargo workspace)**
- ผสานกับ **Cranelift** ได้โดยตรงในฐานะ crate ของ Rust โดยไม่ต้องพึ่ง FFI
- เชื่อมต่อ **LLVM** ได้ผ่าน `inkwell` / `llvm-sys` สำหรับ build profile `--release`
- ใช้ workspace lints แบบเข้ม (`unsafe_code = "forbid"`, `unwrap_used`/`expect_used` เป็น warning ในโค้ดจริง) และแนวทาง zero-dep ที่จำเป็นเพื่อคอมไพล์เร็วและปลอดภัย

```text
vex/
├── AGENTS.md                   # กฎการทำงานของ AI Agent (P1/P4/P5/P8, D-054)
├── Makefile                    # จุดเข้าเดียว (verify, test, lint, fmt-check, audit)
├── Cargo.toml                  # Cargo workspace root + strict workspace lints
├── scripts/
│   ├── check-toolchain.sh      # ตรวจ MSRV จาก Cargo.toml (+ --self-test)
│   └── auto-audit.sh           # กฎ audit อัตโนมัติ (lints, P1, secrets, retries=0 + --self-test)
├── crates/
│   ├── vex-cli/                # CLI entrypoint (build, run, test -f, fmt, check, inspect, graph; --format=json, --lang=en|th, --trace, --trace-arena)
│   ├── vex-diag/               # Structured diagnostics (error codes, spans, JSON + suggested_edits, en/th)
│   ├── vex-lexer/              # Tokenizer (UTF-8, UAX #31 Thai/Unicode identifiers + NFC, unit 64KB, @arena)
│   ├── vex-parser/             # Go-style LL(1)/LL(2) Recursive Descent + Pratt Parser -> Ast<Unchecked>
│   ├── vex-sema/               # Type Checker + Local Ownership / Exclusivity -> Ast<Typed>
│   ├── vex-ir/                 # Vex Mid-level IR (SSA-based + optional dev trace instrumentation) -> IrModule<Verified>
│   ├── vex-backend-cranelift/  # Default Fast Dev Backend: cranelift-jit (run/test) + cranelift-object & lld/cc (build) (Phase 1+)
│   └── vex-backend-llvm/       # Production / SIMD Backend --release (Phase 4)
├── std/                        # Standard Library (Arena, SlotMap, Slice, Map, Text/UTF-8+Grapheme, Testing, IO, OS)
├── tests/
│   ├── spec/                   # Spec conformance & golden tests
│   ├── compile_fail/           # Memory safety / ownership / exclusivity negative tests
│   └── benchmarks/             # Compile throughput & runtime benchmarks
└── docs/
    ├── spec/                   # Language specification
    ├── rfcs/                   # Design RFCs
    └── vault/                  # Knowledge Vault (00-Index, Decisions, Bug-Playbook)
```

> **Project Manifest & Deterministic Build:** โปรเจกต์ที่เขียนด้วยภาษา Vex จะใช้ไฟล์มาตรฐานเดียวคือ **`vex.toml`** คู่กับ lockfile **`vex.lock`** (เริ่มใน Phase 3) โดยไม่ต้องพึ่ง Makefile หรือ CMake ทำให้ทั้งคนและ AI Agent สั่ง `vex build` / `vex test` ได้เหมือนกันทุกเครื่อง

---

## 4. Development Roadmap (แผนการพัฒนา 4 เฟส)

### Phase 1 — Bootstrap MVP (End-to-End)
- **Deliverables:** Rust workspace + guardrails (`check-toolchain.sh`, `auto-audit.sh`, `docs/vault/`), Compiler Type-State pipeline (`Ast<Unchecked>` → `Ast<Typed>` → `IrModule<Verified>`), `vex-diag` (stable error codes, `--format=json`, `--lang=en|th` scaffolding), `vex-lexer` (รวม `UAX #31` + NFC Thai identifiers), Go-style `vex-parser`, Basic Type Checker (`vex-sema`, รวม fixed-width integer types และ dev checked overflow), minimal `unsafe { ... }` สำหรับ `extern "C"`, valid UTF-8 `str` foundation, **source-mapped panic** (`file:line:col`, `--format=json`/`--lang=th`), built-in **`dbg(expr)`** (บล็อกใน `--release`), `vex-ir`, และ `vex-backend-cranelift` (`cranelift-jit` สำหรับ `vex run`/`vex test` + `cranelift-object` พร้อมพื้นฐาน **DWARF** line table และ linker `lld`/`cc` สำหรับ `vex build`)
- **Done Criteria:** คอมไพล์โปรแกรมที่มี `package`, `func`, `type ... struct`, control flow (`if`/`for`), Thai identifiers, และเรียก C `printf` ออกเป็น native binary ที่รันได้จริง พร้อมชุด golden tests และทดสอบ output จาก `--format=json`

### Phase 2 — Safety & Memory Model
- **Deliverables:** Local Ownership + Exclusivity Verifier (`let`/`inout`/`move`), `@arena` รวม **`@arena(..., zero_on_free)`**, `defer`, `Result[T, E]` + `?` พร้อม zero-alloc **Error Return Trace**, **`--trace-arena`**, `SlotMap[T]` ใน `std` พร้อม **stale-handle origin** diagnostics (ห้าม log ข้อมูลใน `@arena(..., zero_on_free)`), `suggested_edits` ใน `vex-diag` สำหรับ ownership/exclusivity violations, และ **`*_test.vex` runner** ที่รายงาน **Positive Evidence on Green** ใน `vex test --format=json`
- **Done Criteria:** ชุด `tests/compile_fail/` ดักจับเคส aliasing, use-after-move, และ arena escape ได้ครบถ้วน (พร้อม `suggested_edits` ใน `--format=json`), `0 tests ran` ไม่ถูกแปลเป็น `passed`, และสามารถเขียนโปรแกรมขนาดเล็กที่ใช้งานจริง (เช่น JSON parser) แบบ zero hidden allocation ได้

### Phase 3 — Usability & Core Stdlib
- **Deliverables:** Generics (`[T]`), Tagged Unions (`enum`), Module system (บังคับไม่มี circular dependency), standard project manifest **`vex.toml`** + deterministic **`vex.lock`**, zero-config canonical `vex fmt`, `vex test -f <name> --trace --format=json` (IR-level function/branch ring-buffer trace), `gdb`/`lldb` pretty-printers, `vex inspect --json`, `vex inspect --unsafe --json`, `vex graph --json`, `std` (`io`, `collections`, `os`, `testing`, `text` รองรับ Grapheme Clusters & NFC สำหรับภาษาไทย), Thai diagnostic catalog ครบถ้วน (`--lang=th`), C FFI ที่สมบูรณ์ และความพร้อมสำหรับ **`vac-check --lang vex`**
- **Done Criteria:** สร้าง CLI tool ที่ใช้งานจริงด้วยภาษา Vex ได้ พร้อม baseline benchmark วัด compile throughput (LOC/sec)

### Phase 4 — Production Release & Concurrency
- **Deliverables:** `vex-backend-llvm` (`--release`) สำหรับ SIMD / auto-vectorization / cross-compilation พร้อม **DWARF** เต็มรูปแบบเมื่อระบุ `--release --debug`, และ Structured Concurrency ที่มี data-race safety ต่อยอดจากกฎ exclusivity
- **Done Criteria:** Dev build เร็วใกล้เคียง Go, Release runtime performance ใกล้เคียง C/Rust และผ่านการวัด latency ของ agent feedback loop (`vex check` / `vex test`) ระดับมิลลิวินาที

---

## 5. Success Metrics & Non-Goals (เกณฑ์วัดความสำเร็จและขอบเขต)

### Success Metrics
- **Compile Speed:** Dev build throughput เป้าหมายระยะกลาง **`> 50k LOC/sec`** ต่อ core
- **Zero Hidden Allocation:** ทุกการจอง heap ต้องเห็น `@arena` หรือ allocator ชัดเจนที่ call site
- **Memory Safety:** อัตราการผ่าน 100% บนชุดทดสอบ `tests/compile_fail/` และไม่มี undefined behavior ใน safe Vex
- **Release Performance:** ประสิทธิภาพของ binary จาก `--release` (LLVM) ใกล้เคียงภาษา C/Rust
- **AI-Agent Feedback Loop:** `vex check --format=json` และ `vex test` ตอบกลับระดับมิลลิวินาทีพร้อม `suggested_edits` และ Positive Evidence ที่ใช้งานได้จริง
- **Thai & UTF-8 Correctness:** ผ่านชุดทดสอบ Thai Grapheme Clusters, NFC normalization และ Unicode/Thai identifiers 100% (ไม่มีสระลอยหรือ NFC/NFD identifier collision)
- **Debuggability & Secret Redaction:** panic และ Error Return Trace (`?`) ชี้ต้นเหตุได้จบในรอบเดียว; `--trace` / `--trace-arena` ต้องไม่ leak ค่าที่อยู่ใน `@arena(..., zero_on_free)` (`INH-002`)

### Non-Goals
- ไม่มี Garbage Collector (GC)
- ไม่มี Lifetime annotations แบบ Rust
- ไม่อนุญาต Circular module dependencies
- ไม่มี AST-mutating macros ที่ซับซ้อน
- ไม่ผสม backend หลายตัวแบบ per-function ABI ภายใน binary เดียวใน v1
- ไม่มี **Thai Keywords** ใน canonical syntax หลัก (คง English keywords เพื่อความแม่นยำของ AI Agent, ประหยัด token และไม่แบ่งแยก ecosystem — หากต้องการเพื่อการศึกษา ให้ทำเป็น external view/translator แยกต่างหาก)
