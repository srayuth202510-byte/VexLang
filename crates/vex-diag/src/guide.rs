//! คู่มือภาษาในตัวสำหรับ `vex guide [topic]` (`D-015` #1)
//!
//! เก็บเนื้อหากติกาภาษา Vex ที่ใช้งานได้จริงใน Phase 1–2 (ทั้ง EN/TH และ text/JSON)
//! โดยทุกตัวอย่าง `example` เป็นโปรแกรม `.vex` ฉบับสมบูรณ์ที่ต้องผ่าน `vex check` จริง (`D-054`)

use crate::{Lang, escape_json_str};

/// หัวข้อคู่มือภาษา Vex หนึ่งหัวข้อ
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuideTopic {
    pub topic: &'static str,
    pub title_en: &'static str,
    pub title_th: &'static str,
    pub summary_en: &'static str,
    pub summary_th: &'static str,
    pub rules_en: &'static [&'static str],
    pub rules_th: &'static [&'static str],
    /// โปรแกรม `.vex` ฉบับสมบูรณ์ที่ผ่าน `vex check` จริง
    pub example: &'static str,
}

impl GuideTopic {
    /// แสดงเนื้อหาหัวข้อเป็นข้อความธรรมดาตามภาษาที่เลือก
    #[must_use]
    pub fn to_text(&self, lang: Lang) -> String {
        let (title, summary, rules, heading_rules, heading_example) = match lang {
            Lang::En => (
                self.title_en,
                self.summary_en,
                self.rules_en,
                "Key rules:",
                "Example:",
            ),
            Lang::Th => (
                self.title_th,
                self.summary_th,
                self.rules_th,
                "กติกาสำคัญ:",
                "ตัวอย่าง:",
            ),
        };
        let bullet_lines = rules
            .iter()
            .map(|r| format!("- {r}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "[guide:{}] {}\n\n{}\n\n{}\n{}\n\n{}\n{}",
            self.topic, title, summary, heading_rules, bullet_lines, heading_example, self.example
        )
    }

    /// แสดงเนื้อหาหัวข้อเป็น JSON payload มาตรฐานสำหรับ CLI / AI Agent
    #[must_use]
    pub fn to_json(&self, lang: Lang) -> String {
        let (title, summary, rules) = match lang {
            Lang::En => (self.title_en, self.summary_en, self.rules_en),
            Lang::Th => (self.title_th, self.summary_th, self.rules_th),
        };
        let rules_json = rules
            .iter()
            .map(|r| format!("\"{}\"", escape_json_str(r)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"ok\":true,\"command\":\"guide\",\"topic\":\"{}\",\"title\":\"{}\",\"summary\":\"{}\",\"rules\":[{}],\"example\":\"{}\"}}",
            escape_json_str(self.topic),
            escape_json_str(title),
            escape_json_str(summary),
            rules_json,
            escape_json_str(self.example),
        )
    }
}

const KNOWN_TOPICS: &[&str] = &[
    "syntax",
    "types",
    "ownership",
    "arena",
    "errors",
    "slotmap",
    "testing",
];

const TOPICS: &[GuideTopic] = &[
    GuideTopic {
        topic: "syntax",
        title_en: "Go-style Syntax & Thai/UTF-8 Identifiers",
        title_th: "ไวยากรณ์แบบ Go และชื่อตัวแปรภาษาไทย/UTF-8",
        summary_en: "Vex uses Go-style syntax with `package`, `pub`, automatic semicolon insertion (ASI), `:=` immutable bindings, `var` mutable bindings, and UAX #31 + NFC UTF-8 identifiers.",
        summary_th: "Vex ใช้ไวยากรณ์แบบ Go มี `package`, `pub`, ASI (ไม่ต้องใส่ `;` ท้ายบรรทัด), `:=` สำหรับค่าคงที่, `var` สำหรับตัวแปรแก้ไขได้ และรองรับชื่อภาษาไทย/UTF-8 (`UAX #31` + NFC)",
        rules_en: &[
            "Every file begins with `package <name>`; export declarations/fields with `pub`.",
            "Use `x := expr` for immutable bindings and `var x [T] = expr` for mutable variables (uninitialized `var` is E0206).",
            "Source files must be valid UTF-8 (E0101); identifiers differing only in NFC/NFD collide as E0201.",
            "Only `for` loops exist: `for {}`, `for cond {}`, and `for init; cond; post {}`.",
            "Size literals support IEC units (`B`, `KB`, `MB`, `GB`), defaulting to `usize`.",
            "Print with `use std/io`: `io.println(\"n = \", n)` takes one or more `str`, integer or `bool` values and adds no spaces between them.",
        ],
        rules_th: &[
            "ทุกไฟล์ต้องขึ้นต้นด้วย `package <ชื่อ>` และใช้ `pub` เพื่อส่งออกฟังก์ชัน/struct/ฟิลด์",
            "ใช้ `x := expr` สำหรับ immutable และ `var x [T] = expr` สำหรับ mutable (ห้ามไม่กำหนดค่าเริ่มต้น `E0206`)",
            "ไฟล์ซอร์สต้องเป็น UTF-8 ที่ถูกต้อง (`E0101`) และชื่อที่ NFC/NFD เท่ากันจะชนเป็น `E0201`",
            "มีเฉพาะลูป `for` 3 แบบ: `for {}`, `for cond {}`, และ `for init; cond; post {}`",
            "รองรับหน่วยขนาด IEC (`B`, `KB`, `MB`, `GB`) โดยมีชนิดเริ่มต้นเป็น `usize`",
            "พิมพ์ด้วย `use std/io`: `io.println(\"n = \", n)` รับ `str`, จำนวนเต็ม หรือ `bool` ตั้งแต่ 1 ค่า และไม่เติมช่องว่างระหว่างค่า",
        ],
        example: r#"package main

pub type ผู้ใช้ struct {
    pub ชื่อ str
    คะแนน u64
}

pub func main() i32 {
    var u = ผู้ใช้ { ชื่อ: "สมชาย", คะแนน: 10 }
    buf_cap := 64KB
    for var i u64 = 0; i < 3; i = i + 1 {
        u.คะแนน = u.คะแนน + i
    }
    if u.คะแนน == 13 && buf_cap == 65536 {
        return 0
    }
    return 1
}
"#,
    },
    GuideTopic {
        topic: "types",
        title_en: "Types, Explicit Casts & Checked Arithmetic",
        title_th: "ชนิดข้อมูล, การแปลงชนิดชัดเจน และคำนวณแบบตรวจ overflow",
        summary_en: "Vex forbids implicit numeric conversions (`D-006`) and traps integer overflow/div-by-zero in dev builds (`E0910`). Phase 2 ships built-in parameterized types only (`E0212` for user generics).",
        summary_th: "Vex ห้าม implicit numeric conversion (`D-006`) และตรวจ overflow/หารศูนย์ใน dev build (`E0910`) โดย Phase 2 รองรับเฉพาะชนิดพารามิเตอร์แบบ built-in (user generics คือ `E0212` ใน Phase 3)",
        rules_en: &[
            "Primitives: `i8..i64`, `isize`, `u8..u64`, `usize`, `f32`, `f64`, `bool`, `str`, `void`, `*const T`, `*mut T`.",
            "Always cast explicitly with `T(expr)` when mixing numeric widths or signedness (E0202).",
            "`+`, `-`, `*` check overflow in dev builds; use `+%`, `-%`, `*%` for intentional wrapping.",
            "Built-in parameterized types: `Result[T, E]`, `[]T`, `SlotMap[T]`, `Handle[T]`.",
            "User-defined `type Foo[T] struct` and `func f[T](...)` are rejected with E0212 until Phase 3.",
        ],
        rules_th: &[
            "ชนิดพื้นฐาน: `i8..i64`, `isize`, `u8..u64`, `usize`, `f32`, `f64`, `bool`, `str`, `void`, `*const T`, `*mut T`",
            "ต้องแปลงชนิดตัวเลขอย่างชัดเจนด้วย `T(expr)` เสมอ (`E0202`)",
            "`+`, `-`, `*` ตรวจ overflow ใน dev build; ใช้ `+%`, `-%`, `*%` เมื่อต้องการ wrap-around",
            "ชนิดพารามิเตอร์ built-in: `Result[T, E]`, `[]T`, `SlotMap[T]`, `Handle[T]`",
            "การประกาศ generic โดยผู้ใช้ (`type Foo[T] struct`, `func f[T](...)`) คืน `E0212` จนกว่าจะถึง Phase 3",
        ],
        example: r#"package main

func combine(a u64, b u32) u64 {
    return a +% u64(b)
}

func main() i32 {
    if combine(10, 32) == 42 {
        return 0
    }
    return 1
}
"#,
    },
    GuideTopic {
        topic: "ownership",
        title_en: "Local Ownership, Second-Class Refs & Exclusivity",
        title_th: "Local Ownership, Second-Class Refs และกฎ Exclusivity",
        summary_en: "Vex checks ownership and exclusivity intra-function in O(n) time without lifetime annotations (`D-004`). Parameters default to immutable `let`; mutations require `inout` and ownership transfer requires `move`.",
        summary_th: "Vex ตรวจ ownership และ exclusivity ภายในฟังก์ชันแบบ O(n) โดยไม่มี lifetime annotation (`D-004`) พารามิเตอร์เริ่มต้นเป็น `let` ส่วนการแก้ไขต้องใช้ `inout` และการโอนค่าใช้ `move`",
        rules_en: &[
            "Call sites must repeat `inout` or `move` to match the callee signature (E0204).",
            "`inout` requires a mutable place (`var`, field of `var`, or `inout` param — immutable `:=` or `*const` is E0205).",
            "Overlapping paths with `inout`/`move` in one call fail E0204, while disjoint fields (`p.x`, `p.y`) are allowed.",
            "Using a variable after `move`, from a `MaybeMoved` branch, or moved inside a `for` loop without re-init fails E0208.",
            "Returning `&local` / `&inout` or storing `&inout` in a struct field fails E0209.",
        ],
        rules_th: &[
            "จุดเรียกฟังก์ชันต้องระบุ `inout` หรือ `move` ให้ตรงกับหัวฟังก์ชัน (`E0204`)",
            "`inout` ต้องส่งตำแหน่งที่แก้ไขได้ (`var`, ฟิลด์ของ `var`, หรือ `inout` param — `:=`/`*const` คืน `E0205`)",
            "ห้ามส่ง path ที่ซ้อนทับกันเมื่อมี `inout`/`move` (`E0204`) แต่ส่งฟิลด์แยกกัน (`p.x`, `p.y`) ได้",
            "ห้ามใช้ตัวแปรหลัง `move`, หลังแขนง `MaybeMoved`, หรือ `move` นอกลูปใน `for` โดยไม่กำหนดค่าใหม่ (`E0208`)",
            "ห้าม `return &local` / `&inout` และห้ามเก็บ `&inout` ในฟิลด์ `struct` (`E0209`)",
        ],
        example: r#"package main

type Point struct {
    x i64
    y i64
}

func swap(inout a i64, inout b i64) {
    tmp := a
    a = b
    b = tmp
}

func consume(move p Point) i64 {
    return p.x + p.y
}

func main() i32 {
    var p = Point { x: 2, y: 5 }
    swap(inout p.x, inout p.y)
    sum := consume(move p)
    if sum == 7 {
        return 0
    }
    return 1
}
"#,
    },
    GuideTopic {
        topic: "arena",
        title_en: "Lexical `@arena`, `zero_on_free` & Secret Redaction",
        title_th: "`@arena`, `zero_on_free` และการกันข้อมูลลับรั่ว (`INH-002`)",
        summary_en: "Use `@arena(size)` or `@arena(size, zero_on_free)` for zero hidden allocation. Cleanup runs strictly LIFO (`defer` -> `SlotMapFree` -> `@arena` exit/wipe).",
        summary_th: "ใช้ `@arena(size)` หรือ `@arena(size, zero_on_free)` เพื่อหลีกเลี่ยง hidden allocation โดย cleanup รันแบบ LIFO เสมอ (`defer` -> `SlotMapFree` -> `@arena` exit/wipe)",
        rules_en: &[
            "`arena_alloc(len)` requires contextual `[]T` and `arena_str(s)` copies `str` into the active `@arena`.",
            "`text.from_utf8(buf, start, end)` copies checked bytes of a `[]u8` into the active `@arena` and returns `Result[str, str]`.",
            "Values allocated in `@arena` cannot be returned or assigned to outer scopes (E0209); Copy scalars like `.len` or `buf[0]` may escape.",
            "`zero_on_free` performs a volatile zero-wipe of the used slab on exit, return, `?`, and panic cleanup.",
            "`dbg(...)` on any value derived from `@arena(..., zero_on_free)` is rejected at compile time with E0221 (`INH-002`).",
            "Pass `--trace-arena` to `vex run`/`vex test` (or `VEX_TRACE_ARENA=1` for AOT binaries) for metadata-only JSON lines.",
        ],
        rules_th: &[
            "`arena_alloc(len)` ต้องมีชนิดบริบท `[]T` และ `arena_str(s)` คัดลอก `str` ลง `@arena` ที่ครอบอยู่",
            "`text.from_utf8(buf, start, end)` ตรวจ UTF-8 แล้วคัดลอกช่วงไบต์จาก `[]u8` ลง `@arena` ที่ครอบอยู่ คืน `Result[str, str]`",
            "ค่าที่จองใน `@arena` ห้ามหลุดออกนอกบล็อก (`E0209`) แต่คืนค่า Copy scalar เช่น `.len` หรือ `buf[0]` ได้",
            "`zero_on_free` ล้างหน่วยความจำด้วย volatile zero-wipe เมื่อจบ scope, `return`, `?` และตอนเกิด panic",
            "ห้ามเรียก `dbg(...)` กับข้อมูลจาก `@arena(..., zero_on_free)` (`E0221`, `INH-002`)",
            "ใช้ `--trace-arena` บน `vex run`/`vex test` (หรือ `VEX_TRACE_ARENA=1` บนไบนารี AOT) เพื่อดู metadata JSON บน `stderr`",
        ],
        example: r#"package main

func measure() usize {
    @arena(4KB, zero_on_free) {
        var buf []i64 = arena_alloc(4)
        buf[0] = 40
        secret := arena_str("token")
        return usize(buf[0]) + secret.len
    }
}

func main() i32 {
    if measure() == 45 {
        return 0
    }
    return 1
}
"#,
    },
    GuideTopic {
        topic: "errors",
        title_en: "`Result[T, E]`, `?` Propagation, `defer` & Error Return Trace",
        title_th: "`Result[T, E]`, `?`, `defer` และ Error Return Trace",
        summary_en: "Vex handles recoverable errors explicitly via built-in `Result[T, E]` and postfix `?`. Every `Err` records up to 16 `(file, line, col)` frames in a zero-alloc ring buffer without logging payloads (`INH-002`).",
        summary_th: "Vex จัดการข้อผิดพลาดด้วย `Result[T, E]` และ postfix `?` โดยบันทึก trace สูงสุด 16 เฟรมแบบ zero-alloc เก็บเฉพาะ `(file, line, col)` ไม่เก็บ payload (`INH-002`)",
        rules_en: &[
            "`Ok(...)` and `Err(...)` require a known `Result[T, E]` context (E0202); `E` cannot be `void`.",
            "Postfix `?` requires exact error type equality `E` with the enclosing function return type (no implicit conversion).",
            "`defer { ... }` and `defer expr` run LIFO on normal exit, `return`, `?`, `break`, and `continue`.",
            "`return`, `?`, `break`, and `continue` may not escape a `defer` block (E0213).",
            "`func main()` may return `void`, `i32`, or `Result[void|i32, E]`.",
            "Read a `Result` or `enum` with `match v { Ok(n) { ... } Err(msg) { ... } }`: bare variant names, `_` skips a field, `else` takes the rest; every case must be handled (E0215). `match` is a statement, not a value.",
        ],
        rules_th: &[
            "`Ok(...)` และ `Err(...)` ต้องมีบริบทชนิด `Result[T, E]` ชัดเจน (`E0202`) และ `E` ห้ามเป็น `void`",
            "postfix `?` บังคับชนิดข้อผิดพลาด `E` ตรงกับฟังก์ชันที่ครอบอยู่เป๊ะ (ไม่มี implicit conversion)",
            "`defer { ... }` และ `defer expr` รันแบบ LIFO ทุกเส้นทางออก (`return`, `?`, `break`, `continue`)",
            "ห้ามใช้ `return`, `?`, `break`, `continue` ข้ามออกจาก `defer` (`E0213`)",
            "`func main()` คืน `void`, `i32` หรือ `Result[void|i32, E]` ได้",
            "อ่านค่าใน `Result` หรือ `enum` ด้วย `match v { Ok(n) { ... } Err(msg) { ... } }`: เขียนเฉพาะชื่อ variant, `_` ข้าม field, `else` รับที่เหลือ และต้องครบทุกกรณี (`E0215`) โดย `match` เป็นคำสั่ง ไม่ใช่ค่า",
        ],
        example: r#"package main

func leaf(ok bool) Result[i64, str] {
    if ok {
        return Ok(42)
    }
    return Err("failed")
}

func main() Result[i32, str] {
    defer { _ = 0 }
    v := leaf(true)?
    if v != 42 {
        return Err("bad value")
    }
    match leaf(false) {
        Ok(_) { return Err("expected a failure") }
        Err(msg) {
            if msg != "failed" {
                return Err(msg)
            }
        }
    }
    return Ok(0)
}
"#,
    },
    GuideTopic {
        topic: "slotmap",
        title_en: "Built-in `SlotMap[T]` & Generational `Handle[T]`",
        title_th: "`SlotMap[T]` และ Generational `Handle[T]`",
        summary_en: "`SlotMap[T]` provides safe slot reuse without raw pointers via generational `Handle[T]` (`index: u32`, `generation: u32`). Stale handles report `E0911` with `created_at`/`removed_at` origin in dev builds and `Err(\"stale handle\")` in `--release`.",
        summary_th: "`SlotMap[T]` ใช้ `Handle[T]` แบบ generational (`index: u32`, `generation: u32`) แทน raw pointer หากใช้ stale handle โหมด dev จะแจ้ง `E0911` พร้อม `created_at`/`removed_at` โดยไม่พิมพ์ payload (`INH-002`) และ `--release` คืน `Err(\"stale handle\")`",
        rules_en: &[
            "Initialize with contextual typing: `var m SlotMap[T] = slotmap_new(cap)`.",
            "`m.Insert(val)` and `m.Remove(h)` require a mutable `SlotMap` (`var` or `inout`, else E0205).",
            "`m.Get(h)` returns `Result[T, str]`; `m.Len()` returns `usize`; `h.index` and `h.generation` are `u32`.",
            "`SlotMap[T]` is owned and automatically freed/zero-wiped at scope exit (after `defer`, before `@arena`).",
            "Inside `@arena(..., zero_on_free)`, `SlotMap` data is volatile-wiped on remove/free and `dbg(val)` from `Get` is E0221.",
        ],
        rules_th: &[
            "สร้างด้วย contextual typing: `var m SlotMap[T] = slotmap_new(cap)`",
            "`m.Insert(val)` และ `m.Remove(h)` ต้องเรียกบน `SlotMap` ที่แก้ไขได้ (`var`/`inout`, ไม่งั้น `E0205`)",
            "`m.Get(h)` คืน `Result[T, str]`, `m.Len()` คืน `usize`, ส่วน `h.index`/`h.generation` เป็น `u32`",
            "`SlotMap[T]` จะถูก free/zero-wipe อัตโนมัติตอนออก scope (หลัง `defer` และก่อน `@arena`)",
            "หากสร้างใน `@arena(..., zero_on_free)` จะล้างด้วย volatile write ตอนลบ/คืน และห้าม `dbg(val)` (`E0221`)",
        ],
        example: r#"package main

func main() Result[i32, str] {
    var m SlotMap[i64] = slotmap_new(4)
    h := m.Insert(42)
    v := m.Get(h)?
    _ = h.index
    _ = h.generation
    if v != 42 || !m.Remove(h) || m.Len() != 0 {
        return Err("slotmap mismatch")
    }
    return Ok(0)
}
"#,
    },
    GuideTopic {
        topic: "testing",
        title_en: "`vex test`, Positive Evidence (`E0920`), `unsafe` & `dbg`",
        title_th: "`vex test`, Positive Evidence (`E0920`), `unsafe` และ `dbg`",
        summary_en: "Tests live in `*_test.vex` files with `func Test<Name>(inout t testing.T)` (optionally returning `Result[void, E]`). `vex test` runs with `retries = 0` and fails closed with `E0920` if zero tests ran (`D-003` / `INH-001`).",
        summary_th: "ไฟล์เทสต์ใช้ชื่อลงท้าย `*_test.vex` และฟังก์ชัน `func Test<Name>(inout t testing.T)` (หรือคืน `Result[void, E]`) รันด้วย `retries = 0` และคืน `E0920` เสมอหากรันได้ 0 เทสต์ (`D-003` / `INH-001`)",
        rules_en: &[
            "Use `t.Assert(cond, msg)` and `t.Fail(msg)` on `inout t testing.T`.",
            "Filter with `-f <substring>`; emit stable JSON with `--format=json` (`ok`, `tests_discovered`, `tests_ran`, `passed`, `failed`, `skipped`, `cases`, `diagnostics`).",
            "`vex build` refuses `*_test.vex` files (exit 64, E0001).",
            "Wrap raw pointer dereferences and `extern \"C\"` calls in `unsafe { ... }` (E0210).",
            "`dbg(expr)` is dev-only and rejected in `--release` (E0220); use `vex explain <code>` for error help.",
        ],
        rules_th: &[
            "ใช้ `t.Assert(cond, msg)` และ `t.Fail(msg)` บน `inout t testing.T`",
            "กรองด้วย `-f <substring>` และใช้ `--format=json` เพื่อรับผลลัพธ์ schema คงที่ (`ok`, `tests_discovered`, `tests_ran`, `passed`, `failed`, `skipped`, `cases`, `diagnostics`)",
            "`vex build` ปฏิเสธไฟล์ `*_test.vex` (exit 64, `E0001`)",
            "ต้องครอบการ dereference raw pointer และการเรียก `extern \"C\"` ด้วย `unsafe { ... }` (`E0210`)",
            "`dbg(expr)` ใช้ได้เฉพาะ dev และถูกบล็อกใน `--release` (`E0220`) ส่วน `vex explain <code>` ใช้อธิบายรหัส error",
        ],
        example: r#"package billing_test

func Testคำนวณ(inout t testing.T) {
    sum := 20 + 22
    t.Assert(sum == 42, "expected 42")
}

func TestWithResult(inout t testing.T) Result[void, str] {
    @arena(1KB) {
        var xs []i64 = arena_alloc(2)
        xs[0] = 7
        t.Assert(xs[0] == 7, "expected 7")
        return Ok()
    }
}
"#,
    },
];

/// คืนรายชื่อหัวข้อคู่มือทั้งหมดที่มีใน `vex guide`
#[must_use]
pub fn known_guide_topics() -> &'static [&'static str] {
    KNOWN_TOPICS
}

/// ค้นหาหัวข้อคู่มือจากชื่อ (ไม่สนตัวพิมพ์เล็ก/ใหญ่และตัดช่องว่างหัวท้าย)
#[must_use]
pub fn lookup_guide_topic(topic: &str) -> Option<GuideTopic> {
    let normalized = topic.trim().to_ascii_lowercase();
    TOPICS
        .iter()
        .find(|entry| entry.topic == normalized)
        .copied()
}

/// แสดงสารบัญหัวข้อ `vex guide` แบบข้อความธรรมดา
#[must_use]
pub fn render_guide_index_text(lang: Lang) -> String {
    let header = match lang {
        Lang::En => "Vex Language Guide — Topics (run `vex guide <topic>`):",
        Lang::Th => "คู่มือภาษา Vex — หัวข้อทั้งหมด (รัน `vex guide <หัวข้อ>`):",
    };
    let mut lines = vec![header.to_string()];
    for entry in TOPICS {
        let title = match lang {
            Lang::En => entry.title_en,
            Lang::Th => entry.title_th,
        };
        lines.push(format!("  {:<10} {}", entry.topic, title));
    }
    lines.join("\n")
}

/// แสดงสารบัญหัวข้อ `vex guide` แบบ JSON สำหรับ AI Agent
#[must_use]
pub fn render_guide_index_json(lang: Lang) -> String {
    let items = TOPICS
        .iter()
        .map(|entry| {
            let (title, summary) = match lang {
                Lang::En => (entry.title_en, entry.summary_en),
                Lang::Th => (entry.title_th, entry.summary_th),
            };
            format!(
                "{{\"topic\":\"{}\",\"title\":\"{}\",\"summary\":\"{}\"}}",
                escape_json_str(entry.topic),
                escape_json_str(title),
                escape_json_str(summary),
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"ok\":true,\"command\":\"guide\",\"topics\":[{items}]}}")
}
