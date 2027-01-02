//! ตัวแปลงกลาง `IrModule<Verified>` → Cranelift IR (ใช้ร่วมกันทั้งโหมด JIT และ Object)
//!
//! โมดูลนี้ปราศจาก `unsafe` โดยสิ้นเชิง (`#[forbid(unsafe_code)]`)

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Block as ClBlock, InstBuilder, MemFlags, Signature, SourceLoc, StackSlot,
    StackSlotData, StackSlotKind, TrapCode, Type as ClType, Value as ClValue, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataDescription, DataId, FuncId as ClFuncId, Linkage, Module, ModuleError};
use std::collections::{BTreeMap, BTreeSet};

use crate::bounds::proven_checks;
use vex_diag::{Diagnostic, Severity, Span};
pub(crate) use vex_ir::register_slots;
use vex_ir::{
    BinOpKind, BlockId, CmpOp, EnumId, ExternId, FuncId, IrEnum, IrFunction, IrInst, IrInstKind,
    IrModule, IrResult, IrStruct, IrTerminator, IrType, OverflowMode, ResultId, SlotId, StructId,
    TextKind, ValueId, Verified,
};
use vex_sema::{BuildProfile, FloatOp};

/// สร้าง diagnostic ข้อผิดพลาดของ Cranelift backend (`E0401`)
pub(crate) fn backend_err(
    span: &Span,
    message_en: impl Into<String>,
    message_th: impl Into<String>,
) -> Box<Diagnostic> {
    Box::new(Diagnostic {
        code: "E0401",
        kind: "backend_lowering_failed",
        severity: Severity::Error,
        span: Some(span.clone()),
        message_en: message_en.into(),
        message_th: message_th.into(),
        suggested_edits: Vec::new(),
    })
}

/// ตรวจหาฟังก์ชัน `main` และยืนยันลายเซ็น (`void`, `i32`, หรือ `Result[void|i32, E]`)
pub(crate) fn find_main_func(ir: &IrModule<Verified>) -> Result<&IrFunction, Box<Diagnostic>> {
    let Some(main_fn) = ir.functions().iter().find(|f| f.name == "main") else {
        return Err(Box::new(Diagnostic {
            code: "E0401",
            kind: "missing_or_invalid_main",
            severity: Severity::Error,
            span: Some(ir.span().clone()),
            message_en: "program must define `func main()`".to_string(),
            message_th: "โปรแกรมต้องประกาศฟังก์ชัน `func main()`".to_string(),
            suggested_edits: Vec::new(),
        }));
    };
    let ret_ok = match main_fn.ret {
        IrType::Void | IrType::I32 => true,
        IrType::Result(rid) => ir
            .results()
            .get(rid.0 as usize)
            .is_some_and(|r| matches!(r.ok, IrType::Void | IrType::I32)),
        _ => false,
    };
    if !main_fn.params.is_empty() || !ret_ok {
        return Err(Box::new(Diagnostic {
            code: "E0401",
            kind: "missing_or_invalid_main",
            severity: Severity::Error,
            span: Some(main_fn.span.clone()),
            message_en:
                "`func main` must take no parameters and return `void`, `i32`, or `Result[void|i32, E]`"
                    .to_string(),
            message_th: "`func main` ต้องไม่รับพารามิเตอร์และคืน `void`, `i32` หรือ `Result[void|i32, E]` เท่านั้น"
                .to_string(),
            suggested_edits: Vec::new(),
        }));
    }
    Ok(main_fn)
}

/// สร้าง entry wrapper `symbol_name() -> i32` ใช้ร่วมกันทั้ง JIT (`__vex_entry`) และ Object (`main`)
pub(crate) fn define_entry_wrapper<M: Module>(
    module: &mut M,
    symbol_name: &str,
    linkage: Linkage,
    vex_main_id: ClFuncId,
    vex_main_ret: IrType,
    ir: &IrModule<Verified>,
) -> Result<ClFuncId, Box<Diagnostic>> {
    let ptr_ty = module.target_config().pointer_type();
    let mut sig = module.make_signature();
    sig.returns.push(AbiParam::new(types::I32));
    let wrapper_id = module
        .declare_function(symbol_name, linkage, &sig)
        .map_err(|e| {
            backend_err(
                ir.span(),
                format!("failed to declare entry wrapper `{symbol_name}`: {e}"),
                format!("ประกาศ entry wrapper `{symbol_name}` ไม่สำเร็จ: {e}"),
            )
        })?;

    let mut report_sig = module.make_signature();
    let err_report_id = module
        .declare_function("__vex_err_trace_report", Linkage::Import, &report_sig)
        .map_err(|e| {
            backend_err(
                ir.span(),
                format!("failed to declare `__vex_err_trace_report`: {e}"),
                format!("ประกาศ `__vex_err_trace_report` ไม่สำเร็จ: {e}"),
            )
        })?;
    let _ = &mut report_sig;

    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut fb_ctx = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        builder.seal_block(entry);

        let callee = module.declare_func_in_func(vex_main_id, builder.func);
        match vex_main_ret {
            IrType::I32 => {
                let call = builder.ins().call(callee, &[]);
                let exit_val = builder.inst_results(call)[0];
                builder.ins().return_(&[exit_val]);
            }
            IrType::Void => {
                let _ = builder.ins().call(callee, &[]);
                let zero = builder.ins().iconst(types::I32, 0);
                builder.ins().return_(&[zero]);
            }
            IrType::Result(rid) => {
                let Some(res) = ir.results().get(rid.0 as usize) else {
                    return Err(backend_err(
                        ir.span(),
                        format!("invalid main result id {}", rid.0),
                        format!("ไม่พบ result id {} ของ `main`", rid.0),
                    ));
                };
                let ss = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size.max(1),
                    align_shift(res.align),
                ));
                let sret = builder.ins().stack_addr(ptr_ty, ss, 0);
                let _ = builder.ins().call(callee, &[sret]);
                let tag = builder.ins().load(types::I8, MemFlags::new(), sret, 0);
                let ok_bb = builder.create_block();
                let err_bb = builder.create_block();
                builder.ins().brif(tag, err_bb, &[], ok_bb, &[]);

                builder.switch_to_block(ok_bb);
                let ok_code = if res.ok == IrType::I32 {
                    builder
                        .ins()
                        .load(types::I32, MemFlags::new(), sret, res.payload_offset as i32)
                } else {
                    builder.ins().iconst(types::I32, 0)
                };
                builder.ins().return_(&[ok_code]);

                builder.switch_to_block(err_bb);
                let rep = module.declare_func_in_func(err_report_id, builder.func);
                let _ = builder.ins().call(rep, &[]);
                let one = builder.ins().iconst(types::I32, 1);
                builder.ins().return_(&[one]);

                builder.seal_block(ok_bb);
                builder.seal_block(err_bb);
            }
            other => {
                return Err(backend_err(
                    ir.span(),
                    format!("unsupported `main` return type: `{other:?}`"),
                    format!("ไม่รองรับชนิดคืนค่าของ `main`: `{other:?}`"),
                ));
            }
        }
        builder.finalize();
    }

    module.define_function(wrapper_id, &mut ctx).map_err(|e| {
        backend_err(
            ir.span(),
            format!("failed to define entry wrapper `{symbol_name}`: {e}"),
            format!("สร้าง entry wrapper `{symbol_name}` ไม่สำเร็จ: {e}"),
        )
    })?;
    module.clear_context(&mut ctx);
    Ok(wrapper_id)
}

/// สร้าง entry wrapper `symbol_name() -> i32` สำหรับรันฟังก์ชันเทสต์ `func Test*(inout t testing.T)`
///
/// รองรับทั้งคืน `void` และ `Result[void, E]` โดยคืน `0` เมื่อผ่าน และ `1` เมื่อคืน `Err`
pub(crate) fn define_test_entry_wrapper<M: Module>(
    module: &mut M,
    symbol_name: &str,
    test_cl_id: ClFuncId,
    test_ret: IrType,
    ir: &IrModule<Verified>,
) -> Result<ClFuncId, Box<Diagnostic>> {
    let ptr_ty = module.target_config().pointer_type();
    let mut sig = module.make_signature();
    sig.returns.push(AbiParam::new(types::I32));
    let wrapper_id = module
        .declare_function(symbol_name, Linkage::Local, &sig)
        .map_err(|e| {
            backend_err(
                ir.span(),
                format!("failed to declare test wrapper `{symbol_name}`: {e}"),
                format!("ประกาศ test wrapper `{symbol_name}` ไม่สำเร็จ: {e}"),
            )
        })?;

    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut fb_ctx = FunctionBuilderContext::new();
    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        builder.seal_block(entry);

        // เตรียม `testing.T` 8 ไบต์สำหรับส่งเข้าพารามิเตอร์ `inout t testing.T`
        let t_slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            8,
            align_shift(8),
        ));
        let t_ptr = builder.ins().stack_addr(ptr_ty, t_slot, 0);
        let zero64 = builder.ins().iconst(types::I64, 0);
        builder.ins().store(MemFlags::new(), zero64, t_ptr, 0);

        let callee = module.declare_func_in_func(test_cl_id, builder.func);
        match test_ret {
            IrType::Void => {
                let _ = builder.ins().call(callee, &[t_ptr]);
                let zero = builder.ins().iconst(types::I32, 0);
                builder.ins().return_(&[zero]);
            }
            IrType::Result(rid) => {
                let Some(res) = ir.results().get(rid.0 as usize) else {
                    return Err(backend_err(
                        ir.span(),
                        format!("invalid test result id {}", rid.0),
                        format!("ไม่พบ result id {} ของฟังก์ชันเทสต์", rid.0),
                    ));
                };
                let ss = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size.max(1),
                    align_shift(res.align),
                ));
                let sret = builder.ins().stack_addr(ptr_ty, ss, 0);
                let _ = builder.ins().call(callee, &[sret, t_ptr]);
                let tag = builder.ins().load(types::I8, MemFlags::new(), sret, 0);
                let code = builder.ins().uextend(types::I32, tag);
                builder.ins().return_(&[code]);
            }
            other => {
                return Err(backend_err(
                    ir.span(),
                    format!("unsupported test return type: `{other:?}`"),
                    format!("ไม่รองรับชนิดคืนค่าของฟังก์ชันเทสต์: `{other:?}`"),
                ));
            }
        }
        builder.finalize();
    }

    module.define_function(wrapper_id, &mut ctx).map_err(|e| {
        backend_err(
            ir.span(),
            format!("failed to define test wrapper `{symbol_name}`: {e}"),
            format!("สร้าง test wrapper `{symbol_name}` ไม่สำเร็จ: {e}"),
        )
    })?;
    module.clear_context(&mut ctx);
    Ok(wrapper_id)
}

/// ค่าที่ผ่านการแปลงเป็น Cranelift IR แล้ว
#[derive(Debug, Clone, Copy)]
enum LoweredVal {
    Void,
    /// ค่า scalar หรือ pointer ไปยัง `StackSlot` ของ struct
    Scalar(ClValue),
    /// ค่า `str` เก็บเป็นคู่ `(ptr, len)`
    Str(ClValue, ClValue),
}

/// ID ของ runtime helpers ที่ module ต้อง declare แบบ `Linkage::Import`
struct RuntimeIds {
    panic: ClFuncId,
    panicked: ClFuncId,
    err_trace_clear: ClFuncId,
    err_trace_push: ClFuncId,
    str_eq: ClFuncId,
    dbg_i64: ClFuncId,
    dbg_u64: ClFuncId,
    dbg_f64: ClFuncId,
    dbg_bool: ClFuncId,
    dbg_str: ClFuncId,
    dbg_ptr: ClFuncId,
    dbg_struct: ClFuncId,
    arena_enter: ClFuncId,
    arena_alloc: ClFuncId,
    arena_copy_str: ClFuncId,
    arena_concat: ClFuncId,
    arena_exit: ClFuncId,
    slotmap_new: ClFuncId,
    slotmap_insert: ClFuncId,
    slotmap_remove: ClFuncId,
    slotmap_get: ClFuncId,
    slotmap_len: ClFuncId,
    slotmap_free: ClFuncId,
    test_fail: ClFuncId,
    trace_event: ClFuncId,
    text_byte_len: ClFuncId,
    text_cp_count: ClFuncId,
    text_grapheme_count: ClFuncId,
    text_grapheme_next: ClFuncId,
    text_nfc: ClFuncId,
    text_is_valid_utf8: ClFuncId,
    text_from_utf8: ClFuncId,
    io_print_scalar: ClFuncId,
    io_print: ClFuncId,
    io_println: ClFuncId,
    io_eprint: ClFuncId,
    io_read_line: ClFuncId,
    os_args: ClFuncId,
    os_getenv: ClFuncId,
    os_exit: ClFuncId,
    clock_now_ms: ClFuncId,
    net_tcp_connect: ClFuncId,
    fs_exists: ClFuncId,
    fs_read_dir: ClFuncId,
    fs_is_dir: ClFuncId,
    fs_create_dir: ClFuncId,
    fs_remove_file: ClFuncId,
    fs_remove_dir: ClFuncId,
    fs_rename: ClFuncId,
    fs_read_file: ClFuncId,
    fs_read_to_vec: ClFuncId,
    fs_write_file: ClFuncId,
    fs_append_file: ClFuncId,
    process_run: ClFuncId,
    process_capture: ClFuncId,
    fmt_append: ClFuncId,
    fmt_arena: ClFuncId,
    vec_new: ClFuncId,
    vec_push: ClFuncId,
    vec_append_text: ClFuncId,
    vec_get: ClFuncId,
    vec_pop: ClFuncId,
    vec_len: ClFuncId,
    vec_free: ClFuncId,
    map_new: ClFuncId,
    map_insert: ClFuncId,
    map_insert_word8: ClFuncId,
    map_get: ClFuncId,
    map_get_word8: ClFuncId,
    map_len: ClFuncId,
    map_free: ClFuncId,
    scope_enter: ClFuncId,
    scope_exit: ClFuncId,
    task_spawn: ClFuncId,
    task_join: ClFuncId,
    live_detach: ClFuncId,
    live_attach: ClFuncId,
    scope_is_cancelled: ClFuncId,
    scope_cancel: ClFuncId,
    chan_new: ClFuncId,
    chan_send: ClFuncId,
    chan_recv: ClFuncId,
    chan_close: ClFuncId,
    chan_free: ClFuncId,
}

/// คอมไพล์ทุกฟังก์ชันใน `IrModule<Verified>` ลง `module` (ใช้ร่วมกันทั้ง JIT และ Object)
pub(crate) fn lower_module<M: Module, F>(
    module: &mut M,
    ir: &IrModule<Verified>,
    is_jit: bool,
    mut on_defined: F,
) -> Result<BTreeMap<FuncId, ClFuncId>, Box<Diagnostic>>
where
    F: FnMut(ClFuncId, &Context, &str),
{
    let ptr_ty = module.target_config().pointer_type();
    let rt = declare_runtime_helpers(module, ptr_ty, ir.span())?;

    // สร้าง rodata cache สำหรับข้อความ string literal และข้อมูล panic/dbg
    let mut rodata_cache: BTreeMap<Vec<u8>, DataId> = BTreeMap::new();
    let mut string_data_ids: Vec<(DataId, u64)> = Vec::with_capacity(ir.strings().len());
    for s in ir.strings() {
        let mut bytes = s.as_bytes().to_vec();
        let len = bytes.len() as u64;
        // เติม NUL ท้ายเสมอเพื่อให้ส่งตรงเข้า C ABI (`puts`/`printf`) ได้
        bytes.push(0);
        let id = intern_rodata(module, &mut rodata_cache, bytes, ir.span())?;
        string_data_ids.push((id, len));
    }

    // ประกาศ extern "C" ทั้งหมด
    let mut extern_ids: BTreeMap<ExternId, ClFuncId> = BTreeMap::new();
    for ext in ir.externs() {
        let sig = build_extern_sig(module, ext, ptr_ty)?;
        let cl_id = module
            .declare_function(&ext.name, Linkage::Import, &sig)
            .map_err(|e| {
                backend_err(
                    &ext.span,
                    format!("failed to declare extern `{}`: {e}", ext.name),
                    format!("ประกาศ extern `{}` ไม่สำเร็จ: {e}", ext.name),
                )
            })?;
        extern_ids.insert(ext.id, cl_id);
    }

    // ประกาศฟังก์ชัน Vex ทั้งหมดด้วยชื่อ mangle เพื่อรองรับชื่อภาษาไทยและกันชนกับ libc
    let mut func_ids: BTreeMap<FuncId, ClFuncId> = BTreeMap::new();
    for func in ir.functions() {
        let sig = build_vex_sig(module, func, ptr_ty);
        let sym_name = format!("__vex_fn_{}", func.id.0);
        let cl_id = module
            .declare_function(&sym_name, Linkage::Local, &sig)
            .map_err(|e| {
                backend_err(
                    &func.span,
                    format!("failed to declare function `{}`: {e}", func.name),
                    format!("ประกาศฟังก์ชัน `{}` ไม่สำเร็จ: {e}", func.name),
                )
            })?;
        func_ids.insert(func.id, cl_id);
    }

    // แปลง body ของแต่ละฟังก์ชัน
    let mut fb_ctx = FunctionBuilderContext::new();
    for func in ir.functions() {
        let Some(&cl_id) = func_ids.get(&func.id) else {
            continue;
        };
        let mut ctx = module.make_context();
        ctx.func.signature = build_vex_sig(module, func, ptr_ty);

        {
            let mut fl = FnLowerer {
                module,
                ir,
                func,
                ptr_ty,
                is_jit,
                rt: &rt,
                rodata_cache: &mut rodata_cache,
                string_data_ids: &string_data_ids,
                extern_ids: &extern_ids,
                func_ids: &func_ids,
                builder: FunctionBuilder::new(&mut ctx.func, &mut fb_ctx),
                blocks: BTreeMap::new(),
                slots: BTreeMap::new(),
                reg_locals: BTreeMap::new(),
                values: BTreeMap::new(),
                int_consts: BTreeMap::new(),
                sret_ptr: None,
                in_bounds: false,
            };
            fl.lower_body()?;
            fl.builder.finalize();
        }

        define_aligned(module, cl_id, &mut ctx).map_err(|e| {
            backend_err(
                &func.span,
                format!("failed to compile function `{}`: {e}", func.name),
                format!("คอมไพล์ฟังก์ชัน `{}` ไม่สำเร็จ: {e}", func.name),
            )
        })?;
        on_defined(cl_id, &ctx, &func.span.file);
        module.clear_context(&mut ctx);
    }

    Ok(func_ids)
}

/// `Module::define_function` วางฟังก์ชันติดกันโดยไม่จัดแนว ลูปเดียวกันจึงเร็วช้าต่างกันได้ตามขนาดของฟังก์ชันก่อนหน้า
///
/// ต้องเท่ากับ cache line เพราะความเร็วของลูปขึ้นกับตำแหน่งภายใน 64 ไบต์ ค่าที่เล็กกว่ายังเลื่อนได้
const FUNCTION_ALIGN: u64 = 64;

fn define_aligned<M: Module>(
    module: &mut M,
    id: ClFuncId,
    ctx: &mut Context,
) -> Result<(), Box<ModuleError>> {
    let code = ctx
        .compile(module.isa(), &mut ControlPlane::default())
        .map_err(|e| Box::new(e.into()))?;
    let align = FUNCTION_ALIGN.max(u64::from(code.buffer.alignment));
    let (bytes, relocs) = (code.code_buffer().to_vec(), code.buffer.relocs().to_vec());
    module
        .define_function_bytes(id, &ctx.func, align, &bytes, &relocs)
        .map_err(Box::new)
}

/// อาร์กิวเมนต์ `u8` ของฟังก์ชันใน `rt/vexrt.zig`; LLVM ถือว่าผู้เรียกล้างบิตบนให้แล้ว
fn byte_param() -> AbiParam {
    AbiParam::new(types::I8).uext()
}

/// รหัสชนิดที่ `formatScalar` ใน `rt/vexrt.zig` ใช้
const fn text_kind_code(kind: TextKind) -> i64 {
    match kind {
        TextKind::Int { signed: false } => 0,
        TextKind::Int { signed: true } => 1,
        TextKind::Bool => 2,
        TextKind::Float { single: false } => 3,
        TextKind::Float { single: true } => 4,
        TextKind::Str => 5,
    }
}

/// แปลง `IrType` ที่เป็นค่า scalar ตัวเดียวเป็น Cranelift type (คืน `None` สำหรับ aggregate/void)
fn scalar_cl_type(ty: IrType, ptr_ty: ClType) -> Option<ClType> {
    match ty {
        IrType::I8 | IrType::U8 | IrType::Bool => Some(types::I8),
        IrType::I16 | IrType::U16 => Some(types::I16),
        IrType::I32 | IrType::U32 => Some(types::I32),
        IrType::I64 | IrType::U64 => Some(types::I64),
        IrType::Isize | IrType::Usize | IrType::Ptr => Some(ptr_ty),
        IrType::F32 => Some(types::F32),
        IrType::F64 => Some(types::F64),
        IrType::Void
        | IrType::Str
        | IrType::Slice
        | IrType::Result(_)
        | IrType::Struct(_)
        | IrType::Enum(_) => None,
    }
}

/// คำนวณ `log2(align)` สำหรับ `MemFlags::with_log2_alignment`
fn align_shift(align: u32) -> u8 {
    let pow2 = align.max(1).next_power_of_two();
    pow2.trailing_zeros().min(u32::from(u8::MAX)) as u8
}

/// สร้าง Cranelift `Signature` ของฟังก์ชัน Vex (ขยาย aggregate เป็น pointer/multi-value ตาม ABI)
fn build_vex_sig<M: Module>(module: &M, func: &IrFunction, ptr_ty: ClType) -> Signature {
    let mut sig = module.make_signature();
    // กรณีคืน Struct หรือ Result ใช้ hidden sret pointer เป็นพารามิเตอร์ตัวแรก
    if matches!(
        func.ret,
        IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_)
    ) {
        sig.params.push(AbiParam::new(ptr_ty));
    }
    for p in &func.params {
        match p.ty {
            IrType::Void => {}
            IrType::Str | IrType::Slice => {
                sig.params.push(AbiParam::new(ptr_ty));
                sig.params.push(AbiParam::new(ptr_ty));
            }
            IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_) => {
                sig.params.push(AbiParam::new(ptr_ty))
            }
            other => {
                if let Some(cl_ty) = scalar_cl_type(other, ptr_ty) {
                    sig.params.push(AbiParam::new(cl_ty));
                }
            }
        }
    }
    match func.ret {
        IrType::Void | IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_) => {}
        IrType::Str | IrType::Slice => {
            sig.returns.push(AbiParam::new(ptr_ty));
            sig.returns.push(AbiParam::new(ptr_ty));
        }
        other => {
            if let Some(cl_ty) = scalar_cl_type(other, ptr_ty) {
                sig.returns.push(AbiParam::new(cl_ty));
            }
        }
    }
    sig
}

/// สร้าง Cranelift `Signature` ของฟังก์ชัน `extern "C"` (รองรับ C calling convention และ variadic)
fn build_extern_sig<M: Module>(
    module: &M,
    ext: &vex_ir::IrExternFn,
    ptr_ty: ClType,
) -> Result<Signature, Box<Diagnostic>> {
    let mut sig = module.make_signature();
    for &p in &ext.params {
        let Some(cl_ty) = scalar_cl_type(p, ptr_ty) else {
            return Err(backend_err(
                &ext.span,
                format!(
                    "extern \"C\" function `{}` uses unsupported aggregate parameter type `{p:?}`",
                    ext.name
                ),
                format!(
                    "ฟังก์ชัน extern \"C\" `{}` ใช้ชนิดพารามิเตอร์แบบ aggregate ที่ยังไม่รองรับ: `{p:?}`",
                    ext.name
                ),
            ));
        };
        sig.params.push(AbiParam::new(cl_ty));
    }
    if ext.ret != IrType::Void {
        let Some(cl_ty) = scalar_cl_type(ext.ret, ptr_ty) else {
            return Err(backend_err(
                &ext.span,
                format!(
                    "extern \"C\" function `{}` uses unsupported aggregate return type `{:?}`",
                    ext.name, ext.ret
                ),
                format!(
                    "ฟังก์ชัน extern \"C\" `{}` ใช้ชนิดคืนค่าแบบ aggregate ที่ยังไม่รองรับ: `{:?}`",
                    ext.name, ext.ret
                ),
            ));
        };
        sig.returns.push(AbiParam::new(cl_ty));
    }
    Ok(sig)
}

