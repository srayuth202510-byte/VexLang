#![forbid(unsafe_code)]
//! Acceptance tests สำหรับการปิดช่องโหว่จากรีวิว Phase 2 (`D-016`, `BUG-003`–`BUG-005`)
//!
//! ครอบคลุม Local O(n) Type-Directed Region & Taint Propagation, Exclusivity บน `Index`/`Deref`,
//! `SliceIndexAddr` mutation จริงใน JIT/AOT, `vex run --format=json/--lang=th` สำหรับ unhandled `Err`,
//! และการปักหมุดเฟรม `(Err)` ใน Error Return Trace เมื่อ `?` ล้น 16 เฟรม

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

fn assert_compile_fail(rel: &str, expected_code: &str, need_edit: bool) {
    let path = repo_root().join(rel);
    let p_str = path_str(&path);

    let json_en = run_cmd(Command::new(vex_bin()).args(["check", p_str, "--format=json"]));
    assert_eq!(json_en.status.code(), Some(1), "expected fail for {rel}");
    let out_en = String::from_utf8_lossy(&json_en.stdout);
    assert!(out_en.contains("\"ok\":false"), "{rel}: {out_en}");
    assert!(
        out_en.contains(&format!("\"code\":\"{expected_code}\"")),
        "{rel}: expected {expected_code}, got {out_en}"
    );
    if need_edit {
        assert!(
            out_en.contains("\"suggested_edits\":[{\"file\":"),
            "{rel}: expected non-empty suggested_edits, got {out_en}"
        );
    }

    let json_th =
        run_cmd(Command::new(vex_bin()).args(["check", p_str, "--format=json", "--lang=th"]));
    assert_eq!(json_th.status.code(), Some(1), "expected TH fail for {rel}");
    let out_th = String::from_utf8_lossy(&json_th.stdout);
    assert!(
        out_th.contains(&format!("\"code\":\"{expected_code}\"")),
        "{rel} (th): {out_th}"
    );

    let text_th = run_cmd(Command::new(vex_bin()).args(["check", p_str, "--lang=th"]));
    assert_eq!(
        text_th.status.code(),
        Some(1),
        "expected TH text fail for {rel}"
    );
    let err_th = String::from_utf8_lossy(&text_th.stderr);
    assert!(
        err_th.contains(&format!("error[{expected_code}]")),
        "{rel} (text th): {err_th}"
    );
}

#[test]
fn review_fixes_compile_fail_fixtures() {
    assert_compile_fail(
        "tests/compile_fail/arena_escape_via_call.vex",
        "E0209",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/arena_escape_via_inout.vex",
        "E0209",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/dbg_zero_on_free_via_call.vex",
        "E0221",
        false,
    );
    assert_compile_fail(
        "tests/compile_fail/exclusivity_slice_index_alias.vex",
        "E0204",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/exclusivity_deref_alias.vex",
        "E0204",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/arena_escape_via_index_str.vex",
        "E0209",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/local_ref_escape_via_call.vex",
        "E0209",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/local_ref_escape_via_inout_param.vex",
        "E0209",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/defer_arena_escape_assign.vex",
        "E0209",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/defer_arena_escape_inout.vex",
        "E0209",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/defer_dbg_zero_on_free.vex",
        "E0221",
        false,
    );
    assert_compile_fail(
        "tests/compile_fail/defer_exclusivity_alias.vex",
        "E0204",
        true,
    );
    assert_compile_fail(
        "tests/compile_fail/move_let_param_noncopy.vex",
        "E0204",
        true,
    );
}

