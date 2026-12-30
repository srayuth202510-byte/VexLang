//! โหมด `BackendMode::Jit` ด้วย `cranelift-jit` สำหรับ `vex run` (`docs/spec/01-mvp.md` §6.3)

use cranelift_codegen::settings::{self, Configurable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId as ClFuncId, Linkage};
use vex_diag::{Diagnostic, Severity};
use vex_ir::{IrModule, Verified};
use vex_sema::BuildProfile;

use crate::lower::{
    backend_err, define_entry_wrapper, define_test_entry_wrapper, find_main_func, lower_module,
};
use crate::runtime;

/// ผลลัพธ์จากการรันฟังก์ชันเทสต์ `func Test*(inout t testing.T)` 1 ครั้ง (ไม่มี retry ตาม `INH-001`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestRunOutcome {
    pub passed: bool,
    pub error_code: Option<String>,
    pub message: Option<String>,
    pub error_trace: Vec<String>,
    pub trace: Option<runtime::ExecutionTrace>,
}

/// ผูกสัญลักษณ์ runtime ฝั่ง Rust (`__vex_*`) เข้ากับ `JITBuilder` ก่อน compile โมดูล
fn register_jit_symbols(builder: &mut JITBuilder) {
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
        "__vex_arena_concat",
        runtime::vex_arena_concat_jit as *const u8,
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
    builder.symbol("__vex_test_fail", runtime::vex_test_fail_jit as *const u8);
    builder.symbol(
        "__vex_trace_event",
        runtime::vex_trace_event_jit as *const u8,
    );
    builder.symbol(
        "__vex_text_byte_len",
        runtime::vex_text_byte_len_jit as *const u8,
    );
    builder.symbol(
        "__vex_text_cp_count",
        runtime::vex_text_cp_count_jit as *const u8,
    );
    builder.symbol(
        "__vex_text_grapheme_count",
        runtime::vex_text_grapheme_count_jit as *const u8,
    );
    builder.symbol(
        "__vex_text_grapheme_next",
        runtime::vex_text_grapheme_next_jit as *const u8,
    );
    builder.symbol("__vex_text_nfc", runtime::vex_text_nfc_jit as *const u8);
    builder.symbol(
        "__vex_text_is_valid_utf8",
        runtime::vex_text_is_valid_utf8_jit as *const u8,
    );
    builder.symbol(
        "__vex_text_from_utf8",
        runtime::vex_text_from_utf8_jit as *const u8,
    );
    builder.symbol(
        "__vex_io_print_scalar",
        runtime::vex_io_print_scalar_jit as *const u8,
    );
    builder.symbol("__vex_io_print", runtime::vex_io_print_jit as *const u8);
    builder.symbol("__vex_io_println", runtime::vex_io_println_jit as *const u8);
    builder.symbol("__vex_io_eprint", runtime::vex_io_eprint_jit as *const u8);
    builder.symbol(
        "__vex_io_read_line",
        runtime::vex_io_read_line_jit as *const u8,
    );
    builder.symbol("__vex_os_args", runtime::vex_os_args_jit as *const u8);
    builder.symbol("__vex_os_getenv", runtime::vex_os_getenv_jit as *const u8);
    builder.symbol("__vex_os_exit", runtime::vex_os_exit_jit as *const u8);
    builder.symbol(
        "__vex_clock_now_ms",
        runtime::vex_clock_now_ms_jit as *const u8,
    );
    builder.symbol(
        "__vex_net_tcp_connect",
        runtime::vex_net_tcp_connect_jit as *const u8,
    );
    builder.symbol("__vex_vec_new", runtime::vex_vec_new_jit as *const u8);
    builder.symbol("__vex_vec_push", runtime::vex_vec_push_jit as *const u8);
    builder.symbol("__vex_vec_get", runtime::vex_vec_get_jit as *const u8);
    builder.symbol("__vex_vec_len", runtime::vex_vec_len_jit as *const u8);
    builder.symbol("__vex_vec_free", runtime::vex_vec_free_jit as *const u8);
    builder.symbol("__vex_map_new", runtime::vex_map_new_jit as *const u8);
    builder.symbol("__vex_map_insert", runtime::vex_map_insert_jit as *const u8);
    builder.symbol("__vex_map_get", runtime::vex_map_get_jit as *const u8);
    builder.symbol("__vex_map_len", runtime::vex_map_len_jit as *const u8);
    builder.symbol("__vex_map_free", runtime::vex_map_free_jit as *const u8);
}