/// ประกาศสัญลักษณ์ runtime helper (`__vex_*`) ทั้งหมดลงใน `module`
fn declare_runtime_helpers<M: Module>(
    module: &mut M,
    ptr_ty: ClType,
    span: &Span,
) -> Result<RuntimeIds, Box<Diagnostic>> {
    let decl = |module: &mut M, name: &str, sig: &Signature| -> Result<ClFuncId, Box<Diagnostic>> {
        module
            .declare_function(name, Linkage::Import, sig)
            .map_err(|e| {
                backend_err(
                    span,
                    format!("failed to declare runtime helper `{name}`: {e}"),
                    format!("ประกาศ runtime helper `{name}` ไม่สำเร็จ: {e}"),
                )
            })
    };

    let mut panic_sig = module.make_signature();
    for _ in 0..4 {
        panic_sig.params.push(AbiParam::new(ptr_ty));
        panic_sig.params.push(AbiParam::new(types::I64));
    }
    panic_sig.params.push(AbiParam::new(types::I32)); // line
    panic_sig.params.push(AbiParam::new(types::I32)); // col
    panic_sig.params.push(AbiParam::new(types::I64)); // byte_start
    panic_sig.params.push(AbiParam::new(types::I64)); // byte_end

    let mut panicked_sig = module.make_signature();
    panicked_sig.returns.push(AbiParam::new(types::I8));

    let mut str_eq_sig = module.make_signature();
    str_eq_sig.params.push(AbiParam::new(ptr_ty));
    str_eq_sig.params.push(AbiParam::new(types::I64));
    str_eq_sig.params.push(AbiParam::new(ptr_ty));
    str_eq_sig.params.push(AbiParam::new(types::I64));
    str_eq_sig.returns.push(AbiParam::new(types::I8));

    let make_dbg_sig = |module: &M, extras: &[ClType]| -> Signature {
        let mut s = module.make_signature();
        s.params.push(AbiParam::new(ptr_ty)); // file_ptr
        s.params.push(AbiParam::new(types::I64)); // file_len
        s.params.push(AbiParam::new(types::I32)); // line
        s.params.push(AbiParam::new(types::I32)); // col
        s.params.push(AbiParam::new(ptr_ty)); // label_ptr
        s.params.push(AbiParam::new(types::I64)); // label_len
        s.params.push(AbiParam::new(ptr_ty)); // ty_ptr
        s.params.push(AbiParam::new(types::I64)); // ty_len
        for &t in extras {
            s.params.push(if t == types::I8 {
                byte_param()
            } else {
                AbiParam::new(t)
            });
        }
        s
    };

    let err_trace_clear_sig = module.make_signature();
    let mut err_trace_push_sig = module.make_signature();
    err_trace_push_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    err_trace_push_sig.params.push(AbiParam::new(types::I64)); // file_len
    err_trace_push_sig.params.push(AbiParam::new(types::I32)); // line
    err_trace_push_sig.params.push(AbiParam::new(types::I32)); // col
    err_trace_push_sig.params.push(byte_param()); // kind (0 = Err, 1 = ?)

    let mut arena_enter_sig = module.make_signature();
    arena_enter_sig.params.push(AbiParam::new(types::I32)); // region_id
    arena_enter_sig.params.push(AbiParam::new(types::I64)); // cap
    arena_enter_sig.params.push(byte_param()); // zero_on_free
    arena_enter_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    arena_enter_sig.params.push(AbiParam::new(types::I64)); // file_len
    arena_enter_sig.params.push(AbiParam::new(types::I32)); // line
    arena_enter_sig.params.push(AbiParam::new(types::I32)); // col
    arena_enter_sig.returns.push(AbiParam::new(ptr_ty));

    let mut arena_alloc_sig = module.make_signature();
    arena_alloc_sig.params.push(AbiParam::new(ptr_ty)); // handle
    arena_alloc_sig.params.push(AbiParam::new(types::I64)); // count
    arena_alloc_sig.params.push(AbiParam::new(types::I64)); // elem_size
    arena_alloc_sig.params.push(AbiParam::new(types::I64)); // elem_align
    arena_alloc_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    arena_alloc_sig.params.push(AbiParam::new(types::I64)); // file_len
    arena_alloc_sig.params.push(AbiParam::new(types::I32)); // line
    arena_alloc_sig.params.push(AbiParam::new(types::I32)); // col
    arena_alloc_sig.returns.push(AbiParam::new(ptr_ty));

    let mut arena_copy_str_sig = module.make_signature();
    arena_copy_str_sig.params.push(AbiParam::new(ptr_ty)); // handle
    arena_copy_str_sig.params.push(AbiParam::new(ptr_ty)); // src_ptr
    arena_copy_str_sig.params.push(AbiParam::new(types::I64)); // src_len
    arena_copy_str_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    arena_copy_str_sig.params.push(AbiParam::new(types::I64)); // file_len
    arena_copy_str_sig.params.push(AbiParam::new(types::I32)); // line
    arena_copy_str_sig.params.push(AbiParam::new(types::I32)); // col
    arena_copy_str_sig.returns.push(AbiParam::new(ptr_ty));

    let mut arena_concat_sig = module.make_signature();
    arena_concat_sig.params.push(AbiParam::new(ptr_ty)); // handle
    arena_concat_sig.params.push(AbiParam::new(ptr_ty)); // parts
    arena_concat_sig.params.push(AbiParam::new(types::I64)); // count
    arena_concat_sig.params.push(AbiParam::new(ptr_ty)); // out_len
    arena_concat_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    arena_concat_sig.params.push(AbiParam::new(types::I64)); // file_len
    arena_concat_sig.params.push(AbiParam::new(types::I32)); // line
    arena_concat_sig.params.push(AbiParam::new(types::I32)); // col
    arena_concat_sig.returns.push(AbiParam::new(ptr_ty));

    let mut arena_exit_sig = module.make_signature();
    arena_exit_sig.params.push(AbiParam::new(ptr_ty)); // handle
    arena_exit_sig.params.push(AbiParam::new(types::I32)); // region_id
    arena_exit_sig.params.push(byte_param()); // zero_on_free
    arena_exit_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    arena_exit_sig.params.push(AbiParam::new(types::I64)); // file_len
    arena_exit_sig.params.push(AbiParam::new(types::I32)); // line
    arena_exit_sig.params.push(AbiParam::new(types::I32)); // col

    let mut sm_new_sig = module.make_signature();
    sm_new_sig.params.push(AbiParam::new(types::I64)); // cap
    sm_new_sig.params.push(AbiParam::new(types::I64)); // elem_size
    sm_new_sig.params.push(AbiParam::new(types::I64)); // elem_align
    sm_new_sig.params.push(byte_param()); // zero_on_free
    sm_new_sig.returns.push(AbiParam::new(ptr_ty));

    let mut sm_insert_sig = module.make_signature();
    sm_insert_sig.params.push(AbiParam::new(ptr_ty)); // map
    sm_insert_sig.params.push(AbiParam::new(ptr_ty)); // val_ptr
    sm_insert_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    sm_insert_sig.params.push(AbiParam::new(types::I64)); // file_len
    sm_insert_sig.params.push(AbiParam::new(types::I32)); // line
    sm_insert_sig.params.push(AbiParam::new(types::I32)); // col
    sm_insert_sig.returns.push(AbiParam::new(types::I64));

    let mut sm_remove_sig = module.make_signature();
    sm_remove_sig.params.push(AbiParam::new(ptr_ty)); // map
    sm_remove_sig.params.push(AbiParam::new(types::I64)); // handle
    sm_remove_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    sm_remove_sig.params.push(AbiParam::new(types::I64)); // file_len
    sm_remove_sig.params.push(AbiParam::new(types::I32)); // line
    sm_remove_sig.params.push(AbiParam::new(types::I32)); // col
    sm_remove_sig.returns.push(AbiParam::new(types::I8));

    let mut sm_get_sig = module.make_signature();
    sm_get_sig.params.push(AbiParam::new(ptr_ty)); // map
    sm_get_sig.params.push(AbiParam::new(types::I64)); // handle
    sm_get_sig.params.push(AbiParam::new(ptr_ty)); // out_ptr
    sm_get_sig.params.push(byte_param()); // is_dev
    sm_get_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    sm_get_sig.params.push(AbiParam::new(types::I64)); // file_len
    sm_get_sig.params.push(AbiParam::new(types::I32)); // line
    sm_get_sig.params.push(AbiParam::new(types::I32)); // col
    sm_get_sig.params.push(AbiParam::new(types::I64)); // byte_start
    sm_get_sig.params.push(AbiParam::new(types::I64)); // byte_end
    sm_get_sig.returns.push(AbiParam::new(types::I8));

    let mut sm_len_sig = module.make_signature();
    sm_len_sig.params.push(AbiParam::new(ptr_ty)); // map
    sm_len_sig.returns.push(AbiParam::new(types::I64));

    let mut sm_free_sig = module.make_signature();
    sm_free_sig.params.push(AbiParam::new(ptr_ty)); // map

    let mut test_fail_sig = module.make_signature();
    test_fail_sig.params.push(AbiParam::new(ptr_ty)); // msg_ptr
    test_fail_sig.params.push(AbiParam::new(types::I64)); // msg_len
    test_fail_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    test_fail_sig.params.push(AbiParam::new(types::I64)); // file_len
    test_fail_sig.params.push(AbiParam::new(types::I32)); // line
    test_fail_sig.params.push(AbiParam::new(types::I32)); // col

    let mut trace_event_sig = module.make_signature();
    trace_event_sig.params.push(byte_param()); // kind
    trace_event_sig.params.push(AbiParam::new(ptr_ty)); // func_ptr
    trace_event_sig.params.push(AbiParam::new(types::I64)); // func_len
    trace_event_sig.params.push(AbiParam::new(types::I32)); // block_id
    trace_event_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    trace_event_sig.params.push(AbiParam::new(types::I64)); // file_len
    trace_event_sig.params.push(AbiParam::new(types::I32)); // line
    trace_event_sig.params.push(AbiParam::new(types::I32)); // col

    let make_str_to_u64 = |m: &mut M| {
        let mut sig = m.make_signature();
        sig.params.push(AbiParam::new(ptr_ty));
        sig.params.push(AbiParam::new(types::I64));
        sig.returns.push(AbiParam::new(types::I64));
        sig
    };
    let make_str_void = |m: &mut M| {
        let mut sig = m.make_signature();
        sig.params.push(AbiParam::new(ptr_ty));
        sig.params.push(AbiParam::new(types::I64));
        sig
    };
    let make_str_to_u8 = |m: &mut M| {
        let mut sig = m.make_signature();
        sig.params.push(AbiParam::new(ptr_ty));
        sig.params.push(AbiParam::new(types::I64));
        sig.returns.push(AbiParam::new(types::I8));
        sig
    };
    let mut text_gn_sig = module.make_signature();
    text_gn_sig.params.push(AbiParam::new(ptr_ty));
    text_gn_sig.params.push(AbiParam::new(types::I64));
    text_gn_sig.params.push(AbiParam::new(types::I64));
    text_gn_sig.returns.push(AbiParam::new(types::I64));

    let mut text_nfc_sig = module.make_signature();
    text_nfc_sig.params.push(AbiParam::new(ptr_ty));
    text_nfc_sig.params.push(AbiParam::new(types::I64));
    text_nfc_sig.params.push(AbiParam::new(ptr_ty));
    text_nfc_sig.params.push(AbiParam::new(ptr_ty));

    let mut from_utf8_sig = module.make_signature();
    from_utf8_sig.params.push(AbiParam::new(ptr_ty)); // arena handle
    from_utf8_sig.params.push(AbiParam::new(ptr_ty)); // buf ptr
    from_utf8_sig.params.push(AbiParam::new(types::I64)); // buf len
    from_utf8_sig.params.push(AbiParam::new(types::I64)); // start
    from_utf8_sig.params.push(AbiParam::new(types::I64)); // end
    from_utf8_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    from_utf8_sig.params.push(AbiParam::new(types::I64)); // file_len
    from_utf8_sig.params.push(AbiParam::new(types::I32)); // line
    from_utf8_sig.params.push(AbiParam::new(types::I32)); // col
    from_utf8_sig.params.push(AbiParam::new(ptr_ty)); // out_ptr
    from_utf8_sig.params.push(AbiParam::new(ptr_ty)); // out_len
    from_utf8_sig.returns.push(AbiParam::new(types::I8));

    let mut print_scalar_sig = module.make_signature();
    print_scalar_sig.params.push(AbiParam::new(types::I64)); // bits
    print_scalar_sig.params.push(byte_param()); // kind
    print_scalar_sig.params.push(byte_param()); // to_stderr

    let mut out_pair_ret_u8_sig = module.make_signature();
    out_pair_ret_u8_sig.params.push(AbiParam::new(ptr_ty));
    out_pair_ret_u8_sig.params.push(AbiParam::new(ptr_ty));
    out_pair_ret_u8_sig.returns.push(AbiParam::new(types::I8));

    let mut str_out_pair_u8_sig = module.make_signature();
    str_out_pair_u8_sig.params.push(AbiParam::new(ptr_ty));
    str_out_pair_u8_sig.params.push(AbiParam::new(types::I64));
    str_out_pair_u8_sig.params.push(AbiParam::new(ptr_ty));
    str_out_pair_u8_sig.params.push(AbiParam::new(ptr_ty));
    str_out_pair_u8_sig.returns.push(AbiParam::new(types::I8));

    // `(path, len, out) -> tag`
    let mut fs_path_sig = module.make_signature();
    fs_path_sig.params.push(AbiParam::new(ptr_ty));
    fs_path_sig.params.push(AbiParam::new(types::I64));
    fs_path_sig.params.push(AbiParam::new(ptr_ty));
    fs_path_sig.returns.push(AbiParam::new(types::I8));

    // `(path, len, data, data_len, out) -> tag`
    let mut fs_read_dir_sig = module.make_signature();
    fs_read_dir_sig.params.push(AbiParam::new(ptr_ty)); // arena handle
    fs_read_dir_sig.params.push(AbiParam::new(ptr_ty)); // path ptr
    fs_read_dir_sig.params.push(AbiParam::new(types::I64)); // path len
    fs_read_dir_sig.params.push(AbiParam::new(ptr_ty)); // names
    fs_read_dir_sig.params.push(AbiParam::new(ptr_ty)); // file_ptr
    fs_read_dir_sig.params.push(AbiParam::new(types::I64)); // file_len
    fs_read_dir_sig.params.push(AbiParam::new(types::I32)); // line
    fs_read_dir_sig.params.push(AbiParam::new(types::I32)); // col
    fs_read_dir_sig.params.push(AbiParam::new(ptr_ty)); // out
    fs_read_dir_sig.returns.push(AbiParam::new(types::I8));
    let mut fs_data_sig = module.make_signature();
    fs_data_sig.params.push(AbiParam::new(ptr_ty));
    fs_data_sig.params.push(AbiParam::new(types::I64));
    fs_data_sig.params.push(AbiParam::new(ptr_ty));
    fs_data_sig.params.push(AbiParam::new(types::I64));
    fs_data_sig.params.push(AbiParam::new(ptr_ty));
    fs_data_sig.returns.push(AbiParam::new(types::I8));

    let mut fs_read_to_vec_sig = module.make_signature();
    fs_read_to_vec_sig.params.push(AbiParam::new(ptr_ty));
    fs_read_to_vec_sig.params.push(AbiParam::new(types::I64));
    fs_read_to_vec_sig.params.push(AbiParam::new(ptr_ty));
    fs_read_to_vec_sig.params.push(AbiParam::new(types::I64));
    fs_read_to_vec_sig.params.push(AbiParam::new(ptr_ty));
    fs_read_to_vec_sig.returns.push(AbiParam::new(types::I8));

    let mut process_run_sig = module.make_signature();
    process_run_sig.params.push(byte_param());
    process_run_sig.params.push(AbiParam::new(ptr_ty));
    process_run_sig.params.push(AbiParam::new(types::I64));
    process_run_sig.params.push(AbiParam::new(ptr_ty));
    process_run_sig.params.push(AbiParam::new(types::I64));
    process_run_sig.params.push(AbiParam::new(ptr_ty));
    process_run_sig.returns.push(AbiParam::new(types::I8));

    let mut process_capture_sig = module.make_signature();
    process_capture_sig.params.push(byte_param());
    process_capture_sig.params.push(AbiParam::new(ptr_ty));
    process_capture_sig.params.push(AbiParam::new(types::I64));
    process_capture_sig.params.push(AbiParam::new(ptr_ty));
    process_capture_sig.params.push(AbiParam::new(types::I64));
    process_capture_sig.params.push(AbiParam::new(ptr_ty));
    process_capture_sig.params.push(AbiParam::new(ptr_ty));
    process_capture_sig.params.push(AbiParam::new(types::I64));
    process_capture_sig.params.push(AbiParam::new(ptr_ty));
    process_capture_sig.returns.push(AbiParam::new(types::I8));

    let mut fmt_append_sig = module.make_signature();
    fmt_append_sig.params.push(AbiParam::new(ptr_ty));
    fmt_append_sig.params.push(byte_param());
    fmt_append_sig.params.push(AbiParam::new(types::I64));
    fmt_append_sig.params.push(AbiParam::new(types::I64));
    fmt_append_sig.returns.push(AbiParam::new(types::I8));

    let mut fmt_arena_sig = module.make_signature();
    fmt_arena_sig.params.push(AbiParam::new(ptr_ty));
    fmt_arena_sig.params.push(byte_param());
    fmt_arena_sig.params.push(AbiParam::new(types::I64));
    fmt_arena_sig.params.push(AbiParam::new(types::I64));
    fmt_arena_sig.params.push(AbiParam::new(ptr_ty));
    fmt_arena_sig.params.push(AbiParam::new(ptr_ty));
    fmt_arena_sig.params.push(AbiParam::new(types::I64));
    fmt_arena_sig.params.push(AbiParam::new(types::I32));
    fmt_arena_sig.params.push(AbiParam::new(types::I32));
    fmt_arena_sig.returns.push(AbiParam::new(ptr_ty));

    let mut str_out_pair_i32_sig = module.make_signature();
    str_out_pair_i32_sig.params.push(AbiParam::new(ptr_ty));
    str_out_pair_i32_sig.params.push(AbiParam::new(types::I64));
    str_out_pair_i32_sig.params.push(AbiParam::new(ptr_ty));
    str_out_pair_i32_sig.params.push(AbiParam::new(ptr_ty));
    str_out_pair_i32_sig.returns.push(AbiParam::new(types::I32));

    let mut exit_sig = module.make_signature();
    exit_sig.params.push(AbiParam::new(types::I32));

    let mut clock_sig = module.make_signature();
    clock_sig.returns.push(AbiParam::new(types::I64));

    let mut vec_new_sig = module.make_signature();
    vec_new_sig.params.push(AbiParam::new(types::I64));
    vec_new_sig.params.push(AbiParam::new(types::I64));
    vec_new_sig.params.push(AbiParam::new(types::I64));
    vec_new_sig.returns.push(AbiParam::new(ptr_ty));

    let mut vec_push_sig = module.make_signature();
    vec_push_sig.params.push(AbiParam::new(ptr_ty));
    vec_push_sig.params.push(AbiParam::new(ptr_ty));
    vec_push_sig.returns.push(AbiParam::new(types::I8));

    let mut vec_append_text_sig = module.make_signature();
    vec_append_text_sig.params.push(AbiParam::new(ptr_ty)); // vec
    vec_append_text_sig.params.push(AbiParam::new(ptr_ty)); // parts
    vec_append_text_sig.params.push(AbiParam::new(types::I64)); // count
    vec_append_text_sig.returns.push(AbiParam::new(types::I8));

    let mut vec_get_sig = module.make_signature();
    vec_get_sig.params.push(AbiParam::new(ptr_ty));
    vec_get_sig.params.push(AbiParam::new(types::I64));
    vec_get_sig.params.push(AbiParam::new(ptr_ty));
    vec_get_sig.returns.push(AbiParam::new(types::I8));
    let mut vec_pop_sig = module.make_signature();
    vec_pop_sig.params.push(AbiParam::new(ptr_ty));
    vec_pop_sig.params.push(AbiParam::new(ptr_ty));
    vec_pop_sig.returns.push(AbiParam::new(types::I8));

    let mut ptr_to_u64_sig = module.make_signature();
    ptr_to_u64_sig.params.push(AbiParam::new(ptr_ty));
    ptr_to_u64_sig.returns.push(AbiParam::new(types::I64));

    let mut ptr_void_sig = module.make_signature();
    ptr_void_sig.params.push(AbiParam::new(ptr_ty));

    let mut scope_enter_sig = module.make_signature();
    scope_enter_sig.returns.push(AbiParam::new(ptr_ty));

    let mut ptr_u8_void_sig = module.make_signature();
    ptr_u8_void_sig.params.push(AbiParam::new(ptr_ty));
    ptr_u8_void_sig.params.push(AbiParam::new(types::I8));

    let mut task_spawn_sig = module.make_signature();
    task_spawn_sig.params.push(AbiParam::new(ptr_ty));
    task_spawn_sig.params.push(AbiParam::new(ptr_ty));
    task_spawn_sig.params.push(AbiParam::new(ptr_ty));
    task_spawn_sig.params.push(AbiParam::new(ptr_ty));
    task_spawn_sig.params.push(AbiParam::new(types::I64));
    task_spawn_sig.params.push(AbiParam::new(types::I64));
    task_spawn_sig.params.push(AbiParam::new(types::I64));
    task_spawn_sig.returns.push(AbiParam::new(ptr_ty));

    let mut ptr_to_u8_sig = module.make_signature();
    ptr_to_u8_sig.params.push(AbiParam::new(ptr_ty));
    ptr_to_u8_sig.returns.push(AbiParam::new(types::I8));

    let mut chan_new_sig = module.make_signature();
    chan_new_sig.params.push(AbiParam::new(types::I64));
    chan_new_sig.params.push(AbiParam::new(types::I64));
    chan_new_sig.params.push(AbiParam::new(types::I64));
    chan_new_sig.params.push(AbiParam::new(ptr_ty));
    chan_new_sig.returns.push(AbiParam::new(ptr_ty));

    let mut chan_send_sig = module.make_signature();
    chan_send_sig.params.push(AbiParam::new(ptr_ty));
    chan_send_sig.params.push(AbiParam::new(ptr_ty));
    chan_send_sig.params.push(AbiParam::new(ptr_ty));
    chan_send_sig.returns.push(AbiParam::new(types::I8));

    let mut chan_recv_sig = module.make_signature();
    chan_recv_sig.params.push(AbiParam::new(ptr_ty));
    chan_recv_sig.params.push(AbiParam::new(ptr_ty));
    chan_recv_sig.returns.push(AbiParam::new(types::I8));

    let mut task_join_sig = module.make_signature();
    task_join_sig.params.push(AbiParam::new(ptr_ty));
    task_join_sig.params.push(AbiParam::new(ptr_ty));
    task_join_sig.params.push(AbiParam::new(types::I64));

    let mut map_new_sig = module.make_signature();
    map_new_sig.params.push(AbiParam::new(types::I64));
    map_new_sig.params.push(byte_param());
    map_new_sig.params.push(AbiParam::new(types::I64));
    map_new_sig.params.push(AbiParam::new(types::I64));
    map_new_sig.params.push(AbiParam::new(types::I64));
    map_new_sig.returns.push(AbiParam::new(ptr_ty));

    let mut map_insert_sig = module.make_signature();
    map_insert_sig.params.push(AbiParam::new(ptr_ty));
    map_insert_sig.params.push(AbiParam::new(ptr_ty));
    map_insert_sig.params.push(AbiParam::new(ptr_ty));
    map_insert_sig.returns.push(AbiParam::new(types::I8));

    let mut map_insert_word8_sig = module.make_signature();
    map_insert_word8_sig.params.push(AbiParam::new(ptr_ty));
    map_insert_word8_sig.params.push(AbiParam::new(types::I64));
    map_insert_word8_sig.params.push(AbiParam::new(ptr_ty));
    map_insert_word8_sig.returns.push(AbiParam::new(types::I8));

    let mut map_get_sig = module.make_signature();
    map_get_sig.params.push(AbiParam::new(ptr_ty));
    map_get_sig.params.push(AbiParam::new(ptr_ty));
    map_get_sig.params.push(AbiParam::new(ptr_ty));
    map_get_sig.returns.push(AbiParam::new(types::I8));

    let mut map_get_word8_sig = module.make_signature();
    map_get_word8_sig.params.push(AbiParam::new(ptr_ty));
    map_get_word8_sig.params.push(AbiParam::new(types::I64));
    map_get_word8_sig.params.push(AbiParam::new(ptr_ty));
    map_get_word8_sig.returns.push(AbiParam::new(types::I8));

    let str_u64 = make_str_to_u64(module);
    let str_void = make_str_void(module);
    let str_u8 = make_str_to_u8(module);

    Ok(RuntimeIds {
        panic: decl(module, "__vex_panic", &panic_sig)?,
        panicked: decl(module, "__vex_panicked", &panicked_sig)?,
        err_trace_clear: decl(module, "__vex_err_trace_clear", &err_trace_clear_sig)?,
        err_trace_push: decl(module, "__vex_err_trace_push", &err_trace_push_sig)?,
        str_eq: decl(module, "__vex_str_eq", &str_eq_sig)?,
        dbg_i64: decl(
            module,
            "__vex_dbg_i64",
            &make_dbg_sig(module, &[types::I64]),
        )?,
        dbg_u64: decl(
            module,
            "__vex_dbg_u64",
            &make_dbg_sig(module, &[types::I64]),
        )?,
        dbg_f64: decl(
            module,
            "__vex_dbg_f64",
            &make_dbg_sig(module, &[types::F64]),
        )?,
        dbg_bool: decl(
            module,
            "__vex_dbg_bool",
            &make_dbg_sig(module, &[types::I8]),
        )?,
        dbg_str: decl(
            module,
            "__vex_dbg_str",
            &make_dbg_sig(module, &[ptr_ty, types::I64]),
        )?,
        dbg_ptr: decl(
            module,
            "__vex_dbg_ptr",
            &make_dbg_sig(module, &[types::I64]),
        )?,
        dbg_struct: decl(module, "__vex_dbg_struct", &make_dbg_sig(module, &[]))?,
        arena_enter: decl(module, "__vex_arena_enter", &arena_enter_sig)?,
        arena_alloc: decl(module, "__vex_arena_alloc", &arena_alloc_sig)?,
        arena_concat: decl(module, "__vex_arena_concat", &arena_concat_sig)?,
        arena_copy_str: decl(module, "__vex_arena_copy_str", &arena_copy_str_sig)?,
        arena_exit: decl(module, "__vex_arena_exit", &arena_exit_sig)?,
        slotmap_new: decl(module, "__vex_slotmap_new", &sm_new_sig)?,
        slotmap_insert: decl(module, "__vex_slotmap_insert", &sm_insert_sig)?,
        slotmap_remove: decl(module, "__vex_slotmap_remove", &sm_remove_sig)?,
        slotmap_get: decl(module, "__vex_slotmap_get", &sm_get_sig)?,
        slotmap_len: decl(module, "__vex_slotmap_len", &sm_len_sig)?,
        slotmap_free: decl(module, "__vex_slotmap_free", &sm_free_sig)?,
        test_fail: decl(module, "__vex_test_fail", &test_fail_sig)?,
        trace_event: decl(module, "__vex_trace_event", &trace_event_sig)?,
        text_byte_len: decl(module, "__vex_text_byte_len", &str_u64)?,
        text_cp_count: decl(module, "__vex_text_cp_count", &str_u64)?,
        text_grapheme_count: decl(module, "__vex_text_grapheme_count", &str_u64)?,
        text_grapheme_next: decl(module, "__vex_text_grapheme_next", &text_gn_sig)?,
        text_nfc: decl(module, "__vex_text_nfc", &text_nfc_sig)?,
        text_is_valid_utf8: decl(module, "__vex_text_is_valid_utf8", &str_u8)?,
        text_from_utf8: decl(module, "__vex_text_from_utf8", &from_utf8_sig)?,
        io_print_scalar: decl(module, "__vex_io_print_scalar", &print_scalar_sig)?,
        io_print: decl(module, "__vex_io_print", &str_void)?,
        io_println: decl(module, "__vex_io_println", &str_void)?,
        io_eprint: decl(module, "__vex_io_eprint", &str_void)?,
        io_read_line: decl(module, "__vex_io_read_line", &out_pair_ret_u8_sig)?,
        os_args: decl(module, "__vex_os_args", &out_pair_ret_u8_sig)?,
        os_getenv: decl(module, "__vex_os_getenv", &str_out_pair_u8_sig)?,
        os_exit: decl(module, "__vex_os_exit", &exit_sig)?,
        clock_now_ms: decl(module, "__vex_clock_now_ms", &clock_sig)?,
        net_tcp_connect: decl(module, "__vex_net_tcp_connect", &str_out_pair_i32_sig)?,
        fs_read_dir: decl(module, "__vex_fs_read_dir", &fs_read_dir_sig)?,
        fs_exists: decl(module, "__vex_fs_exists", &fs_path_sig)?,
        fs_is_dir: decl(module, "__vex_fs_is_dir", &fs_path_sig)?,
        fs_create_dir: decl(module, "__vex_fs_create_dir", &fs_path_sig)?,
        fs_remove_file: decl(module, "__vex_fs_remove_file", &fs_path_sig)?,
        fs_remove_dir: decl(module, "__vex_fs_remove_dir", &fs_path_sig)?,
        fs_rename: decl(module, "__vex_fs_rename", &fs_data_sig)?,
        fs_read_file: decl(module, "__vex_fs_read_file", &fs_data_sig)?,
        fs_read_to_vec: decl(module, "__vex_fs_read_to_vec", &fs_read_to_vec_sig)?,
        fs_write_file: decl(module, "__vex_fs_write_file", &fs_data_sig)?,
        fs_append_file: decl(module, "__vex_fs_append_file", &fs_data_sig)?,
        process_run: decl(module, "__vex_process_run", &process_run_sig)?,
        process_capture: decl(module, "__vex_process_capture", &process_capture_sig)?,
        fmt_append: decl(module, "__vex_fmt_append", &fmt_append_sig)?,
        fmt_arena: decl(module, "__vex_fmt_arena", &fmt_arena_sig)?,
        vec_new: decl(module, "__vex_vec_new", &vec_new_sig)?,
        vec_push: decl(module, "__vex_vec_push", &vec_push_sig)?,
        vec_append_text: decl(module, "__vex_vec_append_text", &vec_append_text_sig)?,
        vec_get: decl(module, "__vex_vec_get", &vec_get_sig)?,
        vec_pop: decl(module, "__vex_vec_pop", &vec_pop_sig)?,
        vec_len: decl(module, "__vex_vec_len", &ptr_to_u64_sig)?,
        vec_free: decl(module, "__vex_vec_free", &ptr_void_sig)?,
        map_new: decl(module, "__vex_map_new", &map_new_sig)?,
        map_insert: decl(module, "__vex_map_insert", &map_insert_sig)?,
        map_insert_word8: decl(module, "__vex_map_insert_word8", &map_insert_word8_sig)?,
        map_get: decl(module, "__vex_map_get", &map_get_sig)?,
        map_get_word8: decl(module, "__vex_map_get_word8", &map_get_word8_sig)?,
        map_len: decl(module, "__vex_map_len", &ptr_to_u64_sig)?,
        map_free: decl(module, "__vex_map_free", &ptr_void_sig)?,
        scope_enter: decl(module, "__vex_scope_enter", &scope_enter_sig)?,
        scope_exit: decl(module, "__vex_scope_exit", &ptr_u8_void_sig)?,
        task_spawn: decl(module, "__vex_task_spawn", &task_spawn_sig)?,
        task_join: decl(module, "__vex_task_join", &task_join_sig)?,
        live_detach: decl(module, "__vex_live_detach", &ptr_u8_void_sig)?,
        live_attach: decl(module, "__vex_live_attach", &ptr_u8_void_sig)?,
        scope_is_cancelled: decl(module, "__vex_scope_is_cancelled", &ptr_to_u8_sig)?,
        scope_cancel: decl(module, "__vex_scope_cancel", &ptr_void_sig)?,
        chan_new: decl(module, "__vex_chan_new", &chan_new_sig)?,
        chan_send: decl(module, "__vex_chan_send", &chan_send_sig)?,
        chan_recv: decl(module, "__vex_chan_recv", &chan_recv_sig)?,
        chan_close: decl(module, "__vex_chan_close", &ptr_void_sig)?,
        chan_free: decl(module, "__vex_chan_free", &ptr_void_sig)?,
    })
}

