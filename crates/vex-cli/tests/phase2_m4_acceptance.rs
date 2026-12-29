//! Acceptance test suite สำหรับ Phase 2 Milestone 4 (`docs/spec/02-safety.md` §1, §5.3, §7, §8.1)
//!
//! ครอบคลุม `SlotMap[T]` / `Handle[T]` lifecycle, generation reuse, dev-mode stale-handle origin
//! (`E0911` พร้อม `created_at` / `removed_at`), release-mode `Err("stale handle")`, และ `INH-002`

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let Some(crates_dir) = manifest.parent() else {
        panic!("CARGO_MANIFEST_DIR has no parent: {}", manifest.display());
    };
    let Some(root) = crates_dir.parent() else {
        panic!("crates dir has no parent: {}", crates_dir.display());
    };
    root.to_path_buf()
}

fn path_str(path: &Path) -> &str {
    match path.to_str() {
        Some(s) => s,
        None => panic!("non-UTF-8 path: {}", path.display()),
    }
}

fn run_cmd(cmd: &mut Command) -> Output {
    match cmd.output() {
        Ok(out) => out,
        Err(err) => panic!("failed to execute {cmd:?}: {err}"),
    }
}

fn vex_bin() -> &'static str {
    env!("CARGO_BIN_EXE_vex")
}

#[test]
fn m4_slotmap_lifecycle_and_generation_reuse_pass_jit_and_aot() {
    let rel = "tests/spec/slotmap_lifecycle.vex";
    let path = repo_root().join(rel);
    let p_str = path_str(&path);
    let expected = "slotmap_lifecycle ok\n";

    let check_out = run_cmd(Command::new(vex_bin()).args(["check", p_str, "--format=json"]));
    assert_eq!(
        check_out.status.code(),
        Some(0),
        "check failed: stdout={} stderr={}",
        String::from_utf8_lossy(&check_out.stdout),
        String::from_utf8_lossy(&check_out.stderr)
    );

    let jit_out = run_cmd(Command::new(vex_bin()).args(["run", p_str]));
    assert_eq!(
        jit_out.status.code(),
        Some(0),
        "jit failed: stderr={}",
        String::from_utf8_lossy(&jit_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&jit_out.stdout), expected);

    let out_bin = std::env::temp_dir().join(format!("vex_m4_{}_lifecycle", std::process::id()));
    let _ = std::fs::remove_file(&out_bin);
    let build_out =
        run_cmd(Command::new(vex_bin()).args(["build", p_str, "-o", path_str(&out_bin)]));
    assert_eq!(
        build_out.status.code(),
        Some(0),
        "build failed: stderr={}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    let aot_out = run_cmd(&mut Command::new(&out_bin));
    let _ = std::fs::remove_file(&out_bin);
    assert_eq!(aot_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&aot_out.stdout), expected);
}

