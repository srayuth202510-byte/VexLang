# Vex Language Specification — `02-safety` (Phase 2)

> **สถานะ:** Draft v0.1 (สเปกสัญญาหลักสำหรับพัฒนา Phase 2 — Safety & Memory Model)
> **อ้างอิง:** [project_plan.md](../../project_plan.md) · [01-mvp.md](01-mvp.md) · [Decisions.md](../vault/Decisions.md) (`D-001`–`D-013`) · [Bug-Playbook.md](../vault/Bug-Playbook.md)
> **หลักการบังคับ:** Fail-Closed (`P1`), Evidence Spans (`P4`), Self-Test (`P5`), Type-State (`P8`), Positive Evidence (`INH-001`), Secret Redaction (`INH-002`), D-054

เอกสารนี้ล็อกสัญญาของ Phase 2 ตั้งแต่ระดับ lexer/parser, built-in parameterized types, Local Ownership + Law of Exclusivity, `@arena` (`zero_on_free`), `defer`, `SlotMap[T]`/`Handle[T]`, Error Return Trace (`?`), ไปจนถึง `*_test.vex` runner เพื่อป้องกันทางตันหรือการออกแบบขัดแย้งระหว่าง Milestone `M1`–`M5`

---

## 1. Scope & Milestone Breakdown (`M1`–`M5`)

| Milestone | ขอบเขตที่ส่งมอบ | เกณฑ์ปิดงานย่อย |
|---|---|---|
| **M1** | Built-in parameterized types (`Result[T, E]`, `[]T`), `Ok(...)`/`Err(...)`, postfix `?`, **Error Return Trace** (fixed stack ring buffer 16 เฟรม), `defer`, keyword promotion (`inout`, `move`, `defer`), และปฏิเสธ user-defined generics (`E0212`) | รัน golden tests ของ `Result`/`?`/`defer` และ Error Return Trace ได้จริงทั้ง JIT และ AOT |
| **M2** | Local Ownership, Copy vs Move semantics, Second-Class References, $O(n)$ Law of Exclusivity (`let`/`inout`/`move`), control-flow move lattice (`Live`/`Moved`/`MaybeMoved`), และ P8 two-stage state ภายใน `vex-sema` (`TypeCheckedAst` → `OwnedAst`/`TypedAst`) | ชุด `tests/compile_fail/` จับ aliasing, use-after-move และ `inout` ซ้อนครบ พร้อม `suggested_edits` ใน JSON |
| **M3** | Lexical `@arena(size)` และ `@arena(size, zero_on_free)`, Region Escape Analysis (`E0209`), ลำดับ cleanup LIFO `defer × @arena × ?`, **`--trace-arena`** และข้อห้าม `dbg(...)` บนข้อมูลใน `zero_on_free` (`E0221`) | ผ่าน sentinel secret redaction test (`INH-002`) และ `volatile` zero-wipe เมื่อจบ scope / early-return |
| **M4** | Built-in `SlotMap[T]` และ `Handle[T]` (generational handle) พร้อม dev-mode **stale-handle origin** diagnostics (`E0911`) และไม่ log payload ของ `zero_on_free` | ตรวจจับ stale handle พร้อมบอกตำแหน่งสร้าง/ลบต้นทางได้ใน dev build |
| **M5** | `*_test.vex` runner (`vex test`), `vex test --format=json` พร้อม **Positive Evidence on Green** (`tests_ran == 0` → `ok: false`, `E0920`), **inverted self-test** ของ `compile_fail` harness (`P5`), และโปรแกรมตัวอย่างขนาดเล็ก (mini JSON parser) แบบ zero hidden allocation | `0 tests ran` ไม่ผ่านเงียบ, โปรแกรมตัวอย่างรันผ่านทั้ง JIT/AOT ด้วย `@arena` |

### Deferred to Phase 3–4 (ยังไม่เปิดใน Phase 2)
- **Phase 3:** User-facing Generics (`type Foo[T] struct`, `func f[T](...)` — คืน `E0212`), Tagged Unions (`enum`), `interface`, Multi-file `import`, `vex.toml`/`vex.lock`, `vex fmt`, IR-level `vex test -f <name> --trace --format=json`, `vex inspect --json` / `--unsafe --json`, `vex graph --json`, `std/text` (Unicode 16 NFC + Grapheme Clusters ตาม `KL-001`)
- **Phase 4:** `vex-backend-llvm` (`--release`, `--release --debug`), SIMD, Structured Concurrency

