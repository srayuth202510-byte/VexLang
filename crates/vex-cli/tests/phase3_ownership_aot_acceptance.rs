//! Regression acceptance tests สำหรับ `BUG-015` .. `BUG-021`, `BUG-023` (ownership ของ container, ความตรงกันของ JIT/AOT, runtime shim)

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

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_p3_own_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            must(std::fs::create_dir_all(parent), "create parent dir");
        }
        must(std::fs::write(&path, content), "write file");
        path
    }

    fn build(&self, name: &str, content: &str) -> PathBuf {
        let src = self.write(name, content);
        let bin = src.with_extension("bin");
        let out = vex(&["build", path_str(&src), "-o", path_str(&bin)]);
        assert!(out.status.success(), "build {name}: {}", stderr(&out));
        bin
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const PRELUDE: &str = r#"package main
import "std/collections"
import "std/text"

type Holder struct {
    v Vec[i64]
    n i64
}

type Pair struct {
    a Vec[i64]
    b Vec[i64]
}

type Shape enum {
    List(Vec[i64])
    Empty
}

func mkv() Vec[i64] {
    var v Vec[i64] = vec_new(2)
    v.push(1)
    return v
}

func mkh() Holder {
    return Holder { v: mkv(), n: 1 }
}

func mkr() Result[Vec[i64], str] {
    return Ok(mkv())
}

func eat(move h Holder) i64 {
    return h.n
}
"#;

/// ตรวจว่า `vex check` ปฏิเสธทุกเคสด้วยรหัสที่คาด (ชื่อเคส, รหัส, โค้ด)
fn assert_rejected(dir: &TempDir, cases: &[(&str, &str, &str)]) {
    for (name, code, body) in cases {
        let src = dir.write(&format!("{name}.vex"), &format!("{PRELUDE}\n{body}\n"));
        let out = vex(&["check", path_str(&src)]);
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(1), "{name} must be rejected: {err}");
        assert!(
            err.contains(&format!("error[{code}]")),
            "{name}: expected {code}, got: {err}"
        );
    }
}

