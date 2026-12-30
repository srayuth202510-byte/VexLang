//! Acceptance tests ของ `match` บน `enum`/`Result` (`D-028`): JIT/AOT ตรงกัน, ความครบทุกกรณี และ ownership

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

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_match_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let path = self.0.join(name);
        must(std::fs::write(&path, content), "write file");
        path
    }

    /// รันทั้ง JIT และ AOT ภายใต้เพดาน address space 1 GiB (สำหรับ AOT) แล้วตรวจ exit code
    fn run_both(&self, name: &str, src: &str) -> (Output, Output) {
        let file = self.write(&format!("{name}.vex"), src);
        let bin = file.with_extension("bin");
        let built = vex(&["build", path_str(&file), "-o", path_str(&bin)]);
        assert!(built.status.success(), "build {name}: {}", stderr(&built));
        let aot = must(
            Command::new("sh")
                .args(["-c", "ulimit -v 1048576 && exec \"$0\"", path_str(&bin)])
                .output(),
            "run built binary",
        );
        let jit = vex(&["run", path_str(&file)]);
        assert_eq!(aot.status.code(), Some(0), "AOT {name}: {}", stderr(&aot));
        assert_eq!(jit.status.code(), Some(0), "JIT {name}: {}", stderr(&jit));
        (jit, aot)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PRELUDE: &str = r#"package main
use std/collections
use std/io

type Shape enum {
    Empty
    Circle(i64)
    Rect(i64, i64)
}

type Bag enum {
    Nothing
    List(i64, Vec[i64])
    Both(Vec[i64], Vec[i64])
}

type Holder struct {
    v Vec[i64]
    n i64
}

func mkv() Vec[i64] {
    var v Vec[i64] = vec_new(131072)
    v.push(7)
    return v
}

func mkr(ok bool) Result[Vec[i64], str] {
    if ok {
        return Ok(mkv())
    }
    return Err("no")
}

func done(ok bool) Result[void, str] {
    if ok {
        return Ok()
    }
    return Err("not done")
}

func change(inout r Result[Vec[i64], str]) {
    r = Err("gone")
}

func take(move v Vec[i64]) i64 {
    return 0
}

func grow(inout v Vec[i64]) {
    v.push(1)
}
"#;

fn main_fn(body: &str) -> String {
    format!("{PRELUDE}\npub func main() i32 {{\n{body}\n    return 0\n}}\n")
}

/// (ชื่อเคส, รหัส, ข้อความที่ต้องมี, เนื้อใน `main`)
fn assert_rejected(dir: &TempDir, cases: &[(&str, &str, &str, &str)]) {
    for (name, code, needle, body) in cases {
        let file = dir.write(&format!("{name}.vex"), &main_fn(body));
        let out = vex(&["check", "--lang=en", path_str(&file)]);
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(1), "{name} must be rejected: {err}");
        assert!(
            err.contains(&format!("error[{code}]")) && err.contains(needle),
            "{name}: expected {code} with {needle:?}, got: {err}"
        );
    }
}

#[test]
fn reads_payloads_the_same_way_in_jit_and_aot() {
    let dir = TempDir::new("payloads");
    let src = format!(
        r#"{PRELUDE}
type Opt[T] enum {{
    None
    Some(T)
}}

func area(s Shape) i64 {{
    match s {{
        Empty {{ return 0 }}
        Circle(r) {{ return r * r * 3 }}
        Rect(w, h) {{ return w * h }}
    }}
}}

func width(s Shape) i64 {{
    var out i64 = -1
    match s {{
        Rect(w, _) {{ out = w }}
        else {{ out = 0 }}
    }}
    return out
}}

func or_zero[T](o Opt[T], zero T) T {{
    match o {{
        Some(x) {{ return x }}
        None {{ return zero }}
    }}
}}

func next(inout calls i64) Result[i64, str] {{
    calls = calls + 1
    return Ok(calls)
}}

func fail(code i32) i32 {{
    io.eprint("failed")
    return code
}}

pub func main() i32 {{
    if area(Shape.Empty) != 0 || area(Shape.Circle(2)) != 12 || area(Shape.Rect(3, 4)) != 12 {{
        return fail(1)
    }}
    if width(Shape.Rect(5, 9)) != 5 || width(Shape.Circle(5)) != 0 {{
        return fail(2)
    }}
    some := Opt.Some(8)
    var none Opt[i64] = Opt.None
    if or_zero(some, 0) != 8 || or_zero(none, 3) != 3 {{
        return fail(3)
    }}
    match done(false) {{
        Ok {{ return fail(4) }}
        Err(msg) {{ io.println(msg) }}
    }}
    match done(true) {{ Ok {{ io.println("done") }} Err(_) {{ return fail(5) }} }}
    var calls i64 = 0
    match next(inout calls) {{
        Err(_) {{ return fail(6) }}
        Ok(n) {{
            if n != 1 {{
                return fail(7)
            }}
        }}
    }}
    if calls != 1 {{
        return fail(8)
    }}
    var sum i64 = 0
    for var i i64 = 0; i < 6; i = i + 1 {{
        var s Shape = Shape.Circle(i)
        if i == 4 {{
            s = Shape.Empty
        }}
        match s {{
            Circle(r) {{
                if r == 1 {{
                    continue
                }}
                s = Shape.Empty
                sum = sum + r
            }}
            else {{ break }}
        }}
    }}
    if sum != 5 {{
        return fail(9)
    }}
    return 0
}}
"#
    );
    let (jit, aot) = dir.run_both("payloads", &src);
    assert_eq!(stdout(&jit), "not done\ndone\n");
    assert_eq!(stdout(&aot), stdout(&jit));
}