/// ลงทะเบียน string literal หรือ byte slice คงที่ลง data section แบบไม่ซ้ำ
fn intern_rodata<M: Module>(
    module: &mut M,
    cache: &mut BTreeMap<Vec<u8>, DataId>,
    bytes: Vec<u8>,
    span: &Span,
) -> Result<DataId, Box<Diagnostic>> {
    if let Some(&id) = cache.get(&bytes) {
        return Ok(id);
    }
    let name = format!("__vex_rodata_{}", cache.len());
    let data_id = module
        .declare_data(&name, Linkage::Local, false, false)
        .map_err(|e| {
            backend_err(
                span,
                format!("failed to declare rodata `{name}`: {e}"),
                format!("ประกาศข้อมูลคงที่ `{name}` ไม่สำเร็จ: {e}"),
            )
        })?;
    let mut desc = DataDescription::new();
    desc.define(bytes.clone().into_boxed_slice());
    module.define_data(data_id, &desc).map_err(|e| {
        backend_err(
            span,
            format!("failed to define rodata `{name}`: {e}"),
            format!("เขียนข้อมูลคงที่ `{name}` ไม่สำเร็จ: {e}"),
        )
    })?;
    cache.insert(bytes, data_id);
    Ok(data_id)
}

/// ตัวแปรที่อยู่ใน register; `str` และ slice ใช้คู่ `(ptr, len)`
#[derive(Clone, Copy)]
enum RegLocal {
    Scalar(Variable),
    Pair(Variable, Variable),
}

struct FnLowerer<'a, 'b, M: Module> {
    module: &'a mut M,
    ir: &'a IrModule<Verified>,
    func: &'a IrFunction,
    ptr_ty: ClType,
    is_jit: bool,
    rt: &'a RuntimeIds,
    rodata_cache: &'a mut BTreeMap<Vec<u8>, DataId>,
    string_data_ids: &'a [(DataId, u64)],
    extern_ids: &'a BTreeMap<ExternId, ClFuncId>,
    func_ids: &'a BTreeMap<FuncId, ClFuncId>,
    builder: FunctionBuilder<'b>,
    blocks: BTreeMap<BlockId, ClBlock>,
    slots: BTreeMap<SlotId, StackSlot>,
    /// ที่อยู่จาก `SlotAddr` ของตัวแปรที่อยู่ใน register
    reg_locals: BTreeMap<ValueId, RegLocal>,
    values: BTreeMap<ValueId, LoweredVal>,
    /// ค่าคงที่จำนวนเต็มที่รู้ล่วงหน้า ใช้ข้ามการตรวจหารด้วยศูนย์และปรับ `div`/`rem`
    int_consts: BTreeMap<ValueId, u64>,
    sret_ptr: Option<ClValue>,
    /// คำสั่งที่กำลังแปลงไม่ต้องตรวจขอบเขต
    in_bounds: bool,
}

impl<M: Module> FnLowerer<'_, '_, M> {
    /// ค้นหานิยาม `IrStruct` ตาม `StructId` (fail-closed ด้วย `E0401`)
    fn struct_def(&self, id: StructId, span: &Span) -> Result<&IrStruct, Box<Diagnostic>> {
        self.ir.structs().get(id.0 as usize).ok_or_else(|| {
            backend_err(
                span,
                format!("invalid struct id {}", id.0),
                format!("ไม่พบ struct id {}", id.0),
            )
        })
    }

    /// ค้นหานิยาม `IrResult` ตาม `ResultId` (fail-closed ด้วย `E0401`)
    fn result_def(&self, id: ResultId, span: &Span) -> Result<&IrResult, Box<Diagnostic>> {
        self.ir.results().get(id.0 as usize).ok_or_else(|| {
            backend_err(
                span,
                format!("invalid result id {}", id.0),
                format!("ไม่พบ result id {}", id.0),
            )
        })
    }

    /// ค้นหานิยาม `IrEnum` ตาม `EnumId` (fail-closed ด้วย `E0401`)
    fn enum_def(&self, id: EnumId, span: &Span) -> Result<&IrEnum, Box<Diagnostic>> {
        self.ir.enums().get(id.0 as usize).ok_or_else(|| {
            backend_err(
                span,
                format!("invalid enum id {}", id.0),
                format!("ไม่พบ enum id {}", id.0),
            )
        })
    }

    /// ดึงค่า `LoweredVal` ที่ผูกไว้กับ `ValueId`
    fn val(&self, id: ValueId, span: &Span) -> Result<LoweredVal, Box<Diagnostic>> {
        self.values.get(&id).copied().ok_or_else(|| {
            backend_err(
                span,
                format!("undefined IR value v{}", id.0),
                format!("ไม่พบค่า IR v{}", id.0),
            )
        })
    }

    /// ดึงค่า scalar เดี่ยวของ `ValueId` (คืน `E0401` เมื่อไม่ใช่ `Scalar`)
    fn scalar(&self, id: ValueId, span: &Span) -> Result<ClValue, Box<Diagnostic>> {
        match self.val(id, span)? {
            LoweredVal::Scalar(v) => Ok(v),
            other => Err(backend_err(
                span,
                format!("expected scalar value for v{}, found {other:?}", id.0),
                format!("คาดว่า v{} เป็นค่า scalar แต่พบ {other:?}", id.0),
            )),
        }
    }

    /// ค่าที่ `is_word8` เป็นจริง ในรูป `i64` ตามบิตเดิม
    fn word8(&mut self, id: ValueId, span: &Span) -> Result<ClValue, Box<Diagnostic>> {
        let v = self.scalar(id, span)?;
        if self.builder.func.dfg.value_type(v) == types::F64 {
            return Ok(self.builder.ins().bitcast(types::I64, MemFlags::new(), v));
        }
        Ok(v)
    }

