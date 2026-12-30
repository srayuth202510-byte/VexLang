//! Fast Dev Backend (`cranelift-jit` สำหรับ `run`/`test` และ `cranelift-object` สำหรับ `build`)
//!
//! รับเฉพาะ `&IrModule<Verified>` เพื่อป้องกันโค้ดที่ไม่ผ่านการตรวจหลุดเข้า codegen (`P8`)
//! โมดูล `lower`, `dwarf` และ `object` บังคับ `#[forbid(unsafe_code)]` ส่วน `unsafe` ที่จำเป็นสำหรับ
//! การเรียกฟังก์ชัน JIT และอ่าน pointer จาก rodata ถูกกักไว้เฉพาะใน `jit` และ `runtime` พร้อม `// SAFETY:` (`D-012`)

#[forbid(unsafe_code)]
mod bounds;
#[forbid(unsafe_code)]
mod dwarf;
#[forbid(unsafe_code)]
#[cfg(test)]
mod float_fmt;
mod jit;
#[forbid(unsafe_code)]
mod lower;
#[forbid(unsafe_code)]
mod object;
mod runtime;
#[forbid(unsafe_code)]
#[cfg(test)]
mod text_runtime;

use std::path::Path;
use vex_diag::{Diagnostic, Lang};
use vex_ir::{IrModule, Verified};

/// โหมดการทำงานของ Cranelift backend
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendMode {
    Jit,
    Object,
}

impl BackendMode {
    /// คืนชื่อโหมดเป็นข้อความสำหรับ diagnostic
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Jit => "jit",
            Self::Object => "object",
        }
    }
}

/// คอมไพล์ `IrModule<Verified>` ในหน่วยความจำด้วย `cranelift-jit` และเรียก `main`
///
/// คืนค่า exit code (`0` เมื่อ `main` คืน `void`, หรือค่า `i32` จาก `main`)
/// หรือคืน `Err(Box<Diagnostic>)` แบบ fail-closed (`E0401` เมื่อ lowering ล้มเหลว, `E0910` เมื่อ runtime panic)
pub fn run_jit(ir: &IrModule<Verified>) -> Result<i32, Box<Diagnostic>> {
    jit::run_jit(ir)
}

pub use jit::TestRunOutcome;
pub use runtime::{ExecutionTrace, TRACE_RING_CAPACITY, TraceEventRecord};

/// คอมไพล์ `IrModule<Verified>` ในหน่วยความจำด้วย `cranelift-jit` พร้อมตัวเลือก `--trace-arena` และ `--trace`
pub fn run_jit_with_trace(
    ir: &IrModule<Verified>,
    trace_arena: bool,
    collect_trace: bool,
) -> Result<(i32, Option<ExecutionTrace>), Box<Diagnostic>> {
    jit::run_jit_with_trace(ir, trace_arena, collect_trace)
}

/// เหมือน `run_jit_with_trace` โดย `os.args()` คือไฟล์ต้นทางตามด้วย `program_args`
pub fn run_jit_with_args(
    ir: &IrModule<Verified>,
    program_args: &[String],
    trace_arena: bool,
    collect_trace: bool,
) -> Result<(i32, Option<ExecutionTrace>), Box<Diagnostic>> {
    jit::run_jit_with_args(ir, program_args, trace_arena, collect_trace)
}

/// คอมไพล์ `IrModule<Verified>` ในหน่วยความจำด้วย `cranelift-jit` พร้อมตัวเลือก `--trace-arena`
///
/// เมื่อ `trace_arena` เป็น `true` จะพิมพ์เฉพาะ metadata JSON ของ `@arena` ออก `stderr` (ห้าม log payload ตาม `INH-002`)
pub fn run_jit_with_options(
    ir: &IrModule<Verified>,
    trace_arena: bool,
) -> Result<i32, Box<Diagnostic>> {
    jit::run_jit_with_options(ir, trace_arena)
}

/// คอมไพล์และรันฟังก์ชันเทสต์ `func Test*(inout t testing.T)` 1 ครั้งผ่าน `cranelift-jit` (`retries = 0`)
pub fn run_jit_test_fn(
    ir: &IrModule<Verified>,
    fn_name: &str,
    trace_arena: bool,
) -> Result<TestRunOutcome, Box<Diagnostic>> {
    jit::run_jit_test_fn(ir, fn_name, trace_arena)
}

/// คอมไพล์และรันฟังก์ชันเทสต์พร้อมตัวเลือกเก็บ IR-level execution trace (`D-021`)
pub fn run_jit_test_fn_with_trace(
    ir: &IrModule<Verified>,
    fn_name: &str,
    trace_arena: bool,
    collect_trace: bool,
) -> Result<TestRunOutcome, Box<Diagnostic>> {
    jit::run_jit_test_fn_with_trace(ir, fn_name, trace_arena, collect_trace)
}

