//! Acceptance tests ของ `BUG-030`/`D-036`: `?` และ `match` ต้องไม่พา error ที่อยู่ใน `@arena` ออกจากฟังก์ชัน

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
        let dir =
            std::env::temp_dir().join(format!("vex_try_escape_{}_{name}", std::process::id()));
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

/// `body` คือเนื้อฟังก์ชัน `f() ret` ที่อยู่ใน `@arena` โดยมี `s` และ `buf` จองไว้แล้ว
fn program(funcs: &str, ret: &str, body: &str, main: &str) -> String {
    format!(
        r#"package main
use std/collections
use std/io
use std/text

type R struct {{
    a i64
    b i64
}}

type S struct {{
    m str
}}

type E enum {{
    None
    M(str)
}}

func fail(s str) Result[i64, str] {{ return Err(s) }}
func bytes(b []u8, k str) Result[R, str] {{ return Err("fixed") }}
{funcs}

func f() {ret} {{
    @arena(1024) {{
        s := arena_str("inner")
        var buf []u8 = arena_alloc(4)
        {body}
    }}
}}

pub func main() i32 {{
    @arena(1024) {{
        {main}
    }}
    return 0
}}
"#
    )
}

const TEXT: &str = "Result[i64, str]";

#[test]
fn rejects_arena_errors_leaving_through_try() {
    let dir = TempDir::new("reject");
    for (funcs, ret, body) in [
        ("", TEXT, "x := fail(s)?\n return Ok(x)"),
        ("", TEXT, "_ = fail(s)?\n return Ok(1)"),
        ("", TEXT, "r := fail(s)\n x := r?\n return Ok(x)"),
        ("", TEXT, "return Ok(fail(s)? + 1)"),
        ("", TEXT, "if fail(s)? > 0 { return Ok(1) }\n return Ok(2)"),
        ("", TEXT, "x := dbg(fail(s))?\n return Ok(x)"),
        ("", TEXT, "x := fail(s[1:])?\n return Ok(x)"),
        ("", TEXT, "var r Result[i64, str] = Err(s)\n return Ok(r?)"),
        ("", TEXT, "@arena(64) { _ = fail(s)? }\n return Ok(1)"),
        (
            "func set(inout r Result[i64, str], s str) { r = Err(s) }",
            TEXT,
            "var r Result[i64, str] = Ok(1)\n set(inout r, s)\n return Ok(r?)",
        ),
        (
            "func first(a []str) Result[i64, str] { return Err(a[0]) }",
            TEXT,
            "var a []str = arena_alloc(1)\n a[0] = s\n return Ok(first(a)?)",
        ),
        (
            "func g[T](v T) Result[i64, T] { return Err(v) }",
            TEXT,
            "return Ok(g(s)?)",
        ),
        (
            "func g(b []u8) Result[i64, []u8] { return Err(b) }",
            "Result[i64, []u8]",
            "return Ok(g(buf)?)",
        ),
        (
            "func g(s str) Result[i64, S] { return Err(S { m: s }) }",
            "Result[i64, S]",
            "return Ok(g(s)?)",
        ),
        (
            "func g(s str) Result[i64, E] { return Err(E.M(s)) }",
            "Result[i64, E]",
            "return Ok(g(s)?)",
        ),
        // ผ่าน pointer อาจได้ชนิดใดก็ได้ จึงปฏิเสธไว้ก่อน
        (
            "func g(p *mut u8) Result[i64, str] { return Err(\"fixed\") }",
            TEXT,
            "return Ok(g(&buf[0])?)",
        ),
        (
            "func g(p *mut i64) Result[i64, *mut i64] { return Err(p) }",
            "Result[i64, *mut i64]",
            "var v i64 = 1\n return Ok(g(&v)?)",
        ),
    ] {
        dir.expect_error(&program(funcs, ret, body, ""), "E0209");
    }
}

#[test]
fn match_and_return_follow_the_same_rule() {
    let dir = TempDir::new("match");
    for body in [
        "return fail(s)",
        "match fail(s) {\n Ok(v) { return Ok(v) }\n Err(e) { return Err(e) }\n }",
        "match fail(s) {\n Ok(v) { return Ok(v) }\n Err(e) { t := e\n return Err(t) }\n }",
    ] {
        dir.expect_error(&program("", TEXT, body, ""), "E0209");
    }
    dir.expect_error(
        &program(
            "func pick(b []u8) []u8 { return b[1:] }",
            "[]u8",
            "return pick(buf)",
            "",
        ),
        "E0209",
    );
    dir.expect_error(
        &program(
            "",
            "Result[str, str]",
            "match text.from_utf8(buf, 0, 1) {\n Ok(t) { return Ok(t) }\n Err(e) { return Err(e) }\n }",
            "",
        ),
        "E0209",
    );
}

#[test]
fn accepts_errors_that_do_not_live_in_the_arena() {
    let dir = TempDir::new("accept");
    let show = "match f() {\n Ok(v) { io.println(\"ok \", v) }\n Err(e) { other := arena_str(\"XXXXXXXX\")\n io.println(e, other.len) }\n }";
    for (body, stdout) in [
        ("return Ok(fail(\"lit\")?)", "lit8\n"),
        // `[]u8` กลายเป็น `str` ไม่ได้ ข้อความผิดพลาดจึงไม่ได้มาจาก `buf`
        ("return Ok(bytes(buf, \"k\")?.a)", "fixed8\n"),
        ("r := bytes(buf, \"k\")\n return Ok(r?.a)", "fixed8\n"),
        (
            "match bytes(buf, \"k\") {\n Ok(r) { return Ok(r.a) }\n Err(e) { return Err(e) }\n }",
            "fixed8\n",
        ),
        (
            "buf[0] = 255\n t := text.from_utf8(buf, 0, 1)?\n return Ok(i64(t.len))",
            "invalid utf-88\n",
        ),
        (
            "buf[0] = 255\n match text.from_utf8(buf, 0, 1) {\n Ok(t) { return Ok(i64(t.len)) }\n Err(e) { return Err(e) }\n }",
            "invalid utf-88\n",
        ),
        (
            "var m Map[str, str] = collections.map_new(2)\n return Ok(i64(m.get(s)?.len))",
            "key not found8\n",
        ),
        (
            "match fail(s) {\n Ok(v) { return Ok(v) }\n Err(e) { return Err(\"replaced\") }\n }",
            "replaced8\n",
        ),
        // `Err` ของพารามิเตอร์เป็นหน่วยความจำของผู้เรียก
        ("return Ok(7)", "ok 7\nouter\n"),
    ] {
        let main = if stdout.ends_with("outer\n") {
            format!(
                "{show}\n o := arena_str(\"outer\")\n match relay(o) {{\n Ok(v) {{ io.println(v) }}\n Err(e) {{ io.println(e) }}\n }}"
            )
        } else {
            show.to_string()
        };
        let relay =
            "func relay(s str) Result[i64, str] {\n @arena(64) {\n return Ok(fail(s)?)\n }\n}";
        dir.expect_output(&program(relay, TEXT, body, &main), stdout);
    }
}