    /// เก็บ key ของ `Map` ลงสแตกแล้วคืนที่อยู่
    fn map_key_slot(
        &mut self,
        key: ValueId,
        key_ty: IrType,
        span: &Span,
    ) -> Result<ClValue, Box<Diagnostic>> {
        let (size, align) =
            key_ty.size_and_align_with(self.ir.structs(), self.ir.results(), self.ir.enums());
        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            size.max(1),
            align_shift(align),
        ));
        let ptr = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
        let value =
            self.values.get(&key).copied().ok_or_else(|| {
                backend_err(span, "undefined key in Map op", "ไม่พบ key ใน Map op")
            })?;
        self.emit_store_ty(ptr, value, key_ty, span)?;
        Ok(ptr)
    }

    /// ดึงคู่ `(ptr, len)` ของค่า `str` หรือ `[]T`
    fn str_pair(&self, id: ValueId, span: &Span) -> Result<(ClValue, ClValue), Box<Diagnostic>> {
        match self.val(id, span)? {
            LoweredVal::Str(p, l) => Ok((p, l)),
            other => Err(backend_err(
                span,
                format!("expected str value for v{}, found {other:?}", id.0),
                format!("คาดว่า v{} เป็นค่า str แต่พบ {other:?}", id.0),
            )),
        }
    }

    /// เรียกฟังก์ชัน `std/fs` ซึ่งรับ `str`/slice ทุกตัวเป็นคู่ pointer กับความยาว แล้วเขียน payload ของ `Result` เอง (`D-056`)
    fn lower_fs_call(
        &mut self,
        func: ClFuncId,
        args: &[ValueId],
        result_id: Option<ResultId>,
        span: &Span,
    ) -> Result<LoweredVal, Box<Diagnostic>> {
        let rid = result_id
            .ok_or_else(|| backend_err(span, "missing ResultId for std/fs", "ขาด ResultId"))?;
        let res = self.ir.results()[rid.0 as usize].clone();
        let mut call_args = Vec::with_capacity(args.len() * 2 + 1);
        for arg in args {
            let (ptr, len) = self.str_pair(*arg, span)?;
            call_args.push(ptr);
            call_args.push(if self.ptr_ty == types::I64 {
                len
            } else {
                self.builder.ins().uextend(types::I64, len)
            });
        }
        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            res.size,
            align_shift(res.align),
        ));
        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
        call_args.push(
            self.builder
                .ins()
                .iadd_imm(base, i64::from(res.payload_offset)),
        );
        let f = self.module.declare_func_in_func(func, self.builder.func);
        let call = self.builder.ins().call(f, &call_args);
        let tag = self.builder.inst_results(call)[0];
        self.builder.ins().store(MemFlags::new(), tag, base, 0);
        Ok(LoweredVal::Scalar(base))
    }

    /// ดึง Cranelift `Block` ที่ตรงกับ `BlockId`
    fn get_block(&self, id: BlockId, span: &Span) -> Result<ClBlock, Box<Diagnostic>> {
        self.blocks.get(&id).copied().ok_or_else(|| {
            backend_err(
                span,
                format!("invalid block id bb{}", id.0),
                format!("ไม่พบ block id bb{}", id.0),
            )
        })
    }

    /// แปลงพารามิเตอร์ stack slots, instructions และ terminators ของทุก basic block แล้ว seal blocks
    fn lower_body(&mut self) -> Result<(), Box<Diagnostic>> {
        // สร้าง Cranelift block ครบทุกอันก่อนเพื่อให้ branch ข้ามไปข้างหน้า/ย้อนกลับได้
        for blk in &self.func.blocks {
            let cl_bb = self.builder.create_block();
            self.blocks.insert(blk.id, cl_bb);
        }

        let addrs = register_slots(self.func);
        // build แบบ dev ตรวจทุกครั้ง เพื่อไม่ให้การพิสูจน์ที่ผิดซ่อนอยู่ทั้งสองแบบ
        let proven = match self.ir.profile() {
            BuildProfile::Dev => BTreeSet::new(),
            BuildProfile::Release => proven_checks(self.func, &addrs),
        };
        let in_regs = self.declare_reg_locals(addrs);
        // จอง stack slot สำหรับตัวแปรที่เหลือ
        for slot in &self.func.slots {
            if in_regs.contains(&slot.id) {
                continue;
            }
            let (size, align) =
                slot.ty
                    .size_and_align_with(self.ir.structs(), self.ir.results(), self.ir.enums());
            let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                size.max(1),
                align_shift(align),
            ));
            self.slots.insert(slot.id, ss);
        }

        // ผูกพารามิเตอร์ขาเข้ากับ entry block
        let entry_bb = self.get_block(BlockId(0), &self.func.span)?;
        self.builder
            .append_block_params_for_function_params(entry_bb);
        self.builder.switch_to_block(entry_bb);
        let raw_params: Vec<ClValue> = self.builder.block_params(entry_bb).to_vec();
        let mut idx = 0usize;
        if matches!(
            self.func.ret,
            IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_)
        ) {
            if let Some(&ptr) = raw_params.get(idx) {
                self.sret_ptr = Some(ptr);
                idx += 1;
            }
        }
        for p in &self.func.params {
            let lv = match p.ty {
                IrType::Void => LoweredVal::Void,
                IrType::Str | IrType::Slice => {
                    let ptr = raw_params[idx];
                    let len = raw_params[idx + 1];
                    idx += 2;
                    LoweredVal::Str(ptr, len)
                }
                _ => {
                    let v = raw_params[idx];
                    idx += 1;
                    LoweredVal::Scalar(v)
                }
            };
            self.values.insert(p.val, lv);
        }

        let use_counts = count_value_uses(self.func);
        for blk in &self.func.blocks {
            let cl_bb = self.get_block(blk.id, &self.func.span)?;
            self.builder.switch_to_block(cl_bb);
            let mut at = 0usize;
            while at < blk.insts.len() {
                let inst = &blk.insts[at];
                self.in_bounds = proven.contains(&(blk.id, at));
                self.builder.set_srcloc(SourceLoc::new(inst.span.line));
                if let Some(next) = blk.insts.get(at + 1)
                    && self.try_lower_widening_load(inst, next, &use_counts)?
                {
                    at += 2;
                    continue;
                }
                self.lower_inst(inst)?;
                at += 1;
            }
            if let Some(term) = &blk.terminator {
                let term_span = match term {
                    IrTerminator::Br { span, .. }
                    | IrTerminator::CondBr { span, .. }
                    | IrTerminator::Ret { span, .. }
                    | IrTerminator::Panic { span, .. } => span,
                };
                self.builder.set_srcloc(SourceLoc::new(term_span.line));
                self.lower_terminator(term)?;
            } else {
                self.builder.ins().trap(TrapCode::unwrap_user(1));
            }
        }

        self.builder.seal_all_blocks();
        Ok(())
    }

    /// ประกาศตัวแปรที่เก็บใน register ได้ แล้วคืน slot ที่ไม่ต้องจองบน stack
    fn declare_reg_locals(&mut self, addrs: BTreeMap<ValueId, SlotId>) -> BTreeSet<SlotId> {
        let used: BTreeSet<SlotId> = addrs.values().copied().collect();
        let mut locals: BTreeMap<SlotId, RegLocal> = BTreeMap::new();
        let mut next = 0;
        let mut declare = |builder: &mut FunctionBuilder<'_>, ty| {
            let var = Variable::from_u32(next);
            next += 1;
            builder.declare_var(var, ty);
            var
        };
        for slot in &self.func.slots {
            if !used.contains(&slot.id) {
                continue;
            }
            let local = if matches!(slot.ty, IrType::Str | IrType::Slice) {
                let ptr = declare(&mut self.builder, self.ptr_ty);
                RegLocal::Pair(ptr, declare(&mut self.builder, self.ptr_ty))
            } else if let Some(ty) = scalar_cl_type(slot.ty, self.ptr_ty) {
                RegLocal::Scalar(declare(&mut self.builder, ty))
            } else {
                continue;
            };
            locals.insert(slot.id, local);
        }
        for (addr, slot) in addrs {
            if let Some(local) = locals.get(&slot) {
                self.reg_locals.insert(addr, *local);
            }
        }
        locals.into_keys().collect()
    }

    /// คืน `(ptr, len)` ของข้อมูล rodata ที่ intern ไว้
    fn rodata_ptr_and_len(
        &mut self,
        bytes: &[u8],
        span: &Span,
    ) -> Result<(ClValue, ClValue), Box<Diagnostic>> {
        let len = bytes.len() as i64;
        let data_id = intern_rodata(self.module, self.rodata_cache, bytes.to_vec(), span)?;
        let gv = self.module.declare_data_in_func(data_id, self.builder.func);
        let ptr = self.builder.ins().global_value(self.ptr_ty, gv);
        let len_val = self.builder.ins().iconst(types::I64, len);
        Ok((ptr, len_val))
    }

    /// คัดลอกหน่วยความจำขนาด `size` ไบต์แบบคงที่ (8/4/2/1 ไบต์ตามลำดับ)
    fn emit_copy_bytes(&mut self, src: ClValue, dst: ClValue, size: u32) {
        let flags = MemFlags::new();
        let mut off: i32 = 0;
        let mut rem = size;
        while rem >= 8 {
            let v = self.builder.ins().load(types::I64, flags, src, off);
            self.builder.ins().store(flags, v, dst, off);
            off += 8;
            rem -= 8;
        }
        if rem >= 4 {
            let v = self.builder.ins().load(types::I32, flags, src, off);
            self.builder.ins().store(flags, v, dst, off);
            off += 4;
            rem -= 4;
        }
        if rem >= 2 {
            let v = self.builder.ins().load(types::I16, flags, src, off);
            self.builder.ins().store(flags, v, dst, off);
            off += 2;
            rem -= 2;
        }
        if rem >= 1 {
            let v = self.builder.ins().load(types::I8, flags, src, off);
            self.builder.ins().store(flags, v, dst, off);
        }
    }

    /// โหลดค่าชนิด `ty` จากตำแหน่งหน่วยความจำ `ptr`
    fn emit_load_ty(
        &mut self,
        ptr: ClValue,
        ty: IrType,
        span: &Span,
    ) -> Result<LoweredVal, Box<Diagnostic>> {
        self.emit_load_ty_flags(ptr, ty, MemFlags::new(), span)
    }

    /// โหลดค่าชนิด `ty` จากตำแหน่งหน่วยความจำ `ptr` พร้อม `MemFlags`
    fn emit_load_ty_flags(
        &mut self,
        ptr: ClValue,
        ty: IrType,
        flags: MemFlags,
        span: &Span,
    ) -> Result<LoweredVal, Box<Diagnostic>> {
        match ty {
            IrType::Void => Ok(LoweredVal::Void),
            IrType::Str | IrType::Slice => {
                let p = self.builder.ins().load(self.ptr_ty, flags, ptr, 0);
                let l = self.builder.ins().load(self.ptr_ty, flags, ptr, 8);
                Ok(LoweredVal::Str(p, l))
            }
            IrType::Result(rid) => {
                let res = self.result_def(rid, span)?;
                let (r_size, size, align) = (res.size, res.size.max(1), res.align);
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    align_shift(align),
                ));
                let dst = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                self.emit_copy_bytes(ptr, dst, r_size);
                Ok(LoweredVal::Scalar(dst))
            }
            IrType::Struct(sid) => {
                let st = self.struct_def(sid, span)?;
                let (st_size, size, align) = (st.size, st.size.max(1), st.align);
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    align_shift(align),
                ));
                let dst = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                self.emit_copy_bytes(ptr, dst, st_size);
                Ok(LoweredVal::Scalar(dst))
            }
            IrType::Enum(eid) => {
                let en = self.enum_def(eid, span)?;
                let (en_size, size, align) = (en.size, en.size.max(1), en.align);
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    align_shift(align),
                ));
                let dst = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                self.emit_copy_bytes(ptr, dst, en_size);
                Ok(LoweredVal::Scalar(dst))
            }
            other => {
                let Some(cl_ty) = scalar_cl_type(other, self.ptr_ty) else {
                    return Err(backend_err(
                        span,
                        format!("unsupported load type `{other:?}`"),
                        format!("ไม่รองรับการ load ชนิด `{other:?}`"),
                    ));
                };
                Ok(LoweredVal::Scalar(
                    self.builder.ins().load(cl_ty, flags, ptr, 0),
                ))
            }
        }
    }

    /// เก็บค่า `LoweredVal` ชนิด `ty` ลงตำแหน่งหน่วยความจำ `ptr`
    fn emit_store_ty(
        &mut self,
        ptr: ClValue,
        val: LoweredVal,
        ty: IrType,
        span: &Span,
    ) -> Result<(), Box<Diagnostic>> {
        self.emit_store_ty_flags(ptr, val, ty, MemFlags::new(), span)
    }

    /// เก็บค่า `LoweredVal` ชนิด `ty` ลงตำแหน่งหน่วยความจำ `ptr` พร้อม `MemFlags`
    fn emit_store_ty_flags(
        &mut self,
        ptr: ClValue,
        val: LoweredVal,
        ty: IrType,
        flags: MemFlags,
        span: &Span,
    ) -> Result<(), Box<Diagnostic>> {
        match (ty, val) {
            (IrType::Void, _) => Ok(()),
            (IrType::Str | IrType::Slice, LoweredVal::Str(p, l)) => {
                self.builder.ins().store(flags, p, ptr, 0);
                self.builder.ins().store(flags, l, ptr, 8);
                Ok(())
            }
            (IrType::Result(rid), LoweredVal::Scalar(src)) => {
                let size = self.result_def(rid, span)?.size;
                self.emit_copy_bytes(src, ptr, size);
                Ok(())
            }
            (IrType::Struct(sid), LoweredVal::Scalar(src)) => {
                let size = self.struct_def(sid, span)?.size;
                self.emit_copy_bytes(src, ptr, size);
                Ok(())
            }
            (IrType::Enum(eid), LoweredVal::Scalar(src)) => {
                let size = self.enum_def(eid, span)?.size;
                self.emit_copy_bytes(src, ptr, size);
                Ok(())
            }
            (_, LoweredVal::Scalar(v)) => {
                self.builder.ins().store(flags, v, ptr, 0);
                Ok(())
            }
            _ => Err(backend_err(
                span,
                format!("mismatched value for store of type `{ty:?}`"),
                format!("ชนิดของค่าไม่ตรงกับคำสั่ง store ชนิด `{ty:?}`"),
            )),
        }
    }

    /// สร้างคำสั่ง `return` ค่าศูนย์/dummy ใช้เมื่อเกิด panic เพื่อออกจากฟังก์ชันอย่างปลอดภัย
    fn emit_zero_return(&mut self) {
        match self.func.ret {
            IrType::Void | IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_) => {
                self.builder.ins().return_(&[]);
            }
            IrType::Str | IrType::Slice => {
                let z = self.builder.ins().iconst(self.ptr_ty, 0);
                self.builder.ins().return_(&[z, z]);
            }
            IrType::F32 => {
                let z = self.builder.ins().f32const(0.0);
                self.builder.ins().return_(&[z]);
            }
            IrType::F64 => {
                let z = self.builder.ins().f64const(0.0);
                self.builder.ins().return_(&[z]);
            }
            other => {
                let cl_ty = scalar_cl_type(other, self.ptr_ty).unwrap_or(types::I64);
                let z = self.builder.ins().iconst(cl_ty, 0);
                self.builder.ins().return_(&[z]);
            }
        }
    }

    /// เรียก `__vex_panic` พร้อมตำแหน่งซอร์ส แล้วออกจากฟังก์ชันทันทีด้วย `emit_zero_return`
    fn emit_panic_and_abort(
        &mut self,
        code: &str,
        msg_en: &str,
        msg_th: &str,
        span: &Span,
    ) -> Result<(), Box<Diagnostic>> {
        let (code_p, code_l) = self.rodata_ptr_and_len(code.as_bytes(), span)?;
        let (en_p, en_l) = self.rodata_ptr_and_len(msg_en.as_bytes(), span)?;
        let (th_p, th_l) = self.rodata_ptr_and_len(msg_th.as_bytes(), span)?;
        let (file_p, file_l) = self.rodata_ptr_and_len(span.file.as_bytes(), span)?;
        let line = self.builder.ins().iconst(types::I32, i64::from(span.line));
        let col = self.builder.ins().iconst(types::I32, i64::from(span.col));
        let byte_start = self
            .builder
            .ins()
            .iconst(types::I64, span.byte_start as i64);
        let byte_end = self.builder.ins().iconst(types::I64, span.byte_end as i64);

        let panic_ref = self
            .module
            .declare_func_in_func(self.rt.panic, self.builder.func);
        self.builder.ins().call(
            panic_ref,
            &[
                code_p, code_l, en_p, en_l, th_p, th_l, file_p, file_l, line, col, byte_start,
                byte_end,
            ],
        );
        if self.is_jit {
            // ใน JIT ไม่ unwind ข้ามเฟรม: return ค่า dummy แล้วให้ผู้เรียกตรวจ `__vex_panicked()`
            self.emit_zero_return();
        } else {
            self.builder.ins().trap(TrapCode::unwrap_user(1));
        }
        Ok(())
    }

    /// ตรวจเงื่อนไข runtime `ok_cond`: หากเป็นจริงให้ไปต่อ มิฉะนั้นเรียก `__vex_panic` แล้ว abort
    fn emit_check_or_continue(
        &mut self,
        cond_panic: ClValue,
        msg_en: &str,
        msg_th: &str,
        span: &Span,
    ) -> Result<(), Box<Diagnostic>> {
        let panic_bb = self.builder.create_block();
        // วางโค้ดรายงานไว้นอกลูป
        self.builder.set_cold_block(panic_bb);
        let cont_bb = self.builder.create_block();
        self.builder
            .ins()
            .brif(cond_panic, panic_bb, &[], cont_bb, &[]);

        self.builder.switch_to_block(panic_bb);
        self.emit_panic_and_abort("E0910", msg_en, msg_th, span)?;

        self.builder.switch_to_block(cont_bb);
        Ok(())
    }

    /// จองจาก `@arena` โดยขยับตัวชี้เอง และเรียก runtime เฉพาะเมื่อไม่พอหรือต้องรายงาน
    ///
    /// ตำแหน่งฟิลด์ต้องตรงกับ `Bump` ใน `rt/vexrt.zig`; runtime ตรวจซ้ำทั้งหมดก่อนตัดสินว่าเต็ม
    fn emit_arena_alloc(
        &mut self,
        handle: ClValue,
        count: ClValue,
        elem_size: u32,
        elem_align: u32,
        span: &Span,
    ) -> Result<ClValue, Box<Diagnostic>> {
        const USED: i32 = 0;
        const FAST_END: i32 = 8;
        const BASE: i32 = 16;
        let align = i64::from(elem_align.max(1));
        let flags = MemFlags::trusted();

        let slow_bb = self.builder.create_block();
        self.builder.set_cold_block(slow_bb);
        let fast_bb = self.builder.create_block();
        let done_bb = self.builder.create_block();
        let ptr = self.builder.append_block_param(done_bb, self.ptr_ty);

        let ins = self.builder.ins();
        let used = ins.load(types::I64, flags, handle, USED);
        let bumped = self.builder.ins().iadd_imm(used, align - 1);
        let start = self.builder.ins().band_imm(bumped, -align);
        let total = self.builder.ins().imul_imm(count, i64::from(elem_size));
        let end = self.builder.ins().iadd(start, total);
        let fast_end = self.builder.ins().load(types::I64, flags, handle, FAST_END);
        let full = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThan, end, fast_end);
        // จำนวนที่ไม่เกิน 31 บิตคูณกับขนาด 32 บิตได้ไม่ถึง 2^63 บวก `start` แล้วจึงไม่ล้น
        let high = self.builder.ins().ushr_imm(count, 31);
        let huge = self.builder.ins().icmp_imm(IntCC::NotEqual, high, 0);
        let slow = self.builder.ins().bor(full, huge);
        self.builder.ins().brif(slow, slow_bb, &[], fast_bb, &[]);

        self.builder.switch_to_block(fast_bb);
        self.builder.ins().store(flags, end, handle, USED);
        let base = self.builder.ins().load(self.ptr_ty, flags, handle, BASE);
        let fast_ptr = self.builder.ins().iadd(base, start);
        self.builder.ins().jump(done_bb, &[fast_ptr]);

        self.builder.switch_to_block(slow_bb);
        let esz = self.builder.ins().iconst(types::I64, i64::from(elem_size));
        let eal = self.builder.ins().iconst(types::I64, align);
        let (file_p, file_l) = self.rodata_ptr_and_len(span.file.as_bytes(), span)?;
        let line = self.builder.ins().iconst(types::I32, i64::from(span.line));
        let col = self.builder.ins().iconst(types::I32, i64::from(span.col));
        let f = self
            .module
            .declare_func_in_func(self.rt.arena_alloc, self.builder.func);
        let call = self
            .builder
            .ins()
            .call(f, &[handle, count, esz, eal, file_p, file_l, line, col]);
        let slow_ptr = self.builder.inst_results(call)[0];
        let is_null = self.builder.ins().icmp_imm(IntCC::Equal, slow_ptr, 0);
        self.emit_check_or_continue(
            is_null,
            "arena capacity exceeded",
            "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
            span,
        )?;
        self.builder.ins().jump(done_bb, &[slow_ptr]);

        self.builder.switch_to_block(done_bb);
        Ok(ptr)
    }

    /// ไม่ออกโค้ดเมื่อ `bounds` พิสูจน์แล้วว่าคำสั่งนี้ผ่านแน่
    fn emit_index_check(
        &mut self,
        idx: ClValue,
        len: ClValue,
        msg_en: &str,
        msg_th: &str,
        span: &Span,
    ) -> Result<(), Box<Diagnostic>> {
        if self.in_bounds {
            return Ok(());
        }
        let oob = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, idx, len);
        self.emit_check_or_continue(oob, msg_en, msg_th, span)
    }

    /// ห้ามตัด `str` กลางตัวอักษร UTF-8 (`D-032`); ผู้เรียกตรวจแล้วว่า `bound <= len`
    fn emit_char_boundary_check(
        &mut self,
        ptr: ClValue,
        len: ClValue,
        bound: ClValue,
        span: &Span,
    ) -> Result<(), Box<Diagnostic>> {
        let read_bb = self.builder.create_block();
        let done_bb = self.builder.create_block();
        let at_end = self.builder.ins().icmp(IntCC::Equal, bound, len);
        self.builder.ins().brif(at_end, done_bb, &[], read_bb, &[]);

        self.builder.switch_to_block(read_bb);
        let byte_ptr = self.builder.ins().iadd(ptr, bound);
        let byte = self
            .builder
            .ins()
            .load(types::I8, MemFlags::new(), byte_ptr, 0);
        let top = self.builder.ins().band_imm(byte, 0xC0);
        let inside = self.builder.ins().icmp_imm(IntCC::Equal, top, 0x80);
        self.emit_check_or_continue(
            inside,
            "slice range splits a UTF-8 character",
            "ช่วงที่ตัดอยู่กลางตัวอักษร UTF-8",
            span,
        )?;
        self.builder.ins().jump(done_bb, &[]);
        self.builder.switch_to_block(done_bb);
        Ok(())
    }

    /// ขยายค่าจำนวนเต็ม/bool ให้เป็น `I64` สำหรับส่งให้ helper พิมพ์/debug
    fn widen_to_i64(&mut self, v: ClValue) -> ClValue {
        if self.ptr_ty == types::I64 {
            v
        } else {
            self.builder.ins().uextend(types::I64, v)
        }
    }

    /// วางค่าที่จะต่อเป็นข้อความเรียงบน stack; คืนที่อยู่กับจำนวน
    fn lower_text_parts(
        &mut self,
        parts: &[(TextKind, ValueId)],
        span: &Span,
    ) -> Result<(ClValue, ClValue), Box<Diagnostic>> {
        let count = u32::try_from(parts.len())
            .ok()
            .filter(|n| *n <= u32::MAX / 24)
            .ok_or_else(|| {
                backend_err(
                    span,
                    "too many values to join into text",
                    "ต่อข้อความจากค่ามากเกินไป",
                )
            })?;
        // ช่องละ 24 ไบต์ ตรงกับ `TextPart` ใน `rt/vexrt.zig`
        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            count * 24,
            3,
        ));
        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
        let mut off = 0i32;
        for (kind, val) in parts {
            let (a, b) = if *kind == TextKind::Str {
                let (p, l) = self.str_pair(*val, span)?;
                (self.widen_to_i64(p), self.widen_to_i64(l))
            } else {
                let v = self.scalar(*val, span)?;
                let zero = self.builder.ins().iconst(types::I64, 0);
                (self.text_scalar_bits(*kind, v), zero)
            };
            let kind = self.builder.ins().iconst(types::I64, text_kind_code(*kind));
            for (field, v) in [(0, a), (8, b), (16, kind)] {
                self.builder
                    .ins()
                    .store(MemFlags::new(), v, base, off + field);
            }
            off += 24;
        }
        let count = self.builder.ins().iconst(types::I64, i64::from(count));
        Ok((base, count))
    }

    /// บิต 64 ตัวของค่าที่ไม่ใช่ `str`; ทศนิยมส่งเป็นบิตของ `f64` เสมอ
    fn text_scalar_bits(&mut self, kind: TextKind, v: ClValue) -> ClValue {
        match kind {
            TextKind::Str | TextKind::Int { .. } => v,
            TextKind::Bool => self.builder.ins().uextend(types::I64, v),
            TextKind::Float { single } => {
                let wide = if single {
                    self.builder.ins().fpromote(types::F64, v)
                } else {
                    v
                };
                self.builder
                    .ins()
                    .bitcast(types::I64, MemFlags::new(), wide)
            }
        }
    }

    /// แปลงคำสั่ง Vex IR หนึ่งคำสั่งเป็นคำสั่ง Cranelift
    fn lower_inst(&mut self, inst: &IrInst) -> Result<(), Box<Diagnostic>> {
        let lowered = match &inst.kind {
            IrInstKind::ConstInt { ty, bits } => {
                let Some(cl_ty) = scalar_cl_type(*ty, self.ptr_ty) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid int constant type `{ty:?}`"),
                        format!("ชนิดค่าคงที่จำนวนเต็มไม่ถูกต้อง: `{ty:?}`"),
                    ));
                };
                if let Some(res_id) = inst.result {
                    self.int_consts.insert(res_id, *bits);
                }
                LoweredVal::Scalar(self.builder.ins().iconst(cl_ty, *bits as i64))
            }
            IrInstKind::ConstFloat { ty, bits } => match ty {
                IrType::F32 => {
                    let f = f32::from_bits(*bits as u32);
                    LoweredVal::Scalar(self.builder.ins().f32const(f))
                }
                IrType::F64 => {
                    let f = f64::from_bits(*bits);
                    LoweredVal::Scalar(self.builder.ins().f64const(f))
                }
                _ => {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid float constant type `{ty:?}`"),
                        format!("ชนิดค่าคงที่ทศนิยมไม่ถูกต้อง: `{ty:?}`"),
                    ));
                }
            },
            IrInstKind::ConstBool(b) => {
                LoweredVal::Scalar(self.builder.ins().iconst(types::I8, i64::from(*b)))
            }
            IrInstKind::ConstStr { string_id } => {
                let Some(&(data_id, len)) = self.string_data_ids.get(string_id.0 as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid string id {}", string_id.0),
                        format!("ไม่พบ string id {}", string_id.0),
                    ));
                };
                let gv = self.module.declare_data_in_func(data_id, self.builder.func);
                let ptr = self.builder.ins().global_value(self.ptr_ty, gv);
                let len_val = self.builder.ins().iconst(self.ptr_ty, len as i64);
                LoweredVal::Str(ptr, len_val)
            }
            // ไม่มีที่อยู่จริง; ถ้ามีคำสั่งอื่นใช้ค่านี้ `val()` จะคืน error แทนการสร้างโค้ดผิด
            IrInstKind::SlotAddr { .. }
                if inst
                    .result
                    .is_some_and(|r| self.reg_locals.contains_key(&r)) =>
            {
                return Ok(());
            }
            IrInstKind::SlotAddr { slot } => {
                let Some(&ss) = self.slots.get(slot) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid stack slot {}", slot.0),
                        format!("ไม่พบ stack slot {}", slot.0),
                    ));
                };
                LoweredVal::Scalar(self.builder.ins().stack_addr(self.ptr_ty, ss, 0))
            }
            IrInstKind::FieldAddr {
                base_ptr,
                struct_id,
                field_idx,
            } => {
                let base = self.scalar(*base_ptr, &inst.span)?;
                let st = self.struct_def(*struct_id, &inst.span)?;
                let Some(field) = st.fields.get(*field_idx as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid field index {field_idx} on struct `{}`", st.name),
                        format!("ไม่พบฟิลด์ลำดับ {field_idx} ใน struct `{}`", st.name),
                    ));
                };
                let f_offset = field.offset;
                let addr = self.builder.ins().iadd_imm(base, i64::from(f_offset));
                LoweredVal::Scalar(addr)
            }
            IrInstKind::Load { ptr, ty } => {
                if let Some(local) = self.reg_locals.get(ptr).copied() {
                    let val = match local {
                        RegLocal::Scalar(var) => LoweredVal::Scalar(self.builder.use_var(var)),
                        RegLocal::Pair(p, l) => {
                            LoweredVal::Str(self.builder.use_var(p), self.builder.use_var(l))
                        }
                    };
                    if let Some(r) = inst.result {
                        self.values.insert(r, val);
                    }
                    return Ok(());
                }
                let p = self.scalar(*ptr, &inst.span)?;
                self.emit_load_ty(p, *ty, &inst.span)?
            }
            IrInstKind::Store { ptr, val, ty } => {
                if let Some(local) = self.reg_locals.get(ptr).copied() {
                    match (local, self.val(*val, &inst.span)?) {
                        (RegLocal::Scalar(var), LoweredVal::Scalar(v)) => {
                            self.builder.def_var(var, v);
                        }
                        (RegLocal::Pair(p, l), LoweredVal::Str(new_p, new_l)) => {
                            self.builder.def_var(p, new_p);
                            self.builder.def_var(l, new_l);
                        }
                        _ => {
                            return Err(backend_err(
                                &inst.span,
                                format!("mismatched value for local of type `{ty:?}`"),
                                format!("ชนิดของค่าไม่ตรงกับตัวแปรชนิด `{ty:?}`"),
                            ));
                        }
                    }
                    return Ok(());
                }
                let p = self.scalar(*ptr, &inst.span)?;
                let v = self.val(*val, &inst.span)?;
                self.emit_store_ty(p, v, *ty, &inst.span)?;
                LoweredVal::Void
            }
            IrInstKind::FloatUnary { op, operand } => {
                let val = self.scalar(*operand, &inst.span)?;
                let ins = self.builder.ins();
                LoweredVal::Scalar(match op {
                    FloatOp::Sqrt => ins.sqrt(val),
                    FloatOp::Floor => ins.floor(val),
                    FloatOp::Ceil => ins.ceil(val),
                    FloatOp::Trunc => ins.trunc(val),
                    FloatOp::ToBits => ins.bitcast(types::I64, MemFlags::new(), val),
                    FloatOp::FromBits => ins.bitcast(types::F64, MemFlags::new(), val),
                })
            }
            IrInstKind::UnaryNeg { ty, operand } => {
                let op = self.scalar(*operand, &inst.span)?;
                let res = if ty.is_float() {
                    self.builder.ins().fneg(op)
                } else if ty.is_signed_int() && self.ir.profile() == BuildProfile::Dev {
                    let Some(cl_ty) = scalar_cl_type(*ty, self.ptr_ty) else {
                        return Err(backend_err(
                            &inst.span,
                            format!("invalid unary neg type `{ty:?}`"),
                            format!("ชนิดของ `-` ไม่ถูกต้อง: `{ty:?}`"),
                        ));
                    };
                    let zero = self.builder.ins().iconst(cl_ty, 0);
                    let (val, ovf) = self.builder.ins().ssub_overflow(zero, op);
                    self.emit_check_or_continue(
                        ovf,
                        "integer negation overflow",
                        "เกิด integer overflow จากการกลับเครื่องหมาย",
                        &inst.span,
                    )?;
                    val
                } else {
                    self.builder.ins().ineg(op)
                };
                LoweredVal::Scalar(res)
            }
            IrInstKind::UnaryNot { operand } => {
                let op = self.scalar(*operand, &inst.span)?;
                LoweredVal::Scalar(self.builder.ins().bxor_imm(op, 1))
            }
            IrInstKind::BinOp {
                op,
                ty,
                overflow,
                lhs,
                rhs,
            } => {
                let res = self.lower_binop(*op, *ty, *overflow, *lhs, *rhs, &inst.span)?;
                LoweredVal::Scalar(res)
            }
            IrInstKind::Cmp { op, ty, lhs, rhs } => {
                let res = self.lower_cmp(*op, *ty, *lhs, *rhs, &inst.span)?;
                LoweredVal::Scalar(res)
            }
            IrInstKind::Select {
                cond,
                then_val,
                else_val,
                ..
            } => {
                let c = self.scalar(*cond, &inst.span)?;
                let tv = self.scalar(*then_val, &inst.span)?;
                let ev = self.scalar(*else_val, &inst.span)?;
                LoweredVal::Scalar(self.builder.ins().select(c, tv, ev))
            }
            IrInstKind::Cast {
                from,
                to,
                val,
                signed,
            } => {
                let lv = self.scalar(*val, &inst.span)?;
                let res = self.lower_cast(*from, *to, lv, *signed, &inst.span)?;
                if from.is_int()
                    && to.is_int()
                    && let Some(res_id) = inst.result
                    && let Some(&bits) = self.int_consts.get(val)
                    && let (Some(from_cl), Some(to_cl)) = (
                        scalar_cl_type(*from, self.ptr_ty),
                        scalar_cl_type(*to, self.ptr_ty),
                    )
                {
                    let from_mask = if from_cl.bits() >= 64 {
                        u64::MAX
                    } else {
                        (1u64 << from_cl.bits()) - 1
                    };
                    let to_mask = if to_cl.bits() >= 64 {
                        u64::MAX
                    } else {
                        (1u64 << to_cl.bits()) - 1
                    };
                    let extended = if *signed && from_cl.bits() < 64 {
                        let shift = 64 - from_cl.bits();
                        (((bits & from_mask) << shift) as i64 >> shift) as u64
                    } else {
                        bits & from_mask
                    };
                    self.int_consts.insert(res_id, extended & to_mask);
                }
                LoweredVal::Scalar(res)
            }
            IrInstKind::StructInit { struct_id, fields } => {
                let st = self.struct_def(*struct_id, &inst.span)?.clone();
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    st.size.max(1),
                    align_shift(st.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                for (f_meta, &f_val_id) in st.fields.iter().zip(fields.iter()) {
                    let f_addr = self.builder.ins().iadd_imm(base, i64::from(f_meta.offset));
                    let f_val = self.val(f_val_id, &inst.span)?;
                    self.emit_store_ty(f_addr, f_val, f_meta.ty, &inst.span)?;
                }
                LoweredVal::Scalar(base)
            }
            IrInstKind::EnumInit {
                enum_id,
                variant,
                fields,
            } => {
                let en = self.enum_def(*enum_id, &inst.span)?.clone();
                let Some(v) = en.variants.get(*variant as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid enum variant index {variant} on `{}`", en.name),
                        format!("ไม่พบ variant ลำดับ {variant} ของ enum `{}`", en.name),
                    ));
                };
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    en.size.max(1),
                    align_shift(en.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                let tag_val = self.builder.ins().iconst(types::I8, i64::from(v.tag));
                self.builder.ins().store(MemFlags::new(), tag_val, base, 0);
                for ((f_ty, f_off), &f_val_id) in v
                    .fields
                    .iter()
                    .zip(v.field_offsets.iter())
                    .zip(fields.iter())
                {
                    let f_addr = self.builder.ins().iadd_imm(base, i64::from(*f_off));
                    let f_val = self.val(f_val_id, &inst.span)?;
                    self.emit_store_ty(f_addr, f_val, *f_ty, &inst.span)?;
                }
                LoweredVal::Scalar(base)
            }
            IrInstKind::EnumTag { val, .. } => {
                let base = self.scalar(*val, &inst.span)?;
                let tag8 = self.builder.ins().load(types::I8, MemFlags::new(), base, 0);
                let tag = self.builder.ins().uextend(types::I32, tag8);
                LoweredVal::Scalar(tag)
            }
            IrInstKind::EnumFieldGet {
                val,
                enum_id,
                variant,
                field_idx,
            } => {
                let base_ptr = self.scalar(*val, &inst.span)?;
                let en = self.enum_def(*enum_id, &inst.span)?;
                let Some(v) = en.variants.get(*variant as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid enum variant index {variant} on `{}`", en.name),
                        format!("ไม่พบ variant ลำดับ {variant} ของ enum `{}`", en.name),
                    ));
                };
                let (Some(&f_ty), Some(&f_off)) = (
                    v.fields.get(*field_idx as usize),
                    v.field_offsets.get(*field_idx as usize),
                ) else {
                    return Err(backend_err(
                        &inst.span,
                        format!(
                            "invalid field index {field_idx} on enum `{}.{}`",
                            en.name, v.name
                        ),
                        format!("ไม่พบฟิลด์ลำดับ {field_idx} ของ enum `{}.{}`", en.name, v.name),
                    ));
                };
                let f_addr = self.builder.ins().iadd_imm(base_ptr, i64::from(f_off));
                self.emit_load_ty(f_addr, f_ty, &inst.span)?
            }
            IrInstKind::FieldGet {
                base,
                struct_id,
                field_idx,
            } => {
                let base_ptr = self.scalar(*base, &inst.span)?;
                let st = self.struct_def(*struct_id, &inst.span)?;
                let Some(f_meta) = st.fields.get(*field_idx as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid field index {field_idx} on struct `{}`", st.name),
                        format!("ไม่พบฟิลด์ลำดับ {field_idx} ใน struct `{}`", st.name),
                    ));
                };
                let f_ty = f_meta.ty;
                let f_offset = f_meta.offset;
                let f_addr = self.builder.ins().iadd_imm(base_ptr, i64::from(f_offset));
                self.emit_load_ty(f_addr, f_ty, &inst.span)?
            }
            IrInstKind::StrPtr { val } => {
                let (p, _) = self.str_pair(*val, &inst.span)?;
                LoweredVal::Scalar(p)
            }
            IrInstKind::StrLen { val } => {
                let (_, l) = self.str_pair(*val, &inst.span)?;
                LoweredVal::Scalar(l)
            }
            IrInstKind::Call { func_id, args } => {
                self.lower_vex_call(*func_id, args, &inst.span)?
            }
            IrInstKind::CallExtern { extern_id, args } => {
                self.lower_extern_call(*extern_id, args, &inst.span)?
            }
            IrInstKind::DbgPrint {
                label_id,
                ty_name_id,
                val,
                val_ty,
            } => self.lower_dbg_print(*label_id, *ty_name_id, *val, *val_ty, &inst.span)?,
            IrInstKind::ResultOk { result_id, val } => {
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size.max(1),
                    align_shift(res.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                let tag = self.builder.ins().iconst(types::I8, 0);
                self.builder.ins().store(MemFlags::new(), tag, base, 0);
                if let Some(vid) = val {
                    let v = self.val(*vid, &inst.span)?;
                    let payload_ptr = self
                        .builder
                        .ins()
                        .iadd_imm(base, i64::from(res.payload_offset));
                    self.emit_store_ty(payload_ptr, v, res.ok, &inst.span)?;
                }
                LoweredVal::Scalar(base)
            }
            IrInstKind::ResultErr { result_id, val } => {
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size.max(1),
                    align_shift(res.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                let tag = self.builder.ins().iconst(types::I8, 1);
                self.builder.ins().store(MemFlags::new(), tag, base, 0);
                if let Some(vid) = val {
                    let v = self.val(*vid, &inst.span)?;
                    let payload_ptr = self
                        .builder
                        .ins()
                        .iadd_imm(base, i64::from(res.payload_offset));
                    self.emit_store_ty(payload_ptr, v, res.err, &inst.span)?;
                }
                LoweredVal::Scalar(base)
            }
            IrInstKind::ResultTag { val, .. } => {
                let base = self.scalar(*val, &inst.span)?;
                let tag = self.builder.ins().load(types::I8, MemFlags::new(), base, 0);
                LoweredVal::Scalar(tag)
            }
            IrInstKind::ResultUnwrapOk { val, result_id } => {
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let base = self.scalar(*val, &inst.span)?;
                let payload_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(base, i64::from(res.payload_offset));
                self.emit_load_ty(payload_ptr, res.ok, &inst.span)?
            }
            IrInstKind::ResultUnwrapErr { val, result_id } => {
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let base = self.scalar(*val, &inst.span)?;
                let payload_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(base, i64::from(res.payload_offset));
                self.emit_load_ty(payload_ptr, res.err, &inst.span)?
            }
            IrInstKind::ErrTraceClear => {
                let f = self
                    .module
                    .declare_func_in_func(self.rt.err_trace_clear, self.builder.func);
                let _ = self.builder.ins().call(f, &[]);
                LoweredVal::Void
            }
            IrInstKind::ErrTracePush { is_origin } => {
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let kind = self.builder.ins().iconst(types::I8, i64::from(!*is_origin));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.err_trace_push, self.builder.func);
                let _ = self
                    .builder
                    .ins()
                    .call(f, &[file_p, file_l, line, col, kind]);
                LoweredVal::Void
            }
            IrInstKind::TraceEvent {
                kind,
                func_id,
                block_id,
            } => {
                let Some(target_fn) = self.ir.functions().get(func_id.0 as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid func_id {} in TraceEvent", func_id.0),
                        format!("func_id {} ใน TraceEvent ไม่ถูกต้อง", func_id.0),
                    ));
                };
                let (func_p, func_l) =
                    self.rodata_ptr_and_len(target_fn.name.as_bytes(), &inst.span)?;
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let k = self
                    .builder
                    .ins()
                    .iconst(types::I8, i64::from(kind.as_u8()));
                let blk = self.builder.ins().iconst(types::I32, i64::from(block_id.0));
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.trace_event, self.builder.func);
                let _ = self
                    .builder
                    .ins()
                    .call(f, &[k, func_p, func_l, blk, file_p, file_l, line, col]);
                LoweredVal::Void
            }
            IrInstKind::SlicePtr { val } => {
                let (p, _) = self.str_pair(*val, &inst.span)?;
                LoweredVal::Scalar(p)
            }
            IrInstKind::SliceLen { val } => {
                let (_, l) = self.str_pair(*val, &inst.span)?;
                LoweredVal::Scalar(l)
            }
            IrInstKind::SliceIndex {
                slice,
                index,
                elem_ty,
            } => {
                let (ptr, len) = self.str_pair(*slice, &inst.span)?;
                let idx = self.scalar(*index, &inst.span)?;
                self.emit_index_check(
                    idx,
                    len,
                    "slice index out of bounds",
                    "ดัชนีของ slice เกินขอบเขต",
                    &inst.span,
                )?;
                let (elem_size, _) = elem_ty.size_and_align_with(
                    self.ir.structs(),
                    self.ir.results(),
                    self.ir.enums(),
                );
                let elem_sz_val = self.builder.ins().iconst(self.ptr_ty, i64::from(elem_size));
                let off = self.builder.ins().imul(idx, elem_sz_val);
                let elem_ptr = self.builder.ins().iadd(ptr, off);
                self.emit_load_ty_flags(
                    elem_ptr,
                    *elem_ty,
                    MemFlags::new().with_notrap(),
                    &inst.span,
                )?
            }
            IrInstKind::SliceRange {
                base,
                start,
                end,
                elem_ty,
            } => {
                let (ptr, len) = self.str_pair(*base, &inst.span)?;
                let start_val = match start {
                    Some(v) => self.scalar(*v, &inst.span)?,
                    None => self.builder.ins().iconst(self.ptr_ty, 0),
                };
                let end_val = match end {
                    Some(v) => self.scalar(*v, &inst.span)?,
                    None => len,
                };
                let past_end = self
                    .builder
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThan, end_val, len);
                let reversed =
                    self.builder
                        .ins()
                        .icmp(IntCC::UnsignedGreaterThan, start_val, end_val);
                let bad = self.builder.ins().bor(past_end, reversed);
                self.emit_check_or_continue(
                    bad,
                    "slice range out of bounds",
                    "ช่วงที่ตัดเกินขอบเขต",
                    &inst.span,
                )?;
                let elem_size = match elem_ty {
                    Some(ty) => {
                        ty.size_and_align_with(
                            self.ir.structs(),
                            self.ir.results(),
                            self.ir.enums(),
                        )
                        .0
                    }
                    None => {
                        // ขอบที่เว้นไว้คือหัวหรือท้ายของ `str` จึงไม่มีทางอยู่กลางตัวอักษร
                        for bound in [start.map(|_| start_val), end.map(|_| end_val)]
                            .into_iter()
                            .flatten()
                        {
                            self.emit_char_boundary_check(ptr, len, bound, &inst.span)?;
                        }
                        1
                    }
                };
                let off = self.builder.ins().imul_imm(start_val, i64::from(elem_size));
                let new_ptr = self.builder.ins().iadd(ptr, off);
                let new_len = self.builder.ins().isub(end_val, start_val);
                LoweredVal::Str(new_ptr, new_len)
            }
            IrInstKind::SliceIndexAddr {
                slice,
                index,
                elem_ty,
            } => {
                let (ptr, len) = self.str_pair(*slice, &inst.span)?;
                let idx = self.scalar(*index, &inst.span)?;
                self.emit_index_check(
                    idx,
                    len,
                    "slice index out of bounds",
                    "ดัชนีของ slice เกินขอบเขต",
                    &inst.span,
                )?;
                let (elem_size, _) = elem_ty.size_and_align_with(
                    self.ir.structs(),
                    self.ir.results(),
                    self.ir.enums(),
                );
                let elem_sz_val = self.builder.ins().iconst(self.ptr_ty, i64::from(elem_size));
                let off = self.builder.ins().imul(idx, elem_sz_val);
                let elem_ptr = self.builder.ins().iadd(ptr, off);
                LoweredVal::Scalar(elem_ptr)
            }
            IrInstKind::SliceIndexStore {
                slice,
                index,
                val,
                elem_ty,
            } => {
                let (ptr, len) = self.str_pair(*slice, &inst.span)?;
                let idx = self.scalar(*index, &inst.span)?;
                self.emit_index_check(
                    idx,
                    len,
                    "slice index out of bounds",
                    "ดัชนีของ slice เกินขอบเขต",
                    &inst.span,
                )?;
                let (elem_size, _) = elem_ty.size_and_align_with(
                    self.ir.structs(),
                    self.ir.results(),
                    self.ir.enums(),
                );
                let elem_sz_val = self.builder.ins().iconst(self.ptr_ty, i64::from(elem_size));
                let off = self.builder.ins().imul(idx, elem_sz_val);
                let elem_ptr = self.builder.ins().iadd(ptr, off);
                let lowered_val = self.val(*val, &inst.span)?;
                self.emit_store_ty_flags(
                    elem_ptr,
                    lowered_val,
                    *elem_ty,
                    MemFlags::new().with_notrap(),
                    &inst.span,
                )?;
                LoweredVal::Void
            }
            IrInstKind::ArenaEnter {
                region_id,
                size,
                zero_on_free,
            } => {
                let cap = self.scalar(*size, &inst.span)?;
                let cap64 = if self.ptr_ty == types::I64 {
                    cap
                } else {
                    self.builder.ins().uextend(types::I64, cap)
                };
                let rid = self.builder.ins().iconst(types::I32, i64::from(*region_id));
                let zof = self
                    .builder
                    .ins()
                    .iconst(types::I8, i64::from(*zero_on_free));
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.arena_enter, self.builder.func);
                let call = self
                    .builder
                    .ins()
                    .call(f, &[rid, cap64, zof, file_p, file_l, line, col]);
                let handle = self.builder.inst_results(call)[0];
                let zero_ptr = self.builder.ins().iconst(self.ptr_ty, 0);
                let is_null = self.builder.ins().icmp(IntCC::Equal, handle, zero_ptr);
                self.emit_check_or_continue(
                    is_null,
                    "failed to initialize @arena buffer",
                    "ไม่สามารถจองหน่วยความจำสำหรับ @arena ได้",
                    &inst.span,
                )?;
                LoweredVal::Scalar(handle)
            }
            IrInstKind::ArenaAlloc {
                handle,
                len,
                elem_size,
                elem_align,
            } => {
                let h = self.scalar(*handle, &inst.span)?;
                let count = self.scalar(*len, &inst.span)?;
                let count64 = if self.ptr_ty == types::I64 {
                    count
                } else {
                    self.builder.ins().uextend(types::I64, count)
                };
                let ptr = self.emit_arena_alloc(h, count64, *elem_size, *elem_align, &inst.span)?;
                LoweredVal::Str(ptr, count)
            }
            IrInstKind::ArenaConcat { handle, parts } => {
                let h = self.scalar(*handle, &inst.span)?;
                let (base, count) = self.lower_text_parts(parts, &inst.span)?;
                let len_slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let len_ptr = self.builder.ins().stack_addr(self.ptr_ty, len_slot, 0);
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.arena_concat, self.builder.func);
                let call = self
                    .builder
                    .ins()
                    .call(f, &[h, base, count, len_ptr, file_p, file_l, line, col]);
                let ptr = self.builder.inst_results(call)[0];
                let zero_ptr = self.builder.ins().iconst(self.ptr_ty, 0);
                let is_null = self.builder.ins().icmp(IntCC::Equal, ptr, zero_ptr);
                self.emit_check_or_continue(
                    is_null,
                    "arena capacity exceeded",
                    "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                    &inst.span,
                )?;
                let len = self
                    .builder
                    .ins()
                    .load(types::I64, MemFlags::new(), len_ptr, 0);
                let len = if self.ptr_ty == types::I64 {
                    len
                } else {
                    self.builder.ins().ireduce(self.ptr_ty, len)
                };
                LoweredVal::Str(ptr, len)
            }
            IrInstKind::ArenaCopyStr { handle, src } => {
                let h = self.scalar(*handle, &inst.span)?;
                let (src_p, src_l) = self.str_pair(*src, &inst.span)?;
                let src_l64 = if self.ptr_ty == types::I64 {
                    src_l
                } else {
                    self.builder.ins().uextend(types::I64, src_l)
                };
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.arena_copy_str, self.builder.func);
                let call = self
                    .builder
                    .ins()
                    .call(f, &[h, src_p, src_l64, file_p, file_l, line, col]);
                let ptr = self.builder.inst_results(call)[0];
                let zero_ptr = self.builder.ins().iconst(self.ptr_ty, 0);
                let is_null = self.builder.ins().icmp(IntCC::Equal, ptr, zero_ptr);
                self.emit_check_or_continue(
                    is_null,
                    "arena capacity exceeded",
                    "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                    &inst.span,
                )?;
                LoweredVal::Str(ptr, src_l)
            }
            IrInstKind::ArenaExit {
                handle,
                region_id,
                zero_on_free,
            } => {
                let h = self.scalar(*handle, &inst.span)?;
                let rid = self.builder.ins().iconst(types::I32, i64::from(*region_id));
                let zof = self
                    .builder
                    .ins()
                    .iconst(types::I8, i64::from(*zero_on_free));
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.arena_exit, self.builder.func);
                self.builder
                    .ins()
                    .call(f, &[h, rid, zof, file_p, file_l, line, col]);
                LoweredVal::Void
            }
            IrInstKind::StackAlloc { size, align } => {
                let align_shift = (*align).max(1).ilog2() as u8;
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    (*size).max(1),
                    align_shift,
                ));
                let addr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                LoweredVal::Scalar(addr)
            }
            IrInstKind::PtrOffset { base, offset } => {
                let b = self.scalar(*base, &inst.span)?;
                let addr = self.builder.ins().iadd_imm(b, i64::from(*offset));
                LoweredVal::Scalar(addr)
            }
            IrInstKind::ScopeEnter => {
                let f = self
                    .module
                    .declare_func_in_func(self.rt.scope_enter, self.builder.func);
                let call = self.builder.ins().call(f, &[]);
                let p = self.builder.inst_results(call)[0];
                let zero = self.builder.ins().iconst(self.ptr_ty, 0);
                let is_null = self.builder.ins().icmp(IntCC::Equal, p, zero);
                self.emit_check_or_continue(
                    is_null,
                    "out of memory",
                    "หน่วยความจำไม่พอ",
                    &inst.span,
                )?;
                LoweredVal::Scalar(p)
            }
            IrInstKind::ScopeExit { scope, early } => {
                let s = self.scalar(*scope, &inst.span)?;
                let e = self.builder.ins().iconst(types::I8, i64::from(*early));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.scope_exit, self.builder.func);
                self.builder.ins().call(f, &[s, e]);
                if self.is_jit {
                    let pf = self
                        .module
                        .declare_func_in_func(self.rt.panicked, self.builder.func);
                    let pc = self.builder.ins().call(pf, &[]);
                    let pflag = self.builder.inst_results(pc)[0];
                    let abort_bb = self.builder.create_block();
                    let cont_bb = self.builder.create_block();
                    self.builder.ins().brif(pflag, abort_bb, &[], cont_bb, &[]);
                    self.builder.switch_to_block(abort_bb);
                    self.builder.seal_block(abort_bb);
                    self.emit_zero_return();
                    self.builder.switch_to_block(cont_bb);
                    self.builder.seal_block(cont_bb);
                }
                LoweredVal::Void
            }
            IrInstKind::TaskSpawn {
                scope,
                thunk_func,
                drop_thunk_func,
                payload_ptr,
                payload_len,
                result_offset,
                result_size,
            } => {
                let s = self.scalar(*scope, &inst.span)?;
                let Some(&thunk_cl) = self.func_ids.get(thunk_func) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("missing thunk function id {}", thunk_func.0),
                        format!("ไม่พบ thunk function id {}", thunk_func.0),
                    ));
                };
                let thunk_ref = self
                    .module
                    .declare_func_in_func(thunk_cl, self.builder.func);
                let thunk_addr = self.builder.ins().func_addr(self.ptr_ty, thunk_ref);
                let drop_addr = if let Some(drop_fid) = drop_thunk_func {
                    let Some(&drop_cl) = self.func_ids.get(drop_fid) else {
                        return Err(backend_err(
                            &inst.span,
                            format!("missing drop thunk function id {}", drop_fid.0),
                            format!("ไม่พบ drop thunk function id {}", drop_fid.0),
                        ));
                    };
                    let drop_ref = self.module.declare_func_in_func(drop_cl, self.builder.func);
                    self.builder.ins().func_addr(self.ptr_ty, drop_ref)
                } else {
                    self.builder.ins().iconst(self.ptr_ty, 0)
                };
                let p = self.scalar(*payload_ptr, &inst.span)?;
                let plen = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(*payload_len));
                let roff = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(*result_offset));
                let rsz = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(*result_size));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.task_spawn, self.builder.func);
                let call = self
                    .builder
                    .ins()
                    .call(f, &[s, thunk_addr, drop_addr, p, plen, roff, rsz]);
                let task = self.builder.inst_results(call)[0];
                let zero = self.builder.ins().iconst(self.ptr_ty, 0);
                let is_null = self.builder.ins().icmp(IntCC::Equal, task, zero);
                self.emit_check_or_continue(
                    is_null,
                    "failed to spawn task",
                    "แตก task ขนานไม่สำเร็จ",
                    &inst.span,
                )?;
                LoweredVal::Scalar(task)
            }
            IrInstKind::TaskJoin {
                task,
                result_ptr,
                result_size,
            } => {
                let t = self.scalar(*task, &inst.span)?;
                let rptr = match result_ptr {
                    Some(rp) => self.scalar(*rp, &inst.span)?,
                    None => self.builder.ins().iconst(self.ptr_ty, 0),
                };
                let rsz = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(*result_size));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.task_join, self.builder.func);
                self.builder.ins().call(f, &[t, rptr, rsz]);
                if self.is_jit {
                    let pf = self
                        .module
                        .declare_func_in_func(self.rt.panicked, self.builder.func);
                    let pc = self.builder.ins().call(pf, &[]);
                    let pflag = self.builder.inst_results(pc)[0];
                    let abort_bb = self.builder.create_block();
                    let cont_bb = self.builder.create_block();
                    self.builder.ins().brif(pflag, abort_bb, &[], cont_bb, &[]);
                    self.builder.switch_to_block(abort_bb);
                    self.builder.seal_block(abort_bb);
                    self.emit_zero_return();
                    self.builder.switch_to_block(cont_bb);
                    self.builder.seal_block(cont_bb);
                }
                LoweredVal::Void
            }
            IrInstKind::LiveTransfer { ptr, kind, attach } => {
                let p = self.scalar(*ptr, &inst.span)?;
                let k = self.builder.ins().iconst(types::I8, i64::from(*kind as u8));
                let target = if *attach {
                    self.rt.live_attach
                } else {
                    self.rt.live_detach
                };
                let f = self.module.declare_func_in_func(target, self.builder.func);
                self.builder.ins().call(f, &[p, k]);
                LoweredVal::Void
            }
            IrInstKind::ScopeIsCancelled { scope } => {
                let s = self.scalar(*scope, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.scope_is_cancelled, self.builder.func);
                let call = self.builder.ins().call(f, &[s]);
                let raw = self.builder.inst_results(call)[0];
                let zero = self.builder.ins().iconst(types::I8, 0);
                let b = self.builder.ins().icmp(IntCC::NotEqual, raw, zero);
                LoweredVal::Scalar(b)
            }
            IrInstKind::ScopeCancel { scope } => {
                let s = self.scalar(*scope, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.scope_cancel, self.builder.func);
                self.builder.ins().call(f, &[s]);
                LoweredVal::Void
            }
            IrInstKind::ChanNew {
                cap,
                elem_size,
                elem_align,
                drop_elem_thunk,
            } => {
                let c = self.scalar(*cap, &inst.span)?;
                let c64 = if self.ptr_ty == types::I64 {
                    c
                } else {
                    self.builder.ins().uextend(types::I64, c)
                };
                let esz = self.builder.ins().iconst(types::I64, i64::from(*elem_size));
                let eal = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(*elem_align));
                let drop_addr = if let Some(drop_fid) = drop_elem_thunk {
                    let Some(&drop_cl) = self.func_ids.get(drop_fid) else {
                        return Err(backend_err(
                            &inst.span,
                            format!("missing channel drop thunk function id {}", drop_fid.0),
                            format!("ไม่พบ channel drop thunk function id {}", drop_fid.0),
                        ));
                    };
                    let drop_ref = self.module.declare_func_in_func(drop_cl, self.builder.func);
                    self.builder.ins().func_addr(self.ptr_ty, drop_ref)
                } else {
                    self.builder.ins().iconst(self.ptr_ty, 0)
                };
                let f = self
                    .module
                    .declare_func_in_func(self.rt.chan_new, self.builder.func);
                let call = self.builder.ins().call(f, &[c64, esz, eal, drop_addr]);
                let ptr = self.builder.inst_results(call)[0];
                let zero_ptr = self.builder.ins().iconst(self.ptr_ty, 0);
                let is_null = self.builder.ins().icmp(IntCC::Equal, ptr, zero_ptr);
                self.emit_check_or_continue(
                    is_null,
                    "failed to allocate Channel (capacity must be > 0)",
                    "ไม่สามารถจองหน่วยความจำสำหรับ Channel ได้ (ความจุต้องมากกว่า 0)",
                    &inst.span,
                )?;
                LoweredVal::Scalar(ptr)
            }
            IrInstKind::ChanSend {
                chan,
                val,
                elem_ty,
                result_id,
            } => {
                let cptr = self.scalar(*chan, &inst.span)?;
                let val_ptr = if let Some(v) = val {
                    let (es, ea) = elem_ty.size_and_align_with(
                        self.ir.structs(),
                        self.ir.results(),
                        self.ir.enums(),
                    );
                    let tmp = self.builder.create_sized_stack_slot(StackSlotData::new(
                        StackSlotKind::ExplicitSlot,
                        es.max(1),
                        align_shift(ea),
                    ));
                    let tmp_ptr = self.builder.ins().stack_addr(self.ptr_ty, tmp, 0);
                    let lv = self.values.get(v).copied().ok_or_else(|| {
                        backend_err(
                            &inst.span,
                            "undefined value in ChanSend",
                            "ไม่พบค่าใน ChanSend",
                        )
                    })?;
                    self.emit_store_ty(tmp_ptr, lv, *elem_ty, &inst.span)?;
                    tmp_ptr
                } else {
                    self.builder.ins().iconst(self.ptr_ty, 0)
                };
                let res = self.ir.results()[result_id.0 as usize].clone();
                let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size,
                    align_shift(res.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                let pay_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(base, i64::from(res.payload_offset));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.chan_send, self.builder.func);
                let call = self.builder.ins().call(f, &[cptr, val_ptr, pay_ptr]);
                let tag = self.builder.inst_results(call)[0];
                self.builder.ins().store(MemFlags::new(), tag, base, 0);
                LoweredVal::Scalar(base)
            }
            IrInstKind::ChanRecv {
                chan, result_id, ..
            } => {
                let cptr = self.scalar(*chan, &inst.span)?;
                let res = self.ir.results()[result_id.0 as usize].clone();
                let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size,
                    align_shift(res.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                let pay_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(base, i64::from(res.payload_offset));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.chan_recv, self.builder.func);
                let call = self.builder.ins().call(f, &[cptr, pay_ptr]);
                let tag = self.builder.inst_results(call)[0];
                self.builder.ins().store(MemFlags::new(), tag, base, 0);
                LoweredVal::Scalar(base)
            }
            IrInstKind::ChanClose { chan } => {
                let cptr = self.scalar(*chan, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.chan_close, self.builder.func);
                self.builder.ins().call(f, &[cptr]);
                LoweredVal::Void
            }
            IrInstKind::ChanFree { chan } => {
                let cptr = self.scalar(*chan, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.chan_free, self.builder.func);
                self.builder.ins().call(f, &[cptr]);
                LoweredVal::Void
            }
            IrInstKind::SlotMapNew {
                cap,
                elem_size,
                elem_align,
                zero_on_free,
            } => {
                let c = self.scalar(*cap, &inst.span)?;
                let c64 = if self.ptr_ty == types::I64 {
                    c
                } else {
                    self.builder.ins().uextend(types::I64, c)
                };
                let esz = self.builder.ins().iconst(types::I64, i64::from(*elem_size));
                let eal = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(*elem_align));
                let zof = self
                    .builder
                    .ins()
                    .iconst(types::I8, i64::from(*zero_on_free));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.slotmap_new, self.builder.func);
                let call = self.builder.ins().call(f, &[c64, esz, eal, zof]);
                let ptr = self.builder.inst_results(call)[0];
                let zero_ptr = self.builder.ins().iconst(self.ptr_ty, 0);
                let is_null = self.builder.ins().icmp(IntCC::Equal, ptr, zero_ptr);
                self.emit_check_or_continue(
                    is_null,
                    "failed to allocate SlotMap",
                    "ไม่สามารถจองหน่วยความจำสำหรับ SlotMap ได้",
                    &inst.span,
                )?;
                LoweredVal::Scalar(ptr)
            }
            IrInstKind::SlotMapInsert { map, val, elem_ty } => {
                let m = self.scalar(*map, &inst.span)?;
                let (esz, eal) = elem_ty.size_and_align_with(
                    self.ir.structs(),
                    self.ir.results(),
                    self.ir.enums(),
                );
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    esz.max(1),
                    align_shift(eal),
                ));
                let tmp_ptr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                let lv = self.val(*val, &inst.span)?;
                self.emit_store_ty(tmp_ptr, lv, *elem_ty, &inst.span)?;
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.slotmap_insert, self.builder.func);
                let call = self
                    .builder
                    .ins()
                    .call(f, &[m, tmp_ptr, file_p, file_l, line, col]);
                let handle = self.builder.inst_results(call)[0];
                let zero = self.builder.ins().iconst(types::I64, 0);
                let is_full = self.builder.ins().icmp(IntCC::Equal, handle, zero);
                self.emit_check_or_continue(
                    is_full,
                    "SlotMap capacity exceeded",
                    "ขนาดความจุของ SlotMap เต็ม",
                    &inst.span,
                )?;
                LoweredVal::Scalar(handle)
            }
            IrInstKind::SlotMapRemove { map, handle } => {
                let m = self.scalar(*map, &inst.span)?;
                let h = self.scalar(*handle, &inst.span)?;
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.slotmap_remove, self.builder.func);
                let call = self
                    .builder
                    .ins()
                    .call(f, &[m, h, file_p, file_l, line, col]);
                let ok = self.builder.inst_results(call)[0];
                LoweredVal::Scalar(ok)
            }
            IrInstKind::SlotMapGet {
                map,
                handle,
                result_id,
                elem_ty,
            } => {
                let m = self.scalar(*map, &inst.span)?;
                let h = self.scalar(*handle, &inst.span)?;
                let (esz, eal) = elem_ty.size_and_align_with(
                    self.ir.structs(),
                    self.ir.results(),
                    self.ir.enums(),
                );
                let out_ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    esz.max(1),
                    align_shift(eal),
                ));
                let out_ptr = self.builder.ins().stack_addr(self.ptr_ty, out_ss, 0);

                let res_meta = self.result_def(*result_id, &inst.span)?.clone();
                let res_ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res_meta.size.max(1),
                    align_shift(res_meta.align),
                ));
                let res_ptr = self.builder.ins().stack_addr(self.ptr_ty, res_ss, 0);

                let is_dev = self
                    .builder
                    .ins()
                    .iconst(types::I8, i64::from(self.ir.profile() == BuildProfile::Dev));
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let b_start = self
                    .builder
                    .ins()
                    .iconst(types::I64, inst.span.byte_start as i64);
                let b_end = self
                    .builder
                    .ins()
                    .iconst(types::I64, inst.span.byte_end as i64);

                let f = self
                    .module
                    .declare_func_in_func(self.rt.slotmap_get, self.builder.func);
                let call = self.builder.ins().call(
                    f,
                    &[
                        m, h, out_ptr, is_dev, file_p, file_l, line, col, b_start, b_end,
                    ],
                );
                let status = self.builder.inst_results(call)[0];

                let ok_bb = self.builder.create_block();
                let check_panic_bb = self.builder.create_block();
                let panic_bb = self.builder.create_block();
                let err_bb = self.builder.create_block();
                let done_bb = self.builder.create_block();

                let one = self.builder.ins().iconst(types::I8, 1);
                let is_ok = self.builder.ins().icmp(IntCC::Equal, status, one);
                self.builder
                    .ins()
                    .brif(is_ok, ok_bb, &[], check_panic_bb, &[]);

                self.builder.switch_to_block(check_panic_bb);
                let two = self.builder.ins().iconst(types::I8, 2);
                let is_panic = self.builder.ins().icmp(IntCC::Equal, status, two);
                self.builder
                    .ins()
                    .brif(is_panic, panic_bb, &[], err_bb, &[]);

                self.builder.switch_to_block(panic_bb);
                if self.is_jit {
                    self.emit_zero_return();
                } else {
                    self.builder
                        .ins()
                        .trap(TrapCode::user(1).unwrap_or(TrapCode::INTEGER_OVERFLOW));
                }

                self.builder.switch_to_block(ok_bb);
                let tag_ok = self.builder.ins().iconst(types::I8, 0);
                self.builder
                    .ins()
                    .store(MemFlags::new(), tag_ok, res_ptr, 0);
                let loaded = self.emit_load_ty(out_ptr, *elem_ty, &inst.span)?;
                let payload_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(res_ptr, i64::from(res_meta.payload_offset));
                self.emit_store_ty(payload_ptr, loaded, *elem_ty, &inst.span)?;
                self.builder.ins().jump(done_bb, &[]);

                self.builder.switch_to_block(err_bb);
                let clear_fn = self
                    .module
                    .declare_func_in_func(self.rt.err_trace_clear, self.builder.func);
                self.builder.ins().call(clear_fn, &[]);
                let push_fn = self
                    .module
                    .declare_func_in_func(self.rt.err_trace_push, self.builder.func);
                let kind_origin = self.builder.ins().iconst(types::I8, 0);
                self.builder
                    .ins()
                    .call(push_fn, &[file_p, file_l, line, col, kind_origin]);
                let tag_err = self.builder.ins().iconst(types::I8, 1);
                self.builder
                    .ins()
                    .store(MemFlags::new(), tag_err, res_ptr, 0);
                let (ep, el) = self.rodata_ptr_and_len(b"stale handle", &inst.span)?;
                let err_payload_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(res_ptr, i64::from(res_meta.payload_offset));
                self.emit_store_ty(
                    err_payload_ptr,
                    LoweredVal::Str(ep, el),
                    IrType::Str,
                    &inst.span,
                )?;
                self.builder.ins().jump(done_bb, &[]);

                self.builder.seal_block(check_panic_bb);
                self.builder.seal_block(panic_bb);
                self.builder.seal_block(ok_bb);
                self.builder.seal_block(err_bb);
                self.builder.seal_block(done_bb);
                self.builder.switch_to_block(done_bb);
                LoweredVal::Scalar(res_ptr)
            }
            IrInstKind::SlotMapLen { map } => {
                let m = self.scalar(*map, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.slotmap_len, self.builder.func);
                let call = self.builder.ins().call(f, &[m]);
                let len = self.builder.inst_results(call)[0];
                LoweredVal::Scalar(len)
            }
            IrInstKind::SlotMapFree { map } => {
                let m = self.scalar(*map, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.slotmap_free, self.builder.func);
                self.builder.ins().call(f, &[m]);
                LoweredVal::Void
            }
            IrInstKind::StrByteAt { val, index } => {
                let (ptr, len) = self.str_pair(*val, &inst.span)?;
                let idx = self.scalar(*index, &inst.span)?;
                self.emit_index_check(
                    idx,
                    len,
                    "string index out of bounds",
                    "ดัชนีของสตริงเกินขอบเขต",
                    &inst.span,
                )?;
                let byte_ptr = self.builder.ins().iadd(ptr, idx);
                let byte =
                    self.builder
                        .ins()
                        .load(types::I8, MemFlags::new().with_notrap(), byte_ptr, 0);
                LoweredVal::Scalar(byte)
            }
            IrInstKind::TestFail { msg } => {
                let (msg_p, msg_l) = self.str_pair(*msg, &inst.span)?;
                let msg_l64 = if self.ptr_ty == types::I64 {
                    msg_l
                } else {
                    self.builder.ins().uextend(types::I64, msg_l)
                };
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.test_fail, self.builder.func);
                self.builder
                    .ins()
                    .call(f, &[msg_p, msg_l64, file_p, file_l, line, col]);
                if self.is_jit {
                    self.emit_zero_return();
                    let dead_bb = self.builder.create_block();
                    self.builder.switch_to_block(dead_bb);
                    self.builder.seal_block(dead_bb);
                }
                LoweredVal::Void
            }
            IrInstKind::TestAssert { cond, msg } => {
                let c = self.scalar(*cond, &inst.span)?;
                let ok_bb = self.builder.create_block();
                let fail_bb = self.builder.create_block();
                self.builder.ins().brif(c, ok_bb, &[], fail_bb, &[]);

                self.builder.switch_to_block(fail_bb);
                let (msg_p, msg_l) = self.str_pair(*msg, &inst.span)?;
                let msg_l64 = if self.ptr_ty == types::I64 {
                    msg_l
                } else {
                    self.builder.ins().uextend(types::I64, msg_l)
                };
                let (file_p, file_l) =
                    self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                let line = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.line));
                let col = self
                    .builder
                    .ins()
                    .iconst(types::I32, i64::from(inst.span.col));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.test_fail, self.builder.func);
                self.builder
                    .ins()
                    .call(f, &[msg_p, msg_l64, file_p, file_l, line, col]);
                if self.is_jit {
                    self.emit_zero_return();
                } else {
                    self.builder
                        .ins()
                        .trap(TrapCode::user(1).unwrap_or(TrapCode::INTEGER_OVERFLOW));
                }

                self.builder.seal_block(fail_bb);
                self.builder.seal_block(ok_bb);
                self.builder.switch_to_block(ok_bb);
                LoweredVal::Void
            }
            IrInstKind::StdCall {
                op,
                args,
                result_id,
            } => {
                use vex_ir::StdOp;
                let to_u64 = |b: &mut FunctionBuilder<'_>, v: ClValue, ptr_ty: ClType| {
                    if ptr_ty == types::I64 {
                        v
                    } else {
                        b.ins().uextend(types::I64, v)
                    }
                };
                match op {
                    StdOp::TextUtf8ByteLen
                    | StdOp::TextUtf8CodepointCount
                    | StdOp::TextUtf8GraphemeCount => {
                        let (p, l) = self.str_pair(args[0], &inst.span)?;
                        let l64 = to_u64(&mut self.builder, l, self.ptr_ty);
                        let rid = match op {
                            StdOp::TextUtf8ByteLen => self.rt.text_byte_len,
                            StdOp::TextUtf8CodepointCount => self.rt.text_cp_count,
                            _ => self.rt.text_grapheme_count,
                        };
                        let f = self.module.declare_func_in_func(rid, self.builder.func);
                        let call = self.builder.ins().call(f, &[p, l64]);
                        let v = self.builder.inst_results(call)[0];
                        let out = if self.ptr_ty == types::I64 {
                            v
                        } else {
                            self.builder.ins().ireduce(self.ptr_ty, v)
                        };
                        LoweredVal::Scalar(out)
                    }
                    StdOp::TextGraphemeNext => {
                        let (p, l) = self.str_pair(args[0], &inst.span)?;
                        let l64 = to_u64(&mut self.builder, l, self.ptr_ty);
                        let idx = self.scalar(args[1], &inst.span)?;
                        let idx64 = to_u64(&mut self.builder, idx, self.ptr_ty);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.text_grapheme_next, self.builder.func);
                        let call = self.builder.ins().call(f, &[p, l64, idx64]);
                        let v = self.builder.inst_results(call)[0];
                        let out = if self.ptr_ty == types::I64 {
                            v
                        } else {
                            self.builder.ins().ireduce(self.ptr_ty, v)
                        };
                        LoweredVal::Scalar(out)
                    }
                    StdOp::TextNfc => {
                        let (p, l) = self.str_pair(args[0], &inst.span)?;
                        let l64 = to_u64(&mut self.builder, l, self.ptr_ty);
                        let op_slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            16,
                            3,
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, op_slot, 0);
                        let len_ptr = self.builder.ins().iadd_imm(base, 8);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.text_nfc, self.builder.func);
                        let _ = self.builder.ins().call(f, &[p, l64, base, len_ptr]);
                        let out_p = self
                            .builder
                            .ins()
                            .load(self.ptr_ty, MemFlags::new(), base, 0);
                        let is_null = self.builder.ins().icmp_imm(IntCC::Equal, out_p, 0);
                        self.emit_check_or_continue(
                            is_null,
                            "out of memory",
                            "หน่วยความจำไม่พอ",
                            &inst.span,
                        )?;
                        let out_l =
                            self.builder
                                .ins()
                                .load(types::I64, MemFlags::new(), len_ptr, 0);
                        let out_l_p = if self.ptr_ty == types::I64 {
                            out_l
                        } else {
                            self.builder.ins().ireduce(self.ptr_ty, out_l)
                        };
                        LoweredVal::Str(out_p, out_l_p)
                    }
                    StdOp::TextIsValidUtf8 => {
                        let (p, l) = self.str_pair(args[0], &inst.span)?;
                        let l64 = to_u64(&mut self.builder, l, self.ptr_ty);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.text_is_valid_utf8, self.builder.func);
                        let call = self.builder.ins().call(f, &[p, l64]);
                        LoweredVal::Scalar(self.builder.inst_results(call)[0])
                    }
                    StdOp::IoPrint | StdOp::IoPrintln | StdOp::IoEprint => {
                        let (p, l) = self.str_pair(args[0], &inst.span)?;
                        let l64 = to_u64(&mut self.builder, l, self.ptr_ty);
                        let rid = match op {
                            StdOp::IoPrint => self.rt.io_print,
                            StdOp::IoPrintln => self.rt.io_println,
                            _ => self.rt.io_eprint,
                        };
                        let f = self.module.declare_func_in_func(rid, self.builder.func);
                        let _ = self.builder.ins().call(f, &[p, l64]);
                        LoweredVal::Void
                    }
                    StdOp::TextFromUtf8 => {
                        let rid = (*result_id).ok_or_else(|| {
                            backend_err(
                                &inst.span,
                                "missing ResultId for text.from_utf8",
                                "ขาด ResultId",
                            )
                        })?;
                        let res = self.ir.results()[rid.0 as usize].clone();
                        let handle = self.scalar(args[0], &inst.span)?;
                        let (p, l) = self.str_pair(args[1], &inst.span)?;
                        let l64 = to_u64(&mut self.builder, l, self.ptr_ty);
                        let start = self.scalar(args[2], &inst.span)?;
                        let start = to_u64(&mut self.builder, start, self.ptr_ty);
                        let end = self.scalar(args[3], &inst.span)?;
                        let end = to_u64(&mut self.builder, end, self.ptr_ty);
                        let (file_p, file_l) =
                            self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                        let line = self
                            .builder
                            .ins()
                            .iconst(types::I32, i64::from(inst.span.line));
                        let col = self
                            .builder
                            .ins()
                            .iconst(types::I32, i64::from(inst.span.col));
                        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            res.size,
                            align_shift(res.align),
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                        let pay_ptr = self
                            .builder
                            .ins()
                            .iadd_imm(base, i64::from(res.payload_offset));
                        let len_ptr = self.builder.ins().iadd_imm(pay_ptr, 8);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.text_from_utf8, self.builder.func);
                        let call = self.builder.ins().call(
                            f,
                            &[
                                handle, p, l64, start, end, file_p, file_l, line, col, pay_ptr,
                                len_ptr,
                            ],
                        );
                        let tag = self.builder.inst_results(call)[0];
                        let is_full = self.builder.ins().icmp_imm(IntCC::Equal, tag, 2);
                        self.emit_check_or_continue(
                            is_full,
                            "arena capacity exceeded",
                            "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                            &inst.span,
                        )?;
                        self.builder.ins().store(MemFlags::new(), tag, base, 0);
                        LoweredVal::Scalar(base)
                    }
                    StdOp::IoPrintInt { stderr, .. }
                    | StdOp::IoPrintBool { stderr }
                    | StdOp::IoPrintFloat { stderr, .. } => {
                        let v = self.scalar(args[0], &inst.span)?;
                        let kind = match op {
                            StdOp::IoPrintInt { signed, .. } => TextKind::Int { signed: *signed },
                            StdOp::IoPrintFloat { single, .. } => {
                                TextKind::Float { single: *single }
                            }
                            _ => TextKind::Bool,
                        };
                        let bits = self.text_scalar_bits(kind, v);
                        let kind = self.builder.ins().iconst(types::I8, text_kind_code(kind));
                        let to_stderr = self.builder.ins().iconst(types::I8, i64::from(*stderr));
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.io_print_scalar, self.builder.func);
                        let _ = self.builder.ins().call(f, &[bits, kind, to_stderr]);
                        LoweredVal::Void
                    }
                    StdOp::IoReadLine => {
                        let rid = (*result_id).ok_or_else(|| {
                            backend_err(
                                &inst.span,
                                "missing ResultId for io.read_line",
                                "ขาด ResultId",
                            )
                        })?;
                        let res = self.ir.results()[rid.0 as usize].clone();
                        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            res.size,
                            align_shift(res.align),
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                        let pay_ptr = self
                            .builder
                            .ins()
                            .iadd_imm(base, i64::from(res.payload_offset));
                        let len_ptr = self.builder.ins().iadd_imm(pay_ptr, 8);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.io_read_line, self.builder.func);
                        let call = self.builder.ins().call(f, &[pay_ptr, len_ptr]);
                        let tag = self.builder.inst_results(call)[0];
                        self.builder.ins().store(MemFlags::new(), tag, base, 0);
                        LoweredVal::Scalar(base)
                    }
                    StdOp::OsArgs => {
                        let op_slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            16,
                            3,
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, op_slot, 0);
                        let len_ptr = self.builder.ins().iadd_imm(base, 8);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.os_args, self.builder.func);
                        let call = self.builder.ins().call(f, &[base, len_ptr]);
                        let status = self.builder.inst_results(call)[0];
                        let no_memory = self.builder.ins().icmp_imm(IntCC::Equal, status, 1);
                        self.emit_check_or_continue(
                            no_memory,
                            "out of memory",
                            "หน่วยความจำไม่พอ",
                            &inst.span,
                        )?;
                        let bad_text = self.builder.ins().icmp_imm(IntCC::Equal, status, 2);
                        self.emit_check_or_continue(
                            bad_text,
                            "command-line argument is not valid UTF-8",
                            "อาร์กิวเมนต์ของโปรแกรมไม่ใช่ UTF-8 ที่ถูกต้อง",
                            &inst.span,
                        )?;
                        let out_p = self
                            .builder
                            .ins()
                            .load(self.ptr_ty, MemFlags::new(), base, 0);
                        let out_l =
                            self.builder
                                .ins()
                                .load(types::I64, MemFlags::new(), len_ptr, 0);
                        let out_l_p = if self.ptr_ty == types::I64 {
                            out_l
                        } else {
                            self.builder.ins().ireduce(self.ptr_ty, out_l)
                        };
                        LoweredVal::Str(out_p, out_l_p)
                    }
                    StdOp::OsGetenv => {
                        let rid = (*result_id).ok_or_else(|| {
                            backend_err(
                                &inst.span,
                                "missing ResultId for os.getenv",
                                "ขาด ResultId",
                            )
                        })?;
                        let res = self.ir.results()[rid.0 as usize].clone();
                        let (kp, kl) = self.str_pair(args[0], &inst.span)?;
                        let kl64 = to_u64(&mut self.builder, kl, self.ptr_ty);
                        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            res.size,
                            align_shift(res.align),
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                        let pay_ptr = self
                            .builder
                            .ins()
                            .iadd_imm(base, i64::from(res.payload_offset));
                        let len_ptr = self.builder.ins().iadd_imm(pay_ptr, 8);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.os_getenv, self.builder.func);
                        let call = self.builder.ins().call(f, &[kp, kl64, pay_ptr, len_ptr]);
                        let tag = self.builder.inst_results(call)[0];
                        self.builder.ins().store(MemFlags::new(), tag, base, 0);
                        LoweredVal::Scalar(base)
                    }
                    StdOp::OsExit => {
                        let code = self.scalar(args[0], &inst.span)?;
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.os_exit, self.builder.func);
                        let _ = self.builder.ins().call(f, &[code]);
                        if self.is_jit {
                            let panicked_ref = self
                                .module
                                .declare_func_in_func(self.rt.panicked, self.builder.func);
                            let pcall = self.builder.ins().call(panicked_ref, &[]);
                            let pflag = self.builder.inst_results(pcall)[0];
                            self.emit_check_or_continue(
                                pflag,
                                "`os.exit` is forbidden inside `vex test`",
                                "ไม่อนุญาตให้เรียก `os.exit` ภายใน `vex test`",
                                &inst.span,
                            )?;
                        }
                        LoweredVal::Void
                    }
                    StdOp::ClockNowMs => {
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.clock_now_ms, self.builder.func);
                        let call = self.builder.ins().call(f, &[]);
                        LoweredVal::Scalar(self.builder.inst_results(call)[0])
                    }
                    StdOp::FsReadDir => {
                        let rid = (*result_id).ok_or_else(|| {
                            backend_err(
                                &inst.span,
                                "missing ResultId for fs.read_dir",
                                "ขาด ResultId",
                            )
                        })?;
                        let res = self.ir.results()[rid.0 as usize].clone();
                        let arena = self.scalar(args[0], &inst.span)?;
                        let (p, l) = self.str_pair(args[1], &inst.span)?;
                        let l64 = to_u64(&mut self.builder, l, self.ptr_ty);
                        let names = self.scalar(args[2], &inst.span)?;
                        let (file_p, file_l) =
                            self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                        let at = |v: u32| i64::from(v);
                        let line = self.builder.ins().iconst(types::I32, at(inst.span.line));
                        let col = self.builder.ins().iconst(types::I32, at(inst.span.col));
                        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            res.size,
                            align_shift(res.align),
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                        let payload = self
                            .builder
                            .ins()
                            .iadd_imm(base, i64::from(res.payload_offset));
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.fs_read_dir, self.builder.func);
                        let call = self.builder.ins().call(
                            f,
                            &[arena, p, l64, names, file_p, file_l, line, col, payload],
                        );
                        let tag = self.builder.inst_results(call)[0];
                        for (code, en, th) in [
                            (
                                2,
                                "arena capacity exceeded",
                                "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                            ),
                            (3, "out of memory", "หน่วยความจำไม่พอ"),
                        ] {
                            let failed = self.builder.ins().icmp_imm(IntCC::Equal, tag, code);
                            self.emit_check_or_continue(failed, en, th, &inst.span)?;
                        }
                        self.builder.ins().store(MemFlags::new(), tag, base, 0);
                        LoweredVal::Scalar(base)
                    }
                    StdOp::FsExists => {
                        self.lower_fs_call(self.rt.fs_exists, args, *result_id, &inst.span)?
                    }
                    StdOp::FsIsDir => {
                        self.lower_fs_call(self.rt.fs_is_dir, args, *result_id, &inst.span)?
                    }
                    StdOp::FsCreateDir => {
                        self.lower_fs_call(self.rt.fs_create_dir, args, *result_id, &inst.span)?
                    }
                    StdOp::FsRemoveFile => {
                        self.lower_fs_call(self.rt.fs_remove_file, args, *result_id, &inst.span)?
                    }
                    StdOp::FsRemoveDir => {
                        self.lower_fs_call(self.rt.fs_remove_dir, args, *result_id, &inst.span)?
                    }
                    StdOp::FsRename => {
                        self.lower_fs_call(self.rt.fs_rename, args, *result_id, &inst.span)?
                    }
                    StdOp::FsReadFile => {
                        self.lower_fs_call(self.rt.fs_read_file, args, *result_id, &inst.span)?
                    }
                    StdOp::FsReadToVec => {
                        let rid = (*result_id).ok_or_else(|| {
                            backend_err(
                                &inst.span,
                                "missing ResultId for fs.read_to_vec",
                                "ขาด ResultId",
                            )
                        })?;
                        let res = self.ir.results()[rid.0 as usize].clone();
                        let (path_p, path_l) = self.str_pair(args[0], &inst.span)?;
                        let path_l64 = to_u64(&mut self.builder, path_l, self.ptr_ty);
                        let out_vec = self.scalar(args[1], &inst.span)?;
                        let max_raw = self.scalar(args[2], &inst.span)?;
                        let max_bytes = to_u64(&mut self.builder, max_raw, self.ptr_ty);
                        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            res.size,
                            align_shift(res.align),
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                        let payload = self
                            .builder
                            .ins()
                            .iadd_imm(base, i64::from(res.payload_offset));
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.fs_read_to_vec, self.builder.func);
                        let call = self
                            .builder
                            .ins()
                            .call(f, &[path_p, path_l64, out_vec, max_bytes, payload]);
                        let tag = self.builder.inst_results(call)[0];
                        let oom = self.builder.ins().icmp_imm(IntCC::Equal, tag, 2);
                        self.emit_check_or_continue(
                            oom,
                            "out of memory",
                            "หน่วยความจำไม่พอ",
                            &inst.span,
                        )?;
                        self.builder.ins().store(MemFlags::new(), tag, base, 0);
                        LoweredVal::Scalar(base)
                    }
                    StdOp::FsWriteFile { append, .. } => {
                        let func = if *append {
                            self.rt.fs_append_file
                        } else {
                            self.rt.fs_write_file
                        };
                        self.lower_fs_call(func, args, *result_id, &inst.span)?
                    }
                    StdOp::ProcessRun | StdOp::ProcessRunIn => {
                        let with_dir = *op == StdOp::ProcessRunIn;
                        let rid = (*result_id).ok_or_else(|| {
                            backend_err(
                                &inst.span,
                                "missing ResultId for std/process",
                                "ขาด ResultId",
                            )
                        })?;
                        let res = self.ir.results()[rid.0 as usize].clone();
                        let has_dir = self.builder.ins().iconst(types::I8, i64::from(with_dir));
                        let (dir_p, dir_l, argv_idx) = if with_dir {
                            let (p, l) = self.str_pair(args[0], &inst.span)?;
                            (p, to_u64(&mut self.builder, l, self.ptr_ty), 1)
                        } else {
                            (
                                self.builder.ins().iconst(self.ptr_ty, 0),
                                self.builder.ins().iconst(types::I64, 0),
                                0,
                            )
                        };
                        let (args_p, args_l) = self.str_pair(args[argv_idx], &inst.span)?;
                        let args_l64 = to_u64(&mut self.builder, args_l, self.ptr_ty);
                        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            res.size,
                            align_shift(res.align),
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                        let payload = self
                            .builder
                            .ins()
                            .iadd_imm(base, i64::from(res.payload_offset));
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.process_run, self.builder.func);
                        let call = self
                            .builder
                            .ins()
                            .call(f, &[has_dir, dir_p, dir_l, args_p, args_l64, payload]);
                        let tag = self.builder.inst_results(call)[0];
                        self.builder.ins().store(MemFlags::new(), tag, base, 0);
                        LoweredVal::Scalar(base)
                    }
                    StdOp::ProcessCapture | StdOp::ProcessCaptureIn => {
                        let with_dir = *op == StdOp::ProcessCaptureIn;
                        let rid = (*result_id).ok_or_else(|| {
                            backend_err(
                                &inst.span,
                                "missing ResultId for std/process",
                                "ขาด ResultId",
                            )
                        })?;
                        let res = self.ir.results()[rid.0 as usize].clone();
                        let has_dir = self.builder.ins().iconst(types::I8, i64::from(with_dir));
                        let (dir_p, dir_l, idx) = if with_dir {
                            let (p, l) = self.str_pair(args[0], &inst.span)?;
                            (p, to_u64(&mut self.builder, l, self.ptr_ty), 1)
                        } else {
                            (
                                self.builder.ins().iconst(self.ptr_ty, 0),
                                self.builder.ins().iconst(types::I64, 0),
                                0,
                            )
                        };
                        let (args_p, args_l) = self.str_pair(args[idx], &inst.span)?;
                        let args_l64 = to_u64(&mut self.builder, args_l, self.ptr_ty);
                        let out_vec = self.scalar(args[idx + 1], &inst.span)?;
                        let err_vec = self.scalar(args[idx + 2], &inst.span)?;
                        let max_raw = self.scalar(args[idx + 3], &inst.span)?;
                        let max_bytes = to_u64(&mut self.builder, max_raw, self.ptr_ty);
                        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            res.size,
                            align_shift(res.align),
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                        let payload = self
                            .builder
                            .ins()
                            .iadd_imm(base, i64::from(res.payload_offset));
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.process_capture, self.builder.func);
                        let call = self.builder.ins().call(
                            f,
                            &[
                                has_dir, dir_p, dir_l, args_p, args_l64, out_vec, err_vec,
                                max_bytes, payload,
                            ],
                        );
                        let tag = self.builder.inst_results(call)[0];
                        let oom = self.builder.ins().icmp_imm(IntCC::Equal, tag, 2);
                        self.emit_check_or_continue(
                            oom,
                            "out of memory",
                            "หน่วยความจำไม่พอ",
                            &inst.span,
                        )?;
                        self.builder.ins().store(MemFlags::new(), tag, base, 0);
                        LoweredVal::Scalar(base)
                    }
                    StdOp::FmtAppend { kind } => {
                        let out_vec = self.scalar(args[0], &inst.span)?;
                        let kind_v = self.builder.ins().iconst(types::I8, i64::from(kind.code()));
                        let raw_num = self.scalar(args[1], &inst.span)?;
                        let bits = if *kind == vex_ir::FmtKind::Fixed {
                            self.builder
                                .ins()
                                .bitcast(types::I64, MemFlags::new(), raw_num)
                        } else {
                            raw_num
                        };
                        let param_raw = self.scalar(args[2], &inst.span)?;
                        let param = to_u64(&mut self.builder, param_raw, self.ptr_ty);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.fmt_append, self.builder.func);
                        let call = self.builder.ins().call(f, &[out_vec, kind_v, bits, param]);
                        let failed = self.builder.inst_results(call)[0];
                        self.emit_check_or_continue(
                            failed,
                            "out of memory",
                            "หน่วยความจำไม่พอ",
                            &inst.span,
                        )?;
                        LoweredVal::Void
                    }
                    StdOp::FmtArena { kind } => {
                        let h = self.scalar(args[0], &inst.span)?;
                        let kind_v = self.builder.ins().iconst(types::I8, i64::from(kind.code()));
                        let raw_num = self.scalar(args[1], &inst.span)?;
                        let bits = if *kind == vex_ir::FmtKind::Fixed {
                            self.builder
                                .ins()
                                .bitcast(types::I64, MemFlags::new(), raw_num)
                        } else {
                            raw_num
                        };
                        let param_raw = self.scalar(args[2], &inst.span)?;
                        let param = to_u64(&mut self.builder, param_raw, self.ptr_ty);
                        let len_slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            8,
                            3,
                        ));
                        let len_ptr = self.builder.ins().stack_addr(self.ptr_ty, len_slot, 0);
                        let (file_p, file_l) =
                            self.rodata_ptr_and_len(inst.span.file.as_bytes(), &inst.span)?;
                        let line = self
                            .builder
                            .ins()
                            .iconst(types::I32, i64::from(inst.span.line));
                        let col = self
                            .builder
                            .ins()
                            .iconst(types::I32, i64::from(inst.span.col));
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.fmt_arena, self.builder.func);
                        let call = self.builder.ins().call(
                            f,
                            &[h, kind_v, bits, param, len_ptr, file_p, file_l, line, col],
                        );
                        let ptr = self.builder.inst_results(call)[0];
                        let zero_ptr = self.builder.ins().iconst(self.ptr_ty, 0);
                        let is_null = self.builder.ins().icmp(IntCC::Equal, ptr, zero_ptr);
                        self.emit_check_or_continue(
                            is_null,
                            "arena capacity exceeded",
                            "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                            &inst.span,
                        )?;
                        let len = self
                            .builder
                            .ins()
                            .load(types::I64, MemFlags::new(), len_ptr, 0);
                        let len = if self.ptr_ty == types::I64 {
                            len
                        } else {
                            self.builder.ins().ireduce(self.ptr_ty, len)
                        };
                        LoweredVal::Str(ptr, len)
                    }
                    StdOp::NetTcpConnect => {
                        let rid = (*result_id).ok_or_else(|| {
                            backend_err(
                                &inst.span,
                                "missing ResultId for net.tcp_connect",
                                "ขาด ResultId",
                            )
                        })?;
                        let res = self.ir.results()[rid.0 as usize].clone();
                        let (ap, al) = self.str_pair(args[0], &inst.span)?;
                        let al64 = to_u64(&mut self.builder, al, self.ptr_ty);
                        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            res.size,
                            align_shift(res.align),
                        ));
                        let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                        let pay_ptr = self
                            .builder
                            .ins()
                            .iadd_imm(base, i64::from(res.payload_offset));
                        let len_ptr = self.builder.ins().iadd_imm(pay_ptr, 8);
                        let f = self
                            .module
                            .declare_func_in_func(self.rt.net_tcp_connect, self.builder.func);
                        let call = self.builder.ins().call(f, &[ap, al64, pay_ptr, len_ptr]);
                        let fd = self.builder.inst_results(call)[0];
                        let neg1 = self.builder.ins().iconst(types::I32, -1);
                        let is_err = self.builder.ins().icmp(IntCC::Equal, fd, neg1);
                        let one = self.builder.ins().iconst(types::I8, 1);
                        let zero = self.builder.ins().iconst(types::I8, 0);
                        let tag = self.builder.ins().select(is_err, one, zero);
                        self.builder.ins().store(MemFlags::new(), tag, base, 0);
                        let ok_bb = self.builder.create_block();
                        let done_bb = self.builder.create_block();
                        self.builder.ins().brif(is_err, done_bb, &[], ok_bb, &[]);
                        self.builder.switch_to_block(ok_bb);
                        self.builder.ins().store(MemFlags::new(), fd, pay_ptr, 0);
                        self.builder.ins().jump(done_bb, &[]);
                        self.builder.seal_block(ok_bb);
                        self.builder.seal_block(done_bb);
                        self.builder.switch_to_block(done_bb);
                        LoweredVal::Scalar(base)
                    }
                }
            }
            IrInstKind::VecNew {
                cap,
                elem_size,
                elem_align,
            } => {
                let c = self.scalar(*cap, &inst.span)?;
                let c64 = if self.ptr_ty == types::I64 {
                    c
                } else {
                    self.builder.ins().uextend(types::I64, c)
                };
                let es = self.builder.ins().iconst(types::I64, i64::from(*elem_size));
                let ea = self
                    .builder
                    .ins()
                    .iconst(types::I64, i64::from(*elem_align));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.vec_new, self.builder.func);
                let call = self.builder.ins().call(f, &[c64, es, ea]);
                let ptr = self.builder.inst_results(call)[0];
                let is_null = self.builder.ins().icmp_imm(IntCC::Equal, ptr, 0);
                self.emit_check_or_continue(
                    is_null,
                    "out of memory",
                    "หน่วยความจำไม่พอ",
                    &inst.span,
                )?;
                LoweredVal::Scalar(ptr)
            }
            IrInstKind::VecPush { vec, val, elem_ty } => {
                let vptr = self.scalar(*vec, &inst.span)?;
                let (es, ea) = elem_ty.size_and_align_with(
                    self.ir.structs(),
                    self.ir.results(),
                    self.ir.enums(),
                );
                let tmp = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    es.max(1),
                    align_shift(ea),
                ));
                let tmp_ptr = self.builder.ins().stack_addr(self.ptr_ty, tmp, 0);
                let lv = self.values.get(val).copied().ok_or_else(|| {
                    backend_err(&inst.span, "undefined value in VecPush", "ไม่พบค่าใน VecPush")
                })?;
                self.emit_store_ty(tmp_ptr, lv, *elem_ty, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.vec_push, self.builder.func);
                let call = self.builder.ins().call(f, &[vptr, tmp_ptr]);
                let failed = self.builder.inst_results(call)[0];
                self.emit_check_or_continue(failed, "out of memory", "หน่วยความจำไม่พอ", &inst.span)?;
                LoweredVal::Void
            }
            IrInstKind::VecAppendText { vec, parts } => {
                let vptr = self.scalar(*vec, &inst.span)?;
                let (base, count) = self.lower_text_parts(parts, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.vec_append_text, self.builder.func);
                let call = self.builder.ins().call(f, &[vptr, base, count]);
                let failed = self.builder.inst_results(call)[0];
                self.emit_check_or_continue(failed, "out of memory", "หน่วยความจำไม่พอ", &inst.span)?;
                LoweredVal::Void
            }
            IrInstKind::VecGet {
                vec,
                index,
                result_id,
                ..
            } => {
                let vptr = self.scalar(*vec, &inst.span)?;
                let idx = self.scalar(*index, &inst.span)?;
                let idx64 = if self.ptr_ty == types::I64 {
                    idx
                } else {
                    self.builder.ins().uextend(types::I64, idx)
                };
                let res = self.ir.results()[result_id.0 as usize].clone();
                let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size,
                    align_shift(res.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                let pay_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(base, i64::from(res.payload_offset));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.vec_get, self.builder.func);
                let call = self.builder.ins().call(f, &[vptr, idx64, pay_ptr]);
                let tag = self.builder.inst_results(call)[0];
                self.builder.ins().store(MemFlags::new(), tag, base, 0);
                LoweredVal::Scalar(base)
            }
            IrInstKind::VecPop { vec, result_id, .. } => {
                let vptr = self.scalar(*vec, &inst.span)?;
                let res = self.ir.results()[result_id.0 as usize].clone();
                let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size,
                    align_shift(res.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                let pay_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(base, i64::from(res.payload_offset));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.vec_pop, self.builder.func);
                let call = self.builder.ins().call(f, &[vptr, pay_ptr]);
                let tag = self.builder.inst_results(call)[0];
                self.builder.ins().store(MemFlags::new(), tag, base, 0);
                LoweredVal::Scalar(base)
            }
            IrInstKind::VecLen { vec } => {
                let vptr = self.scalar(*vec, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.vec_len, self.builder.func);
                let call = self.builder.ins().call(f, &[vptr]);
                let v = self.builder.inst_results(call)[0];
                let out = if self.ptr_ty == types::I64 {
                    v
                } else {
                    self.builder.ins().ireduce(self.ptr_ty, v)
                };
                LoweredVal::Scalar(out)
            }
            IrInstKind::VecBytes { vec } => {
                let vptr = self.scalar(*vec, &inst.span)?;
                let made_bb = self.builder.create_block();
                let done_bb = self.builder.create_block();
                let data = self.builder.append_block_param(done_bb, self.ptr_ty);
                let len = self.builder.append_block_param(done_bb, self.ptr_ty);
                // `Vec` ที่ยังไม่ถูกสร้างเป็น null และนับเป็นว่าง
                let none = self.builder.ins().iconst(self.ptr_ty, 0);
                self.builder
                    .ins()
                    .brif(vptr, made_bb, &[], done_bb, &[none, none]);
                self.builder.switch_to_block(made_bb);
                // ตำแหน่ง `data` และ `len` ตรงกับ `Vec` ใน `rt/vexrt.zig`
                let d = self
                    .builder
                    .ins()
                    .load(self.ptr_ty, MemFlags::new(), vptr, 0);
                let l = self
                    .builder
                    .ins()
                    .load(self.ptr_ty, MemFlags::new(), vptr, 8);
                self.builder.ins().jump(done_bb, &[d, l]);
                self.builder.switch_to_block(done_bb);
                LoweredVal::Str(data, len)
            }
            IrInstKind::VecFree { vec } => {
                let vptr = self.scalar(*vec, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.vec_free, self.builder.func);
                let _ = self.builder.ins().call(f, &[vptr]);
                LoweredVal::Void
            }
            IrInstKind::MapNew {
                cap,
                key_is_str,
                key_size,
                val_size,
                val_align,
            } => {
                let c = self.scalar(*cap, &inst.span)?;
                let c64 = if self.ptr_ty == types::I64 {
                    c
                } else {
                    self.builder.ins().uextend(types::I64, c)
                };
                let kis = self.builder.ins().iconst(types::I8, i64::from(*key_is_str));
                let ks = self.builder.ins().iconst(types::I64, i64::from(*key_size));
                let vs = self.builder.ins().iconst(types::I64, i64::from(*val_size));
                let va = self.builder.ins().iconst(types::I64, i64::from(*val_align));
                let f = self
                    .module
                    .declare_func_in_func(self.rt.map_new, self.builder.func);
                let call = self.builder.ins().call(f, &[c64, kis, ks, vs, va]);
                let ptr = self.builder.inst_results(call)[0];
                let is_null = self.builder.ins().icmp_imm(IntCC::Equal, ptr, 0);
                self.emit_check_or_continue(
                    is_null,
                    "out of memory",
                    "หน่วยความจำไม่พอ",
                    &inst.span,
                )?;
                LoweredVal::Scalar(ptr)
            }
            IrInstKind::MapInsert {
                map,
                key,
                val,
                key_ty,
                val_ty,
            } => {
                let mptr = self.scalar(*map, &inst.span)?;
                let (vs, va) = val_ty.size_and_align_with(
                    self.ir.structs(),
                    self.ir.results(),
                    self.ir.enums(),
                );
                let vslot = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    vs.max(1),
                    align_shift(va),
                ));
                let vptr = self.builder.ins().stack_addr(self.ptr_ty, vslot, 0);
                let vlv = self.values.get(val).copied().ok_or_else(|| {
                    backend_err(
                        &inst.span,
                        "undefined val in MapInsert",
                        "ไม่พบ value ใน MapInsert",
                    )
                })?;
                self.emit_store_ty(vptr, vlv, *val_ty, &inst.span)?;

                let call = if key_ty.is_word8() {
                    let k = self.word8(*key, &inst.span)?;
                    let f = self
                        .module
                        .declare_func_in_func(self.rt.map_insert_word8, self.builder.func);
                    self.builder.ins().call(f, &[mptr, k, vptr])
                } else {
                    let kptr = self.map_key_slot(*key, *key_ty, &inst.span)?;
                    let f = self
                        .module
                        .declare_func_in_func(self.rt.map_insert, self.builder.func);
                    self.builder.ins().call(f, &[mptr, kptr, vptr])
                };
                let failed = self.builder.inst_results(call)[0];
                self.emit_check_or_continue(failed, "out of memory", "หน่วยความจำไม่พอ", &inst.span)?;
                LoweredVal::Void
            }
            IrInstKind::MapGet {
                map,
                key,
                result_id,
                key_ty,
                ..
            } => {
                let mptr = self.scalar(*map, &inst.span)?;
                let res = self.ir.results()[result_id.0 as usize].clone();
                let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    res.size,
                    align_shift(res.align),
                ));
                let base = self.builder.ins().stack_addr(self.ptr_ty, slot, 0);
                let pay_ptr = self
                    .builder
                    .ins()
                    .iadd_imm(base, i64::from(res.payload_offset));
                let call = if key_ty.is_word8() {
                    let k = self.word8(*key, &inst.span)?;
                    let f = self
                        .module
                        .declare_func_in_func(self.rt.map_get_word8, self.builder.func);
                    self.builder.ins().call(f, &[mptr, k, pay_ptr])
                } else {
                    let kptr = self.map_key_slot(*key, *key_ty, &inst.span)?;
                    let f = self
                        .module
                        .declare_func_in_func(self.rt.map_get, self.builder.func);
                    self.builder.ins().call(f, &[mptr, kptr, pay_ptr])
                };
                let tag = self.builder.inst_results(call)[0];
                self.builder.ins().store(MemFlags::new(), tag, base, 0);
                LoweredVal::Scalar(base)
            }
            IrInstKind::MapLen { map } => {
                let mptr = self.scalar(*map, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.map_len, self.builder.func);
                let call = self.builder.ins().call(f, &[mptr]);
                let v = self.builder.inst_results(call)[0];
                let out = if self.ptr_ty == types::I64 {
                    v
                } else {
                    self.builder.ins().ireduce(self.ptr_ty, v)
                };
                LoweredVal::Scalar(out)
            }
            IrInstKind::MapFree { map } => {
                let mptr = self.scalar(*map, &inst.span)?;
                let f = self
                    .module
                    .declare_func_in_func(self.rt.map_free, self.builder.func);
                let _ = self.builder.ins().call(f, &[mptr]);
                LoweredVal::Void
            }
        };

        if let Some(res_id) = inst.result {
            self.values.insert(res_id, lowered);
        }
        Ok(())
    }

    /// รวม `SliceIndex`/`StrByteAt` ที่ใช้ครั้งเดียวกับ `Cast` ขยายความกว้างที่ติดกันเป็น `uload`/`sload` เดียว
    fn try_lower_widening_load(
        &mut self,
        load_inst: &IrInst,
        cast_inst: &IrInst,
        use_counts: &BTreeMap<ValueId, usize>,
    ) -> Result<bool, Box<Diagnostic>> {
        let Some(load_res) = load_inst.result else {
            return Ok(false);
        };
        if use_counts.get(&load_res).copied().unwrap_or(0) != 1 {
            return Ok(false);
        }
        let Some(cast_res) = cast_inst.result else {
            return Ok(false);
        };
        let (slice, index, src_ty, msg_en, msg_th) = match &load_inst.kind {
            IrInstKind::SliceIndex {
                slice,
                index,
                elem_ty,
            } => (
                *slice,
                *index,
                *elem_ty,
                "slice index out of bounds",
                "ดัชนีของ slice เกินขอบเขต",
            ),
            IrInstKind::StrByteAt { val, index } => (
                *val,
                *index,
                IrType::U8,
                "string index out of bounds",
                "ดัชนีของสตริงเกินขอบเขต",
            ),
            _ => return Ok(false),
        };
        let IrInstKind::Cast {
            from,
            to,
            val,
            signed,
        } = &cast_inst.kind
        else {
            return Ok(false);
        };
        if *val != load_res || *from != src_ty || *signed != src_ty.is_signed_int() || !to.is_int()
        {
            return Ok(false);
        }
        let Some(src_cl) = scalar_cl_type(src_ty, self.ptr_ty) else {
            return Ok(false);
        };
        let Some(to_cl) = scalar_cl_type(*to, self.ptr_ty) else {
            return Ok(false);
        };
        if to_cl.bits() <= src_cl.bits() {
            return Ok(false);
        }
        // `uload32`/`sload32` ใน Cranelift คืน `I64` เท่านั้น
        if src_cl == types::I32 && to_cl != types::I64 {
            return Ok(false);
        }
        if !matches!(src_cl, types::I8 | types::I16 | types::I32) {
            return Ok(false);
        }

        let (ptr, len) = self.str_pair(slice, &load_inst.span)?;
        let idx = self.scalar(index, &load_inst.span)?;
        self.emit_index_check(idx, len, msg_en, msg_th, &load_inst.span)?;
        let (elem_size, _) =
            src_ty.size_and_align_with(self.ir.structs(), self.ir.results(), self.ir.enums());
        let elem_ptr = if elem_size == 1 {
            self.builder.ins().iadd(ptr, idx)
        } else {
            let elem_sz_val = self.builder.ins().iconst(self.ptr_ty, i64::from(elem_size));
            let off = self.builder.ins().imul(idx, elem_sz_val);
            self.builder.ins().iadd(ptr, off)
        };
        let flags = MemFlags::new().with_notrap();
        let loaded = match (src_cl, *signed) {
            (types::I8, false) => self.builder.ins().uload8(to_cl, flags, elem_ptr, 0),
            (types::I8, true) => self.builder.ins().sload8(to_cl, flags, elem_ptr, 0),
            (types::I16, false) => self.builder.ins().uload16(to_cl, flags, elem_ptr, 0),
            (types::I16, true) => self.builder.ins().sload16(to_cl, flags, elem_ptr, 0),
            (types::I32, false) => self.builder.ins().uload32(flags, elem_ptr, 0),
            (types::I32, true) => self.builder.ins().sload32(flags, elem_ptr, 0),
            _ => return Ok(false),
        };
        self.values.insert(cast_res, LoweredVal::Scalar(loaded));
        Ok(true)
    }

    /// lower การคำนวณ binary พร้อม checked overflow / division-by-zero trap ในโหมด dev
    fn lower_binop(
        &mut self,
        op: BinOpKind,
        ty: IrType,
        overflow: OverflowMode,
        lhs_id: ValueId,
        rhs_id: ValueId,
        span: &Span,
    ) -> Result<ClValue, Box<Diagnostic>> {
        let lhs = self.scalar(lhs_id, span)?;
        let rhs = self.scalar(rhs_id, span)?;
        let rhs_const = self.int_consts.get(&rhs_id).copied();
        if ty.is_float() {
            return match op {
                BinOpKind::Add => Ok(self.builder.ins().fadd(lhs, rhs)),
                BinOpKind::Sub => Ok(self.builder.ins().fsub(lhs, rhs)),
                BinOpKind::Mul => Ok(self.builder.ins().fmul(lhs, rhs)),
                BinOpKind::Div => Ok(self.builder.ins().fdiv(lhs, rhs)),
                other => Err(backend_err(
                    span,
                    format!("unsupported float binary operator `{other:?}`"),
                    format!("ไม่รองรับตัวดำเนินการทศนิยม `{other:?}`"),
                )),
            };
        }

        let Some(cl_ty) = scalar_cl_type(ty, self.ptr_ty) else {
            return Err(backend_err(
                span,
                format!("unsupported binary operand type `{ty:?}`"),
                format!("ไม่รองรับชนิดของตัวดำเนินการแบบทวิภาค: `{ty:?}`"),
            ));
        };
        let signed = ty.is_signed_int();
        let checked = overflow == OverflowMode::Checked && self.ir.profile() == BuildProfile::Dev;

        match op {
            BinOpKind::Add if checked => {
                let (val, ovf) = if signed {
                    self.builder.ins().sadd_overflow(lhs, rhs)
                } else {
                    self.builder.ins().uadd_overflow(lhs, rhs)
                };
                self.emit_check_or_continue(
                    ovf,
                    "integer addition overflow",
                    "เกิด integer overflow จากการบวก",
                    span,
                )?;
                Ok(val)
            }
            BinOpKind::Sub if checked => {
                let (val, ovf) = if signed {
                    self.builder.ins().ssub_overflow(lhs, rhs)
                } else {
                    self.builder.ins().usub_overflow(lhs, rhs)
                };
                self.emit_check_or_continue(
                    ovf,
                    "integer subtraction overflow",
                    "เกิด integer overflow จากการลบ",
                    span,
                )?;
                Ok(val)
            }
            BinOpKind::Mul if checked => {
                // ขยายความกว้างสำหรับ I8/I16/I32 เพื่อกันปัญหา legalization ของ smul_overflow/umul_overflow
                let (val, ovf) = if cl_ty.bits() < 64 {
                    let wide = match cl_ty.bits() {
                        8 => types::I16,
                        16 => types::I32,
                        _ => types::I64,
                    };
                    let wl = if signed {
                        self.builder.ins().sextend(wide, lhs)
                    } else {
                        self.builder.ins().uextend(wide, lhs)
                    };
                    let wr = if signed {
                        self.builder.ins().sextend(wide, rhs)
                    } else {
                        self.builder.ins().uextend(wide, rhs)
                    };
                    let prod = self.builder.ins().imul(wl, wr);
                    let trunc = self.builder.ins().ireduce(cl_ty, prod);
                    let roundtrip = if signed {
                        self.builder.ins().sextend(wide, trunc)
                    } else {
                        self.builder.ins().uextend(wide, trunc)
                    };
                    let ovf = self.builder.ins().icmp(IntCC::NotEqual, roundtrip, prod);
                    (trunc, ovf)
                } else if signed {
                    self.builder.ins().smul_overflow(lhs, rhs)
                } else {
                    self.builder.ins().umul_overflow(lhs, rhs)
                };
                self.emit_check_or_continue(
                    ovf,
                    "integer multiplication overflow",
                    "เกิด integer overflow จากการคูณ",
                    span,
                )?;
                Ok(val)
            }
            BinOpKind::Add => Ok(self.builder.ins().iadd(lhs, rhs)),
            BinOpKind::Sub => Ok(self.builder.ins().isub(lhs, rhs)),
            BinOpKind::Mul => Ok(self.builder.ins().imul(lhs, rhs)),
            BinOpKind::Div | BinOpKind::Rem => {
                let bits = cl_ty.bits();
                let mask = if bits >= 64 {
                    u64::MAX
                } else {
                    (1u64 << bits) - 1
                };
                let rhs_masked = rhs_const.map(|c| c & mask);
                if rhs_masked.is_none_or(|c| c == 0) {
                    let zero = self.builder.ins().iconst(cl_ty, 0);
                    let is_zero = self.builder.ins().icmp(IntCC::Equal, rhs, zero);
                    let (msg_en, msg_th) = if op == BinOpKind::Div {
                        ("division by zero", "หารด้วยศูนย์")
                    } else {
                        ("remainder by zero", "หารเอาเศษด้วยศูนย์")
                    };
                    self.emit_check_or_continue(is_zero, msg_en, msg_th, span)?;
                }

                if !signed
                    && let Some(k) = rhs_masked
                    && k > 0
                    && k.is_power_of_two()
                {
                    return Ok(match op {
                        BinOpKind::Div => self
                            .builder
                            .ins()
                            .ushr_imm(lhs, i64::from(k.trailing_zeros())),
                        _ => self.builder.ins().band_imm(lhs, (k - 1) as i64),
                    });
                }

                if !signed
                    && self.ir.profile() == BuildProfile::Release
                    && let Some(d) = rhs_masked
                    && (bits == 32 || bits == 64)
                    && d >= 3
                    && !d.is_power_of_two()
                    && let Some((magic, shift, needs_add)) = unsigned_div_magic(d, bits)
                {
                    let magic_val = self.builder.ins().iconst(cl_ty, magic as i64);
                    let t = self.builder.ins().umulhi(lhs, magic_val);
                    let combined = if needs_add {
                        let diff = self.builder.ins().isub(lhs, t);
                        let half = self.builder.ins().ushr_imm(diff, 1);
                        self.builder.ins().iadd(t, half)
                    } else {
                        t
                    };
                    let q = if shift == 0 {
                        combined
                    } else {
                        self.builder.ins().ushr_imm(combined, i64::from(shift))
                    };
                    return Ok(match op {
                        BinOpKind::Div => q,
                        _ => {
                            let prod = self.builder.ins().imul_imm(q, d as i64);
                            self.builder.ins().isub(lhs, prod)
                        }
                    });
                }

                if signed && rhs_masked.is_none_or(|c| c == mask) {
                    let min_bits: i64 = match bits {
                        8 => i64::from(i8::MIN),
                        16 => i64::from(i16::MIN),
                        32 => i64::from(i32::MIN),
                        _ => i64::MIN,
                    };
                    let min_val = self.builder.ins().iconst(cl_ty, min_bits);
                    let neg_one = self.builder.ins().iconst(cl_ty, -1);
                    let is_min = self.builder.ins().icmp(IntCC::Equal, lhs, min_val);
                    let is_neg_one = self.builder.ins().icmp(IntCC::Equal, rhs, neg_one);
                    let ovf = self.builder.ins().band(is_min, is_neg_one);
                    self.emit_check_or_continue(
                        ovf,
                        "signed division overflow",
                        "เกิด overflow จากการหารค่าต่ำสุดด้วย -1",
                        span,
                    )?;
                }

                Ok(match (op, signed) {
                    (BinOpKind::Div, true) => self.builder.ins().sdiv(lhs, rhs),
                    (BinOpKind::Div, false) => self.builder.ins().udiv(lhs, rhs),
                    (BinOpKind::Rem, true) => self.builder.ins().srem(lhs, rhs),
                    _ => self.builder.ins().urem(lhs, rhs),
                })
            }
            BinOpKind::BitAnd => Ok(self.builder.ins().band(lhs, rhs)),
            BinOpKind::BitOr => Ok(self.builder.ins().bor(lhs, rhs)),
            BinOpKind::BitXor => Ok(self.builder.ins().bxor(lhs, rhs)),
            BinOpKind::Shl => Ok(self.builder.ins().ishl(lhs, rhs)),
            BinOpKind::Shr => {
                if signed {
                    Ok(self.builder.ins().sshr(lhs, rhs))
                } else {
                    Ok(self.builder.ins().ushr(lhs, rhs))
                }
            }
        }
    }

    /// lower การเปรียบเทียบจำนวนเต็ม ทศนิยม bool pointer และ `str`
    fn lower_cmp(
        &mut self,
        op: CmpOp,
        ty: IrType,
        lhs: ValueId,
        rhs: ValueId,
        span: &Span,
    ) -> Result<ClValue, Box<Diagnostic>> {
        if ty == IrType::Str {
            let (lp, ll) = self.str_pair(lhs, span)?;
            let (rp, rl) = self.str_pair(rhs, span)?;
            let eq_ref = self
                .module
                .declare_func_in_func(self.rt.str_eq, self.builder.func);
            let call = self.builder.ins().call(eq_ref, &[lp, ll, rp, rl]);
            let eq = self.builder.inst_results(call)[0];
            return match op {
                CmpOp::Eq => Ok(eq),
                CmpOp::Ne => Ok(self.builder.ins().bxor_imm(eq, 1)),
                other => Err(backend_err(
                    span,
                    format!("unsupported string comparison `{other:?}`"),
                    format!("ไม่รองรับการเปรียบเทียบสตริง `{other:?}`"),
                )),
            };
        }

        let lv = self.scalar(lhs, span)?;
        let rv = self.scalar(rhs, span)?;
        if ty.is_float() {
            let cc = match op {
                CmpOp::Eq => FloatCC::Equal,
                CmpOp::Ne => FloatCC::NotEqual,
                CmpOp::Lt => FloatCC::LessThan,
                CmpOp::Le => FloatCC::LessThanOrEqual,
                CmpOp::Gt => FloatCC::GreaterThan,
                CmpOp::Ge => FloatCC::GreaterThanOrEqual,
            };
            Ok(self.builder.ins().fcmp(cc, lv, rv))
        } else {
            let signed = ty.is_signed_int();
            let cc = match (op, signed) {
                (CmpOp::Eq, _) => IntCC::Equal,
                (CmpOp::Ne, _) => IntCC::NotEqual,
                (CmpOp::Lt, true) => IntCC::SignedLessThan,
                (CmpOp::Lt, false) => IntCC::UnsignedLessThan,
                (CmpOp::Le, true) => IntCC::SignedLessThanOrEqual,
                (CmpOp::Le, false) => IntCC::UnsignedLessThanOrEqual,
                (CmpOp::Gt, true) => IntCC::SignedGreaterThan,
                (CmpOp::Gt, false) => IntCC::UnsignedGreaterThan,
                (CmpOp::Ge, true) => IntCC::SignedGreaterThanOrEqual,
                (CmpOp::Ge, false) => IntCC::UnsignedGreaterThanOrEqual,
            };
            Ok(self.builder.ins().icmp(cc, lv, rv))
        }
    }

    /// lower explicit cast ระหว่างชนิด scalar และ pointer
    fn lower_cast(
        &mut self,
        from: IrType,
        to: IrType,
        val: ClValue,
        signed: bool,
        span: &Span,
    ) -> Result<ClValue, Box<Diagnostic>> {
        let Some(from_cl) = scalar_cl_type(from, self.ptr_ty) else {
            return Err(backend_err(
                span,
                format!("unsupported cast source type `{from:?}`"),
                format!("ไม่รองรับชนิดต้นทางของการแปลง `{from:?}`"),
            ));
        };
        let Some(to_cl) = scalar_cl_type(to, self.ptr_ty) else {
            return Err(backend_err(
                span,
                format!("unsupported cast target type `{to:?}`"),
                format!("ไม่รองรับชนิดปลายทางของการแปลง `{to:?}`"),
            ));
        };

        if from_cl == to_cl && from.is_float() == to.is_float() {
            return Ok(val);
        }

        if from.is_float() && to.is_float() {
            return Ok(if to_cl.bits() > from_cl.bits() {
                self.builder.ins().fpromote(to_cl, val)
            } else {
                self.builder.ins().fdemote(to_cl, val)
            });
        }

        if !from.is_float() && to.is_float() {
            let src = if from_cl.bits() < 32 {
                if signed {
                    self.builder.ins().sextend(types::I32, val)
                } else {
                    self.builder.ins().uextend(types::I32, val)
                }
            } else {
                val
            };
            return Ok(if signed {
                self.builder.ins().fcvt_from_sint(to_cl, src)
            } else {
                self.builder.ins().fcvt_from_uint(to_cl, src)
            });
        }

        if from.is_float() && !to.is_float() {
            let wide_to = if to_cl.bits() < 32 { types::I32 } else { to_cl };
            let converted = if to.is_signed_int() {
                self.builder.ins().fcvt_to_sint_sat(wide_to, val)
            } else {
                self.builder.ins().fcvt_to_uint_sat(wide_to, val)
            };
            return Ok(if to_cl.bits() < 32 {
                self.builder.ins().ireduce(to_cl, converted)
            } else {
                converted
            });
        }

        // int/bool/ptr <-> int/bool/ptr
        if to_cl.bits() > from_cl.bits() {
            Ok(if signed {
                self.builder.ins().sextend(to_cl, val)
            } else {
                self.builder.ins().uextend(to_cl, val)
            })
        } else if to_cl.bits() < from_cl.bits() {
            Ok(self.builder.ins().ireduce(to_cl, val))
        } else {
            Ok(val)
        }
    }

    /// lower การเรียกฟังก์ชันภาษา Vex พร้อมเช็กสถานะ `__vex_panicked()` หลังกลับจาก callee
    fn lower_vex_call(
        &mut self,
        func_id: FuncId,
        args: &[ValueId],
        span: &Span,
    ) -> Result<LoweredVal, Box<Diagnostic>> {
        let Some(callee_ir) = self.ir.functions().get(func_id.0 as usize) else {
            return Err(backend_err(
                span,
                format!("invalid function id {}", func_id.0),
                format!("ไม่พบ function id {}", func_id.0),
            ));
        };
        let ret_ty = callee_ir.ret;
        let Some(&cl_id) = self.func_ids.get(&func_id) else {
            return Err(backend_err(
                span,
                format!("missing lowered function id {}", func_id.0),
                format!("ไม่พบ lowered function id {}", func_id.0),
            ));
        };

        let mut cl_args: Vec<ClValue> = Vec::with_capacity(args.len() + 1);
        let sret_addr = match ret_ty {
            IrType::Struct(sid) => {
                let st = self.struct_def(sid, span)?;
                let (size, align) = (st.size.max(1), st.align);
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    align_shift(align),
                ));
                let addr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                cl_args.push(addr);
                Some(addr)
            }
            IrType::Result(rid) => {
                let res = self.result_def(rid, span)?;
                let (size, align) = (res.size.max(1), res.align);
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    align_shift(align),
                ));
                let addr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                cl_args.push(addr);
                Some(addr)
            }
            IrType::Enum(eid) => {
                let en = self.enum_def(eid, span)?;
                let (size, align) = (en.size.max(1), en.align);
                let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    align_shift(align),
                ));
                let addr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
                cl_args.push(addr);
                Some(addr)
            }
            _ => None,
        };

        for &a in args {
            match self.val(a, span)? {
                LoweredVal::Void => {}
                LoweredVal::Scalar(v) => cl_args.push(v),
                LoweredVal::Str(p, l) => {
                    cl_args.push(p);
                    cl_args.push(l);
                }
            }
        }

        let callee_ref = self.module.declare_func_in_func(cl_id, self.builder.func);
        let call = self.builder.ins().call(callee_ref, &cl_args);
        let results: Vec<ClValue> = self.builder.inst_results(call).to_vec();

        // ใน JIT ตรวจ flag panic หลังเรียกฟังก์ชัน Vex เพื่อส่ง panic กลับอย่างปลอดภัยโดยไม่ unwind
        if self.is_jit {
            let panicked_ref = self
                .module
                .declare_func_in_func(self.rt.panicked, self.builder.func);
            let pcall = self.builder.ins().call(panicked_ref, &[]);
            let pflag = self.builder.inst_results(pcall)[0];
            let panic_ret_bb = self.builder.create_block();
            let cont_bb = self.builder.create_block();
            self.builder
                .ins()
                .brif(pflag, panic_ret_bb, &[], cont_bb, &[]);
            self.builder.switch_to_block(panic_ret_bb);
            self.emit_zero_return();
            self.builder.switch_to_block(cont_bb);
        }

        Ok(match (ret_ty, sret_addr) {
            (IrType::Void, _) => LoweredVal::Void,
            (IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_), Some(addr)) => {
                LoweredVal::Scalar(addr)
            }
            (IrType::Str | IrType::Slice, _) => LoweredVal::Str(results[0], results[1]),
            _ => LoweredVal::Scalar(results[0]),
        })
    }

    /// lower การเรียกฟังก์ชัน `extern "C"` พร้อมขยาย varargs ตาม C ABI
    fn lower_extern_call(
        &mut self,
        extern_id: ExternId,
        args: &[ValueId],
        span: &Span,
    ) -> Result<LoweredVal, Box<Diagnostic>> {
        let Some(ext) = self.ir.externs().get(extern_id.0 as usize) else {
            return Err(backend_err(
                span,
                format!("invalid extern id {}", extern_id.0),
                format!("ไม่พบ extern id {}", extern_id.0),
            ));
        };
        let is_variadic = ext.is_variadic;
        let ret_ty = ext.ret;
        let fixed_len = ext.params.len();
        let Some(&cl_id) = self.extern_ids.get(&extern_id) else {
            return Err(backend_err(
                span,
                format!("missing lowered extern id {}", extern_id.0),
                format!("ไม่พบ lowered extern id {}", extern_id.0),
            ));
        };

        let mut cl_args: Vec<ClValue> = Vec::with_capacity(args.len());
        for (idx, &a) in args.iter().enumerate() {
            let mut v = self.scalar(a, span)?;
            // ตามกฎ C varargs ส่วน variadic ต้องขยาย f32 เป็น f64 และจำนวนเต็มเล็กเป็น i32
            if is_variadic && idx >= fixed_len {
                match self.builder.func.dfg.value_type(v) {
                    types::F32 => v = self.builder.ins().fpromote(types::F64, v),
                    types::I8 | types::I16 if self.func.is_signed_value(a) => {
                        v = self.builder.ins().sextend(types::I32, v);
                    }
                    types::I8 | types::I16 => v = self.builder.ins().uextend(types::I32, v),
                    _ => {}
                }
            }
            cl_args.push(v);
        }

        let callee_ref = self.module.declare_func_in_func(cl_id, self.builder.func);
        let call = if is_variadic {
            let mut call_sig = self.module.make_signature();
            for &v in &cl_args {
                let t = self.builder.func.dfg.value_type(v);
                call_sig.params.push(AbiParam::new(t));
            }
            if ret_ty != IrType::Void
                && let Some(rt) = scalar_cl_type(ret_ty, self.ptr_ty)
            {
                call_sig.returns.push(AbiParam::new(rt));
            }
            let sig_ref = self.builder.import_signature(call_sig);
            let fn_ptr = self.builder.ins().func_addr(self.ptr_ty, callee_ref);
            self.builder.ins().call_indirect(sig_ref, fn_ptr, &cl_args)
        } else {
            self.builder.ins().call(callee_ref, &cl_args)
        };

        if ret_ty == IrType::Void {
            Ok(LoweredVal::Void)
        } else {
            let res = self.builder.inst_results(call)[0];
            Ok(LoweredVal::Scalar(res))
        }
    }

    /// lower built-in `dbg(expr)` โดยเรียก helper `__vex_dbg_*` ตามชนิดและคืนค่าเดิม
    fn lower_dbg_print(
        &mut self,
        label_id: vex_ir::StringId,
        ty_name_id: vex_ir::StringId,
        val_id: ValueId,
        val_ty: IrType,
        span: &Span,
    ) -> Result<LoweredVal, Box<Diagnostic>> {
        let label_bytes = self
            .ir
            .strings()
            .get(label_id.0 as usize)
            .map_or("", String::as_str)
            .as_bytes()
            .to_vec();
        let ty_bytes = self
            .ir
            .strings()
            .get(ty_name_id.0 as usize)
            .map_or("", String::as_str)
            .as_bytes()
            .to_vec();

        let (file_p, file_l) = self.rodata_ptr_and_len(span.file.as_bytes(), span)?;
        let (label_p, label_l) = self.rodata_ptr_and_len(&label_bytes, span)?;
        let (ty_p, ty_l) = self.rodata_ptr_and_len(&ty_bytes, span)?;
        let line = self.builder.ins().iconst(types::I32, i64::from(span.line));
        let col = self.builder.ins().iconst(types::I32, i64::from(span.col));

        let orig = self.val(val_id, span)?;
        let base_args = [file_p, file_l, line, col, label_p, label_l, ty_p, ty_l];

        match (val_ty, orig) {
            (IrType::Bool, LoweredVal::Scalar(v)) => {
                let mut args = base_args.to_vec();
                args.push(v);
                let f = self
                    .module
                    .declare_func_in_func(self.rt.dbg_bool, self.builder.func);
                self.builder.ins().call(f, &args);
            }
            (IrType::Str, LoweredVal::Str(p, l)) => {
                let l64 = if self.ptr_ty == types::I64 {
                    l
                } else {
                    self.builder.ins().uextend(types::I64, l)
                };
                let mut args = base_args.to_vec();
                args.push(p);
                args.push(l64);
                let f = self
                    .module
                    .declare_func_in_func(self.rt.dbg_str, self.builder.func);
                self.builder.ins().call(f, &args);
            }
            (IrType::Ptr, LoweredVal::Scalar(v)) => {
                let v64 = if self.ptr_ty == types::I64 {
                    v
                } else {
                    self.builder.ins().uextend(types::I64, v)
                };
                let mut args = base_args.to_vec();
                args.push(v64);
                let f = self
                    .module
                    .declare_func_in_func(self.rt.dbg_ptr, self.builder.func);
                self.builder.ins().call(f, &args);
            }
            (IrType::Struct(_) | IrType::Enum(_), _) => {
                let f = self
                    .module
                    .declare_func_in_func(self.rt.dbg_struct, self.builder.func);
                self.builder.ins().call(f, &base_args);
            }
            (t, LoweredVal::Scalar(v)) if t.is_float() => {
                let f64_val = if t == IrType::F32 {
                    self.builder.ins().fpromote(types::F64, v)
                } else {
                    v
                };
                let mut args = base_args.to_vec();
                args.push(f64_val);
                let f = self
                    .module
                    .declare_func_in_func(self.rt.dbg_f64, self.builder.func);
                self.builder.ins().call(f, &args);
            }
            (t, LoweredVal::Scalar(v)) if t.is_signed_int() => {
                let cl_ty = self.builder.func.dfg.value_type(v);
                let i64_val = if cl_ty.bits() < 64 {
                    self.builder.ins().sextend(types::I64, v)
                } else {
                    v
                };
                let mut args = base_args.to_vec();
                args.push(i64_val);
                let f = self
                    .module
                    .declare_func_in_func(self.rt.dbg_i64, self.builder.func);
                self.builder.ins().call(f, &args);
            }
            (t, LoweredVal::Scalar(v)) if t.is_int() => {
                let cl_ty = self.builder.func.dfg.value_type(v);
                let u64_val = if cl_ty.bits() < 64 {
                    self.builder.ins().uextend(types::I64, v)
                } else {
                    v
                };
                let mut args = base_args.to_vec();
                args.push(u64_val);
                let f = self
                    .module
                    .declare_func_in_func(self.rt.dbg_u64, self.builder.func);
                self.builder.ins().call(f, &args);
            }
            _ => {
                let f = self
                    .module
                    .declare_func_in_func(self.rt.dbg_struct, self.builder.func);
                self.builder.ins().call(f, &base_args);
            }
        }
        // คืนค่าเดิมโดยไม่ประเมินซ้ำ
        Ok(orig)
    }

    /// lower terminator (`Br`, `CondBr`, `Ret`, `Panic`) ของ basic block
    fn lower_terminator(&mut self, term: &IrTerminator) -> Result<(), Box<Diagnostic>> {
        match term {
            IrTerminator::Br { target, span } => {
                let bb = self.get_block(*target, span)?;
                self.builder.ins().jump(bb, &[]);
            }
            IrTerminator::CondBr {
                cond,
                then_bb,
                else_bb,
                span,
            } => {
                let c = self.scalar(*cond, span)?;
                let t = self.get_block(*then_bb, span)?;
                let e = self.get_block(*else_bb, span)?;
                self.builder.ins().brif(c, t, &[], e, &[]);
            }
            IrTerminator::Ret { value, span } => match (self.func.ret, value) {
                (IrType::Void, _) => {
                    self.builder.ins().return_(&[]);
                }
                (IrType::Struct(sid), Some(vid)) => {
                    let src = self.scalar(*vid, span)?;
                    let size = self.struct_def(sid, span)?.size;
                    if let Some(dst) = self.sret_ptr {
                        self.emit_copy_bytes(src, dst, size);
                    }
                    self.builder.ins().return_(&[]);
                }
                (IrType::Result(rid), Some(vid)) => {
                    let src = self.scalar(*vid, span)?;
                    let size = self.result_def(rid, span)?.size;
                    if let Some(dst) = self.sret_ptr {
                        self.emit_copy_bytes(src, dst, size);
                    }
                    self.builder.ins().return_(&[]);
                }
                (IrType::Enum(eid), Some(vid)) => {
                    let src = self.scalar(*vid, span)?;
                    let size = self.enum_def(eid, span)?.size;
                    if let Some(dst) = self.sret_ptr {
                        self.emit_copy_bytes(src, dst, size);
                    }
                    self.builder.ins().return_(&[]);
                }
                (IrType::Str | IrType::Slice, Some(vid)) => {
                    let (p, l) = self.str_pair(*vid, span)?;
                    self.builder.ins().return_(&[p, l]);
                }
                (_, Some(vid)) => {
                    let v = self.scalar(*vid, span)?;
                    self.builder.ins().return_(&[v]);
                }
                (_, None) => {
                    self.emit_zero_return();
                }
            },
            IrTerminator::Panic { code, msg, span } => {
                let code_s = self
                    .ir
                    .strings()
                    .get(code.0 as usize)
                    .map_or("E0910", String::as_str)
                    .to_string();
                let msg_s = self
                    .ir
                    .strings()
                    .get(msg.0 as usize)
                    .map_or("runtime panic", String::as_str)
                    .to_string();
                self.emit_panic_and_abort(&code_s, &msg_s, &msg_s, span)?;
            }
        }
        Ok(())
    }
}

