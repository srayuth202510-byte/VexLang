//! คู่มือภาษาในตัวสำหรับ `vex guide [topic]` (`D-015` #1)
//!
//! เก็บเนื้อหากติกาภาษา Vex ที่ใช้งานได้จริง (ทั้ง EN/TH และ text/JSON)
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
    "modules",
    "std",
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
            "Only `for` loops exist: `for {}`, `for cond {}`, and `for init; cond; post {}`. A loop with no condition and no `break` of its own needs no `return` after it if it contains a `return` or `?`.",
            "Size literals support IEC units (`B`, `KB`, `MB`, `GB`), defaulting to `usize`.",
            "Print with `use std/io`: `io.println(\"n = \", n)` takes one or more `str`, number or `bool` values and adds no spaces between them.",
        ],
        rules_th: &[
            "ทุกไฟล์ต้องขึ้นต้นด้วย `package <ชื่อ>` และใช้ `pub` เพื่อส่งออกฟังก์ชัน/struct/ฟิลด์",
            "ใช้ `x := expr` สำหรับ immutable และ `var x [T] = expr` สำหรับ mutable (ห้ามไม่กำหนดค่าเริ่มต้น `E0206`)",
            "ไฟล์ซอร์สต้องเป็น UTF-8 ที่ถูกต้อง (`E0101`) และชื่อที่ NFC/NFD เท่ากันจะชนเป็น `E0201`",
            "มีเฉพาะลูป `for` 3 แบบ: `for {}`, `for cond {}`, และ `for init; cond; post {}` ลูปที่ไม่มีเงื่อนไขและไม่มี `break` ของตัวเอง แต่มี `return` หรือ `?` ข้างใน ไม่ต้องมี `return` ต่อท้าย",
            "รองรับหน่วยขนาด IEC (`B`, `KB`, `MB`, `GB`) โดยมีชนิดเริ่มต้นเป็น `usize`",
            "พิมพ์ด้วย `use std/io`: `io.println(\"n = \", n)` รับ `str`, ตัวเลข หรือ `bool` ตั้งแต่ 1 ค่า และไม่เติมช่องว่างระหว่างค่า",
        ],
        example: r#"package main

pub type ผู้ใช้ struct {
    pub ชื่อ str
    คะแนน u64
}

