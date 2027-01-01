# Vex Language Specification — `01-mvp` (Phase 1)

> **สถานะ:** Draft v0.1 (สเปกสัญญาหลักสำหรับลงมือพัฒนา Phase 1)
> **อ้างอิง:** [project_plan.md](../../project_plan.md) · [Decisions.md](../vault/Decisions.md) (`D-001`–`D-010`)
> **หลักการบังคับ:** Fail-Closed (`P1`), Evidence Spans (`P4`), Self-Test (`P5`), Type-State (`P8`), D-054

เอกสารนี้ล็อกสัญญาระหว่าง `vex-diag`, `vex-lexer`, `vex-parser`, `vex-sema`, `vex-ir`, `vex-backend-cranelift` และ `vex-cli` เพื่อให้ทุก crate พัฒนาและทดสอบแยกกันได้โดยไม่ drift

---

## 1. Scope of Phase 1 MVP (ขอบเขตสิ่งที่ทำ vs เลื่อนไปเฟสถัดไป)

### 1.1 In-Scope (ต้องส่งมอบใน Phase 1)
- โครงไฟล์เดียวต่อการคอมไพล์ (single-package compilation): `package <ident>`
- Visibility ด้วย `pub` (สำหรับ `func`, `type`, `struct` field)
- การประกาศฟังก์ชัน `func` และ `type ... struct`
- ตัวแปร immutable (`:=`) และ mutable (`var`)
- Control flow: `if` / `else if` / `else`, `for` (loop ไม่มีเงื่อนไข / `for cond` / `for init; cond; post`), `break`, `continue`, `return`
- Fixed-width numeric types (`i8..i64`, `u8..u64`, `isize`, `usize`, `f32`, `f64`), `bool`, `str` (valid UTF-8 slice `{ ptr, len }`), raw pointers (`*const T`, `*mut T`), `void`
- Numeric safety: ห้าม implicit numeric conversion (ใช้ `u64(x)` ชัดเจน), **checked overflow** สำหรับ `+`, `-`, `*` ใน dev build และ explicit wrapping operators `+%`, `-%`, `*%`
- Lexer รองรับ UTF-8, Unicode / Thai identifiers (`UAX #31` + **NFC normalization**), unit literals (`B`, `KB`, `MB`, `GB`), และ token `@` (`@arena` reserved สำหรับ Phase 2)
- `extern "C" { ... }` และขอบเขต `unsafe { ... }` ขั้นต่ำ (เช่น เรียก C `printf` / `puts` / `write`)
- Built-in `dbg(expr)` สำหรับ dev build (คืนค่าเดิม, บล็อกใน `--release`)
- Source-mapped runtime panics (overflow, invalid shift/div-by-zero) ที่แสดง `file:line:col (bytes start..end)`
- `vex-ir` SSA IR ขั้นต่ำ + verifier → `IrModule<Verified>`
- `vex-backend-cranelift`: `BackendMode::Jit` (`vex run`) และ `BackendMode::Object` + `cc`/`lld` + basic **DWARF** line table (`vex build`)
- ชุดทดสอบ acceptance: `tests/spec/` (golden tests) และ `tests/compile_fail/` (negative tests)

### 1.2 Deferred to Phase 2–4 (ยังไม่เปิดใช้ใน Phase 1)
- **Phase 2:** Local Ownership + Second-Class References + Exclusivity verifier (`inout`, `move`), `@arena` / `@arena(..., zero_on_free)`, `defer`, `Result[T, E]` + `?` + Error Return Trace, `SlotMap[T]` + `--trace-arena`, และ **`*_test.vex` runner** พร้อม Positive Evidence on Green (`vex test --format=json`)
- **Phase 3:** Generics (`[T]`), Tagged Unions (`enum`), `interface`, Multi-file module/import system, `vex.toml` / `vex.lock`, zero-config `vex fmt`, `vex inspect --json` / `--unsafe --json`, `vex graph --json`, `vex test -f <name> --trace --format=json`, `std/text` (Grapheme Clusters + NFC), Thai diagnostic catalog ครบทุก error code, `gdb`/`lldb` pretty-printers
- **Phase 4:** `vex-backend-llvm` (`--release`, `--release --debug`), SIMD / auto-vectorization, Structured Concurrency

---

## 2. Lexical Specification (`vex-lexer`)

