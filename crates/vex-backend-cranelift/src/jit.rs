//! โหมด `BackendMode::Jit` ด้วย `cranelift-jit` สำหรับ `vex run` (`docs/spec/01-mvp.md` §6.3)

use std::collections::BTreeSet;
use std::ffi::CString;
use std::sync::{Arc, Mutex, PoisonError};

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

/// ผูกสัญลักษณ์ของ runtime ภาษา Zig (`__vex_*`) เข้ากับ `JITBuilder` ก่อน compile โมดูล
fn register_jit_symbols(builder: &mut JITBuilder) {
    builder.symbol("__vex_panic", runtime::__vex_panic as *const u8);
    builder.symbol("__vex_panicked", runtime::__vex_panicked as *const u8);
    builder.symbol(
        "__vex_err_trace_clear",
        runtime::__vex_err_trace_clear as *const u8,
    );
    builder.symbol(
        "__vex_err_trace_push",
        runtime::__vex_err_trace_push as *const u8,
    );
    builder.symbol(
        "__vex_err_trace_report",
        runtime::__vex_err_trace_report as *const u8,
    );
    builder.symbol("__vex_str_eq", runtime::__vex_str_eq as *const u8);
    builder.symbol("__vex_dbg_i64", runtime::__vex_dbg_i64 as *const u8);
    builder.symbol("__vex_dbg_u64", runtime::__vex_dbg_u64 as *const u8);
    builder.symbol("__vex_dbg_f64", runtime::__vex_dbg_f64 as *const u8);
    builder.symbol("__vex_dbg_bool", runtime::__vex_dbg_bool as *const u8);
    builder.symbol("__vex_dbg_str", runtime::__vex_dbg_str as *const u8);
    builder.symbol("__vex_dbg_ptr", runtime::__vex_dbg_ptr as *const u8);
    builder.symbol("__vex_dbg_struct", runtime::__vex_dbg_struct as *const u8);
    builder.symbol("__vex_arena_enter", runtime::__vex_arena_enter as *const u8);
    builder.symbol("__vex_arena_alloc", runtime::__vex_arena_alloc as *const u8);
    builder.symbol(
        "__vex_arena_concat",
        runtime::__vex_arena_concat as *const u8,
    );
    builder.symbol(
        "__vex_arena_copy_str",
        runtime::__vex_arena_copy_str as *const u8,
    );
    builder.symbol("__vex_arena_exit", runtime::__vex_arena_exit as *const u8);
    builder.symbol("__vex_slotmap_new", runtime::__vex_slotmap_new as *const u8);
    builder.symbol(
        "__vex_slotmap_insert",
        runtime::__vex_slotmap_insert as *const u8,
    );
    builder.symbol(
        "__vex_slotmap_remove",
        runtime::__vex_slotmap_remove as *const u8,
    );
    builder.symbol("__vex_slotmap_get", runtime::__vex_slotmap_get as *const u8);
    builder.symbol("__vex_slotmap_len", runtime::__vex_slotmap_len as *const u8);
    builder.symbol(
        "__vex_slotmap_free",
        runtime::__vex_slotmap_free as *const u8,
    );
    builder.symbol("__vex_test_fail", runtime::__vex_test_fail as *const u8);
    builder.symbol("__vex_trace_event", runtime::__vex_trace_event as *const u8);
    builder.symbol(
        "__vex_text_byte_len",
        runtime::__vex_text_byte_len as *const u8,
    );
    builder.symbol(
        "__vex_text_cp_count",
        runtime::__vex_text_cp_count as *const u8,
    );
    builder.symbol(
        "__vex_text_grapheme_count",
        runtime::__vex_text_grapheme_count as *const u8,
    );
    builder.symbol(
        "__vex_text_grapheme_next",
        runtime::__vex_text_grapheme_next as *const u8,
    );
    builder.symbol("__vex_text_nfc", runtime::__vex_text_nfc as *const u8);
    builder.symbol(
        "__vex_text_is_valid_utf8",
        runtime::__vex_text_is_valid_utf8 as *const u8,
    );
    builder.symbol(
        "__vex_text_from_utf8",
        runtime::__vex_text_from_utf8 as *const u8,
    );
    builder.symbol(
        "__vex_io_print_scalar",
        runtime::__vex_io_print_scalar as *const u8,
    );
    builder.symbol("__vex_io_print", runtime::__vex_io_print as *const u8);
    builder.symbol("__vex_io_println", runtime::__vex_io_println as *const u8);
    builder.symbol("__vex_io_eprint", runtime::__vex_io_eprint as *const u8);
    builder.symbol(
        "__vex_io_read_line",
        runtime::__vex_io_read_line as *const u8,
    );
    builder.symbol("__vex_os_args", runtime::__vex_os_args as *const u8);
    builder.symbol("__vex_os_getenv", runtime::__vex_os_getenv as *const u8);
    builder.symbol("__vex_os_exit", runtime::__vex_os_exit as *const u8);
    builder.symbol(
        "__vex_clock_now_ms",
        runtime::__vex_clock_now_ms as *const u8,
    );
    builder.symbol(
        "__vex_net_tcp_connect",
        runtime::__vex_net_tcp_connect as *const u8,
    );
    builder.symbol("__vex_fs_exists", runtime::__vex_fs_exists as *const u8);
    builder.symbol("__vex_fs_is_dir", runtime::__vex_fs_is_dir as *const u8);
    builder.symbol(
        "__vex_fs_create_dir",
        runtime::__vex_fs_create_dir as *const u8,
    );
    builder.symbol(
        "__vex_fs_remove_file",
        runtime::__vex_fs_remove_file as *const u8,
    );
    builder.symbol(
        "__vex_fs_remove_dir",
        runtime::__vex_fs_remove_dir as *const u8,
    );
    builder.symbol("__vex_fs_rename", runtime::__vex_fs_rename as *const u8);
    builder.symbol(
        "__vex_fs_read_file",
        runtime::__vex_fs_read_file as *const u8,
    );
    builder.symbol(
        "__vex_fs_read_to_vec",
        runtime::__vex_fs_read_to_vec as *const u8,
    );
    builder.symbol(
        "__vex_fs_write_file",
        runtime::__vex_fs_write_file as *const u8,
    );
    builder.symbol(
        "__vex_fs_append_file",
        runtime::__vex_fs_append_file as *const u8,
    );
    builder.symbol("__vex_fs_read_dir", runtime::__vex_fs_read_dir as *const u8);
    builder.symbol("__vex_process_run", runtime::__vex_process_run as *const u8);
    builder.symbol(
        "__vex_process_capture",
        runtime::__vex_process_capture as *const u8,
    );
    builder.symbol("__vex_fmt_append", runtime::__vex_fmt_append as *const u8);
    builder.symbol("__vex_fmt_arena", runtime::__vex_fmt_arena as *const u8);
    builder.symbol("__vex_vec_new", runtime::__vex_vec_new as *const u8);
    builder.symbol("__vex_vec_push", runtime::__vex_vec_push as *const u8);
    builder.symbol(
        "__vex_vec_append_text",
        runtime::__vex_vec_append_text as *const u8,
    );
    builder.symbol("__vex_vec_get", runtime::__vex_vec_get as *const u8);
    builder.symbol("__vex_vec_pop", runtime::__vex_vec_pop as *const u8);
    builder.symbol("__vex_vec_len", runtime::__vex_vec_len as *const u8);
    builder.symbol("__vex_vec_free", runtime::__vex_vec_free as *const u8);
    builder.symbol("__vex_map_new", runtime::__vex_map_new as *const u8);
    builder.symbol("__vex_map_insert", runtime::__vex_map_insert as *const u8);
    builder.symbol("__vex_map_get", runtime::__vex_map_get as *const u8);
    builder.symbol(
        "__vex_map_insert_word8",
        runtime::__vex_map_insert_word8 as *const u8,
    );
    builder.symbol(
        "__vex_map_get_word8",
        runtime::__vex_map_get_word8 as *const u8,
    );
    builder.symbol("__vex_map_len", runtime::__vex_map_len as *const u8);
    builder.symbol("__vex_map_free", runtime::__vex_map_free as *const u8);
    builder.symbol("__vex_scope_enter", runtime::__vex_scope_enter as *const u8);
    builder.symbol("__vex_scope_exit", runtime::__vex_scope_exit as *const u8);
    builder.symbol("__vex_task_spawn", runtime::__vex_task_spawn as *const u8);
    builder.symbol("__vex_task_join", runtime::__vex_task_join as *const u8);
    builder.symbol("__vex_live_detach", runtime::__vex_live_detach as *const u8);
    builder.symbol("__vex_live_attach", runtime::__vex_live_attach as *const u8);
    builder.symbol(
        "__vex_scope_is_cancelled",
        runtime::__vex_scope_is_cancelled as *const u8,
    );
    builder.symbol(
        "__vex_scope_cancel",
        runtime::__vex_scope_cancel as *const u8,
    );
    builder.symbol("__vex_chan_new", runtime::__vex_chan_new as *const u8);
    builder.symbol("__vex_chan_send", runtime::__vex_chan_send as *const u8);
    builder.symbol("__vex_chan_recv", runtime::__vex_chan_recv as *const u8);
    builder.symbol("__vex_chan_close", runtime::__vex_chan_close as *const u8);
    builder.symbol("__vex_chan_free", runtime::__vex_chan_free as *const u8);
}