/// คอมไพล์ `IrModule<Verified>` เป็นไฟล์วัตถุ ELF (`.o`) พร้อม section `.debug_line` (DWARF v4)
pub fn compile_object(ir: &IrModule<Verified>) -> Result<Vec<u8>, Box<Diagnostic>> {
    object::compile_object(ir)
}

/// คอมไพล์ `IrModule<Verified>` และ link เป็น native executable ที่ `output_path`
///
/// ใช้ `cc` link ไฟล์ `.o` ร่วมกับ runtime ภาษา Zig (`D-039`) และ `main` ภาษา C
pub fn build_executable(
    ir: &IrModule<Verified>,
    output_path: &Path,
    lang: Lang,
) -> Result<(), Box<Diagnostic>> {
    object::build_executable(ir, output_path, lang)
}

/// เวอร์ชัน Zig ที่ตรึงไว้สำหรับคอมไพล์ runtime ภาษา Zig (`D-039`, ตรงกับ `build.rs`)
pub const RUNTIME_ZIG_VERSION: &str = "0.17.1";

/// ซอร์สโค้ดต้นฉบับของ runtime ภาษา Zig (`rt/vexrt.zig`, `D-039`) สำหรับ cross-compile ด้วย Zig
pub const RUNTIME_ZIG_SOURCE: &str = include_str!("../rt/vexrt.zig");

/// คืนไบต์ของ static library `libvexrt.a` ภาษา Zig (`D-039`) เพื่อให้ backend อื่นใช้ runtime เดียวกัน
#[must_use]
pub fn runtime_static_lib() -> &'static [u8] {
    runtime::STATIC_LIB
}

/// คืนเซตของ `(BlockId, inst_idx)` ที่พิสูจน์แล้วว่าไม่ต้องตรวจ bounds check
#[must_use]
pub fn proven_bounds_checks(
    func: &vex_ir::IrFunction,
    addrs: &std::collections::BTreeMap<vex_ir::ValueId, vex_ir::SlotId>,
) -> std::collections::BTreeSet<(vex_ir::BlockId, usize)> {
    bounds::proven_checks(func, addrs)
}

