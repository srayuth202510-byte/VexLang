//! Acceptance test suite สำหรับ Phase 2 Milestone 3 (`docs/spec/02-safety.md` §1, §4.5, §5.1–§5.2, §7–§8)
//!
//! ครอบคลุม `@arena(size)`, `@arena(size, zero_on_free)`, ลำดับ cleanup LIFO `defer × @arena × ?`,
//! `--trace-arena` / `VEX_TRACE_ARENA=1`, `INH-002` sentinel non-leak test, และ `E0209` / `E0221`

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
fn m3_defer_arena_lifo_and_trace_arena_work_in_jit_and_aot() {
    let rel = "tests/spec/defer_arena_lifo.vex";
    let path = repo_root().join(rel);
    let p_str = path_str(&path);
    let expected_stdout =
        "normal-defer-2\nnormal-defer-1\ntry-defer-2\ntry-defer-1\ndefer_arena_lifo ok\n";

    let check_out = run_cmd(Command::new(vex_bin()).args(["check", p_str, "--format=json"]));
    assert_eq!(
        check_out.status.code(),
        Some(0),
        "check failed: stdout={} stderr={}",
        String::from_utf8_lossy(&check_out.stdout),
        String::from_utf8_lossy(&check_out.stderr)
    );

    // JIT + --trace-arena
    let jit_out = run_cmd(Command::new(vex_bin()).args(["run", p_str, "--trace-arena"]));
    assert_eq!(
        jit_out.status.code(),
        Some(0),
        "jit failed: stderr={}",
        String::from_utf8_lossy(&jit_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&jit_out.stdout), expected_stdout);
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

    // AOT + VEX_TRACE_ARENA=1
    let out_bin = std::env::temp_dir().join(format!("vex_m3_{}_defer_arena", std::process::id()));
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
    assert_eq!(String::from_utf8_lossy(&aot_out.stdout), expected_stdout);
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
fn m3_inh002_sentinel_secret_never_leaks_in_trace_err_or_panic() {
    const SENTINEL: &str = "VEX_SENTINEL_SECRET_9941";
    let path = repo_root().join("tests/spec/arena_zero_on_free_sentinel.vex");
    let p_str = path_str(&path);

    // 1) JIT: Err(...) + ? + --trace-arena
    let jit_out = run_cmd(Command::new(vex_bin()).args(["run", p_str, "--trace-arena"]));
    assert_eq!(jit_out.status.code(), Some(1));
    let jit_stdout = String::from_utf8_lossy(&jit_out.stdout);
    let jit_stderr = String::from_utf8_lossy(&jit_out.stderr);
    assert_eq!(jit_stdout, "secret-defer\n");
    assert!(
        jit_stderr.contains("\"event\":\"arena_zero_wipe\""),
        "{jit_stderr}"
    );
    assert!(jit_stderr.contains("\"zero_on_free\":true"), "{jit_stderr}");
    assert!(jit_stderr.contains("(Err)"), "{jit_stderr}");
    assert!(jit_stderr.contains("(?)"), "{jit_stderr}");
    assert!(
        !jit_stdout.contains(SENTINEL) && !jit_stderr.contains(SENTINEL),
        "INH-002 violation (JIT): sentinel leaked!\nstdout={jit_stdout}\nstderr={jit_stderr}"
    );

    // 2) AOT: Err(...) + ? + VEX_TRACE_ARENA=1
    let out_bin = std::env::temp_dir().join(format!("vex_m3_{}_sentinel", std::process::id()));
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
    assert_eq!(aot_out.status.code(), Some(1));
    let aot_stdout = String::from_utf8_lossy(&aot_out.stdout);
    let aot_stderr = String::from_utf8_lossy(&aot_out.stderr);
    assert_eq!(aot_stdout, "secret-defer\n");
    assert!(
        aot_stderr.contains("\"event\":\"arena_zero_wipe\""),
        "{aot_stderr}"
    );
    assert!(aot_stderr.contains("\"zero_on_free\":true"), "{aot_stderr}");
    assert!(aot_stderr.contains("(Err)"), "{aot_stderr}");
    assert!(aot_stderr.contains("(?)"), "{aot_stderr}");
    assert!(
        !aot_stdout.contains(SENTINEL) && !aot_stderr.contains(SENTINEL),
        "INH-002 violation (AOT): sentinel leaked!\nstdout={aot_stdout}\nstderr={aot_stderr}"
    );

    // 3) Runtime panic (arena capacity overflow) while holding sentinel in zero_on_free
    let panic_vex = std::env::temp_dir().join(format!("vex_m3_{}_ovf.vex", std::process::id()));
    let panic_src = format!(
        "package main\nfunc main() {{\n    @arena(64B, zero_on_free) {{\n        s := arena_str(\"{SENTINEL}\")\n        _ = s.len\n        var big []u8 = arena_alloc(128)\n        _ = big.len\n    }}\n}}\n"
    );
    if let Err(err) = std::fs::write(&panic_vex, panic_src) {
        panic!("failed to write temp panic fixture: {err}");
    }
    let panic_out =
        run_cmd(Command::new(vex_bin()).args(["run", path_str(&panic_vex), "--trace-arena"]));
    let _ = std::fs::remove_file(&panic_vex);
    assert_eq!(panic_out.status.code(), Some(1));
    let p_stdout = String::from_utf8_lossy(&panic_out.stdout);
    let p_stderr = String::from_utf8_lossy(&panic_out.stderr);
    assert!(p_stderr.contains("E0910"), "{p_stderr}");
    assert!(
        !p_stdout.contains(SENTINEL) && !p_stderr.contains(SENTINEL),
        "INH-002 violation (panic): sentinel leaked!\nstdout={p_stdout}\nstderr={p_stderr}"
    );
}

#[test]
fn m3_compile_fail_and_explain_cover_arena_escape_and_e0221() {
    let cases = [
        ("tests/compile_fail/arena_escape_return.vex", "E0209", true),
        (
            "tests/compile_fail/arena_escape_assign_outer.vex",
            "E0209",
            true,
        ),
        ("tests/compile_fail/dbg_zero_on_free.vex", "E0221", false),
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
                assert!(
                    json.contains("\"suggested_edits\":[{"),
                    "missing suggested_edits for {rel}: {json}"
                );
            }
        }
    }

    for lang in ["en", "th"] {
        let text_out = run_cmd(Command::new(vex_bin()).args([
            "explain",
            "E0221",
            "--format=text",
            &format!("--lang={lang}"),
        ]));
        assert_eq!(text_out.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&text_out.stdout).contains("E0221"));

        let json_out = run_cmd(Command::new(vex_bin()).args([
            "explain",
            "E0221",
            "--format=json",
            &format!("--lang={lang}"),
        ]));
        assert_eq!(json_out.status.code(), Some(0));
        let json = String::from_utf8_lossy(&json_out.stdout);
        assert!(json.contains("\"ok\":true"), "{json}");
        assert!(json.contains("\"code\":\"E0221\""), "{json}");
    }
}
