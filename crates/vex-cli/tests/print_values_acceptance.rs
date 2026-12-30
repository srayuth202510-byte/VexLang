//! Acceptance tests ของการพิมพ์หลายค่าและ `text.from_utf8` (`D-029`), ทศนิยม (`D-031`) รวมถึง `BUG-026`/`BUG-027`

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn path_str(path: &Path) -> &str {
    match path.to_str() {
        Some(s) => s,
        None => panic!("non-UTF-8 path"),
    }
}

fn must<T>(res: std::io::Result<T>, what: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

fn vex(args: &[&str]) -> Output {
    must(
        Command::new(env!("CARGO_BIN_EXE_vex")).args(args).output(),
        "failed to run vex",
    )
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_print_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, src: &str) -> PathBuf {
        let path = self.0.join("case.vex");
        must(std::fs::write(&path, src), "write file");
        path
    }

    /// คืนผลจาก JIT และ AOT ตามลำดับ
    fn run_both(&self, src: &str) -> [Output; 2] {
        let file = self.write(src);
        let bin = file.with_extension("bin");
        let built = vex(&["build", path_str(&file), "-o", path_str(&bin)]);
        assert!(built.status.success(), "build: {}", text(&built.stderr));
        let aot = must(Command::new(&bin).output(), "run built binary");
        [vex(&["run", path_str(&file)]), aot]
    }

    /// ทั้งสอง backend ต้องสำเร็จและพิมพ์ตรงกับที่คาดทุกไบต์
    fn expect_output(&self, src: &str, stdout: &str, stderr: &str) {
        for (name, out) in ["JIT", "AOT"].iter().zip(self.run_both(src)) {
            assert_eq!(text(&out.stdout), stdout, "{name} stdout");
            assert_eq!(text(&out.stderr), stderr, "{name} stderr");
            assert_eq!(out.status.code(), Some(0), "{name} exit code");
        }
    }

    fn expect_error(&self, src: &str, code: &str) -> String {
        let out = vex(&["check", path_str(&self.write(src))]);
        let err = text(&out.stderr);
        assert!(!out.status.success(), "must be rejected: {src}");
        assert!(err.contains(code), "expected {code}, got: {err}");
        err
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn program(body: &str) -> String {
    format!(
        "package main\nuse std/io\nuse std/text\n\npub func main() i32 {{\n{body}\n    return 0\n}}\n"
    )
}

#[test]
fn prints_every_integer_width_and_bool_identically() {
    let dir = TempDir::new("scalars");
    dir.expect_output(
        &program(
            r#"
    io.println(i8(-128), " ", i16(-32768), " ", i32(-2147483648), " ", isize(-1))
    var low i64 = -9223372036854775808
    var high u64 = 18446744073709551615
    var huge usize = 18446744073709551615
    io.println(low, " ", high, " ", huge)
    io.println(u8(200), " ", u16(65535), " ", u32(4294967295), " ", 0)
    io.println(true, false)
    io.println(1 < 2)
"#,
        ),
        "-128 -32768 -2147483648 -1\n\
         -9223372036854775808 18446744073709551615 18446744073709551615\n\
         200 65535 4294967295 0\n\
         truefalse\n\
         true\n",
        "",
    );
}

#[test]
fn prints_many_values_without_separators_to_the_right_stream() {
    let dir = TempDir::new("streams");
    dir.expect_output(
        &program(
            r#"
    io.print("(", 1, ")", true)
    io.print("|")
    io.println("ไทย=", 2, "")
    io.println("")
    io.eprint("e", 3, false, "\n")
"#,
        ),
        "(1)true|ไทย=2\n\n",
        "e3false\n",
    );
}

#[test]
fn evaluates_all_values_left_to_right_before_printing() {
    let dir = TempDir::new("order");
    let helpers = r#"
func note(n i64) i64 {
    io.print("<", n, ">")
    return n
}

func div(a i64, b i64) i64 {
    return a / b
}
"#;
    dir.expect_output(
        &(program("    io.println(\"start \", note(1), \" \", note(2))") + helpers),
        "<1><2>start 1 2\n",
        "",
    );
    let failing = program("    io.println(\"partial \", 7, div(1, 0))") + helpers;
    for (name, out) in ["JIT", "AOT"].iter().zip(dir.run_both(&failing)) {
        assert!(!out.status.success(), "{name} must fail");
        assert_eq!(text(&out.stdout), "", "{name} printed a partial line");
    }
}

#[test]
fn rejects_values_that_cannot_be_printed() {
    let dir = TempDir::new("reject");
    for body in [
        "var h SlotMap[i64] = slotmap_new(1)\n io.println(h.Insert(1))",
        "var h SlotMap[i64] = slotmap_new(1)\n io.println(\"a\", h.Get(h.Insert(1)))",
        "io.println(io.print(\"a\"))",
        "io.print()",
        "@arena(64) {\n var b []u8 = arena_alloc(4)\n io.eprint(b)\n }",
    ] {
        dir.expect_error(&program(body), "E0202");
    }
    let err = dir.expect_error(&program("    io.println(\"a\", io.print(\"b\"))"), "E0202");
    assert!(err.contains(":6:21"), "must point at the value: {err}");
    dir.expect_error(
        &program("    var n i64 = 1\n    io.println(inout n)"),
        "E0204",
    );
}

/// `buf` = "aกé" (1 + 3 + 2 ไบต์) ตามด้วยไบต์ผิด 0xFF
const BUFFER: &str = r#"
    @arena(4096) {
        var buf []u8 = arena_alloc(7)
        buf[0] = 97
        buf[1] = 224
        buf[2] = 184
        buf[3] = 129
        buf[4] = 195
        buf[5] = 169
        buf[6] = 255
"#;

#[test]
fn from_utf8_checks_range_and_encoding() {
    let dir = TempDir::new("utf8");
    let show = r#"
func show(buf []u8, start usize, end usize) {
    @arena(256) {
        match text.from_utf8(buf, start, end) {
            Ok(s) { io.println("ok:", s, ":", s.len) }
            Err(msg) { io.println("err:", msg) }
        }
    }
}
"#;
    let body = format!(
        "{BUFFER}
        show(buf, 0, 6)
        show(buf, 1, 4)
        show(buf, 7, 7)
        show(buf, 0, 2)
        show(buf, 2, 4)
        show(buf, 0, 7)
        show(buf, 3, 2)
        show(buf, 0, 8)
        show(buf, 8, 8)
        show(buf, 0, 18446744073709551615)
        show(buf, 18446744073709551615, 1)
    }}"
    );
    dir.expect_output(
        &(program(&body) + show),
        "ok:aกé:6\n\
         ok:ก:3\n\
         ok::0\n\
         err:invalid utf-8\n\
         err:invalid utf-8\n\
         err:invalid utf-8\n\
         err:byte range out of bounds\n\
         err:byte range out of bounds\n\
         err:byte range out of bounds\n\
         err:byte range out of bounds\n\
         err:byte range out of bounds\n",
        "",
    );
}

#[test]
fn from_utf8_copies_so_later_writes_do_not_change_the_text() {
    let dir = TempDir::new("copy");
    let src = format!(
        "package main\nuse std/io\nuse std/text\n\nfunc main() Result[void, str] {{{BUFFER}
        s := text.from_utf8(buf, 0, 4)?
        buf[0] = 255
        buf[1] = 255
        io.println(s, text.is_valid_utf8(s))
    }}
    return Ok()
}}\n"
    );
    dir.expect_output(&src, "aกtrue\n", "");
}

