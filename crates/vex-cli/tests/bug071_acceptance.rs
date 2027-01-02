//! อาร์กิวเมนต์ตัวหลังต้องไม่คืน container ที่ตัวหน้ายังถืออยู่ (`BUG-071`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_bug071_{}_{name}", std::process::id()));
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

/// `body` เห็น `v`, `w` (`Vec[u8]` ที่มี `65`), `m` (`Map`), `h` (`SlotMap`) และ `s` (struct ที่ถือ `Vec`)
fn program(body: &str) -> String {
    format!(
        r#"package main
use std/collections
use std/io
type S struct {{
    v Vec[u8]
    n usize
}}
type E enum {{
    A(Vec[u8], usize)
    B
}}
func mk() Vec[u8] {{
    var v Vec[u8] = collections.vec_new(1)
    v.push(65)
    return v
}}
func eat(move v Vec[u8]) usize {{ return v.len() }}
func rep(inout v Vec[u8]) usize {{
    v = mk()
    return 3
}}
func two(v Vec[u8], n usize) usize {{ return v.len() * 10 + n }}
func own(move v Vec[u8], n usize) usize {{ return v.len() * 10 + n }}
func eatm(move m Map[i64, i64]) i64 {{ return i64(m.len()) }}
func twom(m Map[i64, i64], n i64) i64 {{ return i64(m.len()) + n }}
func eath(move h SlotMap[i64]) i64 {{ return i64(h.Len()) }}
func eats(move s S) usize {{ return s.v.len() }}
func twos(s S, n usize) usize {{ return s.v.len() + n }}
func bump(inout b []u8) usize {{
    b[0] = 66
    return 1
}}
func sum(b []u8, n usize) usize {{ return b.len + n }}
func bumpn(inout n usize) usize {{
    n = 2
    return n
}}
func fv(move v Vec[u8]) Vec[u8] {{ return v }}
func fs(move s S) Vec[u8] {{ return mk() }}
func run() Result[i64, str] {{
    var v Vec[u8] = mk()
    var w Vec[u8] = mk()
    var m Map[i64, i64] = collections.map_new(4)
    m.insert(7, 7)
    var h SlotMap[i64] = slotmap_new(4)
    var s S = S {{ v: mk(), n: 1 }}
    _ = v.len() + w.len() + m.len() + h.Len() + s.n
    {body}
    return Ok(0)
}}
func main() i32 {{
    match run() {{
        Ok(_) {{ return 0 }}
        Err(e) {{
            io.println(e)
            return 1
        }}
    }}
}}
"#
    )
}

