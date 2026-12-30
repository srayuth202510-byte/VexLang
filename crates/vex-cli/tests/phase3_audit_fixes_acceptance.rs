//! Regression acceptance tests for Phase 3 audit bugs (`BUG-007` .. `BUG-014`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn path_str(path: &Path) -> &str {
    match path.to_str() {
        Some(s) => s,
        None => panic!("non-UTF-8 path"),
    }
}

fn run(args: &[&str]) -> Output {
    match Command::new(env!("CARGO_BIN_EXE_vex"))
        .args(args.iter().copied())
        .output()
    {
        Ok(out) => out,
        Err(e) => panic!("failed to run vex: {e}"),
    }
}

fn run_with_stdin(bin: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = match Command::new(bin)
        .args(args.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => panic!("failed to spawn {}: {e}", bin.display()),
    };
    if let Some(mut stdin) = child.stdin.take()
        && let Err(e) = stdin.write_all(input)
    {
        panic!("failed to write stdin: {e}");
    }
    match child.wait_with_output() {
        Ok(out) => out,
        Err(e) => panic!("failed to wait on {}: {e}", bin.display()),
    }
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vex_p3_audit_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        panic!("failed to create temp dir {}: {e}", dir.display());
    }
    dir
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        panic!("failed to create parent {}: {e}", parent.display());
    }
    if let Err(e) = std::fs::write(path, content) {
        panic!("failed to write {}: {e}", path.display());
    }
}