---

## 2. Lexical & Grammar Extensions (`vex-lexer` + `vex-parser`)

### 2.1 Token & Keyword Changes (ต่อจาก `01-mvp.md` §2)
- **เลื่อนสถานะเป็น Active Keywords (+3 คำ → รวม 20 คำ):** `inout`, `move`, `defer`
- **Reserved Keywords ที่ยังคงเหลือ (7 คำ — คืน `E0106` หากใช้เป็น identifier):** `import`, `enum`, `interface`, `switch`, `case`, `default`, `range`
- **Token ใหม่:** `?` (`TokenKind::Question`) สำหรับ Error Propagation แบบ postfix
- **ASI Rule (`01-mvp.md` §2.6):** เพิ่ม `TokenKind::Question` เข้าชุด token ที่กระตุ้น Automatic Semicolon Insertion เมื่ออยู่ท้ายบรรทัด (เช่น `f := open(path)?\n`)
- **Contextual Built-ins (ไม่เป็น hard keyword):** `Result`, `SlotMap`, `Handle`, `Ok`, `Err`

### 2.2 Formal EBNF Delta (ต่อจาก `01-mvp.md` §3.1)

```ebnf
Param       := ParamMode? IDENT TypeExpr
ParamMode   := "inout" | "move"                        (* default: immutable borrow `let` *)

CallArg     := CallMode? Expr
CallMode    := "inout" | "move"                        (* ต้องตรงกับ ParamMode ของ callee *)

TypeExpr    := "*" "const" TypeExpr
             | "*" "mut" TypeExpr
             | "[" "]" TypeExpr                        (* slice view `[]T` ที่จองจาก `@arena` *)
             | "Result" "[" TypeExpr "," TypeExpr "]"  (* built-in Result[T, E] *)
             | "SlotMap" "[" TypeExpr "]"              (* built-in SlotMap[T] *)
             | "Handle" "[" TypeExpr "]"               (* built-in Handle[T] *)
             | IDENT                                   (* primitive or named struct *)

Stmt        := DeferStmt Term
             | ArenaBlock Term
             | ...                                     (* ของเดิมจาก 01-mvp.md *)

DeferStmt   := "defer" (Block | ExprStmt)
ArenaBlock  := "@arena" "(" Expr ("," "zero_on_free")? ")" Block

PostfixExpr := Primary (
                 "(" CallArgs? ")"
               | "." IDENT
               | "[" Expr "]"                          (* slice indexing *)
               | "[" Expr? ":" Expr? "]"               (* ตัดช่วงโดยไม่คัดลอก `D-032` *)
               | "?"                                   (* postfix error propagation *)
               )*
```

### 2.3 Rejection of User-Defined Generics (`D-013`)
- หากพบ `[...]` หลังชื่อใน `type Foo[T] struct` หรือ `func bar[T](...)` ให้ `vex-parser`/`vex-sema` ปฏิเสธแบบ fail-closed ด้วย **`E0212`** (`generics_not_supported_in_phase2`) พร้อมข้อความระบุว่า generics สำหรับผู้ใช้จะเปิดใน Phase 3

---

## 3. Built-in Parameterized Types, `Result[T, E]`, `?` & Error Return Trace (`D-013`)

### 3.1 Memory Layout (เป้าหมาย 64-bit, C-like Alignment)
- **`Result[T, E]`:** Tagged union ขนาดคงที่บน stack/slot:
  - Offset `0`: `tag: u8` (`0` = `Ok`, `1` = `Err`)
  - Offset `align_up(1, max_align)`: payload union ขนาด `max(size(T), size(E))` และ alignment `max(align(T), align(E))`
- **`[]T` (Slice):** `{ ptr: *mut T | *const T, len: usize }` (2 words = 16 bytes, align 8)
  - การเข้าถึง `s[i]` ต้องตรวจขอบเขต `i < s.len` เสมอใน dev build (หากเกินคืน runtime panic **`E0910`** พร้อม `Span` จริง) — ใน Phase 2 `--release` ยังคงตรวจ bounds check นี้ไว้ด้วยเพื่อความปลอดภัย (ดู `KL-004`)
- **`Ok(expr)` / `Err(expr)`:** ใช้ **contextual typing** จากชนิด `Result[T, E]` ของบริบท (`return`, `var x Result[T, E] = ...`, พารามิเตอร์ฟังก์ชัน); หากไม่มีบริบทชนิด `Result[T, E]` ให้คืน `E0202`

