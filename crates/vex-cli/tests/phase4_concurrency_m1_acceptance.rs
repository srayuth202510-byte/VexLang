//! Acceptance tests สำหรับ Phase 4 Structured Concurrency M1 (`docs/spec/05-concurrency.md`, `D-041`)
//!
//! ครอบคลุม `@scope`, `spawn`, `Task[T].join()`, disjoint `inout`, `Task[void]`,
//! unjoined `Task[Vec[T]]`, `move` container ข้าม thread (`Live` detach/reattach),
//! nested `@scope` + early `?`, `spawn` ในลูป, child panic parity และ `--release --debug`/`--target`

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "vex_phase4_conc_{tag}_{}_{}",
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

fn run_all_modes(tag: &str, code: &str, expected_stdout: &str) {
    let dir = TempDir::new(tag);
    let src = dir.path().join("app.vex");
    let dev_bin = dir.path().join("app_dev");
    let rel_bin = dir.path().join("app_rel");
    if let Err(e) = std::fs::write(&src, code) {
        panic!("write source: {e}");
    }
    let src_s = src.to_str().unwrap_or_else(|| panic!("non-utf8 src path"));
    let dev_s = dev_bin
        .to_str()
        .unwrap_or_else(|| panic!("non-utf8 dev path"));
    let rel_s = rel_bin
        .to_str()
        .unwrap_or_else(|| panic!("non-utf8 rel path"));

    // 1) vex run (Cranelift JIT)
    let jit = run_vex(&["run", src_s]);
    assert!(
        jit.status.success(),
        "{tag} JIT failed: stderr={}",
        String::from_utf8_lossy(&jit.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&jit.stdout),
        expected_stdout,
        "{tag} JIT stdout"
    );

    // 2) vex build (Cranelift AOT)
    let b_dev = run_vex(&["build", src_s, "-o", dev_s]);
    assert!(
        b_dev.status.success(),
        "{tag} dev build failed: stderr={}",
        String::from_utf8_lossy(&b_dev.stderr)
    );
    let r_dev = match Command::new(&dev_bin).output() {
        Ok(o) => o,
        Err(e) => panic!("{tag} run dev bin: {e}"),
    };
    assert!(
        r_dev.status.success(),
        "{tag} dev bin failed: stderr={}",
        String::from_utf8_lossy(&r_dev.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&r_dev.stdout),
        expected_stdout,
        "{tag} dev stdout"
    );

    // 3) vex build --release (LLVM -O3)
    let b_rel = run_vex(&["build", "--release", src_s, "-o", rel_s]);
    assert!(
        b_rel.status.success(),
        "{tag} release build failed: stderr={}",
        String::from_utf8_lossy(&b_rel.stderr)
    );
    let r_rel = match Command::new(&rel_bin).output() {
        Ok(o) => o,
        Err(e) => panic!("{tag} run rel bin: {e}"),
    };
    assert!(
        r_rel.status.success(),
        "{tag} rel bin failed: stderr={}",
        String::from_utf8_lossy(&r_rel.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&r_rel.stdout),
        expected_stdout,
        "{tag} rel stdout"
    );
}

#[test]
fn parallel_arena_read_and_disjoint_struct_inout_match_across_backends() {
    let code = r#"package main
use std/io
type Counters struct {
    x i64
    y i64
    z i64
}
func sum_chunk(xs []i64) i64 {
    var acc i64 = 0
    var i usize = 0
    for i < xs.len {
        acc += xs[i]
        i += 1
    }
    return acc
}
func add_n(inout v i64, n i64) void {
    v += n
}
func main() i32 {
    @arena(64KB) {
        var data []i64 = arena_alloc(1000)
        var i usize = 0
        for i < data.len {
            data[i] = i64(i + 1)
            i += 1
        }
        var c Counters = Counters { x: 1, y: 2, z: 3 }
        var left i64 = 0
        var right i64 = 0
        @scope {
            t1 := spawn sum_chunk(data[0:500])
            t2 := spawn sum_chunk(data[500:])
            t3 := spawn add_n(inout c.x, 10)
            t4 := spawn add_n(inout c.y, 20)
            c.z += 30
            left = t1.join()
            right = t2.join()
            t3.join()
            t4.join()
        }
        io.println(left + right, ",", c.x, ",", c.y, ",", c.z)
    }
    return 0
}
"#;
    run_all_modes("parallel_arena", code, "500500,11,22,33\n");
}

