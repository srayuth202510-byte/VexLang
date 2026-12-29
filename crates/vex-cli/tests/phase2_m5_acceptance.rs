//! Acceptance test suite สำหรับ Phase 2 Milestone 5 (`docs/spec/02-safety.md` §1, §6, §7, §8.1, §8.4)
//!
//! ครอบคลุม `vex test` runner + fixed JSON schema, Positive Evidence (`E0920` เมื่อรัน 0 เทสต์),
//! `vex build` ข้าม `*_test.vex`, `mini_json_parser.vex` แบบ zero hidden allocation,
//! และ inverted self-test ของ `compile_fail` harness (`P5` / `INH-001`)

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

/// helper ตรวจ compile-fail expectation (ใช้ทดสอบทั้งเคสจริงและ inverted self-test ตาม `P5`)
fn assert_compile_fail_expectation(rel: &str, expected_code: &str) -> Result<(), String> {
    let path = repo_root().join(rel);
    let out = run_cmd(Command::new(vex_bin()).args(["check", path_str(&path), "--format=json"]));
    let stdout = String::from_utf8_lossy(&out.stdout);
    if out.status.code() == Some(0) || stdout.contains("\"ok\":true") {
        return Err(format!(
            "expected compile_fail `{expected_code}` for {rel}, but compilation succeeded"
        ));
    }
    let needle = format!("\"code\":\"{expected_code}\"");
    if !stdout.contains(&needle) {
        return Err(format!(
            "expected `{expected_code}` for {rel}, got: {stdout}"
        ));
    }
    Ok(())
}

#[test]
fn m5_vex_test_runs_thai_and_arena_suites_with_fixed_json_schema() {
    let dir = repo_root().join("tests/vex_tests");
    let out = run_cmd(Command::new(vex_bin()).args(["test", path_str(&dir), "--format=json"]));
    assert_eq!(
        out.status.code(),
        Some(0),
        "vex test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(json.contains("\"tests_discovered\":3"), "{json}");
    assert!(json.contains("\"tests_ran\":3"), "{json}");
    assert!(json.contains("\"passed\":3"), "{json}");
    assert!(json.contains("\"failed\":0"), "{json}");
    assert!(json.contains("\"skipped\":0"), "{json}");
    assert!(json.contains("Testคำนวณยอดสุทธิ"), "{json}");
    assert!(json.contains("TestArenaAndSlotMap"), "{json}");
    assert!(json.contains("TestExclusivitySwap"), "{json}");

    // ทดสอบ filter `-f` กับชื่อภาษาไทย
    let flt_out = run_cmd(Command::new(vex_bin()).args([
        "test",
        path_str(&dir),
        "-f",
        "คำนวณ",
        "--format=json",
    ]));
    assert_eq!(flt_out.status.code(), Some(0));
    let flt_json = String::from_utf8_lossy(&flt_out.stdout);
    assert!(flt_json.contains("\"ok\":true"), "{flt_json}");
    assert!(flt_json.contains("\"tests_discovered\":3"), "{flt_json}");
    assert!(flt_json.contains("\"tests_ran\":1"), "{flt_json}");
    assert!(flt_json.contains("\"passed\":1"), "{flt_json}");
    assert!(flt_json.contains("\"skipped\":2"), "{flt_json}");
}

