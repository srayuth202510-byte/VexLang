//! Acceptance tests ของ `D-038`: `'a'`, `0o755` และ `op=`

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
        let dir = std::env::temp_dir().join(format!("vex_literals_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn run(&self, command: &str, src: &str) -> Output {
        let path = self.0.join("case.vex");
        must(std::fs::write(&path, src), "write file");
        vex(&[command, path_str(&path)])
    }

    fn expect_error(&self, src: &str, code: &str) -> String {
        let out = self.run("check", src);
        let err = text(&out.stderr);
        assert!(!out.status.success(), "must be rejected: {src}");
        assert!(err.contains(code), "expected {code}, got: {err}\n{src}");
        err
    }

    fn expect_output(&self, src: &str, stdout: &str) {
        let out = self.run("run", src);
        assert!(out.status.success(), "{}\n{src}", text(&out.stderr));
        assert_eq!(text(&out.stdout), stdout, "{src}");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `main` ที่มี `body` อยู่ใน `@arena` พร้อมฟังก์ชันช่วยที่พิมพ์ลำดับการเรียก
fn program(body: &str) -> String {
    format!(
        r#"package main

use std/io

type P struct {{
    n i32
    b []i32
}}

func at(i usize) usize {{
    io.println("at")
    return i
}}

func val(n i32) i32 {{
    io.println("val")
    return n
}}

func bump(inout x i32) i32 {{
    x = 100
    return 1
}}

func same[T](a T, b T) T {{
    return a
}}

func fail() Result[i32, str] {{
    return Err("stop")
}}

func add(inout x i32) Result[i32, str] {{
    x += fail()?
    return Ok(x)
}}

func main() i32 {{
    @arena(1024) {{
        var b []i32 = arena_alloc(3)
        b[0] = 10
        b[1] = 20
{body}
    }}
    return 0
}}
"#
    )
}

#[test]
fn byte_literals_are_u8_values() {
    let dir = TempDir::new("bytes");
    for (body, stdout) in [
        (
            "s := \"a-ก\"\nio.println(s[0] == 'a', ' ' == s[1], '-' == s[1])",
            "truefalsetrue\n",
        ),
        ("x := 'A'\nio.println(x + 1, \" \", i32('z'))", "66 122\n"),
        (
            "io.println('\\n', \" \", '\\r', \" \", '\\t', \" \", '\\0', \" \", '\\\\', \" \", '\\'', \" \", '\"', \" \", '\\xfF')",
            "10 13 9 0 92 39 34 255\n",
        ),
        ("io.println('9' - '0', \" \", 'a' ^ 0x20)", "9 65\n"),
        // `1` ตามชนิดของ `'a'`
        ("io.println(same('a', 1))", "97\n"),
        // ขึ้นบรรทัดใหม่หลัง `'a'` จบคำสั่งเหมือน literal อื่น
        ("var c = 'a'\nc = 'b'\nio.println(c)", "98\n"),
    ] {
        dir.expect_output(&program(body), stdout);
    }
    let out = dir.run(
        "run",
        &program("_ = dbg('a')\n_ = dbg('\\n')\n_ = dbg('\\x1b')\n_ = dbg('\"')"),
    );
    let err = text(&out.stderr);
    for label in ["'a'", "'\\n'", "'\\x1b'", "'\"'"] {
        assert!(err.contains(label), "missing {label}: {err}");
    }
}

#[test]
fn bad_byte_literals_say_what_to_write() {
    let dir = TempDir::new("bad_bytes");
    for (body, code, hint) in [
        ("x := 'ก'", "E0103", "3 bytes"),
        ("x := 'ก'", "E0103", "`\"ก\"`"),
        ("x := 'ab'", "E0103", "2 bytes"),
        ("x := ''", "E0103", "empty byte literal"),
        ("x := 'a", "E0103", "unclosed byte literal"),
        ("x := '\\", "E0103", "unclosed byte literal"),
        ("x := '\\q'", "E0103", "invalid byte escape `\\q`"),
        ("x := '\\x4'", "E0103", "invalid byte escape"),
        ("x := '\\x+4'", "E0103", "invalid byte escape"),
        ("x := '\\u{41}'", "E0103", "invalid byte escape"),
        ("var x i32 = 'a'", "E0202", "u8"),
        ("x := i32(1)\n_ = x == 'a'", "E0202", "u8"),
    ] {
        let err = dir.expect_error(&program(body), code);
        assert!(err.contains(hint), "expected {hint}: {err}");
    }
}

#[test]
fn octal_needs_its_own_prefix() {
    let dir = TempDir::new("octal");
    dir.expect_output(
        &program("io.println(0o755, \" \", 0o7_7, \" \", 0o0, \" \", 0, \" \", 10, \" \", 0.5, \" \", 1_000)"),
        "493 63 0 0 10 0.5 1000\n",
    );
    for (literal, hint) in [
        ("0755", "write `755`, or `0o755` for octal"),
        ("0_755", "`0o755`"),
        ("0089", "write `89`"),
        ("00", "write `0`"),
        ("064KB", "`64`"),
        ("0o8", "invalid octal literal `0o8`"),
        ("0o", "empty octal literal"),
        ("0O7", "`O7`"),
        ("0o7777777777777777777777", "exceeds u64"),
    ] {
        let err = dir.expect_error(&program(&format!("x := {literal}")), "E0104");
        assert!(err.contains(hint), "{literal}: expected {hint}: {err}");
    }
    let err = dir.expect_error(&program("x := 0089"), "E0104");
    assert!(!err.contains("0o89"), "`89` is not octal: {err}");
}

#[test]
fn compound_assignment_matches_the_long_form() {
    let dir = TempDir::new("compound");
    for op in [
        "+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", "+%", "-%", "*%",
    ] {
        for (ty, a, b) in [
            ("i32", 77, 3),
            ("u8", 9, 2),
            ("u8", 100, 2),
            ("i64", 1000, 7),
        ] {
            let src = program(&format!(
                "var x {ty} = {a}\nvar y {ty} = {a}\nx {op}= {b}\ny = y {op} {b}\nio.println(x == y, \" \", x != {a})"
            ));
            dir.expect_output(&src, "true true\n");
        }
    }
    for (body, stdout) in [
        ("var x f64 = 1.5\nx *= 2.0\nx += 1\nio.println(x)", ""),
        ("var x i32 = 2\nx *= 3 + 4\nio.println(x)", "14\n"),
        ("var x u8 = 250\nx +%= 10\nio.println(x)", "4\n"),
        ("var x i32 = 5\nx -= -1\nio.println(x)", "6\n"),
        (
            "var p = P { n: 1, b: b }\np.n += 4\np.b[1] -= 5\nio.println(p.n, \" \", b[1])",
            "5 15\n",
        ),
        ("q := &b[1]\nunsafe { *q += 2 }\nio.println(b[1])", "22\n"),
        (
            "var t i32 = 0\nfor var i i32 = 0; i < 4; i += 1 {\nt += i\n}\nio.println(t)",
            "6\n",
        ),
        (
            "var i i32 = 0\nfor i += 2; i < 9; i *= 2 {\n}\nio.println(i)",
            "16\n",
        ),
        // ตำแหน่งถูกหาครั้งเดียว ก่อนฝั่งขวา
        ("b[at(1)] += val(5)\nio.println(b[1])", "at\nval\n25\n"),
        // ค่าเดิมถูกอ่านก่อนฝั่งขวา เหมือน `x = x + y`
        (
            "var x i32 = 5\nx += bump(inout x)\nvar y i32 = 5\ny = y + bump(inout y)\nio.println(x, \" \", y)",
            "6 6\n",
        ),
        (
            "var x i32 = 7\nmatch add(inout x) {\nOk(v) { io.println(v) }\nErr(e) { io.println(e, x) }\n}",
            "stop7\n",
        ),
    ] {
        if stdout.is_empty() {
            // ตัวเลขทศนิยมไม่รับ literal จำนวนเต็ม เหมือน `x = x + 1`
            dir.expect_error(&program(body), "E0202");
        } else {
            dir.expect_output(&program(body), stdout);
        }
    }
}

#[test]
fn compound_assignment_keeps_every_check() {
    let dir = TempDir::new("checks");
    for (body, code) in [
        ("x := 1\nx += 1", "E0205"),
        ("var x u8 = 1\nx += 300", "E0202"),
        ("var x u8 = 1\nvar y i32 = 1\nx += y", "E0202"),
        ("var x str = \"a\"\nx += \"b\"", "E0202"),
        ("var x bool = true\nx &= true", "E0202"),
        ("var x f64 = 1.0\nx %= 2.0", "E0202"),
        ("nope += 1", "E0201"),
        ("b[\"0\"] += 1", "E0202"),
        ("_ += 1", "E0151"),
        ("1 += 1", "E0151"),
        ("val(1) += 1", "E0151"),
        ("var x i32 = 1\nvar y i32 = (x += 1)", "E0151"),
        ("var x i32 = 1\nx++", "E0151"),
        ("var x bool = true\nx &&= true", "E0151"),
        ("var q = &b[0]\n*q += 1", "E0210"),
    ] {
        let err = dir.expect_error(&program(body), code);
        assert_eq!(
            err.matches("error[").count(),
            1,
            "one error expected: {err}"
        );
    }
    let secret = "@arena(64, zero_on_free) {\nvar k []i32 = arena_alloc(1)\nvar x i32 = 1\nx += k[0]\n_ = dbg(x)\n}";
    dir.expect_error(&program(secret), "E0221");
    for body in [
        "var x u8 = 250\nx += 10\nio.println(x)",
        "var x i32 = 1\nx /= b[2]\nio.println(x)",
        "b[at(3)] += 1",
    ] {
        let out = dir.run("run", &program(body));
        assert!(!out.status.success(), "must panic: {body}");
        assert!(text(&out.stderr).contains("E0910"), "{}", text(&out.stderr));
    }
}

#[test]
fn moves_in_the_place_happen_once() {
    let dir = TempDir::new("moves");
    let src = r#"package main

use std/collections
use std/io

func first(move v Vec[i32]) usize {
    return usize(v.len()) - 1
}

func main() i32 {
    @arena(256) {
        var b []i32 = arena_alloc(2)
        var v Vec[i32] = collections.vec_new(1)
        v.push(7)
        b[first(move v)] += 5
        io.println(b[0])
    }
    return 0
}
"#;
    dir.expect_output(src, "5\n");
    let twice = src.replace("io.println(b[0])", "_ = v.len()");
    dir.expect_error(&twice, "E0208");
}

#[test]
fn formatter_keeps_the_new_forms() {
    let dir = TempDir::new("fmt");
    let path = dir.0.join("case.vex");
    let messy = "package main\n\nfunc main() i32 {\n    var x i32=0o17\n    x+=-1\n    x<<=2\n    x+%=i32('a')\n    for var i i32 = 0; i<3; i+=1 {\n        x-=i\n    }\n    return x\n}\n";
    let clean = "package main\n\nfunc main() i32 {\n    var x i32 = 0o17\n    x += -1\n    x <<= 2\n    x +%= i32('a')\n    for var i i32 = 0; i < 3; i += 1 {\n        x -= i\n    }\n    return x\n}\n";
    must(std::fs::write(&path, messy), "write file");
    let out = vex(&["fmt", path_str(&path)]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let got = must(std::fs::read_to_string(&path), "read file");
    let shown = if got == messy { text(&out.stdout) } else { got };
    assert_eq!(shown, clean);
}

/// `-1 ^ a` ต้องใช้ชนิดของ `a` เหมือน `1 ^ a` และ `a ^ -1` (`BUG-035`)
#[test]
fn negative_literals_take_the_type_of_the_other_side() {
    let dir = TempDir::new("negative_lhs");
    let decl = "var a i8 = 5\nvar u u8 = 5\nvar f f32 = 2.0\n";
    for (expr, stdout) in [
        ("-1 ^ a", "-6\n"),
        ("-1 + a", "4\n"),
        ("-128 ^ a", "-123\n"),
        ("-1 < a", "true\n"),
        ("-1 == a", "false\n"),
        ("- -1 ^ a", "4\n"),
        ("~-1 | a", "5\n"),
        ("-1.5 * f", "-3.0\n"),
        // ไม่มีชนิดให้ตาม จึงเป็น `i64` เหมือนเดิม
        ("-1 ^ 5", "-6\n"),
    ] {
        dir.expect_output(&program(&format!("{decl}io.println({expr})")), stdout);
    }
    for (expr, message) in [
        ("-129 ^ a", "does not fit in `i8`"),
        ("-1 ^ u", "type mismatch"),
        ("-1 * f", "type mismatch"),
        ("-1 + 1.5", "type mismatch"),
    ] {
        let err = dir.expect_error(&program(&format!("{decl}io.println({expr})")), "E0202");
        assert!(err.contains(message), "{expr}: {err}");
    }
}
