//! Phase 3 Milestone 3 acceptance tests:
//! `vex fmt` (`--check`, `-w`, idempotency, comments/strings, fail-closed),
//! `vex inspect` (`--json`, `--unsafe --json`, layouts, contracts, capabilities, spans),
//! and `vex graph` (module graph, IR call graph, directory mode, `E0230` cycles).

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
    let dir = std::env::temp_dir().join(format!("vex_p3_m3_{}_{name}", std::process::id()));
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

fn read_text(path: &Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => panic!("failed to read {}: {e}", path.display()),
    }
}

#[test]
fn p3_m3_fmt_check_write_idempotent_and_fail_closed() {
    let dir = fresh_dir("fmt");
    let src_path = dir.join("messy.vex");
    let messy = r#"package main
// คอมเมนต์ด้านบน
type Box[T] struct{
val T
}
type Point struct{
x i64
y i64
}
/* nested /* block */ comment */
func คำนวณ(p *const i32,xs []i64)Result[i64,str]
requires true
ensures true
{
a:=1+2*3 // บวกคูณ
pt:=Point{x:a,y: -a}
q:=unsafe{(*const i32)(p)}
_ = q
@arena(4KB,zero_on_free){
s:=arena_str("a:=1+2 // keep")
_ = s
}
return Ok(pt.x)
}
pub func main()i32{return 0}
"#;
    write_file(&src_path, messy);

    // --check before formatting exits 1 and does not modify file
    let chk1 = run(&["fmt", "--check", path_str(&src_path)]);
    assert_eq!(chk1.status.code(), Some(1));
    assert_eq!(read_text(&src_path), messy);

    // -w writes canonical output
    let wr = run(&["fmt", "-w", path_str(&src_path)]);
    assert_eq!(
        wr.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&wr.stderr)
    );
    let formatted = read_text(&src_path);
    assert!(formatted.contains("func คำนวณ(p *const i32, xs []i64) Result[i64, str]"));
    assert!(formatted.contains("    requires true\n"));
    assert!(formatted.contains("    a := 1 + 2 * 3 // บวกคูณ\n"));
    assert!(formatted.contains("    pt := Point { x: a, y: -a }\n"));
    assert!(formatted.contains("    @arena(4KB, zero_on_free) {\n"));
    assert!(formatted.contains("\"a:=1+2 // keep\""));
    assert!(formatted.contains("// คอมเมนต์ด้านบน"));
    assert!(formatted.contains("/* nested /* block */ comment */"));

    // --check after -w exits 0
    let chk2 = run(&["fmt", "--check", path_str(&src_path), "--json"]);
    assert_eq!(
        chk2.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&chk2.stdout)
    );
    let cjson = String::from_utf8_lossy(&chk2.stdout);
    assert!(cjson.contains("\"ok\":true"), "{cjson}");
    assert!(cjson.contains("\"changed\":false"), "{cjson}");

    // Formatted output stays semantically valid
    let vchk = run(&["check", path_str(&src_path)]);
    assert_eq!(
        vchk.status.code(),
        Some(0),
        "{}\n{}",
        formatted,
        String::from_utf8_lossy(&vchk.stderr)
    );

    // Syntax error fails closed without touching file
    let bad_path = dir.join("bad.vex");
    let bad_src = "package main\nfunc broken( {\n";
    write_file(&bad_path, bad_src);
    let bad = run(&["fmt", "-w", path_str(&bad_path)]);
    assert_eq!(bad.status.code(), Some(1));
    assert_eq!(read_text(&bad_path), bad_src);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m3_fmt_is_idempotent_and_valid_across_all_golden_fixtures() {
    let dir = fresh_dir("fmt_golden");
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| panic!("failed to locate repo root"));

    let mut checked = 0usize;
    for sub in ["tests/spec", "tests/vex_tests"] {
        let folder = repo_root.join(sub);
        let entries = match std::fs::read_dir(&folder) {
            Ok(e) => e,
            Err(err) => panic!("failed to read {}: {err}", folder.display()),
        };
        let mut files: Vec<PathBuf> = Vec::new();
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("vex") {
                files.push(p);
            }
        }
        files.sort();
        for file in files {
            let once = run(&["fmt", path_str(&file)]);
            assert_eq!(
                once.status.code(),
                Some(0),
                "vex fmt failed on {}: {}",
                file.display(),
                String::from_utf8_lossy(&once.stderr)
            );
            let once_text = String::from_utf8_lossy(&once.stdout).to_string();
            let temp_copy = dir.join(
                file.file_name()
                    .unwrap_or_else(|| panic!("missing file name")),
            );
            write_file(&temp_copy, &once_text);

            let twice = run(&["fmt", path_str(&temp_copy)]);
            assert_eq!(twice.status.code(), Some(0));
            let twice_text = String::from_utf8_lossy(&twice.stdout).to_string();
            assert_eq!(
                once_text,
                twice_text,
                "fmt not idempotent on {}",
                file.display()
            );

            let chk = run(&["check", path_str(&temp_copy)]);
            assert_eq!(
                chk.status.code(),
                Some(0),
                "formatted {} failed vex check:\n{}\n{}",
                file.display(),
                once_text,
                String::from_utf8_lossy(&chk.stderr)
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 10,
        "expected >= 10 golden .vex files, checked {checked}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m3_inspect_and_unsafe_json_expose_layouts_contracts_and_spans() {
    let dir = fresh_dir("inspect");
    let src_path = dir.join("demo.vex");
    write_file(
        &dir.join("vex.toml"),
        "name = \"inspectdemo\"\nversion = \"0.1.0\"\ncapabilities = [\"unsafe\", \"ffi\"]\n",
    );
    write_file(
        &src_path,
        r#"package demo

extern "C" {
    func puts(s *const u8) i32
}

pub type Point struct {
    pub x i64
    y i32
}

pub type Shape enum {
    Unit
    Circle(i64)
}

pub func ratio(x i64, d i64) i64
    requires d > 0
    ensures true
{
    return x / d
}

pub func main() i32 {
    p := Point { x: 1, y: 2 }
    s := Shape.Circle(7)
    @arena(4KB, zero_on_free) {
        tok := arena_str("secret")
        _ = tok.len
    }
    unsafe {
        _ = puts("ok")
    }
    if p.x == 1 && s.tag == 1 && ratio(10, 2) == 5 {
        return 0
    }
    return 1
}
"#,
    );

    let out = run(&["inspect", path_str(&src_path), "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(json.contains("\"package\":\"demo\""), "{json}");
    assert!(json.contains("\"unsafe_only\":false"), "{json}");
    assert!(json.contains("\"functions\":["), "{json}");
    assert!(json.contains("\"structs\":["), "{json}");
    assert!(json.contains("\"size\":16,\"align\":8"), "{json}");
    assert!(json.contains("\"offset\":0"), "{json}");
    assert!(json.contains("\"offset\":8"), "{json}");
    assert!(json.contains("\"enums\":["), "{json}");
    assert!(json.contains("\"payload_offset\":8"), "{json}");
    assert!(json.contains("\"tag\":1"), "{json}");
    assert!(json.contains("\"expr\":\"d > 0\""), "{json}");
    assert!(
        json.contains("\"capabilities\":{\"project_mode\":true"),
        "{json}"
    );
    assert!(json.contains("\"allowed\":[\"ffi\",\"unsafe\"]"), "{json}");
    assert!(json.contains("\"kind\":\"extern_c\""), "{json}");
    assert!(json.contains("\"kind\":\"arena_zero_on_free\""), "{json}");
    assert!(json.contains("\"kind\":\"unsafe_block\""), "{json}");
    assert!(json.contains("\"byte_start\":"), "{json}");
    assert!(json.contains("\"spans\":["), "{json}");

    // Both argument orders for --unsafe work
    let u1 = run(&["inspect", path_str(&src_path), "--unsafe", "--json"]);
    let u2 = run(&["inspect", "--unsafe", path_str(&src_path), "--json"]);
    assert_eq!(u1.status.code(), Some(0));
    assert_eq!(u2.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&u1.stdout).contains("\"unsafe_only\":true"));
    assert!(String::from_utf8_lossy(&u2.stdout).contains("\"unsafe_only\":true"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m3_graph_builds_module_and_call_graphs_and_rejects_cycles() {
    let dir = fresh_dir("graph");
    write_file(
        &dir.join("math.vex"),
        "package math\npub func add(a i64, b i64) i64 { return a + b }\n",
    );
    write_file(
        &dir.join("main.vex"),
        r#"package main
import "math"
extern "C" {
    func puts(s *const u8) i32
}
pub func main() i32 {
    unsafe {
        _ = puts("hi")
    }
    if math.add(1, 2) == 3 { return 0 }
    return 1
}
"#,
    );

    let g_file = run(&["graph", path_str(&dir.join("main.vex")), "--json"]);
    assert_eq!(
        g_file.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&g_file.stderr)
    );
    let json = String::from_utf8_lossy(&g_file.stdout);
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(json.contains("\"kind\":\"module\""), "{json}");
    assert!(json.contains("\"kind\":\"function\""), "{json}");
    assert!(json.contains("\"kind\":\"extern\""), "{json}");
    assert!(json.contains("\"kind\":\"import\""), "{json}");
    assert!(json.contains("\"kind\":\"call\""), "{json}");
    assert!(json.contains("\"kind\":\"extern_call\""), "{json}");
    assert!(json.contains("\"cycles\":[]"), "{json}");

    // Directory mode
    let g_dir = run(&["graph", path_str(&dir), "--json"]);
    assert_eq!(
        g_dir.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&g_dir.stderr)
    );
    assert!(String::from_utf8_lossy(&g_dir.stdout).contains("\"ok\":true"));

    // Circular import fails closed with ok:false, E0230, and non-empty cycles
    let cdir = fresh_dir("graph_cycle");
    write_file(&cdir.join("a.vex"), "package a\nimport \"b\"\n");
    write_file(&cdir.join("b.vex"), "package b\nimport \"a\"\n");
    let g_cyc = run(&["graph", path_str(&cdir.join("a.vex")), "--json"]);
    assert_eq!(g_cyc.status.code(), Some(1));
    let cjson = String::from_utf8_lossy(&g_cyc.stdout);
    assert!(cjson.contains("\"ok\":false"), "{cjson}");
    assert!(cjson.contains("\"code\":\"E0230\""), "{cjson}");
    assert!(cjson.contains("\"cycles\":[[\""), "{cjson}");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&cdir);
}
