//! Phase 4 Structured Concurrency — Milestone M2 acceptance tests (`CancelToken`, bounded `Channel[T]`, `D-041`)

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("vex-conc-m2-{tag}-{}-{id}", std::process::id()));
        if let Err(e) = std::fs::create_dir_all(&dir) {
            panic!("create temp dir {}: {e}", dir.display());
        }
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_file(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    if let Err(e) = std::fs::write(&path, content) {
        panic!("write {}: {e}", path.display());
    }
    path
}

fn run_cmd(cmd: &mut Command, label: &str) -> Output {
    match cmd.output() {
        Ok(out) => out,
        Err(e) => panic!("{label}: {e}"),
    }
}

fn vex_bin() -> &'static str {
    env!("CARGO_BIN_EXE_vex")
}

fn run_all_modes(dir: &Path, file: &str, bin_name: &str) -> (Output, Output, Output) {
    let vex = vex_bin();
    let dev_build = run_cmd(
        Command::new(vex)
            .args(["build", "--lang=en", file, "-o", bin_name])
            .current_dir(dir),
        "vex build dev",
    );
    assert!(
        dev_build.status.success(),
        "dev build failed: {}",
        String::from_utf8_lossy(&dev_build.stderr)
    );
    let rel_name = format!("{bin_name}_rel");
    let rel_build = run_cmd(
        Command::new(vex)
            .args(["build", "--release", "--lang=en", file, "-o", &rel_name])
            .current_dir(dir),
        "vex build release",
    );
    assert!(
        rel_build.status.success(),
        "release build failed: {}",
        String::from_utf8_lossy(&rel_build.stderr)
    );

    let run_jit = run_cmd(
        Command::new(vex)
            .args(["run", "--lang=en", file])
            .current_dir(dir),
        "vex run",
    );
    let run_dev_aot = run_cmd(
        Command::new(format!("./{bin_name}")).current_dir(dir),
        "dev aot exec",
    );
    let run_rel_aot = run_cmd(
        Command::new(format!("./{rel_name}")).current_dir(dir),
        "release aot exec",
    );
    (run_jit, run_dev_aot, run_rel_aot)
}

#[test]
fn cancel_token_cooperative_cancellation_runs_defer_and_zero_on_free_across_backends() {
    let dir = TempDir::new("cancel_tok");
    let src = r#"package main
use std/io

func worker(tok CancelToken) Result[i64, str] {
    defer io.println("worker_defer")
    @arena(4KB, zero_on_free) {
        var buf []u8 = arena_alloc(16)
        buf[0] = u8(7)
        for {
            if tok.is_cancelled() {
                return Err("cancelled")
            }
        }
    }
    return Ok(1)
}

func fail_fast() Result[i64, str] {
    return Err("boom")
}

func main() i32 {
    @scope(tok) {
        t := spawn worker(tok)
        tok.cancel()
        match t.join() {
            Ok(v) { io.println("ok=", v) }
            Err(e) { io.println("err=", e) }
        }
    }
    @scope(tok2) {
        t := spawn worker(tok2)
        match fail_fast() {
            Ok(_) {}
            Err(e) {
                io.println("early=", e)
                return 0
            }
        }
        _ = t.join()
    }
    return 1
}
"#;
    let file = "cancel.vex";
    let _ = write_file(&dir.0, file, src);
    let (jit, dev_aot, rel_aot) = run_all_modes(&dir.0, file, "cancel");
    for (label, out) in [("jit", &jit), ("dev_aot", &dev_aot), ("rel_aot", &rel_aot)] {
        assert_eq!(out.status.code(), Some(0), "{label}: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            stdout, "worker_defer\nerr=cancelled\nearly=boom\nworker_defer\n",
            "{label}: unexpected stdout {stdout:?}"
        );
    }

    let test_src = r#"package cancel_test
use std/testing

func spin_until_cancel(tok CancelToken) Result[i64, str] {
    for {
        if tok.is_cancelled() {
            return Err("stopped")
        }
    }
    return Ok(0)
}

func TestCancelViaScope(inout t testing.T) {
    @scope(tok) {
        h := spawn spin_until_cancel(tok)
        tok.cancel()
        match h.join() {
            Ok(_) { t.Fail("expected cancellation") }
            Err(e) { t.eq(e, "stopped") }
        }
    }
}
"#;
    let _ = write_file(&dir.0, "cancel_test.vex", test_src);
    let test_out = run_cmd(
        Command::new(vex_bin())
            .args(["test", "--format=json", "cancel_test.vex"])
            .current_dir(&dir.0),
        "vex test cancel",
    );
    assert!(
        test_out.status.success(),
        "vex test failed: {}",
        String::from_utf8_lossy(&test_out.stderr)
    );
    let json = String::from_utf8_lossy(&test_out.stdout);
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(json.contains("\"tests_ran\":1"), "{json}");
}

