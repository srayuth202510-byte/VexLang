//! Phase 3 Milestone 5 acceptance tests (`D-022`):
//! `std/text` (Thai grapheme clusters & NFC), `std/io`, `std/testing` (`t.eq`, `t.must`),
//! `std/collections` (`Vec[T]`, `Map[K, V]` + arena escape safety), `std/os`, `std/clock`, `std/net`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vex_p3_m5_{}_{name}", std::process::id()));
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
fn p3_m5_std_text_thai_grapheme_and_nfc_pass_and_require_import() {
    let dir = fresh_dir("text");
    let test_file = dir.join("text_test.vex");
    write_file(
        &test_file,
        r#"package textdemo
import "std/text"
import "std/testing"

func TestThaiText(inout t testing.T) {
    t.eq(text.utf8_grapheme_count("ผู้"), usize(1))
    t.eq(text.utf8_codepoint_count("ผู้"), usize(3))
    t.eq(text.utf8_byte_len("ผู้"), usize(9))
    t.eq(text.utf8_grapheme_count("กำ"), usize(1))
    t.eq(text.utf8_grapheme_count("ไก่"), usize(2))
    t.eq(text.utf8_grapheme_count("กาแฟ"), usize(4))
    g1 := text.grapheme_next("ผู้ดี", usize(0))
    t.eq(g1, usize(9))
    t.eq(text.grapheme_next("ผู้ดี", g1), usize(15))
    t.eq(text.nfc("ปุ่"), "ปุ่")
    t.eq(text.nfc("café"), "café")
    t.eq(text.is_valid_utf8("สวัสดี"), true)
}
"#,
    );

    let out = run(&["test", path_str(&test_file), "--format=json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"ok\":true"));

    // Using text.* without import "std/text" fails closed with E0201
    let no_imp = dir.join("no_import.vex");
    write_file(
        &no_imp,
        "package main\npub func main() i32 { _ = text.nfc(\"hi\"); return 0 }\n",
    );
    let fail = run(&["check", path_str(&no_imp)]);
    assert_eq!(fail.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&fail.stderr).contains("E0201"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m5_std_io_prints_thai_stdout_and_stderr() {
    let dir = fresh_dir("io");
    let file = dir.join("io.vex");
    write_file(
        &file,
        r#"package main
import "std/io"
pub func main() i32 {
    io.print("สวัสดี ")
    io.println("VexLang")
    io.eprint("err-thai-ไทย")
    return 0
}
"#,
    );
    let out = run(&["run", path_str(&file)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "สวัสดี VexLang\n");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "err-thai-ไทย");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m5_std_testing_eq_and_must_pass_and_fail_honestly() {
    let dir = fresh_dir("testing");
    let pass_file = dir.join("pass_test.vex");
    write_file(
        &pass_file,
        r#"package tdemo
import "std/testing"

func ok_val() Result[i64, str] {
    return Ok(42)
}

func TestEqAndMust(inout t testing.T) {
    v := t.must(ok_val())
    t.eq(v, i64(42))
    t.eq("ไทย", "ไทย")
}
"#,
    );
    let pass = run(&["test", path_str(&pass_file), "--format=json"]);
    assert_eq!(
        pass.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&pass.stdout)
    );
    assert!(String::from_utf8_lossy(&pass.stdout).contains("\"passed\":1"));

    let fail_file = dir.join("fail_test.vex");
    write_file(
        &fail_file,
        r#"package tdemo
import "std/testing"

func bad_val() Result[i64, str] {
    return Err("boom")
}

func TestEqFail(inout t testing.T) {
    t.eq(i64(1), i64(2))
}

func TestMustFail(inout t testing.T) {
    _ = t.must(bad_val())
}
"#,
    );
    let fail = run(&["test", path_str(&fail_file), "--format=json"]);
    assert_eq!(fail.status.code(), Some(1));
    let fjson = String::from_utf8_lossy(&fail.stdout);
    assert!(fjson.contains("\"ok\":false"), "{fjson}");
    assert!(fjson.contains("\"failed\":2"), "{fjson}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m5_std_collections_vec_map_and_arena_escape_guard() {
    let dir = fresh_dir("collections");
    let test_file = dir.join("col_test.vex");
    write_file(
        &test_file,
        r#"package col
import "std/collections"
import "std/testing"

func TestVecAndMap(inout t testing.T) {
    var v Vec[i64] = vec_new(2)
    v.push(10)
    v.push(20)
    v.push(30)
    t.eq(v.len(), usize(3))
    t.eq(t.must(v.get(0)), i64(10))
    t.eq(t.must(v.get(2)), i64(30))
    oob := v.get(9)
    t.eq(oob.is_err, true)

    var m Map[str, i64] = map_new(2)
    m.insert("กาแฟ", 65)
    m.insert("ขนม", 45)
    m.insert("กาแฟ", 70)
    t.eq(m.len(), usize(2))
    t.eq(t.must(m.get("กาแฟ")), i64(70))
    t.eq(t.must(m.get("ขนม")), i64(45))
    miss := m.get("ชา")
    t.eq(miss.is_err, true)

    var im Map[i64, i64] = collections.map_new(2)
    im.insert(7, 99)
    t.eq(t.must(im.get(7)), i64(99))
}
"#,
    );
    let out = run(&["test", path_str(&test_file), "--format=json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"ok\":true"));

    // Arena escape via Vec.push rejected with E0209
    let esc_file = dir.join("vec_escape.vex");
    write_file(
        &esc_file,
        r#"package main
import "std/collections"
pub func main() i32 {
    var outer Vec[str] = vec_new(2)
    @arena(4KB) {
        s := arena_str("temp")
        outer.push(s)
    }
    return 0
}
"#,
    );
    let esc = run(&["check", path_str(&esc_file)]);
    assert_eq!(esc.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&esc.stderr).contains("E0209"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m5_std_clock_os_and_net_respect_capabilities() {
    let dir = fresh_dir("os_clock_net");
    write_file(
        &dir.join("vex.toml"),
        "name = \"sysdemo\"\nversion = \"0.1.0\"\ncapabilities = [\"os\", \"clock\", \"net\"]\n",
    );

    let test_file = dir.join("sys_test.vex");
    write_file(
        &test_file,
        r#"package sysdemo
import "std/clock"
import "std/os"
import "std/net"
import "std/testing"

func TestClockOsNet(inout t testing.T) {
    t.eq(clock.now_ms(), u64(0))
    t.eq(clock.now_ms(), u64(1))
    t.eq(clock.now_ms(), u64(2))

    args := os.args()
    t.Assert(args.len > usize(0), "expected non-empty os.args")
    val := t.must(os.getenv("VEX_M5_ENV_TEST"))
    t.eq(val, "hello-vex")
    miss := os.getenv("VEX_M5_ENV_DEFINITELY_MISSING")
    t.eq(miss.is_err, true)

    conn := net.tcp_connect("127.0.0.1:1")
    t.eq(conn.is_err, true)
}
"#,
    );

    let out = match Command::new(env!("CARGO_BIN_EXE_vex"))
        .env("VEX_M5_ENV_TEST", "hello-vex")
        .args(["test", path_str(&test_file), "--format=json"])
        .output()
    {
        Ok(o) => o,
        Err(e) => panic!("failed to run vex: {e}"),
    };
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"ok\":true"));

    // Without capabilities -> E0242
    write_file(
        &dir.join("vex.toml"),
        "name = \"sysdemo\"\nversion = \"0.1.0\"\ncapabilities = []\n",
    );
    let denied = run(&["check", path_str(&test_file)]);
    assert_eq!(denied.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&denied.stderr).contains("E0242"));

    let _ = std::fs::remove_dir_all(&dir);
}
