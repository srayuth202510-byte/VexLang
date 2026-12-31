//! รันเทสต์ที่อยู่ใน `rt/vexrt.zig` ซึ่งตรวจส่วนภายในของ runtime ที่โปรแกรม Vex มองไม่เห็น (`D-039`)

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use vex_backend_cranelift::RUNTIME_ZIG_VERSION;

/// ลำดับเดียวกับ `build.rs`: `ZIG` → ที่ที่ `scripts/setup-zig.sh` ติดตั้ง → `PATH`
fn find_zig() -> OsString {
    if let Some(zig) = std::env::var_os("ZIG") {
        return zig;
    }
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")));
    cache
        .map(|dir| dir.join(format!("vexlang/zig-{RUNTIME_ZIG_VERSION}/zig")))
        .filter(|zig| zig.is_file())
        .map_or_else(|| "zig".into(), PathBuf::into_os_string)
}

fn output(cmd: &mut Command) -> Output {
    match cmd.output() {
        Ok(out) => out,
        Err(e) => panic!("เรียก Zig ไม่ได้: {e}; รัน `make setup-zig`"),
    }
}

#[test]
fn runtime_zig_tests_pass() {
    let zig = find_zig();
    let version = output(Command::new(&zig).arg("version"));
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        RUNTIME_ZIG_VERSION
    );

    let cache = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let out = output(
        Command::new(&zig)
            .current_dir(cache)
            .args(["test", "-O", "ReleaseSafe", "-lc", "--cache-dir"])
            .arg(cache.join("zig-cache"))
            .arg("--global-cache-dir")
            .arg(cache.join("zig-global-cache"))
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("rt/vexrt.zig")),
    );
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{log}");
    // ต้องมีเทสต์รันจริง ไม่ใช่ผ่านเพราะไม่มีเทสต์
    assert!(
        log.contains("tests passed") && !log.contains("All 0 tests"),
        "{log}"
    );
}