### 2.1 Encoding & Span Contract (`P4`)
- อินพุตต้องเป็น **valid UTF-8 เท่านั้น** หากพบ invalid byte sequence ต้องคืน `Err(E0101)` แบบ fail-closed พร้อม byte offset ที่เสีย
- ตำแหน่ง `Span`:
  - `line`: 1-based (`\n` เพิ่ม `line` ขึ้น 1 และรีเซ็ต `col` เป็น 1; `\r\n` นับเป็นขึ้นบรรทัดใหม่ครั้งเดียว)
  - `col`: 1-based นับเป็นจำนวน **Unicode scalar values (`char`)** ในบรรทัดนั้น (ไม่ใช่ byte)
  - `byte_start`, `byte_end`: byte offset แบบ half-open `[byte_start, byte_end)` ลงในซอร์สต้นฉบับ
- `TokenKind::Eof` ต้องชี้ตำแหน่งจริงท้ายไฟล์ (เช่น `"   \n"` → `2:1`, `bytes 4..4`)

### 2.2 Comments & Whitespace
- Whitespace: `' '`, `'\t'`, `'\r'` (ไม่สร้าง token), `'\n'` (ใช้พิจารณา ASI ตามข้อ 2.6)
- Line comment: `//` จนถึงก่อน `'\n'` หรือ EOF
- Block comment: `/* ... */` รองรับการซ้อนชั้น (**nestable**); หากไม่ปิดก่อน EOF คืน `E0102`

### 2.3 Keywords
- **Phase 1 Active Keywords (17 คำ):**
  `package`, `pub`, `func`, `type`, `struct`, `var`, `if`, `else`, `for`, `break`, `continue`, `return`, `true`, `false`, `unsafe`, `extern`, `dbg`
- **Reserved Keywords สำหรับ Phase 2–3 (ห้ามใช้เป็น identifier ใน Phase 1 — คืน `E0106` ถ้าพบในตำแหน่งที่ยังไม่รองรับ):**
  `import`, `enum`, `interface`, `switch`, `case`, `default`, `range`, `inout`, `move`, `defer`
- **Contextual / Primitive Type Names:** `i8`, `i16`, `i32`, `i64`, `u8`, `u16`, `u32`, `u64`, `isize`, `usize`, `f32`, `f64`, `bool`, `str`, `void`, `const`, `mut`

> **หมายเหตุ:** Vex คง **English keywords** เป็น canonical syntax หลักตาม `D-008` (ไม่ใช้ Thai keywords)

### 2.4 Identifiers (`UAX #31` + NFC Normalization)
- เริ่มต้นด้วย Unicode property `XID_Start` หรือ `_`
- ต่อด้วย Unicode property `XID_Continue` หรือ `_`
- **ต้องทำ NFC normalization** บนข้อความ identifier ใน lexer ก่อนเก็บลง `TokenKind::Ident(String)` และก่อนเช็ก keyword/symbol lookup เพื่อไม่ให้ข้อความภาษาไทยแบบ NFD กับ NFC ชนกันหรือมองเป็นคนละชื่อ
- ตัวอย่างที่ใช้ได้: `ผู้ใช้`, `คำนวณยอดสุทธิ`, `กี้`, `ราคาหน่วย`, `item_1`, `_tmp`
- **หมายเหตุเรื่อง byte span:** `span.byte_start..byte_end` ยังคงอ้างอิง offset ในซอร์สต้นฉบับก่อน normalize เสมอ

### 2.5 Literals & Punctuation
- **Integer Literals:**
  - ฐานสิบ: `0` หรือ `[1-9][0-9_]*`; ขึ้นต้นด้วย `0` เช่น `0755` คืน `E0104` (`D-038`)
  - ฐานสิบหก: `0x[0-9a-fA-F_]+`
  - ฐานแปด: `0o[0-7_]+` (`D-038`)
  - ฐานสอง: `0b[01_]+`
  - หาก overflow เกิน `u64::MAX` คืน `E0104`
- **Float Literals:** `[0-9][0-9_]*\.[0-9][0-9_]*` (ต้องมีเลขทั้งหน้าและหลังจุดเพื่อไม่ชนกับ `.` field access)
- **Unit Literals (ฐาน 2 แบบ IEC):**
  - ต่อท้าย integer literal ด้วย `B` (`×1`), `KB` (`×1024`), `MB` (`×1024^2`), `GB` (`×1024^3`) เช่น `64KB` = `65536`
  - คำนวณด้วย **checked `u64` multiply**; หากล้นคืน `E0104`