#[test]
fn bug_e_vex_run_respects_json_and_thai_on_unhandled_err() {
    let path = repo_root().join("tests/spec/result_try_err_trace.vex");
    let p_str = path_str(&path);

    // JSON EN
    let json_en = run_cmd(Command::new(vex_bin()).args(["run", p_str, "--format=json"]));
    assert_eq!(json_en.status.code(), Some(1));
    let out_en = String::from_utf8_lossy(&json_en.stdout);
    let err_en = String::from_utf8_lossy(&json_en.stderr);
    assert!(out_en.contains("\"ok\":false"), "stdout={out_en}");
    assert!(out_en.contains("\"code\":\"E0910\""), "stdout={out_en}");
    assert!(out_en.contains("(Err)"), "stdout={out_en}");
    assert!(out_en.contains("(?)"), "stdout={out_en}");
    assert!(
        !out_en.contains("secret-payload-not-in-trace"),
        "payload leaked: {out_en}"
    );
    assert!(
        !err_en.contains("error[E0910]"),
        "E0910 should go to stdout in JSON mode, got stderr={err_en}"
    );

    // JSON TH
    let json_th =
        run_cmd(Command::new(vex_bin()).args(["run", p_str, "--format=json", "--lang=th"]));
    assert_eq!(json_th.status.code(), Some(1));
    let out_th = String::from_utf8_lossy(&json_th.stdout);
    assert!(out_th.contains("\"ok\":false"), "stdout={out_th}");
    assert!(out_th.contains("\"code\":\"E0910\""), "stdout={out_th}");
    assert!(
        out_th.contains("ฟังก์ชัน `main` คืนค่า `Err` ที่ยังไม่ได้จัดการ"),
        "stdout={out_th}"
    );

    // Text TH
    let text_th = run_cmd(Command::new(vex_bin()).args(["run", p_str, "--lang=th"]));
    assert_eq!(text_th.status.code(), Some(1));
    let err_th = String::from_utf8_lossy(&text_th.stderr);
    assert!(
        err_th.contains("error[E0910]: ฟังก์ชัน `main` คืนค่า `Err` ที่ยังไม่ได้จัดการ"),
        "stderr={err_th}"
    );
    assert!(err_th.contains("(Err)"), "stderr={err_th}");
}

#[test]
fn bug_f_err_trace_pins_origin_frame_on_overflow_in_jit_and_aot() {
    let path = repo_root().join("tests/spec/err_trace_overflow_pin_origin.vex");
    let p_str = path_str(&path);

    // JIT text EN
    let jit_en = run_cmd(Command::new(vex_bin()).args(["run", p_str]));
    assert_eq!(jit_en.status.code(), Some(1));
    let jit_err = String::from_utf8_lossy(&jit_en.stderr);
    assert!(
        jit_err.contains("err_trace_overflow_pin_origin.vex:4:"),
        "missing pinned Err origin: {jit_err}"
    );
    assert!(jit_err.contains("(Err)"), "{jit_err}");
    assert!(jit_err.contains("older frames dropped"), "{jit_err}");
    assert!(
        !jit_err.contains("VEX_ERR_PAYLOAD_SECRET_77"),
        "payload leaked: {jit_err}"
    );

    // JIT JSON TH
    let jit_json_th =
        run_cmd(Command::new(vex_bin()).args(["run", p_str, "--format=json", "--lang=th"]));
    assert_eq!(jit_json_th.status.code(), Some(1));
    let out_json_th = String::from_utf8_lossy(&jit_json_th.stdout);
    assert!(out_json_th.contains("\"code\":\"E0910\""), "{out_json_th}");
    assert!(
        out_json_th.contains("err_trace_overflow_pin_origin.vex:4:"),
        "{out_json_th}"
    );
    assert!(out_json_th.contains("(Err)"), "{out_json_th}");
    assert!(out_json_th.contains("ละเว้นเฟรมเก่ากว่า"), "{out_json_th}");

    // AOT EN + TH
    let out_bin =
        std::env::temp_dir().join(format!("vex_review_fix_err_trace_{}", std::process::id()));
    let _ = std::fs::remove_file(&out_bin);
    let build_out =
        run_cmd(Command::new(vex_bin()).args(["build", p_str, "-o", path_str(&out_bin)]));
    assert_eq!(
        build_out.status.code(),
        Some(0),
        "build failed: {}",
        String::from_utf8_lossy(&build_out.stderr)
    );

    let aot_en = run_cmd(Command::new(&out_bin).env("VEX_LANG", "en"));
    assert_eq!(aot_en.status.code(), Some(1));
    let aot_err_en = String::from_utf8_lossy(&aot_en.stderr);
    assert!(
        aot_err_en.contains("err_trace_overflow_pin_origin.vex:4:"),
        "{aot_err_en}"
    );
    assert!(aot_err_en.contains("(Err)"), "{aot_err_en}");
    assert!(aot_err_en.contains("older frames dropped"), "{aot_err_en}");
    assert!(
        !aot_err_en.contains("VEX_ERR_PAYLOAD_SECRET_77"),
        "payload leaked: {aot_err_en}"
    );

    let aot_th = run_cmd(Command::new(&out_bin).env("VEX_LANG", "th"));
    let _ = std::fs::remove_file(&out_bin);
    assert_eq!(aot_th.status.code(), Some(1));
    let aot_err_th = String::from_utf8_lossy(&aot_th.stderr);
    assert!(
        aot_err_th.contains("ฟังก์ชัน `main` คืนค่า `Err` ที่ยังไม่ได้จัดการ"),
        "{aot_err_th}"
    );
    assert!(aot_err_th.contains("ละเว้นเฟรมเก่ากว่า"), "{aot_err_th}");
}