/// สร้าง `JITBuilder` ของ host ISA ตามระดับ optimization ของ `ir.profile()`
fn new_jit_builder(ir: &IrModule<Verified>) -> Result<JITBuilder, Box<Diagnostic>> {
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
    register_jit_symbols(&mut builder);
    Ok(builder)
}

/// คอมไพล์และรันฟังก์ชันเทสต์ `fn_name` (`func Test*(inout t testing.T)`) 1 ครั้งผ่าน `cranelift-jit`
pub(crate) fn run_jit_test_fn(
    ir: &IrModule<Verified>,
    fn_name: &str,
    trace_arena: bool,
) -> Result<TestRunOutcome, Box<Diagnostic>> {
    run_jit_test_fn_with_trace(ir, fn_name, trace_arena, false)
}

/// คอมไพล์และรันฟังก์ชันเทสต์พร้อมตัวเลือกเก็บ IR-level trace (`D-021`)
pub(crate) fn run_jit_test_fn_with_trace(
    ir: &IrModule<Verified>,
    fn_name: &str,
    trace_arena: bool,
    collect_trace: bool,
) -> Result<TestRunOutcome, Box<Diagnostic>> {
    let Some(test_fn) = ir.functions().iter().find(|f| f.name == fn_name) else {
        return Err(backend_err(
            ir.span(),
            format!("test function `{fn_name}` not found"),
            format!("ไม่พบฟังก์ชันเทสต์ `{fn_name}`"),
        ));
    };
    let test_ir_id = test_fn.id;
    let test_ret = test_fn.ret;

    let builder = new_jit_builder(ir)?;
    let mut module = JITModule::new(builder);
    let func_ids = lower_module(&mut module, ir, true, |_, _, _| {})?;
    let Some(&test_cl_id) = func_ids.get(&test_ir_id) else {
        return Err(backend_err(
            ir.span(),
            format!("internal error: lowered test function `{fn_name}` missing"),
            format!("ข้อผิดพลาดภายใน: ไม่พบ id ของฟังก์ชันเทสต์ `{fn_name}`"),
        ));
    };

    let entry_cl_id =
        define_test_entry_wrapper(&mut module, "__vex_test_entry", test_cl_id, test_ret, ir)?;

    module.finalize_definitions().map_err(|e| Diagnostic {
        code: "E0401",
        kind: "jit_finalize_failed",
        severity: Severity::Error,
        span: Some(ir.span().clone()),
        message_en: format!("failed to finalize JIT code: {e}"),
        message_th: format!("finalize โค้ด JIT ไม่สำเร็จ: {e}"),
        suggested_edits: Vec::new(),
    })?;

    let code_ptr = module.get_finalized_function(entry_cl_id);
    runtime::clear_panic();
    runtime::clear_test_failure();
    runtime::clear_err_trace();
    runtime::clear_exec_trace();
    runtime::set_virtual_clock(true);
    runtime::set_test_runner_mode(true);
    runtime::set_trace_arena(trace_arena);
    // SAFETY: `__vex_test_entry` มีลายเซ็น `() -> i32`, finalize สำเร็จแล้ว และ `module` ยังมีชีวิตอยู่
    let entry: extern "C" fn() -> i32 = unsafe { std::mem::transmute(code_ptr) };
    let exit_code = entry();
    runtime::set_test_runner_mode(false);
    // SAFETY invariant: ต้อง snapshot trace ก่อน `module` ถูก drop เพื่อให้ rodata pointers ยังมีชีวิต
    let trace = if collect_trace {
        Some(runtime::snapshot_exec_trace())
    } else {
        None
    };
    runtime::set_virtual_clock(false);
    runtime::cleanup_std_allocations();
    runtime::cleanup_leaked_slotmaps();
    runtime::cleanup_leaked_arenas();
    runtime::set_trace_arena(false);

    if let Some(panic_diag) = runtime::take_panic() {
        return Ok(TestRunOutcome {
            passed: false,
            error_code: Some(panic_diag.code.to_string()),
            message: Some(panic_diag.message_en),
            error_trace: runtime::snapshot_err_trace(),
            trace,
        });
    }
    if let Some(tf) = runtime::take_test_failure() {
        return Ok(TestRunOutcome {
            passed: false,
            error_code: Some("E0910".to_string()),
            message: Some(format!(
                "{}:{}:{}: {}",
                tf.file, tf.line, tf.col, tf.message
            )),
            error_trace: Vec::new(),
            trace,
        });
    }
    if exit_code != 0 {
        return Ok(TestRunOutcome {
            passed: false,
            error_code: Some("E0910".to_string()),
            message: Some("test returned Err".to_string()),
            error_trace: runtime::snapshot_err_trace(),
            trace,
        });
    }
    Ok(TestRunOutcome {
        passed: true,
        error_code: None,
        message: None,
        error_trace: Vec::new(),
        trace,
    })
}

