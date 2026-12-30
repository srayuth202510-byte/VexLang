//! ข้อมูลเป้าหมายการ cross-compile และตัวค้นหา Zig สำหรับ `vex build --release --target` (`D-039`, `D-040`)

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use vex_backend_cranelift::RUNTIME_ZIG_VERSION;

/// รายการ target ที่รองรับในรูปแบบข้อความสำหรับ diagnostic
const SUPPORTED_TARGETS: &str = "x86_64-unknown-linux-gnu, x86_64-unknown-linux-musl, aarch64-unknown-linux-gnu, aarch64-unknown-linux-musl, x86_64-apple-darwin, aarch64-apple-darwin";

/// ข้อมูล target สำหรับทั้ง `clang --target=...` และ `zig build-lib/cc -target ...`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSpec {
    pub llvm_triple: &'static str,
    pub zig_target: &'static str,
    pub is_macos: bool,
}

/// คืนรายการ target ที่รองรับสำหรับข้อความ error
#[must_use]
pub const fn supported_targets_list() -> &'static str {
    SUPPORTED_TARGETS
}

/// แปลงชื่อ target triple เป็น `TargetSpec` แบบ fail-closed (`P1`)
///
/// รองรับทั้งรูปแบบ LLVM (`x86_64-unknown-linux-musl`) และรูปแบบย่อของ Zig (`x86_64-linux-musl`)
pub fn parse_target(spec: &str) -> Result<TargetSpec, String> {
    let trimmed = spec.trim();
    match trimmed {
        "x86_64-unknown-linux-gnu" | "x86_64-linux-gnu" => Ok(TargetSpec {
            llvm_triple: "x86_64-unknown-linux-gnu",
            zig_target: "x86_64-linux-gnu",
            is_macos: false,
        }),
        "x86_64-unknown-linux-musl" | "x86_64-linux-musl" => Ok(TargetSpec {
            llvm_triple: "x86_64-unknown-linux-musl",
            zig_target: "x86_64-linux-musl",
            is_macos: false,
        }),
        "aarch64-unknown-linux-gnu" | "aarch64-linux-gnu" => Ok(TargetSpec {
            llvm_triple: "aarch64-unknown-linux-gnu",
            zig_target: "aarch64-linux-gnu",
            is_macos: false,
        }),
        "aarch64-unknown-linux-musl" | "aarch64-linux-musl" => Ok(TargetSpec {
            llvm_triple: "aarch64-unknown-linux-musl",
            zig_target: "aarch64-linux-musl",
            is_macos: false,
        }),
        "x86_64-apple-darwin" | "x86_64-macos" => Ok(TargetSpec {
            llvm_triple: "x86_64-apple-darwin",
            zig_target: "x86_64-macos",
            is_macos: true,
        }),
        "aarch64-apple-darwin" | "aarch64-macos" => Ok(TargetSpec {
            llvm_triple: "aarch64-apple-darwin",
            zig_target: "aarch64-macos",
            is_macos: true,
        }),
        _ => Err(format!(
            "unsupported target `{trimmed}`; supported targets: {SUPPORTED_TARGETS}"
        )),
    }
}

/// ค้นหา Zig ตามลำดับเดียวกับ `crates/vex-backend-cranelift/build.rs`
pub(crate) fn find_zig() -> OsString {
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

/// โฟลเดอร์ cache ถาวรสำหรับ cross-compile sysroot/runtime ของ Zig เพื่อไม่ต้องสร้าง musl/glibc ซ้ำทุกครั้ง
pub(crate) fn zig_cross_cache_dir(fallback: &Path) -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")));
    base.map_or_else(
        || fallback.join("zig-cache"),
        |dir| dir.join("vexlang/zig-cross-cache"),
    )
}