### 3.2 กติกา Operator `?`
- ใช้ได้เฉพาะกับนิพจน์ชนิด `Result[T, E]` ภายในฟังก์ชันที่คืน `Result[U, E]` เท่านั้น (**error type `E` ต้องตรงกันเป๊ะ** — ห้าม implicit error conversion ใน Phase 2 หากไม่ตรงคืน `E0202`)
- เมื่อพบ `Ok(v)` → ประเมินเป็นค่า `v` ชนิด `T`
- เมื่อพบ `Err(e)` → บันทึกจุด `(file, line, col)` ลง Error Return Trace, รัน LIFO cleanup ของ scope ที่กำลังจะออก (`defer` → `@arena`), แล้วคืน `Err(e)` ทันที
- **ห้ามใช้ `?` (รวมถึง `return`, `break`, `continue`) ข้ามออกจากบล็อก `defer { ... }`** → คืน **`E0213`**

### 3.3 Zero-Alloc Error Return Trace Ring Buffer (`D-010` #2, `D-013`, `INH-002`)
- ใช้โครงสร้างขนาดคงที่บน stack / thread-local **โดยไม่จอง heap เลย (`0 malloc`)**:
  - `MAX_ERROR_TRACE_FRAMES = 16`
  - แต่ละเฟรมเก็บเฉพาะ metadata โครงสร้าง: `{ file_ptr, file_len, line: u32, col: u32, kind: u8 }` (`0` = จุดสร้าง `Err(...)`, `1` = จุด `?`)
  - เก็บตัวนับ `dropped_frames: u32` เมื่อเกิน 16 เฟรม (แสดง `... (N older frames dropped)`)
- **ข้อบังคับ `INH-002`:** ห้ามบันทึกค่า payload ของ `Err(e)` หรือตัวแปรใดๆ ลง Error Return Trace โดยเด็ดขาด เพื่อป้องกันข้อมูลลับจาก `@arena(..., zero_on_free)` รั่วไหล
- เมื่อ `Err(...)` หลุดถึง `main` หรือ test failure ให้พิมพ์ trace ต่อท้ายข้อความ diagnostic ตาม `--lang=en|th` และ `--format=text|json`

---

## 4. Local Ownership, Second-Class References & Exclusivity (`vex-sema`)

### 4.1 P8 Type-State Pipeline (`D-013`)
บังคับลำดับขั้นตอนด้วย Rust type system (ฟิลด์ภายใน private ทั้งหมด + `compile_fail` doctests):

```text
Ast<Unchecked> ──vex_sema::typecheck() (private)──► TypeCheckedAst (private)
               ──vex_sema::verify_ownership()──────► OwnedAst (= TypedAst public handle)
               ──vex_ir::lower()───────────────────► IrModule<Verified>
```

- ไม่มีทางสร้าง `OwnedAst` / `TypedAst` จากภายนอก `vex-sema` ได้
- `vex_ir::lower()` รับเฉพาะ `TypedAst` ที่ผ่าน **ทั้ง** type-check และ ownership/exclusivity + arena-escape + defer verifier แล้วเท่านั้น (คงความเข้ากันได้กับเทสต์เดิมใน `vac-check` `L2a`)

### 4.2 Copy vs Move Semantics (รักษาความเข้ากันได้กับ Phase 1)
- **Copy Types:** `i8..i64`, `u8..u64`, `isize`, `usize`, `f32`, `f64`, `bool`, `str` (view), `Handle[T]`, raw pointers (`*const T`, `*mut T`), และ `struct` ที่ทุกฟิลด์เป็น Copy
- **Owned / Move Types:** `SlotMap[T]`, `[]T` ที่เป็นเจ้าของโดยตรง, และ `struct` ที่เก็บฟิลด์ non-Copy
- **กฎการส่งและโอนค่า (`D-004`):**
  - ค่าที่เป็นเจ้าของ container (`Vec`/`Map`/`SlotMap` หรือ `Result`/`struct`/`enum` ที่บรรจุชนิดเหล่านี้) ถูกโอนโดยปริยายเมื่อใช้กับ `:=`, `var`, `=`, `return`, literal/wrapper และ `?` และถูกคืนแบบ recursive เมื่อออก scope (`D-025`)
  - `[]T` ที่ `T` เป็นเจ้าของ container (รวม `Channel`) เป็น **`E0204`** (`owned_container_element`) ตรงชนิดที่เขียน เพราะ `@arena` ไม่คืน container ในสมาชิก; ให้ใช้ `Vec` ตัวเดียวคู่กับ slice ของ struct `{ start, len }` (`D-058`)
  - พารามิเตอร์เริ่มต้นเป็น `let` (immutable view) — ไม่ invalidate ตัวต้นทาง (ทำให้โค้ด Phase 1 เดิมทั้งหมดผ่านได้โดยไม่โดน false use-after-move)
  - การแก้ไขค่าต้นทางต้องประกาศ **`inout x T`** ทั้งหัวฟังก์ชันและจุดเรียก (`f(inout x)`) และ `x` ต้องเป็น mutable (`var`) มิฉะนั้นคืน **`E0205`**
  - การโอนความเป็นเจ้าของต้องเขียน **`move x T`** ทั้งหัวฟังก์ชันและจุดเรียก (`f(move x)`) หลัง `move x` สถานะของ `x` เปลี่ยนเป็น `Moved` ทันที
  - ห้ามส่งพารามิเตอร์ `let` ของชนิด **non-Copy** เข้าตำแหน่ง `move` (`E0204`, `D-017`)
  - ใน Phase 1–2 ไม่มีตัวแปร global (`var` ระดับบนสุดถูกปฏิเสธด้วย `E0151`, `KL-003`) จึงไม่มีทาง escape ผ่าน global variable