#[test]
fn works_across_modules_and_in_vex_test() {
    let dir = TempDir::new("modules");
    dir.write(
        "shapes.vex",
        "package shapes\n\npub type Kind enum {\n    Small\n    Big(i64)\n}\n\npub func make(n i64) Kind {\n    if n > 10 {\n        return Kind.Big(n)\n    }\n    return Kind.Small\n}\n\nfunc size() i64 {\n    return 1\n}\n\npub func score(k Kind) i64 {\n    match k {\n        Big(size) { return size }\n        Small { return size() }\n    }\n}\n",
    );
    let test = dir.write(
        "shapes_test.vex",
        "package main\nuse std/testing\nuse shapes\n\nfunc TestKind(inout t testing.T) {\n    match shapes.make(20) {\n        Big(n) { t.eq(n, 20) }\n        Small { t.Fail(\"expected Big\") }\n    }\n    t.eq(shapes.score(shapes.make(1)), 1)\n    t.eq(shapes.score(shapes.make(30)), 30)\n}\n",
    );
    let out = vex(&["test", path_str(&test)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
}

#[test]
fn every_case_must_be_handled_exactly_once() {
    let dir = TempDir::new("exhaustive");
    assert_rejected(
        &dir,
        &[
            (
                "missing",
                "E0215",
                "`Empty`, `Rect`",
                "    match Shape.Circle(1) {\n        Circle(_) { }\n    }",
            ),
            (
                "missing_err",
                "E0215",
                "`Err`",
                "    match done(true) {\n        Ok { }\n    }",
            ),
            (
                "no_arms",
                "E0215",
                "`Ok`, `Err`",
                "    match done(true) { }",
            ),
            (
                "duplicate",
                "E0215",
                "already handled",
                "    match done(true) {\n        Ok { }\n        Ok { }\n        Err(_) { }\n    }",
            ),
            (
                "useless_else",
                "E0215",
                "nothing left",
                "    match done(true) {\n        Ok { }\n        Err(_) { }\n        else { }\n    }",
            ),
            (
                "else_first",
                "E0151",
                "last arm",
                "    match done(true) {\n        else { }\n        Ok { }\n    }",
            ),
            (
                "unknown",
                "E0201",
                "no variant `Oval`",
                "    match Shape.Empty {\n        Oval { }\n        else { }\n    }",
            ),
            (
                "qualified",
                "E0151",
                "only the variant name",
                "    match Shape.Empty {\n        Shape.Empty { }\n        else { }\n    }",
            ),
            (
                "too_few",
                "E0202",
                "has 2 field(s)",
                "    match Shape.Empty {\n        Rect(w) { }\n        else { }\n    }",
            ),
            (
                "unit_with_name",
                "E0202",
                "has 0 field(s)",
                "    match Shape.Empty {\n        Empty(x) { }\n        else { }\n    }",
            ),
            (
                "void_ok_with_name",
                "E0202",
                "has 0 field(s)",
                "    match done(true) {\n        Ok(x) { }\n        Err(_) { }\n    }",
            ),
            (
                "same_name_twice",
                "E0201",
                "bound twice",
                "    match Shape.Empty {\n        Rect(a, a) { }\n        else { }\n    }",
            ),
            (
                "not_an_enum",
                "E0202",
                "found `i64`",
                "    x := 1\n    match x {\n        else { }\n    }",
            ),
            (
                "as_value",
                "E0151",
                "cannot be used as a value",
                "    x := match done(true) {\n        Ok { }\n        Err(_) { }\n    }",
            ),
            (
                "immutable",
                "E0205",
                "names bound by `match`",
                "    match Shape.Empty {\n        Circle(r) { r = 2 }\n        else { }\n    }",
            ),
            (
                "out_of_scope",
                "E0201",
                "`r`",
                "    match Shape.Empty {\n        Circle(r) { }\n        else { }\n    }\n    y := r",
            ),
            ("reserved_name", "E0151", "", "    match := 1"),
            (
                "return_in_defer",
                "E0213",
                "",
                "    defer {\n        match done(true) {\n            Ok { return 1 }\n            Err(_) { }\n        }\n    }",
            ),
        ],
    );

    // ไม่ครบทุกทางที่ `return` ต้องยังเป็น error
    let partial = dir.write(
        "partial_return.vex",
        &format!("{PRELUDE}\nfunc f(s Shape) i64 {{\n    match s {{\n        Circle(r) {{ return r }}\n        else {{ }}\n    }}\n}}\npub func main() i32 {{ return 0 }}\n"),
    );
    let out = vex(&["check", path_str(&partial)]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("error[E0203]"), "{}", stderr(&out));
}

#[test]
fn ownership_region_and_taint_follow_the_matched_value() {
    let dir = TempDir::new("ownership");
    let on_ok = |arm: &str| {
        format!(
            "    var r Result[Vec[i64], str] = mkr(true)\n    match r {{\n        Ok(v) {{ {arm} }}\n        Err(_) {{ }}\n    }}"
        )
    };
    let cases = [
        ("bind_payload", "E0204", "still owns it", on_ok("w := v")),
        ("move_payload", "E0204", "still owns it", on_ok("_ = take(move v)")),
        ("wrap_payload", "E0204", "still owns it", on_ok("var o Result[Vec[i64], str] = Ok(v)")),
        ("push_payload", "E0205", "names bound by `match`", on_ok("v.push(1)")),
        ("inout_payload", "E0205", "", on_ok("grow(inout v)")),
        ("assign_source", "E0204", "while `match` is reading", on_ok("r = mkr(true)")),
        ("move_source", "E0204", "while `match` is reading", on_ok("q := r")),
        ("inout_source", "E0204", "while `match` is reading", on_ok("change(inout r)")),
        ("try_source", "E0204", "while `match` is reading", format!("    return 0\n}}\nfunc f() Result[i64, str] {{\n{}\n    return Ok(1)\n}}\nfunc g() i32 {{", on_ok("w := r?"))),
        ("return_payload", "E0204", "still owns it", format!("    return 0\n}}\nfunc f() Vec[i64] {{\n{}\n    return mkv()\n}}\nfunc g() i32 {{", on_ok("return v"))),
        ("field_of_payload", "E0204", "still owns it", "    var r Result[Holder, str] = Ok(Holder { v: mkv(), n: 1 })\n    match r {\n        Ok(h) { w := h.v }\n        Err(_) { }\n    }".to_string()),
        ("moved_in_one_arm", "E0208", "", "    v := mkv()\n    match done(true) {\n        Ok { w := v }\n        Err(_) { }\n    }\n    _ = v.len()".to_string()),
        ("moved_before", "E0208", "", "    r := mkr(true)\n    q := r\n    match r {\n        Ok(v) { }\n        Err(_) { }\n    }".to_string()),
        ("wrapped_in_temporary", "E0208", "", "    v := mkv()\n    match Bag.List(1, v) {\n        List(n, w) { _ = w.len() }\n        else { }\n    }\n    _ = v.len()".to_string()),
        ("defer_reads_moved", "E0208", "", "    v := mkv()\n    defer {\n        match done(true) {\n            Ok { _ = v.len() }\n            Err(_) { }\n        }\n    }\n    w := v".to_string()),
        ("arena_escape", "E0209", "", "    var out str = \"\"\n    @arena(1024) {\n        var r Result[str, str] = Ok(arena_str(\"x\"))\n        match r {\n            Ok(s) { out = s }\n            Err(_) { }\n        }\n    }".to_string()),
        ("zero_on_free_taint", "E0221", "", "    @arena(1024, zero_on_free) {\n        var r Result[str, str] = Ok(arena_str(\"x\"))\n        match r {\n            Ok(s) { _ = dbg(s) }\n            Err(_) { }\n        }\n    }".to_string()),
    ];
    let cases: Vec<(&str, &str, &str, &str)> = cases
        .iter()
        .map(|(n, c, m, b)| (*n, *c, *m, b.as_str()))
        .collect();
    assert_rejected(&dir, &cases);

    // ค่า Copy ออกจาก arena ได้, ต้นทางที่ไม่มี container แก้ได้ และหลังจบ `match` ใช้ต้นทางได้ตามปกติ
    let ok = dir.write(
        "allowed.vex",
        &main_fn(
            "    var n usize = 0\n    var k i64 = 0\n    @arena(1024) {\n        var a Result[str, str] = Ok(arena_str(\"x\"))\n        match a {\n            Ok(s) { n = s.len }\n            Err(_) { }\n        }\n    }\n    var c Shape = Shape.Circle(1)\n    match c {\n        Circle(x) {\n            c = Shape.Empty\n            k = x\n        }\n        else { }\n    }\n    var r Result[Vec[i64], str] = mkr(true)\n    for {\n        match r {\n            Ok(v) {\n                _ = v.len()\n                break\n            }\n            Err(_) { }\n        }\n    }\n    r = mkr(false)\n    q := r",
        ),
    );
    let out = vex(&["check", path_str(&ok)]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

/// ค่าละ 1 MiB วน 2,000 รอบใต้เพดาน 1 GiB: leak จะจองไม่สำเร็จ, double-free ถูก glibc abort
#[test]
fn matched_containers_are_freed_exactly_once_on_every_exit() {
    let dir = TempDir::new("drops");
    let src = format!(
        r#"{PRELUDE}
func bag(i i64) Bag {{
    if i % 3 == 0 {{
        return Bag.Nothing
    }}
    if i % 3 == 1 {{
        return Bag.List(i, mkv())
    }}
    return Bag.Both(mkv(), mkv())
}}

func first(v Vec[i64]) i64 {{
    match v.get(0) {{
        Ok(x) {{ return x }}
        Err(_) {{ return -1 }}
    }}
}}

func early(ok bool) i64 {{
    match mkr(ok) {{
        Ok(v) {{
            var got i64 = 0
            defer {{ got = first(v) }}
            return first(v)
        }}
        Err(_) {{ return 7 }}
    }}
}}

func question(ok bool) Result[i64, str] {{
    match mkr(true) {{
        Ok(v) {{
            done(ok)?
            return Ok(first(v))
        }}
        Err(e) {{ return Err(e) }}
    }}
}}

func loops() i64 {{
    var n i64 = 0
    for var i i64 = 0; i < 4; i = i + 1 {{
        match mkr(true) {{
            Ok(v) {{
                n = n + first(v)
                if i == 1 {{
                    continue
                }}
                if i == 2 {{
                    break
                }}
            }}
            Err(_) {{ }}
        }}
    }}
    return n
}}

func nested() i64 {{
    v := mkv()
    match Bag.List(1, v) {{
        List(n, w) {{
            r := mkr(true)
            match r {{
                Ok(x) {{ return n * first(w) * first(x) }}
                Err(_) {{ return 0 }}
            }}
        }}
        else {{ return 0 }}
    }}
}}

pub func main() i32 {{
    for var i i64 = 0; i < 2000; i = i + 1 {{
        b := bag(i)
        match b {{
            List(n, v) {{
                if n != i || first(v) != 7 {{
                    return 1
                }}
            }}
            Both(_, v) {{
                if first(v) != 7 {{
                    return 2
                }}
            }}
            Nothing {{ }}
        }}
        match bag(i) {{
            Both(v, _) {{ _ = v.len() }}
            else {{ }}
        }}
        if early(true) != 7 || early(false) != 7 || loops() != 21 || nested() != 49 {{
            return 3
        }}
        match question(i % 2 == 0) {{
            Ok(x) {{
                if x != 7 {{
                    return 4
                }}
            }}
            Err(_) {{
                if i % 2 == 0 {{
                    return 5
                }}
            }}
        }}
    }}
    return 0
}}
"#
    );
    let _ = dir.run_both("drops", &src);
}

/// `ensures` ต้องถูกตรวจที่ `return` ภายในแขนของ `match` ด้วย (`D-018`)
#[test]
fn ensures_is_checked_inside_arms() {
    let dir = TempDir::new("ensures");
    let file = dir.write(
        "ensures.vex",
        &format!("{PRELUDE}\nfunc f(s Shape, n i64) i64 ensures n > 0 {{\n    match s {{\n        Circle(r) {{ return r }}\n        else {{ return 0 }}\n    }}\n}}\n\npub func main() i32 {{\n    _ = f(Shape.Circle(1), 0)\n    return 0\n}}\n"),
    );
    let out = vex(&["run", path_str(&file)]);
    assert_ne!(out.status.code(), Some(0));
    assert!(stderr(&out).contains("E0214"), "{}", stderr(&out));
}

#[test]
fn fmt_keeps_match_readable_and_is_idempotent() {
    let dir = TempDir::new("fmt");
    let file = dir.write(
        "messy.vex",
        "package main\n\nfunc f(r Result[i64,str]) i64 {\n  match   r{\n  Ok(n){return n}\n      Err( _ ) {\n  return 0\n}\n  }\n}\n",
    );
    let out = vex(&["fmt", "--write", path_str(&file)]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let once = must(std::fs::read_to_string(&file), "read formatted");
    assert!(once.contains("    match r {\n        Ok(n) {"), "{once}");
    assert!(
        once.contains("        Err(_) {\n            return 0\n        }\n    }\n"),
        "{once}"
    );
    let _ = vex(&["fmt", "--write", path_str(&file)]);
    assert_eq!(must(std::fs::read_to_string(&file), "read again"), once);
}