#[test]
fn bug015_every_way_of_moving_a_container_marks_source_moved() {
    let dir = TempDir::new("bug015");
    let main = |body: &str| format!("pub func main() i32 {{\n{body}\n    return 0\n}}");
    let cases = [
        ("short_decl", "E0208", main("    v := mkv()\n    w := v\n    _ = v.len()")),
        ("var_decl", "E0208", main("    v := mkv()\n    var w Vec[i64] = v\n    _ = v.len()")),
        ("assign", "E0208", main("    v := mkv()\n    var w Vec[i64] = mkv()\n    w = v\n    _ = v.len()")),
        ("map", "E0208", main("    var m Map[str, i64] = map_new(1)\n    n := m\n    _ = m.get(\"a\")")),
        ("slotmap", "E0208", main("    var m SlotMap[i64] = slotmap_new(1)\n    n := m\n    _ = m.Len()")),
        ("ok_wrap", "E0208", main("    v := mkv()\n    var r Result[Vec[i64], str] = Ok(v)\n    _ = v.len()")),
        ("struct_lit", "E0208", main("    v := mkv()\n    h := Holder { v: v, n: 1 }\n    _ = v.len()")),
        ("enum_variant", "E0208", main("    v := mkv()\n    s := Shape.List(v)\n    _ = v.len()")),
        ("twice_in_literal", "E0208", main("    v := mkv()\n    p := Pair { a: v, b: v }")),
        ("aggregate", "E0208", main("    h := mkh()\n    g := h\n    _ = h.n")),
        ("in_loop", "E0208", main("    v := mkv()\n    for var i i64 = 0; i < 2; i = i + 1 {\n        w := v\n    }")),
        ("defer_reads_moved", "E0208", main("    v := mkv()\n    defer { _ = v.len() }\n    w := v")),
        ("two_defers_move", "E0208", main("    h := mkh()\n    defer { _ = eat(move h) }\n    defer { _ = eat(move h) }")),
        ("defer_in_loop", "E0208", main("    h := mkh()\n    for var i i64 = 0; i < 2; i = i + 1 {\n        defer { _ = eat(move h) }\n    }")),
        ("use_after_field_move", "E0208", main("    h := mkh()\n    w := h.v\n    _ = h.n")),
        ("field_moved_twice", "E0208", main("    h := mkh()\n    p := Pair { a: h.v, b: h.v }")),
        ("field_move_in_loop", "E0208", main("    h := mkh()\n    for var i i64 = 0; i < 2; i = i + 1 {\n        w := h.v\n    }")),
        ("field_move_via_pointer", "E0204", main("    h := mkh()\n    p := &h\n    unsafe {\n        w := (*p).v\n    }")),
        ("field_move_from_let", "E0204", "func f(h Holder) Vec[i64] {\n    return h.v\n}\npub func main() i32 { return 0 }".to_string()),
        ("field_move_from_inout", "E0204", "func f(inout h Holder) {\n    w := h.v\n}\npub func main() i32 { return 0 }".to_string()),
        ("result_field_move", "E0204", "type Boxed struct {\n    r Result[Vec[i64], str]\n}\npub func main() i32 {\n    b := Boxed { r: mkr() }\n    r := b.r\n    return 0\n}".to_string()),
        ("wrapped_in_temporary", "E0208", main("    v := mkv()\n    _ = Shape.List(v).tag\n    _ = v.len()")),
        ("nested_container", "E0204", main("    var o Vec[Vec[i64]] = vec_new(1)\n    o.push(mkv())")),
        ("let_param", "E0204", "func f(v Vec[i64]) Vec[i64] {\n    return v\n}\npub func main() i32 { return 0 }".to_string()),
        ("inout_param", "E0204", "func f(inout v Vec[i64]) {\n    w := v\n}\npub func main() i32 { return 0 }".to_string()),
        ("try_twice", "E0208", "func f() Result[i64, str] {\n    r := mkr()\n    a := r?\n    b := r?\n    return Ok(0)\n}\npub func main() i32 { return 0 }".to_string()),
    ];
    let cases: Vec<(&str, &str, &str)> =
        cases.iter().map(|(n, c, b)| (*n, *c, b.as_str())).collect();
    assert_rejected(&dir, &cases);
}

