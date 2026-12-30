//! Acceptance tests ของ `BUG-028`/`BUG-029`: ค่าจาก `@arena` ชั้นในหลุดออกไปผ่านชื่ออื่นของหน่วยความจำชั้นนอก
//! และ slice ที่เก็บของหลายอายุปนกันต้องใช้ได้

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
        let dir = std::env::temp_dir().join(format!("vex_bug028_{}_{name}", std::process::id()));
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

/// `o` และ `one` อยู่ใน arena ชั้นนอก; `body` ทำงานใน arena ชั้นใน
fn nested(body: &str) -> String {
    format!(
        r#"package main
use std/collections
use std/io
use std/os

type P struct {{
    b []str
}}

type Q struct {{
    b []str
    s str
}}

type W struct {{
    n [][]str
}}

type E enum {{
    None
    Some([]str)
}}

func id(b []str) []str {{ return b }}
func wrap(b []str) Result[[]str, str] {{ return Ok(b) }}
func put(inout b []str, s str) {{ b[0] = s }}
func set(inout a []str, b []str) {{ a = b }}
func row(n [][]str) []str {{ return n[0] }}
func pull(inout t []str, n [][]str) {{ t = n[0] }}
func keep(inout n [][]str, b []str) {{ n[0] = b }}

pub func main() i32 {{
    @arena(4096) {{
        var o []str = arena_alloc(2)
        o[0] = "old"
        var one str = "one"
        @arena(1024) {{
            {body}
        }}
        io.println(o[0], " ", one)
    }}
    return 0
}}
"#
    )
}

#[test]
fn rejects_storing_inner_arena_values_through_any_alias() {
    let dir = TempDir::new("alias");
    let fresh = "var c []str = arena_alloc(1)";
    for body in [
        "o[0] = NEW".to_string(),
        "c := o\n c[0] = NEW".to_string(),
        "var c []str = o\n c[0] = NEW".to_string(),
        "c := o[0:1]\n c[0] = NEW".to_string(),
        "c := o\n d := c\n d[0] = NEW".to_string(),
        format!("{fresh}\n c = o\n c[0] = NEW"),
        format!("{fresh}\n if true {{ c = o }}\n c[0] = NEW"),
        format!("{fresh}\n if one == \"x\" {{ io.println(one) }} else {{ c = o }}\n c[0] = NEW"),
        "p := P { b: o }\n p.b[0] = NEW".to_string(),
        format!("{fresh}\n var p P = P {{ b: c }}\n p.b = o\n p.b[0] = NEW"),
        "p := &one\n unsafe { *p = NEW }".to_string(),
        "p := &o\n unsafe { (*p)[0] = NEW }".to_string(),
        "c := id(o)\n c[0] = NEW".to_string(),
        "id(o)[0] = NEW".to_string(),
        "match wrap(o) {\n Ok(c) { c[0] = NEW }\n Err(e) { io.println(e) }\n }".to_string(),
        "e := E.Some(o)\n match e {\n Some(c) { c[0] = NEW }\n None { io.println() }\n }"
            .replace("io.println()", "io.println(\"\")"),
        "var c []str = o\n put(inout c, NEW)".to_string(),
        format!("{fresh}\n set(inout c, o)\n c[0] = NEW"),
        "var n [][]str = arena_alloc(1)\n n[0] = o\n n[0][0] = NEW".to_string(),
        "var n [][]str = arena_alloc(1)\n m := n\n n[0] = o\n m[0][0] = NEW".to_string(),
        "var n [][]str = arena_alloc(1)\n keep(inout n, o)\n n[0][0] = NEW".to_string(),
        "a := os.args()\n a[0] = NEW".to_string(),
        // ของชั้นนอกที่เก็บปนกับของชั้นในยังเขียนทะลุไปไม่ได้
        "var n [][]str = arena_alloc(2)\n n[0] = o\n n[1] = arena_alloc(1)\n n[0][0] = NEW".to_string(),
        "var n [][]str = arena_alloc(1)\n n[0] = o\n r := row(n)\n r[0] = NEW".to_string(),
        "var n [][]str = arena_alloc(1)\n n[0] = o\n var r []str = arena_alloc(1)\n pull(inout r, n)\n r[0] = NEW"
            .to_string(),
        "var ps []P = arena_alloc(1)\n ps[0].b = o\n ps[0].b[0] = NEW".to_string(),
        // เขียนผ่านฟิลด์ของ struct ที่ห่อ `n` อยู่ คือเขียนลง `n` ตัวเดิม
        "var n [][]str = arena_alloc(1)\n w := W{n: n}\n w.n[0] = o\n n[0][0] = NEW".to_string(),
        "var c []str = arena_alloc(1)\n p := &c\n unsafe { *p = o }\n c[0] = NEW".to_string(),
        "var t str = \"\"\n p := &t\n unsafe { *p = NEW }\n o[0] = t".to_string(),
        "var c []str = o[1:]\n put(inout c[0:1], NEW)".to_string(),
        // รอบที่สองของลูปเห็นสิ่งที่รอบแรกตั้งไว้
        format!("{fresh}\n for var i i64 = 0; i < 2; i = i + 1 {{\n c[0] = NEW\n c = o\n }}"),
        "var s str = \"\"\n for var i i64 = 0; i < 2; i = i + 1 {\n o[0] = s\n s = NEW\n }"
            .to_string(),
    ] {
        dir.expect_error(&nested(&body.replace("NEW", "arena_str(\"new\")")), "E0209");
    }
    let err = dir.expect_error(&nested("c := o\n c[0] = arena_str(\"new\")"), "E0209");
    assert!(
        err.contains("`c`, which points to memory that outlives"),
        "{err}"
    );
}

