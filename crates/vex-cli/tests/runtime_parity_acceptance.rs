//! `D-039` ข้อ 4: `vex run` กับโปรแกรมจาก `vex build` ต้องให้ stdout, stderr และ exit code ตรงกันทุกไบต์
//!
//! ทั้งสองทางใช้ `rt/vexrt.zig` ชุดเดียว เทสต์นี้กันไม่ให้โค้ดที่คอมไพล์หรือตัวรับรายงานทำให้ผลเพี้ยนอีก
//! ทุกฟังก์ชันที่ `lower.rs` ประกาศต้องอยู่ใน `calls` ของกรณีใดกรณีหนึ่ง หรืออยู่ใน `NOT_COMPARED` พร้อมเหตุผล

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// สิ่งที่ผู้ใช้เห็นจากการรันหนึ่งครั้ง
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    stdout: String,
    stderr: String,
    /// `None` คือถูกสัญญาณหยุด เช่น `SIGABRT`
    code: Option<i32>,
}

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    /// ฟังก์ชัน runtime ที่กรณีนี้ตั้งใจเทียบ (ตัด `__vex_` ออก)
    calls: &'static [&'static str],
    /// โค้ดใน `@arena(4096)` ของ `main`
    body: &'static str,
    stdin: &'static [u8],
    thai: bool,
    trace_arena: bool,
}

