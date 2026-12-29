//! Phase 3 Milestone 2 acceptance tests:
//! multi-module imports, `pub` visibility, `E0230` cycles, `vex.toml`/`vex.lock`/`--locked`,
//! capabilities (`E0242`), and diagnostic catalog (`E0214`, `E0230`, `E0240`, `E0241`, `E0242`, `E0921`).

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
    let dir = std::env::temp_dir().join(format!("vex_p3_m2_{}_{name}", std::process::id()));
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

fn read_bytes(path: &Path) -> Vec<u8> {
    match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => panic!("failed to read {}: {e}", path.display()),
    }
}

#[test]
fn p3_m2_multi_module_run_build_diamond_and_blackbox_test() {
    let dir = fresh_dir("multi_module");

    write_file(
        &dir.join("math.vex"),
        r#"package math
pub type Point struct {
    pub x i64
    pub y i64
}
pub type Box[T] struct {
    pub val T
}
pub type Shape enum {
    Unit
    Circle(i64)
}
func helper(v i64) i64 { return v + 1 }
pub func add_pt(p Point) i64 { return helper(p.x + p.y) }
pub func id[T](v T) T { return v }
"#,
    );
    write_file(
        &dir.join("main.vex"),
        r#"package main
import "math"
func helper() i64 { return 99 }
pub func main() i32 {
    p := math.Point { x: 1, y: 2 }
    b := math.Box[i64] { val: math.id(42) }
    s := math.Shape.Circle(7)
    u := math.Shape.Unit
    if math.add_pt(p) == 4 && b.val == 42 && s.tag == 1 && u.tag == 0 && helper() == 99 {
        return 0
    }
    return 1
}
"#,
    );

    let main_path = dir.join("main.vex");
    let chk = run(&["check", path_str(&main_path)]);
    assert_eq!(
        chk.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&chk.stderr)
    );
    let jit = run(&["run", path_str(&main_path)]);
    assert_eq!(
        jit.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&jit.stderr)
    );

    let bin_path = dir.join("app_bin");
    let bld = run(&["build", path_str(&main_path), "-o", path_str(&bin_path)]);
    assert_eq!(
        bld.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&bld.stderr)
    );
    let native = match Command::new(&bin_path).output() {
        Ok(o) => o,
        Err(e) => panic!("failed to run native binary: {e}"),
    };
    assert_eq!(native.status.code(), Some(0));

    // Black-box test file importing module
    write_file(
        &dir.join("billing.vex"),
        "package billing\npub func total(price i64, qty i64) i64 { return price * qty }\n",
    );
    write_file(
        &dir.join("billing_test.vex"),
        r#"package billing_test
import "billing"
func TestTotal(inout t testing.T) {
    t.Assert(billing.total(65, 2) == 130, "expected 130")
}
"#,
    );
    let tst = run(&[
        "test",
        path_str(&dir.join("billing_test.vex")),
        "--format=json",
    ]);
    assert_eq!(
        tst.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&tst.stderr)
    );
    let tout = String::from_utf8_lossy(&tst.stdout);
    assert!(tout.contains("\"ok\":true"), "{tout}");
    assert!(tout.contains("\"tests_ran\":1"), "{tout}");

    // Diamond dependency
    let ddir = fresh_dir("diamond");
    write_file(
        &ddir.join("common.vex"),
        "package common\npub type Item struct { pub v i64 }\n",
    );
    write_file(
        &ddir.join("a.vex"),
        "package a\nimport \"common\"\npub func make(v i64) common.Item { return common.Item { v: v } }\n",
    );
    write_file(
        &ddir.join("b.vex"),
        "package b\nimport \"common\"\npub func read(it common.Item) i64 { return it.v }\n",
    );
    write_file(
        &ddir.join("main.vex"),
        "package main\nimport \"a\"\nimport \"b\"\npub func main() i32 { return i32(b.read(a.make(0))) }\n",
    );
    let djit = run(&["run", path_str(&ddir.join("main.vex"))]);
    assert_eq!(
        djit.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&djit.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&ddir);
}