### 4.3 $O(n)$ Law of Exclusivity (Intra-Function)
วิเคราะห์ **ภายใน 1 ฟังก์ชัน** ($O(n)$ ไม่ทำ global borrow inference และไม่มี lifetime annotations):
- **Access Path:** แทนด้วย `(root_var, field_chain)` เช่น `a`, `a.x`, `a.inner.y`
- **เงื่อนไขการซ้อนทับ (`overlap`):** สอง path ซ้อนทับกันเมื่อ path หนึ่งเป็น prefix ของอีก path หนึ่ง (เช่น `a` กับ `a.x` ซ้อนทับ; `a.x` กับ `a.y` **ไม่**ซ้อนทับ)
- **กฎในจุดเรียกฟังก์ชันเดียว (`f(arg_1, ..., arg_k)`):**
  - ห้ามมี `inout` สองตัวที่ path ซ้อนทับกัน → **`E0204`** (`exclusivity_violation`)
  - ส่วนหลังของนิพจน์ห้าม `move`, ส่งเป็น `inout` หรือกำหนดค่าใหม่ให้ container ที่ receiver, อาร์กิวเมนต์ หรือฟิลด์ของ literal ตัวหน้าถืออยู่ เช่น `f(v, g(move v))` → **`E0204`** (`BUG-071`); `v.push(v.pop()?)` ยังใช้ได้
  - ห้ามมี `inout` ซ้อนทับกับ `let` หรือ `move` บน path เดียวกัน → **`E0204`**
  - ห้ามมี `move` ซ้อนทับกับ `let`/`move`/`inout` บน path เดียวกัน → **`E0204`**
  - อนุญาตให้ส่ง `let` หลายตัวที่ path เดียวกันได้ (shared immutable read)
  - อนุญาตให้อ่าน `P.len` ของ slice หรือ `str` คู่กับ `inout` ที่ซ้อนทับได้ เช่น `f(inout a, a.len)` ค่าที่ได้คือความยาวก่อนเรียก (`D-043`); ไม่รวม `move` และ `spawn`
  - สองช่วงหรือสมาชิกของ slice ตัวเดียวกันส่งด้วยกันได้เมื่อพิสูจน์ได้ว่าไม่ทับกัน เช่น `f(inout a[:n], inout a[n:])` และ `swap(inout a[i], inout a[i + 1])` (`D-051`) วิธีพิสูจน์ตาม [05-concurrency.md](05-concurrency.md) §3.4 และขอบเป็น `var` ได้ถ้าไม่ได้ค่าใหม่ในการเรียกเดียวกัน; พิสูจน์ไม่ได้ (`a[i]` กับ `a[k]`) หรือมี `move` ยังเป็น `E0204`

### 4.4 Control-Flow Move Lattice
แต่ละตัวแปรใน scope มีสถานะ `Live | Moved | MaybeMoved`:
- จุดรวมแขนง (`if`/`else`):
  - `(Live, Live) → Live`
  - `(Moved, Moved) → Moved`
  - อื่นๆ (เช่น `move x` แค่ในแขนง `if` เดียว) → `MaybeMoved`