#[test]
fn from_utf8_stops_when_the_arena_is_full() {
    let dir = TempDir::new("full");
    let src = program(
        r#"
    @arena(8) {
        var buf []u8 = arena_alloc(8)
        match text.from_utf8(buf, 0, 8) {
            Ok(_) { io.println("ok") }
            Err(_) { io.println("err") }
        }
    }
"#,
    );
    for (name, out) in ["JIT", "AOT"].iter().zip(dir.run_both(&src)) {
        assert!(!out.status.success(), "{name} must fail");
        assert_eq!(text(&out.stdout), "", "{name} stdout");
        assert!(
            text(&out.stderr).contains("arena capacity exceeded"),
            "{name}: {}",
            text(&out.stderr)
        );
    }
}

#[test]
fn from_utf8_follows_arena_rules() {
    let dir = TempDir::new("arena");
    // นอก @arena
    dir.expect_error(
        &(program("") + "func f(b []u8) bool {\n    return text.from_utf8(b, 0, 0).is_ok\n}\n"),
        "E0202",
    );
    // ผลลัพธ์หลุดออกจาก arena ทั้งแบบ Result และแบบแกะแล้ว
    let escape = "func f(b []u8) Result[str, str] {\n    @arena(64) {\n";
    dir.expect_error(
        &(program("") + escape + "        return text.from_utf8(b, 0, 0)\n    }\n}\n"),
        "E0209",
    );
    dir.expect_error(
        &(program("")
            + escape
            + "        s := text.from_utf8(b, 0, 0)?\n        return Ok(s)\n    }\n}\n"),
        "E0209",
    );
    // `buf` ธรรมดาที่คัดลอกลง arena ลับ
    dir.expect_error(
        &(program("")
            + "func f(b []u8) {\n    @arena(64, zero_on_free) {\n        _ = dbg(text.from_utf8(b, 0, 0))\n    }\n}\n"),
        "E0221",
    );
    // arena ลับ และข้อมูลลับที่คัดลอกลง arena ธรรมดา
    dir.expect_error(
        &program(
            "@arena(64, zero_on_free) {\n var b []u8 = arena_alloc(1)\n match text.from_utf8(b, 0, 1) {\n Ok(s) { _ = dbg(s) }\n Err(_) {}\n }\n }",
        ),
        "E0221",
    );
    dir.expect_error(
        &program(
            "@arena(64, zero_on_free) {\n var b []u8 = arena_alloc(1)\n @arena(64) {\n match text.from_utf8(b, 0, 1) {\n Ok(s) { _ = dbg(s) }\n Err(_) {}\n }\n }\n }",
        ),
        "E0221",
    );
}