/// สร้าง `JITBuilder` ของ host ISA ตามระดับ optimization ของ `ir.profile()`
fn new_jit_builder(ir: &IrModule<Verified>) -> Result<(JITBuilder, Missing), Box<Diagnostic>> {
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
    let missing = Missing::default();
    let found_missing = Arc::clone(&missing);
    builder.symbol_lookup_fn(Box::new(move |name| {
        Some(find_c_symbol(name).unwrap_or_else(|| {
            let mut names = found_missing.lock().unwrap_or_else(PoisonError::into_inner);
            names.insert(name.to_string());
            unresolved_symbol as *const u8
        }))
    }));
    Ok((builder, missing))
}

/// ชื่อที่โค้ดเรียกแต่หาไม่เจอ เก็บระหว่าง link เพราะ `cranelift-jit` จะ panic ถ้าตอบว่าไม่มี (`BUG-068`)
type Missing = Arc<Mutex<BTreeSet<String>>>;

/// ที่อยู่แทนของชื่อที่หาไม่เจอ; [`finalize`] คืน error ก่อนที่จะมีใครเรียก
extern "C" fn unresolved_symbol() {
    std::process::abort();
}

/// หาฟังก์ชัน C ในไลบรารีที่โปรเซสนี้โหลดอยู่
fn find_c_symbol(name: &str) -> Option<*const u8> {
    let name = CString::new(name).ok()?;
    // SAFETY: `name` จบด้วย NUL และมีชีวิตตลอดการเรียก ส่วน `dlsym` แค่ค้นตาราง ไม่เรียกฟังก์ชันที่พบ
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!found.is_null()).then_some(found.cast::<u8>().cast_const())
}

