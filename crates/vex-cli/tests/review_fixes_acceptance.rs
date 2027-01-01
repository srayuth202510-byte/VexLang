//! บั๊กจากการรีวิวทั้งโปรเจกต์เมื่อ 2027-01-01 (`BUG-042` ถึง `BUG-048`; `BUG-049` ทดสอบใน `rt/vexrt.zig`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_review_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, src: &str) {
        must(std::fs::write(self.0.join(name), src), "write source");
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

    /// รัน `main.vex` ทั้งแบบ dev และ `--release` แล้วเทียบ stdout
    fn check_both(&self, expected: &str) {
        let dev = self.vex(&["run", "--lang=en", "main.vex"]);
        assert!(dev.status.success(), "{dev:?}");
        assert_eq!(text(&dev.stdout), expected, "dev");
        let args = [
            "build",
            "--release",
            "--lang=en",
            "main.vex",
            "-o",
            "main.bin",
        ];
        let built = self.vex(&args);
        assert!(built.status.success(), "{built:?}");
        let native = must(Command::new(self.0.join("main.bin")).output(), "run binary");
        assert!(native.status.success(), "{native:?}");
        assert_eq!(text(&native.stdout), expected, "release");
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

/// แต่ละกรณีคือ (ชื่อ, ซอร์ส, รหัสที่ต้องได้); `""` คือต้องผ่าน
fn check_cases(tag: &str, cases: &[(&str, String, &str)]) {
    let dir = TempDir::new(tag);
    let mut wrong = Vec::new();
    for (name, src, code) in cases {
        dir.write("main.vex", src);
        let out = dir.vex(&["check", "--lang=en", "main.vex"]);
        let err = text(&out.stderr);
        let good = if code.is_empty() {
            out.status.success()
        } else {
            out.status.code() == Some(1) && err.contains(&format!("error[{code}]"))
        };
        if !good {
            wrong.push(format!(
                "{name}: want `{code}`, got {:?} {err}",
                out.status.code()
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// โปรแกรมที่ `out` อยู่นานกว่า `@arena` ซึ่งครอบ `@scope` ของ `body`
fn task_case(arena: &str, body: &str) -> String {
    format!(
        "package main
use std/io
type J struct {{ t Task[str] }}
type Two struct {{ a Task[str]
 b Task[str] }}
type E enum {{ None
 Some(Task[str]) }}
func pass(s str) str {{ return s }}
func take(move t Task[str]) str {{ return t.join() }}
func open(move j J) str {{ return j.t.join() }}
func same(move t Task[str]) Task[str] {{ return t }}
func main() {{
    var out str = \"\"
    c := out.len == 0
    @arena({arena}) {{
        inner := arena_str(\"a\", 1)
        @scope(tok) {{
            {body}
        }}
    }}
    io.println(out)
}}
"
    )
}

/// `BUG-042`: ค่าที่ได้จาก `join` ต้องมีอายุตามงานที่ `spawn` ไม่ว่าจะเก็บ `Task` ไว้ที่ใด
#[test]
fn joined_value_keeps_its_arena_through_fields_and_branches() {
    let bodies = [
        ("variable", "t := spawn pass(inner)\n{use}(t.join())"),
        (
            "field",
            "j := J { t: spawn pass(inner) }\n{use}(j.t.join())",
        ),
        (
            "field of moved variable",
            "t := spawn pass(inner)\nj := J { t: t }\n{use}(j.t.join())",
        ),
        (
            "copied out of field",
            "j := J { t: spawn pass(inner) }\nt := j.t\n{use}(t.join())",
        ),
        (
            "assigned field",
            "var j = J { t: spawn pass(\"x\") }\nj.t = spawn pass(inner)\n{use}(j.t.join())",
        ),
        (
            "enum payload",
            "e := E.Some(spawn pass(inner))\nmatch e { None { } Some(t) { {use}(t.join()) } }",
        ),
        (
            "then branch",
            "var t = spawn pass(\"x\")\nif c { t = spawn pass(inner) }\n{use}(t.join())",
        ),
        (
            "else branch",
            "var t = spawn pass(\"x\")\nif c { } else { t = spawn pass(inner) }\n{use}(t.join())",
        ),
        (
            "loop",
            "var t = spawn pass(\"x\")\nfor var i usize = 0; i < 2; i += 1 {\n{use}(t.join())\nt = spawn pass(inner)\n}",
        ),
        ("parameter", "t := spawn pass(inner)\n{use}(take(move t))"),
        (
            "struct parameter",
            "j := J { t: spawn pass(inner) }\n{use}(open(move j))",
        ),
        (
            "returned task",
            "t := spawn pass(inner)\nu := same(move t)\n{use}(u.join())",
        ),
    ];
    let mut cases = Vec::new();
    for (name, body) in bodies {
        let escape = body.replace("{use}", "out = ");
        let print = body.replace("{use}", "_ = dbg");
        cases.push((
            name,
            task_case("1KB", &escape),
            if name == "enum payload" {
                "E0204"
            } else {
                "E0209"
            },
        ));
        cases.push((
            name,
            task_case("1KB, zero_on_free", &print),
            if name == "enum payload" {
                "E0204"
            } else {
                "E0221"
            },
        ));
    }
    check_cases("join_life", &cases);

    // ค่าที่ไม่เกี่ยวกับ `@arena` ยังส่งออกได้ และข้อมูลที่ไม่ลับยัง `dbg` ได้
    let good = [
        (
            "static text",
            task_case("1KB", "t := spawn pass(\"x\")\nout = t.join()"),
        ),
        (
            "static text through a parameter",
            task_case("1KB", "t := spawn pass(\"x\")\nout = take(move t)"),
        ),
        (
            "inner use",
            task_case(
                "1KB",
                "j := J { t: spawn pass(inner) }\nio.println(j.t.join())",
            ),
        ),
        (
            "inner dbg",
            task_case(
                "1KB",
                "j := J { t: spawn pass(inner) }\n_ = dbg(j.t.join())",
            ),
        ),
        (
            "branches",
            task_case(
                "1KB",
                "var t = spawn pass(\"x\")\nif c { t = spawn pass(\"y\") } else { t = spawn pass(\"z\") }\nout = t.join()",
            ),
        ),
    ];
    check_cases("join_life_ok", &good.map(|(n, s)| (n, s, "")));
}

/// `BUG-042`: `join` ใช้ `Task` ไปแล้ว จึงเรียกซ้ำผ่านทางใดไม่ได้ (เดิม free ผลลัพธ์สองครั้ง)
#[test]
fn task_is_joined_once() {
    let case = |body: &str| {
        format!(
            "package main
use std/collections
use std/io
type J struct {{ t Task[Vec[i64]] }}
type E enum {{ None
 Some(Task[Vec[i64]]) }}
func mk() Vec[i64] {{
    var v Vec[i64] = collections.vec_new(4)
    v.push(7)
    return v
}}
func peek(t Task[Vec[i64]]) {{ a := t.join()
 io.println(a.len()) }}
func main() {{ }}
func run() {{
    @scope(tok) {{
        {body}
    }}
}}
"
        )
    };
    let plain = |helper: &str, body: &str| {
        format!(
            "package main\nuse std/io\nfunc one() i64 {{ return 1 }}\ntype J struct {{ t Task[i64] }}\n{helper}\nfunc main() {{\n@scope(tok) {{\n{body}\n}}\n}}\n"
        )
    };
    check_cases(
        "join_once",
        &[
            (
                "field twice",
                case("j := J { t: spawn mk() }\na := j.t.join()\nb := j.t.join()"),
                "E0208",
            ),
            (
                "two copies of a field",
                case("j := J { t: spawn mk() }\na := j.t\nb := j.t"),
                "E0208",
            ),
            (
                "loop",
                case(
                    "j := J { t: spawn mk() }\nfor var i usize = 0; i < 2; i += 1 { a := j.t.join() }",
                ),
                "E0208",
            ),
            (
                "payload",
                case("e := E.Some(spawn mk())\nmatch e { None { } Some(t) { a := t.join() } }"),
                "E0204",
            ),
            (
                "let parameter",
                case("t := spawn mk()\npeek(t)\npeek(t)"),
                "E0204",
            ),
            (
                "let number",
                plain(
                    "func k(t Task[i64]) i64 { return t.join() }",
                    "t := spawn one()\nio.println(k(t))",
                ),
                "E0204",
            ),
            (
                "inout",
                plain(
                    "func k(inout t Task[i64]) i64 { return t.join() }",
                    "var t = spawn one()\nio.println(k(inout t))",
                ),
                "E0204",
            ),
            (
                "move",
                plain(
                    "func k(move t Task[i64]) i64 { return t.join() }",
                    "t := spawn one()\nio.println(k(move t))",
                ),
                "",
            ),
        ],
    );
    let dir = TempDir::new("join_field");
    dir.write(
        "main.vex",
        &plain("", "j := J { t: spawn one() }\nio.println(j.t.join())"),
    );
    dir.check_both("1\n");
}

/// `BUG-043`: `break` และ `continue` ออกจาก scope จึงรัน `defer` เหมือนจบบล็อก
#[test]
fn defer_cannot_read_a_moved_value_when_the_loop_is_left() {
    let case = |end: &str, before: &str| {
        format!(
            "package main
use std/collections
use std/io
func eat(move v Vec[i64]) {{ }}
func main() {{
    for var i usize = 0; i < 2; i += 1 {{
        var v Vec[i64] = collections.vec_new(1)
        {before}
        if i == 0 {{
            eat(move v)
            {end}
        }}
    }}
}}
"
        )
    };
    let read = "defer io.println(v.len())";
    check_cases(
        "defer_loop",
        &[
            ("break", case("break", read), "E0208"),
            ("continue", case("continue", read), "E0208"),
            ("break without defer", case("break", ""), ""),
            ("continue without defer", case("continue", ""), ""),
            (
                "defer outside the loop runs later",
                "package main\nuse std/io\nfunc main() {\nn := 1\ndefer io.println(n)\nfor { break }\n}\n".to_string(),
                "",
            ),
        ],
    );
}

/// `BUG-044`: C เขียนผ่าน `*mut T` ได้ จึงนับเป็นการเขียนเมื่อหา data race
#[test]
fn c_call_with_a_mutable_pointer_is_a_write() {
    let case = |param: &str, arg: &str| {
        format!(
            "package main
use std/io
extern \"C\" {{ func bump(p {param}) i32 }}
func rd(a []i64) i64 {{ return a[0] }}
func main() {{
    @arena(1KB) {{
        var a []i64 = arena_alloc(4)
        @scope(tok) {{
            t := spawn rd(a)
            unsafe {{ _ = bump({arg}) }}
            io.println(t.join())
        }}
    }}
}}
"
        )
    };
    check_cases(
        "c_write",
        &[
            ("mut", case("*mut i64", "&a[0]"), "E0204"),
            ("const", case("*const i64", "(*const i64)(&a[0])"), ""),
        ],
    );
}

/// `BUG-045`: `bool` จาก `is_cancelled()` เก็บ ส่ง และคืนได้เหมือน `bool` อื่นใน `--release`
#[test]
fn is_cancelled_is_an_ordinary_bool() {
    let dir = TempDir::new("cancelled");
    dir.write(
        "main.vex",
        "package main
use std/io
func stopped(tok CancelToken) bool {
    b := tok.is_cancelled()
    return b
}
func show(b bool) { io.println(b) }
func main() {
    @scope(tok) {
        show(stopped(tok))
        tok.cancel()
        show(tok.is_cancelled())
        io.println(stopped(tok) == true)
    }
}
",
    );
    dir.check_both("false\ntrue\ntrue\n");
}

/// `BUG-046`: `--trace` ใช้กับโปรแกรมที่อ่านค่าใน enum ได้
#[test]
fn trace_works_with_enum_payloads() {
    let dir = TempDir::new("trace");
    dir.write(
        "main.vex",
        "package main
use std/io
type S enum { A
 B(i64) }
func main() {
    s := S.B(7)
    match s { A { io.println(0) } B(n) { io.println(n) } }
}
",
    );
    let out = dir.vex(&["run", "--trace", "--lang=en", "main.vex"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(text(&out.stdout), "7\n");
}

/// `BUG-047`: `==` ใช้กับชนิดที่เทียบได้จริงเท่านั้น เดิมเทียบที่อยู่ของ struct แล้วได้ `false` เงียบ ๆ
#[test]
fn equality_rejects_types_it_cannot_compare() {
    let case = |decl: &str, a: &str, b: &str, op: &str| {
        format!(
            "package main\nuse std/collections\nuse std/io\n{decl}\nfunc main() {{\na := {a}\nb := {b}\nio.println(a {op} b)\n}}\n"
        )
    };
    let p = "type P struct { k i64 }";
    let e = "type T enum { X\n Y(i64) }";
    let slice = "package main\nuse std/io\nfunc f(a []i64, b []i64) bool { return a == b }\nfunc main() { }\n";
    let vec = "package main\nuse std/collections\nfunc main() {\nvar a Vec[i64] = collections.vec_new(1)\nvar b Vec[i64] = collections.vec_new(1)\n_ = a == b\n}\n";
    check_cases(
        "equality",
        &[
            (
                "struct ==",
                case(p, "P { k: 1 }", "P { k: 1 }", "=="),
                "E0202",
            ),
            (
                "struct !=",
                case(p, "P { k: 1 }", "P { k: 1 }", "!="),
                "E0202",
            ),
            ("enum", case(e, "T.Y(1)", "T.Y(1)", "=="), "E0202"),
            ("slice", slice.to_string(), "E0202"),
            ("vec", vec.to_string(), "E0202"),
            ("number", case("", "1", "1", "=="), ""),
            ("float", case("", "1.5", "1.5", "!="), ""),
            ("bool", case("", "true", "false", "=="), ""),
            ("text", case("", "\"a\"", "\"a\"", "=="), ""),
        ],
    );
}

/// `BUG-048`: การค้นไฟล์ไม่ตาม symlink ของโฟลเดอร์ จึงไม่วนซ้ำและไม่ออกนอกโปรเจกต์
#[cfg(unix)]
#[test]
fn file_discovery_does_not_follow_symlinks_out_or_around() {
    let dir = TempDir::new("links");
    let case = "package t\nuse std/testing\nfunc TestA(inout t testing.T) { t.eq(1, 1) }\n";
    for sub in ["proj/sub", "outside"] {
        must(std::fs::create_dir_all(dir.0.join(sub)), "create dir");
    }
    dir.write("proj/a_test.vex", case);
    dir.write("proj/sub/b_test.vex", case);
    dir.write("outside/c_test.vex", case);
    let link = |to: &str, at: &str| must(std::os::unix::fs::symlink(to, dir.0.join(at)), "link");
    link("..", "proj/sub/up");
    link("../outside", "proj/ext");
    link("../outside/c_test.vex", "proj/file_test.vex");

    let out = dir.vex(&["test", "proj", "--format=json"]);
    let json = text(&out.stdout);
    assert!(json.contains("\"tests_ran\":2,"), "{json}");
    assert!(
        !json.contains("c_test.vex") && !json.contains("file_test.vex"),
        "{json}"
    );

    let out = dir.vex(&["graph", "proj"]);
    let graph = text(&out.stdout);
    assert!(graph.contains("b_test.vex"), "{graph}");
    assert!(
        !graph.contains("outside") && !graph.contains("sub/up") && !graph.contains("ext/"),
        "{graph}"
    );
}