#[test]
fn bug026_arena_str_keeps_the_secret_taint_in_a_plain_arena() {
    let dir = TempDir::new("bug026");
    let nested = |arg: &str| {
        program(&format!(
            "@arena(64, zero_on_free) {{\n secret := arena_str(\"token\")\n @arena(64) {{\n copy := arena_str({arg})\n _ = dbg(copy)\n _ = secret.len\n }}\n }}"
        ))
    };
    dir.expect_error(&nested("secret"), "E0221");
    // ข้อความที่ไม่ใช่ข้อมูลลับยังใช้ `dbg` ได้
    let out = vex(&["check", path_str(&dir.write(&nested("\"plain\"")))]);
    assert!(out.status.success(), "{}", text(&out.stderr));
}

#[test]
fn prints_floats_in_the_documented_form() {
    let dir = TempDir::new("floats");
    dir.expect_output(
        &program(
            r#"
    z := 0.0
    io.println(1.0, " ", 7.0 / 2.0, " ", -0.5, " ", -z)
    io.println(0.1 + 0.2, " ", f32(0.1), " ", f32(16777216.0))
    io.println(9999999999999998.0, " ", 10000000000000000.0, " ", 0.0001, " ", 0.00001)
    io.println(1.0 / z, " ", -1.0 / z, " ", z / z)
    io.eprint(2.5, true, 3, "\n")
"#,
        ),
        "1.0 3.5 -0.5 -0.0\n\
         0.30000000000000004 0.1 16777216.0\n\
         9999999999999998.0 1e+16 0.0001 1e-05\n\
         inf -inf NaN\n",
        "2.5true3\n",
    );
}

/// กำลังของ 2 ทั้งช่วง (จุดที่วิธีหาหลักสั้นสุดมักเพี้ยน) และค่ากระจายทั่วไป: JIT ต้องตรงกับ AOT และอ่านกลับได้ค่าเดิม
#[test]
fn floats_match_between_backends_and_read_back_exactly() {
    let dir = TempDir::new("float_parity");
    let [jit, aot] = dir.run_both(&program(
        r#"
    var up f64 = 1.0
    var down f64 = 1.0
    for var i i64 = 0; i < 1075; i = i + 1 {
        io.println(up, " ", down)
        up = up * 2.0
        down = down / 2.0
    }
    var x f64 = 1.1
    var small f32 = 1.1
    for var i i64 = 0; i < 1500; i = i + 1 {
        io.println(x, " ", small, " ", f32(x))
        x = x * 1.37
        small = small * f32(0.93)
    }
"#,
    ));
    for (name, out) in [("JIT", &jit), ("AOT", &aot)] {
        assert_eq!(out.status.code(), Some(0), "{name}: {}", text(&out.stderr));
    }
    let (jit, aot) = (text(&jit.stdout), text(&aot.stdout));
    assert_eq!(jit.lines().count(), 1075 + 1500);
    for (j, a) in jit.lines().zip(aot.lines()) {
        assert_eq!(j, a, "JIT and AOT disagree");
    }
    assert_eq!(jit.len(), aot.len());

    let (mut up, mut down) = (1.0_f64, 1.0_f64);
    for line in jit.lines().take(1075) {
        let read: Vec<f64> = line.split(' ').filter_map(|v| v.parse().ok()).collect();
        assert_eq!(read, [up, down], "{line}");
        up *= 2.0;
        down /= 2.0;
    }
}

#[test]
fn bug027_dbg_shows_the_same_exact_float_in_both_backends() {
    let dir = TempDir::new("bug027");
    let body = r#"
    z := 0.0
    _ = dbg(1234567.5)
    _ = dbg(0.1 + 0.2)
    _ = dbg(f32(0.1))
    _ = dbg(z / z)
    _ = dbg(1.0)
"#;
    for (name, out) in ["JIT", "AOT"].iter().zip(dir.run_both(&program(body))) {
        let err = text(&out.stderr);
        let values: Vec<&str> = err
            .lines()
            .filter_map(|l| l.split_once(" = ").map(|(_, v)| v))
            .collect();
        assert_eq!(
            values,
            [
                "1234567.5 (f64)",
                "0.30000000000000004 (f64)",
                "0.1 (f32)",
                "NaN (f64)",
                "1.0 (f64)"
            ],
            "{name}: {err}"
        );
    }
}
