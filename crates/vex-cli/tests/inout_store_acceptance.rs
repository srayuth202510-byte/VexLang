//! Acceptance tests ของ `D-033`/`D-034`: เก็บค่าจากพารามิเตอร์อื่นลงใน slice หรือผ่าน pointer ต้องประกาศ `inout`
//! และการส่งช่วงของ slice เป็น `inout`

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
            std::env::temp_dir().join(format!("vex_inout_store_{}_{name}", std::process::id()));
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

/// `call` ทำงานใน arena ชั้นใน โดย `o` อยู่ชั้นนอก ส่วน `s` และ `i` อยู่ชั้นใน
fn program(funcs: &str, call: &str) -> String {
    format!(
        r#"package main
use std/collections
use std/io
use std/os

type P struct {{
    b []str
    s str
}}

type E enum {{
    None
    Two([]str, str)
}}

{funcs}

pub func main() i32 {{
    @arena(4096) {{
        var o []str = arena_alloc(3)
        o[0] = "c"
        o[1] = "a"
        o[2] = "b"
        @arena(1024) {{
            s := arena_str("new")
            var i []str = arena_alloc(3)
            i[0] = s
            {call}
        }}
        io.println(o[0], o[1], o[2])
    }}
    return 0
}}
"#
    )
}

#[test]
fn storing_another_parameter_needs_inout() {
    let dir = TempDir::new("reject");
    for func in [
        "func f(b []str, s str) { b[0] = s }",
        "func f(b []str, a []str) { b[0] = a[0] }",
        "func f(b []str, s str) { c := b[0:1]\n c[0] = s }",
        "func f(b []str, s str) { var t []str = b\n g(inout t, s) }\nfunc g(inout b []str, s str) { b[0] = s }",
        "func f(b []str, s str) { c := id(b)\n c[0] = s }\nfunc id(b []str) []str { return b }",
        "func f(b []str, a []str) { b[0] = first(a) }\nfunc first(a []str) str { return a[0] }",
        "func f(b []str, s str) { p := &b[0]\n unsafe { *p = s } }",
        "func f(b []str, s str) { p := &b\n unsafe { (*p)[0] = s } }",
        "func f(p *mut str, s str) { unsafe { *p = s } }",
        "func f(b []str, s str) { var t str = \"\"\n p := &t\n unsafe { *p = s }\n b[0] = t }",
        "func f(p P, s str) { p.b[0] = s }",
        "func f(p P) { p.b[0] = p.s }",
        "func f(p P) { q := p\n q.b[0] = q.s }",
        "func f(b []str, s str) { q := P { b: b, s: s }\n q.b[0] = q.s }",
        "func f(e E) { match e {\n Two(b, s) { b[0] = s }\n None { io.println(\"\") }\n } }",
        "func f(inout a []str, b []str, s str) { a = b\n a[0] = s }",
        "func f(b []str, s str) { var c []str = b\n for var i i64 = 0; i < 2; i = i + 1 {\n b[1] = c[0]\n c = keep(s, b)\n } }\nfunc keep(s str, b []str) []str { return b }\nfunc h(b []str, s str) { b[0] = s }",
        "func f(b []str, s str) { var t str = \"\"\n for var i i64 = 0; i < 2; i = i + 1 {\n b[0] = t\n t = s\n } }",
        "func f(b []str, s str) { var t str = \"\"\n if b.len > usize(1) { t = \"x\" } else { t = s }\n b[0] = t }",
        "func f(n [][]str) { n[0][0] = n[1][0] }",
        "func f(s str) { a := os.args()\n a[0] = s }",
        "func f[T](b []T, s T) { b[0] = s }\nfunc g(b []str, s str) { f(b, s) }",
        // ฟังก์ชันอื่นหยิบคนละส่วนของ struct เดียวกันมาให้
        "func f(p P) { c := slice_of(p)\n c[0] = text_of(p) }\nfunc slice_of(p P) []str { return p.b }\nfunc text_of(p P) str { return p.s }",
        "func f(b []str, s str) { var t str = \"\"\n set(inout t, s)\n b[0] = t }\nfunc set(inout t str, s str) { t = s }",
        // ค่าผ่าน slice ชั่วคราวในฟังก์ชันก่อน แล้วอ่านกลับด้วยอีกชื่อ
        "func f(b []str, s str) {\n @arena(64) {\n var x []str = arena_alloc(1)\n y := x\n x[0] = s\n b[0] = y[0]\n }\n }",
        "func f(b []str, s str) {\n @arena(64) {\n var n [][]str = arena_alloc(1)\n m := n\n n[0] = b\n m[0][0] = s\n }\n }",
        "func f(b []str, s str) {\n var v Vec[str] = collections.vec_new(1)\n v.push(s)\n match v.get(0) {\n Ok(t) { b[0] = t }\n Err(e) { io.println(e) }\n }\n }",
    ] {
        let err = dir.expect_error(&program(func, ""), "E0209");
        assert!(
            err.contains("requires `inout")
                || err.contains("whole program")
                || err.contains("outlives"),
            "{err}"
        );
    }
}

#[test]
fn inout_moves_the_check_to_the_caller() {
    let dir = TempDir::new("caller");
    let put = "func put(inout b []str, s str) { b[0] = s }";
    dir.expect_error(&program(put, "put(inout o, s)"), "E0209");
    dir.expect_error(&program(put, "put(o, \"x\")"), "E0204");
    dir.expect_output(
        &program(
            put,
            "put(inout i, s)\n put(inout o, \"x\")\n io.println(i[0])",
        ),
        "new\nxab\n",
    );
}