#[test]
fn accepts_writes_that_stay_inside_their_arena() {
    let dir = TempDir::new("ok");
    let new = "arena_str(\"new\")";
    for (body, stdout) in [
        ("c := o\n c[0] = \"static\"".to_string(), "static one\n"),
        (
            format!(
                "var c []str = arena_alloc(1)\n c[0] = {new}\n d := c\n d[0] = {new}\n put(inout c, d[0])\n io.println(d[0])"
            ),
            "new\nold one\n",
        ),
        // `BUG-029`: เก็บ slice ชั้นนอกและชั้นในไว้ด้วยกันได้ และเขียนลงตัวชั้นในได้
        (
            format!(
                "var i []str = arena_alloc(1)\n var n [][]str = arena_alloc(3)\n n[0] = o\n n[1] = i\n m := n\n m[2] = i\n i[0] = {new}\n io.println(n[2][0], n[0][0])"
            ),
            "newold\nold one\n",
        ),
        (
            format!(
                "var ps []Q = arena_alloc(2)\n ps[0].b = o\n ps[1].s = {new}\n io.println(ps[1].s, ps[0].b[0])"
            ),
            "newold\nold one\n",
        ),
        // `c` ถูกชี้ไปที่อื่นก่อนเขียน จึงไม่ถึง `o` แล้ว
        (
            format!("var c []str = o\n c = arena_alloc(1)\n c[0] = {new}\n io.println(c[0])"),
            "new\nold one\n",
        ),
        // ตัวแปร `str` เก็บค่าในตัวเอง การเขียนทับจึงไม่ถึงค่าเดิม
        (
            format!(
                "var s str = one\n s = {new}\n var p P = P {{ b: arena_alloc(1) }}\n p.b[0] = s\n io.println(p.b[0], o[1])"
            ),
            "new\nold one\n",
        ),
        (
            format!(
                "var v Vec[str] = collections.vec_new(1)\n for var i i64 = 0; i < 2; i = i + 1 {{\n v.push(o[0])\n v.push({new})\n }}\n io.println(v.len())"
            ),
            "4\nold one\n",
        ),
    ] {
        dir.expect_output(&nested(&body), stdout);
    }
}

#[test]
fn rejects_storing_local_references_in_caller_memory() {
    let dir = TempDir::new("local");
    for body in ["b[0] = &x", "c := b\n c[0] = &x", "c := b[0:1]\n c[0] = &x"] {
        dir.expect_error(
            &format!("package main\nfunc f(b []*mut i64) {{\n var x i64 = 5\n {body}\n}}\nfunc main() i32 {{ return 0 }}\n"),
            "E0209",
        );
    }
}

#[test]
fn secrets_written_through_one_alias_taint_the_others() {
    let dir = TempDir::new("taint");
    let secret = |body: &str| {
        format!(
            "package main\nfunc main() i32 {{\n @arena(256) {{\n var buf []u8 = arena_alloc(4)\n var other []u8 = arena_alloc(4)\n @arena(64, zero_on_free) {{\n key := arena_str(\"token\")\n {body}\n }}\n }}\n return 0\n}}\n"
        )
    };
    for body in [
        "c := buf\n c[0] = key[0]\n _ = dbg(buf[0])",
        "c := buf\n buf[0] = key[0]\n _ = dbg(c[0])",
        "for var i i64 = 0; i < 2; i = i + 1 {\n _ = dbg(other[0])\n other[0] = key[0]\n }",
    ] {
        dir.expect_error(&secret(body), "E0221");
    }
    let out = dir.run("check", &secret("_ = dbg(buf[0])\n buf[0] = key[0]"));
    assert!(out.status.success(), "{}", text(&out.stderr));
}