/// นับจำนวนครั้งที่แต่ละ `ValueId` ถูกใช้เป็น operand ในฟังก์ชัน
fn count_value_uses(func: &IrFunction) -> BTreeMap<ValueId, usize> {
    let mut uses: BTreeMap<ValueId, usize> = BTreeMap::new();
    let mut bump = |val: ValueId| *uses.entry(val).or_default() += 1;
    for blk in &func.blocks {
        for inst in &blk.insts {
            inst.kind.for_each_operand(&mut bump);
        }
        match &blk.terminator {
            Some(IrTerminator::CondBr { cond, .. }) => bump(*cond),
            Some(IrTerminator::Ret { value, .. }) => value.iter().copied().for_each(&mut bump),
            Some(IrTerminator::Br { .. } | IrTerminator::Panic { .. }) | None => {}
        }
    }
    uses
}

/// คำนวณ `floor(2^k / d)` และ `2^k % d` สำหรับ `0 <= k <= 128` โดยไม่ล้น `u128`
fn pow2_div_mod(k: u32, d: u128) -> (u128, u128) {
    if k < 128 {
        let p = 1u128 << k;
        (p / d, p % d)
    } else {
        let q = u128::MAX / d;
        let r = u128::MAX % d;
        if r + 1 == d { (q + 1, 0) } else { (q, r + 1) }
    }
}