const fn case(name: &'static str, calls: &'static [&'static str], body: &'static str) -> Case {
    Case {
        name,
        calls,
        body,
        stdin: b"",
        thai: false,
        trace_arena: false,
    }
}

impl Case {
    const fn stdin(mut self, input: &'static [u8]) -> Self {
        self.stdin = input;
        self
    }
    const fn thai(mut self) -> Self {
        self.thai = true;
        self
    }
    const fn trace_arena(mut self) -> Self {
        self.trace_arena = true;
        self
    }
}

const PRELUDE: &str = r#"package main

use std/clock
use std/collections
use std/io
use std/net
use std/os
use std/text

type P struct {
    n i32
    s str
}

func fail(n i32) Result[i32, str] {
    if n == 0 {
        return Err("deep")
    }
    return Ok(fail(n - 1)?)
}

func ratio(x i64, d i64) i64
    requires d > 0
{
    return x / d
}

func show(r Result[str, str]) {
    match r {
        Ok(v) { io.println("ok <", v, "> ", v.len) }
        Err(e) { io.println("err <", e, ">") }
    }
}
"#;

fn must<T, E: std::fmt::Display>(res: Result<T, E>, what: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_parity_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn observe(cmd: &mut Command, stdin: &[u8]) -> Seen {
    let mut child = must(
        cmd.env_remove("VEX_LANG")
            .env("VEX_PARITY_SET", "ค่า")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn(),
        "spawn",
    );
    if let Some(mut pipe) = child.stdin.take() {
        // โปรแกรมที่ไม่อ่าน stdin อาจปิดท่อไปก่อน
        let _ = pipe.write_all(stdin);
    }
    let out = must(child.wait_with_output(), "wait");
    Seen {
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        code: out.status.code(),
    }
}

/// รันไฟล์เดียวกันสองทาง คืน `(vex run, vex build)`
fn both(dir: &Path, file: &Path, opts: Case) -> (Seen, Seen) {
    let vex = env!("CARGO_BIN_EXE_vex");
    let lang = if opts.thai { "--lang=th" } else { "--lang=en" };
    let mut run = Command::new(vex);
    run.args(["run", lang]).current_dir(dir).arg(file);
    if opts.trace_arena {
        run.arg("--trace-arena");
    }
    let bin = dir
        .join(file.file_stem().unwrap_or_default())
        .with_extension("bin");
    let built = must(
        Command::new(vex)
            .args(["build", lang])
            .current_dir(dir)
            .arg(file)
            .arg("-o")
            .arg(&bin)
            .output(),
        "vex build",
    );
    // โค้ดที่คอมไพล์ไม่ผ่านจะ "ตรงกัน" โดยไม่ได้รันอะไรเลย
    assert!(
        built.status.success(),
        "{} ({}) does not compile: {}",
        opts.name,
        file.display(),
        String::from_utf8_lossy(&built.stderr)
    );
    let mut native = Command::new(&bin);
    native.current_dir(dir);
    if opts.trace_arena {
        native.env("VEX_TRACE_ARENA", "1");
    }
    (
        observe(&mut run, opts.stdin),
        observe(&mut native, opts.stdin),
    )
}

/// แทนที่อยู่หน่วยความจำซึ่งต่างกันทุกครั้งที่รัน
fn hide_addresses(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("0x") {
        out.push_str(&rest[..at]);
        out.push_str("0xADDR");
        rest = rest[at + 2..].trim_start_matches(|c: char| c.is_ascii_hexdigit());
    }
    out + rest
}

fn check(group: &str, cases: &[Case]) {
    let dir = TempDir::new(group);
    let mut failures = Vec::new();
    for c in cases {
        let file = PathBuf::from(format!("{}.vex", c.name));
        let src = format!(
            "{PRELUDE}\nfunc main() i32 {{\n    @arena(4096) {{\n{}\n    }}\n    return 0\n}}\n",
            c.body
        );
        must(std::fs::write(dir.0.join(&file), src), "write");
        let (mut run, mut native) = both(&dir.0, &file, *c);
        for seen in [&mut run, &mut native] {
            seen.stderr = hide_addresses(&seen.stderr);
        }
        if run.stdout.is_empty() && run.stderr.is_empty() && run.code == Some(0) {
            failures.push(format!("{}: nothing to compare", c.name));
        }
        let differs = run != native;
        if differs != KNOWN_DIFFERENCES.iter().any(|(name, _)| *name == c.name) {
            let what = if differs {
                "differs"
            } else {
                "no longer differs"
            };
            failures.push(format!(
                "{} {what}\n   run: {run:?}\n build: {native:?}",
                c.name
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// กรณีที่สองทางยังต่างกันจริง พร้อมเหตุผล; เมื่อแก้แล้วเทสต์จะเตือนให้ลบแถวออก
const KNOWN_DIFFERENCES: &[(&str, &str)] = &[];

/// ฟังก์ชันที่เทียบกันไม่ได้ พร้อมเหตุผล
const NOT_COMPARED: &[(&str, &str)] = &[
    ("err_trace_report", "เทียบใน `thai_spec_programs_match`"),
    ("test_fail", "ใช้เฉพาะ `vex test` ซึ่งไม่มีทาง `vex build`"),
    ("trace_event", "ใช้เฉพาะ `--trace` ของ `vex run`/`vex test`"),
    (
        "panicked",
        "กลไกภายในของ JIT; ฝั่ง native จบโปรแกรมทันทีที่ panic",
    ),
];

const TEXT: &[Case] = &[
    case(
        "text_counts",
        &[
            "text_byte_len",
            "text_cp_count",
            "text_grapheme_count",
            "text_grapheme_next",
        ],
        r#"
        words := "กำลัง น้ำ e\u{301} \u{1F468}\u{200D}\u{1F469} \r\n x"
        io.println(text.utf8_byte_len(words), " ", text.utf8_codepoint_count(words), " ", text.utf8_grapheme_count(words))
        for var i usize = 0; i <= words.len + 1; i += 1 {
            io.print(text.grapheme_next(words, i), ",")
        }
        io.println(text.utf8_grapheme_count(""), text.grapheme_next("", 0))"#,
    ),
    case(
        "text_lone_cr",
        &["text_grapheme_count", "text_grapheme_next"],
        r#"
        s := "\rกำ \r\u{301}\u{301}\n"
        io.println(text.utf8_grapheme_count(s), " ", text.grapheme_next(s, 0), " ", text.grapheme_next(s, 1))"#,
    ),
    case(
        "text_nfc",
        &["text_nfc"],
        r#"
        io.println(text.nfc("e\u{301} a\u{327}\u{301} กี\u{E48} ก\u{E48}\u{E38} \u{301}x a\u{305}\u{301}"), "|", text.nfc(""), "|", text.nfc("plain"))"#,
    ),
    case(
        "text_bytes",
        &["text_from_utf8", "text_is_valid_utf8", "arena_copy_str"],
        r#"
        var b []u8 = arena_alloc(4)
        b[0] = 'a'
        b[1] = 0xE0
        b[2] = 0xB8
        b[3] = 0x81
        show(text.from_utf8(b, 0, 4))
        show(text.from_utf8(b, 0, 3))
        show(text.from_utf8(b, 0, 0))
        show(text.from_utf8(b, 2, 1))
        show(text.from_utf8(b, 0, 5))
        io.println(text.is_valid_utf8("ก"))
        io.println(arena_str("copy"))"#,
    ),
    case(
        "text_equality",
        &["str_eq"],
        r#"
        io.println("ก" == "ก", "ก" == "ข", "" == "", "a" == "ab", arena_str("a", "b") == "ab")"#,
    ),
];

const PRINT: &[Case] = &[
    case(
        "print_values",
        &["io_print", "io_println", "io_eprint", "io_print_scalar"],
        r#"
        io.print("a", 1, true)
        io.println("", i8(-128), " ", u64(9223372036854775807) * 2 + 1, " ", i64(-9223372036854775807) - 1, false)
        io.eprint("e", 2.5, "ไทย\n")
        io.print("")"#,
    ),
    case(
        "print_floats",
        &["io_print_scalar"],
        r#"
        zero := 0.0
        io.println(0.1 + 0.2, " ", f32(0.1), " ", -0.0, " ", 1.0 / zero, " ", -1.0 / zero, " ", zero / zero)
        io.println(120.0, " ", 1234567.5, " ", 0.0001, " ", 0.00001, " ", 9999999999999998.0, " ", 10000000000000000.0)
        var x f64 = 1.7
        for var i i32 = 0; i < 1100; i += 1 {
            x /= 2.0
            io.println(x)
        }
        var y f32 = 1.1
        for var i i32 = 0; i < 128; i += 1 {
            y *= 2.0
            io.println(y)
        }"#,
    ),
    case(
        "print_joined",
        &["arena_concat"],
        r#"
        s := arena_str("a", 1, -2, true, 0.5, f32(0.1), "", "ก")
        io.println(s, " ", s.len)"#,
    ),
    case(
        "dbg_values",
        &[
            "dbg_i64",
            "dbg_u64",
            "dbg_f64",
            "dbg_bool",
            "dbg_str",
            "dbg_ptr",
            "dbg_struct",
        ],
        r#"
        var n i32 = -5
        _ = dbg(n)
        _ = dbg(u64(9223372036854775807) * 2 + 1)
        _ = dbg(0.1)
        _ = dbg(f32(0.1))
        _ = dbg(n < 0)
        _ = dbg("quote \" tab \t ไทย")
        _ = dbg(&n)
        _ = dbg(P { n: 1, s: "x" })"#,
    ),
    case(
        "print_nul",
        &[
            "io_print",
            "io_println",
            "io_eprint",
            "arena_concat",
            "dbg_str",
        ],
        r#"
        s := arena_str("a\0b", 1)
        io.print(s)
        io.println(s, s.len)
        io.eprint(s)
        _ = dbg(s)
        _ = dbg("")"#,
    ),
    case(
        "print_long",
        &["io_print", "io_println", "io_eprint", "dbg_str"],
        r#"
        var b []u8 = arena_alloc(1200)
        for var i usize = 0; i < b.len; i += 1 {
            b[i] = 'x'
        }
        for var n usize = 505; n < 516; n += 1 {
            match text.from_utf8(b, 0, n) {
                Ok(s) {
                    io.println(s)
                    _ = dbg(s)
                }
                Err(e) { io.println(e) }
            }
        }
        match text.from_utf8(b, 0, 600) {
            Ok(s) {
                io.print(s)
                io.eprint(s)
            }
            Err(e) { io.println(e) }
        }"#,
    ),
];

const COLLECTIONS: &[Case] = &[
    case(
        "vec",
        &["vec_new", "vec_push", "vec_get", "vec_len", "vec_free"],
        r#"
        var v Vec[P] = collections.vec_new(0)
        for var i i32 = 0; i < 40; i += 1 {
            v.push(P { n: i, s: arena_str("s", i) })
        }
        for var i usize = 38; i < 42; i += 1 {
            match v.get(i) {
                Ok(p) { io.println(p.n, p.s) }
                Err(e) { io.println(e) }
            }
        }
        io.println(v.len())"#,
    ),
    case(
        "map",
        &["map_new", "map_insert", "map_get", "map_len", "map_free"],
        r#"
        var m Map[str, i64] = collections.map_new(0)
        var k Map[i32, P] = collections.map_new(1)
        for var i i32 = 0; i < 20; i += 1 {
            m.insert(arena_str("k", i % 7), i64(i))
            k.insert(i % 3, P { n: i, s: "v" })
        }
        m.insert("", 99)
        io.println(m.len(), " ", k.len())
        match m.get("k3") {
            Ok(v) { io.println(v) }
            Err(e) { io.println(e) }
        }
        match m.get("") {
            Ok(v) { io.println(v) }
            Err(e) { io.println(e) }
        }
        match k.get(9) {
            Ok(v) { io.println(v.n) }
            Err(e) { io.println(e) }
        }"#,
    ),
    case(
        "slotmap",
        &[
            "slotmap_new",
            "slotmap_insert",
            "slotmap_get",
            "slotmap_remove",
            "slotmap_len",
            "slotmap_free",
        ],
        r#"
        var m SlotMap[P] = slotmap_new(2)
        a := m.Insert(P { n: 1, s: "a" })
        b := m.Insert(P { n: 2, s: "b" })
        io.println(m.Len(), " ", a.index, " ", b.index, " ", a.generation)
        m.Remove(a)
        c := m.Insert(P { n: 3, s: "c" })
        io.println(m.Len(), " ", c.index, " ", c.generation)
        match m.Get(b) {
            Ok(p) { io.println(p.n) }
            Err(e) { io.println(e) }
        }"#,
    ),
    case(
        "slotmap_removed",
        &["slotmap_get", "slotmap_remove"],
        r#"
        var m SlotMap[P] = slotmap_new(2)
        a := m.Insert(P { n: 1, s: "a" })
        io.println(m.Remove(a), m.Remove(a))
        match m.Get(a) {
            Ok(p) { io.println(p.n) }
            Err(e) { io.println(e) }
        }"#,
    ),
    case(
        "slotmap_reused",
        &["slotmap_get", "slotmap_insert"],
        r#"
        var m SlotMap[P] = slotmap_new(1)
        a := m.Insert(P { n: 1, s: "a" })
        _ = m.Remove(a)
        _ = m.Insert(P { n: 2, s: "b" })
        match m.Get(a) {
            Ok(p) { io.println(p.n) }
            Err(e) { io.println(e) }
        }"#,
    ),
    case(
        "slotmap_removed_thai",
        &["slotmap_get", "slotmap_remove"],
        r#"
        var m SlotMap[P] = slotmap_new(2)
        a := m.Insert(P { n: 1, s: "a" })
        io.println(m.Remove(a), m.Remove(a))
        match m.Get(a) {
            Ok(p) { io.println(p.n) }
            Err(e) { io.println(e) }
        }"#,
    )
    .thai(),
    case(
        "slotmap_reused_thai",
        &["slotmap_get", "slotmap_insert"],
        r#"
        var m SlotMap[P] = slotmap_new(1)
        a := m.Insert(P { n: 1, s: "a" })
        _ = m.Remove(a)
        _ = m.Insert(P { n: 2, s: "b" })
        match m.Get(a) {
            Ok(p) { io.println(p.n) }
            Err(e) { io.println(e) }
        }"#,
    )
    .thai(),
    case(
        "slotmap_foreign_handle",
        &["slotmap_get", "slotmap_remove"],
        r#"
        var big SlotMap[i32] = slotmap_new(8)
        var small SlotMap[i32] = slotmap_new(1)
        for var i i32 = 0; i < 3; i += 1 {
            _ = big.Insert(i)
        }
        h := big.Insert(3)
        io.println(small.Remove(h))
        match small.Get(h) {
            Ok(n) { io.println(n) }
            Err(e) { io.println(e) }
        }"#,
    ),
    case(
        "slotmap_foreign_handle_thai",
        &["slotmap_get", "slotmap_remove"],
        r#"
        var big SlotMap[i32] = slotmap_new(8)
        var small SlotMap[i32] = slotmap_new(1)
        for var i i32 = 0; i < 3; i += 1 {
            _ = big.Insert(i)
        }
        h := big.Insert(3)
        io.println(small.Remove(h))
        match small.Get(h) {
            Ok(n) { io.println(n) }
            Err(e) { io.println(e) }
        }"#,
    )
    .thai(),
    case(
        "slotmap_full",
        &["slotmap_insert"],
        r#"
        var m SlotMap[i32] = slotmap_new(1)
        _ = m.Insert(1)
        _ = m.Insert(2)
        io.println("unreachable")"#,
    ),
    case(
        "vec_too_large",
        &["vec_new"],
        r#"
        var v Vec[i64] = collections.vec_new(4611686018427387904)
        io.println(v.len())"#,
    ),
    case(
        "map_too_large",
        &["map_new"],
        r#"
        var m Map[i64, i64] = collections.map_new(4611686018427387904)
        io.println(m.len())"#,
    ),
];

const ARENA: &[Case] = &[
    case(
        "arena_trace",
        &[
            "arena_enter",
            "arena_alloc",
            "arena_exit",
            "arena_concat",
            "arena_copy_str",
        ],
        r#"
        var a []i64 = arena_alloc(3)
        @arena(64, zero_on_free) {
            var b []u8 = arena_alloc(5)
            var c []i64 = arena_alloc(1)
            b[0] = 1
            c[0] = 2
            _ = arena_str("abc")
        }
        a[0] = 1
        io.println(a[0], a[1], arena_str("x", 1))"#,
    )
    .trace_arena(),
    case(
        "arena \"ชื่อ\" \\ \t\u{1}",
        &["arena_enter", "arena_alloc", "arena_exit"],
        r#"
        @arena(0) {
            var none []i64 = arena_alloc(0)
            io.println(none.len)
        }
        @arena(32) {
            var a []u8 = arena_alloc(3)
            var b []i64 = arena_alloc(3)
            io.println(a.len, b[2])
            var c []u8 = arena_alloc(1)
            io.println(c.len)
        }"#,
    )
    .trace_arena(),
    case(
        "arena_full",
        &["arena_alloc"],
        r#"
        @arena(16) {
            var b []i64 = arena_alloc(3)
            io.println(b.len)
        }"#,
    ),
    case(
        "arena_full_second",
        &["arena_alloc"],
        r#"
        @arena(16) {
            var a []i64 = arena_alloc(1)
            io.println(a.len)
            var b []i64 = arena_alloc(2)
            io.println(b.len)
        }"#,
    ),
    case(
        "arena_string_full",
        &["arena_concat"],
        r#"
        @arena(4) {
            io.println(arena_str("abc"))
            io.println(arena_str("a", 123))
        }"#,
    ),
    case(
        "arena_bytes_full",
        &["text_from_utf8"],
        r#"
        var b []u8 = arena_alloc(8)
        @arena(4) {
            show(text.from_utf8(b, 0, 8))
        }"#,
    ),
    case(
        "arena_huge",
        &["arena_enter"],
        r#"
        @arena(9223372036854775807) {
            io.println(arena_str("unreachable"))
        }"#,
    ),
];

const PANIC: &[Case] = &[
    case(
        "overflow",
        &["panic"],
        "io.print(\"before\")\nvar x u8 = 255\nx += 1\nio.println(x)",
    ),
    case(
        "overflow_thai",
        &["panic"],
        "var x u8 = 255\nx += 1\nio.println(x)",
    )
    .thai(),
    case("division", &["panic"], "zero := 0\nio.println(1 / zero)"),
    case(
        "bounds",
        &["panic"],
        "var b []u8 = arena_alloc(1)\ni := usize(1)\nio.println(b[i])",
    ),
    case(
        "split_character",
        &["panic"],
        "s := \"ก\"\nio.println(s[1:])",
    ),
    case(
        "contract",
        &["panic"],
        "zero := 0\nio.println(ratio(1, zero))",
    ),
    case(
        "error_value",
        &["err_trace_clear", "err_trace_push"],
        "match fail(20) {\nOk(v) { io.println(v) }\nErr(e) { io.println(e) }\n}",
    ),
];

const SYSTEM: &[Case] = &[
    case("read_empty", &["io_read_line"], "show(io.read_line())"),
    case(
        "read_lines",
        &["io_read_line"],
        "for var i i32 = 0; i < 5; i += 1 {\nshow(io.read_line())\n}",
    )
    .stdin("ไทย\r\n\n a\rb \nlast".as_bytes()),
    case("read_final_cr", &["io_read_line"], "show(io.read_line())").stdin(b"end\r"),
    case("read_nul", &["io_read_line"], "show(io.read_line())").stdin(b"a\0b\n"),
    case(
        "read_invalid",
        &["io_read_line"],
        "show(io.read_line())\nshow(io.read_line())",
    )
    .stdin(b"\xFF\nnext\n"),
    case(
        "getenv",
        &["os_getenv"],
        "show(os.getenv(\"VEX_PARITY_SET\"))",
    ),
    case(
        "getenv_missing",
        &["os_getenv"],
        "show(os.getenv(\"VEX_PARITY_MISSING\"))",
    ),
    case(
        "getenv_odd_names",
        &["os_getenv"],
        "show(os.getenv(\"\"))\nshow(os.getenv(\"VEX_PARITY_SET\\0x\"))\nshow(os.getenv(\"VEX_PARITY_SET=\"))",
    ),
    case("exit", &["os_exit"], "io.print(\"bye\")\nos.exit(7)"),
    case("exit_wraps", &["os_exit"], "os.exit(-1)"),
    case("args", &["os_args"], "io.println(os.args().len)"),
    case(
        "clock",
        &["clock_now_ms"],
        "a := clock.now_ms()\nio.println(a > 1700000000000, clock.now_ms() >= a)",
    ),
    case(
        "network",
        &["net_tcp_connect"],
        "match net.tcp_connect(\"127.0.0.1:1\") {\nOk(_) { io.println(\"connected\") }\nErr(e) { io.println(e) }\n}",
    ),
];

#[test]
fn text_matches() {
    check("text", TEXT);
}

#[test]
fn printing_matches() {
    check("print", PRINT);
}

#[test]
fn collections_match() {
    check("collections", COLLECTIONS);
}

#[test]
fn arenas_match() {
    check("arena", ARENA);
}

#[test]
fn panics_match() {
    check("panic", PANIC);
}

#[test]
fn system_calls_match() {
    check("system", SYSTEM);
}

const GROUPS: &[&[Case]] = &[TEXT, PRINT, COLLECTIONS, ARENA, PANIC, SYSTEM];

/// โปรแกรมใน `tests/spec` เมื่อใช้ข้อความไทย รวม Error Return Trace
///
/// ข้อความอังกฤษเทียบแล้วใน `phase3_closeout_acceptance.rs`
#[test]
fn thai_spec_programs_match() {
    let specs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/spec");
    let dir = TempDir::new("spec");
    let mut failures = Vec::new();
    let mut traces = 0;
    for entry in must(std::fs::read_dir(&specs), "read tests/spec") {
        let file = must(entry, "read entry").path();
        if file.extension().is_none_or(|e| e != "vex") {
            continue;
        }
        let (run, native) = both(&dir.0, &file, case("spec", &[], "").thai());
        traces += usize::from(run.stderr.contains("(Err)"));
        if run != native {
            failures.push(format!(
                "{}\n   run: {run:?}\n build: {native:?}",
                file.display()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(traces >= 2, "expected several error traces, saw {traces}");
}

/// เทียบบรรทัดหลังชื่อโปรแกรมของ `os.args()`
#[test]
fn program_arguments_match() {
    let dir = TempDir::new("args");
    let src = "package main\nuse std/io\nuse std/os\nfunc main() i32 {\n    a := os.args()\n    for var i usize = 0; i < a.len; i += 1 {\n        io.println(a[i])\n    }\n    a[0] = \"changed\"\n    io.println(os.args()[0])\n    return 0\n}\n";
    must(std::fs::write(dir.0.join("args.vex"), src), "write");
    let vex = env!("CARGO_BIN_EXE_vex");
    let built = must(
        Command::new(vex)
            .args(["build", "args.vex", "-o", "args"])
            .current_dir(&dir.0)
            .output(),
        "vex build",
    );
    assert!(built.status.success(), "{built:?}");

    let args = ["สวัสดี", "two words", "", "--lang=th", "--", "-h"];
    let tail = "สวัสดี\ntwo words\n\n--lang=th\n--\n-h\nchanged\n";
    let run = observe(
        Command::new(vex)
            .args(["run", "args.vex", "--"])
            .args(args)
            .current_dir(&dir.0),
        b"",
    );
    let native = observe(Command::new("./args").args(args).current_dir(&dir.0), b"");
    for (seen, program) in [(&run, "args.vex\n"), (&native, "./args\n")] {
        assert_eq!(seen.stdout, format!("{program}{tail}"), "{seen:?}");
        assert_eq!((seen.stderr.as_str(), seen.code), ("", Some(0)));
    }

    // ไม่มี `--` ยังเป็นอาร์กิวเมนต์เกิน และคำสั่งอื่นไม่รับ `--`
    for wrong in [["run", "args.vex", "extra"], ["check", "args.vex", "--"]] {
        let out = observe(Command::new(vex).args(wrong).current_dir(&dir.0), b"");
        assert_eq!(out.code, Some(64), "{out:?}");
        assert!(out.stderr.contains("E0001"), "{out:?}");
    }
}

/// ข้อมูลที่ไม่ใช่ UTF-8 จากระบบห้ามกลายเป็น `str`
#[cfg(unix)]
#[test]
fn invalid_utf8_from_the_system_is_rejected() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let bad = OsStr::from_bytes(b"\xFF");
    let dir = TempDir::new("invalid");
    let file = Path::new("system.vex");
    let body = "if os.args().len > 0 {\nshow(os.getenv(\"VEX_PARITY_BAD\"))\n}";
    let src = format!("{PRELUDE}\nfunc main() i32 {{\n{body}\nreturn 0\n}}\n");
    must(std::fs::write(dir.0.join(file), src), "write");
    let (run, native) = both(&dir.0, file, case("system", &[], ""));
    assert_eq!(run, native);

    let mut cmd = Command::new("./system.bin");
    let seen = observe(cmd.current_dir(&dir.0).env("VEX_PARITY_BAD", bad), b"");
    assert_eq!(seen.stdout, "err <invalid utf-8>\n");
    let mut cmd = Command::new("./system.bin");
    let seen = observe(cmd.current_dir(&dir.0).arg(bad), b"");
    assert_eq!(seen.code, Some(1));
    assert!(
        seen.stderr.starts_with(
            "error[E0910]: command-line argument is not valid UTF-8\n  --> system.vex:"
        ),
        "{seen:?}"
    );
}

/// `std/io` ใช้ stdin/stdout ร่วมกับฟังก์ชันของ C ที่เรียกผ่าน `extern "C"`
#[test]
fn printing_keeps_order_with_c_functions() {
    let dir = TempDir::new("c_order");
    let file = Path::new("order.vex");
    let src = "package main\nuse std/io\nextern \"C\" {\n    func puts(s *const u8) i32\n    func getchar() i32\n}\nfunc c_puts(s str) {\n    unsafe {\n        _ = puts(s.ptr)\n    }\n}\nfunc main() i32 {\n    c_puts(\"1\")\n    io.println(\"2\")\n    c_puts(\"3\")\n    io.print(\"4\\n\")\n    c_puts(\"5\")\n    io.print(6, \"\\n\")\n    match io.read_line() {\n        Ok(s) { io.println(s) }\n        Err(e) { io.println(e) }\n    }\n    unsafe {\n        io.println(getchar())\n    }\n    match io.read_line() {\n        Ok(s) { io.println(s) }\n        Err(e) { io.println(e) }\n    }\n    c_puts(\"7\")\n    return 0\n}\n";
    must(std::fs::write(dir.0.join(file), src), "write");
    let (run, native) = both(
        &dir.0,
        file,
        case("order", &[], "").stdin(b"first\nAsecond\n"),
    );
    assert_eq!(run, native);
    assert_eq!(run.stdout, "1\n2\n3\n4\n5\n6\nfirst\n65\nsecond\n7\n");
}

/// key และค่าทุกขนาดต้องกลับมาครบหลังขยายตาราง โดยไม่ทับรายการข้างกัน
#[test]
fn maps_keep_keys_and_values_of_every_size() {
    let dir = TempDir::new("map_sizes");
    let file = Path::new("sizes.vex");
    let src = r#"package main
use std/collections
use std/io
type P struct {
    a i64
    s str
    b u8
}
func main() Result[void, str] {
    var bytes Map[u8, P] = collections.map_new(1)
    for var i i64 = 0; i < 256; i += 1 {
        bytes.insert(u8(i), P { a: i * 1000, s: "ข้อความ", b: u8(255 - i) })
    }
    var wrong i64 = 0
    for var i i64 = 0; i < 256; i += 1 {
        p := bytes.get(u8(i))?
        if p.a != i * 1000 || p.s != "ข้อความ" || p.b != u8(255 - i) { wrong += 1 }
    }
    io.println("u8 ", bytes.len(), " ", wrong)

    var ints Map[i32, bool] = collections.map_new(0)
    for var i i32 = -500; i < 500; i += 1 { ints.insert(i, i % 3 == 0) }
    wrong = 0
    for var i i32 = -500; i < 500; i += 1 {
        if ints.get(i)? != (i % 3 == 0) { wrong += 1 }
    }
    io.println("i32 ", ints.len(), " ", wrong, " ", ints.get(500).is_err)

    @arena(256KB) {
        var words Map[str, str] = collections.map_new(2)
        for var i i64 = 0; i < 1000; i += 1 {
            words.insert(arena_str("คำ", i), arena_str(i, "!"))
        }
        for var i i64 = 0; i < 1000; i += 3 { words.insert(arena_str("คำ", i), "ใหม่") }
        // 8 ไบต์เท่ากับ `i64` แต่เป็นข้อความ
        words.insert("12345678", "แปด")
        wrong = 0
        for var i i64 = 0; i < 1000; i += 1 {
            var want str = arena_str(i, "!")
            if i % 3 == 0 { want = "ใหม่" }
            if words.get(arena_str("คำ", i))? != want { wrong += 1 }
        }
        io.println("str ", words.len(), " ", wrong, " ", words.get("12345678")?, words.get("12345679").is_err)
    }
    return Ok()
}
"#;
    must(std::fs::write(dir.0.join(file), src), "write");
    let (run, native) = both(&dir.0, file, case("sizes", &[], ""));
    assert_eq!(run, native);
    assert_eq!(
        run.stdout, "u8 256 0\ni32 1000 0 true\nstr 1001 0 แปดtrue\n",
        "{run:?}"
    );
}

/// ค่าของตัวแปรต้องถูกหลังผ่านลูป, สาขา, `defer`, `inout` และชื่อซ้ำ ไม่ว่าอยู่ใน register หรือบน stack
#[test]
fn locals_keep_their_values_across_control_flow() {
    let dir = TempDir::new("locals");
    let file = Path::new("locals.vex");
    let src = r#"package main
use std/io
type P struct {
    x i64
    name str
}
func bump(inout n i64, by i64) bool {
    n += by
    return n > 5
}
func swap(inout a str, inout b str) {
    t := a
    a = b
    b = t
}
func fib(n i64) i64 {
    var a i64 = 0
    var b i64 = 1
    for var i i64 = 0; i < n; i += 1 {
        next := a + b
        a = b
        b = next
    }
    return a
}
func pick(xs []i64, stop i64) i64 {
    var last i64 = -1
    for var i usize = 0; i < xs.len; i += 1 {
        if xs[i] == 2 { continue }
        if xs[i] == stop { break }
        last = xs[i]
    }
    return last
}
func deferred() i64 {
    var n i64 = 1
    defer io.println("defer ", n)
    n = 10
    if n > 5 {
        n += 1
        return n
    }
    return 0
}
func main() i32 {
    var n i64 = 3
    var hits i64 = 0
    if n > 100 && bump(inout n, 100) { hits += 1 }
    if n == 3 || bump(inout n, 100) { hits += 10 }
    for !bump(inout n, 1) { hits += 100 }
    io.println(n, " ", hits)
    var a str = "ก"
    var b str = "ข"
    swap(inout a, inout b)
    for var i i32 = 0; i < 3; i += 1 {
        c := a
        a = b
        b = c
    }
    io.println(a, b)
    x := 1
    if x == 1 {
        x := 2.5
        var half f32 = 0.5
        for half < 3.0 { half = half * 2.0 }
        io.println(x, " ", half)
    }
    io.println(x, " ", fib(50))
    var p = P { x: 1, name: "p" }
    var q = p
    q.x += 41
    p = q
    q.x = 0
    io.println(p.x, p.name, q.x)
    var small u8 = 250
    for small != 4 { small = small +% 1 }
    @arena(1KB) {
        var xs []i64 = arena_alloc(4)
        for var i usize = 0; i < xs.len; i += 1 { xs[i] = i64(i) }
        var view []i64 = xs
        view = view[1:4]
        view[0] = 9
        io.println(small, " ", xs[1], view.len, " ", pick(xs, 3), pick(xs[2:4], 7))
    }
    io.println(deferred())
    return 0
}
"#;
    must(std::fs::write(dir.0.join(file), src), "write");
    let (run, native) = both(&dir.0, file, case("locals", &[], ""));
    assert_eq!(run, native);
    let release = observe(
        Command::new(env!("CARGO_BIN_EXE_vex"))
            .args(["run", "--release", "locals.vex"])
            .current_dir(&dir.0),
        b"",
    );
    assert_eq!(run.stdout, release.stdout);
    assert_eq!(
        run.stdout, "6 210\nกข\n2.5 4.0\n1 12586269025\n42p0\n4 93 93\ndefer 11\n11\n",
        "{run:?}"
    );
}

/// การแทนที่เรียกด้วยเนื้อฟังก์ชันใน `--release` ต้องไม่เปลี่ยนผล หรือบรรทัดที่ panic ชี้
#[test]
fn inlined_functions_behave_like_calls() {
    let dir = TempDir::new("inline");
    let src = r#"package main
use std/io
type P struct {
    x i64
    name str
}
func min(a i64, b i64) i64 {
    if a < b { return a }
    return b
}
func grade(n i64) str {
    if n > 80 { return "สูง" }
    if n > 50 { return "กลาง" }
    return "ต่ำ"
}
func sum_to(n i64) i64 {
    var total i64 = 0
    for var i i64 = 1; i <= n; i += 1 { total += i }
    return total
}
func add(inout n i64, by i64) {
    if by < 0 { return }
    n += by
}
func moved(p P, by i64) P {
    var q = p
    q.x += by
    return q
}
func half(n i64) Result[i64, str] {
    if n % 2 != 0 { return Err("คี่") }
    return Ok(n / 2)
}
func quarter(n i64) Result[i64, str] {
    h := half(n)?
    return Ok(half(h)?)
}
func deferred(n i64) i64 {
    defer io.println("defer ", n)
    return n + 1
}
func down(n i64) i64 {
    if n <= 0 { return 0 }
    return 1 + down(n - 1)
}
func at(xs []i64, i usize) i64 {
    return xs[i]
}
func main() Result[void, str] {
    var n i64 = 0
    for var i i64 = 0; i < 5; i += 1 {
        add(inout n, min(i, 3))
        add(inout n, -1)
        io.println(i, " ", min(min(i, 2), min(3, 1)), " ", sum_to(i), " ", grade(i * 25))
    }
    first := P { x: 1, name: "p" }
    second := moved(moved(first, 10), 100)
    io.println(n, " ", first.x, " ", second.x, second.name)
    io.println(quarter(12)?, " ", quarter(6).is_err, " ", quarter(5).is_err)
    io.println(deferred(1) + deferred(10), " ", down(20))
    @arena(1KB) {
        var xs []i64 = arena_alloc(4)
        xs[3] = 7
        io.println(at(xs, 3))
        io.println(at(xs, 4))
    }
    return Ok()
}
"#;
    must(std::fs::write(dir.0.join("inline.vex"), src), "write");
    let vex = |args: &[&str]| {
        observe(
            Command::new(env!("CARGO_BIN_EXE_vex"))
                .args(args)
                .current_dir(&dir.0),
            b"",
        )
    };
    let dev = vex(&["run", "inline.vex"]);
    let release = vex(&["run", "--release", "inline.vex"]);
    let built = vex(&["build", "--release", "inline.vex", "-o", "inline.bin"]);
    assert_eq!(built.code, Some(0), "{built:?}");
    let native = observe(&mut Command::new(dir.0.join("inline.bin")), b"");
    assert_eq!(dev, release);
    assert_eq!(dev.stdout, native.stdout);
    assert_eq!(dev.stderr, native.stderr);
    assert_eq!(
        dev.stdout,
        "0 0 0 ต่ำ\n1 1 1 ต่ำ\n2 1 3 ต่ำ\n3 1 6 กลาง\n4 1 10 สูง\n9 1 111p\n\
         3 true true\ndefer 1\ndefer 10\n13 20\n7\n",
        "{dev:?}"
    );
    assert!(dev.stderr.contains("inline.vex:47:12"), "{dev:?}");
}

/// การจองที่โค้ดคอมไพล์ทำเองต้องได้ผลเดียวกับ runtime ซึ่ง `--trace-arena` บังคับให้ใช้ทุกครั้ง
#[test]
fn inline_arena_allocation_matches_the_runtime() {
    let dir = TempDir::new("arena_inline");
    // จำนวนที่จองครั้งสุดท้าย และจองได้หรือไม่ (เหลือที่ 24 ไบต์)
    let last = [
        ("0", true),
        ("3", true),
        ("4", false),
        ("4294967296", false),
        // คูณ 8 แล้วล้น 64 บิตเหลือ 0 และ 8
        ("2305843009213693952", false),
        ("2305843009213693953", false),
        ("9223372036854775807", false),
    ];
    for (i, (count, fits)) in last.into_iter().enumerate() {
        let src = format!(
            r#"package main
use std/io
func fill(n usize) usize {{
    @arena(64, zero_on_free) {{
        var bytes []u8 = arena_alloc(3)
        var words []i64 = arena_alloc(2)
        text := arena_str("abc", 1)
        var half []i32 = arena_alloc(1)
        for var i usize = 0; i < 3; i += 1 {{ bytes[i] = 255 }}
        words[0] = -1
        words[1] = -1
        half[0] = -1
        io.println(bytes[2], words[1], half[0], text)
        var rest []i64 = arena_alloc(n)
        for var i usize = 0; i < rest.len; i += 1 {{
            io.println("rest ", rest[i])
            rest[i] = 7
        }}
        io.println(bytes[0], words[0], half[0], text, rest.len)
        var end []u8 = arena_alloc(0)
        return end.len
    }}
}}
func main() i32 {{
    io.println(fill(2))
    io.println(fill({count}))
    return 0
}}
"#
        );
        let file = format!("a{i}.vex");
        must(std::fs::write(dir.0.join(&file), src), "write");
        let vex = |args: &[&str]| {
            observe(
                Command::new(env!("CARGO_BIN_EXE_vex"))
                    .args(args)
                    .arg(&file)
                    .current_dir(&dir.0),
                b"",
            )
        };
        let runtime = vex(&["run", "--trace-arena"]);
        let fast = vex(&["run"]);
        assert_eq!(fast.stdout, runtime.stdout, "{count}");
        assert_eq!(fast.code, runtime.code, "{count}");
        assert_eq!(fast, vex(&["run", "--release"]), "{count}");
        let built = vex(&["build", "--release", "-o", "a.bin"]);
        assert_eq!(built.code, Some(0), "{built:?}");
        let native = observe(&mut Command::new(dir.0.join("a.bin")), b"");
        assert_eq!(fast.stdout, native.stdout, "{count}");
        assert_eq!(fast.stderr, native.stderr, "{count}");

        assert_eq!(fast.code == Some(0), fits, "{count}: {fast:?}");
        let full = fast.stderr.contains("arena capacity exceeded")
            && fast.stderr.contains(&format!("{file}:14:"));
        assert_eq!(full, !fits, "{count}: {fast:?}");
        assert!(
            fast.stdout
                .starts_with("255-1-1abc1\nrest 0\nrest 0\n255-1-1abc12\n0\n"),
            "{fast:?}"
        );
    }
}

/// `Map` ต้องหาเจอทุก key หลังขยายหลายรอบ และเวลาต้องไม่โตเป็นกำลังสองของจำนวน key (`BUG-034`)
#[test]
fn big_maps_find_every_key_quickly() {
    let dir = TempDir::new("big_map");
    let file = Path::new("map.vex");
    let src = r#"package main
use std/collections
use std/io
func numbers(n i64) Result[void, str] {
    var m Map[i64, i64] = collections.map_new(0)
    for var i i64 = 0; i < n; i += 1 {
        m.insert(i * 4096, i)
    }
    for var i i64 = 0; i < n; i += 2 {
        m.insert(i * 4096, -i)
    }
    var wrong i64 = 0
    for var i i64 = 0; i < n; i += 1 {
        var want i64 = i
        if i % 2 == 0 { want = -i }
        if m.get(i * 4096)? != want { wrong += 1 }
        if !m.get(i * 4096 + 1).is_err { wrong += 1 }
    }
    io.println(m.len(), " ", wrong)
    return Ok()
}
func texts(n i64) Result[void, str] {
    @arena(1MB) {
        var m Map[str, i64] = collections.map_new(3)
        var wrong i64 = 0
        for var i i64 = 0; i < n; i += 1 {
            m.insert(arena_str("ก", i), i)
        }
        for var i i64 = 0; i < n; i += 1 {
            if m.get(arena_str("ก", i))? != i { wrong += 1 }
        }
        m.insert("", 7)
        m.insert("a", 8)
        m.insert("a\0", 9)
        io.println(m.len(), " ", wrong, " ", m.get("")?, m.get("a")?, m.get("a\0")?)
    }
    return Ok()
}
func main() Result[void, str] {
    numbers(40000)?
    texts(5000)?
    return Ok()
}
"#;
    must(std::fs::write(dir.0.join(file), src), "write");
    let start = std::time::Instant::now();
    let (run, native) = both(&dir.0, file, case("big_map", &[], ""));
    let took = start.elapsed();
    assert_eq!(run, native);
    assert_eq!(run.stdout, "40000 0\n5003 0 789\n", "{run:?}");
    // ไล่ค้นทีละตัวใช้ราว 20 วินาที ส่วนตารางแฮชใช้ไม่ถึงครึ่งวินาที
    assert!(took.as_secs() < 10, "{took:?}");
}

/// จองไม่ได้ต้องจบด้วย `E0910` ที่ชี้บรรทัด ไม่ใช่ panic ภายในของ Rust (`BUG-033`)
#[test]
fn huge_capacity_reports_where_it_failed() {
    // ค่าแรกทำให้ผลคูณล้น ค่าหลังไม่ล้นแต่ใหญ่เกินหน่วยความจำ
    let sizes = ["4611686018427387904", "100000000000000000"];
    let kinds = [("Vec[i64]", "vec_new"), ("Map[i64, i64]", "map_new")];
    let dir = TempDir::new("capacity");
    for size in sizes {
        for (ty, func) in kinds {
            for thai in [false, true] {
                let file = PathBuf::from("huge.vex");
                let src = format!(
                    "package main\nuse std/collections\nuse std/io\nfunc main() i32 {{\n    io.println(\"before\")\n    var c {ty} = collections.{func}({size})\n    io.println(c.len())\n    return 0\n}}\n"
                );
                must(std::fs::write(dir.0.join(&file), src), "write");
                let opts = case(func, &[], "");
                let (run, native) = both(&dir.0, &file, if thai { opts.thai() } else { opts });
                assert_eq!(run, native, "{func}({size})");
                assert_eq!(run.code, Some(1), "{run:?}");
                assert_eq!(run.stdout, "before\n");
                let message = if thai {
                    "error[E0910]: หน่วยความจำไม่พอ\n"
                } else {
                    "error[E0910]: out of memory\n"
                };
                assert!(run.stderr.starts_with(message), "{run:?}");
                assert!(run.stderr.contains("--> huge.vex:6:"), "{run:?}");
            }
        }
    }
}

/// ขยายไม่ได้ระหว่างทางต้องจบด้วย `E0910` ที่ชี้บรรทัดเช่นกัน (`BUG-033`)
#[cfg(target_os = "linux")]
#[test]
fn growing_past_memory_reports_where_it_failed() {
    let programs = [
        (
            "vec",
            "    var v Vec[i64] = collections.vec_new(0)
    for var i i32 = 0; i < 200000000; i += 1 {
        v.push(1)
    }
",
        ),
        (
            // ค่าใหญ่ทำให้เต็มก่อนที่การค้นแบบเรียงลำดับจะช้า
            "map",
            "    @arena(2097152) {
        var b []u8 = arena_alloc(1000000)
        match text.from_utf8(b, 0, b.len) {
            Ok(s) {
                var m Map[str, i32] = collections.map_new(0)
                for var i usize = 0; i < 2000; i += 1 {
                    m.insert(s[i:], 1)
                }
            }
            Err(e) { io.println(e) }
        }
    }
",
        ),
    ];
    let dir = TempDir::new("grow");
    for (name, body) in programs {
        let file = format!("{name}.vex");
        let src = format!(
            "package main\nuse std/collections\nuse std/io\nuse std/text\nfunc main() i32 {{\n{body}    return 0\n}}\n"
        );
        must(std::fs::write(dir.0.join(&file), src), "write");
        let vex = env!("CARGO_BIN_EXE_vex");
        let built = must(
            Command::new(vex)
                .args(["build", "--lang=en", &file, "-o", name])
                .current_dir(&dir.0)
                .output(),
            "vex build",
        );
        assert!(built.status.success(), "{built:?}");
        let limited = |program: &str, args: &[&str]| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "ulimit -v 600000 && exec \"$0\" \"$@\"", program])
                .args(args)
                .current_dir(&dir.0);
            observe(&mut cmd, b"")
        };
        let run = limited(vex, &["run", "--lang=en", &file]);
        let native = limited(&format!("./{name}"), &[]);
        assert_eq!(run, native, "{name}");
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(
            run.stderr.starts_with("error[E0910]: out of memory\n"),
            "{run:?}"
        );
        assert!(run.stderr.contains(&format!("--> {file}:")), "{run:?}");
    }
}

/// ฟังก์ชัน runtime ใหม่ต้องมีกรณีเทียบก่อน merge
#[test]
fn every_runtime_function_is_compared() {
    let lower = include_str!("../../vex-backend-cranelift/src/lower.rs");
    let declared: BTreeSet<&str> = lower
        .split("\"__vex_")
        .skip(1)
        .filter_map(|rest| rest.split_once('"'))
        .map(|(name, _)| name)
        // ชื่อของโค้ดที่คอมไพล์เอง ไม่ใช่ runtime
        .filter(|name| *name != "entry" && !name.contains('{'))
        .collect();
    assert!(declared.len() > 40, "found only {declared:?}");

    let cases = || GROUPS.iter().copied().flatten();
    let compared: BTreeSet<&str> = cases()
        .flat_map(|c| c.calls)
        .copied()
        .chain(NOT_COMPARED.iter().map(|(name, _)| *name))
        .collect();
    assert_eq!(declared, compared);

    let names: BTreeSet<&str> = cases().map(|c| c.name).collect();
    assert_eq!(names.len(), cases().count(), "case names must be unique");
    for (name, _) in KNOWN_DIFFERENCES {
        assert!(names.contains(name), "unknown case `{name}`");
    }
}
