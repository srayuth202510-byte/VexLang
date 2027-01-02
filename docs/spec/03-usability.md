# VexLang Phase 3 — Usability & Core Stdlib Contract

เอกสารนี้ล็อกสัญญา Phase 3 ต่อยอดจาก [01-mvp.md](01-mvp.md) และ [02-safety.md](02-safety.md)
โดยไม่รื้อการตัดสินใจ `D-001`–`D-017` และผูกกับ `D-018`–`D-024`

## 1. Syntax Additions

### 1.1 Generics (`[T]`) — `D-018`
```vex
type Box[T] struct { pub val T }
func identity[T](x T) T { return x }
func main() i32 {
    b := Box[i64] { val: identity(42) }
    return i32(b.val - 42)
}
```
- ประกาศ generic ได้ทั้ง `type Name[T, U] struct`, `type Name[T] enum` และ `func name[T](...)`.
- การเรียก generic function อนุมาน type argument จากอาร์กิวเมนต์แบบ structural unification; หากอนุมานไม่ได้หรือขัดกันคืน `E0212`.
- specialization ภายในใช้ชื่อ deterministic `Name$i64` และต้องผ่าน ownership/exclusivity ราย specialization.
- generic struct ต้องระบุ type argument ชัดเจนที่ชนิดตัวแปร/struct literal; ห้าม recursive instantiation ไม่สิ้นสุด (fail-closed `E0202`).

### 1.2 Tagged Unions (`type ... enum`) — `D-018`
```vex
type Shape enum {
    Unit
    Circle(i64)
    Rect(i64, i64)
}
func main() i32 {
    s := Shape.Circle(7)
    if s.tag == 1 { return 0 }
    return 1
}
```
- variant มีได้ทั้งแบบ unit และ tuple fields; ชื่อ variant ห้ามซ้ำ (`E0201`).
- layout: reluctant tag `u8` ที่ offset 0, payload เริ่มที่ offset ที่จัดแนวแล้ว; ขนาด/aligned ตาม C layout.
- `.tag` อ่านค่า `u32` (0 ตามลำดับ variant).

#### `match` — `D-028`
```vex
match shape {
    Circle(r) { area = r * r * 3 }
    Rect(w, _) { area = w }
    else { area = 0 }
}
```
- ใช้กับ `enum` และ `Result` (`Ok`/`Err`) เท่านั้น ชนิดอื่นเป็น `E0202`; เป็นคำสั่ง ใช้เป็นค่าไม่ได้ (`E0151`).
- แขน: `Variant [ '(' name {',' name} ')' ] block`; จำนวนชื่อเท่ากับ field (`E0202`), `_` คือข้าม; variant ที่ไม่มี field และ `Ok` ของ `Result[void, E]` เขียนแค่ชื่อ.
- ต้องครบทุก variant พอดี: ขาด, ซ้ำ หรือ `else` ที่ไม่เหลืออะไรให้รับ = `E0215`; `else` ต้องอยู่ท้ายสุด (`E0151`).
- ค่าที่ match ถูกคำนวณครั้งเดียว; ชื่อที่รับค่าแก้ไม่ได้ (`E0205`) และสืบทอด region/taint จากค่าเดิม (`E0209`/`E0221`).
- เมื่อค่าถือ container: ในแขนอ่านได้อย่างเดียว และห้ามแก้หรือย้ายตัวแปรต้นทางจนจบ `match` (`E0204`); ค่าชั่วคราวถูกคืนเมื่อออกจาก `match` ทุกเส้นทาง หลัง `defer` ในแขน.

### 1.3 Modules (`use`) — `D-018`/`D-027`
- `use foo` (ไฟล์ `foo.vex` เทียบ relative กับไฟล์ที่ import) และ `use std/text` (built-in/in-repo std).
- ไวยากรณ์: `use IDENT ('/' IDENT)*` บรรทัดละหนึ่งโมดูล หลัง `package` และก่อนประกาศอื่น ห้ามเว้นวรรคกลาง path และไม่ใส่ `.vex`; ผิดรูปแบบหรือใช้ `import "path"` แบบเก่า = `E0151` (แบบเก่ามี `suggested_edits`).
- โหลดเฉพาะ declaration ที่ `pub`; symbol ภายนอกอ้างด้วย `foo.Name`.
- ตรวจ dependency graph แบบ deterministic; cycle ใดๆ คืน `E0230` พร้อม span ของ import ที่ปิดวงจร.
- ไม่มี mutable global (`KL-003`).

