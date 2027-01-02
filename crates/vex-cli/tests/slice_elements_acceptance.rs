//! slice ที่สมาชิกเป็นเจ้าของ container ต้องไม่ผ่านตั้งแต่ชนิดที่เขียน (`D-058`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("vex_slice_elem_{}_{name}", std::process::id()));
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

const HEAD: &str = r#"package main
use std/collections
use std/io
type S struct {
    v Vec[u8]
    n usize
}
type Deep enum {
    Full(S)
    Empty
}
func mk() Vec[u8] {
    var v Vec[u8] = collections.vec_new(1)
    v.push(65)
    return v
}
func two(v Vec[u8], n usize) usize { return v.len() * 10 + n }
func rep(inout v Vec[u8]) usize {
    v = mk()
    return 3
}
"#;

const NO_MAIN: &str = "func main() i32 { return 0 }\n";

/// ตัดข้อความหลัง `key` จนถึง `end`
fn after<'a>(json: &'a str, key: &str, end: &str) -> &'a str {
    let rest = json.split_once(key).map_or("", |(_, rest)| rest);
    rest.split(end).next().unwrap_or_default()
}

/// เขียนโปรแกรมแล้วคืน error ทุกตัวเป็น (`kind`, ข้อความในซอร์สที่ชี้, ข้อความ EN)
fn errors(dir: &TempDir, rest: &str) -> Vec<(String, String, String)> {
    let source = format!("{HEAD}{rest}");
    must(std::fs::write(dir.0.join("main.vex"), &source), "write");
    let out = dir.vex(&["check", "--lang=en", "--format=json", "main.vex"]);
    let json = text(&out.stdout);
    let of = |item: &str, key: &str| after(item, &format!("\"{key}\":\""), "\"").to_string();
    json.split("{\"code\":")
        .skip(1)
        .map(|item| {
            let at = |key: &str| {
                let n = after(item, &format!("\"{key}\":"), ",");
                must(n.trim_end_matches('}').parse::<usize>(), key)
            };
            let place = source.get(at("byte_start")..at("byte_end"));
            let place = place.unwrap_or_default().to_string();
            (of(item, "kind"), place, of(item, "message"))
        })
        .collect()
}

