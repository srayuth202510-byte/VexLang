//! Acceptance tests สำหรับ Phase 4 LLVM backend: `--release --debug` (DWARF),
//! `--release --target` (cross-compilation ผ่าน Zig runtime `D-039`), และ fail-closed CLI flags

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "vex_phase4_llvm_{tag}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        if let Err(e) = std::fs::create_dir_all(&path) {
            panic!("failed to create temp dir {}: {e}", path.display());
        }
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn vex_bin() -> &'static str {
    env!("CARGO_BIN_EXE_vex")
}

fn run_vex(args: &[&str]) -> Output {
    match Command::new(vex_bin()).args(args).output() {
        Ok(out) => out,
        Err(e) => panic!("failed to run vex {args:?}: {e}"),
    }
}

fn repo_root() -> PathBuf {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    match root.canonicalize() {
        Ok(p) => p,
        Err(e) => panic!("failed to canonicalize repo root {}: {e}", root.display()),
    }
}

#[test]
fn cli_rejects_invalid_debug_and_target_flags_fail_closed() {
    let dir = TempDir::new("bad_flags");
    let src = dir.path().join("app.vex");
    std::fs::write(&src, "package main\nfunc main() i32 { return 0 }\n").unwrap();
    let src_s = src.to_str().unwrap();

    // 1) --target without --release
    let no_rel = run_vex(&[
        "build",
        src_s,
        "--target",
        "aarch64-linux-musl",
        "--format=json",
    ]);
    assert_eq!(no_rel.status.code(), Some(64));
    let out1 = String::from_utf8_lossy(&no_rel.stdout);
    assert!(out1.contains("E0001"), "{out1}");

    // 2) --target with unsupported triple
    let bad_t = run_vex(&[
        "build",
        "--release",
        src_s,
        "--target=bogus-triple",
        "--format=json",
    ]);
    assert_eq!(bad_t.status.code(), Some(64));
    let out2 = String::from_utf8_lossy(&bad_t.stdout);
    assert!(out2.contains("E0001"), "{out2}");
    assert!(out2.contains("aarch64-unknown-linux-musl"), "{out2}");

    // 3) --debug on non-build command
    let bad_dbg = run_vex(&["check", src_s, "--debug", "--format=json"]);
    assert_eq!(bad_dbg.status.code(), Some(64));
    let out3 = String::from_utf8_lossy(&bad_dbg.stdout);
    assert!(out3.contains("E0001"), "{out3}");

    // 4) --target with empty value
    let empty_t = run_vex(&["build", "--release", src_s, "--target=", "--format=json"]);
    assert_eq!(empty_t.status.code(), Some(64));
    let out4 = String::from_utf8_lossy(&empty_t.stdout);
    assert!(out4.contains("E0001"), "{out4}");
}