- ในลูป `for`: ห้าม `move` ตัวแปรที่ประกาศนอกลูปโดยไม่มีการคืนค่า/กำหนดค่าใหม่ในทุก iteration → **`E0208`**
- การอ่าน, ส่ง `let`/`inout`/`move`, หรือเข้าถึงฟิลด์ของตัวแปรที่อยู่ในสถานะ `Moved` หรือ `MaybeMoved` → **`E0208`** (`use_after_move`) พร้อมชี้ `Span` ทั้งจุดใช้และจุด `move` เดิม
- การกำหนดค่าใหม่ (`x = new_val` สำหรับ `var x`) เปลี่ยนสถานะกลับเป็น `Live`

### 4.5 Second-Class References & Arena Escape Rules (`E0209`)
> ภาพรวมของกฎนี้ในหน้าเดียว: [04-lifetimes.md](04-lifetimes.md) (`D-037`)

- **Second-Class References:**
  - ห้ามเก็บ `inout` ref ลงในฟิลด์ของ `struct` → **`E0209`**
  - ห้าม `return` ค่าที่อ้างถึง local variable หรือ `inout` param → **`E0209`**
- **Lexical Arena Region (`RegionId`):**
  - ทุกบล็อก `@arena(...)` สร้าง `RegionId(k)` และค่าทุกตัวที่จองในบล็อกนั้น (`[]T`, arena-backed `str`, struct ที่บรรจุ slice/pointer จาก arena `k`) ถูกติดป้าย region `k`
  - **ห้าม** `return` ค่าที่ติดป้าย `RegionId(k)` ออกนอกขอบเขต `@arena` `k` → **`E0209`** (`arena_escape`)
  - **ห้าม** ใช้ `?` เมื่อ `Err` อาจติดป้าย `RegionId(k)` เพราะ `?` คือการ `return` → **`E0209`** (`D-036`)
  - **ห้าม** assign ค่าที่ติดป้าย `RegionId(k)` ให้ตัวแปร `var` ที่ประกาศอยู่นอกบล็อก `@arena` `k` → **`E0209`**
  - **Local O(n) Type-Directed Call Rules (`D-016`):**
    - การเรียกฟังก์ชันที่คืนชนิด `can_hold_region_ref` (`str`, `[]T`, raw pointer, `SlotMap[T]`, `Result`/`struct` ที่บรรจุชนิดเหล่านี้) จะสืบทอด `RegionId` ที่ลึกที่สุดจากอาร์กิวเมนต์ที่มีชนิดถือหน่วยความจำร่วมกับผลลัพธ์ (`D-036`); ฟังก์ชันที่คืน Copy scalar ล้วน (`i32`, `usize`, `bool`, `Handle[T]`) ไม่สืบทอด
    - การส่งอาร์กิวเมนต์ที่ติด `RegionId(k)` คู่กับพารามิเตอร์ `inout` ซึ่งชนิด `can_hold_region_ref` (หรือ `m.Insert(...)` บน `SlotMap` ที่อยู่นอก region `k`) หากตัวแปรรากประกาศอยู่นอกขอบเขต `@arena` `k` → **`E0209`**
    - การเขียนผ่าน `s[i]`, `*p` หรือ `inout` เทียบกับอายุของหน่วยความจำที่ชี้จริง ไม่ใช่ scope ของตัวแปรที่ใช้เขียน (`BUG-028`)
    - ฟังก์ชันที่เก็บค่าที่มีอายุจากพารามิเตอร์หนึ่งลงในหน่วยความจำของอีกพารามิเตอร์ ต้องประกาศตัวหลังเป็น `inout` มิฉะนั้น **`E0209`** (`D-033`)
    - การตรวจ Exclusivity ของอาร์กิวเมนต์ `inout`/`move` แมพ `s[i]` และ `*p` กลับไปยังตัวแปรรากแบบ conservative ยกเว้นช่วงที่พิสูจน์ได้ว่าไม่ทับกัน (`D-051`); หากระบุ place รากของ `inout` ไม่ได้ให้ fail-closed ด้วย **`E0204`**
  - **อนุญาต** ให้คืนค่า **Copy scalar** ที่คำนวณจากข้อมูลใน arena ได้ (เช่น `return Ok(token.len == 64)` หรือ `return sum`)

