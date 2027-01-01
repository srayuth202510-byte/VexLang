#![forbid(unsafe_code)]
//! Release LLVM Backend (`vex build --release`, `--debug`, `--target`)
//!
//! สร้าง LLVM IR แบบข้อความที่ใช้ opaque pointers (`ptr`, รองรับ LLVM 15–23)
//! แล้วคอมไพล์ด้วย `clang` และ link กับ runtime ภาษา Zig (`libvexrt.a`) ตัวเดียวกับ Cranelift (`D-001`, `D-039`, `D-040`)
//! ปราศจาก `unsafe` และไม่เพิ่ม crate ภายนอก (`D-012`, `D-014`)

mod dwarf;
mod lower;
mod target;

pub use target::{TargetSpec, parse_target, supported_targets_list};

use std::path::{Path, PathBuf};
use std::process::Command;
use vex_backend_cranelift::{RUNTIME_ZIG_SOURCE, RUNTIME_ZIG_VERSION};
use vex_diag::{Diagnostic, Lang, Severity};
use vex_ir::{IrModule, Verified};
use vex_sema::BuildProfile;

/// ตัวเลือกการสร้าง native binary ด้วย LLVM backend (`--release`, `--debug`, `--target`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlvmBuildOptions {
    pub lang: Lang,
    pub debug_info: bool,
    pub target: Option<TargetSpec>,
}

impl LlvmBuildOptions {
    /// สร้างตัวเลือกเริ่มต้น (native target, ไม่เปิด DWARF เต็มรูปแบบ)
    #[must_use]
    pub const fn new(lang: Lang) -> Self {
        Self {
            lang,
            debug_info: false,
            target: None,
        }
    }
}

/// `main` ของโปรแกรม; อยู่ในไลบรารีไม่ได้เพราะตัว `vex` ลิงก์ไลบรารีเดียวกันและมี `main` ของตัวเอง
const C_RUNTIME_SHIM: &str = r#"#include <stdint.h>
extern int32_t __vex_entry(void);
extern int __vex_rt_main(int argc, char **argv, uint8_t build_thai, int32_t (*entry)(void));
int main(int argc, char **argv) {
    return __vex_rt_main(argc, argv, VEX_DEFAULT_LANG_TH, __vex_entry);
}
"#;

/// RAII guard สำหรับลบโฟลเดอร์ชั่วคราวหลังคอมไพล์/link เสร็จ (หรือล้มเหลว)
struct TempDirGuard {
    path: PathBuf,
}

