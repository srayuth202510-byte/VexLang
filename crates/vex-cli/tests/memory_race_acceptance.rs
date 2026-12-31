//! data race ตัดสินจากหน่วยความจำที่เข้าถึง ไม่ใช่จากชื่อตัวแปร (`D-045`, `05-concurrency.md` §3.2)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_memrace_{}_{name}", std::process::id()));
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

/// `body` อยู่ใน `main` ที่มี slice `a`, `c` แยกก้อนกัน และ `rows` ที่ถือทั้งสอง
fn program(body: &str) -> String {
    let body = body.replace("LOOP {", "for var i = 0; i < 3; i += 1 {");
    format!(
        r#"package main
use std/io
type Two struct {{
    xs []i64
    ys []i64
}}
func read(xs []i64) i64 {{
    return xs[0]
}}
func fill(xs []i64) i64 {{
    xs[0] = 7
    return 0
}}
func deep(xs []i64) i64 {{
    return fill(xs)
}}
func rec(xs []i64, n i64) i64 {{
    if n == 0 {{
        return fill(xs)
    }}
    return rec(xs, n - 1)
}}
func bump(inout xs []i64) i64 {{
    xs[0] += 1
    return 0
}}
func incr(inout x i64) i64 {{
    x += 1
    return 0
}}
func same(xs []i64) []i64 {{
    return xs
}}
func readtwo(t Two) i64 {{
    return t.xs[0]
}}
func readrows(r [][]i64) i64 {{
    return r[0][0]
}}
func swap(inout x []i64, inout y []i64) {{
    t := x
    x = y
    y = t
}}
func copy(inout d []i64, s []i64) {{
    d[0] = s[0]
}}
func work(ch Channel[[]i64]) i64 {{
    match ch.recv() {{
        Ok(b) {{
            b[0] += 1
            return b[0]
        }}
        Err(_) {{
            return 0
        }}
    }}
}}
func par(x []i64, inout y []i64) {{
    @scope {{
        spawn read(x)
        y[0] = 3
    }}
}}
func par2(x []i64, y []i64) {{
    @scope {{
        spawn fill(x)
        spawn read(y)
    }}
}}
func outer(x []i64, y []i64) {{
    par2(y, x)
}}
func partwo(t Two) {{
    @scope {{
        spawn fill(t.xs)
        spawn fill(t.ys)
    }}
}}
func parnum(inout x i64, inout y i64) {{
    @scope {{
        spawn incr(inout x)
        spawn incr(inout y)
    }}
}}
func main() {{
    @arena(4KB) {{
        var a []i64 = arena_alloc(8)
        var c []i64 = arena_alloc(8)
        var rows [][]i64 = arena_alloc(2)
        rows[0] = a
        rows[1] = c
        {body}
    }}
}}
"#
    )
}

fn check(dir: &TempDir, body: &str) -> (bool, String) {
    must(std::fs::write(dir.0.join("a.vex"), program(body)), "write");
    let out = dir.vex(&["check", "a.vex"]);
    (out.status.success(), text(&out.stdout) + &text(&out.stderr))
}

