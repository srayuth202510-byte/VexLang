#![forbid(unsafe_code)]
//! Release LLVM Backend (`vex build --release`)
//!
//! สร้าง LLVM IR แบบข้อความที่ใช้ opaque pointers (`ptr`, รองรับ LLVM 15–23)
//! แล้วคอมไพล์ด้วย `clang` และ link กับ runtime ภาษา Zig (`libvexrt.a`) ตัวเดียวกับ Cranelift (`D-001`, `D-039`)
//! ปราศจาก `unsafe` และไม่เพิ่ม crate ภายนอก (`D-012`, `D-014`)

mod lower;

use std::path::{Path, PathBuf};
use std::process::Command;
use vex_diag::{Diagnostic, Lang, Severity};
use vex_ir::{IrModule, Verified};
use vex_sema::BuildProfile;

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
    lower::emit_module_ir(ir)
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

/// คอมไพล์และ link ด้วยไบนารี `clang` ที่ระบุ (fail-closed ด้วย `E0402`)
fn build_executable_with_clang(
    ir: &IrModule<Verified>,
    output_path: &Path,
    lang: Lang,
    clang: &str,
) -> Result<(), Box<Diagnostic>> {
    let ir_text = emit_llvm_ir(ir)?;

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
    let lib_path = tmp_dir.join("libvexrt.a");

    std::fs::write(&ll_path, ir_text.as_bytes()).map_err(|e| {
        linker_err(
            ir,
            format!("failed to write LLVM IR file: {e}"),
            format!("เขียนไฟล์ LLVM IR ชั่วคราวไม่สำเร็จ: {e}"),
        )
    })?;
    std::fs::write(&lib_path, vex_backend_cranelift::runtime_static_lib())
        .and_then(|()| std::fs::write(&rt_path, C_RUNTIME_SHIM))
        .map_err(|e| {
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

    let compile_out = Command::new(clang)
        .arg(opt_flag)
        .arg("-fPIE")
        .arg("-c")
        .arg("-Wno-override-module")
        .arg(&ll_path)
        .arg("-o")
        .arg(&obj_path)
        .output()
        .map_err(|e| {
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

    let default_th = if lang == Lang::Th { "1" } else { "0" };
    let link_out = Command::new(clang)
        .arg("-std=c99")
        .arg(format!("-DVEX_DEFAULT_LANG_TH={default_th}"))
        .arg(&obj_path)
        .arg(&rt_path)
        .arg(&lib_path)
        .arg("-o")
        .arg(output_path)
        .output()
        .map_err(|e| {
            linker_err(
                ir,
                format!("failed to invoke linker `{clang}`: {e}"),
                format!("เรียก linker `{clang}` ไม่สำเร็จ: {e}"),
            )
        })?;

    if !link_out.status.success() {
        let stderr = String::from_utf8_lossy(&link_out.stderr);
        return Err(linker_err(
            ir,
            format!("linker `{clang}` failed: {}", stderr.trim()),
            format!("linker `{clang}` ทำงานล้มเหลว: {}", stderr.trim()),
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
}