#[test]
fn later_argument_cannot_take_a_held_container() {
    let dir = TempDir::new("reject");
    let cases = [
        ("let_move", "io.println(two(v, eat(move v)))"),
        ("let_replace", "io.println(two(v, rep(inout v)))"),
        ("unsafe_move", "io.println(two(v, unsafe { eat(move v) }))"),
        (
            "unsafe_assign",
            "io.println(two(v, unsafe { v = mk(); v.len() }))",
        ),
        (
            "own_unsafe",
            "io.println(own(move v, unsafe { rep(inout v) }))",
        ),
        ("push_move", "v.push(u8(eat(move v)))"),
        ("push_replace", "v.push(u8(rep(inout v)))"),
        ("get_move", "_ = v.get(eat(move v))"),
        ("slot_insert", "_ = h.Insert(eath(move h))"),
        ("map_insert", "m.insert(1, eatm(move m))"),
        ("map_let", "io.println(twom(m, eatm(move m)))"),
        ("struct_let", "io.println(twos(s, eats(move s)))"),
        ("field_held", "io.println(two(s.v, eats(move s)))"),
        (
            "nested_deeper",
            "io.println(two(v, 1 + two(w, eat(move v))))",
        ),
        (
            "literal_arg",
            "io.println(twos(S { v: v, n: 1 }, rep(inout v)))",
        ),
        (
            "struct_literal",
            "x := S { v: v, n: rep(inout v) }\n    io.println(x.v.len())",
        ),
        (
            "enum_variant",
            "x := E.A(v, rep(inout v))\n    match x {\n        A(a, n) { io.println(a.len() + n) }\n        B {}\n    }",
        ),
        (
            "spawned",
            "@scope {\n        t := spawn two(v, eat(move v))\n        io.println(t.join())\n    }",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, body) in cases {
        let file = format!("{name}.vex");
        must(std::fs::write(dir.0.join(&file), program(body)), "write");
        let out = dir.vex(&["check", &file, "--format=json"]);
        let shown = text(&out.stdout) + &text(&out.stderr);
        if out.status.success() || shown.matches("\"exclusivity_violation\"").count() != 1 {
            wrong.push(format!("{name}: {shown}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// การชนหนึ่งครั้งรายงานครั้งเดียว ไม่ซ้ำเป็น `E0204` ของการเรียกหรือ `E0208` ของตัวแปรเดียวกัน
#[test]
fn one_conflict_is_reported_once() {
    let dir = TempDir::new("once");
    let cases = [
        ("inout_move", "_ = ff(inout v, eat(move v))", 1),
        ("move_move", "_ = own(move v, eat(move v))", 1),
        ("inout_replace", "_ = ff(inout v, rep(inout v))", 1),
        ("move_replace", "_ = own(move v, rep(inout v))", 1),
        ("let_move", "_ = two(v, eat(move v))", 1),
        ("wrapped", "_ = lenr(Ok(v), eat(move v))", 1),
        ("struct_literal", "_ = S { v: v, n: eat(move v) }", 1),
        ("enum_variant", "_ = E.A(v, eat(move v))", 1),
        ("field", "_ = ff(inout s.v, eats(move s))", 1),
        (
            "spawned",
            "@scope {\n        spawn own(move v, eat(move v))\n    }",
            1,
        ),
        // ตัวแปรที่ย้ายไปแล้วผิดที่การใช้แต่ละครั้ง ไม่ใช่ที่ลำดับอาร์กิวเมนต์
        (
            "already_moved",
            "_ = eat(move v)\n    _ = two(v, eat(move v))",
            2,
        ),
        // คนละเรื่องกันยังต้องรายงานครบ
        ("two_pairs", "_ = four(v, w, eat(move v), eat(move w))", 2),
        ("used_later", "_ = two(v, eat(move v))\n    _ = v.len()", 2),
        (
            "other_overlap",
            "_ = four(v, w, eat(move v), ff(inout w, eat(move w)))",
            3,
        ),
    ];
    let helpers = "func ff(inout v Vec[u8], n usize) usize { return n }
func four(v Vec[u8], w Vec[u8], a usize, b usize) usize { return a + b }
func lenr(r Result[Vec[u8], str], n usize) usize { return n }
func run()";
    let mut wrong = Vec::new();
    for (name, body, want) in cases {
        let file = format!("{name}.vex");
        let source = program(body).replace("func run()", helpers);
        must(std::fs::write(dir.0.join(&file), source), "write");
        let out = dir.vex(&["check", &file]);
        let shown = text(&out.stdout) + &text(&out.stderr);
        let found = shown.matches("error[E").count();
        if out.status.success() || found != want {
            wrong.push(format!("{name}: want {want}, found {found}: {shown}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn safe_argument_orders_still_work() {
    let dir = TempDir::new("accept");
    let body = r#"io.println(two(v, v.len()))
    v.push(66)
    v.push(v.pop()? + v.pop()? - 130)
    io.println(v.get(0)?)
    io.println(two(v, eat(move w)))
    io.println(two(s.v, s.n))
    w = mk()
    n := rep(inout w)
    io.println(two(w, n))
    w = mk()
    io.println(w.len() + eat(move w))
    @arena(64) {
        var b []u8 = arena_alloc(4)
        io.println(sum(b, bump(inout b)))
    }"#;
    must(
        std::fs::write(dir.0.join("main.vex"), program(body)),
        "write",
    );
    let want = "11\n1\n11\n11\n13\n2\n5\n";
    for args in [&["run", "main.vex"][..], &["run", "--release", "main.vex"]] {
        let out = dir.vex(args);
        assert_eq!(text(&out.stdout), want, "{args:?}: {}", text(&out.stderr));
        assert!(out.status.success());
    }
}

/// สิ่งที่แก้ไม่ใช่ container จึงไม่มีอะไรถูกคืน
#[test]
fn changing_something_else_is_still_allowed() {
    let dir = TempDir::new("apart");
    let body = r#"io.println(twos(s, bumpn(inout s.n)))
    io.println(twos(s, unsafe { s.n = 5; s.n }))
    s.v = fv(move s.v)"#;
    must(
        std::fs::write(dir.0.join("main.vex"), program(body)),
        "write",
    );
    for args in [&["run", "main.vex"][..], &["run", "--release", "main.vex"]] {
        let out = dir.vex(args);
        assert_eq!(
            text(&out.stdout),
            "3\n6\n",
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
}

/// `s.v = f(move s)` เคยคืนที่อยู่ซึ่งไม่ใช่ของ `malloc` (`BUG-072`)
#[test]
fn assigning_a_field_cannot_move_its_owner() {
    let dir = TempDir::new("owner");
    let body = "s.v = fs(move s)\n    s = S { v: mk(), n: 2 }";
    must(
        std::fs::write(dir.0.join("main.vex"), program(body)),
        "write",
    );
    let out = dir.vex(&["check", "main.vex", "--format=json"]);
    assert!(
        text(&out.stdout).contains("\"code\":\"E0208\""),
        "{}",
        text(&out.stdout)
    );
}