### 1.4 Dev Contracts — `D-015`/`D-018`
```vex
func ratio(x i64, d i64) i64
    requires d > 0
    ensures true
{
    return x / d
}
```
- วางหลัง return type ก่อน `{`; มีได้หลาย clause.
- dev build ตรวจ `requires` ตอนเข้าและ `ensures` ก่อน `return` ทุกจุด รวมท้ายฟังก์ชัน `void` และ `?` ที่คืน `Err`; false → panic `E0214` พร้อม span.
- contract expression ต้องเป็น `bool` และมองเห็นพารามิเตอร์; `ensures` ที่อ้างตัวแปรท้องถิ่นให้รายงาน `E0201` (สัญญาอยู่ในขอบเขตพารามิเตอร์).
- `vex inspect --json` แสดงข้อความ source ของ clause แต่ละรายการพร้อม span.
- `--release` ไม่ instrument assertion แต่ยัง type-check expression.

### 1.5 Pointer Cast — `D-024`
```vex
unsafe {
    q := (*const i32)(p)
}
```
- รองรับเฉพาะ pointer→pointer; ต้องอยู่ใน `unsafe`; ตรวจชนิดปลายทางอ้างถึงได้ (`*mut T`, `*const T`).

## 2. Manifest, Lock & Capabilities — `D-019`
`vex.toml` ตัวอย่าง:
```toml
name = "demo"
version = "0.1.0"
edition = "phase3"
capabilities = ["ffi"]
```
- คีย์ที่รองรับ: `name`, `version`, `edition`, `capabilities`, `dependencies`, `[dependencies]` (`path = "..."` ต่อรายการ) — คีย์ไม่รู้จัก/ขาด `name`/`version` = `E0240`. โมดูลที่ import ต้องเป็นไฟล์ `.vex` หลัง resolve symlink; มิฉะนั้น `E0201`.
- `vex.lock` canonical:
```text
version = 1
package = "demo"
manifest_sha256 = "<hex>"
dependency = "<name> <tree_sha256> <file_count>"
```
 tree digest = SHA-256 ของรายการ `relative_path\0file_sha256\n` ที่เรียง path แบบ bytewise.
- `--locked`: ต้องมี lock และ digest ตรงทั้ง manifest และ dependency tree; มิฉะนั้น `E0241` โดยไม่เขียนไฟล์.
- capabilities ที่อนุญาต: `unsafe`, `ffi`, `os`, `net`, `clock`, `fs`, `process` (ค่าเริ่มต้นว่าง). การใช้ `extern "C"` ต้องมี `ffi`, `unsafe { ... }` ต้องมี `unsafe`, `std/os` ต้องมี `os`, `std/net` ต้องมี `net`, `std/clock` ต้องมี `clock`, `std/fs` ต้องมี `fs`, `std/process` ต้องมี `process`; มิฉะนั้น `E0242`.
- manifest-less single-file mode ทำงานแบบ original ได้ ยกเว้น `std/process` ที่ปิดเป็นค่าเริ่มต้นและต้องระบุ `--allow-process` (ซึ่งไม่มีผลข้าม `vex.toml` ใน project mode, `D-060`).

## 3. CLI Tooling — `D-020`/`D-021`
- `vex fmt [file...]` / `--check` / `-w` / `--write`; `--check` return 1 เมื่อต้องจัดรูปแบบ; parse/lex error fail-closed; idempotent.
- `vex inspect <file> --json` และ `vex inspect --unsafe --json` schema ตาม `D-020`; ทุก entry มี `file,line,col,byte_start,byte_end`.
- `vex graph <file|dir> --json`: call graph + module graph; cycle → `ok:false` + `E0230`.
- `vex test -f <name> --trace --format=json`: เพิ่ม `trace` ในแต่ละ case (`events` bounded 256, `dropped`), events เป็น metadata เท่านั้น; test schema หลัก stable.
- pretty printers: `scripts/pretty/vex_gdb.py`, `scripts/pretty/vex_lldb.py`.