#[test]
fn move_containers_unjoined_task_vec_and_nested_scope_work_across_backends() {
    let code = r#"package main
use std/io
use std/collections
func make_vec(n i64) Vec[i64] {
    var v Vec[i64] = vec_new(4)
    v.push(n)
    v.push(n + 1)
    return v
}
func sum_vec(move v Vec[i64]) i64 {
    var s i64 = 0
    var i usize = 0
    for i < v.len() {
        match v.get(i) {
            Ok(x) { s += x }
            Err(_) { return -1 }
        }
        i += 1
    }
    return s
}
func read_map(move m Map[str, i64]) i64 {
    match m.get("ไทย") {
        Ok(x) { return x }
        Err(_) { return -1 }
    }
}
func read_slotmap(move sm SlotMap[i64], h Handle[i64]) i64 {
    match sm.Get(h) {
        Ok(x) { return x }
        Err(_) { return -1 }
    }
}
func nested_early(fail bool) Result[i64, str] {
    @scope {
        _ = spawn make_vec(100)
        @scope {
            t_in := spawn make_vec(5)
            if fail {
                return Err("boom")
            }
            v := t_in.join()
            return Ok(sum_vec(move v))
        }
    }
}
func main() i32 {
    var v Vec[i64] = vec_new(4)
    v.push(10)
    v.push(20)
    var m Map[str, i64] = map_new(8)
    m.insert("ไทย", 42)
    var sm SlotMap[i64] = slotmap_new(4)
    h := sm.Insert(99)
    @scope {
        tv := spawn sum_vec(move v)
        tm := spawn read_map(move m)
        ts := spawn read_slotmap(move sm, h)
        tr := spawn make_vec(7)
        rv := tr.join()
        io.println(tv.join(), ",", tm.join(), ",", ts.join(), ",", sum_vec(move rv))
    }
    // Unjoined Task[Vec[i64]] ต้องถูก drop_result_thunk คืนทุกครั้งโดยไม่ crash/double-free
    var k i64 = 0
    for k < 20 {
        match nested_early(k % 2 == 0) {
            Ok(x) {
                if x != 11 { return 1 }
            }
            Err(e) {
                if k % 2 != 0 { return 2 }
                _ = e
            }
        }
        k += 1
    }
    // Dynamic `spawn` ในลูปที่ส่ง `let` เท่านั้น
    base := 3
    @scope {
        var i i64 = 0
        for i < 4 {
            t := spawn make_vec(base)
            _ = t
            i += 1
        }
    }
    io.println("ok")
    return 0
}
"#;
    run_all_modes("containers_nested", code, "30,42,99,15\nok\n");
}

#[test]
fn child_panic_propagates_with_span_across_run_build_release_and_test() {
    let dir = TempDir::new("child_panic");
    let src = dir.path().join("child_panic.vex");
    let dev_bin = dir.path().join("cp_dev");
    let rel_bin = dir.path().join("cp_rel");
    let code = r#"package main
use std/io
func boom(n i64) i64 {
    var d i64 = 0
    return n / d
}
func sibling() i64 {
    @arena(1KB, zero_on_free) {
        s := arena_str("secret-sibling")
        return i64(s.len)
    }
}
func main() i32 {
    @scope {
        t1 := spawn sibling()
        t2 := spawn boom(10)
        io.println(t2.join() + t1.join())
    }
    return 0
}
"#;
    std::fs::write(&src, code).unwrap();
    let src_s = src.to_str().unwrap();
    let dev_s = dev_bin.to_str().unwrap();
    let rel_s = rel_bin.to_str().unwrap();

    // JIT
    let jit = run_vex(&["run", src_s]);
    assert_eq!(jit.status.code(), Some(1));
    let jit_err = String::from_utf8_lossy(&jit.stderr);
    assert!(jit_err.contains("E0910"), "jit stderr={jit_err}");
    assert!(
        jit_err.contains("child_panic.vex:5:"),
        "jit stderr={jit_err}"
    );
    assert!(
        !jit_err.contains("secret-sibling"),
        "INH-002 leak: {jit_err}"
    );

    // Cranelift AOT
    let b_dev = run_vex(&["build", src_s, "-o", dev_s]);
    assert!(
        b_dev.status.success(),
        "{}",
        String::from_utf8_lossy(&b_dev.stderr)
    );
    let r_dev = Command::new(&dev_bin).output().unwrap();
    assert_eq!(r_dev.status.code(), Some(1));
    let dev_err = String::from_utf8_lossy(&r_dev.stderr);
    assert!(dev_err.contains("E0910"), "dev stderr={dev_err}");
    assert!(
        dev_err.contains("child_panic.vex:5:"),
        "dev stderr={dev_err}"
    );

    // LLVM release AOT
    let b_rel = run_vex(&["build", "--release", src_s, "-o", rel_s]);
    assert!(
        b_rel.status.success(),
        "{}",
        String::from_utf8_lossy(&b_rel.stderr)
    );
    let r_rel = Command::new(&rel_bin).output().unwrap();
    assert_eq!(r_rel.status.code(), Some(1));
    let rel_err = String::from_utf8_lossy(&r_rel.stderr);
    assert!(rel_err.contains("E0910"), "rel stderr={rel_err}");
    assert!(
        rel_err.contains("child_panic.vex:5:"),
        "rel stderr={rel_err}"
    );

    // `vex test --format=json`
    let test_file = dir.path().join("child_panic_test.vex");
    let test_code = r#"package p_test
use std/testing
func boom(n i64) i64 {
    var d i64 = 0
    return n / d
}
func TestChildPanic(inout t testing.T) {
    @scope {
        tk := spawn boom(10)
        _ = tk.join()
    }
}
"#;
    std::fs::write(&test_file, test_code).unwrap();
    let tout = run_vex(&["test", test_file.to_str().unwrap(), "--format=json"]);
    assert_eq!(tout.status.code(), Some(1));
    let tjson = String::from_utf8_lossy(&tout.stdout);
    assert!(tjson.contains("\"ok\":false"), "{tjson}");
    assert!(tjson.contains("\"failed\":1"), "{tjson}");
    assert!(tjson.contains("E0910"), "{tjson}");
}