- **String Literals (`"..."`):**
  - UTF-8 valid literal, ไม่อนุญาตขึ้นบรรทัดใหม่ดิบใน `"..."` (คืน `E0103`)
  - Escape sequences: `\n`, `\r`, `\t`, `\\`, `\"`, `\0`, `\u{X..XXXXXX}` (ต้องเป็น valid Unicode scalar value; ห้าม surrogate)
- **Byte Literals (`'a'`, `D-038`):**
  - หนึ่งไบต์ชนิด `u8`: ASCII หนึ่งตัว หรือ escape `\n`, `\r`, `\t`, `\0`, `\\`, `\'`, `\xNN`; ผิดรูปแบบหรือไม่ปิดในบรรทัดเดียวกันคืน `E0103`
- **Operators & Punctuation:**
  - 1 ตัวอักษร: `+`, `-`, `*`, `/`, `%`, `=`, `!`, `<`, `>`, `&`, `|`, `^`, `~` (`D-042`), `(`, `)`, `{`, `}`, `[`, `]`, `,`, `.`, `:`, `;`, `@`
  - 2 ตัวอักษร: `:=`, `==`, `!=`, `<=`, `>=`, `&&`, `||`, `+%`, `-%`, `*%`, `<<`, `>>`
  - ตามด้วย `=` (`D-038`): `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `|=`, `^=`, `<<=`, `>>=`, `+%=`, `-%=`, `*%=`
- **Unknown character:** คืน `E0105` ทันที

### 2.6 Automatic Semicolon Insertion (ASI — Go-style)
เพื่อให้ grammar เป็น `LL(1)`/`LL(2)` โดยไม่ต้องเขียน `;` ท้ายบรรทัด:
- รักษา stack ความลึกของ `( )` และ `[ ]`
- เมื่อเจอ `'\n'` **และอยู่นอก `( )` / `[ ]`** (ความลึก = 0) ถ้า token ล่าสุดก่อน `'\n'` เป็นหนึ่งในกลุ่มนี้ ให้ lexer แทรก token `Semi` เสมือน:
  - `Ident`, `IntLit`, `FloatLit`, `UnitLit`, `StrLit`, `ByteLit`, `true`, `false`
  - `return`, `break`, `continue`
  - `)`, `]`, `}`
- กรณีเจอ `}` และยังไม่มี `Semi` คั่นก่อนหน้า parser ยอมให้ปิด block ได้ (optional trailing `Semi`)
- ห้ามขึ้นบรรทัดใหม่ก่อน `{` ของ `if`/`for`/`func`/`struct` เพราะ ASI จะแทรก `Semi` หลังหัวคำสั่ง (กติกาเดียวกับ Go)

---

## 3. Grammar (`vex-parser` — EBNF `LL(1)`/`LL(2)` + Pratt)

### 3.1 Formal EBNF (Phase 1)

```ebnf
File        := PackageDecl TopDecl* EOF
PackageDecl := "package" IDENT Term

TopDecl     := "pub"? FuncDecl
             | "pub"? StructDecl
             | ExternBlock

FuncDecl    := "func" IDENT "(" ParamList? ")" TypeExpr? Block Term
ParamList   := Param ("," Param)* ","?
Param       := IDENT TypeExpr

StructDecl  := "type" IDENT "struct" "{" FieldDecl* "}" Term
FieldDecl   := "pub"? IDENT TypeExpr Term

ExternBlock := "extern" STR_LIT "{" ExternFn* "}" Term
ExternFn    := "func" IDENT "(" ExternParamList? ")" TypeExpr? Term
ExternParamList := ExternParam ("," ExternParam)* ("," "...")?
ExternParam := IDENT TypeExpr

TypeExpr    := "*" "const" TypeExpr
             | "*" "mut" TypeExpr
             | IDENT                                   (* primitive or named struct *)

Block       := "{" Stmt* "}"
Term        := ";" | &("}")

Stmt        := ShortVarDecl Term
             | VarDecl Term
             | AssignStmt Term
             | IfStmt
             | ForStmt
             | ReturnStmt Term
             | "break" Term
             | "continue" Term
             | UnsafeBlock Term
             | ExprStmt Term

ShortVarDecl := IDENT ":=" Expr
VarDecl      := "var" IDENT TypeExpr? ("=" Expr)?
AssignStmt   := PlaceExpr ("=" | OP_EQ) Expr            (* OP_EQ: §2.5; ตำแหน่งถูกหาครั้งเดียว ก่อนฝั่งขวา *)
PlaceExpr    := IDENT ("." IDENT)* | "*" Expr

IfStmt      := "if" Expr Block ("else" (IfStmt | Block))? Term
ForStmt     := "for" Block Term
             | "for" Expr Block Term
             | "for" ForInit ";" Expr? ";" ForPost? Block Term
ForInit     := ShortVarDecl | VarDecl | AssignStmt | ε
ForPost     := AssignStmt | Expr

ReturnStmt  := "return" Expr?
UnsafeBlock := "unsafe" Block
ExprStmt    := Expr

StructLit   := IDENT "{" (FieldInit ("," FieldInit)* ","?)? "}"
FieldInit   := IDENT ":" Expr
```

### 3.2 Disambiguation Rules (`LL(1)`/`LL(2)`)
1. **`LL(2)` ในต้น `Stmt`:** เมื่อเห็น `IDENT` ให้ดู token ถัดไป:
   - `:=` → `ShortVarDecl`
   - `=` → `AssignStmt` (กรณีซ้ายเป็น `IDENT`)
   - อื่นๆ → parse เป็น `Expr` แล้วถ้า token ถัดไปคือ `=` ให้ประกอบเป็น `AssignStmt` (ตรวจว่าซ้ายเป็น valid `PlaceExpr` เช่น `a.b` หรือ `*p`) มิฉะนั้นเป็น `ExprStmt`
2. **กันความกำกวม `StructLit` กับ `{` ของ `Block`:**
   - ในส่วน header ของ `if <cond> {` และ `for <cond> {` **ไม่อนุญาต `StructLit` เปลือย** หากต้องการเทียบ struct literal ให้ครอบด้วย `(...)` (กติกาเดียวกับ Go)
3. **การแปลงชนิดตัวเลข vs Call:**
   - `u64(x)` ใช้ไวยากรณ์เดียวกับ function call ใน parser และให้ `vex-sema` แยกแยะว่า callee เป็น primitive type conversion หรือ function

### 3.3 Pratt Expression Precedence Table (ต่ำ → สูง)

| ระดับ | Operator / Form | Associativity | หมายเหตุ |
|---:|---|---|---|
| 1 | `\|\|` | Left | short-circuit logical OR (`bool`) |
| 2 | `&&` | Left | short-circuit logical AND (`bool`) |
| 3 | `==`, `!=`, `<`, `<=`, `>`, `>=` | Non-assoc (แนะนำ) / Left | คืน `bool` |
| 4 | `+`, `-`, `+%`, `-%`, `\|`, `^` | Left | `+`/`-` checked ใน dev; `+%`/`-%` wrapping |
| 5 | `*`, `/`, `%`, `*%`, `<<`, `>>`, `&` | Left | `*` checked ใน dev; `*%` wrapping |
| 6 | Unary `-`, `!`, `~`, `*` (deref), `&` (addr-of) | Right | `*` deref บังคับอยู่ใน `unsafe { ... }`; `~` กลับบิตของจำนวนเต็ม (`D-042`) |
| 7 | Postfix `f(args...)`, `x.field`, `dbg(expr)`, `T(expr)` | Left | `StructLit` นอก header |
| 8 | Primary: literals, `IDENT`, `(Expr)` | — | — |

---

## 4. Type System, Numeric Safety & Sema Rules (`vex-sema`)

### 4.1 Type-State Contract (`P8`)
- `vex_parser::parse` คืนได้เฉพาะ `Ast<Unchecked>` (ฟิลด์ภายในเป็น private)
- `vex_sema::check(ast: Ast<Unchecked>) -> Result<TypedAst, Vec<Diagnostic>>` เป็น **ทางเดียว** ที่สร้าง `TypedAst`
- `vex_ir::lower` รับเฉพาะ `TypedAst` เท่านั้น

### 4.2 Primitive & Composite Types (Phase 1)

| ชนิด | ขนาด / Representation | หมายเหตุ |
|---|---|---|
| `i8`, `i16`, `i32`, `i64` | 1, 2, 4, 8 bytes (signed 2's complement) | checked overflow ใน dev |
| `u8`, `u16`, `u32`, `u64` | 1, 2, 4, 8 bytes (unsigned) | checked overflow ใน dev |
| `isize`, `usize` | pointer width (8 bytes บน x86_64) | ใช้กับความยาว/index/FFI |
| `f32`, `f64` | IEEE 754 binary32 / binary64 | — |
| `bool` | 1 byte (`0` / `1`) | ไม่แปลงเป็น int โดยอัตโนมัติ |
| `str` | `{ ptr: *const u8, len: usize }` (2 words) | valid UTF-8 immutable view |
| `*const T`, `*mut T` | pointer width | deref / arithmetic ต้องอยู่ใน `unsafe { ... }` |
| `struct` | aligned fields ตามลำดับ (C-like ABI layout ใน Phase 1) | ส่งแบบ value |
| `void` | 0 bytes | default return type เมื่อละ `TypeExpr?` |

### 4.3 Semantic Rules
1. **Mutability:**
   - `x := expr` เป็น immutable (กำหนดค่าซ้ำได้ error `E0205`)
   - `var x T = expr` หรือ `var x = expr` เป็น mutable
   - หากใช้ `var x T` โดยไม่กำหนดค่าเริ่มต้น ใน Phase 1 ให้บังคับกำหนดค่าเริ่มต้นเสมอ (คืน `E0206` เพื่อกัน uninitialized read)
2. **No Implicit Conversion:**
   - ห้ามผสมชนิดตัวเลขต่างกัน เช่น `u64 + u32` คืน `E0202` ต้องเขียน `u64(x)`
   - Integer literal ที่ยังไม่ผูกชนิด (untyped int) infer ได้จากบริบท หากไม่มีบริบทให้ default เป็น `i64` (เมื่อช่วงค่าพอดี)
3. **Numeric Safety:**
   - `+`, `-`, `*` บน integer เป็น **checked overflow** ใน dev build (trap/panic พร้อม source span)
   - `+%`, `-%`, `*%` ทำ wrapping arithmetic 2's complement อย่างชัดเจน
   - หารด้วยศูนย์ (`/` หรือ `%` ด้วย `0`) ต้อง panic พร้อม source span
4. **C FFI & `unsafe` Boundary:**
   - ใน Phase 1 รองรับเฉพาะ `extern "C"` (ABI อื่นคืน `E0211`)
   - การเรียกฟังก์ชันใน `extern "C"` หรือการใช้ unary `*` deref กับ raw pointer นอก `unsafe { ... }` คืน **`E0210`**
   - อนุญาตสร้าง pointer ไปยัง `str` ผ่าน helper ภายใน (เช่น `.ptr` / `.len` หรือ built-in string literal bridging สำหรับ `extern "C"`) ใน Phase 1 เพื่อเรียก `printf` / `write` ได้
5. **Built-in `dbg(expr)`:**
   - ประเมิน `expr` **เพียงครั้งเดียว**
   - พิมพ์ออก `stderr`: `[<file>:<line>:<col>] <source_expr> = <value> (<type>)`
   - คืนค่าและชนิดเดียวกับ `expr` เพื่อให้แทรกกลาง expression ได้
   - **หากคอมไพล์ด้วย `--release`:** `vex-sema` ต้องปฏิเสธด้วย **`E0220`**
6. **Entry Point (`vex run` / `vex build`):**
   - ต้องมี `func main()` (ไม่รับพารามิเตอร์, คืน `void` หรือ `i32` ตามที่จะล็อกใน exit status)
   - `break` / `continue` นอก `for` loop คืน `E0207`
   - `return` ขาดค่าหรือชนิดไม่ตรง signature คืน `E0203`
   - ฟังก์ชันที่คืนค่าต้อง `return` ครบทุกเส้นทาง มิฉะนั้น `E0203`; ลูปที่ไม่มีเงื่อนไข (`for { }`, `for init; ; post { }`) และไม่มี `break` ของตัวเองนับเป็นจุดจบของเส้นทางเมื่อข้างในมี `return` หรือ `?` จึงไม่ต้องมี `return` ต่อท้าย (`D-049`, `D-050`)

---

## 5. Diagnostics, Error Code Registry & CLI JSON Contract (`vex-diag` + `vex-cli`)

### 5.1 Error Code Namespaces (Phase 1 Registry)

| ช่วง | โมดูล | รหัสหลักใน Phase 1 |
|---|---|---|
| `E00xx` | `vex-cli` | `E0001` unknown/unexpected arg, `E0002` missing command, `E0003` file IO error |
| `E01xx` | `vex-lexer` / `vex-parser` | `E0100` lexer unimplemented, `E0101` invalid UTF-8, `E0102` unclosed block comment, `E0103` invalid/unclosed string literal, `E0104` integer/unit overflow, `E0105` unexpected char, `E0106` reserved keyword, `E0150` invalid token stream, `E0151` unexpected token / syntax error |
| `E02xx` | `vex-sema` | `E0200` missing package name, `E0201` unknown identifier/type, `E0202` type mismatch, `E0203` invalid return, `E0204` exclusivity violation (Phase 2), `E0205` assign to immutable, `E0206` uninitialized variable, `E0207` break/continue outside loop, `E0210` unsafe required, `E0211` unsupported extern ABI, `E0220` `dbg` forbidden in release |
| `E03xx` | `vex-ir` | `E0300` empty package, `E0301` IR verification failed |
| `E04xx` | `vex-backend-cranelift` | `E0400` backend unimplemented, `E0401` lowering failed, `E0402` linker failed หรือไม่พบฟังก์ชัน C ที่เรียก |
| `E09xx` | Runtime / Skeleton | `E0900` command unimplemented, `E0910` runtime panic (overflow / div-by-zero) |

### 5.2 Output Formats (`--format=text|json`, `--lang=en|th`)
- **Text format (เมื่อมี `Span`):**
  ```text
  error[E0202]: type mismatch: expected `u64`, found `u32`
    --> billing.vex:19:33 (bytes 412..424)
  ```
- **Text format (เมื่อ `span` เป็น `None` เช่น CLI error):** ไม่มีบรรทัด `-->`
- **JSON format (`DiagnosticsReport` — fields private, สร้างผ่าน `from_diagnostics` เท่านั้น):**
  ```json
  {
    "ok": false,
    "diagnostics": [
      {
        "code": "E0202",
        "kind": "type_mismatch",
        "severity": "error",
        "file": "billing.vex",
        "span": { "line": 19, "col": 33, "byte_start": 412, "byte_end": 424 },
        "message": "type mismatch: expected `u64`, found `u32`",
        "suggested_edits": [
          {
            "file": "billing.vex",
            "span": { "line": 19, "col": 33, "byte_start": 412, "byte_end": 424 },
            "replacement": "u64(x)",
            "description": "wrap expression with explicit cast `u64(...)`"
          }
        ]
      }
    ]
  }
  ```
  สำหรับ CLI error ที่ไม่มีไฟล์ซอร์ส: `"file": null, "span": null`
- **JSON format สำหรับ `--help` / `--version`:**
  - `{"ok":true,"command":"help","usage":"..."}`
  - `{"ok":true,"command":"version","version":"0.1.0"}`

### 5.3 CLI Exit Codes
| Code | ความหมาย |
|---:|---|
| `0` | สำเร็จ (`ok: true`) |
| `1` | คอมไพล์/ตรวจไม่ผ่าน (มี `Severity::Error`) หรือ runtime panic |
| `64` | ใช้งานคำสั่ง/flag ผิด (`EX_USAGE`) |
| `70` | ฟีเจอร์ยังไม่พัฒนา หรือ internal/IO error (`EX_SOFTWARE`) |

---

## 6. Minimal SSA IR, Verification & Cranelift Backend (`vex-ir` + `vex-backend-cranelift`)

### 6.1 IR Types & SSA Instructions
- **IR Types:** `I8`, `I16`, `I32`, `I64`, `F32`, `F64`, `Bool` (`I8`), `Ptr`, `Struct(StructId)`, `Str` (`{ Ptr, I64 }`), `Void`
- **SSA Instructions (ทุก instruction เก็บ `Option<Span>` เพื่อสร้าง source-mapped panic และ DWARF line table):**
  - Constants: `ConstInt { ty, bits }`, `ConstFloat { ty, bits }`, `ConstBool(bool)`, `ConstStr { bytes_id }`
  - Arithmetic & Bitwise: `Add`, `Sub`, `Mul` (มีแฟล็ก `overflow: Checked | Wrap`), `Div`, `Rem`, `BitAnd`, `BitOr`, `BitXor`, `Shl`, `Shr`
  - Compare & Cast: `Cmp { op, lhs, rhs }`, `Cast { from, to, val, signed }`
  - Aggregate & Memory: `StructInit { struct_id, fields }`, `FieldGet { base, field_idx }`, `FieldSet { base, field_idx, val }`, `Load { ptr, ty }`, `Store { ptr, val }`
  - Calls & Debug: `Call { func_id, args }`, `CallExtern { sym, sig, args }`, `DbgPrint { label_id, ty_name_id, val, span }`
  - Terminators: `Br { target, args }`, `CondBr { cond, then_bb, else_bb }`, `Ret(Option<ValueId>)`, `Panic { code, msg_id, span }`

### 6.2 IR Verifier Invariants (ก่อนสร้าง `IrModule<Verified>`)
`vex_ir::lower` ต้องตรวจเงื่อนไขทั้งหมดนี้ก่อนคืน `Ok(IrModule<Verified>)` (fail-closed คืน `E0301` หากละเมิด):
1. ชื่อ `package` ไม่ว่าง
2. ทุก basic block มี terminator เพียงตัวเดียวที่ท้าย block
3. ทุก `ValueId` ที่ถูกอ้างถึงต้องถูกนิยามก่อนใช้ (dominance/SSA order)
4. ชนิดข้อมูลของ operand ตรงกับ instruction และ signature ของ callee
5. ทุก `Br`/`CondBr` ชี้ไปยัง `BlockId` ที่มีอยู่จริงในฟังก์ชันเดียวกัน
6. ไม่มี `DbgPrint` หลุดเข้ามาในโหมด `--release`

### 6.3 Cranelift Lowering & Linking
- **`BackendMode::Jit` (`vex run`):**
  - ใช้ `cranelift-jit` + `JITModule` คอมไพล์ในหน่วยความจำและเรียก `main` ทันทีโดยไม่รอ linker
  - ผูก runtime helper symbols (`__vex_panic`, `__vex_dbg_i64`, `__vex_dbg_u64`, `__vex_dbg_f64`, `__vex_dbg_bool`, `__vex_dbg_str`)
- **`BackendMode::Object` (`vex build`):**
  - ใช้ `cranelift-object` สร้าง `.o` พร้อมพื้นฐาน **DWARF** line table (จับคู่ instruction → `file:line:col`)
  - Link กับ runtime shim (`__vex_panic`, `__vex_dbg_*`) และ C runtime ด้วย `cc` (หรือ `lld` หากมี) เพื่อออก native executable

### 6.4 Phase 1 Acceptance Test Suite (เกณฑ์จบเฟส)
- **Golden / Run tests (`tests/spec/`):**
  1. `hello_printf.vex` — `extern "C" { func puts(...) }` ใน `unsafe { ... }` รันออก stdout ตรงเป๊ะ
  2. `struct_and_math.vex` — `type ... struct`, `:=` / `var`, `if`/`else`, `for`, `u64(x)`, `+%` / `*%`
  3. `thai_ident.vex` — `type ผู้ใช้ struct`, `func คำนวณ(...)`, ทดสอบ NFC vs NFD identifier equivalence
  4. `unit_literals.vex` — `64KB` = `65536`, `4MB` = `4194304`
  5. `dbg_expr.vex` — ยืนยัน `dbg(expr)` พิมพ์ `[file:line:col] expr = val (type)` และคืนค่าเดิม (ประเมินครั้งเดียว)
  6. `overflow_panic.vex` — ยืนยัน checked `+` panic พร้อม `file:line:col (bytes start..end)`
- **Negative tests (`tests/compile_fail/`):**
  1. `implicit_cast.vex` → `E0202`
  2. `assign_immutable.vex` → `E0205`
  3. `unsafe_extern.vex` → `E0210`
  4. `dbg_in_release.vex` (`--release`) → `E0220`
  5. `invalid_utf8.vex` → `E0101`
  6. `unit_overflow.vex` → `E0104`
  7. `reserved_keyword.vex` → `E0106`
- **Format check:** ทุก error ข้างต้นต้องผ่านทั้ง `--format=text --lang=th` และ `--format=json --lang=en|th` (parse เป็น JSON ถูกต้อง + `ok: false` + span ตรงกับไฟล์จริง)