#[test]
fn m5_positive_evidence_rejects_zero_tests_ran_with_e0920() {
    let dir = repo_root().join("tests/vex_tests");
    let no_match = run_cmd(Command::new(vex_bin()).args([
        "test",
        path_str(&dir),
        "-f",
        "NoSuchTestName",
        "--format=json",
    ]));
    assert_eq!(no_match.status.code(), Some(1));
    let json = String::from_utf8_lossy(&no_match.stdout);
    assert!(json.contains("\"ok\":false"), "{json}");
    assert!(json.contains("\"tests_ran\":0"), "{json}");
    assert!(json.contains("\"code\":\"E0920\""), "{json}");

    let empty = std::env::temp_dir().join(format!("vex_m5_empty_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&empty);
    if let Err(err) = std::fs::create_dir_all(&empty) {
        panic!("failed to create temp dir: {err}");
    }
    let empty_out = run_cmd(Command::new(vex_bin()).args([
        "test",
        path_str(&empty),
        "--format=json",
        "--lang=th",
    ]));
    let _ = std::fs::remove_dir_all(&empty);
    assert_eq!(empty_out.status.code(), Some(1));
    let e_json = String::from_utf8_lossy(&empty_out.stdout);
    assert!(e_json.contains("\"ok\":false"), "{e_json}");
    assert!(e_json.contains("\"tests_ran\":0"), "{e_json}");
    assert!(e_json.contains("\"code\":\"E0920\""), "{e_json}");
}

#[test]
fn m5_failing_tests_populate_json_and_error_trace_without_leaking_payload() {
    const SENTINEL: &str = "VEX_TEST_SECRET_8821";
    let dir = std::env::temp_dir().join(format!("vex_m5_fail_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        panic!("failed to create temp dir: {err}");
    }
    let test_file = dir.join("fail_test.vex");
    let src = format!(
        r#"package sample

func leaf() Result[void, str] {{
    @arena(1KB, zero_on_free) {{
        s := arena_str("{SENTINEL}")
        if s.len > 0 {{
            return Err("{SENTINEL}")
        }}
        return Ok()
    }}
}}

func TestAssertFailure(inout t testing.T) {{
    t.Assert(1 == 2, "math broke")
}}

func TestErrTraceFailure(inout t testing.T) Result[void, str] {{
    leaf()?
    return Ok()
}}
"#
    );
    if let Err(err) = std::fs::write(&test_file, src) {
        panic!("failed to write temp test file: {err}");
    }

    let out = run_cmd(Command::new(vex_bin()).args([
        "test",
        path_str(&dir),
        "--format=json",
        "--trace-arena",
    ]));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.status.code(), Some(1));
    let json = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(json.contains("\"ok\":false"), "{json}");
    assert!(json.contains("\"tests_ran\":2"), "{json}");
    assert!(json.contains("\"passed\":0"), "{json}");
    assert!(json.contains("\"failed\":2"), "{json}");
    assert!(json.contains("math broke"), "{json}");
    assert!(json.contains("(Err)"), "{json}");
    assert!(json.contains("(?)"), "{json}");
    assert!(
        !json.contains(SENTINEL) && !stderr.contains(SENTINEL),
        "INH-002 violation in vex test!\njson={json}\nstderr={stderr}"
    );
}

#[test]
fn m5_vex_build_skips_test_files_and_mini_json_parser_runs_jit_and_aot() {
    let test_file = repo_root().join("tests/vex_tests/billing_test.vex");
    let build_test =
        run_cmd(Command::new(vex_bin()).args(["build", path_str(&test_file), "--format=json"]));
    assert_eq!(build_test.status.code(), Some(64));
    assert!(String::from_utf8_lossy(&build_test.stdout).contains("\"code\":\"E0001\""));

    let parser_path = repo_root().join("tests/spec/mini_json_parser.vex");
    let p_str = path_str(&parser_path);
    let expected = "mini_json_parser ok\n";

    let check_out = run_cmd(Command::new(vex_bin()).args(["check", p_str, "--format=json"]));
    assert_eq!(
        check_out.status.code(),
        Some(0),
        "check failed: stdout={} stderr={}",
        String::from_utf8_lossy(&check_out.stdout),
        String::from_utf8_lossy(&check_out.stderr)
    );

    let jit_out = run_cmd(Command::new(vex_bin()).args(["run", p_str, "--trace-arena"]));
    assert_eq!(
        jit_out.status.code(),
        Some(0),
        "jit failed: stderr={}",
        String::from_utf8_lossy(&jit_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&jit_out.stdout), expected);
    let jit_trace = String::from_utf8_lossy(&jit_out.stderr);
    assert!(
        jit_trace.contains("\"event\":\"arena_enter\""),
        "{jit_trace}"
    );
    assert!(
        jit_trace.contains("\"event\":\"arena_alloc\""),
        "{jit_trace}"
    );
    assert!(
        jit_trace.contains("\"event\":\"arena_free\""),
        "{jit_trace}"
    );

    let out_bin = std::env::temp_dir().join(format!("vex_m5_{}_mini_json", std::process::id()));
    let _ = std::fs::remove_file(&out_bin);
    let build_out =
        run_cmd(Command::new(vex_bin()).args(["build", p_str, "-o", path_str(&out_bin)]));
    assert_eq!(
        build_out.status.code(),
        Some(0),
        "build failed: stderr={}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    let aot_out = run_cmd(Command::new(&out_bin).env("VEX_TRACE_ARENA", "1"));
    let _ = std::fs::remove_file(&out_bin);
    assert_eq!(aot_out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&aot_out.stdout), expected);
    let aot_trace = String::from_utf8_lossy(&aot_out.stderr);
    assert!(
        aot_trace.contains("\"event\":\"arena_enter\""),
        "{aot_trace}"
    );
    assert!(
        aot_trace.contains("\"event\":\"arena_alloc\""),
        "{aot_trace}"
    );
    assert!(
        aot_trace.contains("\"event\":\"arena_free\""),
        "{aot_trace}"
    );
}

#[test]
fn m5_compile_fail_harness_inverted_self_test_and_explain_e0920() {
    // 1) เคสบวก: ต้องจับ E0204 จริง
    assert!(
        assert_compile_fail_expectation("tests/compile_fail/exclusivity_inout_alias.vex", "E0204")
            .is_ok()
    );
    // 2) Inverted #1: เอาโปรแกรมที่คอมไพล์ผ่านมาตั้ง expectation ว่าต้องเป็น E0204 -> harness ต้อง FAIL
    assert!(
        assert_compile_fail_expectation("tests/spec/exclusivity_disjoint_fields.vex", "E0204")
            .is_err()
    );
    // 3) Inverted #2: เอาโปรแกรม E0204 มาตั้ง expectation ว่าต้องเป็น E0208 -> harness ต้อง FAIL
    assert!(
        assert_compile_fail_expectation("tests/compile_fail/exclusivity_inout_alias.vex", "E0208")
            .is_err()
    );

    // 4) vex explain E0920 (EN + TH, text + JSON)
    for lang in ["en", "th"] {
        let text_out = run_cmd(Command::new(vex_bin()).args([
            "explain",
            "E0920",
            "--format=text",
            &format!("--lang={lang}"),
        ]));
        assert_eq!(text_out.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&text_out.stdout).contains("E0920"));

        let json_out = run_cmd(Command::new(vex_bin()).args([
            "explain",
            "E0920",
            "--format=json",
            &format!("--lang={lang}"),
        ]));
        assert_eq!(json_out.status.code(), Some(0));
        let json = String::from_utf8_lossy(&json_out.stdout);
        assert!(json.contains("\"ok\":true"), "{json}");
        assert!(json.contains("\"code\":\"E0920\""), "{json}");
    }
}