fn assert_rejected(name: &str, code: &str, bodies: &[&str]) {
    let dir = TempDir::new(name);
    let mut wrong = Vec::new();
    for body in bodies {
        let (ok, log) = check(&dir, body);
        let errors = log.matches("error[").count();
        if ok || errors != 1 || !log.contains(&format!("error[{code}]")) {
            wrong.push(format!("{body}\n=> {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// ชื่ออื่นของ slice ที่ task ใช้อยู่ ไม่ว่าได้มาทางใด
#[test]
fn another_name_for_borrowed_memory_is_rejected() {
    let writes = [
        ("var b = a", "b[0] = 3"),
        ("var b = a[0:4]", "b[0] = 3"),
        ("var b = same(a)", "b[0] = 3"),
        ("var b = Two { xs: a, ys: c }", "b.xs[0] = 3"),
        ("", "rows[0][0] = 3"),
        ("var p = &a[0]", "unsafe {\n*p = 3\n}"),
        (
            "var r Result[[]i64, str] = Ok(a)",
            "match r {\nOk(q) { q[0] = 1 }\nErr(_) {}\n}",
        ),
        ("var b = a", "bump(inout b)"),
        ("var b = a", "spawn bump(inout b)"),
        ("var b = a", "@scope {\nspawn bump(inout b)\n}"),
    ];
    let mut bodies: Vec<String> = writes
        .iter()
        .map(|(setup, write)| format!("{setup}\n@scope {{\nspawn read(a)\n{write}\n}}"))
        .collect();
    for body in [
        "var b = a\n@scope {\nspawn read(b)\na[0] = 3\n}",
        "var b = Two { xs: a, ys: c }\n@scope {\nspawn readtwo(b)\na[0] = 3\n}",
        "@scope {\nspawn readrows(rows)\na[0] = 3\n}",
        "var b = a\n@scope {\nspawn bump(inout a)\nspawn bump(inout b)\n}",
        "var b = a\n@scope {\nspawn bump(inout a)\nio.println(b[0])\n}",
        "var b = Two { xs: a, ys: a }\n@scope {\nspawn bump(inout b.xs)\nspawn bump(inout b.ys)\n}",
        // รอบถัดไปของลูป และ `defer` ของบล็อกข้างใน
        "var b = a\n@scope {\nLOOP {\nb[0] = i\nspawn read(a)\n}\n}",
        "@scope {\nLOOP {\nvar n []i64 = arena_alloc(1)\nrows[0] = n\nrows[0][0] = i\nspawn read(n)\n}\n}",
        "var b = a\n@scope {\nif a.len > 0 {\ndefer { b[0] = 1 }\nspawn read(a)\n}\n}",
    ] {
        bodies.push(body.to_string());
    }
    let bodies: Vec<&str> = bodies.iter().map(String::as_str).collect();
    assert_rejected("alias", "E0204", &bodies);
}

/// `fill` แก้ slice โดยหัวฟังก์ชันไม่ได้บอก (`D-033` ข้อ 2)
#[test]
fn writes_through_plain_parameters_are_seen() {
    assert_rejected(
        "plain",
        "E0204",
        &[
            "@scope {\nspawn fill(a)\nspawn fill(a)\n}",
            "@scope {\nspawn fill(a)\nspawn read(a)\n}",
            "@scope {\nspawn fill(a)\nio.println(a[0])\n}",
            "@scope {\nspawn read(a)\nfill(a)\n}",
            "@scope {\nspawn deep(a)\nspawn read(a)\n}",
            "@scope {\nspawn rec(a, 3)\nspawn read(a)\n}",
            "@scope {\nspawn fill(a[0:5])\nspawn fill(a[4:])\n}",
            "@scope {\nLOOP {\nspawn fill(a)\n}\n}",
        ],
    );
}

/// ฟังก์ชันที่ใช้สองพารามิเตอร์คนละ task รับหน่วยความจำก้อนเดียวกันไม่ได้
#[test]
fn callers_must_pass_distinct_memory_to_parallel_functions() {
    assert_rejected(
        "callers",
        "E0204",
        &[
            "var b = a\npar(a, inout b)",
            "par(a, inout a)",
            "par2(a, a)",
            "outer(a, a)",
            "var b = a\nouter(a, b)",
            "partwo(Two { xs: a, ys: a })",
            "var b = a\nparnum(inout a[0], inout b[0])",
            "swap(inout a, inout c)\npar(a, inout c)",
        ],
    );
}

#[test]
fn separate_memory_and_sequential_code_stay_allowed() {
    let dir = TempDir::new("ok");
    let mut wrong = Vec::new();
    for body in [
        "var b = a\n@scope {\nspawn read(a)\nspawn read(b)\n}",
        "@scope {\nspawn fill(a)\nc[0] = 3\nio.println(c[0], a.len)\n}\nfill(a)",
        "@scope {\nspawn read(a)\nc[0] = 3\n}",
        "@scope {\nspawn fill(a[0:4])\nspawn fill(a[4:])\n}",
        // เปลี่ยนแค่ตัวแปร ไม่ได้แก้ข้อมูล
        "var b = a\n@scope {\nspawn read(a)\nb = c\n}",
        "var b = Two { xs: a, ys: c }\n@scope {\nspawn bump(inout b.xs)\nspawn bump(inout b.ys)\n}",
        "partwo(Two { xs: a, ys: c })\npar2(a, c)\nouter(a, c)\nparnum(inout a[0], inout c[0])",
        // สลับบทบาทโดยไม่สลับตัวแปร
        "LOOP {\npar(a, inout c)\npar(c, inout a)\n}",
        "copy(inout a, c)\npar(c, inout a)",
        // แต่ละรอบจองของตัวเอง
        "@scope {\nLOOP {\nvar n []i64 = arena_alloc(1)\nn[0] = i\nspawn fill(n)\n}\n}",
        "@scope {\nvar ch Channel[[]i64] = chan_new(4)\nspawn work(ch)\nspawn work(ch)\nLOOP {\nvar n []i64 = arena_alloc(1)\nn[0] = i\nch.send(move n)\n}\nch.close()\n}",
        "LOOP {\n@scope {\nspawn fill(a)\n}\na[0] = i\n}",
        // ไม่มีงานขนาน จึงเหมือนเดิมทุกอย่าง
        "var b = a\ncopy(inout a, b)\nfill(a)\nfill(b)\nswap(inout a, inout c)\nb[0] = a[0]",
    ] {
        let (ok, log) = check(&dir, body);
        if !ok {
            wrong.push(format!("{body}\n=> {log}"));
            continue;
        }
        let run = dir.vex(&["run", "a.vex"]);
        if !run.status.success() {
            wrong.push(format!("run {body}\n=> {}", text(&run.stderr)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn the_message_names_both_places_and_the_writer() {
    let dir = TempDir::new("message");
    for (body, want) in [
        (
            "var b = a\n@scope {\nspawn read(a)\nb[0] = 3\n}",
            "`b[0]` may share memory with `a`",
        ),
        (
            "@scope {\nspawn fill(a)\nspawn read(a)\n}",
            "`fill` writes to `a`",
        ),
        ("par2(a, a)", "`par2` uses `a` and `a` in concurrent tasks"),
    ] {
        let (_, log) = check(&dir, body);
        assert!(log.contains(want), "{body}\n=> {log}");
    }
}
