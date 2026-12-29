//! Acceptance test suite สำหรับ Phase 2 Milestone 1 (`docs/spec/02-safety.md` §1–§3, §5.1, §7) — มีแก้ expectation ให้ user generics ถูกรองรับแล้ว (Phase 3)
//!
//! ครอบคลุม `defer` LIFO, `Result[T, E]` + `?`, zero-alloc Error Return Trace (16-frame ring buffer,
//! ไม่รั่ว payload ตาม `INH-002`), และ error codes ใหม่ `E0212` / `E0213` / `E0202`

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

fn run_golden_ok(rel: &str, expected_stdout: &str) {
    let path = repo_root().join(rel);
    let p_str = path_str(&path);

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

    let Some(stem) = Path::new(rel).file_stem().and_then(|s| s.to_str()) else {
        panic!("missing stem for {rel}");
    };
    let out_bin = std::env::temp_dir().join(format!("vex_m1_{}_{stem}", std::process::id()));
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
fn m1_golden_defer_and_result_ok_paths_pass_jit_and_aot() {
    run_golden_ok(
        "tests/spec/defer_lifo.vex",
        "iter\niter\niter\nearly-2\nearly-1\nmain-2\nmain-1\n",
    );
    run_golden_ok(
        "tests/spec/result_try_trace.vex",
        "mid-cleanup\nresult_try_trace ok\nmain-cleanup\n",
    );
}

#[test]
fn m1_result_err_trace_and_lifo_defer_work_in_jit_and_aot_without_leaking_payload() {
    let path = repo_root().join("tests/spec/result_try_err_trace.vex");
    let p_str = path_str(&path);
    let expected_stdout = "mid-defer-2\nmid-defer-1\nmain-defer\n";

    // JIT
    let jit_out = run_cmd(Command::new(vex_bin()).args(["run", p_str]));
    assert_eq!(jit_out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&jit_out.stdout), expected_stdout);
    let jit_err = String::from_utf8_lossy(&jit_out.stderr);
    assert!(
        jit_err.contains("result_try_err_trace.vex:14:"),
        "{jit_err}"
    );
    assert!(jit_err.contains("(Err)"), "{jit_err}");
    assert!(
        jit_err.contains("result_try_err_trace.vex:20:"),
        "{jit_err}"
    );
    assert!(
        jit_err.contains("result_try_err_trace.vex:26:"),
        "{jit_err}"
    );
    assert!(jit_err.contains("(?)"), "{jit_err}");
    // INH-002: ห้าม payload ของ Err รั่วลง Error Return Trace
    assert!(
        !jit_err.contains("secret-payload-not-in-trace"),
        "payload leaked into JIT error trace: {jit_err}"
    );

    // AOT native binary
    let out_bin = std::env::temp_dir().join(format!(
        "vex_m1_{}_result_try_err_trace",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&out_bin);
    let build_out =
        run_cmd(Command::new(vex_bin()).args(["build", p_str, "-o", path_str(&out_bin)]));
    assert_eq!(
        build_out.status.code(),
        Some(0),
        "vex build failed: {}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    let aot_out = run_cmd(&mut Command::new(&out_bin));
    let _ = std::fs::remove_file(&out_bin);
    assert_eq!(aot_out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&aot_out.stdout), expected_stdout);
    let aot_err = String::from_utf8_lossy(&aot_out.stderr);
    assert!(
        aot_err.contains("result_try_err_trace.vex:14:"),
        "{aot_err}"
    );
    assert!(aot_err.contains("(Err)"), "{aot_err}");
    assert!(
        aot_err.contains("result_try_err_trace.vex:20:"),
        "{aot_err}"
    );
    assert!(
        aot_err.contains("result_try_err_trace.vex:26:"),
        "{aot_err}"
    );
    assert!(aot_err.contains("(?)"), "{aot_err}");
    assert!(
        !aot_err.contains("secret-payload-not-in-trace"),
        "payload leaked into AOT error trace: {aot_err}"
    );
}

#[test]
fn m1_compile_fail_and_explain_cover_e0212_e0213_and_try_mismatch() {
    let cases = [
        (
            "tests/compile_fail/user_generic_rejected.vex",
            "E0212",
            false,
        ),
        ("tests/compile_fail/defer_return_or_try.vex", "E0213", true),
        ("tests/compile_fail/try_mismatched_err.vex", "E0202", false),
    ];

    for (rel, code, expect_edit) in cases {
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
            if expect_edit {
                assert!(json.contains("\"suggested_edits\":[{"), "{rel}: {json}");
            }
        }
    }

    for code in ["E0212", "E0213"] {
        let exp =
            run_cmd(Command::new(vex_bin()).args(["explain", code, "--format=json", "--lang=th"]));
        assert_eq!(exp.status.code(), Some(0));
        let json = String::from_utf8_lossy(&exp.stdout);
        assert!(json.contains("\"ok\":true"), "{json}");
        assert!(json.contains(&format!("\"code\":\"{code}\"")), "{json}");
    }
}