## 4. Standard Library — `D-022`
- Built-in module names: `std/io`, `std/collections`, `std/os`, `std/testing`, `std/text`, `std/net`, `std/clock`, `std/fs`, `std/process`, `std/fmt`, `std/slices`, `std/strings`, `std/math`.
- `std/text`: `utf8_byte_len(str) usize`, `utf8_codepoint_count(str) usize`, `utf8_grapheme_count(str) usize`, `grapheme_next(str, usize) usize`, `nfc(str) str`, `is_valid_utf8(str) bool`, `from_utf8(buf, start usize, end usize) Result[str, str]` (`buf` เป็น `[]u8` หรือ `Vec[u8]`; คัดลอกช่วง `start..end` ลง `@arena` ที่ครอบอยู่; ช่วงผิดหรือไม่ใช่ UTF-8 เป็น `Err`, `D-029`).
- `std/io`: `print(v, ...)`, `println(v, ...)`, `eprint(v, ...)` (libc-backed) รับ `str`, จำนวนเต็ม, `f32`/`f64` และ `bool` ตั้งแต่ 1 ค่า พิมพ์ต่อกันโดยไม่เติมช่องว่าง และคำนวณทุกค่าก่อนพิมพ์ (`D-029`); ทศนิยมใช้หลักน้อยที่สุดที่อ่านกลับได้ค่าเดิม เช่น `1.0`, `0.1`, `1e+16` (`D-031`); `arena_str(v, ...)` ใช้รูปแบบเดียวกันเพื่อสร้าง `str` ใน `@arena` (`D-032`); `read_line() Result[str, str]`.
- `std/math` เขียนด้วย Vex โดย `sqrt`, `floor`, `ceil`, `trunc` เป็นคำสั่งของ CPU ไฟล์ `--release` บน x86-64 จึงต้องใช้ CPU ระดับ `x86-64-v2` ขึ้นไป ลายเซ็นและผลทุกตัวอยู่ในตารางของ `D-055`.
- `[]T` ใช้กับ `T` ที่เป็นเจ้าของ container ไม่ได้ เช่น `[]Vec[i64]` (`E0204`, `D-058`); ให้รวมข้อมูลไว้ใน `Vec` ตัวเดียว แล้วเก็บช่วงเป็น struct `{ start, len }`.
- `std/slices` และ `std/strings` เขียนด้วย Vex และฝังซอร์สไว้ใน compiler (`D-052`) ลายเซ็น ผล และข้อความ error ทุกตัวอยู่ในตารางของ `D-052`.
- `std/testing`: `testing.T` (`Fail(str)`, `Assert(bool,str)`, `eq[T](T,T)`, `must[T,E](Result[T,E]) T` ผ่าน compiler built-in methods `t.eq(a,b)` และ `t.must(r)`).
- `std/collections`: `Vec[T]` (`push`, `pop`, `len`, `get` และ `append_str(a, b, ...)` เฉพาะ `Vec[u8]` ตาม `D-057`) และ `Map[K,V]` (`insert`, `get`, `len`) ผ่าน compiler intrinsics ที่ใช้ `@arena`/SlotMap.
- `std/os`: `args() []str`, `getenv(str) Result[str,str]`, `exit(i32) void` — ต้องมี capability `os`; `args()[0]` คือตัวโปรแกรม (ไฟล์ `.vex` เมื่อใช้ `vex run`) และ `vex run app.vex -- a b` ส่ง `a`, `b` ให้โปรแกรม.
- `std/fs`: `read_file(str, inout []u8) Result[usize,str]`, `read_to_vec(str, inout Vec[u8], usize) Result[usize,str]` (ต่อท้าย `Vec[u8]` โดยคุมยอดไบต์ใหม่ด้วย `max_bytes`, `Err` คืน `len` เดิม, `D-061`), `write_file(str, data) Result[usize,str]` (`data` เป็น `str`, `[]u8` หรือ `Vec[u8]`), `exists(str) Result[bool,str]`, `append_file(str, data) Result[usize,str]`, `read_dir(str, inout Vec[str]) Result[usize,str]` (ใน `@arena` เท่านั้น ชื่ออยู่ใน arena นั้นและเรียงตามไบต์), `is_dir(str)`, `create_dir(str)`, `remove_file(str)`, `remove_dir(str)` คืน `Result[bool,str]` (`Ok(false)` ของสามตัวหลังคือไม่มีอะไรต้องทำ; `remove_dir` ลบเฉพาะโฟลเดอร์ว่าง), `rename(str, str) Result[void,str]` (แทนที่ไฟล์ปลายทาง) — ต้องมี capability `fs` ผู้เรียกกำหนดขนาดสูงสุดด้วย `buf` หรือ `max_bytes` และ `write_file` ไม่ atomic ข้อความ error ทุกตัวอยู่ในตารางของ `D-056` และ `D-059`.
- `std/process`: `run(args)`, `run_in(dir str, args)`, `capture(args, inout out Vec[u8], inout err Vec[u8], max_bytes usize)`, `capture_in(dir str, args, inout out Vec[u8], inout err Vec[u8], max_bytes usize)` คืน `Result[i32,str]` โดยไม่ผ่าน shell (`args` เป็น `[]str` หรือ `Vec[str]`) — `Ok(code)` คือ `0..=255` หรือ `128 + signal`, `capture*` อ่าน `stdout`/`stderr` พร้อมกันด้วย `poll()` และคุมยอดไบต์ใหม่รวมด้วย `max_bytes` (เกินแล้ว `SIGKILL`, คืนความยาวเดิม, `Err("output too large")`), ห้ามข้อมูลลับ `zero_on_free` (`E0221`), ต้องมี capability `process` ใน project mode หรือ `--allow-process` ใน single-file mode, และ `vex inspect --unsafe` รายงาน `process_import`/`process_call` (`D-060`).
- `std/fmt`: ไม่ต้องใช้ capability; ชุดต่อท้าย `inout Vec[u8]` (`void`) คือ `fixed(inout out, x f64, decimals usize)`, `int(inout out, n i64, width usize)`, `uint(inout out, n u64, width usize)`, `hex(inout out, n u64, width usize)` และชุดคืน `str` ใน `@arena` ชั้นในสุด คือ `fixed_str`, `int_str`, `uint_str`, `hex_str` (`fixed*` ปัดเศษแบบ round half to even, ค่าพิเศษ `NaN`/`inf`/`-inf`/`-0.00`, `int*` นับ `-` รวมใน `width`, `hex*` ตัวพิมพ์เล็ก, `D-062`).
- `std/net` / `std/clock`: `clock.now_ms() u64` deterministic 0.. เพิ่มทีละ 1 ใน test runner; `net` เปิดเฉพาะมี capability `net` และยังคง fail-closed.
- Thai grapheme/NFC: จัดลำดับ CCC ไทย/ละติน, compose คู่ base+mark ที่รู้จัก, นับ grapheme โดยรวม base + combining marks (ไทยบน/ล่าง/วรรณยุกต์/ทัณฑฆาต) เป็น cluster เดียว และไม่แยก `ำ`.