/// link โค้ดในหน่วยความจำ แล้วคืน `E0402` เหมือน `vex build` เมื่อเรียกฟังก์ชัน C ที่ไม่มีอยู่
fn finalize(
    module: &mut JITModule,
    ir: &IrModule<Verified>,
    missing: &Missing,
) -> Result<(), Box<Diagnostic>> {
    module.finalize_definitions().map_err(|e| Diagnostic {
        code: "E0401",
        kind: "jit_finalize_failed",
        severity: Severity::Error,
        span: Some(ir.span().clone()),
        message_en: format!("failed to finalize JIT code: {e}"),
        message_th: format!("finalize โค้ด JIT ไม่สำเร็จ: {e}"),
        suggested_edits: Vec::new(),
    })?;
    let missing = missing.lock().unwrap_or_else(PoisonError::into_inner);
    if missing.is_empty() {
        return Ok(());
    }
    let declared = ir.externs().iter().find(|ext| missing.contains(&ext.name));
    let names: Vec<String> = missing.iter().map(|name| format!("`{name}`")).collect();
    let names = names.join(", ");
    Err(Box::new(Diagnostic {
        code: "E0402",
        kind: "unresolved_extern",
        severity: Severity::Error,
        span: Some(declared.map_or_else(|| ir.span().clone(), |ext| ext.span.clone())),
        message_en: format!(
            "C function not found: {names} (only libraries already loaded by `vex`, such as libc, are available)"
        ),
        message_th: format!("ไม่พบฟังก์ชัน C: {names} (เรียกได้เฉพาะไลบรารีที่ `vex` โหลดไว้แล้ว เช่น libc)"),
        suggested_edits: Vec::new(),
    }))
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

    let (builder, missing) = new_jit_builder(ir)?;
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

    finalize(&mut module, ir, &missing)?;

    let code_ptr = module.get_finalized_function(entry_cl_id);
    runtime::begin_run(trace_arena, true);
    let mut args = runtime::ProgramArgs::new(std::iter::once(ir.span().file.as_str()));
    args.install();
    // SAFETY: `__vex_test_entry` มีลายเซ็น `() -> i32`, finalize สำเร็จแล้ว และ `module` ยังมีชีวิตอยู่
    let entry: extern "C" fn() -> i32 = unsafe { std::mem::transmute(code_ptr) };
    let exit_code = entry();
    // SAFETY invariant: ต้อง snapshot trace ก่อน `module` ถูก drop เพื่อให้ rodata pointers ยังมีชีวิต
    let trace = if collect_trace {
        Some(runtime::snapshot_exec_trace())
    } else {
        None
    };
    runtime::end_run();
    drop(args);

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

    let (builder, missing) = new_jit_builder(ir)?;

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

    finalize(&mut module, ir, &missing)?;

    Ok((module, entry_cl_id))
}