#[test]
fn p3_m2_visibility_enforcement_rejects_private_symbols() {
    let dir = fresh_dir("visibility");
    write_file(
        &dir.join("math.vex"),
        r#"package math
type Hidden struct { pub x i64 }
pub type Account struct {
    pub id i64
    hidden i64
}
func secret() i64 { return 7 }
"#,
    );

    write_file(
        &dir.join("call_priv.vex"),
        "package main\nimport \"math\"\npub func main() i32 { return i32(math.secret()) }\n",
    );
    let out = run(&["check", path_str(&dir.join("call_priv.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0201"));

    write_file(
        &dir.join("type_priv.vex"),
        "package main\nimport \"math\"\nfunc f(h math.Hidden) i64 { return h.x }\n",
    );
    let out = run(&["check", path_str(&dir.join("type_priv.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0201"));

    write_file(
        &dir.join("field_priv.vex"),
        "package main\nimport \"math\"\nfunc f(a math.Account) i64 { return a.hidden }\n",
    );
    let out = run(&["check", path_str(&dir.join("field_priv.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0201"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m2_circular_imports_rejected_with_e0230() {
    // Direct 2-way cycle
    let dir2 = fresh_dir("cycle2");
    write_file(&dir2.join("a.vex"), "package a\nimport \"b\"\n");
    write_file(&dir2.join("b.vex"), "package b\nimport \"a\"\n");
    let out = run(&[
        "check",
        path_str(&dir2.join("a.vex")),
        "--format=json",
        "--lang=th",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(json.contains("\"code\":\"E0230\""), "{json}");
    assert!(json.contains("b.vex"), "{json}");
    assert!(json.contains("วงจร"), "{json}");

    // 3-way cycle
    let dir3 = fresh_dir("cycle3");
    write_file(&dir3.join("a.vex"), "package a\nimport \"b\"\n");
    write_file(&dir3.join("b.vex"), "package b\nimport \"c\"\n");
    write_file(&dir3.join("c.vex"), "package c\nimport \"a\"\n");
    let out = run(&["check", path_str(&dir3.join("a.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0230"));

    // Self-import
    let dir1 = fresh_dir("cycle1");
    write_file(&dir1.join("a.vex"), "package a\nimport \"a\"\n");
    let out = run(&["check", path_str(&dir1.join("a.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0230"));

    let _ = std::fs::remove_dir_all(&dir2);
    let _ = std::fs::remove_dir_all(&dir3);
    let _ = std::fs::remove_dir_all(&dir1);
}

#[test]
fn p3_m2_manifest_lockfile_and_locked_fail_closed() {
    let root = fresh_dir("manifest_lock");
    let app = root.join("app");
    let util = root.join("util");
    write_file(
        &util.join("util.vex"),
        "package util\npub func answer() i32 { return 0 }\n",
    );
    write_file(
        &app.join("vex.toml"),
        "name = \"demo\"\nversion = \"0.1.0\"\nedition = \"phase3\"\n[dependencies]\nutil = { path = \"../util\" }\n",
    );
    write_file(
        &app.join("main.vex"),
        "package main\nimport \"util\"\npub func main() i32 { return util.answer() }\n",
    );

    let main_path = app.join("main.vex");
    let lock_path = app.join("vex.lock");

    // First check generates vex.lock and passes
    let out = run(&["run", path_str(&main_path)]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(lock_path.exists());
    let original_lock = read_bytes(&lock_path);

    // --locked succeeds when matching
    let out = run(&["check", path_str(&main_path), "--locked"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Mutate dependency -> --locked fails E0241 without modifying vex.lock
    write_file(
        &util.join("util.vex"),
        "package util\npub func answer() i32 { return 0 } // changed\n",
    );
    let out = run(&["check", path_str(&main_path), "--locked"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0241"));
    assert_eq!(read_bytes(&lock_path), original_lock);

    // Delete lock -> --locked fails E0241 without creating vex.lock
    let _ = std::fs::remove_file(&lock_path);
    let out = run(&["check", path_str(&main_path), "--locked"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0241"));
    assert!(!lock_path.exists());

    // Invalid manifest cases -> E0240 pointing at vex.toml
    for bad in [
        "version = \"0.1.0\"\n",
        "name = \"x\"\nversion = \"0.1.0\"\nbogus = \"y\"\n",
        "name = \"x\"\nversion = \"0.1.0\"\ncapabilities = [\"root\"]\n",
    ] {
        write_file(&app.join("vex.toml"), bad);
        let out = run(&["check", path_str(&main_path), "--format=json"]);
        assert_eq!(out.status.code(), Some(1));
        let json = String::from_utf8_lossy(&out.stdout);
        assert!(json.contains("\"code\":\"E0240\""), "{json}");
        assert!(json.contains("vex.toml"), "{json}");
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn p3_m2_capabilities_enforced_including_transitive() {
    let dir = fresh_dir("caps");
    write_file(
        &dir.join("vex.toml"),
        "name = \"capdemo\"\nversion = \"0.1.0\"\ncapabilities = []\n",
    );

    // unsafe block denied with suggested_edits
    write_file(
        &dir.join("u.vex"),
        "package main\npub func main() i32 { unsafe { return 0 } }\n",
    );
    let out = run(&["check", path_str(&dir.join("u.vex")), "--format=json"]);
    assert_eq!(out.status.code(), Some(1));
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(json.contains("\"code\":\"E0242\""), "{json}");
    assert!(json.contains("\"suggested_edits\":[{"), "{json}");

    // extern "C" denied
    write_file(
        &dir.join("f.vex"),
        "package main\nextern \"C\" { func puts(s *const u8) i32 }\npub func main() i32 { return 0 }\n",
    );
    let out = run(&["check", path_str(&dir.join("f.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0242"));

    // std/os, std/net, std/clock denied
    for std_mod in ["std/os", "std/net", "std/clock"] {
        write_file(
            &dir.join("s.vex"),
            &format!("package main\nimport \"{std_mod}\"\npub func main() i32 {{ return 0 }}\n"),
        );
        let out = run(&["check", path_str(&dir.join("s.vex"))]);
        assert_eq!(out.status.code(), Some(1), "expected E0242 for {std_mod}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("E0242"));
    }

    // Transitive std/os inside imported local module denied
    write_file(
        &dir.join("helper.vex"),
        "package helper\nimport \"std/os\"\npub func ok() i32 { return 0 }\n",
    );
    write_file(
        &dir.join("t.vex"),
        "package main\nimport \"helper\"\npub func main() i32 { return helper.ok() }\n",
    );
    let out = run(&["check", path_str(&dir.join("t.vex"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0242"));

    // Allowing all capabilities makes the check pass
    write_file(
        &dir.join("vex.toml"),
        "name = \"capdemo\"\nversion = \"0.1.0\"\ncapabilities = [\"unsafe\", \"ffi\", \"os\", \"net\", \"clock\"]\n",
    );
    write_file(
        &dir.join("all.vex"),
        r#"package main
import "helper"
import "std/net"
import "std/clock"
extern "C" { func puts(s *const u8) i32 }
pub func main() i32 {
    unsafe { return helper.ok() }
}
"#,
    );
    let out = run(&["check", path_str(&dir.join("all.vex"))]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m2_explain_supports_all_new_phase3_codes() {
    for code in ["E0214", "E0230", "E0240", "E0241", "E0242", "E0921"] {
        for lang in ["--lang=en", "--lang=th"] {
            let out = run(&["explain", code, lang, "--format=json"]);
            assert_eq!(out.status.code(), Some(0), "explain {code} {lang} failed");
            let json = String::from_utf8_lossy(&out.stdout);
            assert!(json.contains("\"ok\":true"), "{json}");
            assert!(json.contains(&format!("\"code\":\"{code}\"")), "{json}");
        }
    }
}