### 4.6 Mandatory `suggested_edits` (`P4`)
| รหัส | กรณี | `suggested_edits` ที่บังคับแนบ |
|---|---|---|
| `E0204` | `inout` ซ้อนใน call site เดียว | แนะนำแยกตัวแปรชั่วคราวหรือส่ง `let` แทนเมื่อไม่แก้ไข |
| `E0205` | ส่ง `:=` เข้าพารามิเตอร์ `inout`, แก้พารามิเตอร์ immutable, หรือแก้ค่าผ่าน `*const` | แนะนำเปลี่ยน `:=` → `var`, พารามิเตอร์ immutable → `inout`, หรือ `*const` → `*mut` |
| `E0208` | `use_after_move` | แนะนำตัด `move` หาก callee ใช้แค่ `let` หรือย้ายการใช้งานมาไว้ก่อนจุด `move` |
| `E0209` | `arena_escape` | แนะนำย้าย `@arena` ออกไปยัง scope ชั้นนอก หรือคัดลอกเป็นค่า Copy scalar ก่อนคืน |
| `E0213` | `return`/`?`/`break`/`continue` ใน `defer` | แนะนำย้ายคำสั่งควบคุมออกจากบล็อก `defer { ... }` |

---

## 5. `@arena`, `zero_on_free`, `defer` & `SlotMap[T]` Runtime Semantics

### 5.1 ลำดับ Cleanup แบบ LIFO (`defer × @arena × ?`, `D-013`)
ทุก lexical scope `S_k` เก็บรายการ cleanup ของตัวเอง (`defer` stack และ optional `@arena` handle):
1. เมื่อออกจาก `S_k` (จบ block ปกติ, `return`, `?`, `break`, `continue`):
   - **ขั้นที่ 1:** รัน `defer` ที่ลงทะเบียนไว้ใน `S_k` แบบ **LIFO** (ล่าสุดก่อน) — ระหว่างขั้นนี้ `@arena` ของ `S_k` **ยังมีชีวิตอยู่**
   - **ขั้นที่ 2:** หาก `S_k` เป็น `@arena(size)` ให้คืนพื้นที่ทั้งหมดในครั้งเดียว; หากเป็น **`@arena(size, zero_on_free)`** ต้องล้างหน่วยความจำทุกไบต์ที่ถูกใช้งานด้วย **volatile zero-wipe** (ห้าม compiler optimize ทิ้ง) ก่อนคืนพื้นที่
2. ไล่ออกไปยัง `S_{k-1}` ตามลำดับเดียวกันจนถึงขอบเขตที่ `return` / `?` / `break` / `continue` ชี้ถึง

> **หมายเหตุ:** หากเกิด `runtime panic` (`E0910`), `@arena(..., zero_on_free)` ที่ยังไม่หลุด scope ต้องไม่ทิ้ง payload ใดๆ ลงในข้อความ panic หรือ trace

### 5.2 `--trace-arena` & Secret Redaction (`INH-002`)
- flag `--trace-arena` บน `vex run` / `vex test` พิมพ์เฉพาะ metadata เชิงโครงสร้างออก `stderr` (JSON line หรือ text):
  - `event`: `"arena_enter" | "arena_alloc" | "arena_free" | "arena_zero_wipe"`
  - `region_id`, `file`, `line`, `col`, `capacity_bytes`, `used_bytes`, `peak_bytes`, `zero_on_free: bool`
- **ห้ามเด็ดขาด:** ห้าม dump เนื้อหาไบต์, สตริง, หรือค่าของตัวแปรภายใน `@arena(..., zero_on_free)`
- **ข้อห้ามระดับคอมไพเลอร์ (`E0221`):** ห้ามเรียก `dbg(expr)` บนนิพจน์ที่ติดป้าย region ของ `@arena(..., zero_on_free)` ใน `vex-sema` เพื่อกันเผลอพิมพ์ข้อมูลลับออก `stderr`
  - **การส่งต่อ taint แบบ Local O(n) (`D-016`):** การเรียกฟังก์ชัน/เมธอดใดๆ ที่รับอาร์กิวเมนต์ (หรือ receiver) จาก `zero_on_free` จะส่งต่อ taint ไปยังค่าคืนกลับและตัวแปรรากของพารามิเตอร์ `inout`; ฟิลด์ metadata ล้วน (`.len`, `.is_ok`, `.is_err`, `.index`, `.generation`) ไม่ติด taint จึงใช้ `dbg(secret.len)` ได้

