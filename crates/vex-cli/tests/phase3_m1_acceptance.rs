//! Phase 3 Milestone 1 acceptance tests: generics, tagged enums, contracts, pointer casts, slotmap flag.

use std::path::Path;
use std::process::{Command, Output};

fn path_str(path: &Path) -> &str {
    match path.to_str() {
        Some(s) => s,
        None => panic!("non-UTF-8 path"),
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vex"))
        .args(args.iter().copied())
        .output()
        .unwrap_or_else(|e| panic!("failed to run vex: {e}"))
}

fn temp_source(name: &str, src: &str) -> String {
    let path = std::env::temp_dir().join(format!("vex_p3_m1_{name}"));
    if let Err(e) = std::fs::write(&path, src) {
        panic!("failed to write temp source: {e}");
    }
    path_str(&path).to_string()
}

#[test]
fn p3_generics_and_enum_run_jit() {
    let src = r#"package main
type Box[T] struct { pub val T }
func identity[T](x T) T { return x }
func first[T](b Box[T]) T { return b.val }
type Shape enum {
    Unit
    Circle(i64)
}
pub func main() i32 {
    b := Box[i64] { val: identity(42) }
    s := Shape.Circle(7)
    if first(b) == 42 && s.tag == 1 { return 0 }
    return 1
}
"#;
    let path = temp_source("generic_enum.vex", src);
    let out = run(&["run", &path]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn p3_contract_dev_panics_with_e0214_and_release_does_not() {
    let src = r#"package main
func ratio(x i64, d i64) i64
    requires d > 0
    ensures true
{
    return 0
}
pub func main() i32 {
    var q i64 = ratio(10, 0)
    return i32(q)
}
"#;
    let path = temp_source("contract_bad.vex", src);
    let dev = run(&["run", &path]);
    assert_eq!(dev.status.code(), Some(1));
    let err = String::from_utf8_lossy(&dev.stderr);
    assert!(err.contains("E0214"), "{err}");
    let rel = run(&["run", &path, "--release"]);
    assert_eq!(
        rel.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&rel.stderr)
    );
}

#[test]
fn p3_pointer_cast_and_slotmap_flag_fail_closed() {
    let ptr_bad = r#"package main
pub func main() i32 {
    var x i32 = 7
    p := &x
    q := (*const i64)(p)
    return 0
}
"#;
    let path = temp_source("ptr_bad.vex", ptr_bad);
    let out = run(&["check", &path, "--format=text"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0202"));

    let ptr_safe = r#"package main
pub func main() i32 {
    var x i32 = 7
    p := &x
    q := (*const i32)(p)
    return 0
}
"#;
    let path = temp_source("ptr_safe.vex", ptr_safe);
    let out = run(&["check", &path, "--format=text"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0210"));

    let unsafe_src = r#"package main
pub func main() i32 {
    var x i32 = 7
    p := &x
    unsafe {
        q := (*const i32)(p)
    }
    return 0
}
"#;
    let path = temp_source("ptr_unsafe.vex", unsafe_src);
    let out = run(&["check", &path]);
    assert_eq!(out.status.code(), Some(0));

    let sm_bad = r#"package main
pub func main() i32 {
    var m SlotMap[i64] = slotmap_new(4, true)
    return 0
}
"#;
    let path = temp_source("sm_bad.vex", sm_bad);
    let out = run(&["check", &path, "--format=text"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("E0202"));
}

#[test]
fn p3_slotmap_new_with_zero_on_free_runs() {
    let src = r#"package main
pub func main() i32 {
    var m SlotMap[i64] = slotmap_new(4, zero_on_free)
    h := m.Insert(7)
    if m.Len() == 1 { return 0 }
    return 1
}
"#;
    let path = temp_source("sm2.vex", src);
    let out = run(&["run", &path]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
