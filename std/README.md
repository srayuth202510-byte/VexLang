# VexLang Standard Library (`std/*`) — Phase 3 (`D-022`)

โมดูลมาตรฐาน 10 ตัวถูกติดตั้งในตัวคอมไพเลอร์ (`vex-sema` → `vex-ir` → `vex-backend-cranelift`)
ส่วน `std/slices`, `std/strings` และ `std/math` เขียนด้วย Vex ในโฟลเดอร์นี้และฝังซอร์สไปกับคอมไพเลอร์ (`D-052`, `D-055`)
รันเทสต์ของโมดูลกลุ่มนี้ด้วย `vex test std` หลัง build คอมไพเลอร์ใหม่
โดยยังคงหลักการ **Zero Hidden Allocation**, **Explicit Capabilities (`D-019`)**, และ **Fail-Closed (`P1`)**

| โมดูล | Use | Capability | API หลัก |
|---|---|---|---|
| Text & Thai UTF-8 | `use std/text` | — | `utf8_byte_len(str) usize`, `utf8_codepoint_count(str) usize`, `utf8_grapheme_count(str) usize`, `grapheme_next(str, usize) usize`, `nfc(str) str`, `is_valid_utf8(str) bool` |
| I/O | `use std/io` | — | `print(str)`, `println(str)`, `eprint(str)`, `read_line() Result[str, str]` |
| Collections | `use std/collections` | — | `Vec[T]` (`vec_new(cap)`, `push`, `pop`, `get`, `len`; `Vec[u8]` มี `append_str(a, b, ...)` ต่อข้อความ ตัวเลข และ `bool` แล้วขยายเอง, `D-057`), `Map[K, V]` (`map_new(cap)`, `insert`, `get`, `len`) |
| Slices | `use std/slices` | — | `sort(inout []T)`, `binary_search([]T, T) Result[usize, str]`, `min([]T) Result[T, str]`, `max([]T) Result[T, str]`, `contains([]T, T) bool`, `reverse(inout []T)` |
| Math | `use std/math` | — | `min(T, T) T`, `max(T, T) T`, `clamp(T, T, T) T`, `abs(T) T`, `gcd(u64, u64) u64`, `isqrt(u64) u64`, `pow(i64, u32) Result[i64, str]`, `sqrt`/`floor`/`ceil`/`trunc`/`round` `(f64) f64`, `sin`/`cos`/`exp`/`log` `(f64) f64`, `is_nan(f64) bool`, `is_inf(f64) bool`, `pi() f64` |
| Strings | `use std/strings` | — | `find(str, str) Result[usize, str]`, `contains(str, str) bool`, `starts_with(str, str) bool`, `ends_with(str, str) bool`, `trim(str) str`, `split(str, str, inout Vec[str]) Result[usize, str]`, `parse_i64(str) Result[i64, str]` |
| Testing | `use std/testing` | — | `testing.T` (`Fail(str)`, `Assert(bool, str)`, `eq(a, b)`, `must(Result[T, E]) T`) |
| OS | `use std/os` | `os` (`E0242`) | `args() []str`, `getenv(str) Result[str, str]`, `exit(i32)` |
| Clock | `use std/clock` | `clock` (`E0242`) | `now_ms() u64` (deterministic `0, 1, 2, ...` ใน `vex test`) |
| Files | `use std/fs` | `fs` (`E0242`) | `read_file(str, inout []u8) Result[usize, str]` (ไฟล์ต้องไม่ใหญ่กว่า buffer), `read_to_vec(str, inout Vec[u8], usize) Result[usize, str]` (ต่อท้าย `Vec[u8]` พร้อมเพดาน `max_bytes`, `Err` คืน `len` เดิม, `D-061`), `write_file(str, str, []u8 หรือ Vec[u8]) Result[usize, str]` (เขียนทับทั้งไฟล์ ไม่ atomic), `exists(str) Result[bool, str]` (`D-056`), `append_file(str, data) Result[usize, str]`, `read_dir(str, inout Vec[str]) Result[usize, str]` (ชื่ออยู่ใน `@arena`), `is_dir(str)`, `create_dir(str)`, `remove_file(str)`, `remove_dir(str)` คืน `Result[bool, str]` (`Ok(false)` ของสามตัวหลังคือไม่มีอะไรต้องทำ; `remove_dir` ลบเฉพาะโฟลเดอร์ว่าง), `rename(str, str) Result[void, str]` (แทนที่ไฟล์ปลายทาง) (`D-059`) |
| Process | `use std/process` | `process` (`E0242`) / `--allow-process` (ไฟล์เดี่ยว) | `run(args)`, `run_in(dir, args)`, `capture(args, inout out Vec[u8], inout err Vec[u8], max_bytes usize)`, `capture_in(dir, args, inout out Vec[u8], inout err Vec[u8], max_bytes usize)` คืน `Result[i32, str]` ไม่ผ่าน shell; `args` เป็น `[]str` หรือ `Vec[str]`; ปิดเป็นค่าเริ่มต้นในไฟล์เดี่ยว และห้ามข้อมูลลับ `zero_on_free` (`E0221`, `D-060`) |
| Format | `use std/fmt` | — | `fixed`/`int`/`uint`/`hex` (ต่อท้าย `inout Vec[u8]`) และ `fixed_str`/`int_str`/`uint_str`/`hex_str` (คืน `str` ใน `@arena`); `fixed*` ปัดแบบ round half to even (`D-062`) |
| Net | `use std/net` | `net` (`E0242`) | `tcp_connect(str) Result[i32, str]` (fail-closed ใน Phase 3) |

หมายเหตุ: `testing.T` ใช้งานได้ทั้งแบบระบุ `use std/testing` และใน `*_test.vex` เดิมของ Phase 2