### 5.3 `SlotMap[T]` & `Handle[T]` (Generational Index)
- **`Handle[T]`:** `{ index: u32, generation: u32 }` (8 bytes, Copy, ไม่ถือ raw pointer จึงเก็บใน struct และส่งข้าม scope ได้ปลอดภัย)
- **การสร้าง:** `var m SlotMap[T] = slotmap_new(cap)` (Phase 2 รับ 1 อาร์กิวเมนต์คือความจุเริ่มต้น; หากสร้างภายใน `@arena(..., zero_on_free)` จะสืบทอดโหมด `zero_on_free` อัตโนมัติ ดู `KL-002`)
- **การทำงานของ `SlotMap[T]`:**
  - `Insert(val T) Handle[T]` — คืน handle พร้อม generation ปัจจุบัน (บันทึก `(file, line, col)` ที่สร้างใน dev build)
  - `Remove(h Handle[T]) bool` — เพิ่ม `generation` ของ slot นั้น (บันทึก `(file, line, col)` ที่ลบใน dev build)
  - `Get(h Handle[T]) Result[T, str]` — ใน Phase 2 (Copy/value access) ตรวจ `index < len` และ `slot.generation == h.generation`
- **Stale-Handle Origin Diagnostics (`E0911` ใน dev build):**
  - เมื่อเข้าถึง `Handle[T]` ที่ generation ไม่ตรง ให้ panic/รายงาน **`E0911`** พร้อม:
    - ตำแหน่งที่เข้าถึงผิด (`file:line:col`)
    - ตำแหน่งที่สร้าง slot เดิม (`created_at`)
    - ตำแหน่งที่ลบ slot นั้น (`removed_at`)
  - **หาก `SlotMap[T]` อยู่ใน `@arena(..., zero_on_free)`:** รายงานเฉพาะ `(file, line, col)` และ `generation` **ห้ามพิมพ์ค่า `T`** (`INH-002`)

---

## 6. `vex test` Runner & Fixed JSON Schema (`D-003`, `D-013`)

### 6.1 Test Discovery & Execution Contract
- ค้นหาไฟล์ `*_test.vex` ภายใต้ path ที่ระบุ (ค่าเริ่มต้น: `.`) — คำสั่ง `vex build` ต้อง **ข้าม** ไฟล์ `*_test.vex` เสมอ
- ฟังก์ชันเทสต์ต้องมีชื่อขึ้นต้นด้วย `Test` และลายเซ็น `func Test<Name>(inout t testing.T)`
- CLI options:
  - `-f <substring>`: กรองรันเฉพาะเทสต์ที่ชื่อตรงเงื่อนไข
  - `--format=text|json`, `--lang=en|th`, `--trace-arena`
- **ห้าม retry** (`retries = 0` เสมอตาม `INH-001`)

### 6.2 `vex test --format=json` Schema (Stable Contract)
```json
{
  "ok": true,
  "tests_discovered": 3,
  "tests_ran": 3,
  "passed": 3,
  "failed": 0,
  "skipped": 0,
  "cases": [
    {
      "file": "billing_test.vex",
      "name": "Testคำนวณยอดสุทธิ",
      "status": "passed",
      "duration_ms": 1,
      "error_code": null,
      "message": null,
      "error_trace": []
    }
  ]
}
```

### 6.3 Positive Evidence on Green (`D-003`, `INH-001`)
- กฎตายตัว: `ok = (tests_ran > 0 && failed == 0)`
- หาก `tests_discovered == 0` หรือ `tests_ran == 0` (รวมกรณี `-f` กรองไม่ตรงเทสต์ใดเลย):
  - ต้องคืน `"ok": false`, exit code **`1`**, และแนบ diagnostic **`E0920`** (`zero_tests_ran`)
  - **ห้าม** รายงาน `0 tests ran` เป็น `passed` เด็ดขาด

---

## 7. Phase 2 Error Code Registry (เพิ่มเติมจาก `01-mvp.md` §5.1)

| รหัส | โมดูล | ชื่อ / ความหมาย | `suggested_edits` |
|---|---|---|---|
| `E0204` | `vex-sema` | `exclusivity_violation` — `inout`/`move` path ซ้อนทับใน call site เดียว | ✓ |
| `E0208` | `vex-sema` | `use_after_move` — ใช้ตัวแปรหลัง `move` (หรือ `MaybeMoved`) | ✓ |
| `E0209` | `vex-sema` | `arena_escape` / `ref_escape` — ค่า/ref หลุดออกนอก `@arena` หรือ scope | ✓ |
| `E0212` | `vex-parser` / `vex-sema` | `generics_not_supported_in_phase2` — user-facing `[T]` เลื่อนไป Phase 3 | — |
| `E0213` | `vex-sema` | `invalid_defer_control_flow` — ใช้ `return`/`?`/`break`/`continue` ออกจาก `defer` | ✓ |
| `E0221` | `vex-sema` | `dbg_on_zero_on_free` — ห้ามใช้ `dbg(...)` กับข้อมูลใน `@arena(..., zero_on_free)` (`INH-002`) | — |
| `E0911` | Runtime | `stale_slotmap_handle` — เข้าถึง `Handle[T]` ที่ถูกลบไปแล้ว (แสดง origin ใน dev) | — |
| `E0920` | `vex-cli` (`vex test`) | `zero_tests_ran` — Positive Evidence fail-closed เมื่อรัน 0 เทสต์ (`INH-001`) | — |