/// คอมไพล์ตรวจโมดูลในโหมด JIT โดยไม่เรียก `main`
pub(crate) fn compile_jit_verify(ir: &IrModule<Verified>) -> Result<(), Box<Diagnostic>> {
    let (_module, _entry_id) = build_jit_module(ir)?;
    Ok(())
}

/// คอมไพล์และเรียก `main` โดย `os.args()` คือไฟล์ต้นทางตามด้วย `program_args`
pub(crate) fn run_jit_with_args(
    ir: &IrModule<Verified>,
    program_args: &[String],
    trace_arena: bool,
    collect_trace: bool,
) -> Result<(i32, Option<runtime::ExecutionTrace>), Box<Diagnostic>> {
    let (module, entry_cl_id) = build_jit_module(ir)?;
    let code_ptr = module.get_finalized_function(entry_cl_id);

    runtime::begin_run(trace_arena, false);
    let mut args = runtime::ProgramArgs::new(
        std::iter::once(ir.span().file.as_str()).chain(program_args.iter().map(String::as_str)),
    );
    args.install();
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
    runtime::end_run();
    drop(args);

    if let Some(panic_diag) = runtime::take_panic() {
        return Err(Box::new(panic_diag));
    }
    Ok((exit_code, trace))
}

/// คอมไพล์และเรียก `main` ด้วย `cranelift-jit` พร้อมตัวเลือก `--trace-arena` และ `--trace`
pub(crate) fn run_jit_with_trace(
    ir: &IrModule<Verified>,
    trace_arena: bool,
    collect_trace: bool,
) -> Result<(i32, Option<runtime::ExecutionTrace>), Box<Diagnostic>> {
    run_jit_with_args(ir, &[], trace_arena, collect_trace)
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