#[test]
fn bug016_region_and_taint_through_qualified_std_calls_and_must() {
    let dir = TempDir::new("bug016");
    assert_rejected(
        &dir,
        &[
            (
                "qualified_vec_new",
                "E0209",
                "func f() Vec[i64] {\n    @arena(1024) {\n        var v Vec[i64] = collections.vec_new(4)\n        return v\n    }\n}\npub func main() i32 { return 0 }",
            ),
            (
                "qualified_map_new",
                "E0209",
                "func f() Map[str, i64] {\n    @arena(1024) {\n        var m Map[str, i64] = collections.map_new(4)\n        return m\n    }\n}\npub func main() i32 { return 0 }",
            ),
            (
                "nfc",
                "E0209",
                "func f() str {\n    @arena(1024) {\n        return text.nfc(arena_str(\"x\"))\n    }\n}\npub func main() i32 { return 0 }",
            ),
            (
                "taint_qualified_vec_new",
                "E0221",
                "pub func main() i32 {\n    @arena(1024, zero_on_free) {\n        var v Vec[i64] = collections.vec_new(4)\n        _ = dbg(v.get(0))\n    }\n    return 0\n}",
            ),
        ],
    );

    let must = dir.write(
        "must_test.vex",
        r#"package demo
import "std/testing"

func wrap(s str) Result[str, str] {
    return Ok(s)
}

func TestEscape(inout t testing.T) {
    var o str = ""
    @arena(1024) {
        o = t.must(wrap(arena_str("hello")))
    }
    t.eq(o, "hello")
}
"#,
    );
    let out = vex(&["check", path_str(&must)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("error[E0209]"), "{}", stderr(&out));
}

/// วนสร้าง container ขนาด 1 MiB ที่ซ้อนอยู่ในทุกรูปแบบ 2,000 รอบ ภายใต้เพดาน address space 1 GiB
///
/// ถ้ามีรูปแบบใด leak การจองจะล้มเหลวด้วย `E0910`; ถ้า double-free glibc จะ abort
#[test]
fn bug017_containers_inside_aggregates_are_freed_exactly_once() {
    let dir = TempDir::new("bug017");
    let src = r#"package main
import "std/collections"

type Holder struct {
    v Vec[i64]
    n i64
}

type Shape enum {
    Empty
    Wrap(i64, Holder)
}

func big() Vec[i64] {
    var v Vec[i64] = vec_new(131072)
    v.push(7)
    return v
}

func mk(ok bool) Result[Vec[i64], str] {
    v := big()
    if ok {
        return Ok(v)
    }
    return Err("no")
}

func eat(move h Holder) i64 {
    return h.n
}

func replace(inout h Holder) {
    h.v = big()
    h = Holder { v: big(), n: 2 }
}

func early() Result[i64, str] {
    h := Holder { v: big(), n: 1 }
    v := mk(false)?
    return Ok(h.n)
}

func round(i i64) Result[i64, str] {
    unused := mk(true)
    v := mk(true)?
    var h Holder = Holder { v: v, n: 1 }
    replace(inout h)
    s := Shape.Wrap(1, Holder { v: big(), n: 1 })
    var r Result[Vec[i64], str] = mk(true)
    r = mk(true)
    if i % 2 == 0 {
        g := Holder { v: big(), n: 1 }
        _ = eat(move g)
    }
    _ = mk(true)
    big()
    e := early()
    if e.is_ok {
        return Err("early")
    }
    first := h.v.get(0)?
    return Ok(first)
}

pub func main() i32 {
    for var i i64 = 0; i < 2000; i = i + 1 {
        r := round(i)
        if r.is_err {
            return 3
        }
    }
    return 0
}
"#;
    let bin = dir.build("drops.vex", src);
    let out = Command::new("sh")
        .args(["-c", "ulimit -v 1048576 && exec \"$0\"", path_str(&bin)])
        .output()
        .expect("run built binary");
    assert_eq!(out.status.code(), Some(0), "AOT: {}", stderr(&out));

    let jit = vex(&["run", path_str(&dir.0.join("drops.vex"))]);
    assert_eq!(jit.status.code(), Some(0), "JIT: {}", stderr(&jit));
}

/// เพดานหน่วยความจำเดียวกับ `bug017`: ย้ายออกจากฟิลด์ และค่าชั่วคราวที่ถูกยืม (`D-026`)
#[test]
fn d026_field_moves_and_temporaries_are_freed_exactly_once() {
    let dir = TempDir::new("d026");
    let bin = dir.build("temps.vex", TEMPS_SRC);
    let out = Command::new("sh")
        .args(["-c", "ulimit -v 1048576 && exec \"$0\"", path_str(&bin)])
        .output();
    let out = must(out, "run built binary");
    assert_eq!(out.status.code(), Some(0), "AOT: {}", stderr(&out));

    let jit = vex(&["run", path_str(&dir.0.join("temps.vex"))]);
    assert_eq!(jit.status.code(), Some(0), "JIT: {}", stderr(&jit));
}

const TEMPS_SRC: &str = r#"package main
import "std/collections"

type Holder struct {
    v Vec[i64]
    w Vec[i64]
    n i64
}

type Outer struct {
    h Holder
    m Vec[i64]
}

func big(n i64) Vec[i64] {
    var v Vec[i64] = vec_new(131072)
    v.push(n)
    return v
}

func mkh(n i64) Holder {
    return Holder { v: big(n), w: big(n + 1), n: n }
}

func mk(ok bool) Result[Vec[i64], str] {
    if ok {
        return Ok(big(1))
    }
    return Err("no")
}

func take_field(move h Holder) Vec[i64] {
    return h.v
}

func eat(move v Vec[i64]) usize {
    return v.len()
}

func size(v Vec[i64], n usize) usize {
    return v.len() + n
}

func is_full(r Result[Vec[i64], str]) bool {
    return r.is_ok
}

func fail() Result[usize, str] {
    return Err("x")
}

func early() Result[usize, str] {
    return Ok(size(big(1), fail()?))
}

func missing() Result[i64, str] {
    x := big(1).get(5)?
    return Ok(x)
}

func fields(i i64) Result[i64, str] {
    var h Holder = mkh(i)
    v := h.v
    h = Holder { v: big(9), w: big(9), n: 9 }
    a := v.get(0)?
    b := take_field(move h).get(0)?
    o := Outer { h: mkh(5), m: big(6) }
    inner := o.h
    if i % 2 == 0 {
        k := mkh(1)
        _ = eat(move k.w)
    }
    c := inner.w.get(0)?
    if a != i || b != 9 || c != 6 {
        return Err("value")
    }
    return Ok(0)
}

func temps(i i64) Result[i64, str] {
    n := big(1).len() + mkh(2).v.len()
    if n != usize(2) || size(big(1), big(2).len()) != usize(2) {
        return Err("size")
    }
    if i > 5 && big(3).len() == usize(1) || mk(false).is_ok {
        _ = mkh(3).n
    }
    owned := big(4)
    if !is_full(Ok(owned)) || !mk(true).is_ok {
        return Err("full")
    }
    var k usize = usize(0)
    for k < big(1).len() + usize(1) {
        k = k + usize(1)
        if big(1).len() != usize(1) {
            break
        }
    }
    defer { _ = big(8).len() }
    if early().is_ok || missing().is_ok {
        return Err("early")
    }
    return Ok(mkh(7).n)
}

pub func main() i32 {
    for var i i64 = 0; i < 1000; i = i + 1 {
        if fields(i).is_err {
            return 3
        }
        if temps(i).is_err {
            return 4
        }
    }
    return 0
}
"#;

#[test]
fn bug018_aot_text_matches_jit() {
    let dir = TempDir::new("bug018");
    let src = r#"package main
import "std/text"
import "std/io"

func show(s str) {
    io.println(text.nfc(s))
    for var i usize = usize(0); i <= s.len; i = i + usize(1) {
        for var n usize = text.grapheme_next(s, i); n > usize(0); n = n - usize(1) {
            io.print("*")
        }
        io.println("")
    }
}

pub func main() i32 {
    show("ป\u{0E48}\u{0E38}")
    show("cafe\u{0301} c\u{0327}\u{0301} a\u{0316}\u{0301}\u{0308}")
    show("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}x\r\ny")
    show("ກ\u{0EB3}ນ\u{0EBB}\u{0EC9} e\u{1AB0}\u{20D0}\u{FE20}\u{1DC0}")
    show("\u{0301}\u{0E48}\u{0E38}a")
    show("")
    return 0
}
"#;
    let bin = dir.build("text.vex", src);
    let aot = Command::new(&bin).output().expect("run built binary");
    let jit = vex(&["run", path_str(&dir.0.join("text.vex"))]);
    assert_eq!(aot.status.code(), Some(0), "{}", stderr(&aot));
    assert_eq!(jit.status.code(), Some(0), "{}", stderr(&jit));
    assert_eq!(stdout(&aot), stdout(&jit));
    // ยืนยันค่าจริง ไม่ใช่แค่ว่าสองฝั่งผิดเหมือนกัน
    let text = stdout(&aot);
    assert!(text.starts_with("ป\u{0E38}\u{0E48}\n"), "{text}");
    assert!(text.contains("caf\u{00E9} "), "{text}");
}

#[test]
fn bug019_aot_os_args_and_clock_are_real() {
    let dir = TempDir::new("bug019");
    let bin = dir.build(
        "env.vex",
        r#"package main
import "std/os"
import "std/io"
import "std/clock"

pub func main() i32 {
    args := os.args()
    for var i usize = usize(1); i < args.len; i = i + usize(1) {
        io.println(args[i])
    }
    if clock.now_ms() < u64(1600000000000) {
        return 4
    }
    return 0
}
"#,
    );
    let out = Command::new(&bin)
        .args(["สวัสดี", "two words"])
        .output()
        .expect("run built binary");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "สวัสดี\ntwo words\n");
}

