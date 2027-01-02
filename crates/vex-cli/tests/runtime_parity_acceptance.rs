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
    allow_process: bool,
}

const fn case(name: &'static str, calls: &'static [&'static str], body: &'static str) -> Case {
    Case {
        name,
        calls,
        body,
        stdin: b"",
        thai: false,
        trace_arena: false,
        allow_process: false,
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
    const fn allow_process(mut self) -> Self {
        self.allow_process = true;
        self
    }
}

const PRELUDE: &str = r#"package main

use std/clock
use std/collections
use std/fs
use std/fmt
use std/io
use std/net
use std/os
use std/text

type One struct {
    v i64
}
type Bare struct { }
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

func spawn_sum_vec(move v Vec[i64]) i64 {
    var acc i64 = 0
    var i usize = 0
    for i < v.len() {
        match v.get(i) {
            Ok(x) { acc += x }
            Err(_) { return -1 }
        }
        i += 1
    }
    return acc
}

func spawn_div(a i64, b i64) i64 {
    return a / b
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
    if opts.allow_process {
        run.arg("--allow-process");
    }
    if opts.trace_arena {
        run.arg("--trace-arena");
    }
    let bin = dir
        .join(file.file_stem().unwrap_or_default())
        .with_extension("bin");
    let mut build_cmd = Command::new(vex);
    build_cmd.args(["build", lang]).current_dir(dir);
    if opts.allow_process {
        build_cmd.arg("--allow-process");
    }
    let built = must(
        build_cmd.arg(file).arg("-o").arg(&bin).output(),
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

fn source(c: &Case) -> String {
    let prelude = if c.allow_process {
        PRELUDE.replace("use std/os\n", "use std/os\nuse std/process\n")
    } else {
        PRELUDE.to_string()
    };
    format!(
        "{prelude}\nfunc main() i32 {{\n    @arena(4096) {{\n{}\n    }}\n    return 0\n}}\n",
        c.body
    )
}

fn check(group: &str, cases: &[Case]) {
    let dir = TempDir::new(group);
    let mut failures = Vec::new();
    for c in cases {
        let file = PathBuf::from(format!("{}.vex", c.name));
        must(std::fs::write(dir.0.join(&file), source(c)), "write");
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
        "vec_append_text",
        &["vec_append_text"],
        r#"
        var v Vec[u8] = collections.vec_new(1)
        v.append_str("a", 1, -2, true, 0.5, f32(0.1), "", "ก")
        for var i usize = 0; i < v.len(); i += 1 {
            match v.get(i) {
                Ok(b) { io.println(b) }
                Err(e) { io.println(e) }
            }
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
        &[
            "vec_new", "vec_push", "vec_get", "vec_pop", "vec_len", "vec_free",
        ],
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
        io.println(v.len())
        for var i = 0; i < 42; i += 1 {
            match v.pop() {
                Ok(p) { io.println(p.n, p.s) }
                Err(e) { io.println(e, v.len()) }
            }
        }"#,
    ),
    case(
        "map_words",
        &["map_insert_word8", "map_get_word8"],
        r#"
        var m Map[i64, f64] = collections.map_new(1)
        for var i i64 = 0; i < 20; i += 1 {
            m.insert(i - 10, f64(i) + 0.5)
        }
        m.insert(-10, 99.5)
        for var i i64 = -11; i < -8; i += 1 {
            match m.get(i) {
                Ok(v) { io.println(v) }
                Err(e) { io.println(e) }
            }
        }
        io.println(m.len())
        "#,
    ),
    // `--release` แทรก `push`/`get`/`pop`/`len` ลงในโปรแกรม และเรียก runtime เมื่อเต็ม อ่านไม่ได้ หรือยังไม่สร้าง
    case(
        "vec_inline",
        &["vec_push", "vec_get", "vec_pop", "vec_len"],
        r#"
        var b Vec[bool] = collections.vec_new(1)
        var h Vec[u16] = collections.vec_new(3)
        var w Vec[i64] = collections.vec_new(1)
        var t Vec[str] = collections.vec_new(1)
        var p Vec[P] = collections.vec_new(1)
        var e Vec[Bare] = collections.vec_new(1)
        for var i i32 = 0; i < 50; i += 1 {
            b.push(i % 3 == 0)
            h.push(u16(i * 700))
            w.push(i64(i) * i64(i))
            t.push(arena_str("t", i))
            p.push(P { n: i, s: arena_str("p", i) })
            e.push(Bare { })
        }
        io.println(b.len(), h.len(), w.len(), t.len(), p.len(), e.len())
        for var i usize = 0; i < 53; i += 13 {
            match b.get(i) {
                Ok(v) { io.println(v) }
                Err(m) { io.println(m) }
            }
            match h.get(i) {
                Ok(v) { io.println(v) }
                Err(m) { io.println(m) }
            }
            match t.get(i) {
                Ok(v) { io.println(v) }
                Err(m) { io.println(m) }
            }
            match p.get(i) {
                Ok(v) { io.println(v.n, v.s) }
                Err(m) { io.println(m) }
            }
        }
        match w.get(50) {
            Ok(_) { io.println("past the end") }
            Err(m) { io.println(m) }
        }
        match w.get(18446744073709551615) {
            Ok(_) { io.println("past the end") }
            Err(m) { io.println(m) }
        }
        match e.pop() {
            Ok(_) { io.println(e.len()) }
            Err(m) { io.println(m) }
        }
        var sum i64 = 0
        for {
            match p.pop() {
                Ok(v) { sum = sum * 3 % 1000003 + i64(v.n) }
                Err(m) {
                    io.println(m, sum, p.len())
                    break
                }
            }
        }
        for {
            match w.pop() {
                Ok(v) { sum = sum * 3 % 1000003 + v }
                Err(m) {
                    io.println(m, sum, w.len())
                    break
                }
            }
        }
        w.push(8)
        match w.pop() {
            Ok(v) { io.println(v, w.len()) }
            Err(m) { io.println(m) }
        }
"#,
    ),
    // ค่าทุกขนาด: 1, 4, 8 (`struct`), 16 และ 24 ไบต์
    case(
        "map_word_keys",
        &["map_insert_word8", "map_get_word8"],
        r#"
        var b Map[i64, bool] = collections.map_new(1)
        var w Map[u64, i32] = collections.map_new(1)
        var o Map[usize, One] = collections.map_new(1)
        var t Map[i64, str] = collections.map_new(1)
        var p Map[i64, P] = collections.map_new(1)
        for var i i32 = 0; i < 50; i += 1 {
            b.insert(i64(i) - 5, i % 3 == 0)
            w.insert(u64(i), i * 7)
            o.insert(usize(i), One { v: i64(i) * 11 })
            t.insert(i64(i), arena_str("t", i))
            p.insert(i64(i), P { n: i, s: "p" })
        }
        b.insert(-5, false)
        p.insert(3, P { n: 300, s: "new" })
        for var i i64 = -6; i < 60; i += 13 {
            match b.get(i) {
                Ok(v) { io.println(v) }
                Err(e) { io.println(e) }
            }
            match w.get(u64(i + 6)) {
                Ok(v) { io.println(v) }
                Err(e) { io.println(e) }
            }
            match o.get(usize(i + 6)) {
                Ok(v) { io.println(v.v) }
                Err(e) { io.println(e) }
            }
            match t.get(i) {
                Ok(v) { io.println(v) }
                Err(e) { io.println(e) }
            }
        }
        match p.get(3) {
            Ok(v) { io.println(v.n, v.s) }
            Err(e) { io.println(e) }
        }
        io.println(b.len(), " ", w.len(), " ", o.len(), " ", t.len(), " ", p.len())
        "#,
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
    case(
        "file_exists",
        &["fs_exists"],
        r#"
        match fs.exists(".") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.exists("none") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.exists("") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }"#,
    ),
    case(
        "file_write",
        &["fs_write_file"],
        r#"
        match fs.write_file("out.txt", "hello") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.write_file("none/out.txt", "") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }"#,
    ),
    case(
        "directories",
        &[
            "fs_create_dir",
            "fs_is_dir",
            "fs_remove_dir",
            "fs_remove_file",
        ],
        r#"
        match fs.create_dir("d") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.create_dir("d") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.is_dir("d") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.remove_file("d") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.remove_dir("d") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.remove_dir("d") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.is_dir("") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }"#,
    ),
    case(
        "directory_list",
        &["fs_read_dir"],
        r#"
        var names Vec[str] = collections.vec_new(1)
        _ = fs.create_dir("list")
        _ = fs.write_file("list/b", "")
        _ = fs.write_file("list/a", "")
        match fs.read_dir("list", inout names) { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match names.get(0) { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.read_dir("none", inout names) { Ok(v) { io.println(v) } Err(e) { io.println(e) } }"#,
    ),
    case(
        "file_rename",
        &["fs_rename"],
        r#"
        _ = fs.write_file("from.txt", "hello")
        match fs.rename("from.txt", "to.txt") { Ok { io.println("moved") } Err(e) { io.println(e) } }
        match fs.rename("from.txt", "to.txt") { Ok { io.println("moved") } Err(e) { io.println(e) } }"#,
    ),
    case(
        "file_append",
        &["fs_append_file"],
        r#"
        match fs.append_file("log.txt", "hello") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }
        match fs.append_file("none/log.txt", "") { Ok(v) { io.println(v) } Err(e) { io.println(e) } }"#,
    ),
    case(
        "file_read",
        &["fs_read_file"],
        r#"
        var b []u8 = arena_alloc(16)
        _ = fs.write_file("in.txt", "hello")
        match fs.read_file("in.txt", inout b) { Ok(v) { io.println(v, " ", b[4]) } Err(e) { io.println(e) } }
        match fs.read_file("in.txt", inout b[:4]) { Ok(v) { io.println(v) } Err(e) { io.println(e) } }"#,
    ),
    case(
        "file_read_to_vec",
        &["fs_read_to_vec"],
        r#"
        var v Vec[u8] = collections.vec_new(2)
        _ = fs.write_file("vec_in.txt", "hello")
        match fs.read_to_vec("vec_in.txt", inout v, 5) { Ok(n) { io.println(n, " ", v.len()) } Err(e) { io.println(e) } }
        match fs.read_to_vec("vec_in.txt", inout v, 4) { Ok(n) { io.println(n) } Err(e) { io.println(e, " ", v.len()) } }"#,
    ),
    case(
        "fmt_numbers",
        &["fmt_append", "fmt_arena"],
        r#"
        var v Vec[u8] = collections.vec_new(8)
        fmt.fixed(inout v, 3.14159, 2)
        v.append_str("|")
        fmt.int(inout v, -7, 4)
        v.append_str("|")
        fmt.hex(inout v, 255, 4)
        match text.from_utf8(v, 0, v.len()) { Ok(s) { io.println(s) } Err(e) { io.println(e) } }
        io.println(fmt.fixed_str(2.5, 0), "|", fmt.uint_str(7, 3), "|", fmt.hex_str(255, 4))"#,
    ),
    case(
        "process_run",
        &["process_run"],
        r#"
        var a []str = arena_alloc(1)
        a[0] = "true"
        match process.run(a) { Ok(c) { io.println(c) } Err(e) { io.println(e) } }
        match process.run_in("no_such_dir", a) { Ok(c) { io.println(c) } Err(e) { io.println(e) } }"#,
    )
    .allow_process(),
    case(
        "process_capture",
        &["process_capture"],
        r#"
        var out Vec[u8] = collections.vec_new(8)
        var err Vec[u8] = collections.vec_new(8)
        var a []str = arena_alloc(3)
        a[0] = "sh"
        a[1] = "-c"
        a[2] = "printf hi; printf er >&2"
        match process.capture(a, inout out, inout err, 64) { Ok(c) { io.println(c, " ", out.len(), " ", err.len()) } Err(e) { io.println(e) } }
        match process.capture(a, inout out, inout err, 3) { Ok(c) { io.println(c) } Err(e) { io.println(e) } }"#,
    )
    .allow_process(),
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

/// `check` เทียบเฉพาะทางที่ใช้ Cranelift ส่วน `build --release` สร้างโค้ดของ `Vec` ผ่าน LLVM เอง
#[test]
fn vecs_match_in_release() {
    let dir = TempDir::new("vec_release");
    let vex = env!("CARGO_BIN_EXE_vex");
    let uses_vec = |c: &&Case| c.calls.iter().any(|call| call.starts_with("vec_"));
    for c in COLLECTIONS.iter().filter(uses_vec) {
        let file = format!("{}.vex", c.name);
        must(std::fs::write(dir.0.join(&file), source(c)), "write");
        let built = must(
            Command::new(vex)
                .args(["build", "--release", "--lang=en", &file, "-o", c.name])
                .current_dir(&dir.0)
                .output(),
            "vex build --release",
        );
        assert!(built.status.success(), "{}: {built:?}", c.name);
        let mut dev = observe(
            Command::new(vex)
                .args(["run", "--lang=en", &file])
                .current_dir(&dir.0),
            c.stdin,
        );
        let mut release = observe(
            Command::new(dir.0.join(c.name)).current_dir(&dir.0),
            c.stdin,
        );
        for seen in [&mut dev, &mut release] {
            seen.stderr = hide_addresses(&seen.stderr);
        }
        assert_eq!(release, dev, "{}", c.name);
    }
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

const CONCURRENCY: &[Case] = &[
    case(
        "scope_move_vec",
        &[
            "scope_enter",
            "scope_exit",
            "task_spawn",
            "task_join",
            "live_detach",
            "live_attach",
        ],
        "var v Vec[i64] = vec_new(4)\nv.push(19)\nv.push(23)\n@scope {\nt := spawn spawn_sum_vec(move v)\nio.println(t.join())\n}",
    ),
    case(
        "scope_child_panic",
        &["scope_enter", "scope_exit", "task_spawn", "task_join"],
        "@scope {\nt := spawn spawn_div(10, 0)\nio.println(t.join())\n}",
    ),
    case(
        "cancel_token_and_channel",
        &[
            "scope_is_cancelled",
            "scope_cancel",
            "chan_new",
            "chan_send",
            "chan_recv",
            "chan_close",
            "chan_free",
        ],
        "var ch Channel[i64] = chan_new(2)\n@scope(tok) {\nio.println(tok.is_cancelled())\nval := 42\nmatch ch.send(move val) { Ok { io.println(\"sent\") } Err(e) { io.println(e) } }\nch.close()\nmatch ch.recv() { Ok(v) { io.println(v) } Err(e) { io.println(e) } }\nmatch ch.recv() { Ok(v) { io.println(v) } Err(e) { io.println(e) } }\ntok.cancel()\nio.println(tok.is_cancelled())\nval2 := 7\nmatch ch.send(move val2) { Ok { io.println(\"bad\") } Err(e) { io.println(e) } }\n}",
    ),
    case(
        "chan_new_zero_fails_closed",
        &["chan_new"],
        "var ch Channel[i64] = chan_new(0)\n_ = ch",
    ),
];

#[test]
fn concurrency_matches() {
    check("concurrency", CONCURRENCY);
}

const GROUPS: &[&[Case]] = &[TEXT, PRINT, COLLECTIONS, ARENA, PANIC, SYSTEM, CONCURRENCY];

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

/// `--release` บอก LLVM ว่าหัวของ slice ไม่ทับกับสมาชิกที่เป็นตัวเลข จึงต้องยังเห็นการแก้ผ่านสำเนาของหัว
/// (`b := a; f(inout a[0], b)`), หัวที่เป็นสมาชิกของ slice อื่น และ `@arena` ที่ใช้หน่วยความจำซ้ำ
///
/// `nothing` เรียกตัวเอง ฟังก์ชันที่เรียกมันจึงไม่ถูกแทนด้วยเนื้อฟังก์ชันก่อนถึง LLVM
#[test]
fn release_sees_writes_through_copied_slice_headers() {
    let dir = TempDir::new("slice_alias");
    let src = r#"package main

use std/collections
use std/io

type Row struct {
    data []i64
    used usize
}

type Item enum {
    Many([]i64)
    One(i64)
}

func nothing(n i64) i64 {
    if n <= 0 { return 0 }
    return nothing(n - 1)
}

func write_item(inout x i64, s []i64, at usize) i64 {
    x = 1
    before := s[at]
    x = 2
    return before * 10 + s[at] + nothing(0)
}

func shrink_row(inout row []i64, rows [][]i64, at usize) usize {
    before := rows[at].len
    row = row[1:]
    return before * 10 + rows[at].len + usize(nothing(0))
}

func shrink_field(inout row Row, rows []Row, at usize) usize {
    before := rows[at].data.len
    row.data = row.data[2:]
    row.used += 1
    return before * 100 + rows[at].data.len * 10 + rows[at].used + usize(nothing(0))
}

func rotate(inout rows [][]i64) {
    first := rows[0]
    for var i usize = 0; i + 1 < rows.len; i += 1 {
        rows[i] = rows[i + 1]
        rows[i][0] += i64(i) + 10
    }
    rows[rows.len - 1] = first
}

func consume(inout a []i64) i64 {
    var sum i64 = 0
    for a.len > 0 {
        a[0] = a[0] * 2
        sum = sum * 3 + a[0]
        a = a[1:]
    }
    return sum
}

func copy_all(inout a []i64, inout b []i64) {
    for var i usize = 0; i < a.len; i += 1 { a[i] = b[i] }
}

func sum_item(item Item) i64 {
    match item {
        Many(s) { return s[0] + i64(s.len) }
        One(n) { return n }
    }
}

func refill(inout v Vec[[]i64], rows [][]i64) i64 {
    var sum i64 = 0
    for var i usize = 0; i < 9; i += 1 {
        v.push(rows[i % rows.len])
        match v.pop() {
            Ok(s) {
                s[0] += 1
                sum = sum * 2 + s[0]
                v.push(s)
                v.push(s[1:])
            }
            Err(e) { io.println(e) }
        }
    }
    return sum + i64(v.len())
}

func main() {
    @arena(4KB) {
        // LLVM ไม่รู้ว่าค่าใน `at` เป็น 0 จึงต้องคิดเองว่าสมาชิกสองตัวอาจเป็นตัวเดียวกัน
        var at []usize = arena_alloc(3)
        var a []i64 = arena_alloc(4)
        same := a
        io.println("item ", write_item(inout a[0], same, at[0]))

        var rows [][]i64 = arena_alloc(3)
        for var i usize = 0; i < rows.len; i += 1 {
            rows[i] = arena_alloc(i + 4)
            rows[i][0] = i64(i)
        }
        same_rows := rows
        io.println("row ", shrink_row(inout rows[0], same_rows, at[1]))
        rotate(inout rows)
        for var i usize = 0; i < rows.len; i += 1 {
            io.println("rotate ", rows[i].len, " ", rows[i][0])
        }
        var v Vec[[]i64] = collections.vec_new(1)
        io.println("vec ", refill(inout v, rows))

        var fields []Row = arena_alloc(1)
        fields[0].data = arena_alloc(9)
        same_fields := fields
        io.println("field ", shrink_field(inout fields[0], same_fields, at[2]))

        for var i usize = 0; i < a.len; i += 1 { a[i] = i64(i) + 1 }
        var item = Item.Many(a)
        first := sum_item(item)
        item = Item.One(7)
        io.println("enum ", first, " ", sum_item(item))
        var rest = a
        io.println("consume ", consume(inout rest), " ", rest.len, " ", a[3])
    }
    for var round i64 = 0; round < 3; round += 1 {
        var held i64 = 0
        @arena(64) {
            var rows [][]i64 = arena_alloc(2)
            rows[1] = arena_alloc(2)
            held = i64(rows[1].len) + rows[1][0]
        }
        @arena(64) {
            var a []i64 = arena_alloc(8)
            for var i usize = 0; i < a.len; i += 1 {
                held = held * 2 + a[i]
                a[i] = round + 5
            }
        }
        io.println("arena ", held)
    }
    @arena(1KB) {
        var a []i64 = arena_alloc(8)
        var b []i64 = arena_alloc(5)
        copy_all(inout a, inout b)
    }
}
"#;
    must(std::fs::write(dir.0.join("alias.vex"), src), "write");
    let vex = |args: &[&str]| {
        observe(
            Command::new(env!("CARGO_BIN_EXE_vex"))
                .args(args)
                .current_dir(&dir.0),
            b"",
        )
    };
    let dev = vex(&["run", "--lang=en", "alias.vex"]);
    let built = vex(&[
        "build",
        "--release",
        "--lang=en",
        "alias.vex",
        "-o",
        "alias.bin",
    ]);
    assert_eq!(built.code, Some(0), "{built:?}");
    let native = observe(Command::new("./alias.bin").current_dir(&dir.0), b"");
    assert_eq!(native, dev);
    assert_eq!(
        dev.stdout,
        "item 12\nrow 43\nrotate 5 11\nrotate 6 13\nrotate 3 0\nvec 5709\nfield 971\n\
         enum 5 7\nconsume 116 0 8\narena 512\narena 512\narena 512\n",
        "{dev:?}"
    );
    assert!(dev.stderr.contains("alias.vex:61:53"), "{dev:?}");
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

/// ตรวจว่า release optimizations (`inline`, `if_convert`, `rotate_loops`, `bounds`, `div/rem`)
/// คืนผลตรงกับ dev และยัง panic พร้อมตำแหน่งจริงเมื่อเกินขอบเขตหรือหารด้วยศูนย์
#[test]
fn release_optimizations_match_dev_and_keep_panics() {
    let dir = TempDir::new("release_opts");
    let vex = env!("CARGO_BIN_EXE_vex");

    let prog = r#"package main
use std/io
func min2(a i64, b i64) i64 {
    if a < b { return a }
    return b
}
func trap(h []i64) i64 {
    if h.len == 0 { return 0 }
    var l usize = 0
    var r usize = h.len - 1
    var ml i64 = 0
    var mr i64 = 0
    var water i64 = 0
    for l < r {
        if h[l] < h[r] {
            if h[l] >= ml { ml = h[l] } else { water += ml - h[l] }
            l += 1
        } else {
            if h[r] >= mr { mr = h[r] } else { water += mr - h[r] }
            r -= 1
        }
    }
    return water
}
func longest(s []u8) i64 {
    @arena(4KB) {
        var last []i64 = arena_alloc(256)
        for var i usize = 0; i < 256; i += 1 { last[i] = -1 }
        var left i64 = 0
        var best i64 = 0
        for var r usize = 0; r < s.len; r += 1 {
            c := usize(s[r])
            p := last[c]
            if p >= left { left = p + 1 }
            last[c] = i64(r)
            cur := i64(r) - left + 1
            if cur > best { best = cur }
        }
        return best
    }
}
func count_primes(n usize) i64 {
    @arena(4KB) {
        var comp []u8 = arena_alloc(n)
        var i usize = 2
        for i * i < n {
            if comp[i] == 0 {
                var j usize = i * i
                for j < n {
                    comp[j] = 1
                    j += i
                }
            }
            i += 1
        }
        var count i64 = 0
        for var k usize = 2; k < n; k += 1 {
            if comp[k] == 0 { count += 1 }
        }
        return count
    }
}
func coin_change(coins []usize, amount usize) i64 {
    @arena(4KB) {
        var dp []i64 = arena_alloc(amount + 1)
        dp[0] = 0
        for var i usize = 1; i <= amount; i += 1 { dp[i] = i64(amount) + 1 }
        for var ci usize = 0; ci < coins.len; ci += 1 {
            c := coins[ci]
            for var a usize = c; a <= amount; a += 1 {
                cand := dp[a - c] + 1
                if cand < dp[a] { dp[a] = cand }
            }
        }
        return dp[amount]
    }
}
func edit_dist(a []u8, b []u8) i64 {
    @arena(16KB) {
        var prev []i64 = arena_alloc(b.len + 1)
        var cur []i64 = arena_alloc(b.len + 1)
        for var j usize = 0; j <= b.len; j += 1 { prev[j] = i64(j) }
        for var i usize = 1; i <= a.len; i += 1 {
            cur[0] = i64(i)
            ai := a[i - 1]
            for var j usize = 1; j <= b.len; j += 1 {
                if ai == b[j - 1] {
                    cur[j] = prev[j - 1]
                } else {
                    cur[j] = 1 + min2(prev[j - 1], min2(prev[j], cur[j - 1]))
                }
            }
            tmp := prev
            prev = cur
            cur = tmp
        }
        return prev[b.len]
    }
}
func main() i32 {
    @arena(16KB) {
        var h []i64 = arena_alloc(12)
        h[0] = 0
        h[1] = 1
        h[2] = 0
        h[3] = 2
        h[4] = 1
        h[5] = 0
        h[6] = 1
        h[7] = 3
        h[8] = 2
        h[9] = 1
        h[10] = 2
        h[11] = 1
        var s []u8 = arena_alloc(8)
        s[0] = 'a'
        s[1] = 'b'
        s[2] = 'c'
        s[3] = 'a'
        s[4] = 'b'
        s[5] = 'c'
        s[6] = 'b'
        s[7] = 'b'
        var t []u8 = arena_alloc(5)
        t[0] = 'a'
        t[1] = 'x'
        t[2] = 'c'
        t[3] = 'b'
        t[4] = 'z'
        var coins []usize = arena_alloc(3)
        coins[0] = 1
        coins[1] = 2
        coins[2] = 5
        var u u64 = 100
        var d i64 = -9
        io.println(trap(h), " ", longest(s), " ", count_primes(100), " ", coin_change(coins, 11), " ", edit_dist(s, t))
        io.println(u / u64(8), " ", u % u64(8), " ", d / 2, " ", d % 2, " ", u / u64(1), " ", u % u64(1))
    }
    return 0
}
"#;
    let file = "opts.vex";
    must(std::fs::write(dir.0.join(file), prog), "write");
    let built = must(
        Command::new(vex)
            .args(["build", "--release", "--lang=en", file, "-o", "opts"])
            .current_dir(&dir.0)
            .output(),
        "vex build --release",
    );
    assert!(built.status.success(), "{built:?}");

    let dev = observe(
        Command::new(vex)
            .args(["run", "--lang=en", file])
            .current_dir(&dir.0),
        b"",
    );
    let rel_jit = observe(
        Command::new(vex)
            .args(["run", "--release", "--lang=en", file])
            .current_dir(&dir.0),
        b"",
    );
    let rel_bin = observe(Command::new("./opts").current_dir(&dir.0), b"");
    assert_eq!(dev.code, Some(0), "{dev:?}");
    assert_eq!(rel_jit, dev, "release JIT vs dev");
    assert_eq!(rel_bin, dev, "release AOT vs dev");
    assert_eq!(dev.stdout, "6 3 25 3 5\n12 4 -4 -1 100 0\n");

    // ตรวจว่า OOB และหารด้วยศูนย์ยัง panic พร้อมเลขบรรทัดจริงใน `--release`
    let oob_src = "package main\nfunc main() i32 {\n@arena(1KB) {\nvar a []i64 = arena_alloc(3)\n_ = a[3]\n}\nreturn 0\n}\n";
    let div0_src = "package main\nfunc main() i32 {\nvar x i64 = 10\n_ = x / 0\nreturn 0\n}\n";
    for (name, src, needle, line) in [
        ("oob.vex", oob_src, "out of bounds", "5"),
        ("div0.vex", div0_src, "division by zero", "4"),
    ] {
        must(std::fs::write(dir.0.join(name), src), "write");
        let bin = name.replace(".vex", "");
        let b = must(
            Command::new(vex)
                .args(["build", "--release", "--lang=en", name, "-o", &bin])
                .current_dir(&dir.0)
                .output(),
            "build panic",
        );
        assert!(b.status.success(), "{b:?}");
        let r = observe(
            Command::new(vex)
                .args(["run", "--release", "--lang=en", name])
                .current_dir(&dir.0),
            b"",
        );
        let a = observe(Command::new(format!("./{bin}")).current_dir(&dir.0), b"");
        assert_eq!(r, a, "{name}");
        assert_eq!(r.code, Some(1), "{r:?}");
        assert!(r.stderr.contains(needle), "{r:?}");
        assert!(r.stderr.contains(&format!("--> {name}:{line}:")), "{r:?}");
    }
}

/// ตรวจว่าแคชบัฟเฟอร์ของ `@arena` ที่ไม่ใช่ `zero_on_free`:
/// 1) ล้างค่าเก่าเป็นศูนย์ทุกครั้งที่เข้า scope ใหม่
/// 2) บังคับขนาด `size` เดิมอย่างเคร่งครัดแม้เคยแคชบัฟเฟอร์ที่ใหญ่กว่า
/// 3) ไม่กระทบ `@arena(..., zero_on_free)` ทั้ง JIT และ AOT
#[test]
fn cached_arena_rezeros_and_enforces_exact_capacity() {
    let dir = TempDir::new("arena_cache");
    let vex = env!("CARGO_BIN_EXE_vex");

    let zero_src = r#"package main
use std/io
func dirty_big() {
    @arena(32KB) {
        var a []u8 = arena_alloc(32768)
        for var i usize = 0; i < 32768; i += 1 {
            a[i] = 99
        }
    }
}
func check_small() i64 {
    @arena(8KB) {
        var b []u8 = arena_alloc(8192)
        var sum i64 = 0
        for var i usize = 0; i < 8192; i += 1 {
            sum += i64(b[i])
        }
        b[0] = 77
        b[8191] = 88
        return sum
    }
}
func check_secret() i64 {
    @arena(8KB, zero_on_free) {
        var s []u8 = arena_alloc(64)
        var sum i64 = 0
        for var i usize = 0; i < 64; i += 1 {
            sum += i64(s[i])
            s[i] = 42
        }
        return sum
    }
}
func main() i32 {
    dirty_big()
    var total i64 = 0
    for var rep i64 = 0; rep < 20; rep += 1 {
        total += check_small()
        total += check_secret()
    }
    io.println(total)
    return 0
}
"#;
    let file = "cache.vex";
    must(std::fs::write(dir.0.join(file), zero_src), "write");
    let built = must(
        Command::new(vex)
            .args(["build", "--release", "--lang=en", file, "-o", "cache"])
            .current_dir(&dir.0)
            .output(),
        "build cache",
    );
    assert!(built.status.success(), "{built:?}");
    let run = observe(
        Command::new(vex)
            .args(["run", "--release", "--lang=en", file])
            .current_dir(&dir.0),
        b"",
    );
    let bin = observe(Command::new("./cache").current_dir(&dir.0), b"");
    assert_eq!(run.code, Some(0), "{run:?}");
    assert_eq!(run, bin, "JIT vs AOT");
    assert_eq!(run.stdout, "0\n");

    let cap_src = r#"package main
func main() i32 {
    @arena(32KB) {
        var a []u8 = arena_alloc(32768)
        a[0] = 1
    }
    @arena(8KB) {
        var b []u8 = arena_alloc(8193)
        b[0] = 2
    }
    return 0
}
"#;
    let cap_file = "cap.vex";
    must(std::fs::write(dir.0.join(cap_file), cap_src), "write");
    let built = must(
        Command::new(vex)
            .args(["build", "--release", "--lang=en", cap_file, "-o", "cap"])
            .current_dir(&dir.0)
            .output(),
        "build cap",
    );
    assert!(built.status.success(), "{built:?}");
    let run = observe(
        Command::new(vex)
            .args(["run", "--release", "--lang=en", cap_file])
            .current_dir(&dir.0),
        b"",
    );
    let bin = observe(Command::new("./cap").current_dir(&dir.0), b"");
    assert_eq!(run, bin, "cap JIT vs AOT");
    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(run.stderr.contains("arena capacity exceeded"), "{run:?}");
}

/// ตรวจ widening load fusion (`u8`/`i8`/`u16`/`i16`/`u32`/`i32` จาก slice/`str`)
/// และ unsigned constant `div`/`rem` (`umulhi` magic multiply) ให้ตรงกันทั้ง dev, release JIT และ AOT
#[test]
fn widening_loads_and_magic_unsigned_div_match_dev_and_release() {
    let dir = TempDir::new("l1_opts");
    let vex = env!("CARGO_BIN_EXE_vex");

    let src = r#"package main
use std/io
func check_div(n u64) {
    var max_u64 u64 = 18446744073709551615
    io.println(
        n / u64(3), " ", n % u64(3), " ",
        n / u64(7), " ", n % u64(7), " ",
        n / u64(26), " ", n % u64(26), " ",
        n / u64(95), " ", n % u64(95), " ",
        n / u64(10000), " ", n % u64(10000), " ",
        n / max_u64, " ", n % max_u64
    )
}
func main() i32 {
    @arena(4KB) {
        var bu []u8 = arena_alloc(2)
        bu[0] = u8(255)
        bu[1] = u8(127)
        var bi []i8 = arena_alloc(2)
        bi[0] = i8(-5)
        bi[1] = i8(42)
        var hu []u16 = arena_alloc(1)
        hu[0] = u16(50000)
        var hi []i16 = arena_alloc(1)
        hi[0] = i16(-1234)
        var wu []u32 = arena_alloc(1)
        wu[0] = u32(3000000000)
        var wi []i32 = arena_alloc(1)
        wi[0] = i32(-70000)
        s := "AZ"
        io.println(
            usize(bu[0]), " ", i64(bu[1]), " ",
            i64(bi[0]), " ", i64(bi[1]), " ",
            u64(hu[0]), " ", i64(hi[0]), " ",
            u64(wu[0]), " ", i64(wi[0]), " ",
            usize(s[0]), " ", i64(s[1])
        )
    }
    var near_max u64 = 18446744073709551614
    var full_max u64 = 18446744073709551615
    check_div(u64(0))
    check_div(u64(641))
    check_div(u64(1234567890123456789))
    check_div(near_max)
    check_div(full_max)
    return 0
}
"#;
    let file = "l1.vex";
    must(std::fs::write(dir.0.join(file), src), "write");
    let built = must(
        Command::new(vex)
            .args(["build", "--release", "--lang=en", file, "-o", "l1"])
            .current_dir(&dir.0)
            .output(),
        "build l1",
    );
    assert!(built.status.success(), "{built:?}");

    let dev = observe(
        Command::new(vex)
            .args(["run", "--lang=en", file])
            .current_dir(&dir.0),
        b"",
    );
    let rel_jit = observe(
        Command::new(vex)
            .args(["run", "--release", "--lang=en", file])
            .current_dir(&dir.0),
        b"",
    );
    let rel_bin = observe(Command::new("./l1").current_dir(&dir.0), b"");
    assert_eq!(dev.code, Some(0), "{dev:?}");
    assert_eq!(rel_jit, dev, "release JIT vs dev");
    assert_eq!(rel_bin, dev, "release AOT vs dev");
    assert_eq!(
        dev.stdout,
        concat!(
            "255 127 -5 42 50000 -1234 3000000000 -70000 65 90\n",
            "0 0 0 0 0 0 0 0 0 0 0 0\n",
            "213 2 91 4 24 17 6 71 0 641 0 641\n",
            "411522630041152263 0 176366841446208112 5 47483380389363722 17 12995451474983755 64 123456789012345 6789 0 1234567890123456789\n",
            "6148914691236517204 2 2635249153387078802 0 709490156681136600 14 194176253407468964 34 1844674407370955 1614 0 18446744073709551614\n",
            "6148914691236517205 0 2635249153387078802 1 709490156681136600 15 194176253407468964 35 1844674407370955 1615 1 0\n",
        )
    );
}

/// ตรวจว่า `vex build --release` (LLVM) คืนผลตรงกับ `vex run --release` (Cranelift) และ dev
/// ทั้ง float NaN/sat-cast, shift masking, slice range UTF-8, `MIN / -1` panic, `os.args()`,
/// `Result[void, str]` และ fail-closed เมื่อ `VEX_CLANG` ชี้ไปไฟล์ที่ไม่มีจริง
#[test]
fn release_llvm_matches_cranelift_and_dev_across_features() {
    let dir = TempDir::new("llvm_parity");
    let vex = env!("CARGO_BIN_EXE_vex");

    let prog = r#"package main
use std/io
use std/os
use std/text
func run_checks() Result[void, str] {
    var z f64 = 0.0
    nan := z / z
    io.println(nan == nan, " ", nan != nan, " ", nan < 1.0, " ", nan > 1.0)
    var big f64 = 1000000000000.0
    var neg f64 = -1000000000000.0
    io.println(i32(big), " ", i32(neg), " ", u32(neg), " ", i8(300.0))
    var x i64 = 1
    var sh i64 = 65
    var hi u64 = 0x8000000000000000
    io.println(x << sh, " ", hi >> u64(64))
    s := "กขค"
    io.println(s[0:3], " ", text.utf8_byte_len(s[3:9]))
    args := os.args()
    io.println(args.len, " ", args[1])
    return Ok()
}
func main() Result[void, str] {
    run_checks()?
    return Ok()
}
"#;
    let file = "llvm_par.vex";
    must(std::fs::write(dir.0.join(file), prog), "write");
    let built = must(
        Command::new(vex)
            .args(["build", "--release", "--lang=en", file, "-o", "llvm_par"])
            .current_dir(&dir.0)
            .output(),
        "vex build --release",
    );
    assert!(built.status.success(), "{built:?}");

    let dev = observe(
        Command::new(vex)
            .args(["run", "--lang=en", file, "--", "alpha"])
            .current_dir(&dir.0),
        b"",
    );
    let rel_jit = observe(
        Command::new(vex)
            .args(["run", "--release", "--lang=en", file, "--", "alpha"])
            .current_dir(&dir.0),
        b"",
    );
    let rel_bin = observe(
        Command::new("./llvm_par").arg("alpha").current_dir(&dir.0),
        b"",
    );
    assert_eq!(dev.code, Some(0), "{dev:?}");
    assert_eq!(rel_jit.code, Some(0), "{rel_jit:?}");
    assert_eq!(rel_bin.code, Some(0), "{rel_bin:?}");
    // ตัดชื่อ argv[0] ออกก่อนเทียบเพราะ path ของ `vex run` กับ `./llvm_par` ต่างกัน
    let drop_argv0 = |s: &str| s.lines().take(4).collect::<Vec<_>>().join("\n");
    assert_eq!(drop_argv0(&rel_jit.stdout), drop_argv0(&dev.stdout));
    assert_eq!(drop_argv0(&rel_bin.stdout), drop_argv0(&dev.stdout));
    assert!(rel_bin.stdout.contains("alpha"), "{rel_bin:?}");

    // ตรวจ panic: ตัดกลางอักษร UTF-8 และ signed MIN / -1
    let utf8_panic =
        "package main\nfunc main() i32 {\ns := \"กข\"\nvar i usize = 1\n_ = s[i:3]\nreturn 0\n}\n";
    let min_div = "package main\nfunc main() i32 {\nvar a i64 = -9223372036854775808\nvar b i64 = -1\n_ = a / b\nreturn 0\n}\n";
    for (name, src, needle, line) in [
        ("utf8p.vex", utf8_panic, "UTF-8", "5"),
        ("mindiv.vex", min_div, "overflow", "5"),
    ] {
        must(std::fs::write(dir.0.join(name), src), "write");
        let bin = name.replace(".vex", "");
        let b = must(
            Command::new(vex)
                .args(["build", "--release", "--lang=en", name, "-o", &bin])
                .current_dir(&dir.0)
                .output(),
            "build panic",
        );
        assert!(b.status.success(), "{b:?}");
        let r = observe(
            Command::new(vex)
                .args(["run", "--release", "--lang=en", name])
                .current_dir(&dir.0),
            b"",
        );
        let a = observe(Command::new(format!("./{bin}")).current_dir(&dir.0), b"");
        assert_eq!(r, a, "{name}");
        assert_eq!(r.code, Some(1), "{r:?}");
        assert!(r.stderr.contains(needle), "{r:?}");
        assert!(r.stderr.contains(&format!("--> {name}:{line}:")), "{r:?}");
    }

    // ตรวจ fail-closed เมื่อ VEX_CLANG ไม่มีอยู่จริง
    let missing = must(
        Command::new(vex)
            .env("VEX_CLANG", "/nonexistent/vex-clang")
            .args(["build", "--release", "--lang=en", file, "-o", "nope"])
            .current_dir(&dir.0)
            .output(),
        "vex build missing clang",
    );
    assert!(!missing.status.success());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("E0402"), "{stderr}");
}