#[test]
fn concurrency_supports_release_debug_and_musl_cross_compile() {
    let dir = TempDir::new("rel_dbg_musl");
    let src = dir.path().join("conc.vex");
    let dbg_bin = dir.path().join("conc_dbg");
    let musl_bin = dir.path().join("conc_musl");
    let code = r#"package main
use std/io
func dbl(x i64) i64 { return x * 2 }
func main() i32 {
    @scope {
        t := spawn dbl(21)
        io.println(t.join())
    }
    return 0
}
"#;
    std::fs::write(&src, code).unwrap();
    let src_s = src.to_str().unwrap();

    let b_dbg = run_vex(&[
        "build",
        "--release",
        "--debug",
        src_s,
        "-o",
        dbg_bin.to_str().unwrap(),
    ]);
    assert!(
        b_dbg.status.success(),
        "{}",
        String::from_utf8_lossy(&b_dbg.stderr)
    );
    let r_dbg = Command::new(&dbg_bin).output().unwrap();
    assert!(r_dbg.status.success());
    assert_eq!(String::from_utf8_lossy(&r_dbg.stdout), "42\n");
    let elf = std::fs::read(&dbg_bin).unwrap();
    assert!(
        elf.windows(b".debug_info".len())
            .any(|w| w == b".debug_info")
    );

    let b_musl = run_vex(&[
        "build",
        "--release",
        "--target",
        "x86_64-linux-musl",
        src_s,
        "-o",
        musl_bin.to_str().unwrap(),
    ]);
    assert!(
        b_musl.status.success(),
        "{}",
        String::from_utf8_lossy(&b_musl.stderr)
    );
    let r_musl = Command::new(&musl_bin).output().unwrap();
    assert!(r_musl.status.success());
    assert_eq!(String::from_utf8_lossy(&r_musl.stdout), "42\n");
}

/// สแตกของ task เป็น 2 MB เสมอ ไม่ตาม `ulimit -s` ซึ่งเป็นค่าปริยายของ `pthread_create`
#[cfg(target_os = "linux")]
#[test]
fn task_stack_does_not_depend_on_the_system_default() {
    let dir = TempDir::new("stack");
    let src = dir.path().join("app.vex");
    let code = "package main
use std/io
func down(n i64) i64 {
    if n == 0 {
        return 0
    }
    return down(n - 1) + n % 3
}
func main() {
    @scope {
        t := spawn down(10000)
        io.println(t.join())
    }
}
";
    if let Err(e) = std::fs::write(&src, code) {
        panic!("write source: {e}");
    }
    let src = src.display().to_string();
    let bin = dir.path().join("app").display().to_string();
    for extra in [&[][..], &["--release"][..]] {
        let build = run_vex(&[&["build", &src, "-o", &bin], extra].concat());
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        // 256 KB ไม่พอสำหรับการเรียกซ้อนใน dev build
        let run = match Command::new("sh")
            .args(["-c", "ulimit -s 256 && exec \"$0\"", &bin])
            .output()
        {
            Ok(out) => out,
            Err(e) => panic!("run: {e}"),
        };
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "10000\n",
            "{extra:?}: {:?}",
            run.status
        );
    }
}
