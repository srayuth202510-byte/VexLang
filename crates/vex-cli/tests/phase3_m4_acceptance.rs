//! Phase 3 Milestone 4 acceptance tests:
//! `vex test -f <name> --trace --format=json` (bounded 256-slot ring buffer, `INH-002` redaction),
//! `vex run --trace`, and `scripts/pretty/vex_gdb.py` / `vex_lldb.py` self-tests (`D-021`).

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
    let dir = std::env::temp_dir().join(format!("vex_p3_m4_{}_{name}", std::process::id()));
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

#[test]
fn p3_m4_test_trace_records_metadata_without_leaking_zero_on_free_payload() {
    let dir = fresh_dir("trace_meta");
    let test_file = dir.join("trace_test.vex");
    write_file(
        &test_file,
        r#"package tracedemo

func helper(x i64) i64 {
    if x > 0 {
        return x + 1
    }
    return 0
}

func TestTraceMeta(inout t testing.T) {
    @arena(4KB, zero_on_free) {
        secret := arena_str("SECRET_ARENA_SENTINEL_999")
        v := helper(i64(secret.len))
        t.Assert(v > 0, "expected positive value")
    }
}
"#,
    );

    // With --trace --format=json
    let out = run(&[
        "test",
        path_str(&test_file),
        "-f",
        "TestTraceMeta",
        "--trace",
        "--format=json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    // 8 core top-level keys stay intact
    for key in [
        "\"ok\":true",
        "\"tests_discovered\":1",
        "\"tests_ran\":1",
        "\"passed\":1",
        "\"failed\":0",
        "\"skipped\":0",
        "\"cases\":[",
        "\"diagnostics\":[]",
    ] {
        assert!(stdout.contains(key), "missing {key} in {stdout}");
    }

    // Trace metadata fields present
    assert!(stdout.contains("\"trace\":{\"events\":["), "{stdout}");
    assert!(stdout.contains("\"dropped\":0"), "{stdout}");
    assert!(stdout.contains("\"kind\":\"func_enter\""), "{stdout}");
    assert!(stdout.contains("\"kind\":\"branch\""), "{stdout}");
    assert!(stdout.contains("\"kind\":\"func_exit\""), "{stdout}");
    assert!(stdout.contains("\"function\":\"helper\""), "{stdout}");
    assert!(stdout.contains("\"block\":"), "{stdout}");
    assert!(stdout.contains("\"line\":"), "{stdout}");
    assert!(stdout.contains("\"col\":"), "{stdout}");

    // INH-002: zero_on_free payload must NEVER appear in stdout or stderr
    assert!(
        !stdout.contains("SECRET_ARENA_SENTINEL_999"),
        "INH-002 leak in stdout: {stdout}"
    );
    assert!(
        !stderr.contains("SECRET_ARENA_SENTINEL_999"),
        "INH-002 leak in stderr: {stderr}"
    );

    // Without --trace, case omits "trace"
    let plain = run(&["test", path_str(&test_file), "--format=json"]);
    assert_eq!(plain.status.code(), Some(0));
    let plain_out = String::from_utf8_lossy(&plain.stdout);
    assert!(!plain_out.contains("\"trace\":"), "{plain_out}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m4_test_trace_ring_buffer_bounded_at_256_on_overflow() {
    let dir = fresh_dir("trace_overflow");
    let test_file = dir.join("loop_test.vex");
    write_file(
        &test_file,
        r#"package tracedemo

func TestLoopOverflow(inout t testing.T) {
    var i i64 = 0
    for i < 300 {
        i = i + 1
    }
    t.Assert(i == 300, "expected 300 iterations")
}
"#,
    );

    let out = run(&[
        "test",
        path_str(&test_file),
        "-f",
        "TestLoopOverflow",
        "--trace",
        "--format=json",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let event_count = stdout.matches("\"kind\":\"").count();
    assert_eq!(event_count, 256, "expected bounded 256 events: {stdout}");
    assert!(
        !stdout.contains("\"dropped\":0"),
        "expected dropped > 0: {stdout}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m4_run_trace_emits_metadata_to_stderr() {
    let dir = fresh_dir("run_trace");
    let file = dir.join("main.vex");
    write_file(&file, "package main\npub func main() i32 { return 0 }\n");
    let out = run(&["run", path_str(&file), "--trace"]);
    assert_eq!(out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("\"trace\":{\"events\":["), "{stderr}");
    assert!(stderr.contains("\"kind\":\"func_enter\""), "{stderr}");
    assert!(stderr.contains("\"kind\":\"func_exit\""), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p3_m4_gdb_and_lldb_pretty_printers_pass_self_test() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| panic!("failed to locate repo root"));

    for script in ["scripts/pretty/vex_gdb.py", "scripts/pretty/vex_lldb.py"] {
        let full = repo_root.join(script);
        let out = match Command::new("python3")
            .arg(&full)
            .arg("--self-test")
            .output()
        {
            Ok(o) => o,
            Err(e) => panic!("failed to run python3 on {}: {e}", full.display()),
        };
        assert_eq!(
            out.status.code(),
            Some(0),
            "{} failed:\nstdout: {}\nstderr: {}",
            script,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("[PASS]"),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}