impl Drop for TempDirGuard {
    /// ลบทั้งโฟลเดอร์ชั่วคราวเมื่อ `TempDirGuard` ออกจากขอบเขต
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// แปลง `IrModule<Verified>` เป็น LLVM IR แบบข้อความ (`.ll`)
pub fn emit_llvm_ir(ir: &IrModule<Verified>) -> Result<String, Box<Diagnostic>> {
    emit_llvm_ir_with_options(ir, false, None)
}

/// แปลง `IrModule<Verified>` เป็น LLVM IR แบบข้อความ พร้อมตัวเลือก DWARF metadata และ target triple
pub fn emit_llvm_ir_with_options(
    ir: &IrModule<Verified>,
    debug_info: bool,
    target: Option<&TargetSpec>,
) -> Result<String, Box<Diagnostic>> {
    lower::emit_module_ir_with_options(ir, debug_info, target.map(|t| t.llvm_triple))
}

/// สร้าง diagnostic ข้อผิดพลาดของขั้นตอน LLVM compile/link (`E0402`)
fn linker_err(ir: &IrModule<Verified>, message_en: String, message_th: String) -> Box<Diagnostic> {
    Box::new(Diagnostic {
        code: "E0402",
        kind: "linker_failed",
        severity: Severity::Error,
        span: Some(ir.span().clone()),
        message_en,
        message_th,
        suggested_edits: Vec::new(),
    })
}

/// คอมไพล์ `IrModule<Verified>` ผ่าน LLVM (`clang`) และ link เป็น native executable ที่ `output_path`
///
/// ใช้ `VEX_CLANG` หากกำหนดไว้ มิฉะนั้นใช้ `clang` จาก `PATH` และ fail-closed ด้วย `E0402` เมื่อไม่พบหรือคอมไพล์ไม่ผ่าน
pub fn build_executable(
    ir: &IrModule<Verified>,
    output_path: &Path,
    lang: Lang,
) -> Result<(), Box<Diagnostic>> {
    let clang = std::env::var("VEX_CLANG").unwrap_or_else(|_| "clang".to_string());
    build_executable_with_clang(ir, output_path, lang, &clang)
}

/// คอมไพล์ `IrModule<Verified>` ด้วยตัวเลือกเต็ม (`--release`, `--debug`, `--target`)
pub fn build_executable_with_options(
    ir: &IrModule<Verified>,
    output_path: &Path,
    opts: &LlvmBuildOptions,
) -> Result<(), Box<Diagnostic>> {
    let clang = std::env::var("VEX_CLANG").unwrap_or_else(|_| "clang".to_string());
    build_executable_with_options_and_clang(ir, output_path, opts, &clang)
}

/// คอมไพล์ `rt/vexrt.zig` ด้วย Zig เวอร์ชันที่ตรึงไว้สำหรับ target ปลายทาง (`D-039`, `D-040`)
fn build_target_runtime(
    ir: &IrModule<Verified>,
    tmp_dir: &Path,
    spec: &TargetSpec,
    debug_info: bool,
) -> Result<(PathBuf, PathBuf, PathBuf, std::ffi::OsString), Box<Diagnostic>> {
    let zig = target::find_zig();
    let zig_shown = zig.to_string_lossy().into_owned();
    let ver_out = Command::new(&zig)
        .arg("version")
        .output()
        .map_err(|e| {
            linker_err(
                ir,
                format!("failed to invoke Zig `{zig_shown}` for cross-compilation: {e}; run `make setup-zig`"),
                format!("เรียก Zig `{zig_shown}` สำหรับ cross-compile ไม่สำเร็จ: {e} กรุณารัน `make setup-zig`"),
            )
        })?;
    if !ver_out.status.success() {
        let stderr = String::from_utf8_lossy(&ver_out.stderr);
        return Err(linker_err(
            ir,
            format!("Zig `{zig_shown}` version check failed: {}", stderr.trim()),
            format!("ตรวจเวอร์ชัน Zig `{zig_shown}` ไม่สำเร็จ: {}", stderr.trim()),
        ));
    }
    let found_ver = String::from_utf8_lossy(&ver_out.stdout).trim().to_string();
    if found_ver != RUNTIME_ZIG_VERSION {
        return Err(linker_err(
            ir,
            format!(
                "Zig `{zig_shown}` is version `{found_ver}`, expected `{RUNTIME_ZIG_VERSION}`; run `make setup-zig`"
            ),
            format!(
                "Zig `{zig_shown}` เป็นเวอร์ชัน `{found_ver}` ต้องใช้ `{RUNTIME_ZIG_VERSION}` กรุณารัน `make setup-zig`"
            ),
        ));
    }

    let cache_root = target::zig_cross_cache_dir(tmp_dir);
    let local_cache = cache_root.join("local");
    let global_cache = cache_root.join("global");
    std::fs::create_dir_all(&local_cache)
        .and_then(|()| std::fs::create_dir_all(&global_cache))
        .map_err(|e| {
            linker_err(
                ir,
                format!("failed to create Zig cache directory: {e}"),
                format!("สร้างโฟลเดอร์ cache ของ Zig ไม่สำเร็จ: {e}"),
            )
        })?;

    let zig_src = tmp_dir.join("vexrt.zig");
    std::fs::write(&zig_src, RUNTIME_ZIG_SOURCE.as_bytes()).map_err(|e| {
        linker_err(
            ir,
            format!("failed to write Zig runtime source: {e}"),
            format!("เขียนซอร์ส runtime ภาษา Zig ชั่วคราวไม่สำเร็จ: {e}"),
        )
    })?;

    let mut cmd = Command::new(&zig);
    cmd.current_dir(tmp_dir)
        .args(["build-lib", "-O", "ReleaseSafe", "-fPIC"]);
    if !debug_info {
        cmd.arg("-fstrip");
    }
    cmd.arg("-fno-stack-check")
        .args(["-mcpu", "baseline", "-target", spec.zig_target])
        .args(["--name", "vexrt", "--cache-dir"])
        .arg(&local_cache)
        .arg("--global-cache-dir")
        .arg(&global_cache)
        .arg(&zig_src);

    let out = cmd.output().map_err(|e| {
        linker_err(
            ir,
            format!("failed to invoke Zig `{zig_shown}` build-lib: {e}"),
            format!("เรียก `zig build-lib` จาก `{zig_shown}` ไม่สำเร็จ: {e}"),
        )
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(linker_err(
            ir,
            format!(
                "Zig runtime cross-build for `{}` failed: {}",
                spec.zig_target,
                stderr.trim()
            ),
            format!(
                "คอมไพล์ Zig runtime สำหรับ `{}` ไม่สำเร็จ: {}",
                spec.zig_target,
                stderr.trim()
            ),
        ));
    }

    Ok((tmp_dir.join("libvexrt.a"), local_cache, global_cache, zig))
}

/// คอมไพล์และ link ด้วยไบนารี `clang` ที่ระบุ (คงลายเซ็นเดิมสำหรับ `build_executable` และ `vac-check` `L2a`)
fn build_executable_with_clang(
    ir: &IrModule<Verified>,
    output_path: &Path,
    lang: Lang,
    clang: &str,
) -> Result<(), Box<Diagnostic>> {
    build_executable_with_options_and_clang(ir, output_path, &LlvmBuildOptions::new(lang), clang)
}

/// คอมไพล์และ link ด้วยไบนารี `clang` และตัวเลือกเต็ม (`--release`, `--debug`, `--target`) แบบ fail-closed (`E0402`)
fn build_executable_with_options_and_clang(
    ir: &IrModule<Verified>,
    output_path: &Path,
    opts: &LlvmBuildOptions,
    clang: &str,
) -> Result<(), Box<Diagnostic>> {
    let ir_text = emit_llvm_ir_with_options(ir, opts.debug_info, opts.target.as_ref())?;

    let tmp_dir = std::env::temp_dir().join(format!(
        "vex_llvm_build_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| {
        linker_err(
            ir,
            format!("failed to create temporary build directory: {e}"),
            format!("สร้างโฟลเดอร์ชั่วคราวสำหรับ link ไม่สำเร็จ: {e}"),
        )
    })?;
    let _guard = TempDirGuard {
        path: tmp_dir.clone(),
    };

    let ll_path = tmp_dir.join("module.ll");
    let obj_path = tmp_dir.join("module.o");
    let rt_path = tmp_dir.join("vex_rt.c");

    std::fs::write(&ll_path, ir_text.as_bytes()).map_err(|e| {
        linker_err(
            ir,
            format!("failed to write LLVM IR file: {e}"),
            format!("เขียนไฟล์ LLVM IR ชั่วคราวไม่สำเร็จ: {e}"),
        )
    })?;
    std::fs::write(&rt_path, C_RUNTIME_SHIM).map_err(|e| {
        linker_err(
            ir,
            format!("failed to write runtime shim: {e}"),
            format!("เขียนไฟล์ runtime shim ไม่สำเร็จ: {e}"),
        )
    })?;

    let opt_flag = match ir.profile() {
        BuildProfile::Dev => "-O0",
        BuildProfile::Release => "-O3",
    };

    let mut compile_cmd = Command::new(clang);
    if let Some(ref spec) = opts.target {
        compile_cmd
            .arg(format!("--target={}", spec.llvm_triple))
            .arg("-fPIC");
    } else {
        compile_cmd.arg("-fPIE");
    }
    let is_x86_64 = opts
        .target
        .as_ref()
        .map_or(cfg!(target_arch = "x86_64"), |spec| {
            spec.llvm_triple.starts_with("x86_64")
        });
    if is_x86_64 {
        // รุ่นแรกสุดไม่มีคำสั่งปัดเศษ LLVM จะเรียก `floor` ของ libm ซึ่งเราไม่ได้ link (`D-055`)
        compile_cmd.arg("-march=x86-64-v2");
    }
    compile_cmd
        .arg(opt_flag)
        .arg("-c")
        .arg("-Wno-override-module")
        .arg(&ll_path)
        .arg("-o")
        .arg(&obj_path);

    let compile_out = compile_cmd.output().map_err(|e| {
        linker_err(
            ir,
            format!("failed to invoke LLVM compiler `{clang}`: {e}"),
            format!("เรียกคอมไพเลอร์ LLVM `{clang}` ไม่สำเร็จ: {e}"),
        )
    })?;

    if !compile_out.status.success() {
        let stderr = String::from_utf8_lossy(&compile_out.stderr);
        return Err(linker_err(
            ir,
            format!("LLVM compiler `{clang}` failed: {}", stderr.trim()),
            format!("คอมไพเลอร์ LLVM `{clang}` ทำงานล้มเหลว: {}", stderr.trim()),
        ));
    }

    let default_th = if opts.lang == Lang::Th { "1" } else { "0" };
    let link_out = if let Some(ref spec) = opts.target {
        let (lib_path, local_cache, global_cache, zig) =
            build_target_runtime(ir, &tmp_dir, spec, opts.debug_info)?;
        let mut link_cmd = Command::new(&zig);
        link_cmd
            .args(["cc", "-target", spec.zig_target, "-std=c99"])
            .env("ZIG_LOCAL_CACHE_DIR", &local_cache)
            .env("ZIG_GLOBAL_CACHE_DIR", &global_cache);
        if opts.debug_info {
            link_cmd.arg("-g");
        }
        link_cmd
            .arg(format!("-DVEX_DEFAULT_LANG_TH={default_th}"))
            .arg(&obj_path)
            .arg(&rt_path)
            .arg(&lib_path)
            .arg("-o")
            .arg(output_path);
        link_cmd.output().map_err(|e| {
            linker_err(
                ir,
                format!("failed to invoke Zig cross-linker: {e}"),
                format!("เรียก Zig cross-linker ไม่สำเร็จ: {e}"),
            )
        })?
    } else {
        let lib_path = tmp_dir.join("libvexrt.a");
        std::fs::write(&lib_path, vex_backend_cranelift::runtime_static_lib()).map_err(|e| {
            linker_err(
                ir,
                format!("failed to write runtime library: {e}"),
                format!("เขียนไลบรารี runtime ชั่วคราวไม่สำเร็จ: {e}"),
            )
        })?;
        let mut link_cmd = Command::new(clang);
        link_cmd.arg("-std=c99");
        if opts.debug_info {
            link_cmd.arg("-g");
        }
        link_cmd
            .arg(format!("-DVEX_DEFAULT_LANG_TH={default_th}"))
            .arg(&obj_path)
            .arg(&rt_path)
            .arg(&lib_path)
            .arg("-o")
            .arg(output_path);
        link_cmd.output().map_err(|e| {
            linker_err(
                ir,
                format!("failed to invoke linker `{clang}`: {e}"),
                format!("เรียก linker `{clang}` ไม่สำเร็จ: {e}"),
            )
        })?
    };

    if !link_out.status.success() {
        let stderr = String::from_utf8_lossy(&link_out.stderr);
        return Err(linker_err(
            ir,
            format!("linker failed: {}", stderr.trim()),
            format!("linker ทำงานล้มเหลว: {}", stderr.trim()),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vex_ir::{if_convert, inline_small_functions, lower as lower_ir, rotate_loops};
    use vex_lexer::tokenize;
    use vex_parser::parse;
    use vex_sema::{CheckOptions, check_with_options};

    fn compile_release_ir(file: &str, src: &str) -> IrModule<Verified> {
        let tokens = tokenize(file, src).unwrap();
        let ast = parse(file, &tokens).unwrap();
        let typed = check_with_options(ast, CheckOptions::release()).unwrap();
        let ir = lower_ir(typed).unwrap();
        inline_small_functions(ir)
            .and_then(if_convert)
            .and_then(rotate_loops)
            .unwrap()
    }

    fn temp_dir(tag: &str) -> TempDirGuard {
        let path = std::env::temp_dir().join(format!(
            "vex_llvm_unit_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&path).unwrap();
        TempDirGuard { path }
    }

    /// `BUG-065`: การ panic ใน task คืนหน่วยความจำและปลุก thread อื่น จึงห้ามสัญญากับ LLVM ว่าไม่ทำ
    #[test]
    fn panic_is_not_declared_free_of_frees_or_syncs() {
        let src = "package main\nfunc main() i32 {\nvar a i64 = 3\nreturn i32(a / (a - 3))\n}\n";
        let ir = compile_release_ir("panic.vex", src);
        let text = emit_llvm_ir(&ir).unwrap();
        assert!(text.contains("attributes #0 = { cold noreturn }"), "{text}");
        assert!(
            !text.contains("nofree") && !text.contains("nosync"),
            "{text}"
        );
    }

    #[test]
    fn emits_ir_and_executes_core_features_via_clang() {
        let src = r#"package main
use std/io
use std/collections
use std/text
extern "C" {
    func snprintf(buf *mut u8, size usize, fmt *const u8, ...) i32
}
type Pair struct {
    a i64
    b i64
}
type Shape enum {
    Circle(f64)
    Rect(i64, i64)
}
func make_pair(x i64, y i64) Pair {
    return Pair { a: x, b: y }
}
func shape_score(s Shape) i64 {
    match s {
        Circle(r) { return i64(r * 2.0) }
        Rect(w, h) { return w * h }
    }
}
func fallible(x i64) Result[i64, str] {
    if x < 0 {
        return Err("neg")
    }
    return Ok(x + 10)
}
func caller(x i64) Result[i64, str] {
    v := fallible(x)?
    return Ok(v * 2)
}
func main() i32 {
    p := make_pair(3, 7)
    io.println(p.a + p.b)
    io.println(shape_score(Shape.Circle(3.5)))
    io.println(shape_score(Shape.Rect(4, 5)))
    match caller(5) {
        Ok(v) { io.println(v) }
        Err(e) { io.println(e) }
    }
    match caller(-1) {
        Ok(v) { io.println(v) }
        Err(e) { io.println(e) }
    }
    @arena(4KB) {
        var buf []i64 = arena_alloc(4)
        buf[0] = 11
        buf[1] = 22
        buf[2] = buf[0] + buf[1]
        buf[3] = buf[2] >> 1
        io.println(buf[3])
        var v Vec[i64] = vec_new(4)
        v.push(9)
        v.push(14)
        match v.get(1) {
            Ok(x) { io.println(x) }
            Err(e) { io.println(e) }
        }
        var m Map[str, i64] = map_new(8)
        m.insert("กข", 42)
        match m.get("กข") {
            Ok(x) { io.println(x) }
            Err(e) { io.println(e) }
        }
        var sm SlotMap[i64] = slotmap_new(4)
        h := sm.Insert(99)
        match sm.Get(h) {
            Ok(x) { io.println(x) }
            Err(e) { io.println(e) }
        }
        _ = sm.Remove(h)
        match sm.Get(h) {
            Ok(x) { io.println(x) }
            Err(e) { io.println(e) }
        }
        s := arena_str("สวัสดี", "-", 2026)
        io.println(s)
        io.println(text.utf8_codepoint_count("กขค"))
        var cbuf []u8 = arena_alloc(32)
        unsafe {
            _ = snprintf((*mut u8)(cbuf.ptr), 32, "n=%d:%.1f".ptr, i32(7), f32(2.5))
        }
        match text.from_utf8(cbuf, 0, 7) {
            Ok(cs) { io.println(cs) }
            Err(e) { io.println(e) }
        }
    }
    return 0
}
"#;
        let ir = compile_release_ir("core.vex", src);
        let ll = emit_llvm_ir(&ir).unwrap();
        assert!(ll.contains("define dso_local i32 @__vex_entry()"));
        assert!(ll.contains("declare void @__vex_panic("));

        let dir = temp_dir("core");
        let exe = dir.path.join("core");
        build_executable(&ir, &exe, Lang::En).unwrap();

        let out = Command::new(&exe).output().unwrap();
        assert!(
            out.status.success(),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            stdout,
            "10\n7\n20\n30\nneg\n16\n14\n42\n99\nstale handle\nสวัสดี-2026\n3\nn=7:2.5\n"
        );
    }

    #[test]
    fn release_llvm_keeps_oob_and_div_zero_panics_with_span() {
        let oob_src = r#"package main
use std/io
func main() i32 {
    @arena(1KB) {
        var xs []i64 = arena_alloc(2)
        var i usize = 2
        io.println(xs[i])
    }
    return 0
}
"#;
        let oob_ir = compile_release_ir("oob.vex", oob_src);
        let dir = temp_dir("panics");
        let oob_exe = dir.path.join("oob");
        build_executable(&oob_ir, &oob_exe, Lang::En).unwrap();
        let oob_out = Command::new(&oob_exe).output().unwrap();
        assert_eq!(oob_out.status.code(), Some(1));
        let oob_err = String::from_utf8_lossy(&oob_out.stderr);
        assert!(oob_err.contains("E0910"), "{oob_err}");
        assert!(oob_err.contains("oob.vex:7:"), "{oob_err}");

        let div_src = r#"package main
use std/io
func main() i32 {
    var a i64 = 10
    var b i64 = 0
    io.println(a / b)
    return 0
}
"#;
        let div_ir = compile_release_ir("div.vex", div_src);
        let div_exe = dir.path.join("div");
        build_executable(&div_ir, &div_exe, Lang::En).unwrap();
        let div_out = Command::new(&div_exe).output().unwrap();
        assert_eq!(div_out.status.code(), Some(1));
        let div_err = String::from_utf8_lossy(&div_out.stderr);
        assert!(div_err.contains("E0910"), "{div_err}");
        assert!(div_err.contains("div.vex:6:"), "{div_err}");
    }

    #[test]
    fn fails_closed_when_clang_binary_is_missing() {
        let src = "package main\nfunc main() i32 { return 0 }\n";
        let ir = compile_release_ir("ok.vex", src);
        let dir = temp_dir("missing_clang");
        let exe = dir.path.join("ok");
        let err =
            build_executable_with_clang(&ir, &exe, Lang::En, "/nonexistent/vex-clang-missing")
                .unwrap_err();
        assert_eq!(err.code, "E0402");
        assert_eq!(err.kind, "linker_failed");
        assert!(err.message_en.contains("vex-clang-missing"));
    }

    #[test]
    fn parse_target_accepts_supported_and_rejects_unknown() {
        for (input, llvm, zig, macos) in [
            (
                "x86_64-unknown-linux-gnu",
                "x86_64-unknown-linux-gnu",
                "x86_64-linux-gnu",
                false,
            ),
            (
                "x86_64-linux-gnu",
                "x86_64-unknown-linux-gnu",
                "x86_64-linux-gnu",
                false,
            ),
            (
                "x86_64-unknown-linux-musl",
                "x86_64-unknown-linux-musl",
                "x86_64-linux-musl",
                false,
            ),
            (
                "x86_64-linux-musl",
                "x86_64-unknown-linux-musl",
                "x86_64-linux-musl",
                false,
            ),
            (
                "aarch64-unknown-linux-gnu",
                "aarch64-unknown-linux-gnu",
                "aarch64-linux-gnu",
                false,
            ),
            (
                "aarch64-linux-gnu",
                "aarch64-unknown-linux-gnu",
                "aarch64-linux-gnu",
                false,
            ),
            (
                "aarch64-unknown-linux-musl",
                "aarch64-unknown-linux-musl",
                "aarch64-linux-musl",
                false,
            ),
            (
                "aarch64-linux-musl",
                "aarch64-unknown-linux-musl",
                "aarch64-linux-musl",
                false,
            ),
            (
                "x86_64-apple-darwin",
                "x86_64-apple-darwin",
                "x86_64-macos",
                true,
            ),
            ("x86_64-macos", "x86_64-apple-darwin", "x86_64-macos", true),
            (
                "aarch64-apple-darwin",
                "aarch64-apple-darwin",
                "aarch64-macos",
                true,
            ),
            (
                "aarch64-macos",
                "aarch64-apple-darwin",
                "aarch64-macos",
                true,
            ),
        ] {
            let spec = parse_target(input).unwrap();
            assert_eq!(spec.llvm_triple, llvm);
            assert_eq!(spec.zig_target, zig);
            assert_eq!(spec.is_macos, macos);
        }

        for bad in ["", "   ", "i686-linux-gnu", "wasm32-unknown-unknown"] {
            assert!(parse_target(bad).is_err(), "expected error for `{bad}`");
        }
    }

    #[test]
    fn release_debug_emits_full_dwarf_metadata_and_executes() {
        let src = r#"package main
use std/io
type Point struct {
    x i64
    y i64
}
func คำนวณ(p Point, scale i64) i64 {
    var total i64 = (p.x + p.y) * scale
    return total
}
func main() i32 {
    greeting := "สวัสดี"
    pt := Point { x: 4, y: 6 }
    ans := คำนวณ(pt, 3)
    io.println(greeting, " ", ans)
    return 0
}
"#;
        let ir = compile_release_ir("dwarf_test.vex", src);
        let ll = emit_llvm_ir_with_options(&ir, true, None).unwrap();
        assert!(ll.contains("!llvm.dbg.cu"), "{ll}");
        assert!(ll.contains("!DICompileUnit("), "{ll}");
        assert!(ll.contains("!DISubprogram("), "{ll}");
        assert!(ll.contains("!DILocalVariable("), "{ll}");
        assert!(ll.contains("!DICompositeType("), "{ll}");
        assert!(ll.contains("\"vex_str\""), "{ll}");
        assert!(ll.contains("!dbg !"), "{ll}");
        assert!(ll.contains("call void @llvm.dbg.declare("), "{ll}");

        let dir = temp_dir("dwarf");
        let exe = dir.path.join("dwarf_bin");
        let opts = LlvmBuildOptions {
            lang: Lang::En,
            debug_info: true,
            target: None,
        };
        build_executable_with_options(&ir, &exe, &opts).unwrap();

        let out = Command::new(&exe).output().unwrap();
        assert!(
            out.status.success(),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "สวัสดี 30\n");

        let bin = std::fs::read(&exe).unwrap();
        assert!(
            bin.windows(b".debug_info".len())
                .any(|w| w == b".debug_info"),
            "missing .debug_info section"
        );
        assert!(
            bin.windows(b".debug_line".len())
                .any(|w| w == b".debug_line"),
            "missing .debug_line section"
        );

        if let Ok(dump) = Command::new("llvm-dwarfdump")
            .args(["--debug-info", "--debug-line"])
            .arg(&exe)
            .output()
            && dump.status.success()
        {
            let text = String::from_utf8_lossy(&dump.stdout);
            assert!(text.contains("DW_TAG_subprogram"), "{text}");
            assert!(text.contains("dwarf_test.vex"), "{text}");
            assert!(text.contains("DW_TAG_variable"), "{text}");
            assert!(text.contains("คำนวณ"), "{text}");
            assert!(text.contains("total") || text.contains("ans"), "{text}");
        }
    }

    #[test]
    fn cross_compiles_linux_musl_and_aarch64_via_zig_runtime() {
        let src = r#"package main
use std/io
use std/collections
func main() i32 {
    @arena(4KB) {
        var m Map[str, i64] = map_new(8)
        m.insert("กข", 77)
        match m.get("กข") {
            Ok(v) { io.println("ok:", v) }
            Err(e) { io.println("err:", e) }
        }
    }
    return 0
}
"#;
        let ir = compile_release_ir("cross.vex", src);
        let dir = temp_dir("cross");

        // 1) x86_64-linux-musl: สร้างและรันจริงบน Linux x86_64
        let musl_spec = parse_target("x86_64-linux-musl").unwrap();
        let musl_exe = dir.path.join("cross_musl");
        let musl_ll = emit_llvm_ir_with_options(&ir, false, Some(&musl_spec)).unwrap();
        assert!(musl_ll.contains("target triple = \"x86_64-unknown-linux-musl\""));
        build_executable_with_options(
            &ir,
            &musl_exe,
            &LlvmBuildOptions {
                lang: Lang::En,
                debug_info: false,
                target: Some(musl_spec),
            },
        )
        .unwrap();
        let out = Command::new(&musl_exe).output().unwrap();
        assert!(
            out.status.success(),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ok:77\n");

        // 2) aarch64-linux-musl: ตรวจ ELF64 little-endian EM_AARCH64 (183)
        let arm_spec = parse_target("aarch64-linux-musl").unwrap();
        let arm_exe = dir.path.join("cross_arm64");
        build_executable_with_options(
            &ir,
            &arm_exe,
            &LlvmBuildOptions {
                lang: Lang::En,
                debug_info: false,
                target: Some(arm_spec),
            },
        )
        .unwrap();
        let elf = std::fs::read(&arm_exe).unwrap();
        assert!(elf.len() >= 20, "ELF too short: {}", elf.len());
        assert_eq!(&elf[0..4], b"\x7fELF");
        assert_eq!(elf[4], 2, "expected ELF64");
        assert_eq!(elf[5], 1, "expected little-endian");
        let e_machine = u16::from_le_bytes([elf[18], elf[19]]);
        assert_eq!(e_machine, 183, "expected EM_AARCH64 (183), got {e_machine}");
    }
}