#[test]
fn bounded_channel_stress_close_and_live_transfer_across_backends() {
    let dir = TempDir::new("chan_stress");
    let src = r#"package main
use std/collections
use std/io

func producer(ch Channel[i64], start i64, count i64) i64 {
    var i i64 = 0
    for i < count {
        val := start + i
        match ch.send(move val) {
            Ok { }
            Err(_) { return -1 }
        }
        i += 1
    }
    return count
}

func consumer(ch Channel[i64]) i64 {
    var sum i64 = 0
    for {
        match ch.recv() {
            Ok(v) { sum += v }
            Err(_) { return sum }
        }
    }
    return sum
}

func send_vec(ch Channel[Vec[i64]], a i64, b i64) i64 {
    var v Vec[i64] = vec_new(4)
    v.push(a)
    v.push(b)
    match ch.send(move v) {
        Ok { return 1 }
        Err(_) { return 0 }
    }
}

func recv_vec_sum(ch Channel[Vec[i64]]) i64 {
    match ch.recv() {
        Ok(v) {
            var acc i64 = 0
            match v.get(0) { Ok(x) { acc += x } Err(_) {} }
            match v.get(1) { Ok(x) { acc += x } Err(_) {} }
            return acc
        }
        Err(_) { return -1 }
    }
}

func main() i32 {
    var ch Channel[i64] = chan_new(4)
    var total i64 = 0
    @scope {
        c1 := spawn consumer(ch)
        c2 := spawn consumer(ch)
        @scope {
            p1 := spawn producer(ch, 1, 200)
            p2 := spawn producer(ch, 201, 200)
            _ = p1.join()
            _ = p2.join()
        }
        ch.close()
        ch.close()
        total = c1.join() + c2.join()
    }
    io.println("sum=", total)

    // Transfer Vec[i64] across thread via Channel, then drop an unreceived Vec[i64]
    // and drop a Vec[i64] when sending on a closed channel.
    var vch Channel[Vec[i64]] = chan_new(2)
    @scope {
        sv := spawn send_vec(vch, 17, 25)
        rv := spawn recv_vec_sum(vch)
        _ = sv.join()
        io.println("vec=", rv.join())
    }
    var leftover Vec[i64] = vec_new(2)
    leftover.push(9)
    _ = vch.send(move leftover)
    vch.close()
    var rejected Vec[i64] = vec_new(2)
    rejected.push(5)
    match vch.send(move rejected) {
        Ok { io.println("closed_send=ok") }
        Err(e) { io.println("closed_send=", e) }
    }
    return 0
}
"#;
    let file = "chan_stress.vex";
    let _ = write_file(&dir.0, file, src);
    let (jit, dev_aot, rel_aot) = run_all_modes(&dir.0, file, "chan_stress");
    let expected_sum = (400_i64 * 401_i64) / 2;
    let expected = format!("sum={expected_sum}\nvec=42\nclosed_send=channel closed\n");
    for (label, out) in [("jit", &jit), ("dev_aot", &dev_aot), ("rel_aot", &rel_aot)] {
        assert_eq!(out.status.code(), Some(0), "{label}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "{label}: unexpected stdout"
        );
    }

    // Fail-closed: `chan_new(0)` must panic with E0910 across JIT and AOT.
    let zero_src = "package main\nfunc main() i32 {\n    var ch Channel[i64] = chan_new(0)\n    _ = ch\n    return 0\n}\n";
    let _ = write_file(&dir.0, "chan_zero.vex", zero_src);
    let (z_jit, z_dev, z_rel) = run_all_modes(&dir.0, "chan_zero.vex", "chan_zero");
    for (label, out) in [
        ("zero_jit", &z_jit),
        ("zero_dev", &z_dev),
        ("zero_rel", &z_rel),
    ] {
        assert_eq!(out.status.code(), Some(1), "{label}: {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("E0910"), "{label}: {err}");
    }
}

#[test]
fn blocked_channel_wakes_on_cancel_early_exit_and_child_panic_without_deadlock() {
    let dir = TempDir::new("chan_wake");

    // 1) Blocked send on full cap=1 channel wakes on sibling panic
    let full_panic_src = r#"package main
use std/io

func fill_and_block(ch Channel[i64]) {
    defer io.println("sender_done")
    a := 1
    _ = ch.send(move a)
    b := 2
    match ch.send(move b) {
        Ok { io.println("unexpected_ok") }
        Err(e) { io.println("sender_err=", e) }
    }
}

func boom(a i64, b i64) i64 {
    return a / b
}

func main() i32 {
    var ch Channel[i64] = chan_new(1)
    @scope {
        s := spawn fill_and_block(ch)
        p := spawn boom(10, 0)
        _ = p.join()
        s.join()
    }
    return 0
}
"#;
    let _ = write_file(&dir.0, "full_panic.vex", full_panic_src);
    let (fp_jit, fp_dev, fp_rel) = run_all_modes(&dir.0, "full_panic.vex", "full_panic");
    for (label, out) in [
        ("fp_jit", &fp_jit),
        ("fp_dev", &fp_dev),
        ("fp_rel", &fp_rel),
    ] {
        assert_eq!(out.status.code(), Some(1), "{label}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("division by zero"), "{label}: {stderr}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("sender_err=cancelled") && stdout.contains("sender_done"),
            "{label}: {stdout:?}"
        );
    }

    // 2) Blocked recv on empty channel wakes on early return from enclosing @scope
    let empty_early_src = r#"package main
use std/io

func wait_recv(ch Channel[i64]) {
    defer io.println("recv_done")
    match ch.recv() {
        Ok(_) { io.println("unexpected_ok") }
        Err(e) { io.println("recv_err=", e) }
    }
}

func run_early() i32 {
    var ch Channel[i64] = chan_new(1)
    @scope(tok) {
        r := spawn wait_recv(ch)
        _ = r
        return 7
    }
    return 0
}

func main() i32 {
    io.println("code=", run_early())
    return 0
}
"#;
    let _ = write_file(&dir.0, "empty_early.vex", empty_early_src);
    let (ee_jit, ee_dev, ee_rel) = run_all_modes(&dir.0, "empty_early.vex", "empty_early");
    for (label, out) in [
        ("ee_jit", &ee_jit),
        ("ee_dev", &ee_dev),
        ("ee_rel", &ee_rel),
    ] {
        assert_eq!(out.status.code(), Some(0), "{label}: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            stdout, "recv_err=cancelled\nrecv_done\ncode=7\n",
            "{label}: {stdout:?}"
        );
    }

    // 3) Nested @scope: outer tok.cancel() wakes child blocked inside inner @scope
    let nested_cancel_src = r#"package main
use std/io

func inner_wait(ch Channel[i64]) {
    @scope {
        match ch.recv() {
            Ok(_) { io.println("bad") }
            Err(e) { io.println("nested=", e) }
        }
    }
}

func main() i32 {
    var ch Channel[i64] = chan_new(1)
    @scope(outer) {
        t := spawn inner_wait(ch)
        outer.cancel()
        t.join()
    }
    return 0
}
"#;
    let _ = write_file(&dir.0, "nested_cancel.vex", nested_cancel_src);
    let (nc_jit, nc_dev, nc_rel) = run_all_modes(&dir.0, "nested_cancel.vex", "nested_cancel");
    for (label, out) in [
        ("nc_jit", &nc_jit),
        ("nc_dev", &nc_dev),
        ("nc_rel", &nc_rel),
    ] {
        assert_eq!(out.status.code(), Some(0), "{label}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "nested=cancelled\n",
            "{label}"
        );
    }
}

#[test]
fn inh002_zero_on_free_sentinel_never_leaks_across_channel_and_trace() {
    let dir = TempDir::new("inh002_m2");
    let sentinel = "VEX_M2_SENTINEL_SECRET_7731";

    let trace_src = format!(
        r#"package secret_m2_test
use std/testing

func send_secret(ch Channel[str], s str) Result[void, str] {{
    ch.send(move s)?
    return Ok()
}}

func recv_secret_len(ch Channel[str]) usize {{
    match ch.recv() {{
        Ok(s) {{ return s.len }}
        Err(_) {{ return 0 }}
    }}
}}

func TestSecretChannelNoLeak(inout t testing.T) {{
    @arena(4KB, zero_on_free) {{
        var ch Channel[str] = chan_new(2)
        secret := arena_str("{sentinel}")
        var got usize = 0
        @scope {{
            p := spawn send_secret(ch, secret)
            c := spawn recv_secret_len(ch)
            _ = p.join()
            got = c.join()
        }}
        t.eq(got, usize(27))
    }}
}}
"#
    );
    let _ = write_file(&dir.0, "secret_m2_test.vex", &trace_src);
    let trace_out = run_cmd(
        Command::new(vex_bin())
            .args([
                "test",
                "--trace",
                "--trace-arena",
                "--format=json",
                "secret_m2_test.vex",
            ])
            .current_dir(&dir.0),
        "vex test trace secret",
    );
    assert!(
        trace_out.status.success(),
        "vex test --trace failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&trace_out.stdout),
        String::from_utf8_lossy(&trace_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&trace_out.stdout);
    let stderr = String::from_utf8_lossy(&trace_out.stderr);
    assert!(stdout.contains("\"ok\":true"), "{stdout}");
    assert!(stdout.contains("\"tests_ran\":1"), "{stdout}");
    assert!(!stdout.contains(sentinel), "sentinel leaked in stdout");
    assert!(!stderr.contains(sentinel), "sentinel leaked in stderr");

    // Smoke: `--release --debug` and `--target x86_64-linux-musl`
    let smoke_src = r#"package main
use std/io
func send_one(ch Channel[i64], v i64) {
    val := v
    _ = ch.send(move val)
}
func main() i32 {
    var ch Channel[i64] = chan_new(2)
    @scope(tok) {
        t := spawn send_one(ch, 99)
        t.join()
        match ch.recv() {
            Ok(v) { io.println(v) }
            Err(_) { return 1 }
        }
        _ = tok.is_cancelled()
    }
    return 0
}
"#;
    let _ = write_file(&dir.0, "smoke.vex", smoke_src);
    let dbg_build = run_cmd(
        Command::new(vex_bin())
            .args([
                "build",
                "--release",
                "--debug",
                "smoke.vex",
                "-o",
                "smoke_dbg",
            ])
            .current_dir(&dir.0),
        "release debug build",
    );
    assert!(
        dbg_build.status.success(),
        "release --debug failed: {}",
        String::from_utf8_lossy(&dbg_build.stderr)
    );
    let dbg_run = run_cmd(
        Command::new("./smoke_dbg").current_dir(&dir.0),
        "run smoke_dbg",
    );
    assert_eq!(dbg_run.status.code(), Some(0), "{dbg_run:?}");
    assert_eq!(String::from_utf8_lossy(&dbg_run.stdout), "99\n");

    let musl_build = run_cmd(
        Command::new(vex_bin())
            .args([
                "build",
                "--release",
                "--target",
                "x86_64-linux-musl",
                "smoke.vex",
                "-o",
                "smoke_musl",
            ])
            .current_dir(&dir.0),
        "musl cross build",
    );
    assert!(
        musl_build.status.success(),
        "musl build failed: {}",
        String::from_utf8_lossy(&musl_build.stderr)
    );
    let musl_run = run_cmd(
        Command::new("./smoke_musl").current_dir(&dir.0),
        "run smoke_musl",
    );
    assert_eq!(musl_run.status.code(), Some(0), "{musl_run:?}");
    assert_eq!(String::from_utf8_lossy(&musl_run.stdout), "99\n");
}