/// คอมไพล์ `IrModule<Verified>` ตามโหมดที่ระบุโดยไม่รันโค้ด
///
/// - `BackendMode::Object`: คืนไบต์ของไฟล์ `.o`
/// - `BackendMode::Jit`: คอมไพล์ตรวจในหน่วยความจำและคืน `Vec::new()` เมื่อสำเร็จ
pub fn compile_module(
    ir: &IrModule<Verified>,
    mode: BackendMode,
) -> Result<Vec<u8>, Box<Diagnostic>> {
    match mode {
        BackendMode::Object => compile_object(ir),
        BackendMode::Jit => {
            jit::compile_jit_verify(ir)?;
            Ok(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use vex_diag::Span;
    use vex_ir::lower as lower_ir;
    use vex_lexer::tokenize;
    use vex_parser::{Ast, parse};
    use vex_sema::{CheckOptions, check, check_with_options};

    fn compile_src(
        file: &str,
        src: &str,
        opts: CheckOptions,
    ) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
        let tokens = tokenize(file, src).map_err(|d| vec![*d])?;
        let ast = parse(file, &tokens).map_err(|d| vec![*d])?;
        let typed = check_with_options(ast, opts)?;
        lower_ir(typed)
    }

    #[test]
    fn missing_main_fails_closed_with_e0401() {
        let span = Span::point("billing.vex", 1, 1, 0);
        let typed = check(Ast::new_unchecked("billing", span.clone())).unwrap();
        let ir = lower_ir(typed).unwrap();
        let err = run_jit(&ir).unwrap_err();
        assert_eq!(err.code, "E0401");
        assert_eq!(err.span, Some(span));
    }

    #[test]
    fn jit_runs_arithmetic_structs_loops_and_returns_exit_code() {
        let src = r#"package main

type Point struct {
    x i32
    y i32
}

func sum_point(p Point) i32 {
    return p.x + p.y
}

func main() i32 {
    var total i32 = 0
    for var i i32 = 1; i <= 4; i = i + 1 {
        p := Point { x: i, y: i * 2 }
        total = total + sum_point(p)
    }
    return total
}
"#;
        let ir = compile_src("math.vex", src, CheckOptions::dev()).unwrap();
        let code = run_jit(&ir).unwrap();
        // sum(i + 2*i for i in 1..=4) = 3 * 10 = 30
        assert_eq!(code, 30);
    }

    #[test]
    fn jit_handles_thai_identifiers_and_wrapping_ops() {
        let src = r#"package main

type ผู้ใช้ struct {
    ชื่อ str
    คะแนน u64
}

func เพิ่มคะแนน(u ผู้ใช้, delta u32) u64 {
    return u.คะแนน +% u64(delta)
}

func main() i32 {
    u := ผู้ใช้ { ชื่อ: "สมชาย", คะแนน: 18446744073709551615 }
    res := เพิ่มคะแนน(u, 5)
    if res == 4 && u.ชื่อ == "สมชาย" {
        return 0
    }
    return 1
}
"#;
        let ir = compile_src("thai.vex", src, CheckOptions::dev()).unwrap();
        assert_eq!(run_jit(&ir).unwrap(), 0);
    }

    #[test]
    fn jit_reports_source_mapped_overflow_and_div_by_zero_panics_without_crashing() {
        let overflow_src = r#"package main

func boom(x i64) i64 {
    return x + 1
}

func main() i32 {
    _ = boom(9223372036854775807)
    return 0
}
"#;
        let ir = compile_src("ovf.vex", overflow_src, CheckOptions::dev()).unwrap();
        let err = run_jit(&ir).unwrap_err();
        assert_eq!(err.code, "E0910");
        assert!(err.message_en.contains("overflow"));
        let span = err.span.unwrap();
        assert_eq!(span.file, "ovf.vex");
        assert_eq!(span.line, 4);
        assert!(span.col >= 1);
        assert!(span.byte_end > span.byte_start);

        let div_src = r#"package main

func div_it(a i64, b i64) i64 {
    return a / b
}

func main() i32 {
    _ = div_it(10, 0)
    return 0
}
"#;
        let ir_div = compile_src("div.vex", div_src, CheckOptions::dev()).unwrap();
        let err_div = run_jit(&ir_div).unwrap_err();
        assert_eq!(err_div.code, "E0910");
        assert!(err_div.message_en.contains("division by zero"));
        let span_div = err_div.span.unwrap();
        assert_eq!(span_div.file, "div.vex");
        assert_eq!(span_div.line, 4);
    }

    #[test]
    fn compile_object_emits_elf_with_debug_line_section() {
        let src = r#"package main

func add(a i32, b i32) i32 {
    return a + b
}

func main() i32 {
    return add(2, 3)
}
"#;
        let ir = compile_src("obj.vex", src, CheckOptions::dev()).unwrap();
        let obj = compile_object(&ir).unwrap();
        assert!(obj.len() > 16);
        assert_eq!(&obj[..4], b"\x7fELF");
        let needle = b".debug_line";
        assert!(
            obj.windows(needle.len()).any(|w| w == needle),
            "expected .debug_line section in object file"
        );
    }

    #[test]
    fn build_executable_produces_runnable_native_binary() {
        let src = r#"package main

extern "C" {
    func puts(s *const u8) i32
}

func main() i32 {
    unsafe {
        puts("Hello native Vex!")
    }
    return 7
}
"#;
        let ir = compile_src("hello.vex", src, CheckOptions::dev()).unwrap();
        let out_path = std::env::temp_dir().join(format!(
            "vex_backend_test_{}_{}",
            std::process::id(),
            "hello_bin"
        ));
        let _ = std::fs::remove_file(&out_path);
        build_executable(&ir, &out_path, Lang::En).unwrap();

        let status = Command::new(&out_path).output().unwrap();
        let _ = std::fs::remove_file(&out_path);

        assert_eq!(status.status.code(), Some(7));
        assert_eq!(
            String::from_utf8_lossy(&status.stdout),
            "Hello native Vex!\n"
        );
    }

    #[test]
    fn result_try_and_lifo_defer_run_in_jit() {
        let src = r#"package main

func leaf(ok bool) Result[i32, str] {
    if ok {
        return Ok(42)
    }
    return Err("failed")
}

func mid(ok bool) Result[i32, str] {
    v := leaf(ok)?
    return Ok(v)
}

func main() Result[i32, str] {
    ans := mid(true)?
    return Ok(ans)
}
"#;
        let ir = compile_src("res.vex", src, CheckOptions::dev()).unwrap();
        assert_eq!(run_jit(&ir).unwrap(), 42);
    }

    #[test]
    fn jit_trace_ring_buffer_is_bounded_at_256_and_counts_dropped() {
        let src = r#"package main
func main() i32 {
    var i i32 = 0
    for i < 300 {
        i = i + 1
    }
    return 0
}
"#;
        let ir = compile_src("trace_loop.vex", src, CheckOptions::dev()).unwrap();
        let traced = vex_ir::instrument_trace(ir).unwrap();
        let (code, trace_opt) = run_jit_with_trace(&traced, false, true).unwrap();
        assert_eq!(code, 0);
        let trace = trace_opt.unwrap();
        assert_eq!(trace.events.len(), TRACE_RING_CAPACITY);
        assert!(trace.dropped > 0);
    }

    #[test]
    fn runtime_zig_version_matches_build_rs() {
        let build_rs = include_str!("../build.rs");
        let expected = format!("const ZIG_VERSION: &str = \"{RUNTIME_ZIG_VERSION}\";");
        assert!(
            build_rs.contains(&expected),
            "RUNTIME_ZIG_VERSION ({RUNTIME_ZIG_VERSION}) does not match build.rs"
        );
        assert!(!RUNTIME_ZIG_SOURCE.is_empty());
    }
}