#[test]
fn build_release_debug_emits_dwarf_and_loads_in_gdb_with_pretty_printer() {
    let dir = TempDir::new("rel_debug");
    let src = dir.path().join("app.vex");
    let exe = dir.path().join("app_dbg");
    let plain_exe = dir.path().join("app_plain");
    let code = r#"package main
use std/io
type Box struct {
    val i64
}
func main() i32 {
    msg := "สวัสดี"
    b := Box { val: 42 }
    io.println(msg, "=", b.val)
    return 0
}
"#;
    std::fs::write(&src, code).unwrap();

    let src_s = src.to_str().unwrap();
    let exe_s = exe.to_str().unwrap();
    let plain_s = plain_exe.to_str().unwrap();

    let b_dbg = run_vex(&["build", "--release", "--debug", src_s, "-o", exe_s]);
    assert!(
        b_dbg.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&b_dbg.stderr)
    );
    let b_plain = run_vex(&["build", "--release", src_s, "-o", plain_s]);
    assert!(
        b_plain.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&b_plain.stderr)
    );

    let r_dbg = Command::new(&exe).output().unwrap();
    let r_plain = Command::new(&plain_exe).output().unwrap();
    assert!(r_dbg.status.success());
    assert_eq!(r_dbg.stdout, r_plain.stdout);
    assert_eq!(String::from_utf8_lossy(&r_dbg.stdout), "สวัสดี=42\n");

    let bytes = std::fs::read(&exe).unwrap();
    assert!(
        bytes
            .windows(b".debug_info".len())
            .any(|w| w == b".debug_info")
    );
    assert!(
        bytes
            .windows(b".debug_line".len())
            .any(|w| w == b".debug_line")
    );

    let gdb_script = repo_root().join("scripts/pretty/vex_gdb.py");
    if let Ok(gdb_out) = Command::new("gdb")
        .args([
            "--batch",
            "-ex",
            &format!("source {}", gdb_script.display()),
            "-ex",
            "info functions __vex_entry",
            exe_s,
        ])
        .output()
    {
        assert!(
            gdb_out.status.success(),
            "gdb stderr={}",
            String::from_utf8_lossy(&gdb_out.stderr)
        );
        let text = String::from_utf8_lossy(&gdb_out.stdout);
        assert!(text.contains("__vex_entry"), "gdb stdout={text}");
        assert!(text.contains("app.vex"), "gdb stdout={text}");
    }
}

#[test]
fn build_release_target_cross_compiles_musl_and_aarch64() {
    let dir = TempDir::new("rel_target");
    let src = dir.path().join("cross.vex");
    let musl_exe = dir.path().join("cross_musl");
    let arm_exe = dir.path().join("cross_arm64");
    let code = r#"package main
use std/io
use std/collections
use std/text
func main() i32 {
    @arena(4KB) {
        var v Vec[i64] = vec_new(4)
        v.push(10)
        v.push(32)
        var m Map[str, i64] = map_new(8)
        m.insert("คีย์", 42)
        var sm SlotMap[i64] = slotmap_new(4)
        h := sm.Insert(7)
        match v.get(1) {
            Ok(x) { io.println(x) }
            Err(e) { io.println(e) }
        }
        match m.get("คีย์") {
            Ok(x) { io.println(x) }
            Err(e) { io.println(e) }
        }
        match sm.Get(h) {
            Ok(x) { io.println(x) }
            Err(e) { io.println(e) }
        }
        io.println(arena_str("ไทย:", text.utf8_codepoint_count("กขค")))
    }
    return 0
}
"#;
    std::fs::write(&src, code).unwrap();

    let src_s = src.to_str().unwrap();
    let musl_s = musl_exe.to_str().unwrap();
    let arm_s = arm_exe.to_str().unwrap();

    let b_musl = run_vex(&[
        "build",
        "--release",
        "--target",
        "x86_64-linux-musl",
        src_s,
        "-o",
        musl_s,
    ]);
    assert!(
        b_musl.status.success(),
        "musl stderr={}",
        String::from_utf8_lossy(&b_musl.stderr)
    );
    let r_musl = Command::new(&musl_exe).output().unwrap();
    assert!(
        r_musl.status.success(),
        "musl run stderr={}",
        String::from_utf8_lossy(&r_musl.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&r_musl.stdout),
        "32\n42\n7\nไทย:3\n"
    );

    let b_arm = run_vex(&[
        "build",
        "--release",
        "--target",
        "aarch64-linux-musl",
        src_s,
        "-o",
        arm_s,
    ]);
    assert!(
        b_arm.status.success(),
        "arm64 stderr={}",
        String::from_utf8_lossy(&b_arm.stderr)
    );
    let elf = std::fs::read(&arm_exe).unwrap();
    assert!(elf.len() >= 20);
    assert_eq!(&elf[0..4], b"\x7fELF");
    assert_eq!(elf[4], 2);
    assert_eq!(elf[5], 1);
    assert_eq!(u16::from_le_bytes([elf[18], elf[19]]), 183);
}
