//! ทะเบียนคำอธิบายรหัสข้อผิดพลาด (Error Code Explanations) สำหรับ `vex explain <code>`
//!
//! ช่วยให้ทั้งคนและ AI Agent เข้าใจกติกาภาษาและเห็นตัวอย่างโค้ดที่ผิด/ถูกได้ในรอบเดียว (`D-007`)

use crate::{Lang, escape_json_str};

/// คำอธิบายรายละเอียดของรหัสข้อผิดพลาดหนึ่งรหัส
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorExplanation {
    pub code: &'static str,
    pub title_en: &'static str,
    pub title_th: &'static str,
    pub summary_en: &'static str,
    pub summary_th: &'static str,
    pub bad_example: &'static str,
    pub good_example: &'static str,
}

impl ErrorExplanation {
    /// แสดงคำอธิบายเป็นข้อความธรรมดาตามภาษาที่เลือก
    #[must_use]
    pub fn to_text(&self, lang: Lang) -> String {
        match lang {
            Lang::En => format!(
                "[{}] {}\n\n{}\n\nIncorrect:\n{}\n\nCorrect:\n{}",
                self.code, self.title_en, self.summary_en, self.bad_example, self.good_example
            ),
            Lang::Th => format!(
                "[{}] {}\n\n{}\n\nตัวอย่างที่ผิด:\n{}\n\nตัวอย่างที่ถูก:\n{}",
                self.code, self.title_th, self.summary_th, self.bad_example, self.good_example
            ),
        }
    }

    /// แสดงคำอธิบายเป็น JSON payload มาตรฐานสำหรับ CLI / AI Agent
    #[must_use]
    pub fn to_json(&self, lang: Lang) -> String {
        let (title, summary) = match lang {
            Lang::En => (self.title_en, self.summary_en),
            Lang::Th => (self.title_th, self.summary_th),
        };
        format!(
            "{{\"ok\":true,\"command\":\"explain\",\"code\":\"{}\",\"title\":\"{}\",\"summary\":\"{}\",\"bad_example\":\"{}\",\"good_example\":\"{}\"}}",
            escape_json_str(self.code),
            escape_json_str(title),
            escape_json_str(summary),
            escape_json_str(self.bad_example),
            escape_json_str(self.good_example),
        )
    }
}

const KNOWN_CODES: &[&str] = &[
    "E0001", "E0002", "E0003", "E0101", "E0102", "E0103", "E0104", "E0105", "E0106", "E0150",
    "E0151", "E0200", "E0201", "E0202", "E0203", "E0204", "E0205", "E0206", "E0207", "E0208",
    "E0209", "E0210", "E0211", "E0212", "E0213", "E0214", "E0215", "E0220", "E0221", "E0230",
    "E0240", "E0241", "E0242", "E0250", "E0251", "E0252", "E0300", "E0301", "E0401", "E0402",
    "E0900", "E0910", "E0911", "E0920", "E0921",
];

