//! โหมด `BackendMode::Jit` ด้วย `cranelift-jit` สำหรับ `vex run` (`docs/spec/01-mvp.md` §6.3)

use cranelift_codegen::settings::{self, Configurable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId as ClFuncId, Linkage};
use vex_diag::{Diagnostic, Severity};
use vex_ir::{IrModule, Verified};
use vex_sema::BuildProfile;

use crate::lower::{backend_err, define_entry_wrapper, find_main_func, lower_module};
use crate::runtime;

fn build_jit_module(ir: &IrModule<Verified>) -> Result<(JITModule, ClFuncId), Box<Diagnostic>> {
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
    builder.symbol(
        "__vex_err_trace_clear",
        runtime::vex_err_trace_clear_jit as *const u8,
    );
    builder.symbol(
        "__vex_err_trace_push",
        runtime::vex_err_trace_push_jit as *const u8,
    );
    builder.symbol(
        "__vex_err_trace_report",
        runtime::vex_err_trace_report_jit as *const u8,
    );
    builder.symbol("__vex_str_eq", runtime::vex_str_eq as *const u8);
    builder.symbol("__vex_dbg_i64", runtime::vex_dbg_i64 as *const u8);
    builder.symbol("__vex_dbg_u64", runtime::vex_dbg_u64 as *const u8);
    builder.symbol("__vex_dbg_f64", runtime::vex_dbg_f64 as *const u8);
    builder.symbol("__vex_dbg_bool", runtime::vex_dbg_bool as *const u8);
    builder.symbol("__vex_dbg_str", runtime::vex_dbg_str as *const u8);
    builder.symbol("__vex_dbg_ptr", runtime::vex_dbg_ptr as *const u8);
    builder.symbol("__vex_dbg_struct", runtime::vex_dbg_struct as *const u8);
    builder.symbol(
        "__vex_arena_enter",
        runtime::vex_arena_enter_jit as *const u8,
    );
    builder.symbol(
        "__vex_arena_alloc",
        runtime::vex_arena_alloc_jit as *const u8,
    );
    builder.symbol(
        "__vex_arena_copy_str",
        runtime::vex_arena_copy_str_jit as *const u8,
    );
    builder.symbol("__vex_arena_exit", runtime::vex_arena_exit_jit as *const u8);
    builder.symbol(
        "__vex_slotmap_new",
        runtime::vex_slotmap_new_jit as *const u8,
    );
    builder.symbol(
        "__vex_slotmap_insert",
        runtime::vex_slotmap_insert_jit as *const u8,
    );
    builder.symbol(
        "__vex_slotmap_remove",
        runtime::vex_slotmap_remove_jit as *const u8,
    );
    builder.symbol(
        "__vex_slotmap_get",
        runtime::vex_slotmap_get_jit as *const u8,
    );
    builder.symbol(
        "__vex_slotmap_len",
        runtime::vex_slotmap_len_jit as *const u8,
    );
    builder.symbol(
        "__vex_slotmap_free",
        runtime::vex_slotmap_free_jit as *const u8,
    );

    let mut module = JITModule::new(builder);
    let func_ids = lower_module(&mut module, ir, true, |_, _, _| {})?;
    let Some(&main_cl_id) = func_ids.get(&main_ir_id) else {
        return Err(backend_err(
            ir.span(),
            "internal error: lowered `main` function id missing",
            "ข้อผิดพลาดภายใน: ไม่พบ id ของฟังก์ชัน `main` หลังแปลง IR",
        ));
    };

    let entry_cl_id = define_entry_wrapper(
        &mut module,
        "__vex_entry",
        Linkage::Local,
        main_cl_id,
        main_ret,
        ir,
    )?;

    module.finalize_definitions().map_err(|e| Diagnostic {
        code: "E0401",
        kind: "jit_finalize_failed",
        severity: Severity::Error,
        span: Some(ir.span().clone()),
        message_en: format!("failed to finalize JIT code: {e}"),
        message_th: format!("finalize โค้ด JIT ไม่สำเร็จ: {e}"),
        suggested_edits: Vec::new(),
    })?;

    Ok((module, entry_cl_id))
}

/// คอมไพล์ตรวจโมดูลในโหมด JIT โดยไม่เรียก `main`
pub(crate) fn compile_jit_verify(ir: &IrModule<Verified>) -> Result<(), Box<Diagnostic>> {
    let (_module, _entry_id) = build_jit_module(ir)?;
    Ok(())
}

/// คอมไพล์และเรียก `main` ด้วย `cranelift-jit` พร้อมตัวเลือก `--trace-arena`
pub(crate) fn run_jit_with_options(
    ir: &IrModule<Verified>,
    trace_arena: bool,
) -> Result<i32, Box<Diagnostic>> {
    let (module, entry_cl_id) = build_jit_module(ir)?;
    let code_ptr = module.get_finalized_function(entry_cl_id);

    runtime::clear_panic();
    runtime::clear_err_trace();
    runtime::set_trace_arena(trace_arena);
    // SAFETY: `entry_cl_id` สร้างจาก `define_entry_wrapper` ที่มีลายเซ็น `() -> i32`
    // และ `module.finalize_definitions()` ผ่านสำเร็จแล้ว รวมถึง `module` ยังมีชีวิตตลอดการเรียก
    let entry: extern "C" fn() -> i32 = unsafe { std::mem::transmute(code_ptr) };
    let exit_code = entry();
    runtime::cleanup_leaked_slotmaps();
    runtime::cleanup_leaked_arenas();
    runtime::set_trace_arena(false);

    if let Some(panic_diag) = runtime::take_panic() {
        return Err(Box::new(panic_diag));
    }
    Ok(exit_code)
}

/// คอมไพล์และเรียก `main` ด้วย `cranelift-jit` (ปิด `--trace-arena` โดยค่าเริ่มต้น)
pub(crate) fn run_jit(ir: &IrModule<Verified>) -> Result<i32, Box<Diagnostic>> {
    run_jit_with_options(ir, false)
}