#[test]
fn owned_elements_are_rejected_where_the_type_is_written() {
    let dir = TempDir::new("reject");
    let params = [
        "[]S",
        "[]Vec[i64]",
        "[]Map[i64, i64]",
        "[]SlotMap[i64]",
        "[]Channel[i64]",
        "[]Result[Vec[u8], str]",
        "[]Deep",
    ];
    let mut cases: Vec<(String, Vec<&str>)> = params
        .iter()
        .map(|ty| (format!("func f(a {ty}) {{ }}\n{NO_MAIN}"), vec![*ty]))
        .collect();
    let rows: [(&str, &[&str]); 11] = [
        ("func f(a [][]S) { }", &["[]S"]),
        ("func f(v Vec[[]S]) { }", &["[]S"]),
        ("func f(hs []S) []S { return hs }", &["[]S", "[]S"]),
        ("type T struct { hs []S }", &["[]S"]),
        ("type V enum { A([]S) }", &["[]S"]),
        // ฟิลด์ของ `Late` ยังไม่รู้ตอนอ่าน `T`
        (
            "type T struct { hs []Late }\ntype Late struct { v Vec[u8] }",
            &["[]Late"],
        ),
        (
            "type Node struct {\n    kids []Node\n    v Vec[u8]\n}",
            &["[]Node"],
        ),
        (
            "type Box[T] struct { items []T }\nfunc f(b Box[S]) { }",
            &["Box[S]"],
        ),
        (
            "type Box[T] struct { items []T }\ntype Out[T] struct { b Box[T] }\nfunc f(o Out[S]) { }",
            &["Out[S]"],
        ),
        (
            "func ids[T](a []T) usize { return a.len }\nfunc f(a []S) usize { return ids(a) }",
            &["[]S"],
        ),
        ("extern \"C\" { func c_take(a []S) i32 }", &["[]S"]),
    ];
    cases.extend(
        rows.iter()
            .map(|(code, at)| (format!("{code}\n{NO_MAIN}"), at.to_vec())),
    );
    cases.push((
        "func main() i32 {\n    @arena(1KB) {\n        var hs []S = arena_alloc(2)\n        hs[0].v = mk()\n        io.println(hs[0].v.len())\n    }\n    return 0\n}\n".to_string(),
        vec!["[]S"],
    ));
    cases.push((
        "func g[T](x T, n usize) []T { return g(x, n) }\nfunc main() i32 {\n    io.println(g(mk(), 1).len)\n    return 0\n}\n".to_string(),
        vec!["g(mk(), 1)"],
    ));
    let mut failures = Vec::new();
    for (code, want) in &cases {
        let found = errors(&dir, code);
        let places: Vec<&str> = found.iter().map(|(_, at, _)| at.as_str()).collect();
        if places != *want || found.iter().any(|f| f.0 != "owned_container_element") {
            failures.push(format!("{code}: want {want:?}, got {found:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// เหมือน error อื่นในตัว generic ของผู้ใช้: ชี้ในตัวฟังก์ชัน แต่บอกชนิดจริง
#[test]
fn generic_bodies_report_the_element_type() {
    let dir = TempDir::new("generic");
    let found = errors(
        &dir,
        "func g[T](x T) usize {\n    @arena(64) {\n        var a []T = arena_alloc(1)\n        return a.len\n    }\n}\nfunc main() i32 {\n    io.println(g(mk()))\n    return 0\n}\n",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].1, "[]T", "{found:?}");
    assert!(found[0].2.contains("`[]Vec[u8]`"), "{found:?}");
}

/// ทุกแบบใน `KL-009` เคยผ่าน `vex check` แล้วได้ค่าขยะหรือล่ม
#[test]
fn slice_alias_programs_no_longer_compile() {
    let dir = TempDir::new("alias");
    let helpers = "type R struct { r Result[Vec[u8], str] }
func repl(hs []S) usize {
    hs[0].v = mk()
    return 2
}
func replr(rs []R) { rs[0].r = Ok(mk()) }
func g(s S, hs []S) usize {
    hs[0].v = mk()
    return s.v.len()
}
";
    let bodies = [
        "io.println(two(hs[0].v, repl(hs)))",
        "io.println(g(hs[0], hs))",
        "var a []S = hs\n        io.println(two(hs[0].v, rep(inout a[0].v)))",
        "var rs []R = arena_alloc(1)\n        rs[0].r = Ok(mk())\n        match rs[0].r {\n            Ok(v) {\n                replr(rs)\n                io.println(v.len())\n            }\n            Err(e) { io.println(e) }\n        }",
    ];
    for body in bodies {
        let code = format!(
            "{helpers}func main() i32 {{\n    @arena(1KB) {{\n        var hs []S = arena_alloc(2)\n        {body}\n    }}\n    return 0\n}}\n"
        );
        let found = errors(&dir, &code);
        assert!(!found.is_empty(), "{body}");
        let all = found.iter().all(|f| f.0 == "owned_container_element");
        assert!(all, "{body}: {found:?}");
    }
}

#[test]
fn other_elements_still_work() {
    let dir = TempDir::new("accept");
    let code = r#"type P struct {
    n i64
    name str
    row []i64
}
type Node struct {
    n i64
    kids []Node
}
type Box[T] struct { items []T }
type Both struct {
    v Vec[u8]
    b []u8
}
func first(ps []*mut S) usize { return ps.len }
func main() i32 {
    @arena(4KB) {
        var ps []P = arena_alloc(2)
        var rows [][]i64 = arena_alloc(1)
        rows[0] = arena_alloc(3)
        rows[0][2] = 7
        ps[1] = P { n: 5, name: "p", row: rows[0] }
        io.println(ps[1].n, ps[1].name, ps[1].row[2])
        var kids []Node = arena_alloc(1)
        kids[0].n = 9
        root := Node { n: 1, kids: kids }
        io.println(root.kids[0].n)
        var items []i64 = arena_alloc(2)
        items[1] = 4
        b := Box[i64] { items: items }
        io.println(b.items[1])
        var raw []u8 = arena_alloc(1)
        both := Both { v: mk(), b: raw }
        io.println(both.v.len(), both.b.len)
        var hs []Handle[i64] = arena_alloc(3)
        io.println(hs.len)
    }
    return 0
}
"#;
    must(
        std::fs::write(dir.0.join("main.vex"), format!("{HEAD}{code}")),
        "write",
    );
    for args in [&["run", "main.vex"][..], &["run", "--release", "main.vex"]] {
        let out = dir.vex(args);
        assert_eq!(
            text(&out.stdout),
            "5p7\n9\n4\n11\n3\n",
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
}

#[test]
fn message_names_the_container() {
    let dir = TempDir::new("message");
    for (ty, en, th) in [
        (
            "[]S",
            "`[]S` is not allowed because `S` owns a `Vec[u8]`; `@arena` would never free it",
            "ใช้ `[]S` ไม่ได้ เพราะ `S` เป็นเจ้าของ `Vec[u8]` ซึ่ง `@arena` ไม่คืนให้",
        ),
        (
            "[]Vec[i64]",
            "`[]Vec[i64]` is not allowed because `Vec[i64]` owns memory; `@arena` would never free it",
            "ใช้ `[]Vec[i64]` ไม่ได้ เพราะ `Vec[i64]` เป็นเจ้าของหน่วยความจำซึ่ง `@arena` ไม่คืนให้",
        ),
    ] {
        let source = format!("{HEAD}func f(a {ty}) {{ }}\n{NO_MAIN}");
        must(std::fs::write(dir.0.join("main.vex"), source), "write");
        for (lang, want) in [("--lang=en", en), ("--lang=th", th)] {
            let out = dir.vex(&["check", lang, "--format=json", "main.vex"]);
            let json = text(&out.stdout);
            assert!(json.contains(want), "{ty}: want {want}\n{json}");
            assert!(json.contains("{ start, len }"), "{ty}: {json}");
        }
    }
}

/// ข้อความต้องบอกทางแก้โดยไม่ต้องเปิด JSON และ edit ต้องไม่แทนที่การเรียกด้วยชื่อชนิด
#[test]
fn hint_is_in_the_message_and_edits_only_replace_types() {
    let dir = TempDir::new("hint");
    let written = format!("func f(a []S) {{ }}\n{NO_MAIN}");
    let generic = "func g[T](x T, n usize) []T { return g(x, n) }\nfunc main() i32 {\n    io.println(g(mk(), 1).len)\n    return 0\n}\n";
    for (code, has_edit) in [(written.as_str(), true), (generic, false)] {
        let found = errors(&dir, code);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].2.contains("{ start, len }"), "{found:?}");
        let json = text(&dir.vex(&["check", "--format=json", "main.vex"]).stdout);
        assert_eq!(!json.contains("\"suggested_edits\":[]"), has_edit, "{json}");
    }
    let shown = text(&dir.vex(&["check", "--lang=th", "main.vex"]).stderr);
    assert!(shown.contains("{ start, len }"), "{shown}");
}