#[test]
fn bug_d_slice_index_inout_mutates_element_in_jit_and_aot() {
    let path = repo_root().join("tests/spec/inout_slice_index_mut.vex");
    let p_str = path_str(&path);

    // JIT: s[1] เริ่ม 32 + bump 10 = 42
    let jit_out = run_cmd(Command::new(vex_bin()).args(["run", p_str]));
    assert_eq!(
        jit_out.status.code(),
        Some(42),
        "JIT stderr={}",
        String::from_utf8_lossy(&jit_out.stderr)
    );

    // AOT
    let out_bin =
        std::env::temp_dir().join(format!("vex_review_fix_slice_inout_{}", std::process::id()));
    let _ = std::fs::remove_file(&out_bin);
    let build_out =
        run_cmd(Command::new(vex_bin()).args(["build", p_str, "-o", path_str(&out_bin)]));
    assert_eq!(
        build_out.status.code(),
        Some(0),
        "build failed: {}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    let aot_out = run_cmd(&mut Command::new(&out_bin));
    let _ = std::fs::remove_file(&out_bin);
    assert_eq!(aot_out.status.code(), Some(42));
}

#[test]
fn round2_review_fixes_e0205_edits_dedupe_and_test_lang_th() {
    // E0205 แขน *const ต้องมี suggested_edits (`02-safety.md` §4.6)
    let const_ptr = repo_root().join("tests/compile_fail/const_ptr_field_mut.vex");
    let out =
        run_cmd(Command::new(vex_bin()).args(["check", path_str(&const_ptr), "--format=json"]));
    assert_eq!(out.status.code(), Some(1));
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(json.contains("\"code\":\"E0205\""), "{json}");
    assert!(
        json.contains("\"suggested_edits\":[{\"file\":"),
        "expected non-empty suggested_edits for const_ptr_field_mut.vex: {json}"
    );

    // vex test --lang=th โหมด text ต้องแสดงผลภาษาไทย
    let test_dir = repo_root().join("tests/vex_tests");
    let th_out = run_cmd(Command::new(vex_bin()).args(["test", path_str(&test_dir), "--lang=th"]));
    assert_eq!(th_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&th_out.stdout);
    assert!(stdout.contains("ผ่าน "), "{stdout}");
    assert!(stdout.contains("สรุป: ผ่านทั้งหมด=true"), "{stdout}");
}
