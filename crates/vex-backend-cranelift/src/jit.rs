//! โหมด `BackendMode::Jit` ด้วย `cranelift-jit` สำหรับ `vex run` (`docs/spec/01-mvp.md` §6.3)

use cranelift_codegen::settings::{self, Configurable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::FuncId as ClFuncId;
use vex_diag::{Diagnostic, Severity};
use vex_ir::{IrModule, IrType, Verified};
use vex_sema::BuildProfile;

use crate::lower::{backend_err, find_main_func, lower_module};
use crate::runtime;

fn build_jit_module(
    ir: &IrModule<Verified>,
) -> Result<(JITModule, ClFuncId, IrType), Box<Diagnostic>> {
    let main_fn = find_main_func(ir)?;
    let main_ret = main_fn.ret;
    let main_ir_id = main_fn.id;

    let mut flag_builder = settings::builder();
    let opt_level = match ir.profile() {
        BuildProfile::Dev => "none",
        BuildProfile::Release => "speed",
    };
    flag_builder.set("opt_level", opt_level).map_err(|e| {
        backend_err(
            ir.span(),
            format!("invalid Cranelift flag: {e}"),
            format!("ตั้งค่า Cranelift flag ไม่สำเร็จ: {e}"),
        )
    })?;
    // เปิด use_colocated_libcalls=false เพื่อให้ symbol lookup ของ JIT หา libcall และ helper ได้เสถียร
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| {
            backend_err(
                ir.span(),
                format!("invalid Cranelift flag: {e}"),
                format!("ตั้งค่า Cranelift flag ไม่สำเร็จ: {e}"),
            )
        })?;
    flag_builder.set("is_pic", "false").map_err(|e| {
        backend_err(
            ir.span(),
            format!("invalid Cranelift flag: {e}"),
            format!("ตั้งค่า Cranelift flag ไม่สำเร็จ: {e}"),
        )
    })?;

    let isa_builder = cranelift_native::builder().map_err(|e| {
        backend_err(
            ir.span(),
            format!("host machine is not supported by Cranelift: {e}"),
            format!("Cranelift ไม่รองรับสถาปัตยกรรมของเครื่องนี้: {e}"),
        )
    })?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| {
            backend_err(
                ir.span(),
                format!("failed to create host TargetISA: {e}"),
                format!("สร้าง TargetISA ของเครื่องไม่สำเร็จ: {e}"),
            )
        })?;

    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    builder.symbol("__vex_panic", runtime::vex_panic_jit as *const u8);
    builder.symbol("__vex_panicked", runtime::vex_panicked as *const u8);
    builder.symbol("__vex_str_eq", runtime::vex_str_eq as *const u8);
    builder.symbol("__vex_dbg_i64", runtime::vex_dbg_i64 as *const u8);
    builder.symbol("__vex_dbg_u64", runtime::vex_dbg_u64 as *const u8);
    builder.symbol("__vex_dbg_f64", runtime::vex_dbg_f64 as *const u8);
    builder.symbol("__vex_dbg_bool", runtime::vex_dbg_bool as *const u8);
    builder.symbol("__vex_dbg_str", runtime::vex_dbg_str as *const u8);
    builder.symbol("__vex_dbg_ptr", runtime::vex_dbg_ptr as *const u8);
    builder.symbol("__vex_dbg_struct", runtime::vex_dbg_struct as *const u8);

    let mut module = JITModule::new(builder);
    let func_ids = lower_module(&mut module, ir, true, |_, _, _| {})?;
    let Some(&main_cl_id) = func_ids.get(&main_ir_id) else {
        return Err(backend_err(
            ir.span(),
            "internal error: lowered `main` function id missing",
            "ข้อผิดพลาดภายใน: ไม่พบ id ของฟังก์ชัน `main` หลังแปลง IR",
        ));
    };

    module.finalize_definitions().map_err(|e| Diagnostic {
        code: "E0401",
        kind: "jit_finalize_failed",
        severity: Severity::Error,
        span: Some(ir.span().clone()),
        message_en: format!("failed to finalize JIT code: {e}"),
        message_th: format!("finalize โค้ด JIT ไม่สำเร็จ: {e}"),
        suggested_edits: Vec::new(),
    })?;

    Ok((module, main_cl_id, main_ret))
}

/// คอมไพล์ตรวจโมดูลในโหมด JIT โดยไม่เรียก `main`
pub(crate) fn compile_jit_verify(ir: &IrModule<Verified>) -> Result<(), Box<Diagnostic>> {
    let (_module, _main_id, _main_ret) = build_jit_module(ir)?;
    Ok(())
}

/// คอมไพล์และเรียก `main` ด้วย `cranelift-jit` พร้อมคืน exit code หรือ diagnostic ของ panic
pub(crate) fn run_jit(ir: &IrModule<Verified>) -> Result<i32, Box<Diagnostic>> {
    let (module, main_cl_id, main_ret) = build_jit_module(ir)?;
    let code_ptr = module.get_finalized_function(main_cl_id);

    runtime::clear_panic();
    let exit_code = match main_ret {
        IrType::Void => {
            // SAFETY: `main_cl_id` ถูกตรวจลายเซ็นโดย `find_main_func` แล้วว่าเป็น `() -> void`
            // และ `module.finalize_definitions()` ผ่านสำเร็จแล้ว รวมถึง `module` ยังมีชีวิตอยู่ตลอดการเรียก
            let entry: extern "C" fn() = unsafe { std::mem::transmute(code_ptr) };
            entry();
            0
        }
        IrType::I32 => {
            // SAFETY: `main_cl_id` ถูกตรวจลายเซ็นโดย `find_main_func` แล้วว่าเป็น `() -> i32`
            // และ `module.finalize_definitions()` ผ่านสำเร็จแล้ว รวมถึง `module` ยังมีชีวิตอยู่ตลอดการเรียก
            let entry: extern "C" fn() -> i32 = unsafe { std::mem::transmute(code_ptr) };
            entry()
        }
        other => {
            return Err(backend_err(
                ir.span(),
                format!("unsupported `main` return type in JIT: `{other:?}`"),
                format!("ไม่รองรับชนิดคืนค่าของ `main` ในโหมด JIT: `{other:?}`"),
            ));
        }
    };

    if let Some(panic_diag) = runtime::take_panic() {
        return Err(Box::new(panic_diag));
    }
    Ok(exit_code)
}