const EXPLANATIONS: &[ErrorExplanation] = &[
    ErrorExplanation {
        code: "E0001",
        title_en: "Invalid CLI argument",
        title_th: "อาร์กิวเมนต์ CLI ไม่ถูกต้อง",
        summary_en: "An unknown flag, invalid option value, unexpected positional argument, or unknown error code was passed to `vex`.",
        summary_th: "มีการส่ง flag, ค่า option, อาร์กิวเมนต์ตำแหน่งเกิน หรือรหัส error ที่ไม่รู้จักให้คำสั่ง `vex`",
        bad_example: "vex check main.vex --bogus",
        good_example: "vex check main.vex --format=json --lang=th",
    },
    ErrorExplanation {
        code: "E0002",
        title_en: "Missing required CLI command or argument",
        title_th: "ขาดคำสั่งหรืออาร์กิวเมนต์ที่จำเป็น",
        summary_en: "A command, input `.vex` file path, or error code for `vex explain` was omitted.",
        summary_th: "ไม่ได้ระบุคำสั่ง ไฟล์ `.vex` หรือรหัสข้อผิดพลาดสำหรับ `vex explain`",
        bad_example: "vex check",
        good_example: "vex check main.vex",
    },
    ErrorExplanation {
        code: "E0003",
        title_en: "Source file IO error",
        title_th: "อ่านไฟล์ซอร์สโค้ดไม่สำเร็จ",
        summary_en: "The compiler failed to open or read the specified `.vex` file from disk.",
        summary_th: "คอมไพเลอร์ไม่สามารถเปิดหรืออ่านไฟล์ `.vex` ที่ระบุได้",
        bad_example: "vex check missing.vex",
        good_example: "vex check tests/spec/hello_printf.vex",
    },
    ErrorExplanation {
        code: "E0101",
        title_en: "Invalid UTF-8 source bytes",
        title_th: "ไฟล์ซอร์สไม่ใช่ UTF-8 ที่ถูกต้อง",
        summary_en: "Vex source files must be valid UTF-8 (`D-008`). Invalid byte sequences are rejected at lexing.",
        summary_th: "ไฟล์ซอร์สโค้ด Vex ต้องเข้ารหัสเป็น UTF-8 ที่ถูกต้องเสมอ (`D-008`) เพื่อความปลอดภัยของสตริงและชื่อภาษาไทย",
        bad_example: "// raw invalid bytes: 0xFF 0xFE",
        good_example: "// บันทึกไฟล์เป็น UTF-8 เช่น \"สวัสดี Vex\"",
    },
    ErrorExplanation {
        code: "E0102",
        title_en: "Unclosed block comment",
        title_th: "บล็อกคอมเมนต์ไม่ปิด",
        summary_en: "Block comments `/* ... */` in Vex support nesting, so every `/*` must have a matching `*/`.",
        summary_th: "คอมเมนต์แบบ `/* ... */` ใน Vex ซ้อนกันได้ ทุก `/*` จึงต้องมี `*/` ปิดให้ครบคู่",
        bad_example: "/* outer /* inner */",
        good_example: "/* outer /* inner */ */",
    },
    ErrorExplanation {
        code: "E0103",
        title_en: "Invalid or unclosed string or byte literal",
        title_th: "สตริงหรือไบต์ไม่ปิดหรือมี escape sequence ไม่ถูกต้อง",
        summary_en: "String literals must end with `\"` on the same line and use valid escape sequences such as `\\n`, `\\t`, or `\\u{...}`. A byte literal `'a'` holds exactly one ASCII character or an escape such as `'\\n'` or `'\\xFF'`.",
        summary_th: "สตริงต้องปิดด้วย `\"` ภายในบรรทัดเดียวกัน และใช้ escape ที่ถูกต้อง เช่น `\\n`, `\\t`, หรือ `\\u{0E01}` ส่วนไบต์ `'a'` เก็บ ASCII ได้ตัวเดียวหรือ escape เช่น `'\\n'`, `'\\xFF'`",
        bad_example: "s := \"hello\nworld\"",
        good_example: "s := \"hello\\nworld\"",
    },
    ErrorExplanation {
        code: "E0104",
        title_en: "Invalid number literal",
        title_th: "ค่าตัวเลขไม่ถูกต้องหรือเกินขอบเขต `u64`",
        summary_en: "Integer literals and IEC size unit literals (`B`, `KB`, `MB`, `GB`) must fit in an unsigned 64-bit integer. Decimal integers cannot start with `0`: write `0o755` for octal or `755` for decimal.",
        summary_th: "ค่าจำนวนเต็มและหน่วยขนาด (`B`, `KB`, `MB`, `GB`) ต้องไม่เกินขอบเขตสูงสุดของ `u64` และเลขฐานสิบขึ้นต้นด้วย `0` ไม่ได้ ให้เขียน `0o755` ถ้าเป็นฐานแปด หรือ `755` ถ้าเป็นฐานสิบ",
        bad_example: "huge := 99999999999999999GB",
        good_example: "buf_size := 64KB",
    },
    ErrorExplanation {
        code: "E0105",
        title_en: "Unexpected character",
        title_th: "พบอักขระที่ไม่คาดคิด",
        summary_en: "The lexer encountered a character that is not part of any valid Vex token or identifier (`UAX #31`).",
        summary_th: "พบอักขระที่ไม่ใช่ส่วนหนึ่งของ token หรือชื่อ identifier ที่ถูกต้องตาม `UAX #31`",
        bad_example: "x := 1 $ 2",
        good_example: "x := 1 + 2",
    },
    ErrorExplanation {
        code: "E0106",
        title_en: "Reserved keyword used as identifier",
        title_th: "ใช้คำสงวนเป็นชื่อตัวแปรหรือฟังก์ชัน",
        summary_en: "`interface`, `switch`, `case`, `default` and `range` are reserved for future use and cannot be used as names. Use `match` instead of `switch`. Keywords that are already in use, such as `defer` or `enum`, report a syntax error (`E0151`) instead.",
        summary_th: "`interface`, `switch`, `case`, `default` และ `range` ถูกจองไว้ใช้ในอนาคต ห้ามนำมาตั้งเป็นชื่อ ถ้าต้องการ `switch` ให้ใช้ `match` ส่วนคำที่ใช้งานแล้ว เช่น `defer` หรือ `enum` จะแจ้งเป็น syntax error (`E0151`) แทน",
        bad_example: "range := 1",
        good_example: "range_len := 1",
    },
    ErrorExplanation {
        code: "E0150",
        title_en: "Invalid token stream",
        title_th: "ลำดับ token ไม่ถูกต้อง",
        summary_en: "The parser received an empty token slice or a stream that does not terminate with `Eof`.",
        summary_th: "parser ได้รับรายการ token ที่ว่างหรือไม่ได้ปิดท้ายด้วย `Eof`",
        bad_example: "// empty source file with no package header",
        good_example: "package main\n\nfunc main() {}",
    },
    ErrorExplanation {
        code: "E0151",
        title_en: "Syntax error / unexpected token",
        title_th: "ไวยากรณ์ไม่ถูกต้องหรือพบ token ผิดตำแหน่ง",
        summary_en: "The source code did not match the Phase 1 Go-style Vex grammar (for example missing `package`, malformed block, or bare struct literal in `if`/`for` header).",
        summary_th: "โค้ดไม่ตรงกับไวยากรณ์ Vex (เช่น ลืม `package`, วงเล็บไม่ครบ หรือวาง struct literal เปลือยในเงื่อนไข `if`/`for`)",
        bad_example: "if Point { x: 1 } == p {}",
        good_example: "if (Point { x: 1 }) == p {}",
    },
    ErrorExplanation {
        code: "E0200",
        title_en: "Missing package name",
        title_th: "ไม่ได้ระบุชื่อ package",
        summary_en: "Every Vex source file must start with a non-empty `package <name>` declaration.",
        summary_th: "ไฟล์ซอร์สโค้ด Vex ทุกไฟล์ต้องขึ้นต้นด้วยการประกาศ `package <ชื่อ>` ที่ไม่ว่าง",
        bad_example: "func main() {}",
        good_example: "package main\n\nfunc main() {}",
    },
    ErrorExplanation {
        code: "E0201",
        title_en: "Unknown or duplicate identifier/type/field",
        title_th: "ไม่รู้จักหรือประกาศชื่อ/ชนิด/ฟิลด์ซ้ำ",
        summary_en: "A referenced variable, function, type, or struct field does not exist, or a name is redeclared in the same scope (including NFC/NFD-equivalent identifiers).",
        summary_th: "มีการอ้างอิงชื่อที่ไม่ถูกประกาศ หรือประกาศชื่อซ้ำใน scope เดียวกัน (รวมชื่อภาษาไทย/ละตินที่ normalize NFC แล้วชนกัน)",
        bad_example: "var x i32 = 1\nvar x i32 = 2",
        good_example: "var x i32 = 1\nx = 2",
    },
    ErrorExplanation {
        code: "E0202",
        title_en: "Type mismatch",
        title_th: "ชนิดข้อมูลไม่ตรงกัน",
        summary_en: "Vex forbids implicit numeric conversions (`D-006`) and rejects mismatched types, invalid casts, recursive value structs, or out-of-range literals.",
        summary_th: "Vex ไม่อนุญาต implicit numeric conversion (`D-006`) ต้องแปลงชนิดชัดเจนด้วย `T(expr)` และห้าม struct วนลูปเก็บค่าตัวเองตรงๆ",
        bad_example: "func add(a u64, b u32) u64 { return a + b }",
        good_example: "func add(a u64, b u32) u64 { return a + u64(b) }",
    },
    ErrorExplanation {
        code: "E0203",
        title_en: "Invalid return statement",
        title_th: "คำสั่ง return ไม่ถูกต้อง",
        summary_en: "Non-void functions must return a value on every control-flow path, and void functions must not return a value.",
        summary_th: "ฟังก์ชันที่ระบุชนิดคืนค่าต้อง `return` ให้ครบทุกเส้นทาง และฟังก์ชัน `void` ต้องไม่คืนค่า",
        bad_example: "func answer() i32 { return }",
        good_example: "func answer() i32 { return 42 }",
    },
    ErrorExplanation {
        code: "E0204",
        title_en: "Exclusivity violation or parameter mode mismatch",
        title_th: "ละเมิดกฎ Exclusivity หรือโหมดพารามิเตอร์ไม่ตรงกัน",
        summary_en: "Under Vex's O(n) Law of Exclusivity (`D-004`), call sites must match each parameter's mode (`let`/`inout`/`move`) and may not pass overlapping paths when any access is `inout` or `move`. Disjoint struct fields such as `p.x` and `p.y` are allowed, and so is reading a slice or `str` length, as in `f(inout a, a.len)`. A later argument may not `move`, pass as `inout` or reassign a container that the receiver or an earlier argument uses, as in `f(v, g(move v))`; compute `g` into a variable first. A slice cannot have elements that own a `Vec`, `Map`, `SlotMap` or `Channel` (`[]Vec[i64]`): keep all data in one `Vec` and let the slice hold structs of `{ start, len }`.",
        summary_th: "ตามกฎ Exclusivity แบบ O(n) ของ Vex (`D-004`) จุดเรียกฟังก์ชันต้องระบุโหมดให้ตรงกับพารามิเตอร์ (`let`/`inout`/`move`) และห้ามส่ง path ที่ซ้อนทับกันเมื่อมี `inout` หรือ `move` แต่สามารถส่งฟิลด์ที่แยกจากกันเช่น `p.x` กับ `p.y` ได้ และอ่านความยาวของ slice หรือ `str` คู่กันได้ เช่น `f(inout a, a.len)` ส่วนอาร์กิวเมนต์ตัวหลังห้าม `move`, ส่งเป็น `inout` หรือกำหนดค่าใหม่ให้ container ที่ receiver หรืออาร์กิวเมนต์ตัวหน้าใช้อยู่ เช่น `f(v, g(move v))` ให้เก็บผลของ `g` ในตัวแปรก่อน และ slice มีสมาชิกที่เป็นเจ้าของ `Vec`, `Map`, `SlotMap` หรือ `Channel` ไม่ได้ (`[]Vec[i64]`) ให้รวมข้อมูลไว้ใน `Vec` ตัวเดียว แล้วให้ slice เก็บ struct `{ start, len }`",
        bad_example: "swap(inout x, inout x)\npeek_and_bump(inout p, p.x)",
        good_example: "swap(inout p.x, inout p.y)\ntmp := p.x\npeek_and_bump(inout p, tmp)",
    },
    ErrorExplanation {
        code: "E0205",
        title_en: "Cannot assign to immutable place",
        title_th: "ไม่สามารถแก้ไขค่าที่เปลี่ยนแปลงไม่ได้ (immutable หรือ `*const`)",
        summary_en: "Bindings declared with `:=` are immutable by default. Use `var` for mutable variables, and use `*mut T` (inside `unsafe`) to mutate through a raw pointer.",
        summary_th: "ตัวแปรที่ประกาศด้วย `:=` เป็น immutable โดยค่าเริ่มต้น หากต้องการแก้ไขค่าให้ประกาศด้วย `var` และหากแก้ผ่าน pointer ต้องเป็น `*mut T` ภายใน `unsafe`",
        bad_example: "x := 1\nx = 2",
        good_example: "var x = 1\nx = 2",
    },
    ErrorExplanation {
        code: "E0206",
        title_en: "Uninitialized variable or missing struct field",
        title_th: "ไม่ได้กำหนดค่าเริ่มต้นหรือขาดฟิลด์ใน struct literal",
        summary_en: "Every `var` declaration and every field in a struct literal must be initialized explicitly to prevent uninitialized reads.",
        summary_th: "ทุกคำสั่ง `var` และทุกฟิลด์ใน struct literal ต้องกำหนดค่าให้ครบ เพื่อป้องกันการอ่านหน่วยความจำที่ยังไม่ถูกกำหนดค่า",
        bad_example: "var x i32\np := Point { x: 1 }",
        good_example: "var x i32 = 0\np := Point { x: 1, y: 2 }",
    },
    ErrorExplanation {
        code: "E0207",
        title_en: "Loop control statement outside loop",
        title_th: "ใช้ `break` หรือ `continue` นอกลูป `for`",
        summary_en: "`break` and `continue` may only appear inside the body of a `for` loop.",
        summary_th: "`break` และ `continue` ใช้ได้เฉพาะภายในบล็อกของลูป `for` เท่านั้น",
        bad_example: "func main() { break }",
        good_example: "func main() { for { break } }",
    },
    ErrorExplanation {
        code: "E0208",
        title_en: "Use of moved value",
        title_th: "ใช้งานตัวแปรหลังจากถูก `move` แล้ว",
        summary_en: "A variable passed with `move` becomes `Moved` (or `MaybeMoved` after a conditional branch) until reassigned. Moving an outer variable inside a `for` loop without re-initializing it on every iteration is also rejected.",
        summary_th: "ตัวแปรที่ถูกส่งด้วย `move` จะเปลี่ยนสถานะเป็น `Moved` (หรือ `MaybeMoved` หลังแขนง `if`) จนกว่าจะกำหนดค่าใหม่ และห้าม `move` ตัวแปรนอกลูปภายใน `for` โดยไม่กำหนดค่าใหม่ในทุกรอบ",
        bad_example: "consume(move p)\n_ = p.x",
        good_example: "_ = p.x\nconsume(move p)",
    },
    ErrorExplanation {
        code: "E0209",
        title_en: "Reference or arena region escape",
        title_th: "การอ้างอิงหรือข้อมูลใน `@arena` หลุดออกนอกขอบเขต",
        summary_en: "Second-class references cannot escape their owning scope: returning `&local` or `&inout_param`, storing an `inout` reference in a struct field, or escaping an `@arena` region is forbidden. A function that stores a `str`, slice or pointer from one parameter in another (`b[0] = s`) must declare `inout b`.",
        summary_th: "การอ้างอิงแบบ Second-Class ห้ามหลุดออกนอกขอบเขตเจ้าของ: ห้าม `return &local` หรือ `&inout_param`, ห้ามเก็บการอ้างอิงของพารามิเตอร์ `inout` ลงในฟิลด์ `struct`, และห้ามส่งข้อมูลจาก `@arena` ออกนอกบล็อก ฟังก์ชันที่เก็บ `str`, slice หรือ pointer จากพารามิเตอร์หนึ่งลงในอีกตัว (`b[0] = s`) ต้องประกาศ `inout b`",
        bad_example: "func bad() *const i64 {\n    x := 1\n    return &x\n}",
        good_example: "func ok() i64 {\n    x := 1\n    return x\n}",
    },
    ErrorExplanation {
        code: "E0210",
        title_en: "`unsafe` block required",
        title_th: "ต้องอยู่ภายในบล็อก `unsafe { ... }`",
        summary_en: "Calling `extern \"C\"` functions or dereferencing raw pointers (`*p`) must be explicitly isolated inside an `unsafe { ... }` block (`D-005`).",
        summary_th: "การเรียกฟังก์ชัน `extern \"C\"` หรือ dereference raw pointer (`*p`) ต้องล้อมไว้ในบล็อก `unsafe { ... }` อย่างชัดเจน (`D-005`)",
        bad_example: "puts(\"hello\")",
        good_example: "unsafe { puts(\"hello\") }",
    },
    ErrorExplanation {
        code: "E0211",
        title_en: "Unsupported extern ABI",
        title_th: "ไม่รองรับ extern ABI ที่ระบุ",
        summary_en: "Phase 1 supports only `extern \"C\"` blocks for FFI declarations.",
        summary_th: "Phase 1 รองรับเฉพาะ `extern \"C\"` เท่านั้นสำหรับการเชื่อมฟังก์ชันภายนอก",
        bad_example: "extern \"stdcall\" { func foo() }",
        good_example: "extern \"C\" { func foo() }",
    },
    ErrorExplanation {
        code: "E0212",
        title_en: "Generic type argument inference failed",
        title_th: "อนุมาน type argument ของ generic ไม่สำเร็จ",
        summary_en: "A generic function or type requires unambiguous concrete type arguments inferred from call arguments or explicit `[T]` syntax (`D-018`). Conflicting or missing type arguments fail closed with `E0212`.",
        summary_th: "ฟังก์ชันหรือชนิด generic ต้องสามารถอนุมาน type argument แบบชัดเจนจากอาร์กิวเมนต์หรือระบุ `[T]` โดยตรง (`D-018`) หากขาดหรือไม่สอดคล้องกันจะปฏิเสธด้วย `E0212`",
        bad_example: "func pick[T](a T, b T) T { return a }\n_ = pick(1, true)",
        good_example: "func pick[T](a T, b T) T { return a }\n_ = pick(1, 2)",
    },
    ErrorExplanation {
        code: "E0213",
        title_en: "Control flow cannot escape a `defer` block",
        title_th: "ห้ามใช้คำสั่งควบคุมข้ามออกจากบล็อก `defer`",
        summary_en: "`return`, `?`, `break`, and `continue` are forbidden inside `defer` so LIFO cleanup always finishes predictably (`D-013`).",
        summary_th: "ห้ามใช้ `return`, `?`, `break` หรือ `continue` ภายใน `defer` เพื่อให้ลำดับการล้างทรัพยากรแบบ LIFO ทำงานครบทุกครั้ง (`D-013`)",
        bad_example: "defer { return 1 }",
        good_example: "defer puts(\"cleanup\")",
    },
    ErrorExplanation {
        code: "E0214",
        title_en: "Dev contract (`requires`/`ensures`) violation",
        title_th: "ละเมิดสัญญา dev contract (`requires`/`ensures`)",
        summary_en: "A function precondition (`requires`) or postcondition (`ensures`) evaluated to `false` in a dev build (`D-015`, `D-018`). Release builds type-check contracts without emitting runtime assertions.",
        summary_th: "เงื่อนไข `requires` หรือ `ensures` ของฟังก์ชันมีค่าเป็นเท็จใน dev build (`D-015`, `D-018`) ส่วน `--release` จะตรวจเฉพาะชนิดข้อมูลโดยไม่ฝัง assertion ตอนรัน",
        bad_example: "func ratio(x i64, d i64) i64 requires d > 0 { return x / d }\n_ = ratio(10, 0)",
        good_example: "func ratio(x i64, d i64) i64 requires d > 0 { return x / d }\n_ = ratio(10, 2)",
    },
    ErrorExplanation {
        code: "E0215",
        title_en: "`match` does not handle every case exactly once",
        title_th: "`match` ไม่ครบทุกกรณี หรือมีแขนที่ไม่มีทางถูกใช้",
        summary_en: "Every variant of an `enum`, or both `Ok` and `Err` of a `Result`, needs exactly one arm (`D-028`). `else` handles the remaining variants, must come last, and is rejected when nothing remains.",
        summary_th: "ทุก variant ของ `enum` หรือทั้ง `Ok` และ `Err` ของ `Result` ต้องมีแขนรับหนึ่งแขนพอดี (`D-028`) ส่วน `else` รับ variant ที่เหลือ ต้องอยู่ท้ายสุด และห้ามมีเมื่อไม่เหลืออะไรให้รับ",
        bad_example: "match r {\n    Ok(n) { use(n) }\n}",
        good_example: "match r {\n    Ok(n) { use(n) }\n    Err(msg) { io.eprint(msg) }\n}",
    },
    ErrorExplanation {
        code: "E0220",
        title_en: "`dbg(...)` forbidden in `--release`",
        title_th: "ห้ามใช้ `dbg(...)` ในโหมด `--release`",
        summary_en: "The built-in `dbg(expr)` helper is dev-only (`D-010`). Remove it before compiling with `--release`.",
        summary_th: "`dbg(expr)` มีไว้สำหรับดีบักใน dev build เท่านั้น (`D-010`) ต้องนำออกก่อนคอมไพล์ด้วย `--release`",
        bad_example: "x := dbg(a + b) // compiled with --release",
        good_example: "x := a + b",
    },
    ErrorExplanation {
        code: "E0221",
        title_en: "Secret `@arena(..., zero_on_free)` data leaked to `dbg` or `std/process`",
        title_th: "ห้ามส่งข้อมูลจาก `@arena(..., zero_on_free)` เข้า `dbg` หรือ `std/process`",
        summary_en: "To prevent secret leakage (`INH-002`), `dbg(...)` and `std/process` (`args`/`dir`) may not receive any value or element derived from an `@arena(size, zero_on_free)` region.",
        summary_th: "เพื่อป้องกันข้อมูลลับรั่วไหล (`INH-002`) ห้ามเรียก `dbg(...)` หรือส่งอาร์กิวเมนต์/`dir` ของ `std/process` จากข้อมูลที่มาจากบล็อก `@arena(size, zero_on_free)`",
        bad_example: "@arena(4KB, zero_on_free) {\n    secret := arena_str(\"token\")\n    _ = dbg(secret)\n}",
        good_example: "@arena(4KB, zero_on_free) {\n    secret := arena_str(\"token\")\n    _ = dbg(secret.len)\n}",
    },
    ErrorExplanation {
        code: "E0230",
        title_en: "Circular module import detected",
        title_th: "พบการ import โมดูลเป็นวงจร (circular dependency)",
        summary_en: "Vex forbids circular dependencies between modules (`D-018`). Break the cycle by extracting shared types or helpers into a third module.",
        summary_th: "Vex ห้าม circular dependency ระหว่างโมดูล (`D-018`) ให้แยกชนิดหรือฟังก์ชันที่ใช้ร่วมกันไปไว้ในโมดูลที่สาม",
        bad_example: "// a.vex\nuse b\n// b.vex\nuse a",
        good_example: "// a.vex\nuse common\n// b.vex\nuse common",
    },
    ErrorExplanation {
        code: "E0240",
        title_en: "Invalid `vex.toml` project manifest",
        title_th: "ไฟล์ manifest `vex.toml` ไม่ถูกต้อง",
        summary_en: "The project manifest parser failed closed because `name` or `version` is missing, an unknown key/section/capability was used, a dependency path does not exist, or the TOML subset syntax is invalid (`D-019`).",
        summary_th: "ตัวอ่าน `vex.toml` ปฏิเสธแบบ fail-closed เนื่องจากขาด `name`/`version`, พบคีย์/section/capability ที่ไม่รู้จัก, path ของ dependency ไม่มีอยู่จริง หรือไวยากรณ์ผิด (`D-019`)",
        bad_example: "name = \"demo\"\nunknown_key = \"x\"",
        good_example: "name = \"demo\"\nversion = \"0.1.0\"\ncapabilities = [\"ffi\"]",
    },
    ErrorExplanation {
        code: "E0241",
        title_en: "`vex.lock` missing or out of sync (`--locked`)",
        title_th: "`vex.lock` หายไปหรือไม่ตรงกับสถานะปัจจุบัน (`--locked`)",
        summary_en: "Under `--locked`, `vex.toml` and `vex.lock` must exist and every SHA-256 digest (manifest and dependency source trees) must match byte-for-byte without modifying files (`D-019`).",
        summary_th: "เมื่อระบุ `--locked` ต้องมีทั้ง `vex.toml` และ `vex.lock` และค่า SHA-256 ของ manifest และ dependency tree ต้องตรงกันทุกไบต์โดยไม่เขียนทับไฟล์ (`D-019`)",
        bad_example: "vex check src/main.vex --locked // after editing dependency",
        good_example: "vex check src/main.vex && vex check src/main.vex --locked",
    },
    ErrorExplanation {
        code: "E0242",
        title_en: "Capability denied by `vex.toml`",
        title_th: "ไม่ได้รับสิทธิ์ capability ตาม `vex.toml`",
        summary_en: "In project mode (`vex.toml`), privileged operations require explicit capabilities: `unsafe` (`unsafe { ... }`), `ffi` (`extern \"C\"`), `os` (`std/os`), `net` (`std/net`), `clock` (`std/clock`), `fs` (`std/fs`), or `process` (`std/process`) (`D-019`, `D-060`). In single-file mode, `std/process` is denied by default and requires `--allow-process`.",
        summary_th: "ใน project mode (`vex.toml`) ต้องประกาศสิทธิ์ให้ชัดเจนใน `capabilities`: `unsafe`, `ffi`, `os`, `net`, `clock`, `fs` หรือ `process` (`D-019`, `D-060`) และในโหมดไฟล์เดี่ยว `std/process` ถูกปิดเป็นค่าเริ่มต้น ต้องระบุ `--allow-process`",
        bad_example: "// vex.toml: capabilities = []\nunsafe { puts(\"hi\") }",
        good_example: "// vex.toml: capabilities = [\"unsafe\", \"ffi\"]\nunsafe { puts(\"hi\") }",
    },
    ErrorExplanation {
        code: "E0250",
        title_en: "`spawn` used outside `@scope`",
        title_th: "ใช้ `spawn` นอกบล็อก `@scope`",
        summary_en: "Every spawned task must be bounded by a lexical `@scope { ... }` block so all threads are joined before leaving the scope (`05-concurrency.md`, `D-041`).",
        summary_th: "ทุก task ที่แตกออกด้วย `spawn` ต้องอยู่ภายในบล็อก `@scope { ... }` เพื่อให้ทุก thread ทำงานจบและ join ครบก่อนออกจากขอบเขต (`05-concurrency.md`, `D-041`)",
        bad_example: "t := spawn work(x)",
        good_example: "@scope {\n    t := spawn work(x)\n    _ = t.join()\n}",
    },
    ErrorExplanation {
        code: "E0251",
        title_en: "Raw pointer crosses `spawn` outside `unsafe`",
        title_th: "ส่ง raw pointer ข้าม `spawn` นอกบล็อก `unsafe`",
        summary_en: "Passing or returning values that contain `*const T` or `*mut T` across `spawn` is forbidden outside `unsafe` because raw pointers bypass data-race exclusivity checks (`P1`, `05-concurrency.md`).",
        summary_th: "ห้ามส่งหรือคืนค่าที่มี `*const T` หรือ `*mut T` ข้าม `spawn` นอก `unsafe` เพราะ raw pointer อยู่นอกการตรวจ data-race exclusivity (`P1`, `05-concurrency.md`)",
        bad_example: "@scope {\n    t := spawn worker(p)\n}",
        good_example: "@scope {\n    t := spawn worker(data[0:500])\n}",
    },
    ErrorExplanation {
        code: "E0252",
        title_en: "Invalid `spawn` target",
        title_th: "เป้าหมายของ `spawn` ไม่ถูกต้อง",
        summary_en: "`spawn` only accepts a direct call to a user-defined function (`spawn f(args...)`). Built-in intrinsics, methods, type casts, and non-call expressions are rejected (`05-concurrency.md`).",
        summary_th: "`spawn` รับเฉพาะการเรียกฟังก์ชันที่ผู้ใช้ประกาศโดยตรง (`spawn f(args...)`) เท่านั้น ไม่รองรับ intrinsic, method call, type cast หรือนิพจน์อื่น (`05-concurrency.md`)",
        bad_example: "@scope {\n    t := spawn x\n}",
        good_example: "@scope {\n    t := spawn compute(x)\n}",
    },
    ErrorExplanation {
        code: "E0253",
        title_en: "Channel operation cancelled by enclosing `@scope`",
        title_th: "การรอรับหรือส่งบน `Channel[T]` ถูกยกเลิกโดย `@scope` ที่ครอบอยู่",
        summary_en: "When an enclosing `@scope` exits early, receives `tok.cancel()`, or has a panicking child task, blocked `ch.send(...)` and `ch.recv()` wake immediately with `Err(\"cancelled\")` to prevent deadlock during structured join (`05-concurrency.md`, `D-041`).",
        summary_th: "เมื่อ `@scope` ที่ครอบอยู่ออกก่อนกำหนด ได้รับ `tok.cancel()` หรือมี child task เกิด panic คำสั่ง `ch.send(...)` และ `ch.recv()` ที่รออยู่จะถูกปลุกทันทีพร้อมคืน `Err(\"cancelled\")` เพื่อป้องกัน deadlock ระหว่าง structured join (`05-concurrency.md`, `D-041`)",
        bad_example: "@scope(tok) {\n    tok.cancel()\n    ch.send(move v)?\n}",
        good_example: "@scope(tok) {\n    match ch.send(move v) {\n        Ok { }\n        Err(_) { return }\n    }\n}",
    },
    ErrorExplanation {
        code: "E0300",
        title_en: "IR module has empty package name",
        title_th: "ชื่อ package ของ IR module ว่าง",
        summary_en: "The IR verifier refuses to produce `IrModule<Verified>` when the package name is empty.",
        summary_th: "ตัวตรวจ IR ปฏิเสธการสร้าง `IrModule<Verified>` เมื่อชื่อ package เป็นค่าว่าง",
        bad_example: "package \"\"",
        good_example: "package main",
    },
    ErrorExplanation {
        code: "E0301",
        title_en: "IR lowering or verification failed",
        title_th: "การแปลงหรือตรวจสอบ SSA IR ล้มเหลว",
        summary_en: "Internal compiler invariant violation in SSA dominance, block terminators, type consistency, or release `DbgPrint` ban.",
        summary_th: "พบการละเมิด invariant ภายในของ SSA IR เช่น block ไม่มี terminator, ค่าไม่ dominate จุดใช้ หรือพบ `DbgPrint` ในโหมด release",
        bad_example: "// internal malformed IR state",
        good_example: "// report bug with the minimal `.vex` reproducer",
    },
    ErrorExplanation {
        code: "E0401",
        title_en: "Cranelift backend lowering failed",
        title_th: "การสร้างโค้ดด้วย Cranelift ล้มเหลว",
        summary_en: "Code generation failed—most commonly because `func main()` is missing, has parameters, returns an unsupported type, or an `extern \"C\"` signature uses aggregates.",
        summary_th: "สร้างโค้ดเครื่องไม่สำเร็จ เช่น ไม่มี `func main()`, `main` รับพารามิเตอร์/คืนชนิดที่ไม่รองรับ หรือ `extern \"C\"` ใช้ struct/str",
        bad_example: "func run() i32 { return 0 }",
        good_example: "func main() i32 { return 0 }",
    },
    ErrorExplanation {
        code: "E0402",
        title_en: "Native linker failed",
        title_th: "การ link ไฟล์ native executable ล้มเหลว",
        summary_en: "Invoking `cc` to link the emitted object file with the Vex C99 runtime shim failed or wrote to an invalid output path. Also reported when an `extern \"C\"` function that is called does not exist in the linked libraries.",
        summary_th: "เรียก `cc` เพื่อ link ไฟล์ `.o` เข้ากับ runtime shim ของ Vex ไม่สำเร็จ หรือ path ปลายทางเขียนไม่ได้ รวมถึงเมื่อเรียกฟังก์ชัน `extern \"C\"` ที่ไม่มีในไลบรารีที่ link",
        bad_example: "vex build main.vex -o /nonexistent_dir/app",
        good_example: "vex build main.vex -o ./app",
    },
    ErrorExplanation {
        code: "E0900",
        title_en: "Command not implemented (no longer reported)",
        title_th: "คำสั่งยังไม่ได้พัฒนา (ปัจจุบันไม่มีการแจ้งรหัสนี้แล้ว)",
        summary_en: "Older versions reported this for `test`, `fmt`, `inspect` and `graph`, which all work now. If you see it, update `vex`. An unknown command is `E0001`.",
        summary_th: "เวอร์ชันเก่าแจ้งรหัสนี้เมื่อเรียก `test`, `fmt`, `inspect` หรือ `graph` ซึ่งตอนนี้ใช้ได้ทั้งหมดแล้ว หากพบให้อัปเดต `vex` ส่วนคำสั่งที่ไม่รู้จักคือ `E0001`",
        bad_example: "vex fmt main.vex    # with an old `vex`",
        good_example: "vex --version       # update if this is old",
    },
    ErrorExplanation {
        code: "E0910",
        title_en: "Runtime panic (overflow, division by zero or bad range)",
        title_th: "เกิด runtime panic (overflow, หารด้วยศูนย์ หรือช่วงผิด)",
        summary_en: "Checked arithmetic (`+`, `-`, `*`) overflowed in dev build, or integer division/remainder divided by zero (or `MIN / -1`). An index or range `x[a:b]` out of bounds, a `str` range that splits a UTF-8 character, and a full `@arena` also stop the program. Use `+%`/`-%`/`*%` when wrapping is intended.",
        summary_th: "เกิด integer overflow ใน dev build หรือหาร/หารเอาเศษด้วยศูนย์ (หรือ `MIN / -1`) รวมถึงตำแหน่งหรือช่วง `x[a:b]` ที่เกินขอบเขต ช่วงของ `str` ที่ตัดกลางตัวอักษร และ `@arena` ที่เต็ม หากตั้งใจให้ wrap-around ให้ใช้ `+%`, `-%`, `*%`",
        bad_example: "var x i64 = 9223372036854775807\n_ = x + 1",
        good_example: "var x i64 = 9223372036854775807\n_ = x +% 1",
    },
    ErrorExplanation {
        code: "E0911",
        title_en: "Stale `SlotMap[T]` handle accessed",
        title_th: "เข้าถึง `Handle[T]` ของ `SlotMap[T]` ที่ถูกลบไปแล้ว (stale handle)",
        summary_en: "Generational handle validation detected that the slot's generation no longer matches the handle. In dev builds, `E0911` reports the access site plus `created_at` and `removed_at` origin sites without printing element payloads (`INH-002`). In `--release`, `Get(h)` returns `Err(\"stale handle\")`.",
        summary_th: "การตรวจ generation ของ `Handle[T]` พบว่า slot นั้นถูกลบหรือถูกนำกลับมาใช้ใหม่แล้ว ในโหมด dev จะแจ้ง `E0911` พร้อมตำแหน่งสร้าง (`created_at`) และตำแหน่งลบ (`removed_at`) โดยไม่พิมพ์ข้อมูลภายใน (`INH-002`) ส่วนโหมด `--release` จะคืน `Err(\"stale handle\")`",
        bad_example: "h := m.Insert(42)\n_ = m.Remove(h)\n_ = m.Get(h)?",
        good_example: "h := m.Insert(42)\nv := m.Get(h)?\n_ = m.Remove(h)",
    },
    ErrorExplanation {
        code: "E0920",
        title_en: "Zero tests ran (Positive Evidence required)",
        title_th: "รันเทสต์ได้ 0 ตัว (บังคับ Positive Evidence on Green)",
        summary_en: "Under `D-003` and `INH-001`, `vex test` never reports `0 tests ran` as passed. Add at least one `func Test<Name>(inout t testing.T)` in a `*_test.vex` file or adjust the `-f` filter.",
        summary_th: "ตาม `D-003` และ `INH-001` คำสั่ง `vex test` ห้ามรายงาน `0 tests ran` เป็นผ่าน ต้องมีฟังก์ชัน `func Test<Name>(inout t testing.T)` ในไฟล์ `*_test.vex` อย่างน้อย 1 ตัว หรือปรับเงื่อนไข `-f` ให้ตรงเทสต์ที่มีจริง",
        bad_example: "vex test ./empty_dir",
        good_example: "vex test tests/vex_tests -f Test",
    },
    ErrorExplanation {
        code: "E0921",
        title_en: "Trace or tooling error",
        title_th: "เกิดข้อผิดพลาดระหว่างสร้าง trace หรือเครื่องมือเสริม",
        summary_en: "Structured IR tracing (`--trace`, `D-021`) or Phase 3 tooling (`fmt`/`inspect`/`graph`) encountered an invalid state or failed invariant and stopped fail-closed.",
        summary_th: "ระบบ trace ระดับ IR (`--trace`, `D-021`) หรือเครื่องมือเสริม Phase 3 (`fmt`/`inspect`/`graph`) พบสถานะไม่ถูกต้องจึงหยุดแบบ fail-closed",
        bad_example: "vex test --trace // with invalid trace target",
        good_example: "vex test tests/vex_tests -f Test --trace --format=json",
    },
];

/// คืนรายชื่อรหัสข้อผิดพลาดทั้งหมดที่มีคำอธิบายใน Phase 1
#[must_use]
pub fn known_error_codes() -> &'static [&'static str] {
    KNOWN_CODES
}

/// ค้นหาคำอธิบายสำหรับรหัสข้อผิดพลาด (ไม่สนตัวพิมพ์เล็ก/ใหญ่และตัดช่องว่างหัวท้าย)
#[must_use]
pub fn explain_code(code: &str) -> Option<ErrorExplanation> {
    let normalized = code.trim().to_ascii_uppercase();
    EXPLANATIONS
        .iter()
        .find(|entry| entry.code == normalized)
        .copied()
}
