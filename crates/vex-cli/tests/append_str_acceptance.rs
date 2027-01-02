//! `Vec[u8]` เป็นตัวต่อข้อความที่ขยายได้ (`D-057`)

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_append_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn vex(&self, args: &[&str]) -> Output {
        self.run(Command::new(env!("CARGO_BIN_EXE_vex")).args(args))
    }

    fn run(&self, cmd: &mut Command) -> Output {
        must(cmd.current_dir(&self.0).output(), "run command")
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

const PRELUDE: &str = r#"package main
use std/collections
use std/fs
use std/io
use std/text
func fail() Result[i64, str] { return Err("stop") }
func add(inout v Vec[u8]) Result[i64, str] {
    v.append_str("a", fail()?)
    return Ok(0)
}
func show(v Vec[u8]) {
    for var i usize = 0; i < v.len(); i += 1 {
        match v.get(i) {
            Ok(b) { io.print(b, " ") }
            Err(e) { io.print(e) }
        }
    }
    io.println("")
}
func show_err(r Result[str, str]) {
    match r {
        Ok(s) { io.println("ok ", s) }
        Err(e) { io.println(e) }
    }
}
type Holder struct {
    v Vec[u8]
}
func read(v Vec[u8]) usize { return v.len() }
func eat(move v Vec[u8]) usize { return v.len() }
func takes_slice(b []u8) usize { return b.len }
func save(v Vec[u8]) usize {
    match fs.write_file("out", v) {
        Ok(n) { return n }
        Err(_) { return 0 }
    }
}
func first(_ u8, n usize) usize { return n }
func make(n i64) Vec[u8] {
    var v Vec[u8] = collections.vec_new(1)
    v.append_str("row ", n)
    return v
}
"#;

/// `body` อยู่ในฟังก์ชันที่คืน `Result[i64, str]`
fn program(body: &str) -> String {
    format!(
        r#"{PRELUDE}
func run() Result[i64, str] {{
    {body}
    return Ok(0)
}}
func main() i32 {{
    match run() {{
        Ok(_) {{ return 0 }}
        Err(e) {{
            io.println("err ", e)
            return 1
        }}
    }}
}}
"#
    )
}

/// รันทั้ง `vex run`, `vex build` และ `vex build --release` ในโฟลเดอร์ใหม่ แล้วให้ `after` ตรวจไฟล์ที่เขียน
fn check_all_with(name: &str, body: &str, expected: &str, after: impl Fn(&Path)) {
    for mode in ["run", "dev", "release"] {
        let dir = TempDir::new(&format!("{name}_{mode}"));
        must(
            std::fs::write(dir.0.join("main.vex"), program(body)),
            "write",
        );
        let out = if mode == "run" {
            dir.vex(&["run", "main.vex"])
        } else {
            let mut args = vec!["build", "main.vex", "-o", "app"];
            if mode == "release" {
                args.push("--release");
            }
            let built = dir.vex(&args);
            assert!(built.status.success(), "{mode}: {}", text(&built.stderr));
            dir.run(&mut Command::new(dir.0.join("app")))
        };
        assert_eq!(text(&out.stdout), expected, "{mode}: {}", text(&out.stderr));
        assert!(out.status.success(), "{mode}: {}", text(&out.stderr));
        after(&dir.0);
    }
}

fn check_all(name: &str, body: &str, expected: &str) {
    check_all_with(name, body, expected, |_| {});
}

/// ตรวจหลายโปรแกรมด้วย `vex check`; `None` คือต้องผ่าน ไม่งั้นต้องได้รหัสนี้รหัสเดียว
fn check_codes(name: &str, cases: &[(&str, Option<&str>)]) {
    let dir = TempDir::new(name);
    let mut wrong = Vec::new();
    for (body, want) in cases {
        must(
            std::fs::write(dir.0.join("main.vex"), program(body)),
            "write",
        );
        let out = dir.vex(&["check", "main.vex", "--format=json"]);
        let shown = text(&out.stdout) + &text(&out.stderr);
        let codes: Vec<&str> = shown
            .split("\"code\":\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect();
        let ok = match want {
            None => out.status.success() && codes.is_empty(),
            Some(code) => !codes.is_empty() && codes.iter().all(|c| c == code),
        };
        if !ok {
            wrong.push(format!("{body}\nwant {want:?}: {shown}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn bytes(s: &str) -> String {
    s.bytes().map(|b| format!("{b} ")).collect::<String>() + "\n"
}

#[test]
fn append_str_adds_text_numbers_and_bools() {
    let body = r#"var v Vec[u8] = collections.vec_new(4)
    v.append_str("row ", 7, "\n")
    show(v)
    var w Vec[u8] = collections.vec_new(4)
    w.append_str(-1, " ", 1.5, " ", true, " ", f32(0.1), u64(9223372036854775807) * 2)
    show(w)
    @arena(256) {
        s := arena_str(-1, " ", 1.5, " ", true, " ", f32(0.1), u64(9223372036854775807) * 2)
        var x Vec[u8] = collections.vec_new(4)
        x.append_str(s)
        show(x)
    }
    var t Vec[u8] = collections.vec_new(4)
    t.append_str("สวัสดี")
    t.append_str("")
    show(t)
    var n Vec[u8] = collections.vec_new(4)
    n.append_str(65)
    n.push(65)
    show(n)"#;
    let mixed = bytes("-1 1.5 true 0.118446744073709551614");
    let expected = [
        bytes("row 7\n"),
        mixed.clone(),
        mixed,
        bytes("สวัสดี"),
        bytes("65A"),
    ]
    .concat();
    check_all("kinds", body, &expected);
}

#[test]
fn append_str_grows_past_double() {
    let long: String = (0..1000u32)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let part = &long[..300];
    let body = format!(
        r#"var a Vec[u8] = collections.vec_new(0)
    a.append_str("{long}")
    show(a)
    var b Vec[u8] = collections.vec_new(1)
    b.append_str("{long}")
    show(b)
    var c Vec[u8] = collections.vec_new(2)
    c.append_str("{part}", "{part}", "{part}")
    c.push(33)
    show(c)"#
    );
    let expected = [bytes(&long), bytes(&long), bytes(&(part.repeat(3) + "!"))].concat();
    check_all("grow", &body, &expected);
}

#[test]
fn append_str_evaluates_before_writing() {
    let body = r#"var v Vec[u8] = collections.vec_new(1)
    v.push(65)
    v.push(66)
    match add(inout v) {
        Ok(_) { io.println("ok") }
        Err(e) { io.println(e, " ", v.len()) }
    }
    v.append_str(v.len(), v.pop()?)
    show(v)"#;
    check_all("order", body, &format!("stop 2\n{}", bytes("A266")));
}

#[test]
fn append_str_follows_the_container_rules() {
    let v = "var v Vec[u8] = collections.vec_new(1)\n    ";
    let with = |rest: &str| format!("{v}{rest}");
    let bodies = [
        (with("v.append_str()"), Some("E0202")),
        (
            with(
                "@arena(64) {\n        var b []u8 = arena_alloc(4)\n        v.append_str(b)\n    }",
            ),
            Some("E0202"),
        ),
        (
            with("var w Vec[u8] = collections.vec_new(1)\n    v.append_str(w)"),
            Some("E0202"),
        ),
        (
            "var n Vec[i64] = collections.vec_new(1)\n    n.append_str(\"a\")".to_string(),
            Some("E0202"),
        ),
        (
            "v := make(1)\n    v.append_str(\"a\")".to_string(),
            Some("E0205"),
        ),
        (
            with(
                "@scope {\n        t := spawn read(v)\n        v.append_str(\"a\")\n        io.println(t.join())\n    }",
            ),
            Some("E0204"),
        ),
        (with("v.append_str(eat(move v))"), Some("E0204")),
        (
            with(
                "@arena(64, zero_on_free) {\n        v.append_str(arena_str(\"key\"))\n    }\n    dbg(v.get(0))",
            ),
            Some("E0221"),
        ),
        (
            with("@arena(64) {\n        v.append_str(arena_str(\"a\", 1))\n    }\n    show(v)"),
            None,
        ),
        (
            with("v.append_str(v.len(), v.pop()?)\n    v.append_str(\"a\")"),
            None,
        ),
    ];
    let cases: Vec<(&str, Option<&str>)> = bodies.iter().map(|(b, c)| (b.as_str(), *c)).collect();
    check_codes("rules", &cases);

    let dir = TempDir::new("let_param");
    let src = format!(
        "{PRELUDE}\nfunc put(v Vec[u8]) {{ v.append_str(\"a\") }}\nfunc main() i32 {{ return 0 }}\n"
    );
    must(std::fs::write(dir.0.join("main.vex"), src), "write");
    let out = dir.vex(&["check", "main.vex", "--format=json"]);
    assert!(text(&out.stdout).contains("E0205"), "{}", text(&out.stdout));
}

fn file(dir: &Path, name: &str) -> Vec<u8> {
    must(std::fs::read(dir.join(name)), name)
}

#[test]
fn vec_bytes_reach_files_and_text() {
    let body = r#"var out Vec[u8] = collections.vec_new(1024)
    io.println(fs.write_file("empty", out)?)
    for var i i64 = 0; i < 2000; i += 1 {
        out.append_str("row ", i, "\n")
    }
    io.println(fs.write_file("report.txt", out)? == out.len())
    out.append_str("end")
    io.println(fs.write_file("more.txt", out)? == out.len())
    var t Vec[u8] = collections.vec_new(1)
    t.append_str("สวัสดี")
    @arena(256) {
        var unmade []Holder = arena_alloc(1)
        io.println(fs.write_file("unmade", unmade[0].v)?)
        io.println(text.from_utf8(t, 0, t.len())?)
        io.println(text.from_utf8(t, 3, 6)?)
        var b []u8 = arena_alloc(1)
        b[0] = 255
        show_err(text.from_utf8(t, 0, t.len() + 1))
        show_err(text.from_utf8(b, 0, 2))
        t.push(255)
        show_err(text.from_utf8(t, 0, t.len()))
        show_err(text.from_utf8(b, 0, 1))
    }"#;
    let rows: String = (0..2000).map(|i| format!("row {i}\n")).collect();
    let more = format!("{rows}end");
    let expected = "0\ntrue\ntrue\n0\nสวัสดี\nว\nbyte range out of bounds\nbyte range out of bounds\ninvalid utf-8\ninvalid utf-8\n";
    check_all_with("bytes", body, expected, |dir| {
        assert!(file(dir, "empty").is_empty());
        assert_eq!(file(dir, "report.txt"), rows.as_bytes());
        assert_eq!(file(dir, "more.txt"), more.as_bytes());
    });
}

#[test]
fn one_million_appends_write_the_right_file() {
    let body = r#"var out Vec[u8] = collections.vec_new(1)
    for var i i64 = 0; i < 1000000; i += 1 {
        out.append_str(i % 10)
    }
    io.println(fs.write_file("digits", out)?)"#;
    let want = "0123456789".repeat(100_000);
    check_all_with("million", body, "1000000\n", |dir| {
        assert!(file(dir, "digits") == want.as_bytes(), "wrong bytes");
    });
}

#[test]
fn vec_is_read_after_every_argument() {
    let body = r#"var v Vec[u8] = collections.vec_new(1)
    v.append_str("abc")
    @arena(64) {
        io.println(text.from_utf8(v, 0, first(v.pop()?, 2))?)
        v.append_str("c")
        show_err(text.from_utf8(v, 0, first(v.pop()?, 3)))
    }"#;
    check_all("late", body, "ab\nbyte range out of bounds\n");
}

/// ค่าละ 1 MiB วน 2,000 รอบใต้เพดาน 1 GiB: ถ้าไม่คืนจะจองไม่สำเร็จ
#[cfg(unix)]
#[test]
fn temporary_vec_lives_through_the_call() {
    let body = r#"var total usize = 0
    for var i i64 = 0; i < 2000; i += 1 {
        total += fs.write_file("row", make(i))?
        @arena(64) {
            total += text.from_utf8(make(i), 0, 5)?.len
        }
    }
    io.println(total)"#;
    let digits: usize = (0..2000u32).map(|i| i.to_string().len()).sum();
    let expected = format!("{}\n", digits + 2000 * 9);
    check_all_with("temp", body, &expected, |dir| {
        assert_eq!(file(dir, "row"), b"row 1999");
    });

    let dir = TempDir::new("temp_limit");
    let big = body.replace("make(i)", "big(i)");
    let src = program(&big).replace(
        "func run()",
        "func big(n i64) Vec[u8] {\n    var v Vec[u8] = collections.vec_new(1048576)\n    v.append_str(\"row \", n)\n    return v\n}\nfunc run()",
    );
    must(std::fs::write(dir.0.join("main.vex"), src), "write");
    for extra in [None, Some("--release")] {
        let mut args = vec!["build", "main.vex", "-o", "app"];
        args.extend(extra);
        let built = dir.vex(&args);
        assert!(built.status.success(), "{}", text(&built.stderr));
        let out = dir.run(Command::new("sh").args(["-c", "ulimit -v 1048576 && exec ./app"]));
        assert_eq!(
            text(&out.stdout),
            expected,
            "{extra:?}: {}",
            text(&out.stderr)
        );
    }
}

#[test]
fn reading_a_vec_keeps_its_rules() {
    let v = "var v Vec[u8] = collections.vec_new(1)\n    v.append_str(\"ab\")\n    ";
    let wide = "var n Vec[i64] = collections.vec_new(1)\n    ";
    let bodies = [
        (format!("{wide}_ = fs.write_file(\"a\", n)"), Some("E0202")),
        (
            format!("{wide}@arena(64) {{ _ = text.from_utf8(n, 0, 1) }}"),
            Some("E0202"),
        ),
        (format!("{v}_ = v[:]"), Some("E0202")),
        (format!("{v}io.println(takes_slice(v))"), Some("E0202")),
        (
            format!("{v}@arena(64) {{ _ = text.from_utf8(v, 0, eat(move v)) }}"),
            Some("E0204"),
        ),
        (
            format!(
                "{v}@scope {{\n        t := spawn save(v)\n        v.append_str(\"x\")\n        io.println(t.join())\n    }}"
            ),
            Some("E0204"),
        ),
        (
            format!("{v}io.println(eat(move v))\n    _ = fs.write_file(\"a\", v)"),
            Some("E0208"),
        ),
        (
            format!(
                "{v}@arena(64, zero_on_free) {{ v.append_str(arena_str(\"key\")) }}\n    @arena(64) {{ dbg(text.from_utf8(v, 0, 1)?) }}"
            ),
            Some("E0221"),
        ),
        (
            format!(
                "{v}var s str = \"\"\n    @arena(64) {{ s = text.from_utf8(v, 0, 1)? }}\n    io.println(s)"
            ),
            Some("E0209"),
        ),
        (
            format!(
                "{v}@scope {{\n        t := spawn save(v)\n        io.println(t.join())\n    }}\n    v.append_str(\"x\")"
            ),
            None,
        ),
    ];
    let cases: Vec<(&str, Option<&str>)> = bodies.iter().map(|(b, c)| (b.as_str(), *c)).collect();
    check_codes("reads", &cases);
}