#[test]
fn m4_stale_handle_reports_origin_e0911_in_dev_and_err_in_release_without_leaking_payload() {
    const SENTINEL: &str = "VEX_SLOTMAP_SECRET_7731";
    let path = repo_root().join("tests/spec/slotmap_stale_origin.vex");
    let p_str = path_str(&path);

    // 1) Dev JIT: E0911 + created_at (line 11) + removed_at (line 12) + access (line 13), zero payload
    let jit_dev = run_cmd(Command::new(vex_bin()).args(["run", p_str]));
    assert_eq!(jit_dev.status.code(), Some(1));
    let jd_err = String::from_utf8_lossy(&jit_dev.stderr);
    assert!(jd_err.contains("E0911"), "{jd_err}");
    assert!(jd_err.contains("created_at"), "{jd_err}");
    assert!(jd_err.contains("removed_at"), "{jd_err}");
    assert!(jd_err.contains(":11:"), "{jd_err}");
    assert!(jd_err.contains(":12:"), "{jd_err}");
    assert!(jd_err.contains(":13:"), "{jd_err}");
    assert!(
        !jd_err.contains(SENTINEL),
        "INH-002 leak (JIT dev): {jd_err}"
    );

    // 2) Dev AOT: E0911 + origin, zero payload
    let dev_bin = std::env::temp_dir().join(format!("vex_m4_{}_stale_dev", std::process::id()));
    let _ = std::fs::remove_file(&dev_bin);
    let build_dev =
        run_cmd(Command::new(vex_bin()).args(["build", p_str, "-o", path_str(&dev_bin)]));
    assert_eq!(
        build_dev.status.code(),
        Some(0),
        "dev build failed: {}",
        String::from_utf8_lossy(&build_dev.stderr)
    );
    let aot_dev = run_cmd(&mut Command::new(&dev_bin));
    let _ = std::fs::remove_file(&dev_bin);
    assert_eq!(aot_dev.status.code(), Some(1));
    let ad_err = String::from_utf8_lossy(&aot_dev.stderr);
    assert!(ad_err.contains("E0911"), "{ad_err}");
    assert!(ad_err.contains("created_at"), "{ad_err}");
    assert!(ad_err.contains("removed_at"), "{ad_err}");
    assert!(ad_err.contains(":11:"), "{ad_err}");
    assert!(ad_err.contains(":12:"), "{ad_err}");
    assert!(ad_err.contains(":13:"), "{ad_err}");
    assert!(
        !ad_err.contains(SENTINEL),
        "INH-002 leak (AOT dev): {ad_err}"
    );

    // 3) Release JIT: returns Err("stale handle") via Error Return Trace (no E0911), zero payload
    let jit_rel = run_cmd(Command::new(vex_bin()).args(["run", p_str, "--release"]));
    assert_eq!(jit_rel.status.code(), Some(1));
    let jr_err = String::from_utf8_lossy(&jit_rel.stderr);
    assert!(!jr_err.contains("E0911"), "{jr_err}");
    assert!(jr_err.contains("(Err)"), "{jr_err}");
    assert!(jr_err.contains("(?)"), "{jr_err}");
    assert!(
        !jr_err.contains(SENTINEL),
        "INH-002 leak (JIT release): {jr_err}"
    );

    // 4) Release AOT: returns Err("stale handle") via Error Return Trace (no E0911), zero payload
    let rel_bin = std::env::temp_dir().join(format!("vex_m4_{}_stale_rel", std::process::id()));
    let _ = std::fs::remove_file(&rel_bin);
    let build_rel = run_cmd(Command::new(vex_bin()).args([
        "build",
        p_str,
        "--release",
        "-o",
        path_str(&rel_bin),
    ]));
    assert_eq!(
        build_rel.status.code(),
        Some(0),
        "release build failed: {}",
        String::from_utf8_lossy(&build_rel.stderr)
    );
    let aot_rel = run_cmd(&mut Command::new(&rel_bin));
    let _ = std::fs::remove_file(&rel_bin);
    assert_eq!(aot_rel.status.code(), Some(1));
    let ar_err = String::from_utf8_lossy(&aot_rel.stderr);
    assert!(!ar_err.contains("E0911"), "{ar_err}");
    assert!(ar_err.contains("(Err)"), "{ar_err}");
    assert!(ar_err.contains("(?)"), "{ar_err}");
    assert!(
        !ar_err.contains(SENTINEL),
        "INH-002 leak (AOT release): {ar_err}"
    );
}

#[test]
fn m4_explain_supports_e0911_in_en_and_th() {
    for lang in ["en", "th"] {
        let text_out = run_cmd(Command::new(vex_bin()).args([
            "explain",
            "E0911",
            "--format=text",
            &format!("--lang={lang}"),
        ]));
        assert_eq!(text_out.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&text_out.stdout).contains("E0911"));

        let json_out = run_cmd(Command::new(vex_bin()).args([
            "explain",
            "E0911",
            "--format=json",
            &format!("--lang={lang}"),
        ]));
        assert_eq!(json_out.status.code(), Some(0));
        let json = String::from_utf8_lossy(&json_out.stdout);
        assert!(json.contains("\"ok\":true"), "{json}");
        assert!(json.contains("\"code\":\"E0911\""), "{json}");
    }
}
