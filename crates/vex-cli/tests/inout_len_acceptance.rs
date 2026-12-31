//! อ่าน `a.len` คู่กับ `inout a` ในการเรียกเดียวกัน (`D-043`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_inoutlen_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn vex(&self, args: &[&str]) -> Output {
        must(
            Command::new(env!("CARGO_BIN_EXE_vex"))
                .args(args)
                .current_dir(&self.0)
                .output(),
            "run vex",
        )
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn must<T, E: std::fmt::Display>(res: Result<T, E>, what: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `stmt` อยู่ใน `main` ที่มี `a = [7, 8, 0, 0]`, `p.s = a`, `q.len = 3` และ `x = 3`
fn program(stmt: &str) -> String {
    format!(
        r#"package main
use std/io
type P struct {{
    x i64
    s []i64
}}
type Q struct {{
    len usize
}}
func set(inout a []i64, n usize) {{
    a[0] = i64(n)
}}
func rev(n usize, inout a []i64) {{
    a[0] = i64(n)
}}
func cell(inout x i64, n usize) {{
    x = i64(n)
}}
func cut(inout a []i64, n usize) usize {{
    a = a[0:2]
    return n * 10 + a.len
}}
func shrink(inout a []i64) usize {{
    a = a[0:1]
    return 9
}}
func view(inout a []i64, b []i64) {{
    a[0] = b[0]
}}
func val(inout a []i64, v i64) {{
    a[0] = v
}}
func field(inout p P, v i64) {{
    p.x = v
}}
func named(inout q Q, n usize) {{
    q.len = n + 1
}}
func add(inout x i64, v i64) {{
    x += v
}}
func name(inout s str, n usize) {{
    s = "z"
    io.println(n)
}}
func take(move a []i64, n usize) {{
    io.println(n)
}}
func each(inout r [][]i64, n usize) {{
    io.println(n)
}}
func drop_rows(inout r [][]i64) usize {{
    r = r[0:1]
    return 0
}}
func id(n usize) usize {{
    return n
}}
func x_index() usize {{
    return 1
}}
// `a` ที่เป็นพารามิเตอร์ `inout` อยู่แล้ว
func pass(inout a []i64) {{
    set(inout a, a.len + 1)
}}
func main() {{
    @arena(1024) {{
        var a []i64 = arena_alloc(4)
        a[0] = 7
        a[1] = 8
        var p = P {{ x: 1, s: a }}
        var q = Q {{ len: 3 }}
        var x i64 = 3
        var s str = "abc"
        var rows [][]i64 = arena_alloc(2)
        rows[0] = a
        rows[1] = a[0:3]
        {stmt}
    }}
}}
"#
    )
}

#[test]
fn length_is_read_before_the_call() {
    let dir = TempDir::new("ok");
    for (stmt, want) in [
        ("set(inout a, a.len)\nio.println(a[0])", "4\n"),
        ("rev(a.len, inout a)\nio.println(a[0])", "4\n"),
        ("set(inout a, a.len - 1)\nio.println(a[0])", "3\n"),
        ("set(inout a, id(a.len) * 2)\nio.println(a[0])", "8\n"),
        ("set(inout a, a[1:3].len)\nio.println(a[0])", "2\n"),
        ("cell(inout a[1], a.len)\nio.println(a[1])", "4\n"),
        ("set(inout p.s, p.s.len)\nio.println(a[0])", "4\n"),
        ("each(inout rows, rows[x_index()].len)", "3\n"),
        ("pass(inout a)\nio.println(a[0])", "5\n"),
        ("name(inout s, s.len)\nio.println(s)", "3\nz\n"),
        // ฟังก์ชันย่อ `a` แต่ `n` ยังเป็นความยาวก่อนเรียก
        ("io.println(cut(inout a, a.len), \" \", a.len)", "42 2\n"),
    ] {
        must(std::fs::write(dir.0.join("a.vex"), program(stmt)), "write");
        let run = dir.vex(&["run", "a.vex"]);
        assert_eq!(text(&run.stdout), want, "{stmt}: {}", text(&run.stderr));
        let built = dir.vex(&["build", "--release", "a.vex", "-o", "a.bin"]);
        assert!(built.status.success(), "{stmt}: {}", text(&built.stderr));
        let out = must(Command::new(dir.0.join("a.bin")).output(), "run binary");
        assert_eq!(text(&out.stdout), want, "release {stmt}");
    }
}

#[test]
fn everything_else_still_conflicts() {
    let dir = TempDir::new("reject");
    for stmt in [
        "set(inout a, shrink(inout a))",
        "set(inout a, a.len + shrink(inout a))",
        "each(inout rows, rows[drop_rows(inout rows)].len)",
        "view(inout a, a)",
        "view(inout a, a[1:2])",
        "val(inout a, a[1])",
        "set(inout a, a.len + usize(a[1]))",
        "field(inout p, p.x)",
        "add(inout x, x)",
        // ฟิลด์ที่บังเอิญชื่อ `len` ไม่ใช่ความยาว
        "named(inout q, q.len)",
        "take(move a, a.len)",
        "@scope { spawn set(inout a, a.len) }",
        "@scope {\nspawn set(inout a, 1)\ncell(inout x, a.len)\n}",
    ] {
        must(std::fs::write(dir.0.join("a.vex"), program(stmt)), "write");
        let out = dir.vex(&["check", "a.vex"]);
        let log = text(&out.stdout) + &text(&out.stderr);
        assert!(!out.status.success(), "accepted: {stmt}");
        assert!(log.contains("E0204"), "{stmt}: {log}");
    }
}

/// ความยาวเดิมหลังย่อ slice ต้องไม่ทำให้อ่านเกินขอบเขตได้
#[test]
fn stale_length_is_still_bounds_checked() {
    let dir = TempDir::new("bounds");
    let src = r#"package main
func last(inout a []i64, n usize) i64 {
    a = a[0:1]
    return a[n - 1]
}
func main() i32 {
    @arena(1024) {
        var a []i64 = arena_alloc(4)
        a[0] = 1
        return i32(last(inout a, a.len))
    }
}
"#;
    must(std::fs::write(dir.0.join("a.vex"), src), "write");
    for args in [&["run", "a.vex"][..], &["run", "--release", "a.vex"][..]] {
        let out = dir.vex(args);
        let log = text(&out.stderr);
        assert!(
            log.contains("E0910") && log.contains("out of bounds"),
            "{log}"
        );
    }
}