## 5. Complete Thai Diagnostic Catalog
ทุก error code ที่ระบบสร้างต้องมีคำอธิบาย EN/TH ใน `vex explain <code>` และ `--lang=th` ต้องมี `message_th` ที่ไม่ว่างทุก diagnostic; เพิ่ม `E0214`, `E0230`, `E0240`, `E0241`, `E0242`, `E0921` (trace/capability/contract/module errors).

## 6. Acceptance Checklist
- [x] generic struct/function specialization ผ่าน `vex check` และ `vex run`
- [x] enum construction/layout/`.tag` ผ่าน IR verifier + JIT
- [x] circular import ถูกปฏิเสธ `E0230`
- [x] `vex.toml`/`vex.lock` deterministic + `--locked` fail-closed + capability checks `E0242`
- [x] `vex fmt` idempotent, คง comment/string, `--check` ทำงาน
- [x] `vex inspect --json`, `--unsafe --json`, `vex graph --json` schema ผ่าน JSON parse
- [x] `vex test -f ... --trace --format=json` มี trace metadata bounded และไม่มี payload `zero_on_free`
- [x] `std/text` Thai grapheme/NFC, `std/io`, `std/testing`, `std/collections`, `std/os`, `std/clock` ผ่าน tests
- [x] gdb/lldb pretty-printer scripts + self-test
- [x] tools/vexctl (Vex) + benchmark LOC/sec ที่วัดจริง ([phase3.md](../benchmarks/phase3.md))
- [x] `scripts/vac-check-vex.sh` ผ่าน รวม golden fixture กับ `vac-check --lang vex` และการพิสูจน์ว่า `--sandbox` แยกไฟล์/เน็ตของเครื่องจริง (ต้องใช้ `vac-check` ที่มี `D-125` ของ TesWayAiHa; เครื่องที่ไม่มีเครื่องมือ เช่น CI จะขึ้น `SKIP`)
- [ ] `make verify` + `make vac-check` PASS ทุก milestone