#[test]
fn bug020_aot_allocation_failure_and_overflow_fail_closed() {
    let dir = TempDir::new("bug020");
    for (name, body) in [
        (
            "vec_overflow",
            "    var v Vec[i64] = vec_new(4611686018427387904)\n    v.push(1)",
        ),
        (
            "map_overflow",
            "    var m Map[i64, i64] = map_new(4611686018427387904)\n    m.insert(1, 1)",
        ),
        (
            "push_oom",
            "    var v Vec[i64] = vec_new(1)\n    for {\n        v.push(1)\n    }",
        ),
    ] {
        let bin = dir.build(
            &format!("{name}.vex"),
            &format!(
                "package main\nimport \"std/collections\"\npub func main() i32 {{\n{body}\n    return 0\n}}\n"
            ),
        );
        let out = Command::new("sh")
            .args(["-c", "ulimit -v 262144 && exec \"$0\"", path_str(&bin)])
            .output()
            .expect("run built binary");
        assert_eq!(out.status.code(), Some(1), "{name}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("error[E0910]: out of memory"),
            "{name}: {}",
            stderr(&out)
        );
    }
}

#[cfg(unix)]
#[test]
fn bug021_dependency_symlink_loops_and_escapes_are_rejected() {
    use std::os::unix::fs::symlink;

    for (name, target, expected) in [
        ("self_loop", ".", "directory symlink loop"),
        ("outside", "../elsewhere", "outside the dependency root"),
    ] {
        let dir = TempDir::new(&format!("bug021_{name}"));
        dir.write("elsewhere/x.vex", "package x\n");
        dir.write(
            "dep/util.vex",
            "package util\npub func val() i32 { return 0 }\n",
        );
        dir.write(
            "vex.toml",
            "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = { path = \"dep\" }\n",
        );
        let main = dir.write(
            "main.vex",
            "package main\npub func main() i32 { return 0 }\n",
        );

        let ok = vex(&["check", path_str(&main)]);
        assert_eq!(ok.status.code(), Some(0), "baseline: {}", stderr(&ok));

        symlink(target, dir.0.join("dep/link")).expect("create symlink");
        let out = vex(&["check", path_str(&main)]);
        // `E0003` (IO error) ใช้ EXIT_SOFTWARE ตามสัญญา exit code เดิมของ CLI
        assert_eq!(out.status.code(), Some(70), "{name}: {}", stderr(&out));
        assert!(stderr(&out).contains(expected), "{name}: {}", stderr(&out));
    }
}

