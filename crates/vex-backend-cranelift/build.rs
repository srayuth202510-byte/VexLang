//! คอมไพล์ runtime ภาษา Zig เป็น static library ที่ JIT ลิงก์ตรงและ `vex build` ฝังไว้ใช้ (`D-039`)
//!
//! `build.rs` นี้ได้รับอนุมัติเป็นข้อยกเว้นของ `D-014` โดย `D-039`; รันเฉพาะ Zig เวอร์ชันที่ตรึงไว้และไม่ต่อเน็ต

use std::error::Error;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

const ZIG_VERSION: &str = "0.17.1";
const HINT: &str = "รัน `make setup-zig` หรือตั้งตัวแปร ZIG ให้ชี้ไปที่ Zig 0.17.1";

/// ลำดับ: `ZIG` → ที่ที่ `scripts/setup-zig.sh` ติดตั้ง → `PATH`
fn find_zig() -> OsString {
    if let Some(zig) = std::env::var_os("ZIG") {
        return zig;
    }
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")));
    cache
        .map(|dir| dir.join(format!("vexlang/zig-{ZIG_VERSION}/zig")))
        .filter(|zig| zig.is_file())
        .map_or_else(|| "zig".into(), PathBuf::into_os_string)
}

/// ชื่อ target แบบ Zig; ไม่เดาเมื่อไม่รู้จัก
fn zig_target() -> Result<String, Box<dyn Error>> {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let arch = var("CARGO_CFG_TARGET_ARCH");
    let os = var("CARGO_CFG_TARGET_OS");
    let env = var("CARGO_CFG_TARGET_ENV");
    match (arch.as_str(), os.as_str(), env.as_str()) {
        ("x86_64" | "aarch64", "linux", "gnu" | "musl") => Ok(format!("{arch}-linux-{env}")),
        ("x86_64" | "aarch64", "macos", _) => Ok(format!("{arch}-macos")),
        _ => Err(format!("runtime ภาษา Zig ยังไม่รองรับ {arch}-{os}-{env}").into()),
    }
}

fn main() {
    // คืน `Err` จาก `main` จะพิมพ์แบบ Debug ซึ่งแปลงสระไทยเป็นรหัส
    if let Err(e) = build() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn build() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=rt/vexrt.zig");
    println!("cargo:rerun-if-env-changed=ZIG");
    println!("cargo:rerun-if-env-changed=XDG_CACHE_HOME");

    let zig = find_zig();
    let shown = zig.to_string_lossy();
    let version = Command::new(&zig)
        .arg("version")
        .output()
        .map_err(|e| format!("เรียก Zig ที่ `{shown}` ไม่ได้: {e}; {HINT}"))?;
    let version = String::from_utf8_lossy(&version.stdout);
    if version.trim() != ZIG_VERSION {
        return Err(format!("Zig ที่ `{shown}` เป็นเวอร์ชัน `{}`; {HINT}", version.trim()).into());
    }

    let out = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("ไม่มี OUT_DIR")?);
    let status = Command::new(&zig)
        .current_dir(&out)
        .args(["build-lib", "-O", "ReleaseSafe", "-fPIC", "-fstrip"])
        // ไม่มี `__zig_probe_stack` เมื่อลิงก์เข้ากับ Rust หรือ `cc`
        .arg("-fno-stack-check")
        // ไม่ใช้คำสั่งเฉพาะของ CPU เครื่องที่ build เพราะไฟล์นี้ติดไปกับโปรแกรมของผู้ใช้
        .args(["-mcpu", "baseline", "-target", &zig_target()?])
        .args(["--name", "vexrt", "--cache-dir"])
        .arg(out.join("zig-cache"))
        .arg("--global-cache-dir")
        .arg(out.join("zig-global-cache"))
        .arg(std::env::current_dir()?.join("rt/vexrt.zig"))
        .status()?;
    if !status.success() {
        return Err(format!("คอมไพล์ rt/vexrt.zig ไม่สำเร็จ: {status}").into());
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=vexrt");
    Ok(())
}