/// lower `IrModule<Verified>` ลง `JITModule` และสร้าง wrapper `__vex_entry` สำหรับ `main`
fn build_jit_module(ir: &IrModule<Verified>) -> Result<(JITModule, ClFuncId), Box<Diagnostic>> {
    let main_fn = find_main_func(ir)?;
    let main_ret = main_fn.ret;
    let main_ir_id = main_fn.id;

    let builder = new_jit_builder(ir)?;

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

/// คอมไพล์และเรียก `main` ด้วย `cranelift-jit` พร้อมตัวเลือก `--trace-arena` และ `--trace`
pub(crate) fn run_jit_with_trace(
    ir: &IrModule<Verified>,
    trace_arena: bool,
    collect_trace: bool,
) -> Result<(i32, Option<runtime::ExecutionTrace>), Box<Diagnostic>> {
    let (module, entry_cl_id) = build_jit_module(ir)?;
    let code_ptr = module.get_finalized_function(entry_cl_id);

    runtime::clear_panic();
    runtime::clear_err_trace();
    runtime::clear_exec_trace();
    runtime::set_virtual_clock(false);
    runtime::set_test_runner_mode(false);
    runtime::set_trace_arena(trace_arena);
    // SAFETY: `entry_cl_id` สร้างจาก `define_entry_wrapper` ที่มีลายเซ็น `() -> i32`
    // และ `module.finalize_definitions()` ผ่านสำเร็จแล้ว รวมถึง `module` ยังมีชีวิตตลอดการเรียก
    let entry: extern "C" fn() -> i32 = unsafe { std::mem::transmute(code_ptr) };
    let exit_code = entry();
    // SAFETY invariant: ต้อง snapshot trace ก่อน `module` ถูก drop เพื่อให้ rodata pointers ยังมีชีวิต
    let trace = if collect_trace {
        Some(runtime::snapshot_exec_trace())
    } else {
        None
    };
    runtime::cleanup_std_allocations();
    runtime::cleanup_leaked_slotmaps();
    runtime::cleanup_leaked_arenas();
    runtime::set_trace_arena(false);

    if let Some(panic_diag) = runtime::take_panic() {
        return Err(Box::new(panic_diag));
    }
    Ok((exit_code, trace))
}

/// คอมไพล์และเรียก `main` ด้วย `cranelift-jit` พร้อมตัวเลือก `--trace-arena`
pub(crate) fn run_jit_with_options(
    ir: &IrModule<Verified>,
    trace_arena: bool,
) -> Result<i32, Box<Diagnostic>> {
    run_jit_with_trace(ir, trace_arena, false).map(|(code, _)| code)
}

/// คอมไพล์และเรียก `main` ด้วย `cranelift-jit` (ปิด `--trace-arena` โดยค่าเริ่มต้น)
pub(crate) fn run_jit(ir: &IrModule<Verified>) -> Result<i32, Box<Diagnostic>> {
    run_jit_with_options(ir, false)
}