/// `BUG-023`: literal ที่ส่งให้ฟังก์ชัน std ต้องได้ชนิดของพารามิเตอร์ ทั้ง JIT และ AOT
#[test]
fn bug023_std_call_literals_take_the_parameter_type() {
    let dir = TempDir::new("bug023");
    let cases = [
        ("literal", "os.exit(3)", 3),
        ("negative", "os.exit(-1)", 255),
        ("expr", "os.exit(1 + 2 * 3)", 7),
        ("typed", "os.exit(i32(4))", 4),
        ("variable", "c := i32(5)\n    os.exit(c)", 5),
        ("mixed", "c := i32(5)\n    os.exit(1 + c)", 6),
        (
            "grapheme",
            "n := text.grapheme_next(\"ab\", 1)\n    os.exit(i32(n))",
            2,
        ),
    ];
    for (name, body, code) in cases {
        let file = format!("{name}.vex");
        let src = format!(
            "package main\nimport \"std/os\"\nimport \"std/text\"\npub func main() i32 {{\n    {body}\n    return 99\n}}\n"
        );
        let bin = dir.build(&file, &src);
        let aot = must(Command::new(&bin).output(), "run built binary");
        assert_eq!(
            aot.status.code(),
            Some(code),
            "AOT {name}: {}",
            stderr(&aot)
        );
        let jit = vex(&["run", path_str(&dir.0.join(&file))]);
        assert_eq!(
            jit.status.code(),
            Some(code),
            "JIT {name}: {}",
            stderr(&jit)
        );
    }
}