pub func main() i32 {
    var u = ผู้ใช้ { ชื่อ: "สมชาย", คะแนน: 10 }
    buf_cap := 64KB
    for var i u64 = 0; i < 3; i += 1 {
        u.คะแนน += i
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
        title_en: "Types, Generics, `enum` & Checked Arithmetic",
        title_th: "ชนิดข้อมูล, generics, `enum` และคำนวณแบบตรวจ overflow",
        summary_en: "Vex forbids implicit numeric conversions (`D-006`) and traps integer overflow/div-by-zero in dev builds (`E0910`). Structs, enums and functions can take type parameters (`D-018`).",
        summary_th: "Vex ห้าม implicit numeric conversion (`D-006`) และตรวจ overflow/หารศูนย์ใน dev build (`E0910`) ส่วน struct, enum และฟังก์ชันรับ type parameter ได้ (`D-018`)",
        rules_en: &[
            "Primitives: `i8..i64`, `isize`, `u8..u64`, `usize`, `f32`, `f64`, `bool`, `str`, `void`, `*const T`, `*mut T`.",
            "Always cast explicitly with `T(expr)` when mixing numeric widths or signedness (E0202).",
            "`+`, `-`, `*` check overflow in dev builds; use `+%`, `-%`, `*%` for intentional wrapping.",
            "`~x` flips every bit of an integer and keeps its type, as in `flags & ~mask`; `bool` uses `!`. Without context `~0` is `-1` of type `i64`. `==` compares numbers, `bool`, `str`, pointers and handles; compare a struct by its fields and an enum with `match` (E0202).",
            "`x += y` means `x = x + y` and works with every arithmetic and bit operator (`-=`, `<<=`, `+%=`); the place is evaluated once. There is no `i++`.",
            "`'a'` is one ASCII byte of type `u8`, so `s[i] == '-'` works. Integers may be `0xFF`, `0o755` or `0b101`; a leading zero such as `0755` is E0104.",
            "Built-in parameterized types: `Result[T, E]`, `[]T`, `SlotMap[T]`, `Handle[T]`, `Vec[T]`, `Map[K, V]`.",
            "Generics: declare `type Box[T] struct`, `type Maybe[T] enum` and `func id[T](x T) T`. Function type arguments are inferred from the call arguments, never written (`id(1)`, not `id[i64](1)`); if they cannot be inferred it is E0212. Generic struct literals name them: `Box[i64] { val: 1 }`.",
            "Enums: `type Shape enum { Unit; Circle(i64) }`, build with `Shape.Circle(7)`, read with `match` (see `errors`) or the `u32` field `.tag`.",
        ],
        rules_th: &[
            "ชนิดพื้นฐาน: `i8..i64`, `isize`, `u8..u64`, `usize`, `f32`, `f64`, `bool`, `str`, `void`, `*const T`, `*mut T`",
            "ต้องแปลงชนิดตัวเลขอย่างชัดเจนด้วย `T(expr)` เสมอ (`E0202`)",
            "`+`, `-`, `*` ตรวจ overflow ใน dev build; ใช้ `+%`, `-%`, `*%` เมื่อต้องการ wrap-around",
            "`~x` กลับทุกบิตของจำนวนเต็มและคงชนิดเดิม เช่น `flags & ~mask`; `bool` ใช้ `!` ส่วน `~0` ที่ไม่มีบริบทคือ `-1` ชนิด `i64`; `==` ใช้กับตัวเลข `bool` `str` pointer และ handle ส่วน struct ให้เทียบทีละฟิลด์ และ enum ใช้ `match` (E0202)",
            "`x += y` คือ `x = x + y` ใช้กับตัวดำเนินการเลขคณิตและบิตได้ทุกตัว (`-=`, `<<=`, `+%=`) โดยหาตำแหน่งครั้งเดียว ไม่มี `i++`",
            "`'a'` คือ ASCII หนึ่งไบต์ชนิด `u8` จึงเขียน `s[i] == '-'` ได้ ส่วนจำนวนเต็มเขียนเป็น `0xFF`, `0o755` หรือ `0b101` ได้ แต่ขึ้นต้นด้วยศูนย์เฉยๆ เช่น `0755` เป็น `E0104`",
            "ชนิดพารามิเตอร์ built-in: `Result[T, E]`, `[]T`, `SlotMap[T]`, `Handle[T]`, `Vec[T]`, `Map[K, V]`",
            "Generics: ประกาศ `type Box[T] struct`, `type Maybe[T] enum` และ `func id[T](x T) T` ได้ โดยฟังก์ชันอนุมานชนิดจากอาร์กิวเมนต์เสมอ (`id(1)` ไม่ใช่ `id[i64](1)`) ถ้าอนุมานไม่ได้คือ `E0212` ส่วน struct literal ต้องระบุชนิด: `Box[i64] { val: 1 }`",
            "Enum: `type Shape enum { Unit; Circle(i64) }` สร้างด้วย `Shape.Circle(7)` และอ่านด้วย `match` (ดูหัวข้อ `errors`) หรือฟิลด์ `.tag` (`u32`)",
        ],
        example: r#"package main

type Pair[A, B] struct {
    first A
    second B
}

type Maybe[T] enum {
    None
    Some(T)
}

func first_or[T](m Maybe[T], fallback T) T {
    match m {
        Some(v) { return v }
        None { return fallback }
    }
}

func main() i32 {
    p := Pair[u8, i64] { first: 2, second: 40 }
    m := Maybe.Some(i64(p.first) + p.second)
    if first_or(m, 0) == 42 && m.tag == 1 {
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
            "Overlapping paths with `inout`/`move` in one call fail E0204, while disjoint fields (`p.x`, `p.y`) are allowed. The length of a slice or `str` may be read next to it: `f(inout a, a.len)` passes the length before the call. Two parts of one slice are allowed when provably disjoint: `f(inout a[:n], inout a[n:])`, `swap(inout a[i], inout a[i + 1])`, but not `swap(inout a[i], inout a[k])`.",
            "Inside `@scope`, two accesses conflict (E0204) when they may reach the same memory and one writes, even through another name (`b := a`, `rows[0]`) or a function that writes a slice without `inout`. Give each task its own slice, or disjoint ranges of one: `a[:n]` and `a[n:]` with `n` declared by `:=`, or `a[i:i+k]` in `for var i usize = 0; i + k <= full; i += k`. Plain values (numbers, `bool`, `str`, structs of them) are copied at `spawn`, so `spawn f(i)` and then `i += 1` is fine.",
            "`ch.send(move a)` gives the memory of `a` to the receiver: using it through another name is E0204 while `ch` is in scope, and sending memory of a parameter requires `move x`. A value from `recv` belongs to the receiver.",
            "Using a variable after `move`, from a `MaybeMoved` branch, or moved inside a `for` loop without re-init fails E0208.",
            "Storing a `str`, slice or pointer from one parameter in another (`b[0] = s`) requires `inout b` (E0209), also through `*mut T`. Numbers, literals and moves inside `b` do not. Call it with the whole slice or a range: `put(inout words[0:2], s)`.",
            "Returning `&local` / `&inout` or storing `&inout` in a struct field fails E0209.",
            "`Vec`, `Map`, `SlotMap` and values holding them move on `:=`, `=`, `return` and `?` without writing `move`; using the old variable is E0208. They cannot be stored inside another container or be slice elements (`[]Vec[i64]` is E0204): keep all data in one `Vec` and store `{ start, len }` structs.",
        ],
        rules_th: &[
            "จุดเรียกฟังก์ชันต้องระบุ `inout` หรือ `move` ให้ตรงกับหัวฟังก์ชัน (`E0204`)",
            "`inout` ต้องส่งตำแหน่งที่แก้ไขได้ (`var`, ฟิลด์ของ `var`, หรือ `inout` param — `:=`/`*const` คืน `E0205`)",
            "ห้ามส่ง path ที่ซ้อนทับกันเมื่อมี `inout`/`move` (`E0204`) แต่ส่งฟิลด์แยกกัน (`p.x`, `p.y`) ได้ และอ่านความยาวของ slice หรือ `str` คู่กันได้: `f(inout a, a.len)` ส่งความยาวก่อนเรียก ส่งสองส่วนของ slice เดียวกันได้เมื่อพิสูจน์ได้ว่าไม่ทับกัน: `f(inout a[:n], inout a[n:])`, `swap(inout a[i], inout a[i + 1])` แต่ไม่ใช่ `swap(inout a[i], inout a[k])`",
            "ใน `@scope` การเข้าถึงสองครั้งชนกัน (`E0204`) เมื่ออาจถึงหน่วยความจำก้อนเดียวกันและมีฝั่งหนึ่งเขียน แม้ผ่านชื่ออื่น (`b := a`, `rows[0]`) หรือฟังก์ชันที่แก้ slice โดยไม่มี `inout` ให้แต่ละ task ใช้ slice แยกกัน หรือคนละช่วงของก้อนเดียว: `a[:n]` กับ `a[n:]` เมื่อ `n` ประกาศด้วย `:=` หรือ `a[i:i+k]` ใน `for var i usize = 0; i + k <= full; i += k` ค่าล้วน (ตัวเลข, `bool`, `str` และ struct ของสิ่งเหล่านี้) ถูกคัดลอกตอน `spawn` จึงเขียน `spawn f(i)` แล้ว `i += 1` ได้",
            "`ch.send(move a)` ยกข้อมูลของ `a` ให้ผู้รับ ใช้ผ่านชื่ออื่นต่อเป็น `E0204` ตราบที่ `ch` ยังอยู่ และส่งข้อมูลของพารามิเตอร์ต้องประกาศ `move x` ส่วนค่าจาก `recv` เป็นของผู้รับ",
            "ห้ามใช้ตัวแปรหลัง `move`, หลังแขนง `MaybeMoved`, หรือ `move` นอกลูปใน `for` โดยไม่กำหนดค่าใหม่ (`E0208`)",
            "เก็บ `str`, slice หรือ pointer จากพารามิเตอร์หนึ่งลงในอีกตัว (`b[0] = s`) ต้องประกาศ `inout b` (`E0209`) รวมถึงเก็บผ่าน `*mut T` ส่วนตัวเลข ข้อความคงที่ และการย้ายภายใน `b` ไม่ต้อง เรียกด้วยทั้งตัวหรือช่วงก็ได้: `put(inout words[0:2], s)`",
            "ห้าม `return &local` / `&inout` และห้ามเก็บ `&inout` ในฟิลด์ `struct` (`E0209`)",
            "`Vec`, `Map`, `SlotMap` และค่าที่ถือชนิดเหล่านี้ถูกย้ายเมื่อใช้ `:=`, `=`, `return` และ `?` โดยไม่ต้องเขียน `move` ใช้ตัวแปรเดิมต่อคือ `E0208` เก็บซ้อนใน container อื่นหรือเป็นสมาชิกของ slice ไม่ได้ (`[]Vec[i64]` เป็น `E0204`) ให้รวมข้อมูลไว้ใน `Vec` ตัวเดียวแล้วเก็บ struct `{ start, len }`",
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
            "`arena_alloc(len)` requires contextual `[]T` and `arena_str(a, b, ...)` joins `str`, numbers and `bool` into one `str` in the active `@arena`. `buf[a:b]` shares memory with `buf`.",
            "`text.from_utf8(buf, start, end)` copies checked bytes of a `[]u8` into the active `@arena` and returns `Result[str, str]`.",
            "Values allocated in `@arena` cannot be returned, forwarded as an error with `?`, or assigned to outer scopes (E0209); Copy scalars like `.len` or `buf[0]` may escape.",
            "`zero_on_free` performs a volatile zero-wipe of the used slab on exit, return, `?`, and panic cleanup.",
            "`dbg(...)` on any value derived from `@arena(..., zero_on_free)` is rejected at compile time with E0221 (`INH-002`).",
            "Pass `--trace-arena` to `vex run`/`vex test` (or `VEX_TRACE_ARENA=1` for AOT binaries) for metadata-only JSON lines.",
        ],
        rules_th: &[
            "`arena_alloc(len)` ต้องมีชนิดบริบท `[]T` และ `arena_str(a, b, ...)` ต่อ `str`, ตัวเลข และ `bool` เป็น `str` เดียวใน `@arena` ที่ครอบอยู่ ส่วน `buf[a:b]` ใช้หน่วยความจำร่วมกับ `buf`",
            "`text.from_utf8(buf, start, end)` ตรวจ UTF-8 แล้วคัดลอกช่วงไบต์จาก `[]u8` ลง `@arena` ที่ครอบอยู่ คืน `Result[str, str]`",
            "ค่าที่จองใน `@arena` ห้ามหลุดออกนอกบล็อก รวมถึงส่ง error ออกด้วย `?` (`E0209`) แต่คืนค่า Copy scalar เช่น `.len` หรือ `buf[0]` ได้",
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
            "Contracts go between the return type and `{`: `requires d > 0`, `ensures ...`. They see only parameters, panic with E0214 in dev builds, and are not checked in `--release`.",
            "Read a `Result` or `enum` with `match v { Ok(n) { ... } Err(msg) { ... } }`: bare variant names, `_` skips a field, `else` takes the rest; every case must be handled (E0215). `match` is a statement, not a value.",
        ],
        rules_th: &[
            "`Ok(...)` และ `Err(...)` ต้องมีบริบทชนิด `Result[T, E]` ชัดเจน (`E0202`) และ `E` ห้ามเป็น `void`",
            "postfix `?` บังคับชนิดข้อผิดพลาด `E` ตรงกับฟังก์ชันที่ครอบอยู่เป๊ะ (ไม่มี implicit conversion)",
            "`defer { ... }` และ `defer expr` รันแบบ LIFO ทุกเส้นทางออก (`return`, `?`, `break`, `continue`)",
            "ห้ามใช้ `return`, `?`, `break`, `continue` ข้ามออกจาก `defer` (`E0213`)",
            "`func main()` คืน `void`, `i32` หรือ `Result[void|i32, E]` ได้",
            "สัญญาของฟังก์ชันเขียนระหว่างชนิดคืนค่ากับ `{`: `requires d > 0`, `ensures ...` เห็นเฉพาะพารามิเตอร์ ผิดสัญญาจะ panic ด้วย `E0214` ใน dev build และไม่ถูกตรวจใน `--release`",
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
            "Initialize with contextual typing: `var m SlotMap[T] = slotmap_new(cap)`, or `slotmap_new(cap, zero_on_free)` for secrets.",
            "`m.Insert(val)` and `m.Remove(h)` require a mutable `SlotMap` (`var` or `inout`, else E0205).",
            "`m.Get(h)` returns `Result[T, str]`; `m.Len()` returns `usize`; `h.index` and `h.generation` are `u32`.",
            "`SlotMap[T]` is owned and automatically freed/zero-wiped at scope exit (after `defer`, before `@arena`).",
            "Inside `@arena(..., zero_on_free)`, `SlotMap` data is volatile-wiped on remove/free and `dbg(val)` from `Get` is E0221.",
        ],
        rules_th: &[
            "สร้างด้วย contextual typing: `var m SlotMap[T] = slotmap_new(cap)` หรือ `slotmap_new(cap, zero_on_free)` สำหรับข้อมูลลับ",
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
        topic: "modules",
        title_en: "Modules, `vex.toml`, Capabilities & Project Tools",
        title_th: "โมดูล, `vex.toml`, capabilities และเครื่องมือโปรเจกต์",
        summary_en: "Import a module with `use path` (`D-027`). A `vex.toml` turns a folder into a project with a lock file and explicit capabilities (`D-019`).",
        summary_th: "นำเข้าโมดูลด้วย `use path` (`D-027`) และเมื่อมี `vex.toml` โฟลเดอร์จะเป็นโปรเจกต์ที่มี lock file และต้องขอ capabilities ชัดเจน (`D-019`)",
        rules_en: &[
            "`use calc` loads `calc.vex` next to the importing file; `use lib/math` loads `lib/math.vex`. One module per line, after `package`, without quotes or `.vex` (E0151).",
            "Only `pub` names are visible, through the last part of the path: `calc.add(1, 2)`. Import cycles are E0230.",
            "`vex.toml` needs `name` and `version`; optional: `edition`, `capabilities`, `dependencies`. Unknown keys are E0240.",
            "In a project, `unsafe`, `extern \"C\"`, `std/os`, `std/net`, `std/clock`, `std/fs` and `std/process` need `capabilities = [\"unsafe\", \"ffi\", \"os\", \"net\", \"clock\", \"fs\", \"process\"]`; list only what you use (E0242). A single file without `vex.toml` is not restricted except `std/process`, which needs `--allow-process`.",
            "`vex.lock` is written for you; `--locked` requires an exact match instead (E0241).",
            "`vex fmt` formats (`-w` writes, `--check` exits 1 on a difference); `vex inspect <file> --json` lists signatures, layouts and unsafe blocks; `vex graph <file> --json` lists imports and calls.",
        ],
        rules_th: &[
            "`use calc` โหลด `calc.vex` ที่อยู่ข้างไฟล์ที่เรียก และ `use lib/math` โหลด `lib/math.vex` เขียนบรรทัดละโมดูล หลัง `package` ไม่มีเครื่องหมายคำพูดหรือ `.vex` (`E0151`)",
            "เห็นเฉพาะชื่อที่เป็น `pub` และเรียกผ่านชื่อท้ายของ path เช่น `calc.add(1, 2)`; โมดูลที่ import วนกันคือ `E0230`",
            "`vex.toml` ต้องมี `name` และ `version` ส่วน `edition`, `capabilities`, `dependencies` ใส่หรือไม่ก็ได้ คีย์ที่ไม่รู้จักคือ `E0240`",
            "ในโปรเจกต์ การใช้ `unsafe`, `extern \"C\"`, `std/os`, `std/net`, `std/clock`, `std/fs` และ `std/process` ต้องมี `capabilities = [\"unsafe\", \"ffi\", \"os\", \"net\", \"clock\", \"fs\", \"process\"]` โดยใส่เฉพาะที่ใช้ (`E0242`) ส่วนไฟล์เดี่ยวที่ไม่มี `vex.toml` ไม่ถูกจำกัด ยกเว้น `std/process` ที่ต้องระบุ `--allow-process`",
            "`vex.lock` ถูกเขียนให้อัตโนมัติ; `--locked` บังคับให้ตรงกับไฟล์เดิมแทน (`E0241`)",
            "`vex fmt` จัดรูปแบบ (`-w` เขียนทับ, `--check` คืน 1 เมื่อไม่ตรง); `vex inspect <file> --json` แสดง signature, layout และ unsafe; `vex graph <file> --json` แสดงการ import และการเรียก",
        ],
        example: r#"package main

use std/io
use std/text

func main() i32 {
    name := "กำ"
    io.println(name, " has ", text.utf8_grapheme_count(name), " grapheme")
    return 0
}
"#,
    },
    GuideTopic {
        topic: "std",
        title_en: "Standard Library: Printing, Text, Sorting, `Vec`/`Map`, Files, OS & Clock",
        title_th: "ไลบรารีมาตรฐาน: การพิมพ์, ข้อความ, การเรียง, `Vec`/`Map`, ไฟล์, OS และนาฬิกา",
        summary_en: "Every standard module needs its own `use std/...` line, except `testing.T` (`D-022`). Calls that can fail return `Result[T, str]`.",
        summary_th: "โมดูลมาตรฐานทุกตัวต้องมีบรรทัด `use std/...` ของตัวเอง ยกเว้น `testing.T` (`D-022`) และการเรียกที่ล้มเหลวได้จะคืน `Result[T, str]`",
        rules_en: &[
            "`std/io`: `print`, `println`, `eprint` take one or more `str`, number or `bool` values and add no spaces. Floats print the shortest text that reads back exactly: `1.0`, `0.1`, `1e+16`. `read_line()` returns `Result[str, str]`.",
            "`std/text`: `utf8_byte_len`, `utf8_codepoint_count`, `utf8_grapheme_count`, `grapheme_next(s, i)`, `nfc`, `is_valid_utf8`, and `from_utf8(buf, start, end)` for `[]u8` or `Vec[u8]` (inside `@arena`).",
            "`std/slices`: `sort(inout a)` (in place, smallest first, not stable), `binary_search(a, x)` (first match in a sorted slice), `min(a)`, `max(a)`, `contains(a, x)`, `reverse(inout a)`. `sort`, `binary_search`, `min` and `max` need numbers: sorting `str` or structs is E0202. One NaN can leave a whole float slice unsorted, without an error: remove NaN (`x != x`) first. `binary_search`, `min` and `max` return a `Result`.",
            "`std/math`: `min(a, b)`, `max(a, b)`, `clamp(x, lo, hi)` and `abs(x)` for any one number type; `gcd(a, b)` and `isqrt(n)` on `u64`; `pow(base, exp)` on `i64` with a `u32` exponent returns a `Result`; `sqrt`, `floor`, `ceil`, `trunc`, `round` (halves away from zero), `is_nan`, `is_inf` and `pi()` on `f64`. `abs` needs a signed type. `sin`, `cos` (radians), `exp` and `log` (natural) on `f64` give the same digits on every machine.",
            "`std/strings`: `find(s, part)` (byte offset in a `Result`), `contains(s, part)`, `starts_with(s, part)`, `ends_with(s, part)`, `trim(s)`, `split(s, sep, inout out)` (appends the pieces to a `Vec[str]` and returns how many), `parse_i64(s)` (rejects spaces, so `trim` first). Nothing is copied. Use these before writing your own.",
            "`std/collections`: `var v Vec[T] = collections.vec_new(cap)` with `push`, `pop`, `get`, `len`; `var m Map[K, V] = collections.map_new(cap)` with `insert`, `get`, `len`. `get` and `pop` (last element) return `Result[T, str]`.",
            "Build long text with `v.append_str(a, b, ...)` on a `Vec[u8]`: it takes the same values as `arena_str` and grows by itself. In a loop, `s = arena_str(s, x)` copies everything again each round and fills the arena. `append_str(65)` adds the text `65`; `push(65)` adds one byte, `A`. Then pass `v` to `fs.write_file(path, v)` or `text.from_utf8(v, 0, v.len())`.",
            "`std/os`: `args()`, `getenv(name)`, `exit(code)`. `args()[0]` is the program; pass the rest with `vex run app.vex -- a b`. `std/clock`: `now_ms()`. `std/net`: `tcp_connect(addr)` always fails for now.",
            "`std/fs`: `read_file(path, inout buf)` fills a `[]u8` with the whole file and returns how many bytes it read; `Err(\"file too large\")` when the file does not fit, so `buf` sets the limit. `read_to_vec(path, inout out, max_bytes)` appends the whole file to a growing `Vec[u8]` and checks `max_bytes` against new bytes only, restoring `out.len()` on any `Err` (`D-061`); keep secrets in `read_file` with `@arena(..., zero_on_free)` because `Vec` does not wipe its buffer. `write_file(path, data)` takes `str`, `[]u8` or `Vec[u8]` and replaces the file; it is not atomic, so a failed write can leave part of it. `exists(path)` returns `Result[bool, str]`. `append_file(path, data)` adds to the end and creates the file if needed. `read_dir(path, inout names)` appends the sorted names (no path, no `.` or `..`) to a `Vec[str]` and returns how many; the names live in the innermost `@arena`, so declare `names` in that block. `is_dir(path)`, `create_dir(path)` (one level), `remove_file(path)` and `remove_dir(path)` (empty directories only) return `Result[bool, str]`; `Ok(false)` from the last three means there was nothing to do. `rename(from, to)` returns `Result[void, str]` and replaces a file at `to`; write a new file and rename it over the old one to avoid a partial file. A project needs the capability `fs`, but no `unsafe`.",
            "`std/process`: `run(args)`, `run_in(dir, args)`, `capture(args, inout out, inout err, max_bytes)` and `capture_in(dir, args, inout out, inout err, max_bytes)` run a program without a shell (`args` is `[]str` or `Vec[str]`) and return `Result[i32, str]` (`0..=255`, or `128 + signal`). `capture*` reads stdout and stderr together, connects stdin to `/dev/null`, kills the child and restores both `Vec[u8]` lengths if new bytes exceed `max_bytes` (`Err(\"output too large\")`). Secrets from `@arena(..., zero_on_free)` are forbidden (`E0221`). Needs capability `process` in a project or `--allow-process` for a single file (`D-060`).",
            "`std/fmt`: format numbers with no capability needed (`D-062`). Appending to `inout out Vec[u8]`: `fixed(inout out, x, decimals)`, `int(inout out, n, width)`, `uint(inout out, n, width)`, `hex(inout out, n, width)`. Returning `str` in the innermost `@arena`: `fixed_str(x, decimals)`, `int_str(n, width)`, `uint_str(n, width)`, `hex_str(n, width)`. `fixed*` uses round half to even (`2.5` -> `2`, `3.5` -> `4`, `NaN`/`inf`/`-inf`/`-0.00`). `int*` counts `-` in `width`; `hex*` is lowercase.",
            "`str` has `.len` (bytes), `s[i]` (`u8`) and `s[a:b]` (byte offsets, no copy; a range that is out of bounds or splits a character is E0910). There is no `+`: join or convert values with `arena_str(\"n = \", n)` inside `@arena`.",
        ],
        rules_th: &[
            "`std/io`: `print`, `println`, `eprint` รับ `str`, ตัวเลข หรือ `bool` ตั้งแต่ 1 ค่า และไม่เติมช่องว่าง ทศนิยมพิมพ์สั้นที่สุดที่อ่านกลับได้ค่าเดิม: `1.0`, `0.1`, `1e+16` ส่วน `read_line()` คืน `Result[str, str]`",
            "`std/text`: `utf8_byte_len`, `utf8_codepoint_count`, `utf8_grapheme_count`, `grapheme_next(s, i)`, `nfc`, `is_valid_utf8` และ `from_utf8(buf, start, end)` สำหรับ `[]u8` หรือ `Vec[u8]` (ใน `@arena`)",
            "`std/slices`: `sort(inout a)` (เรียงน้อยไปมากในที่เดิม ไม่รักษาลำดับของค่าที่เท่ากัน), `binary_search(a, x)` (ตัวแรกที่ตรงใน slice ที่เรียงแล้ว), `min(a)`, `max(a)`, `contains(a, x)`, `reverse(inout a)` โดย `sort`, `binary_search`, `min`, `max` ใช้ได้กับตัวเลขเท่านั้น การเรียง `str` หรือ struct เป็น E0202 ส่วน NaN แม้ตัวเดียวอาจทำให้ทศนิยมทั้ง slice ไม่ถูกเรียงโดยไม่มี error ให้เอา NaN (`x != x`) ออกก่อน และ `binary_search`, `min`, `max` คืน `Result`",
            "`std/math`: `min(a, b)`, `max(a, b)`, `clamp(x, lo, hi)` และ `abs(x)` ใช้กับตัวเลขชนิดเดียวกันชนิดใดก็ได้; `gcd(a, b)` และ `isqrt(n)` ใช้ `u64`; `pow(base, exp)` ใช้ฐาน `i64` กับเลขชี้กำลัง `u32` และคืน `Result`; `sqrt`, `floor`, `ceil`, `trunc`, `round` (ครึ่งพอดีปัดออกจากศูนย์), `is_nan`, `is_inf` และ `pi()` ใช้ `f64` โดย `abs` ต้องเป็นชนิดที่มีเครื่องหมาย และ `sin`, `cos` (เรเดียน), `exp`, `log` (ฐาน e) ใช้ `f64` ได้ผลเดียวกันทุกเครื่อง",
            "`std/strings`: `find(s, part)` (ตำแหน่งไบต์ใน `Result`), `contains(s, part)`, `starts_with(s, part)`, `ends_with(s, part)`, `trim(s)`, `split(s, sep, inout out)` (ต่อท้าย `Vec[str]` แล้วคืนจำนวนชิ้น), `parse_i64(s)` (ไม่รับช่องว่าง ให้ `trim` ก่อน) ไม่มีตัวใดคัดลอกข้อความ ใช้ก่อนเขียนเอง",
            "`std/collections`: `var v Vec[T] = collections.vec_new(cap)` มี `push`, `pop`, `get`, `len`; `var m Map[K, V] = collections.map_new(cap)` มี `insert`, `get`, `len` โดย `get` และ `pop` (ตัวท้าย) คืน `Result[T, str]`",
            "สร้างข้อความยาวด้วย `v.append_str(a, b, ...)` บน `Vec[u8]` ซึ่งรับค่าแบบเดียวกับ `arena_str` และขยายเอง ส่วน `s = arena_str(s, x)` ในลูปคัดลอกใหม่ทั้งหมดทุกรอบจน arena เต็ม โดย `append_str(65)` ต่อข้อความ `65` แต่ `push(65)` ต่อหนึ่งไบต์คือ `A` แล้วส่ง `v` ให้ `fs.write_file(path, v)` หรือ `text.from_utf8(v, 0, v.len())`",
            "`std/os`: `args()`, `getenv(name)`, `exit(code)` โดย `args()[0]` คือตัวโปรแกรม และส่งตัวที่เหลือด้วย `vex run app.vex -- a b` · `std/clock`: `now_ms()` · `std/net`: `tcp_connect(addr)` ยังคืน `Err` เสมอ",
            "`std/fs`: `read_file(path, inout buf)` อ่านทั้งไฟล์ลง `[]u8` แล้วคืนจำนวนไบต์ ถ้าไฟล์ใหญ่กว่า `buf` ได้ `Err(\"file too large\")` ขนาดของ `buf` จึงเป็นเพดาน; `read_to_vec(path, inout out, max_bytes)` ต่อท้ายทั้งไฟล์ลง `Vec[u8]` ที่ขยายเองโดยคุมเฉพาะไบต์ใหม่ด้วย `max_bytes` และคืน `out.len()` กลับเท่าเดิมเมื่อได้ `Err` (`D-061`) ส่วนข้อมูลลับให้ใช้ `read_file` ใน `@arena(..., zero_on_free)` เพราะ `Vec` ไม่ล้าง heap เป็นศูนย์; `write_file(path, data)` รับ `str`, `[]u8` หรือ `Vec[u8]` แล้วเขียนทับทั้งไฟล์ แต่ไม่ atomic ถ้าล้มกลางทางอาจเหลือไฟล์ไม่ครบ; `exists(path)` คืน `Result[bool, str]`; `append_file(path, data)` เขียนต่อท้ายและสร้างไฟล์ให้ถ้ายังไม่มี; `read_dir(path, inout names)` ต่อชื่อที่เรียงแล้ว (ไม่มี path นำหน้า ไม่มี `.` กับ `..`) เข้า `Vec[str]` แล้วคืนจำนวน ชื่ออยู่ใน `@arena` ชั้นในสุด จึงต้องประกาศ `names` ในบล็อกนั้น; `is_dir(path)`, `create_dir(path)` (หนึ่งชั้น), `remove_file(path)` และ `remove_dir(path)` (เฉพาะโฟลเดอร์ว่าง) คืน `Result[bool, str]` โดย `Ok(false)` ของสามตัวหลังแปลว่าไม่มีอะไรต้องทำ; `rename(from, to)` คืน `Result[void, str]` และแทนที่ไฟล์ที่ `to` ให้เขียนไฟล์ใหม่แล้ว `rename` ทับของเดิมเพื่อไม่ให้เหลือไฟล์ครึ่งเดียว; ในโปรเจกต์ต้องมี capability `fs` แต่ไม่ต้องใช้ `unsafe`",
            "`std/process`: `run(args)`, `run_in(dir, args)`, `capture(args, inout out, inout err, max_bytes)` และ `capture_in(dir, args, inout out, inout err, max_bytes)` รันโปรแกรมโดยไม่ผ่าน shell (`args` เป็น `[]str` หรือ `Vec[str]`) แล้วคืน `Result[i32, str]` (`0..=255` หรือ `128 + signal`); `capture*` อ่าน stdout และ stderr พร้อมกัน ต่อ stdin กับ `/dev/null` และเมื่อไบต์ใหม่รวมเกิน `max_bytes` จะหยุดลูกด้วย `SIGKILL` คืนความยาวเดิมของ `Vec[u8]` และคืน `Err(\"output too large\")`; ห้ามส่งข้อมูลลับจาก `@arena(..., zero_on_free)` (`E0221`); ต้องมี capability `process` ในโปรเจกต์ หรือ `--allow-process` ในโหมดไฟล์เดี่ยว (`D-060`)",
            "`std/fmt`: จัดรูปแบบตัวเลขโดยไม่ต้องขอ capability (`D-062`) ชุดต่อท้าย `inout out Vec[u8]` คือ `fixed(inout out, x, decimals)`, `int(inout out, n, width)`, `uint(inout out, n, width)`, `hex(inout out, n, width)` และชุดคืน `str` ใน `@arena` ชั้นในสุดคือ `fixed_str(x, decimals)`, `int_str(n, width)`, `uint_str(n, width)`, `hex_str(n, width)` โดย `fixed*` ปัดเศษแบบ round half to even (`2.5` → `2`, `3.5` → `4`, `NaN`/`inf`/`-inf`/`-0.00`), `int*` นับ `-` รวมใน `width` และ `hex*` เป็นตัวพิมพ์เล็ก",
            "`str` มี `.len` (ไบต์), `s[i]` (`u8`) และ `s[a:b]` (นับเป็นไบต์ ไม่คัดลอก ช่วงที่เกินขอบเขตหรือตัดกลางตัวอักษรเป็น `E0910`) ไม่มี `+` ให้ต่อหรือแปลงค่าด้วย `arena_str(\"n = \", n)` ใน `@arena`",
        ],
        example: r#"package main

use std/collections
use std/io
use std/text

func main() Result[void, str] {
    var scores Vec[i64] = collections.vec_new(4)
    scores.push(40)
    scores.push(2)
    var ages Map[str, i64] = collections.map_new(4)
    ages.insert("สมชาย", 30)
    total := scores.get(0)? + scores.get(1)?
    io.println("total = ", total, ", age = ", ages.get("สมชาย")?)

    @arena(64) {
        var buf []u8 = arena_alloc(2)
        buf[0] = 79
        buf[1] = 75
        io.println(text.from_utf8(buf, 0, buf.len)?)
    }
    return Ok()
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
            "Use `t.Assert(cond, msg)`, `t.Fail(msg)`, `t.eq(a, b)` and `t.must(result)` (the `Ok` value, or a failed test) on `inout t testing.T`.",
            "Filter with `-f <substring>`; emit stable JSON with `--format=json` (`ok`, `tests_discovered`, `tests_ran`, `passed`, `failed`, `skipped`, `cases`, `diagnostics`).",
            "`vex build` refuses `*_test.vex` files (exit 64, E0001).",
            "Wrap raw pointer dereferences and `extern \"C\"` calls in `unsafe { ... }` (E0210).",
            "`dbg(expr)` is dev-only and rejected in `--release` (E0220); use `vex explain <code>` for error help.",
        ],
        rules_th: &[
            "ใช้ `t.Assert(cond, msg)`, `t.Fail(msg)`, `t.eq(a, b)` และ `t.must(result)` (ได้ค่า `Ok` หรือเทสต์ตก) บน `inout t testing.T`",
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
