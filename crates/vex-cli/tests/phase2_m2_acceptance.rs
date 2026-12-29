//! Acceptance test suite สำหรับ Phase 2 Milestone 2 (`docs/spec/02-safety.md` §1, §4, §7, §8)
//!
//! ครอบคลุม Local Ownership, Second-Class References, O(n) Law of Exclusivity (`inout`/`move`),
//! Control-Flow Move Lattice, การทำงานจริงของ `inout` ในทั้ง JIT/AOT, และ `suggested_edits` (`P4`)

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
fn m2_golden_exclusivity_disjoint_fields_and_inout_mutation_pass_jit_and_aot() {
    let rel = "tests/spec/exclusivity_disjoint_fields.vex";
    let path = repo_root().join(rel);
    let p_str = path_str(&path);
    let expected_stdout = "exclusivity_disjoint_fields ok\n";

    let check_out = run_cmd(Command::new(vex_bin()).args(["check", p_str, "--format=json"]));
    assert_eq!(
        check_out.status.code(),
        Some(0),
        "vex check failed for {rel}: stdout={} stderr={}",
        String::from_utf8_lossy(&check_out.stdout),
        String::from_utf8_lossy(&check_out.stderr)
    );

    let run_out = run_cmd(Command::new(vex_bin()).args(["run", p_str]));
    assert_eq!(
        run_out.status.code(),
        Some(0),
        "vex run failed for {rel}: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_out.stdout), expected_stdout);

    let out_bin = std::env::temp_dir().join(format!(
        "vex_m2_{}_exclusivity_disjoint_fields",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&out_bin);
    let build_out =
        run_cmd(Command::new(vex_bin()).args(["build", p_str, "-o", path_str(&out_bin)]));
    assert_eq!(
        build_out.status.code(),
        Some(0),
        "vex build failed for {rel}: stderr={}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    let bin_run = run_cmd(&mut Command::new(&out_bin));
    let _ = std::fs::remove_file(&out_bin);
    assert_eq!(bin_run.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&bin_run.stdout), expected_stdout);
}

#[test]
fn m2_compile_fail_fixtures_emit_expected_codes_spans_and_suggested_edits() {
    let cases = [
        ("tests/compile_fail/exclusivity_inout_alias.vex", "E0204"),
        ("tests/compile_fail/exclusivity_prefix_overlap.vex", "E0204"),
        ("tests/compile_fail/missing_inout_callsite.vex", "E0204"),
        ("tests/compile_fail/use_after_move.vex", "E0208"),
        ("tests/compile_fail/maybe_moved_branch.vex", "E0208"),
        ("tests/compile_fail/move_in_loop.vex", "E0208"),
        ("tests/compile_fail/return_local_ref.vex", "E0209"),
    ];

    for (rel, code) in cases {
        let path = repo_root().join(rel);
        let p_str = path_str(&path);

        let text_out =
            run_cmd(Command::new(vex_bin()).args(["check", p_str, "--format=text", "--lang=th"]));
        assert_eq!(text_out.status.code(), Some(1), "text status for {rel}");
        let stderr = String::from_utf8_lossy(&text_out.stderr);
        assert!(stderr.contains(code), "{rel}: {stderr}");
        assert!(stderr.contains("(bytes "), "{rel}: {stderr}");

        for lang in ["en", "th"] {
            let json_out = run_cmd(Command::new(vex_bin()).args([
                "check",
                p_str,
                "--format=json",
                &format!("--lang={lang}"),
            ]));
            assert_eq!(json_out.status.code(), Some(1), "json status for {rel}");
            let json = String::from_utf8_lossy(&json_out.stdout);
            assert!(json.contains("\"ok\":false"), "{rel}: {json}");
            assert!(
                json.contains(&format!("\"code\":\"{code}\"")),
                "{rel}: {json}"
            );
            assert!(
                json.contains("\"suggested_edits\":[{"),
                "missing suggested_edits for {rel}: {json}"
            );
        }
    }
}

#[test]
fn m2_explain_supports_e0204_e0208_e0209_in_en_and_th() {
    for code in ["E0204", "E0208", "E0209"] {
        for lang in ["en", "th"] {
            let text_out = run_cmd(Command::new(vex_bin()).args([
                "explain",
                code,
                "--format=text",
                &format!("--lang={lang}"),
            ]));
            assert_eq!(text_out.status.code(), Some(0), "{code} {lang} text");
            let text = String::from_utf8_lossy(&text_out.stdout);
            assert!(text.contains(code), "{text}");

            let json_out = run_cmd(Command::new(vex_bin()).args([
                "explain",
                code,
                "--format=json",
                &format!("--lang={lang}"),
            ]));
            assert_eq!(json_out.status.code(), Some(0), "{code} {lang} json");
            let json = String::from_utf8_lossy(&json_out.stdout);
            assert!(json.contains("\"ok\":true"), "{json}");
            assert!(json.contains(&format!("\"code\":\"{code}\"")), "{json}");
        }
    }
}
