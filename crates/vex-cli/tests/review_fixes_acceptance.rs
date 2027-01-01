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

    /// เหมือน `vex` แต่หยุดเมื่อใช้ CPU เกิน 20 วินาทีหรือหน่วยความจำเกิน 2 GB
    ///
    /// ใช้กับโค้ดที่เคยทำให้ compiler ไม่จบ เพราะ vac-check รันเทสต์นี้กับ compiler เดิมด้วย
    /// ถ้าไม่จำกัดจะกินหน่วยความจำจนเครื่อง CI ล้มแทนที่เทสต์จะตก
    fn vex_limited(&self, args: &[&str]) -> Output {
        must(
            Command::new("sh")
                .args(["-c", "ulimit -t 20; ulimit -v 2097152; exec \"$0\" \"$@\""])
                .arg(env!("CARGO_BIN_EXE_vex"))
                .args(args)
                .current_dir(&self.0)
                .output(),
            "run vex with limits",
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
        let out = dir.vex_limited(&["check", "--lang=en", "main.vex"]);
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

/// `BUG-050`: C ได้ค่าเดิมของจำนวนเต็มเล็กที่ส่งผ่าน `...` ทั้งสอง backend
#[test]
fn small_integers_keep_their_value_in_variadic_calls() {
    let dir = TempDir::new("variadic");
    dir.write(
        "main.vex",
        "package main
extern \"C\" { func printf(f *const u8, ...) i32 }
func main() {
    a := i8(-1)
    b := i16(-2)
    c := u8(200)
    d := u16(60000)
    unsafe { _ = printf(\"%d %d %d %d %d\\n\".ptr, a, b, c, d, true) }
}
",
    );
    dir.check_both("-1 -2 200 60000 1\n");
}

/// `BUG-051`: โค้ดที่ซ้อนลึกได้ error ไม่ใช่ stack overflow และความลึกที่ใช้จริงยังผ่าน
#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let wrap = |body: String| format!("package main\nfunc main() {{\n{body}\n}}\n");
    let value = |expr: String| wrap(format!("x := {expr}\n_ = x"));
    let shape = |kind: &str, n: usize| match kind {
        "paren" => value(format!("{}1{}", "(".repeat(n), ")".repeat(n))),
        "chain" => value(format!("1{}", " + 1".repeat(n))),
        "nested chains" => value(format!(
            "{}1{}",
            "(".repeat(40),
            format!("{})", " + 1".repeat(n / 40)).repeat(40)
        )),
        "unary" => value(format!("{}1", "~".repeat(n))),
        "block" => wrap(format!("{}{}", "if true {\n".repeat(n), "}\n".repeat(n))),
        "else if" => wrap(format!("if false {{ }}{}", " else if false { }".repeat(n))),
        "type" => format!(
            "package main\nfunc f(a {}i64) {{ }}\nfunc main() {{ }}\n",
            "[]".repeat(n)
        ),
        _ => format!(
            "package main\nfunc f(a []i64) {{\nb := a{}\n_ = b\n}}\nfunc main() {{ }}\n",
            "[0:]".repeat(n)
        ),
    };
    let kinds = [
        "paren",
        "chain",
        "nested chains",
        "unary",
        "block",
        "else if",
        "type",
        "postfix",
    ];
    let dir = TempDir::new("deep");
    let mut wrong = Vec::new();
    for kind in kinds {
        let long = matches!(kind, "chain" | "nested chains" | "else if" | "postfix");
        for (n, code) in [(if long { 800 } else { 200 }, 0), (40_000, 1)] {
            dir.write("main.vex", &shape(kind, n));
            for command in [
                &["build", "main.vex", "-o", "main.bin"][..],
                &["fmt", "main.vex"],
                &["inspect", "main.vex"],
                &["graph", "main.vex"],
            ] {
                let mut args = command.to_vec();
                args.push("--lang=en");
                let out = dir.vex(&args);
                let err = text(&out.stderr) + &text(&out.stdout);
                if out.status.code() != Some(code) || code == 1 && !err.contains("error[E0151]") {
                    let head: String = err.chars().take(200).collect();
                    wrong.push(format!(
                        "{kind} {n} {}: {:?} {head}",
                        command[0], out.status
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `BUG-052`: generic ที่สร้างชนิดใหม่จากตัวเองไม่รู้จบได้ error
#[test]
fn endless_generic_instantiation_is_an_error() {
    let bodies = [
        (
            "struct",
            "type A[T] struct { x A[Result[T, i32]] }\nfunc f(a A[i64]) { }\nfunc main() { }",
            "E0202",
        ),
        (
            "enum",
            "type A[T] enum { N\n S(A[Result[T, i32]]) }\nfunc f(a A[i64]) { }\nfunc main() { }",
            "E0202",
        ),
        (
            "function",
            "type Box[T] struct { v T }\nfunc f[T](x T) { f(Box[T] { v: x }) }\nfunc main() { f(1) }",
            "E0202",
        ),
        (
            "doubling",
            "type P[T] struct { a T\n b T }\nfunc f[T](x T) { f(P[T] { a: x, b: x }) }\nfunc main() { f(1) }",
            "E0202",
        ),
        (
            "same type",
            "func f[T](x T, n i64) { if n > 0 { f(x, n - 1) } }\nfunc main() { f(1, 3) }",
            "",
        ),
        (
            "nested by hand",
            "type Box[T] struct { v T }\nfunc main() { b := Box[Box[Box[Box[i64]]]] { v: Box[Box[Box[i64]]] { v: Box[Box[i64]] { v: Box[i64] { v: 1 } } } }\n _ = b.v.v.v.v }",
            "",
        ),
    ];
    check_cases(
        "generic",
        &bodies.map(|(n, s, c)| (n, format!("package main\n{s}\n"), c)),
    );
}

/// `BUG-053`: โมดูลที่ถูก `use` ใช้งานพร้อมกันได้เหมือนไฟล์หลัก
#[test]
fn imported_modules_can_use_channels_and_tasks() {
    let dir = TempDir::new("chan_mod");
    dir.write(
        "work.vex",
        "package work
func one(ch Channel[i64]) i64 {
    _ = ch.send(move 4)
    return 1
}
func stopped(tok CancelToken) bool { return tok.is_cancelled() }
func wait(move t Task[i64]) i64 { return t.join() }
pub func run() i64 {
    var ch Channel[i64] = chan_new(1)
    var sum i64 = 0
    @scope(tok) {
        t := spawn one(ch)
        sum = wait(move t)
        if stopped(tok) { sum = 100 }
    }
    match ch.recv() { Ok(n) { sum += n } Err(_) { } }
    return sum
}
",
    );
    dir.write(
        "main.vex",
        "package main\nuse std/io\nuse work\nfunc main() { io.println(work.run()) }\n",
    );
    dir.check_both("5\n");
}

/// `BUG-054`: `*`, `-` และ `&` ต้นคำสั่งเป็นตัวนำหน้า ไม่ใช่การคูณหรือลบ
#[test]
fn fmt_keeps_prefix_operators_at_the_start_of_a_statement() {
    let dir = TempDir::new("fmt");
    let src = "package main\n\nfunc f(p *mut i64, a i64) i64 {\n    unsafe {\n        x := 1\n        *p = x\n    }\n    b := (a\n    * 2\n    - 1)\n    return b\n}\n\nfunc main() { }\n";
    dir.write("main.vex", src);
    let out = dir.vex(&["fmt", "main.vex"]);
    let done = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(done.contains("\n        *p = x\n"), "{done}");
    assert!(done.contains("* 2") && done.contains("- 1"), "{done}");
}

/// `BUG-055`: ไฟล์ที่เป็น symlink ออกนอก dependency ไม่ถูกนับเข้า `vex.lock`
#[cfg(unix)]
#[test]
fn dependency_file_links_must_stay_inside() {
    let dir = TempDir::new("dep_link");
    must(std::fs::create_dir_all(dir.0.join("dep")), "create dir");
    dir.write(
        "vex.toml",
        "name = \"a\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = { path = \"dep\" }\n",
    );
    dir.write("main.vex", "package main\nfunc main() { }\n");
    dir.write("dep/dep.vex", "package dep\n");
    dir.write("outside.vex", "package outside\n");
    let link = |to: &str, at: &str| must(std::os::unix::fs::symlink(to, dir.0.join(at)), "link");
    link("dep.vex", "dep/inside.vex");
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert!(out.status.success(), "{out:?}");

    link("../outside.vex", "dep/outside.vex");
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(
        text(&out.stderr).contains("outside the dependency root"),
        "{out:?}"
    );
}

/// `BUG-056`: คำสั่งที่แค่ถามข้อมูลไม่สร้างหรือแก้ `vex.lock`
#[test]
fn query_commands_do_not_write_the_lock_file() {
    let dir = TempDir::new("query_lock");
    dir.write("vex.toml", "name = \"a\"\nversion = \"0.1.0\"\n");
    dir.write("main.vex", "package main\nfunc main() { }\n");
    for command in ["check", "inspect", "graph"] {
        let out = dir.vex(&[command, "main.vex"]);
        assert!(out.status.success(), "{out:?}");
        assert!(!dir.0.join("vex.lock").exists(), "{command} wrote vex.lock");
        let out = dir.vex(&[command, "--locked", "main.vex"]);
        assert!(!out.status.success(), "{command} --locked needs a lock");
    }
}

/// `BUG-057`: เวลาคอมไพล์ไม่ระเบิดตามจำนวนครั้งที่เรียกฟังก์ชันเล็ก
#[test]
fn many_small_calls_build_quickly_in_release() {
    let dir = TempDir::new("many_calls");
    for (kind, ty) in [("number", "i64"), ("index", "usize")] {
        dir.write(
            "main.vex",
            &format!(
                "package main\nfunc g(a {ty}) {ty} {{ return a }}\nfunc main() {{\nvar s {ty} = 0\n{}_ = s\n}}\n",
                "s = g(s)\n".repeat(400)
            ),
        );
        let start = std::time::Instant::now();
        let out = dir.vex_limited(&["build", "--release", "main.vex", "-o", "main.bin"]);
        let took = start.elapsed();
        assert!(out.status.success(), "{out:?}");
        // ก่อนแก้เกิน 45 วินาที เผื่อไว้มากเพราะเครื่องที่รันเทสต์อาจช้า
        assert!(took.as_secs() < 20, "{kind}: {took:?}");
    }
}

/// `if` สั้นเรียงกันจำนวนมากในฟังก์ชันเดียวต้อง build เสร็จเร็ว และให้ผลตรงกับ build แบบ dev
#[test]
fn many_short_ifs_build_quickly_in_release() {
    let dir = TempDir::new("many_ifs");
    let scalar = "if s > 10 { s = s - 7 } else { s = s + 3 }\n";
    let slice = "if xs[i] > s { s = xs[i] - 2 }\nif s > 20 { s = s - 19 }\n";
    let build = ["build", "--release", "main.vex", "-o", "main.bin"];
    for (kind, line, ifs_per_line) in [("scalar", scalar, 1), ("slice", slice, 2)] {
        let write = |ifs: usize| {
            let body = line.repeat(ifs / ifs_per_line);
            dir.write(
                "main.vex",
                &format!(
                    "package main\nuse std/io\nfunc f(xs []i64, i usize, a i64) i64 {{\nvar s i64 = a\n{body}return s\n}}\nfunc main() {{\n@arena(4096) {{\nvar xs []i64 = arena_alloc(3)\nxs[0] = 4\nxs[1] = 25\nxs[2] = 9\nio.println(f(xs, 1, 5))\nio.println(f(xs, 2, 1))\n}}\n}}\n"
                ),
            );
        };

        // เทียบผลด้วยโปรแกรมเล็ก เพราะการรันแบบ dev ใช้เวลาส่วนใหญ่ของเทสต์
        write(100);
        let dev = dir.vex_limited(&["run", "main.vex"]);
        assert!(
            dev.status.success() && !dev.stdout.is_empty(),
            "{kind}: {dev:?}"
        );
        let out = dir.vex_limited(&build);
        assert!(out.status.success(), "{kind}: {out:?}");
        let release = must(Command::new(dir.0.join("main.bin")).output(), "run binary");
        assert!(release.status.success(), "{kind}: {release:?}");
        assert_eq!(release.stdout, dev.stdout, "{kind}");

        // ก่อนแก้ใช้ 17 วินาทีขึ้นไป หลังแก้ราว 2 วินาที เผื่อไว้สำหรับเครื่องที่ช้ากว่า
        write(1000);
        let start = std::time::Instant::now();
        let out = dir.vex_limited(&build);
        let took = start.elapsed();
        assert!(out.status.success(), "{kind}: {took:?} {out:?}");
        assert!(took.as_secs() < 10, "{kind}: {took:?}");
    }
}

/// ตัวแปร `usize` ที่เท่ากันจำนวนมากใน block เดียวต้องไม่ทำให้การพิสูจน์ขอบเขตช้า
#[test]
fn many_equal_usize_variables_build_quickly_in_release() {
    let dir = TempDir::new("equal_usize");
    let lines = |line: fn(usize) -> String| (0..1200).map(line).collect::<String>();
    let chain = lines(|i| format!("var t{i} usize = s\ns = t{i}\n"));
    let alive = lines(|i| format!("t{i} := p\n")) + &lines(|i| format!("s += t{i}\n"));
    for (kind, body) in [("chain", chain), ("alive", alive)] {
        dir.write(
            "main.vex",
            &format!(
                "package main\nfunc f(p usize) usize {{\nvar s usize = p\n{body}return s\n}}\nfunc main() {{\n_ = f(3)\n}}\n"
            ),
        );
        let start = std::time::Instant::now();
        let out = dir.vex_limited(&["build", "--release", "main.vex", "-o", "main.bin"]);
        let took = start.elapsed();
        assert!(out.status.success(), "{kind}: {took:?} {out:?}");
        assert!(took.as_secs() < 20, "{kind}: {took:?}");
    }
}

/// การตรวจ IR ต้องไม่ช้าเป็นกำลังสองตามจำนวน block ของฟังก์ชัน
#[test]
fn function_with_many_blocks_checks_quickly() {
    let dir = TempDir::new("many_blocks");
    let body = "if s > 10 { s = s - 7 } else { s = s + 3 }\n".repeat(3200);
    dir.write(
        "main.vex",
        &format!(
            "package main\nfunc f(a i64) i64 {{\nvar s i64 = a\n{body}return s\n}}\nfunc main() {{\n_ = f(3)\n}}\n"
        ),
    );
    let start = std::time::Instant::now();
    let out = dir.vex_limited(&["check", "main.vex"]);
    let took = start.elapsed();
    assert!(out.status.success(), "{took:?} {out:?}");
    assert!(took.as_secs() < 8, "{took:?}");
}

/// `BUG-061`: generic ที่โตผ่าน pointer หรือแตกหลายกิ่งได้ error โดยไม่ค้าง
#[test]
fn endless_generic_through_pointers_or_branches_is_an_error() {
    let types = |body: &str| {
        format!("package main\n{body}\nfunc g(a *const A[i64]) {{ }}\nfunc main() {{ }}\n")
    };
    let funcs = |body: &str| {
        format!(
            "package main\ntype P[T] struct {{ v T }}\ntype Q[T] struct {{ v T }}\nfunc f[T](x T) i64 {{\n{body}\n}}\nfunc main() {{ _ = f(1) }}\n"
        )
    };
    let deep = format!(
        "package main\ntype A[T] struct {{ v T }}\nfunc g(a A[{}i64]) {{ }}\nfunc main() {{ }}\n",
        "*const ".repeat(40)
    );
    let many: String = (0..300)
        .map(|i| format!("type S{i} struct {{ v i64 }}\nfunc h{i}(a A[S{i}]) {{ }}\n"))
        .collect();
    check_cases(
        "endless_pointer",
        &[
            ("function", funcs("return f(&x)"), "E0202"),
            (
                "const field",
                types("type A[T] struct { p *const A[*const T] }"),
                "E0202",
            ),
            (
                "mut field",
                types("type A[T] struct { p *mut A[*mut T] }"),
                "E0202",
            ),
            (
                "two fields",
                types("type A[T] struct { p *const A[Vec[T]]\n q *const A[[]T] }"),
                "E0202",
            ),
            (
                "two calls",
                funcs("_ = f(P[T] { v: x })\nreturn f(Q[T] { v: x })"),
                "E0202",
            ),
            ("deep but finite", deep, ""),
            (
                "many but finite",
                format!("package main\ntype A[T] struct {{ v T }}\n{many}func main() {{ }}\n"),
                "",
            ),
        ],
    );
}

/// `BUG-062`: enum ที่ฝังตัวเองเป็นค่ามีขนาดไม่สิ้นสุด เหมือน struct
#[test]
fn recursive_value_enum_is_an_error() {
    let case = |types: &str| format!("package main\n{types}\nfunc main() {{ }}\n");
    let boxed = "type B[T] struct { v T }\n";
    let option = "type O[T] enum { None\n Some(T) }\n";
    check_cases(
        "recursive_enum",
        &[
            ("itself", case("type E enum { V(E) }"), "E0202"),
            (
                "with a base case",
                case("type E enum { None\n V(i64, E) }"),
                "E0202",
            ),
            (
                "through a struct",
                case("type S struct { e E }\ntype E enum { None\n V(S) }"),
                "E0202",
            ),
            (
                "through a result",
                case("type E enum { None\n V(Result[E, str]) }"),
                "E0202",
            ),
            (
                "through a generic struct",
                case(&format!("{boxed}type E enum {{ None\n V(B[E]) }}")),
                "E0202",
            ),
            (
                "struct through a generic enum",
                case(&format!("{option}type S struct {{ next O[S] }}")),
                "E0202",
            ),
            ("pointer", case("type E enum { None\n V(*const E) }"), ""),
            ("slice", case("type E enum { None\n V([]E) }"), ""),
            ("vec", case("type E enum { None\n V(Vec[E]) }"), ""),
            (
                "shared",
                case("type L enum { X\n Y }\ntype E enum { V(L, L)\n W(L) }"),
                "",
            ),
        ],
    );
}

/// `BUG-063`: โมดูลที่หาแบบ relative ต้องอยู่ในโปรเจกต์ ไม่ว่ามี `vex.toml` หรือไม่
#[cfg(unix)]
#[test]
fn relative_imports_must_stay_inside_the_project() {
    let dir = TempDir::new("import_link");
    must(
        std::fs::create_dir_all(dir.0.join("proj/lib")),
        "create dir",
    );
    must(
        std::fs::create_dir_all(dir.0.join("proj/app")),
        "create dir",
    );
    dir.write(
        "outside.vex",
        "package outside\npub func one() i64 { return 1 }\n",
    );
    dir.write(
        "proj/lib/shared.vex",
        "package shared\npub func one() i64 { return 1 }\n",
    );
    let link = |to: &str, at: &str| must(std::os::unix::fs::symlink(to, dir.0.join(at)), "link");
    link("../outside.vex", "proj/away.vex");
    link("../lib/shared.vex", "proj/app/near.vex");
    let program = |module: &str| {
        format!("package main\nuse {module}\nfunc main() {{ _ = {module}.one() }}\n")
    };
    dir.write("proj/away_main.vex", &program("away"));
    dir.write("proj/app/main.vex", &program("near"));
    let refused = |cmd: &str| {
        let out = dir.vex(&[cmd, "--lang=en", "proj/away_main.vex"]);
        let all = text(&out.stderr) + &text(&out.stdout);
        assert!(!out.status.success(), "{cmd}: {out:?}");
        assert!(all.contains("outside the project"), "{cmd}: {out:?}");
    };

    refused("check");
    refused("graph");
    dir.write("proj/vex.toml", "name = \"a\"\nversion = \"0.1.0\"\n");
    refused("check");
    // symlink ไปยังไฟล์อื่นในโปรเจกต์เดียวกันยังใช้ได้
    let out = dir.vex(&["check", "--lang=en", "proj/app/main.vex"]);
    assert!(out.status.success(), "{out:?}");
}

/// `BUG-064`: ชื่อ package ที่มีอักขระพิเศษไม่เพิ่มบรรทัดใหม่ใน `vex.lock`
#[test]
fn lock_file_escapes_the_package_name() {
    let dir = TempDir::new("lock_name");
    dir.write(
        "vex.toml",
        "name = \"a\\\"\\n\\t\\r\\\\b\"\nversion = \"0.1.0\"\n",
    );
    dir.write("main.vex", "package main\nfunc main() { }\n");
    let out = dir.vex(&["run", "main.vex"]);
    assert!(out.status.success(), "{out:?}");
    let lock = must(std::fs::read_to_string(dir.0.join("vex.lock")), "read lock");
    assert!(
        lock.contains("\npackage = \"a\\\"\\n\\t\\r\\\\b\"\nmanifest_sha256"),
        "{lock}"
    );
    let out = dir.vex(&["run", "--locked", "main.vex"]);
    assert!(out.status.success(), "{out:?}");
}

/// `BUG-067`: ทางแยกหลายจุดในฟังก์ชันที่มีตัวแปรมากต้องไม่ทำให้ `check` ช้าเป็นกำลังสอง
#[test]
fn many_branches_with_many_variables_check_quickly() {
    let dir = TempDir::new("many_branches");
    let lines = |line: fn(usize) -> String| (0..3200).map(line).collect::<String>();
    let ifs = lines(|i| format!("t{i} := s\nif t{i} > 9 {{ s = 1 }}\n"));
    let loops = lines(|i| format!("t{i} := s\nfor s > 9 {{ s -= t{i} }}\n"));
    let matches = lines(|i| {
        format!("t{i} := s\nmatch g(t{i}) {{ Ok(v) {{ s = v }}\n Err(_) {{ s = 0 }} }}\n")
    });
    for (kind, body) in [("if", ifs), ("for", loops), ("match", matches)] {
        dir.write(
            "main.vex",
            &format!(
                "package main\nfunc g(a i64) Result[i64, str] {{ return Ok(a) }}\nfunc f(a i64) i64 {{\nvar s i64 = a\n{body}return s\n}}\nfunc main() {{\n_ = f(3)\n}}\n"
            ),
        );
        let start = std::time::Instant::now();
        let out = dir.vex_limited(&["check", "main.vex"]);
        let took = start.elapsed();
        assert!(out.status.success(), "{kind}: {took:?} {out:?}");
        assert!(took.as_secs() < 5, "{kind}: {took:?}");
    }
}

/// `BUG-068`: เรียกฟังก์ชัน C ที่ไม่มีอยู่ได้ error ปกติใน `run` และ `test` ไม่ใช่ compiler ล่ม
#[test]
fn missing_c_function_is_an_error_when_running() {
    let dir = TempDir::new("missing_c");
    let decl = "extern \"C\" {\n    func abs(x i32) i32\n    func vex_missing_one(x i64) i64\n    func vex_missing_two(x i64) i64\n}\n";
    let both = "unsafe { _ = vex_missing_two(1)\n _ = vex_missing_one(1) }";
    dir.write(
        "main.vex",
        &format!(
            "package main\nuse std/io\n{decl}func main() {{\nio.println(\"start\")\n{both}\n}}\n"
        ),
    );
    dir.write(
        "c_test.vex",
        &format!(
            "package main\nuse std/testing\n{decl}func TestC(inout t testing.T) {{\n{both}\n}}\n"
        ),
    );
    for args in [
        ["run", "--lang=en", "main.vex"],
        ["test", "--lang=en", "c_test.vex"],
    ] {
        let out = dir.vex(&args);
        let all = text(&out.stdout) + &text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(!all.contains("panicked") && !all.contains("start"), "{all}");
        assert!(all.contains("E0402") || args[0] == "test", "{all}");
        assert!(
            all.contains("`vex_missing_one`, `vex_missing_two`"),
            "{all}"
        );
    }

    // ประกาศไว้แต่ไม่ได้เรียกไม่ผิด และฟังก์ชันที่มีจริงยังเรียกได้
    dir.write(
        "main.vex",
        &format!(
            "package main\nuse std/io\n{decl}func main() {{\nunsafe {{ io.println(abs(-3)) }}\n}}\n"
        ),
    );
    let out = dir.vex(&["run", "main.vex"]);
    assert_eq!(text(&out.stdout), "3\n", "{out:?}");
}