/// คำนวณตัวคูณ magic สำหรับ unsigned division ด้วยค่าคงที่ `d >= 3` ที่ไม่ใช่กำลังของ 2 (`bits` = 32 หรือ 64)
///
/// คืน `(magic, shift, needs_add)` โดยใช้สูตร Hacker's Delight (ไม่ล้น `u128` แม้ `bits == 64`)
fn unsigned_div_magic(d: u64, bits: u32) -> Option<(u64, u32, bool)> {
    if (bits != 32 && bits != 64) || d < 3 || d.is_power_of_two() {
        return None;
    }
    let d128 = u128::from(d);
    let two_w = 1u128 << bits;
    if d128 >= two_w {
        return None;
    }
    let l = if bits == 32 {
        32 - ((d as u32) - 1).leading_zeros()
    } else {
        64 - (d - 1).leading_zeros()
    };
    let s = l - 1;
    let nc = two_w - 1 - ((two_w - d128) % d128);

    // กรณี 1: `m = floor(2^(w+s) / d) + 1 < 2^w` และ error `e * nc < 2^(w+s)`
    let (q1, r1) = pow2_div_mod(bits + s, d128);
    let m1 = q1 + 1;
    let e1 = d128 - r1;
    let limit = if bits + s < 128 {
        1u128 << (bits + s)
    } else {
        u128::MAX
    };
    if m1 < two_w && e1.saturating_mul(nc) < limit {
        return Some((m1 as u64, s, false));
    }

    // กรณี 2: ใช้สูตร add-overflow `(t + ((n - t) >> 1)) >> (l - 1)` โดย `m_full = floor(2^(w+l) / d) + 1`
    let (q2, _r2) = pow2_div_mod(bits + l, d128);
    let m_full = q2 + 1;
    if m_full >= two_w && (m_full - two_w) < two_w {
        return Some(((m_full - two_w) as u64, s, true));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_magic(n: u64, magic: u64, shift: u32, needs_add: bool, bits: u32) -> u64 {
        let mask = if bits == 64 {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        };
        let n = n & mask;
        let t = ((u128::from(n) * u128::from(magic)) >> bits) as u64;
        let combined = if needs_add {
            t.wrapping_add(n.wrapping_sub(t) >> 1)
        } else {
            t
        };
        (if shift == 0 {
            combined
        } else {
            combined >> shift
        }) & mask
    }

    #[test]
    fn unsigned_div_magic_is_exact_across_edge_divisors_and_dividends() {
        for bits in [32u32, 64u32] {
            let max = if bits == 64 {
                u64::MAX
            } else {
                u64::from(u32::MAX)
            };
            let mut divisors: Vec<u64> = (3u64..=1000).filter(|d| !d.is_power_of_two()).collect();
            divisors.extend([10_000, 999_999_937, max - 1, max]);
            if bits == 64 {
                divisors.push((1u64 << 63) + 1);
            } else {
                divisors.push((1u64 << 31) + 1);
            }
            for d in divisors {
                let (magic, shift, needs_add) = unsigned_div_magic(d, bits)
                    .unwrap_or_else(|| panic!("no magic for {d}/{bits}"));
                let dividends = [
                    0,
                    1,
                    d - 1,
                    d,
                    d.saturating_add(1).min(max),
                    d.saturating_mul(2).saturating_sub(1).min(max),
                    d.saturating_mul(2).min(max),
                    max / 2,
                    max / 2 + 1,
                    max - 1,
                    max,
                ];
                for n in dividends {
                    let got = apply_magic(n, magic, shift, needs_add, bits);
                    assert_eq!(
                        got,
                        n / d,
                        "mismatch bits={bits} d={d} n={n} magic={magic} shift={shift} add={needs_add}"
                    );
                }
            }
        }
    }

    /// เฉพาะตัวแปรที่ไม่มีใครถือที่อยู่จึงอยู่ใน register ได้
    #[test]
    fn locals_whose_address_is_used_stay_in_memory() {
        let src = r#"package main
type P struct {
    x i64
}
func bump(inout n i64) {
    n += 1
}
func main() i32 {
    var count i64 = 0
    var name str = "a"
    var shared i64 = 0
    var point P = P { x: 1 }
    for count < 3 {
        count += 1
        name = "b"
        bump(inout shared)
        point.x += count
    }
    return i32(shared + point.x)
}
"#;
        let tokens = vex_lexer::tokenize("regs.vex", src).unwrap();
        let ast = vex_parser::parse("regs.vex", &tokens).unwrap();
        let typed = vex_sema::check(ast).unwrap();
        let ir = vex_ir::lower(typed).unwrap();
        let main = ir.functions().iter().find(|f| f.name == "main").unwrap();
        let kept: BTreeSet<SlotId> = register_slots(main).into_values().collect();
        let in_register = |name: &str| {
            let slot = main.slots.iter().find(|s| s.name == name).unwrap();
            kept.contains(&slot.id)
        };
        assert!(in_register("count"));
        assert!(in_register("name"));
        assert!(!in_register("shared"));
        assert!(!in_register("point"));
    }
}