#[test]
fn inout_pointers_are_checked_at_the_call() {
    let dir = TempDir::new("pointer");
    let set = "func set(inout p *mut str, s str) { unsafe { *p = s } }";
    dir.expect_error(&program(set, "var q = &o[0]\n set(inout q, s)"), "E0209");
    dir.expect_output(
        &program(set, "var q = &o[0]\n set(inout q, \"x\")\n var r = &i[1]\n set(inout r, s)\n io.println(i[1])"),
        "new\nxab\n",
    );
}

#[test]
fn passes_ranges_as_inout() {
    let dir = TempDir::new("range");
    let funcs = "func fill[T](inout b []T, v T) { for var k usize = 0; k < b.len; k = k + usize(1) { b[k] = v } }\nfunc two(inout a []str, b []str) { a[0] = b[0] }\nfunc txt(inout s str) { s = \"\" }\nfunc drop_it(inout b []str) { b = b[1:] }";
    dir.expect_output(
        &program(
            funcs,
            "var n []i64 = arena_alloc(4)\n fill(inout n[1:3], 7)\n fill(inout n[1:][2:], 5)\n io.println(n[0], n[1], n[2], n[3])\n fill(inout o[1:], \"x\")\n fill(inout i[0:1], s)\n drop_it(inout o[0:2])\n io.println(o.len, i[0])\n o[1] = \"y\"\n two(inout o[0:1], o[1:])\n io.println(o[0], o[1])",
        ),
        "0775\n3new\nyy\nyyx\n",
    );
    for (call, code) in [
        ("fill(inout o[1:], s)", "E0209"),
        ("two(inout o[0:2], o[1:])", "E0204"),
        ("c := o\n fill(inout c[0:1], \"x\")", "E0205"),
        ("var t str = \"abc\"\n txt(inout t[0:1])", "E0205"),
        ("fill(inout o[0:true], \"x\")", "E0202"),
    ] {
        dir.expect_error(&program(funcs, call), code);
    }
    dir.expect_error(
        &program(
            &format!("{funcs}\nfunc f(b []str) {{ fill(inout b[0:1], \"x\") }}"),
            "",
        ),
        "E0205",
    );
}

#[test]
fn everyday_functions_do_not_need_inout() {
    let dir = TempDir::new("accept");
    for (funcs, call, stdout) in [
        // สลับ, เรียงลำดับ และคัดลอกภายใน slice เดียวกัน
        (
            "func f(b []str) { t := b[0]\n b[0] = b[1]\n b[1] = t\n c := b[1:]\n c[0] = b[2] }",
            "f(o)",
            "abb\n",
        ),
        (
            "func f(b []str) { b[0] = \"\"\n b[1] = \"-\" }",
            "f(o)",
            "-b\n",
        ),
        (
            "func f(b []str, k str) bool { for var i usize = 0; i < b.len; i = i + usize(1) {\n if b[i] == k { return true }\n }\n return false }",
            "io.println(f(o, s), f(o, \"a\"))",
            "falsetrue\ncab\n",
        ),
        (
            "func f(b []u8, s str, n []i64) { b[0] = s[0]\n n[0] = i64(s.len) }",
            "var b []u8 = arena_alloc(1)\n var n []i64 = arena_alloc(1)\n f(b, s, n)\n io.println(b[0], \" \", n[0])",
            "110 3\ncab\n",
        ),
        // slice ชั่วคราวของฟังก์ชันเองเก็บค่าจากพารามิเตอร์หลายตัวได้
        (
            "func f(a str, b str, rows []str) {\n @arena(256) {\n var t []str = arena_alloc(3)\n t[0] = a\n t[1] = b\n t[2] = rows[0]\n t[0] = t[1]\n u := t\n u[1] = a\n var n [][]str = arena_alloc(2)\n n[0] = rows\n n[1] = t\n io.println(t[0], t[1], t[2], n[0][1])\n }\n }",
            "f(\"1\", s, o)",
            "new1ca\ncab\n",
        ),
        // ฟิลด์ `str` ที่มาจาก `b` ไม่ทำให้ slice ของฟังก์ชันเองกลายเป็นของ `b`
        (
            "func f(b []str, k str) {\n @arena(64) {\n q := P { b: arena_alloc(1), s: b[0] }\n q.b[0] = k\n io.println(q.b[0], q.s)\n }\n }",
            "f(o, s)",
            "newc\ncab\n",
        ),
        // struct ที่ห่อ `b` ไว้ยังชี้ `b` ตัวเดิม
        (
            "func f(b []str) { w := P { b: b, s: \"\" }\n w.b[0] = b[1] }",
            "f(o)",
            "aab\n",
        ),
        (
            "func f(p P) { p.b[0] = p.b[1] }",
            "f(P { b: o, s: s })",
            "aab\n",
        ),
        (
            "func f(b []str) { var c []str = b\n g(inout c) }\nfunc g(inout b []str) { b[0] = b[2] }",
            "f(o)",
            "bab\n",
        ),
    ] {
        dir.expect_output(&program(funcs, call), stdout);
    }
}

#[test]
fn suggested_edit_inserts_inout_before_the_parameter() {
    let dir = TempDir::new("edit");
    let src = "package main\nfunc put(b []str, s str) { b[0] = s }\nfunc main() i32 { return 0 }\n";
    let path = dir.0.join("case.vex");
    must(std::fs::write(&path, src), "write file");
    let out = text(&vex(&["check", path_str(&path), "--format=json"]).stdout);
    let at = src.find("b []str").unwrap_or(0);
    assert!(
        out.contains(&format!(
            "\"byte_start\":{at},\"byte_end\":{at}}},\"replacement\":\"inout \""
        )),
        "{out}"
    );
}