#[test]
fn bug007_t_eq_enum_payload_and_nested() {
    let dir = fresh_dir("bug007");

    // 1. Different Int payloads MUST fail
    let diff_int = dir.join("diff_int_test.vex");
    write_file(
        &diff_int,
        r#"package eqdemo
import "std/testing"

type Value enum {
    Int(i64)
    Text(str)
}

func TestDiffInt(inout t testing.T) {
    t.eq(Value.Int(1), Value.Int(2))
}
"#,
    );
    let out = run(&["test", path_str(&diff_int), "--format=json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected failure, got: {stdout}"
    );
    assert!(stdout.contains("\"ok\":false"), "{stdout}");
    assert!(stdout.contains("\"failed\":1"), "{stdout}");

    // 2. Different Thai str payloads MUST fail
    let diff_str = dir.join("diff_str_test.vex");
    write_file(
        &diff_str,
        r#"package eqdemo
import "std/testing"

type Value enum {
    Int(i64)
    Text(str)
}

func TestDiffText(inout t testing.T) {
    t.eq(Value.Text("ก"), Value.Text("ข"))
}
"#,
    );
    let out = run(&["test", path_str(&diff_str), "--format=json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected failure, got: {stdout}"
    );
    assert!(stdout.contains("\"ok\":false"), "{stdout}");
    assert!(stdout.contains("\"failed\":1"), "{stdout}");

    // 3. Equal payloads (including nested enums and Thai str) MUST pass
    let equal_ok = dir.join("equal_ok_test.vex");
    write_file(
        &equal_ok,
        r#"package eqdemo
import "std/testing"

type Inner enum {
    Num(i64)
    Word(str)
}

type Outer enum {
    Empty
    Wrap(Inner)
    Pair(i64, str)
}

func TestEqualEnums(inout t testing.T) {
    t.eq(Outer.Empty, Outer.Empty)
    t.eq(Outer.Wrap(Inner.Num(42)), Outer.Wrap(Inner.Num(42)))
    t.eq(Outer.Wrap(Inner.Word("สวัสดี")), Outer.Wrap(Inner.Word("สวัสดี")))
    t.eq(Outer.Pair(7, "ไทย"), Outer.Pair(7, "ไทย"))
}

func TestNestedDiffFails(inout t testing.T) {
    t.eq(Outer.Wrap(Inner.Num(1)), Outer.Wrap(Inner.Num(2)))
}
"#,
    );
    let out = run(&["test", path_str(&equal_ok), "--format=json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("\"passed\":1"), "{stdout}");
    assert!(stdout.contains("\"failed\":1"), "{stdout}");

    // 4. Enum containing non-comparable struct MUST fail vex check with E0202
    let non_cmp = dir.join("non_cmp_test.vex");
    write_file(
        &non_cmp,
        r#"package eqdemo
import "std/testing"

type Point struct {
    x i64
}

type Holder enum {
    Pt(Point)
}

func TestBadEq(inout t testing.T) {
    t.eq(Holder.Pt(Point { x: 1 }), Holder.Pt(Point { x: 1 }))
}
"#,
    );
    let out = run(&["check", path_str(&non_cmp)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0202"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug008_arena_escape_and_taint_via_enum_and_pointer_cast() {
    let dir = fresh_dir("bug008");

    // 1. Arena escape via enum return -> E0209
    let esc_enum = dir.join("esc_enum.vex");
    write_file(
        &esc_enum,
        r#"package main

type Value enum {
    Text(str)
}

func leak() Value {
    @arena(1024) {
        s := arena_str("secret")
        return Value.Text(s)
    }
}

pub func main() i32 {
    _ = leak()
    return 0
}
"#,
    );
    let out = run(&["check", path_str(&esc_enum)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0209"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. zero_on_free taint via enum into dbg -> E0221
    let dbg_enum = dir.join("dbg_enum.vex");
    write_file(
        &dbg_enum,
        r#"package main

type Value enum {
    Text(str)
}

pub func main() i32 {
    @arena(1024, zero_on_free) {
        s := arena_str("top-secret")
        _ = dbg(Value.Text(s))
    }
    return 0
}
"#,
    );
    let out = run(&["check", path_str(&dbg_enum)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0221"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 3. Local stack ref escape via enum -> E0209
    let local_enum = dir.join("local_enum.vex");
    write_file(
        &local_enum,
        r#"package main

type Wrap enum {
    Ptr(*const i64)
}

func bad() Wrap {
    x := 99
    return Wrap.Ptr(&x)
}

pub func main() i32 {
    _ = bad()
    return 0
}
"#,
    );
    let out = run(&["check", path_str(&local_enum)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0209"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 4. Local stack ref escape via PointerCast -> E0209
    let local_cast = dir.join("local_cast.vex");
    write_file(
        &local_cast,
        r#"package main

func bad() *const i64 {
    x := 42
    p := &x
    return unsafe { (*const i64)(p) }
}

pub func main() i32 {
    _ = bad()
    return 0
}
"#,
    );
    let out = run(&["check", path_str(&local_cast)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0209"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 5. Arena ref escape via PointerCast -> E0209
    let arena_cast = dir.join("arena_cast.vex");
    write_file(
        &arena_cast,
        r#"package main

func bad() *const u8 {
    @arena(1024) {
        var buf []u8 = arena_alloc(usize(8))
        return unsafe { (*const u8)(&buf[0]) }
    }
}

pub func main() i32 {
    _ = bad()
    return 0
}
"#,
    );
    let out = run(&["check", path_str(&arena_cast)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0209"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug009_os_exit_inside_vex_test_fails_closed_with_json() {
    let dir = fresh_dir("bug009");
    let test_file = dir.join("exit_test.vex");
    write_file(
        &test_file,
        r#"package exitdemo
import "std/os"
import "std/testing"

func helper_exit() {
    os.exit(i32(0))
}

func TestDirectExit(inout t testing.T) {
    os.exit(i32(0))
}

func TestHelperExit(inout t testing.T) {
    helper_exit()
}

func TestStillRuns(inout t testing.T) {
    t.eq(i64(2), i64(2))
}
"#,
    );

    let out = run(&["test", path_str(&test_file), "--format=json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("\"ok\":false"), "{stdout}");
    assert!(stdout.contains("\"passed\":1"), "{stdout}");
    assert!(stdout.contains("\"failed\":2"), "{stdout}");
    assert!(stdout.contains("E0910"), "{stdout}");
    assert!(stdout.contains("os.exit"), "{stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug010_locked_rejects_target_hidden_and_parent_imports() {
    let dir = fresh_dir("bug010");
    let dep = dir.join("dep");
    write_file(
        &dep.join("dep.vex"),
        "package dep\npub func ok() i64 { return 1 }\n",
    );
    write_file(
        &dep.join("target/evil.vex"),
        "package evil\npub func bad() i64 { return 2 }\n",
    );
    write_file(
        &dep.join(".hidden/secret.vex"),
        "package secret\npub func bad() i64 { return 3 }\n",
    );
    write_file(
        &dir.join("outside.vex"),
        "package outside\npub func bad() i64 { return 4 }\n",
    );
    write_file(
        &dir.join("vex.toml"),
        "name = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = { path = \"dep\" }\n",
    );

    let cases = [
        ("target_dep", "import \"dep/target/evil\"\n"),
        ("target_rel", "import \"dep/target/evil.vex\"\n"),
        ("hidden_dep", "import \"dep/.hidden/secret\"\n"),
        ("parent_esc", "import \"../outside\"\n"),
    ];
    for (name, imp) in cases {
        let entry = dir.join(format!("{name}.vex"));
        write_file(
            &entry,
            &format!("package main\n{imp}pub func main() i32 {{ return 0 }}\n"),
        );
        let out = run(&["check", path_str(&entry)]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{name}: {stderr}");
        assert!(stderr.contains("E0201"), "{name}: {stderr}");
    }

    // Direct local target/ import also forbidden
    write_file(
        &dir.join("target/local_evil.vex"),
        "package localevil\npub func bad() i64 { return 9 }\n",
    );
    let local_target = dir.join("local_target.vex");
    write_file(
        &local_target,
        "package main\nimport \"target/local_evil\"\npub func main() i32 { return 0 }\n",
    );
    let out = run(&["check", path_str(&local_target)]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0201"));

    // Symlink inside dependency pointing outside MUST also fail
    #[cfg(unix)]
    {
        let link_path = dep.join("escape_link.vex");
        let _ = std::os::unix::fs::symlink(dir.join("outside.vex"), &link_path);
        let sym_entry = dir.join("sym_entry.vex");
        write_file(
            &sym_entry,
            "package main\nimport \"dep/escape_link\"\npub func main() i32 { return 0 }\n",
        );
        let out = run(&["check", path_str(&sym_entry)]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("E0201"), "{stderr}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug011_vec_map_slotmap_return_move_and_reassign_no_double_free() {
    let dir = fresh_dir("bug011");
    let src = dir.join("containers.vex");
    write_file(
        &src,
        r#"package main
import "std/collections"

func make_vec(seed i64) Vec[i64] {
    var v Vec[i64] = vec_new(usize(4))
    v.push(seed)
    v.push(seed + 10)
    return v
}

func make_vec_res(seed i64) Result[Vec[i64], str] {
    var v Vec[i64] = vec_new(usize(2))
    v.push(seed)
    return Ok(v)
}

func consume_vec(move v Vec[i64]) Result[i64, str] {
    x := v.get(usize(0))?
    return Ok(x)
}

func make_map() Map[str, i64] {
    var m Map[str, i64] = map_new(usize(4))
    m.insert("k1", 7)
    m.insert("k2", 13)
    return m
}

func make_slotmap() SlotMap[i64] {
    var sm SlotMap[i64] = slotmap_new(usize(4))
    _ = sm.Insert(55)
    return sm
}

func run_all() Result[i32, str] {
    v1 := make_vec(5)
    v2 := v1
    a := consume_vec(move v2)?
    if a != 5 {
        return Err("vec consume mismatch")
    }

    var v3 Vec[i64] = make_vec(1)
    v3 = make_vec(20)
    x3 := v3.get(usize(1))?
    if x3 != 30 {
        return Err("vec reassign mismatch")
    }

    vr := make_vec_res(42)
    if !vr.is_ok {
        return Err("vec result mismatch")
    }

    m := make_map()
    mv := m.get("k2")?
    if mv != 13 {
        return Err("map get mismatch")
    }

    sm := make_slotmap()
    if sm.Len() != usize(1) {
        return Err("slotmap len mismatch")
    }
    return Ok(0)
}

pub func main() i32 {
    r := run_all()
    if r.is_err {
        return 9
    }
    return 0
}
"#,
    );

    // 1. JIT mode
    let jit = run(&["run", path_str(&src)]);
    assert_eq!(
        jit.status.code(),
        Some(0),
        "JIT failed: {}\n{}",
        String::from_utf8_lossy(&jit.stdout),
        String::from_utf8_lossy(&jit.stderr)
    );

    // 2. Native AOT build + run
    let bin = dir.join("containers_bin");
    let build = run(&["build", path_str(&src), "-o", path_str(&bin)]);
    assert_eq!(
        build.status.code(),
        Some(0),
        "AOT build failed: {}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let exec = match Command::new(&bin).output() {
        Ok(o) => o,
        Err(e) => panic!("failed to run built binary: {e}"),
    };
    assert_eq!(
        exec.status.code(),
        Some(0),
        "AOT binary failed: {}\n{}",
        String::from_utf8_lossy(&exec.stdout),
        String::from_utf8_lossy(&exec.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug012_aot_and_jit_io_read_line_long_thai_utf8_and_eof() {
    let dir = fresh_dir("bug012");
    let src = dir.join("readline.vex");
    write_file(
        &src,
        r#"package main
import "std/io"
import "std/text"

func read_and_echo() Result[i32, str] {
    s := io.read_line()?
    if !text.is_valid_utf8(s) {
        return Ok(3)
    }
    io.print(s)
    return Ok(0)
}

pub func main() i32 {
    r := read_and_echo()
    if r.is_err {
        return 2
    }
    return 0
}
"#,
    );

    // Build native AOT binary
    let bin = dir.join("readline_bin");
    let build = run(&["build", path_str(&src), "-o", path_str(&bin)]);
    assert_eq!(
        build.status.code(),
        Some(0),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    // 1. Long Thai UTF-8 line (>5000 bytes, spanning old 4096-byte boundary mid-codepoint)
    let long_thai = "สวัสดีครับ".repeat(200);
    assert!(long_thai.len() > 5000);
    let mut input = long_thai.as_bytes().to_vec();
    input.push(b'\n');
    let out = run_with_stdin(&bin, &[], &input);
    assert_eq!(out.status.code(), Some(0), "long UTF-8 failed");
    assert_eq!(
        out.stdout,
        long_thai.as_bytes(),
        "stdout truncated or corrupted"
    );

    // 2. Invalid UTF-8 bytes -> Err (exit 2)
    let bad_utf8 = [0xFFu8, 0xFEu8, b'\n'];
    let out_bad = run_with_stdin(&bin, &[], &bad_utf8);
    assert_eq!(
        out_bad.status.code(),
        Some(2),
        "expected Err on invalid UTF-8"
    );

    // 3. EOF in AOT -> Err (exit 2)
    let out_eof_aot = run_with_stdin(&bin, &[], &[]);
    assert_eq!(
        out_eof_aot.status.code(),
        Some(2),
        "expected Err on AOT EOF"
    );

    // 4. EOF in JIT -> Err (exit 2)
    let vex_bin = Path::new(env!("CARGO_BIN_EXE_vex"));
    let out_eof_jit = run_with_stdin(vex_bin, &["run", path_str(&src)], &[]);
    assert_eq!(
        out_eof_jit.status.code(),
        Some(2),
        "expected Err on JIT EOF: {}",
        String::from_utf8_lossy(&out_eof_jit.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug013_imported_module_cannot_access_root_private_symbols() {
    let dir = fresh_dir("bug013");

    // 1. Calling root private function
    let sub1 = dir.join("case_fn");
    write_file(
        &sub1.join("helper.vex"),
        "package helper\npub func run() i64 { return root_secret() }\n",
    );
    write_file(
        &sub1.join("main.vex"),
        "package main\nimport \"helper\"\nfunc root_secret() i64 { return 99 }\npub func main() i32 { _ = helper.run(); return 0 }\n",
    );
    let out = run(&["check", path_str(&sub1.join("main.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0201"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Referencing root private struct
    let sub2 = dir.join("case_struct");
    write_file(
        &sub2.join("helper.vex"),
        "package helper\npub func run() i64 { s := SecretBox { v: 1 }; return s.v }\n",
    );
    write_file(
        &sub2.join("main.vex"),
        "package main\nimport \"helper\"\ntype SecretBox struct { v i64 }\npub func main() i32 { _ = helper.run(); return 0 }\n",
    );
    let out = run(&["check", path_str(&sub2.join("main.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0201"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 3. Referencing root private enum
    let sub3 = dir.join("case_enum");
    write_file(
        &sub3.join("helper.vex"),
        "package helper\npub func run() i64 { _ = SecretKind.A; return 1 }\n",
    );
    write_file(
        &sub3.join("main.vex"),
        "package main\nimport \"helper\"\ntype SecretKind enum { A; B }\npub func main() i32 { _ = helper.run(); return 0 }\n",
    );
    let out = run(&["check", path_str(&sub3.join("main.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0201"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 4. Calling root extern "C" function without declaring in child module
    let sub4 = dir.join("case_extern");
    write_file(
        &sub4.join("helper.vex"),
        "package helper\npub func run() i32 { return abs(i32(-1)) }\n",
    );
    write_file(
        &sub4.join("main.vex"),
        "package main\nimport \"helper\"\nextern \"C\" { func abs(x i32) i32 }\npub func main() i32 { return helper.run() }\n",
    );
    let out = run(&["check", path_str(&sub4.join("main.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("E0201"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug014_vex_graph_preserves_same_basename_files_in_different_dirs() {
    let dir = fresh_dir("bug014");
    write_file(
        &dir.join("a/util.vex"),
        "package util\npub func val() i64 { return 1 }\n",
    );
    write_file(
        &dir.join("b/util.vex"),
        "package util\npub func val() i64 { return 2 }\n",
    );
    write_file(
        &dir.join("main.vex"),
        "package main\nimport \"a/util\"\npub func main() i32 { _ = util.val(); return 0 }\n",
    );

    let out = run(&["graph", path_str(&dir), "--format=json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("\"a/util.vex\""), "{stdout}");
    assert!(stdout.contains("\"b/util.vex\""), "{stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bug022_imported_module_must_be_a_vex_file() {
    let dir = fresh_dir("bug022_dep_extension");
    let module = "package calc\npub func one() i64 { return 1 }\n";
    write_file(&dir.join("calc.txt"), module);
    write_file(&dir.join("real.vex"), module);
    let entry = dir.join("main.vex");
    write_file(
        &entry,
        "package main\nimport \"calc\"\npub func main() i32 {\n    _ = calc.one()\n    return 0\n}\n",
    );
    let manifest = |dep: &str| {
        write_file(
            &dir.join("vex.toml"),
            &format!(
                "name = \"p\"\nversion = \"0.1.0\"\n[dependencies]\ncalc = {{ path = \"{dep}\" }}\n"
            ),
        );
    };
    let check = |code: i32| {
        let out = run(&["check", path_str(&entry)]);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(code), "{stderr}");
        stderr
    };
    manifest("real.vex");
    check(0);
    manifest("calc.txt");
    assert!(check(1).contains("not a `.vex` file"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("calc.txt", dir.join("link.vex"))
            .unwrap_or_else(|e| panic!("symlink: {e}"));
        manifest("link.vex");
        assert!(check(1).contains("not a `.vex` file"));
    }
    // `vex graph` ใช้ตัวโหลดแยก จึงต้องปฏิเสธเหมือนกัน
    let out = run(&["graph", path_str(&entry)]);
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("not a `.vex` file"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}