ทุก error code ใหม่ต้องเพิ่มคำอธิบายทั้ง EN/TH ลงใน `crates/vex-diag/src/explain.rs` (`vex explain <code>`) ควบคู่ใน milestone เดียวกัน

---

## 8. Phase 2 Acceptance Suite, Self-Tests & Closing Checklist (`P5`)

### 8.1 Golden Specs (`tests/spec/`)
1. `result_try_trace.vex` — ฟังก์ชันซ้อน 3 ชั้นคืน `Result[i64, str]` + `?` ยืนยัน Error Return Trace ชี้จุดเกิด `Err` และทุกจุด `?` ครบโดยไม่จอง heap
2. `defer_arena_lifo.vex` — ยืนยันลำดับ LIFO (`defer` 2 → `defer` 1 → `arena_free`) ทั้งกรณีจบปกติ, `return` และ `?`
3. `exclusivity_disjoint_fields.vex` — ส่ง `inout p.x` คู่กับ `inout p.y` (คนละฟิลด์) ผ่านสะอาด
4. `slotmap_lifecycle.vex` — `Insert`, `Get`, `Remove` และ stale-handle origin (`E0911`)
5. `mini_json_parser.vex` — ตัวอย่างโปรแกรมขนาดเล็กที่ parse JSON ด้วย `@arena(4KB)` แบบ zero hidden allocation

### 8.2 Compile-Fail Specs (`tests/compile_fail/`)
1. `exclusivity_inout_alias.vex` → `E0204` (+ `suggested_edits`)
2. `exclusivity_prefix_overlap.vex` (`inout a, let a.x`) → `E0204`
3. `use_after_move.vex` → `E0208` (+ `suggested_edits`)
4. `maybe_moved_branch.vex` (`move` ใน `if` เดียว) → `E0208`
5. `arena_escape_return.vex` → `E0209` (+ `suggested_edits`)
6. `arena_escape_assign_outer.vex` → `E0209`
7. `user_generic_rejected.vex` → `E0212`
8. `defer_return_or_try.vex` → `E0213` (+ `suggested_edits`)
9. `dbg_zero_on_free.vex` → `E0221` (`INH-002`)

### 8.3 `INH-002` Sentinel Secret Non-Leak Test
- เก็บข้อความ sentinel (เช่น `"VEX_SENTINEL_SECRET_9941"`) ใน `@arena(4KB, zero_on_free)`
- รันด้วย `--trace-arena` และกระตุ้นทั้ง `Err(...)` + `?` trace และ `E0910` panic
- **Assert:** `stdout` และ `stderr` ต้อง **ไม่มี** สตริง sentinel ปรากฏแม้แต่ไบต์เดียว

### 8.4 `compile_fail` Harness Inverted Self-Test (`P5` / `INH-001`)
- เพิ่ม test กลับด้าน expectation (เช่น เอาโปรแกรมที่คอมไพล์ผ่านไปตั้ง expectation ว่าต้องคืน `E0204`, และเอาโปรแกรม `E0204` ไปตั้ง expectation ว่า `E0208`) แล้วบังคับว่า harness ต้อง **FAIL** จริง กัน false-green

### 8.5 Closing Checklist ต่อทุก Milestone (`M1`–`M5`)
1. `make verify` เขียวทั้งหมด (0 warnings, `retries = 0`, `auto-audit.sh` `--self-test` + 6/6 OK)
2. `commit` งานย่อยให้ชัดเจน
3. รัน `make vac-check VAC_BASE=<prev_commit>` ยืนยัน **`PASS`** (`D-011`)
4. หากพบปัญหาใหม่ที่เกิดซ้ำได้ ให้บันทึกเป็น `BUG-NNN` ใน [Bug-Playbook.md](../vault/Bug-Playbook.md)
