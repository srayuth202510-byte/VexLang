#![forbid(unsafe_code)]
//! ตัวแปลง `IrModule<Verified>` → ข้อความ LLVM IR แบบ opaque pointers (`ptr`, LLVM 15–23)
//!
//! ยึด ABI ของ runtime ภาษา Zig (`rt/vexrt.zig`, `D-039`) ตรงกับ `vex-backend-cranelift`

use crate::dwarf::{DwarfEmitter, attach_dbg_to_range};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use vex_backend_cranelift::proven_bounds_checks;
use vex_diag::{Diagnostic, Severity, Span};
use vex_ir::{
    BinOpKind, BlockId, CmpOp, EnumId, ExternId, FuncId, IrEnum, IrExternFn, IrFunction, IrInst,
    IrInstKind, IrModule, IrResult, IrStruct, IrTerminator, IrType, OverflowMode, ResultId, SlotId,
    StdOp, StructId, TextKind, ValueId, Verified, register_slots,
};
use vex_sema::{BuildProfile, FloatOp};

/// สร้าง diagnostic ข้อผิดพลาดของ LLVM backend (`E0401`)
fn backend_err(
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
fn find_main_func(ir: &IrModule<Verified>) -> Result<&IrFunction, Box<Diagnostic>> {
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

/// ตำแหน่งของ `len` และ `cap` ใน `Vec` ของ `vexrt.zig` (`data` อยู่ต้นก้อน) ซึ่งตรวจตำแหน่งตอนคอมไพล์
const VEC_LEN: u32 = 8;
const VEC_CAP: u32 = 16;

/// กลุ่มหน่วยความจำที่ไม่มีวันทับกัน เพื่อให้ LLVM เก็บหัวไว้ใน register ข้ามการเขียนสมาชิกได้
///
/// ใช้ `noalias` ที่พารามิเตอร์ `inout` แทนไม่ได้ เพราะ `b := a; f(inout a[0], b)` ถูกต้องตามภาษา
/// ส่วนข้อนี้จริงเสมอเพราะ cast pointer เปลี่ยนชนิดที่ชี้ไม่ได้ และหน่วยความจำของ `@arena`
/// กับ `Vec` ถูกใช้ซ้ำได้หลังเรียก runtime เท่านั้น
const ALIAS_METADATA: &str = "
!0 = distinct !{!0, !\"vex\"}
!1 = distinct !{!1, !0, !\"slice header\"}
!2 = distinct !{!2, !0, !\"Vec header\"}
!3 = !{!1}
!4 = !{!2}
!5 = !{!1, !2}
";
/// เลข metadata แรกที่ยังว่างหลัง [`ALIAS_METADATA`]
pub(crate) const FIRST_FREE_METADATA: u32 = 6;
/// อ่านหรือเขียน `ptr` กับ `len` ของ slice หรือ `str` ในหน่วยความจำ
const SLICE_HEADER: &str = ", !alias.scope !3";
/// อ่านหรือเขียน `data`, `len` กับ `cap` ของ `Vec`
const VEC_HEADER: &str = ", !alias.scope !4";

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

/// แปลง `IrType` แบบ scalar เป็นชื่อชนิด LLVM (คืน `None` สำหรับ aggregate/void)
const fn scalar_llvm_ty(ty: IrType) -> Option<&'static str> {
    match ty {
        IrType::I8 | IrType::U8 | IrType::Bool => Some("i8"),
        IrType::I16 | IrType::U16 => Some("i16"),
        IrType::I32 | IrType::U32 => Some("i32"),
        IrType::I64 | IrType::U64 | IrType::Isize | IrType::Usize => Some("i64"),
        IrType::F32 => Some("float"),
        IrType::F64 => Some("double"),
        IrType::Ptr => Some("ptr"),
        IrType::Void
        | IrType::Str
        | IrType::Slice
        | IrType::Result(_)
        | IrType::Struct(_)
        | IrType::Enum(_) => None,
    }
}

/// คืนจำนวนบิตของชนิดจำนวนเต็ม/bool/ptr (เป้าหมาย 64-bit)
const fn int_bits(ty: IrType) -> Option<u32> {
    match ty {
        IrType::I8 | IrType::U8 | IrType::Bool => Some(8),
        IrType::I16 | IrType::U16 => Some(16),
        IrType::I32 | IrType::U32 => Some(32),
        IrType::I64 | IrType::U64 | IrType::Isize | IrType::Usize | IrType::Ptr => Some(64),
        _ => None,
    }
}

/// ตรวจว่า `ty` ส่งคืนผ่าน hidden `sret` pointer หรือไม่
const fn uses_sret(ty: IrType) -> bool {
    matches!(ty, IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_))
}

/// จัดรูปแบบชื่อ symbol ของ LLVM IR (ใส่เครื่องหมายคำพูดเมื่อมีอักขระพิเศษ)
fn fmt_symbol(name: &str) -> String {
    let bare_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-'))
        && !name.as_bytes()[0].is_ascii_digit();
    if bare_ok {
        format!("@{name}")
    } else {
        let mut out = String::from("@\"");
        for &b in name.as_bytes() {
            if b.is_ascii_graphic() && b != b'"' && b != b'\\' {
                out.push(char::from(b));
            } else {
                let _ = write!(out, "\\{b:02X}");
            }
        }
        out.push('"');
        out
    }
}

/// เข้ารหัสไบต์เป็น literal `c"..."` ของ LLVM IR อย่างปลอดภัยกับ UTF-8/NUL
fn fmt_llvm_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 3);
    out.push_str("c\"");
    for &b in bytes {
        if (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\' {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "\\{b:02X}");
        }
    }
    out.push('"');
    out
}

/// ค่าที่ผ่านการแปลงเป็นชื่อรีจิสเตอร์/operand ของ LLVM IR แล้ว
#[derive(Debug, Clone)]
enum LlvmVal {
    Void,
    Scalar { ty: &'static str, name: String },
    Pair { ptr: String, len: String },
}

/// ช่องเก็บข้อมูลตัวแปรท้องถิ่นใน `%entry_allocas`
#[derive(Debug, Clone)]
enum SlotAlloca {
    Scalar { ty: &'static str, ptr: String },
    Pair { p_ptr: String, l_ptr: String },
    Raw { ptr: String },
}

/// แปลง `IrModule<Verified>` ทั้งโมดูลเป็นข้อความ LLVM IR พร้อมตัวเลือก DWARF และ target triple
pub(crate) fn emit_module_ir_with_options(
    ir: &IrModule<Verified>,
    debug_info: bool,
    target_triple: Option<&str>,
) -> Result<String, Box<Diagnostic>> {
    let main_fn = find_main_func(ir)?;
    let main_id = main_fn.id;
    let main_ret = main_fn.ret;
    let main_file = main_fn.span.file.clone();
    let main_line = main_fn.span.line;

    let dwarf = if debug_info {
        Some(DwarfEmitter::new(
            &ir.span().file,
            ir.profile() == BuildProfile::Release,
        ))
    } else {
        None
    };

    let mut emitter = ModuleEmitter {
        ir,
        rodata_cache: BTreeMap::new(),
        rodata_defs: String::new(),
        string_syms: Vec::with_capacity(ir.strings().len()),
        overflow_decls: BTreeSet::new(),
        funcs_ir: String::new(),
        dwarf,
    };

    for s in ir.strings() {
        let mut bytes = s.as_bytes().to_vec();
        let len = bytes.len() as u64;
        // เติม NUL ท้ายเสมอเพื่อให้ส่งตรงเข้า C ABI (`puts`/`printf`) ได้
        bytes.push(0);
        let sym = emitter.intern_rodata(&bytes);
        emitter.string_syms.push((sym, len));
    }

    for func in ir.functions() {
        let mut fn_emit = FnEmitter {
            mod_emit: &mut emitter,
            func,
            entry_allocas: String::new(),
            body: String::new(),
            next_tmp: 0,
            next_lbl: 0,
            current_block: String::new(),
            block_terminated: false,
            slots: BTreeMap::new(),
            reg_slots: BTreeMap::new(),
            values: BTreeMap::new(),
            int_consts: BTreeMap::new(),
            sret_ptr: None,
            in_bounds: false,
        };
        fn_emit.emit_function()?;
    }

    let entry_dbg = emitter
        .dwarf
        .as_mut()
        .map(|d| d.entry_wrapper_dbg(&main_file, main_line, ir));
    let entry_ir = emit_entry_wrapper(ir, main_id, main_ret, entry_dbg)?;

    let mut out = String::new();
    let _ = writeln!(out, "; ModuleID = '{}'", ir.package().replace('\'', "_"));
    let _ = writeln!(
        out,
        "source_filename = \"{}\"",
        ir.package().replace('"', "_")
    );
    if let Some(triple) = target_triple {
        let _ = writeln!(out, "target triple = \"{triple}\"");
    }
    let _ = writeln!(out);

    out.push_str(&emitter.rodata_defs);
    if !emitter.rodata_defs.is_empty() {
        out.push('\n');
    }

    emit_runtime_decls(&mut out);
    emit_intrinsic_decls(&mut out, &emitter.overflow_decls, debug_info);
    emit_extern_decls(&mut out, ir.externs())?;

    out.push('\n');
    out.push_str(&emitter.funcs_ir);
    out.push_str(&entry_ir);
    // ห้ามใส่ `nofree`/`nosync`: panic ใน task คืนหน่วยความจำและปลุก thread อื่นก่อนจบ (`BUG-065`)
    out.push_str("\nattributes #0 = { cold noreturn }\n");
    out.push_str(ALIAS_METADATA);
    if let Some(dwarf) = emitter.dwarf {
        out.push('\n');
        out.push_str(&dwarf.finish());
    }

    Ok(out)
}

/// ประกาศฟังก์ชัน runtime ภาษา Zig (`D-039`) ทั้งหมดพร้อม `zeroext` สำหรับ `u8`/`bool`
fn emit_runtime_decls(out: &mut String) {
    out.push_str(
        "declare void @__vex_panic(ptr, i64, ptr, i64, ptr, i64, ptr, i64, i32, i32, i64, i64) #0\n\
declare void @__vex_err_trace_clear()\n\
declare void @__vex_err_trace_push(ptr, i64, i32, i32, i8 zeroext)\n\
declare void @__vex_err_trace_report()\n\
declare zeroext i8 @__vex_str_eq(ptr, i64, ptr, i64)\n\
declare void @__vex_dbg_i64(ptr, i64, i32, i32, ptr, i64, ptr, i64, i64)\n\
declare void @__vex_dbg_u64(ptr, i64, i32, i32, ptr, i64, ptr, i64, i64)\n\
declare void @__vex_dbg_f64(ptr, i64, i32, i32, ptr, i64, ptr, i64, double)\n\
declare void @__vex_dbg_bool(ptr, i64, i32, i32, ptr, i64, ptr, i64, i8 zeroext)\n\
declare void @__vex_dbg_str(ptr, i64, i32, i32, ptr, i64, ptr, i64, ptr, i64)\n\
declare void @__vex_dbg_ptr(ptr, i64, i32, i32, ptr, i64, ptr, i64, i64)\n\
declare void @__vex_dbg_struct(ptr, i64, i32, i32, ptr, i64, ptr, i64)\n\
declare ptr @__vex_arena_enter(i32, i64, i8 zeroext, ptr, i64, i32, i32)\n\
declare ptr @__vex_arena_alloc(ptr, i64, i64, i64, ptr, i64, i32, i32)\n\
declare ptr @__vex_arena_copy_str(ptr, ptr, i64, ptr, i64, i32, i32)\n\
declare ptr @__vex_arena_concat(ptr, ptr, i64, ptr, ptr, i64, i32, i32)\n\
declare void @__vex_arena_exit(ptr, i32, i8 zeroext, ptr, i64, i32, i32)\n\
declare ptr @__vex_slotmap_new(i64, i64, i64, i8 zeroext)\n\
declare i64 @__vex_slotmap_insert(ptr, ptr, ptr, i64, i32, i32)\n\
declare zeroext i8 @__vex_slotmap_remove(ptr, i64, ptr, i64, i32, i32)\n\
declare zeroext i8 @__vex_slotmap_get(ptr, i64, ptr, i8 zeroext, ptr, i64, i32, i32, i64, i64)\n\
declare double @llvm.sqrt.f64(double)\n\
declare double @llvm.floor.f64(double)\n\
declare double @llvm.ceil.f64(double)\n\
declare double @llvm.trunc.f64(double)\n\
declare i64 @__vex_slotmap_len(ptr)\n\
declare void @__vex_slotmap_free(ptr)\n\
declare void @__vex_test_fail(ptr, i64, ptr, i64, i32, i32)\n\
declare void @__vex_trace_event(i8 zeroext, ptr, i64, i32, ptr, i64, i32, i32)\n\
declare i64 @__vex_text_byte_len(ptr, i64)\n\
declare i64 @__vex_text_cp_count(ptr, i64)\n\
declare i64 @__vex_text_grapheme_count(ptr, i64)\n\
declare i64 @__vex_text_grapheme_next(ptr, i64, i64)\n\
declare void @__vex_text_nfc(ptr, i64, ptr, ptr)\n\
declare zeroext i8 @__vex_text_is_valid_utf8(ptr, i64)\n\
declare zeroext i8 @__vex_text_from_utf8(ptr, ptr, i64, i64, i64, ptr, i64, i32, i32, ptr, ptr)\n\
declare void @__vex_io_print_scalar(i64, i8 zeroext, i8 zeroext)\n\
declare void @__vex_io_print(ptr, i64)\n\
declare void @__vex_io_println(ptr, i64)\n\
declare void @__vex_io_eprint(ptr, i64)\n\
declare zeroext i8 @__vex_io_read_line(ptr, ptr)\n\
declare zeroext i8 @__vex_os_args(ptr, ptr)\n\
declare zeroext i8 @__vex_os_getenv(ptr, i64, ptr, ptr)\n\
declare void @__vex_os_exit(i32)\n\
declare i64 @__vex_clock_now_ms()\n\
declare i32 @__vex_net_tcp_connect(ptr, i64, ptr, ptr)\n\
declare zeroext i8 @__vex_fs_exists(ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_is_dir(ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_create_dir(ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_remove_file(ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_remove_dir(ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_rename(ptr, i64, ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_read_file(ptr, i64, ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_read_to_vec(ptr, i64, ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_write_file(ptr, i64, ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_append_file(ptr, i64, ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fs_read_dir(ptr, ptr, i64, ptr, ptr, i64, i32, i32, ptr)\n\
declare zeroext i8 @__vex_process_run(i8 zeroext, ptr, i64, ptr, i64, ptr)\n\
declare zeroext i8 @__vex_process_capture(i8 zeroext, ptr, i64, ptr, i64, ptr, ptr, i64, ptr)\n\
declare zeroext i8 @__vex_fmt_append(ptr, i8 zeroext, i64, i64)\n\
declare ptr @__vex_fmt_arena(ptr, i8 zeroext, i64, i64, ptr, ptr, i64, i32, i32)\n\
declare ptr @__vex_vec_new(i64, i64, i64)\n\
declare zeroext i8 @__vex_vec_grow(ptr)\n\
declare zeroext i8 @__vex_vec_append_text(ptr, ptr, i64)\n\
declare zeroext i8 @__vex_vec_get(ptr, i64, ptr)\n\
declare zeroext i8 @__vex_vec_pop(ptr, ptr)\n\
declare i64 @__vex_vec_len(ptr)\n\
declare void @__vex_vec_free(ptr)\n\
declare ptr @__vex_map_new(i64, i8 zeroext, i64, i64, i64)\n\
declare zeroext i8 @__vex_map_insert(ptr, ptr, ptr)\n\
declare zeroext i8 @__vex_map_insert_word8(ptr, i64, ptr)\n\
declare zeroext i8 @__vex_map_get(ptr, ptr, ptr)\n\
declare zeroext i8 @__vex_map_get_word8(ptr, i64, ptr)\n\
declare i64 @__vex_map_len(ptr)\n\
declare void @__vex_map_free(ptr)\n\
declare ptr @__vex_scope_enter()\n\
declare void @__vex_scope_exit(ptr, i8 zeroext)\n\
declare ptr @__vex_task_spawn(ptr, ptr, ptr, ptr, i64, i64, i64)\n\
declare void @__vex_task_join(ptr, ptr, i64)\n\
declare void @__vex_live_detach(ptr, i8 zeroext)\n\
declare void @__vex_live_attach(ptr, i8 zeroext)\n\
declare zeroext i8 @__vex_scope_is_cancelled(ptr)\n\
declare void @__vex_scope_cancel(ptr)\n\
declare ptr @__vex_chan_new(i64, i64, i64, ptr)\n\
declare zeroext i8 @__vex_chan_send(ptr, ptr, ptr)\n\
declare zeroext i8 @__vex_chan_recv(ptr, ptr)\n\
declare void @__vex_chan_close(ptr)\n\
declare void @__vex_chan_free(ptr)\n\n",
    );
}

/// ประกาศ LLVM intrinsics ที่ใช้งานจริง
fn emit_intrinsic_decls(
    out: &mut String,
    overflow_decls: &BTreeSet<(&'static str, &'static str)>,
    debug_info: bool,
) {
    out.push_str(
        "declare void @llvm.memcpy.p0.p0.i64(ptr writeonly, ptr readonly, i64, i1 immarg)\n\
declare void @llvm.trap()\n\
declare void @llvm.assume(i1)\n\
declare i32 @llvm.fptosi.sat.i32.f32(float)\n\
declare i32 @llvm.fptosi.sat.i32.f64(double)\n\
declare i64 @llvm.fptosi.sat.i64.f32(float)\n\
declare i64 @llvm.fptosi.sat.i64.f64(double)\n\
declare i32 @llvm.fptoui.sat.i32.f32(float)\n\
declare i32 @llvm.fptoui.sat.i32.f64(double)\n\
declare i64 @llvm.fptoui.sat.i64.f32(float)\n\
declare i64 @llvm.fptoui.sat.i64.f64(double)\n",
    );
    if debug_info {
        out.push_str("declare void @llvm.dbg.declare(metadata, metadata, metadata)\n");
    }
    for &(op, ty) in overflow_decls {
        let _ = writeln!(
            out,
            "declare {{ {ty}, i1 }} @llvm.{op}.with.overflow.{ty}({ty}, {ty})"
        );
    }
    out.push('\n');
}

/// ประกาศฟังก์ชัน `extern "C"` ทั้งหมดในโมดูล
fn emit_extern_decls(out: &mut String, externs: &[IrExternFn]) -> Result<(), Box<Diagnostic>> {
    for ext in externs {
        let ret_ty = if ext.ret == IrType::Void {
            "void"
        } else {
            scalar_llvm_ty(ext.ret).ok_or_else(|| {
                backend_err(
                    &ext.span,
                    format!(
                        "extern \"C\" function `{}` uses unsupported aggregate return type `{:?}`",
                        ext.name, ext.ret
                    ),
                    format!(
                        "ฟังก์ชัน extern \"C\" `{}` ใช้ชนิดคืนค่าแบบ aggregate ที่ยังไม่รองรับ: `{:?}`",
                        ext.name, ext.ret
                    ),
                )
            })?
        };
        let mut params: Vec<&'static str> = Vec::with_capacity(ext.params.len() + 1);
        for &p in &ext.params {
            let Some(ty) = scalar_llvm_ty(p) else {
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
            params.push(ty);
        }
        if ext.is_variadic {
            params.push("...");
        }
        let _ = writeln!(
            out,
            "declare {ret_ty} {}({})",
            fmt_symbol(&ext.name),
            params.join(", ")
        );
    }
    Ok(())
}

/// สร้างฟังก์ชัน entry `@__vex_entry() -> i32` สำหรับเรียกจาก C shim
fn emit_entry_wrapper(
    ir: &IrModule<Verified>,
    main_id: FuncId,
    main_ret: IrType,
    dbg: Option<(u32, u32)>,
) -> Result<String, Box<Diagnostic>> {
    let mut out = String::new();
    let sp_attr = dbg
        .map(|(sp, _)| format!(" !dbg !{sp}"))
        .unwrap_or_default();
    let _ = writeln!(out, "define dso_local i32 @__vex_entry(){sp_attr} {{");
    let _ = writeln!(out, "entry:");
    let body_start = out.len();
    match main_ret {
        IrType::I32 => {
            let _ = writeln!(out, "  %code = call i32 @__vex_fn_{}()", main_id.0);
            let _ = writeln!(out, "  ret i32 %code");
        }
        IrType::Void => {
            let _ = writeln!(out, "  call void @__vex_fn_{}()", main_id.0);
            let _ = writeln!(out, "  ret i32 0");
        }
        IrType::Result(rid) => {
            let Some(res) = ir.results().get(rid.0 as usize) else {
                return Err(backend_err(
                    ir.span(),
                    format!("invalid main result id {}", rid.0),
                    format!("ไม่พบ result id {} ของ `main`", rid.0),
                ));
            };
            let size = res.size.max(1);
            let align = res.align.max(1);
            let _ = writeln!(out, "  %sret = alloca [{size} x i8], align {align}");
            let _ = writeln!(out, "  call void @__vex_fn_{}(ptr %sret)", main_id.0);
            let _ = writeln!(out, "  %tag = load i8, ptr %sret, align 1");
            let _ = writeln!(out, "  %is_err = icmp ne i8 %tag, 0");
            let _ = writeln!(out, "  br i1 %is_err, label %err, label %ok");
            let _ = writeln!(out, "ok:");
            if res.ok == IrType::I32 {
                let _ = writeln!(
                    out,
                    "  %pay = getelementptr inbounds i8, ptr %sret, i64 {}",
                    res.payload_offset
                );
                let _ = writeln!(out, "  %code = load i32, ptr %pay, align 4");
                let _ = writeln!(out, "  ret i32 %code");
            } else {
                let _ = writeln!(out, "  ret i32 0");
            }
            let _ = writeln!(out, "err:");
            let _ = writeln!(out, "  call void @__vex_err_trace_report()");
            let _ = writeln!(out, "  ret i32 1");
        }
        other => {
            return Err(backend_err(
                ir.span(),
                format!("unsupported `main` return type: `{other:?}`"),
                format!("ไม่รองรับชนิดคืนค่าของ `main`: `{other:?}`"),
            ));
        }
    }
    if let Some((_, loc_id)) = dbg {
        attach_dbg_to_range(&mut out, body_start, loc_id);
    }
    let _ = writeln!(out, "}}");
    Ok(out)
}

/// สถานะระดับโมดูลสำหรับ intern rodata และสะสม IR ของฟังก์ชัน
struct ModuleEmitter<'a> {
    ir: &'a IrModule<Verified>,
    rodata_cache: BTreeMap<Vec<u8>, String>,
    rodata_defs: String,
    string_syms: Vec<(String, u64)>,
    overflow_decls: BTreeSet<(&'static str, &'static str)>,
    funcs_ir: String,
    dwarf: Option<DwarfEmitter>,
}

impl ModuleEmitter<'_> {
    /// intern byte slice ลง rodata แบบไม่ซ้ำ แล้วคืนชื่อ global `@__vex_rodata_N`
    fn intern_rodata(&mut self, bytes: &[u8]) -> String {
        if let Some(sym) = self.rodata_cache.get(bytes) {
            return sym.clone();
        }
        let sym = format!("@__vex_rodata_{}", self.rodata_cache.len());
        let _ = writeln!(
            self.rodata_defs,
            "{sym} = private unnamed_addr constant [{} x i8] {}, align 1",
            bytes.len(),
            fmt_llvm_bytes(bytes)
        );
        self.rodata_cache.insert(bytes.to_vec(), sym.clone());
        sym
    }
}

/// ดึง `Span` จาก `IrTerminator` สำหรับ DWARF line location
const fn terminator_span(term: &IrTerminator) -> &Span {
    match term {
        IrTerminator::Br { span, .. }
        | IrTerminator::CondBr { span, .. }
        | IrTerminator::Ret { span, .. }
        | IrTerminator::Panic { span, .. } => span,
    }
}

/// จัดลำดับ basic blocks ที่เข้าถึงได้จาก `BlockId(0)` แบบ Reverse Post-Order (RPO)
fn reachable_rpo(func: &IrFunction) -> Vec<usize> {
    let mut id_to_idx: BTreeMap<BlockId, usize> = BTreeMap::new();
    for (idx, blk) in func.blocks.iter().enumerate() {
        id_to_idx.insert(blk.id, idx);
    }
    let Some(&start) = id_to_idx.get(&BlockId(0)) else {
        return Vec::new();
    };
    let mut visited = vec![false; func.blocks.len()];
    let mut postorder = Vec::with_capacity(func.blocks.len());
    let mut stack: Vec<(usize, bool)> = vec![(start, false)];
    while let Some((idx, expanded)) = stack.pop() {
        if expanded {
            postorder.push(idx);
            continue;
        }
        if visited[idx] {
            continue;
        }
        visited[idx] = true;
        stack.push((idx, true));
        if let Some(term) = &func.blocks[idx].terminator {
            match term {
                IrTerminator::Br { target, .. } => {
                    if let Some(&ni) = id_to_idx.get(target) {
                        stack.push((ni, false));
                    }
                }
                IrTerminator::CondBr {
                    then_bb, else_bb, ..
                } => {
                    if let Some(&ei) = id_to_idx.get(else_bb) {
                        stack.push((ei, false));
                    }
                    if let Some(&ti) = id_to_idx.get(then_bb) {
                        stack.push((ti, false));
                    }
                }
                IrTerminator::Ret { .. } | IrTerminator::Panic { .. } => {}
            }
        }
    }
    postorder.reverse();
    postorder
}

/// คืนสตริงชนิดคืนค่า LLVM ของฟังก์ชัน Vex
const fn vex_ret_llvm_ty(ret: IrType) -> &'static str {
    match ret {
        IrType::Void | IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_) => "void",
        IrType::Str | IrType::Slice => "{ ptr, i64 }",
        other => match scalar_llvm_ty(other) {
            Some(ty) => ty,
            None => "void",
        },
    }
}

/// ตัวสร้าง LLVM IR ของฟังก์ชันหนึ่งตัว
struct FnEmitter<'a, 'b> {
    mod_emit: &'a mut ModuleEmitter<'b>,
    func: &'a IrFunction,
    entry_allocas: String,
    body: String,
    next_tmp: u32,
    next_lbl: u32,
    current_block: String,
    block_terminated: bool,
    slots: BTreeMap<SlotId, SlotAlloca>,
    reg_slots: BTreeMap<ValueId, SlotId>,
    values: BTreeMap<ValueId, LlvmVal>,
    int_consts: BTreeMap<ValueId, u64>,
    sret_ptr: Option<String>,
    in_bounds: bool,
}

impl FnEmitter<'_, '_> {
    fn fresh(&mut self) -> String {
        let id = self.next_tmp;
        self.next_tmp += 1;
        format!("%t{id}")
    }

    fn fresh_label(&mut self, prefix: &str) -> String {
        let id = self.next_lbl;
        self.next_lbl += 1;
        format!("{prefix}_{id}")
    }

    fn start_block(&mut self, label: &str) {
        let _ = writeln!(self.body, "{label}:");
        self.current_block = label.to_string();
        self.block_terminated = false;
    }

    fn alloc_raw(&mut self, size: u32, align: u32) -> String {
        let ptr = self.fresh();
        let sz = size.max(1);
        let al = align.max(1);
        let _ = writeln!(
            self.entry_allocas,
            "  {ptr} = alloca [{sz} x i8], align {al}"
        );
        ptr
    }

    fn alloc_scalar(&mut self, ty: &'static str, align: u32) -> String {
        let ptr = self.fresh();
        let al = align.max(1);
        let _ = writeln!(self.entry_allocas, "  {ptr} = alloca {ty}, align {al}");
        ptr
    }

    fn struct_def(&self, id: StructId, span: &Span) -> Result<&IrStruct, Box<Diagnostic>> {
        self.mod_emit
            .ir
            .structs()
            .get(id.0 as usize)
            .ok_or_else(|| {
                backend_err(
                    span,
                    format!("invalid struct id {}", id.0),
                    format!("ไม่พบ struct id {}", id.0),
                )
            })
    }

    fn result_def(&self, id: ResultId, span: &Span) -> Result<&IrResult, Box<Diagnostic>> {
        self.mod_emit
            .ir
            .results()
            .get(id.0 as usize)
            .ok_or_else(|| {
                backend_err(
                    span,
                    format!("invalid result id {}", id.0),
                    format!("ไม่พบ result id {}", id.0),
                )
            })
    }

    fn enum_def(&self, id: EnumId, span: &Span) -> Result<&IrEnum, Box<Diagnostic>> {
        self.mod_emit.ir.enums().get(id.0 as usize).ok_or_else(|| {
            backend_err(
                span,
                format!("invalid enum id {}", id.0),
                format!("ไม่พบ enum id {}", id.0),
            )
        })
    }

    fn val(&self, id: ValueId, span: &Span) -> Result<LlvmVal, Box<Diagnostic>> {
        self.values.get(&id).cloned().ok_or_else(|| {
            backend_err(
                span,
                format!("undefined IR value v{}", id.0),
                format!("ไม่พบค่า IR v{}", id.0),
            )
        })
    }

    fn scalar(&self, id: ValueId, span: &Span) -> Result<(&'static str, String), Box<Diagnostic>> {
        match self.val(id, span)? {
            LlvmVal::Scalar { ty, name } => Ok((ty, name)),
            other => Err(backend_err(
                span,
                format!("expected scalar value for v{}, found {other:?}", id.0),
                format!("คาดว่า v{} เป็นค่า scalar แต่พบ {other:?}", id.0),
            )),
        }
    }

    /// ค่าที่ `is_word8` เป็นจริง ในรูป `i64` ตามบิตเดิม
    fn word8(&mut self, id: ValueId, span: &Span) -> Result<String, Box<Diagnostic>> {
        let (ty, name) = self.scalar(id, span)?;
        let op = match ty {
            "double" => "bitcast",
            "ptr" => "ptrtoint",
            _ => return Ok(name),
        };
        let out = self.fresh();
        let _ = writeln!(self.body, "  {out} = {op} {ty} {name} to i64");
        Ok(out)
    }

    /// เก็บ key ของ `Map` ลงสแตกแล้วคืนที่อยู่
    fn map_key_slot(
        &mut self,
        key: ValueId,
        key_ty: IrType,
        span: &Span,
    ) -> Result<String, Box<Diagnostic>> {
        let (size, align) = key_ty.size_and_align_with(
            self.mod_emit.ir.structs(),
            self.mod_emit.ir.results(),
            self.mod_emit.ir.enums(),
        );
        let ptr = self.alloc_raw(size, align);
        let value = self.val(key, span)?;
        self.emit_store_ty(&ptr, &value, key_ty, span)?;
        Ok(ptr)
    }

    fn pair(&self, id: ValueId, span: &Span) -> Result<(String, String), Box<Diagnostic>> {
        match self.val(id, span)? {
            LlvmVal::Pair { ptr, len } => Ok((ptr, len)),
            other => Err(backend_err(
                span,
                format!("expected str/slice value for v{}, found {other:?}", id.0),
                format!("คาดว่า v{} เป็นค่า str/slice แต่พบ {other:?}", id.0),
            )),
        }
    }

    /// เรียกฟังก์ชัน `std/fs` ซึ่งรับ `str`/slice ทุกตัวเป็นคู่ pointer กับความยาว แล้วเขียน payload ของ `Result` เอง (`D-056`)
    fn lower_fs_call(
        &mut self,
        func: &str,
        args: &[ValueId],
        result_id: Option<ResultId>,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let rid = result_id
            .ok_or_else(|| backend_err(span, "missing ResultId for std/fs", "ขาด ResultId"))?;
        let res = self.result_def(rid, span)?.clone();
        let mut call_args = String::new();
        for arg in args {
            let (ptr, len) = self.pair(*arg, span)?;
            let _ = write!(call_args, "ptr {ptr}, i64 {len}, ");
        }
        let base = self.alloc_raw(res.size, res.align);
        let payload = self.gep_offset(&base, res.payload_offset);
        let tag = self.fresh();
        let _ = writeln!(
            self.body,
            "  {tag} = call zeroext i8 @{func}({call_args}ptr {payload})"
        );
        let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
        Ok(LlvmVal::Scalar {
            ty: "ptr",
            name: base,
        })
    }

    fn gep_offset(&mut self, base: &str, offset: u32) -> String {
        if offset == 0 {
            base.to_string()
        } else {
            let p = self.fresh();
            let _ = writeln!(
                self.body,
                "  {p} = getelementptr inbounds i8, ptr {base}, i64 {offset}"
            );
            p
        }
    }

    fn emit_memcpy(&mut self, dst: &str, src: &str, size: u32) {
        if size > 0 {
            let _ = writeln!(
                self.body,
                "  call void @llvm.memcpy.p0.p0.i64(ptr {dst}, ptr {src}, i64 {size}, i1 false)"
            );
        }
    }

    fn emit_load_ty(
        &mut self,
        ptr: &str,
        ty: IrType,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        match ty {
            IrType::Void => Ok(LlvmVal::Void),
            IrType::Str | IrType::Slice => {
                let p = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {p} = load ptr, ptr {ptr}, align 8{SLICE_HEADER}"
                );
                let lp = self.gep_offset(ptr, 8);
                let l = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {l} = load i64, ptr {lp}, align 8{SLICE_HEADER}"
                );
                Ok(LlvmVal::Pair { ptr: p, len: l })
            }
            IrType::Result(rid) => {
                let res = self.result_def(rid, span)?;
                let (sz, al) = (res.size, res.align);
                let dst = self.alloc_raw(sz, al);
                self.emit_memcpy(&dst, ptr, sz);
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: dst,
                })
            }
            IrType::Struct(sid) => {
                let st = self.struct_def(sid, span)?;
                let (sz, al) = (st.size, st.align);
                let dst = self.alloc_raw(sz, al);
                self.emit_memcpy(&dst, ptr, sz);
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: dst,
                })
            }
            IrType::Enum(eid) => {
                let en = self.enum_def(eid, span)?;
                let (sz, al) = (en.size, en.align);
                let dst = self.alloc_raw(sz, al);
                self.emit_memcpy(&dst, ptr, sz);
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: dst,
                })
            }
            other => {
                let Some(llvm_ty) = scalar_llvm_ty(other) else {
                    return Err(backend_err(
                        span,
                        format!("unsupported load type `{other:?}`"),
                        format!("ไม่รองรับการ load ชนิด `{other:?}`"),
                    ));
                };
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = load {llvm_ty}, ptr {ptr}, align 1");
                Ok(LlvmVal::Scalar {
                    ty: llvm_ty,
                    name: r,
                })
            }
        }
    }

    fn emit_store_ty(
        &mut self,
        ptr: &str,
        val: &LlvmVal,
        ty: IrType,
        span: &Span,
    ) -> Result<(), Box<Diagnostic>> {
        match (ty, val) {
            (IrType::Void, _) => Ok(()),
            (IrType::Str | IrType::Slice, LlvmVal::Pair { ptr: p, len: l }) => {
                let _ = writeln!(
                    self.body,
                    "  store ptr {p}, ptr {ptr}, align 8{SLICE_HEADER}"
                );
                let lp = self.gep_offset(ptr, 8);
                let _ = writeln!(
                    self.body,
                    "  store i64 {l}, ptr {lp}, align 8{SLICE_HEADER}"
                );
                Ok(())
            }
            (IrType::Result(rid), LlvmVal::Scalar { name: src, .. }) => {
                let sz = self.result_def(rid, span)?.size;
                self.emit_memcpy(ptr, src, sz);
                Ok(())
            }
            (IrType::Struct(sid), LlvmVal::Scalar { name: src, .. }) => {
                let sz = self.struct_def(sid, span)?.size;
                self.emit_memcpy(ptr, src, sz);
                Ok(())
            }
            (IrType::Enum(eid), LlvmVal::Scalar { name: src, .. }) => {
                let sz = self.enum_def(eid, span)?.size;
                self.emit_memcpy(ptr, src, sz);
                Ok(())
            }
            (_, LlvmVal::Scalar { ty: vty, name: v }) => {
                let _ = writeln!(self.body, "  store {vty} {v}, ptr {ptr}, align 1");
                Ok(())
            }
            _ => Err(backend_err(
                span,
                format!("mismatched value for store of type `{ty:?}`"),
                format!("ชนิดของค่าไม่ตรงกับคำสั่ง store ชนิด `{ty:?}`"),
            )),
        }
    }

    fn emit_panic_and_unreachable(&mut self, code: &str, msg_en: &str, msg_th: &str, span: &Span) {
        let code_sym = self.mod_emit.intern_rodata(code.as_bytes());
        let en_sym = self.mod_emit.intern_rodata(msg_en.as_bytes());
        let th_sym = self.mod_emit.intern_rodata(msg_th.as_bytes());
        let file_sym = self.mod_emit.intern_rodata(span.file.as_bytes());
        let _ = writeln!(
            self.body,
            "  call void @__vex_panic(ptr {code_sym}, i64 {}, ptr {en_sym}, i64 {}, ptr {th_sym}, i64 {}, ptr {file_sym}, i64 {}, i32 {}, i32 {}, i64 {}, i64 {})",
            code.len(),
            msg_en.len(),
            msg_th.len(),
            span.file.len(),
            span.line,
            span.col,
            span.byte_start,
            span.byte_end
        );
        let _ = writeln!(self.body, "  unreachable");
        self.block_terminated = true;
    }

    fn emit_check_i1(&mut self, cond_i1: &str, msg_en: &str, msg_th: &str, span: &Span) {
        let panic_lbl = self.fresh_label("panic");
        let cont_lbl = self.fresh_label("cont");
        let _ = writeln!(
            self.body,
            "  br i1 {cond_i1}, label %{panic_lbl}, label %{cont_lbl}"
        );
        self.block_terminated = true;
        self.start_block(&panic_lbl);
        self.emit_panic_and_unreachable("E0910", msg_en, msg_th, span);
        self.start_block(&cont_lbl);
    }

    fn emit_index_check(&mut self, idx: &str, len: &str, msg_en: &str, msg_th: &str, span: &Span) {
        if self.in_bounds {
            return;
        }
        let oob = self.fresh();
        let _ = writeln!(self.body, "  {oob} = icmp uge i64 {idx}, {len}");
        self.emit_check_i1(&oob, msg_en, msg_th, span);
    }

    fn emit_char_boundary_check(&mut self, ptr: &str, len: &str, bound: &str, span: &Span) {
        let read_lbl = self.fresh_label("utf8_chk");
        let done_lbl = self.fresh_label("utf8_ok");
        let at_end = self.fresh();
        let _ = writeln!(self.body, "  {at_end} = icmp eq i64 {bound}, {len}");
        let _ = writeln!(
            self.body,
            "  br i1 {at_end}, label %{done_lbl}, label %{read_lbl}"
        );
        self.start_block(&read_lbl);
        let bp = self.fresh();
        let _ = writeln!(
            self.body,
            "  {bp} = getelementptr inbounds i8, ptr {ptr}, i64 {bound}"
        );
        let byte = self.fresh();
        let _ = writeln!(self.body, "  {byte} = load i8, ptr {bp}, align 1");
        let top = self.fresh();
        let _ = writeln!(self.body, "  {top} = and i8 {byte}, -64");
        let inside = self.fresh();
        let _ = writeln!(self.body, "  {inside} = icmp eq i8 {top}, -128");
        self.emit_check_i1(
            &inside,
            "slice range splits a UTF-8 character",
            "ช่วงที่ตัดอยู่กลางตัวอักษร UTF-8",
            span,
        );
        let _ = writeln!(self.body, "  br label %{done_lbl}");
        self.start_block(&done_lbl);
    }

    /// คืนค่า `i64` ของ operand ที่อาจเป็น `i8..i64` หรือ `ptr` สำหรับส่ง runtime helper
    fn as_i64_bits(&mut self, ty: &'static str, name: &str) -> String {
        match ty {
            "i64" => name.to_string(),
            "ptr" => {
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = ptrtoint ptr {name} to i64");
                r
            }
            "float" => {
                let d = self.fresh();
                let _ = writeln!(self.body, "  {d} = fpext float {name} to double");
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = bitcast double {d} to i64");
                r
            }
            "double" => {
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = bitcast double {name} to i64");
                r
            }
            _ => {
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = zext {ty} {name} to i64");
                r
            }
        }
    }

    fn emit_function(&mut self) -> Result<(), Box<Diagnostic>> {
        let addrs = register_slots(self.func);
        let proven = match self.mod_emit.ir.profile() {
            BuildProfile::Dev => BTreeSet::new(),
            BuildProfile::Release => proven_bounds_checks(self.func, &addrs),
        };
        let in_regs: BTreeSet<SlotId> = addrs.values().copied().collect();
        self.reg_slots = addrs;

        // สร้างส่วนหัวฟังก์ชัน
        let ret_ty = vex_ret_llvm_ty(self.func.ret);
        let mut params_sig: Vec<String> = Vec::with_capacity(self.func.params.len() + 1);
        if uses_sret(self.func.ret) {
            let sret = "%p_sret".to_string();
            params_sig.push(format!("ptr {sret}"));
            self.sret_ptr = Some(sret);
        }
        for (i, p) in self.func.params.iter().enumerate() {
            match p.ty {
                IrType::Void => {}
                IrType::Str | IrType::Slice => {
                    let pn = format!("%p_{i}_ptr");
                    let ln = format!("%p_{i}_len");
                    params_sig.push(format!("ptr {pn}"));
                    params_sig.push(format!("i64 {ln}"));
                    self.values
                        .insert(p.val, LlvmVal::Pair { ptr: pn, len: ln });
                }
                IrType::Struct(_) | IrType::Result(_) | IrType::Enum(_) => {
                    let pn = format!("%p_{i}");
                    params_sig.push(format!("ptr {pn}"));
                    self.values.insert(
                        p.val,
                        LlvmVal::Scalar {
                            ty: "ptr",
                            name: pn,
                        },
                    );
                }
                other => {
                    if let Some(ty) = scalar_llvm_ty(other) {
                        let pn = format!("%p_{i}");
                        // LLVM ย้ายการโหลดหัว slice ออกไปก่อนลูปได้ต่อเมื่อรู้ว่าอ่านได้เสมอ
                        let attrs = match p.inout {
                            Some(IrType::Slice | IrType::Str) => " align 8 dereferenceable(16)",
                            _ => "",
                        };
                        params_sig.push(format!("{ty}{attrs} {pn}"));
                        self.values.insert(p.val, LlvmVal::Scalar { ty, name: pn });
                    }
                }
            }
        }

        let ir = self.mod_emit.ir;
        let dbg_fn = self
            .mod_emit
            .dwarf
            .as_mut()
            .map(|d| d.begin_function(self.func, ir));
        let fn_loc = dbg_fn.and_then(|(sp_id, _)| {
            self.mod_emit.dwarf.as_mut().map(|d| {
                d.location_id(
                    sp_id,
                    &self.func.span.file,
                    self.func.span.line,
                    &self.func.span,
                )
            })
        });
        let mut dbg_vars: Vec<u32> = Vec::new();

        // จอง alloca ของทุก local slot ไว้ใน entry_allocas เสมอ (เพื่อให้ mem2reg/SROA ทำงานเต็มที่)
        for slot in &self.func.slots {
            let (sz, al) = slot.ty.size_and_align_with(
                self.mod_emit.ir.structs(),
                self.mod_emit.ir.results(),
                self.mod_emit.ir.enums(),
            );
            let alloc = if in_regs.contains(&slot.id) {
                if matches!(slot.ty, IrType::Str | IrType::Slice) {
                    SlotAlloca::Pair {
                        p_ptr: self.alloc_scalar("ptr", 8),
                        l_ptr: self.alloc_scalar("i64", 8),
                    }
                } else if let Some(ty) = scalar_llvm_ty(slot.ty) {
                    SlotAlloca::Scalar {
                        ty,
                        ptr: self.alloc_scalar(ty, al),
                    }
                } else {
                    SlotAlloca::Raw {
                        ptr: self.alloc_raw(sz, al),
                    }
                }
            } else {
                SlotAlloca::Raw {
                    ptr: self.alloc_raw(sz, al),
                }
            };
            if let Some((sp_id, _)) = dbg_fn
                && !slot.name.is_empty()
                && !slot.name.starts_with('$')
                && let Some(dwarf) = self.mod_emit.dwarf.as_mut()
                && let Some(ty_id) = dwarf.type_id(slot.ty, ir)
            {
                let var_id = dwarf.local_var_id(
                    sp_id,
                    &slot.name,
                    &slot.span,
                    &self.func.span.file,
                    self.func.span.line,
                    ty_id,
                );
                let loc_id =
                    dwarf.location_id(sp_id, &self.func.span.file, self.func.span.line, &slot.span);
                dbg_vars.push(var_id);
                match &alloc {
                    SlotAlloca::Scalar { ptr, .. } | SlotAlloca::Raw { ptr } => {
                        let _ = writeln!(
                            self.entry_allocas,
                            "  call void @llvm.dbg.declare(metadata ptr {ptr}, metadata !{var_id}, metadata !DIExpression()), !dbg !{loc_id}"
                        );
                    }
                    SlotAlloca::Pair { p_ptr, l_ptr } => {
                        let _ = writeln!(
                            self.entry_allocas,
                            "  call void @llvm.dbg.declare(metadata ptr {p_ptr}, metadata !{var_id}, metadata !DIExpression(DW_OP_LLVM_fragment, 0, 64)), !dbg !{loc_id}"
                        );
                        let _ = writeln!(
                            self.entry_allocas,
                            "  call void @llvm.dbg.declare(metadata ptr {l_ptr}, metadata !{var_id}, metadata !DIExpression(DW_OP_LLVM_fragment, 64, 64)), !dbg !{loc_id}"
                        );
                    }
                }
            }
            self.slots.insert(slot.id, alloc);
        }

        let order = reachable_rpo(self.func);
        for blk_idx in order {
            let blk = &self.func.blocks[blk_idx];
            self.start_block(&format!("bb{}", blk.id.0));
            for (inst_idx, inst) in blk.insts.iter().enumerate() {
                if self.block_terminated {
                    break;
                }
                self.in_bounds = proven.contains(&(blk.id, inst_idx));
                let inst_loc = dbg_fn.and_then(|(sp_id, _)| {
                    self.mod_emit.dwarf.as_mut().map(|d| {
                        d.location_id(sp_id, &self.func.span.file, self.func.span.line, &inst.span)
                    })
                });
                let start = self.body.len();
                self.lower_inst(inst)?;
                if let Some(loc_id) = inst_loc {
                    attach_dbg_to_range(&mut self.body, start, loc_id);
                }
            }
            if !self.block_terminated {
                if let Some(term) = &blk.terminator {
                    let term_loc = dbg_fn.and_then(|(sp_id, _)| {
                        self.mod_emit.dwarf.as_mut().map(|d| {
                            d.location_id(
                                sp_id,
                                &self.func.span.file,
                                self.func.span.line,
                                terminator_span(term),
                            )
                        })
                    });
                    let start = self.body.len();
                    self.lower_terminator(term)?;
                    if let Some(loc_id) = term_loc {
                        attach_dbg_to_range(&mut self.body, start, loc_id);
                    }
                } else {
                    if let Some(loc_id) = fn_loc {
                        let _ = writeln!(self.body, "  unreachable, !dbg !{loc_id}");
                    } else {
                        let _ = writeln!(self.body, "  unreachable");
                    }
                    self.block_terminated = true;
                }
            }
        }

        let dbg_attr = dbg_fn
            .map(|(sp_id, _)| format!(" !dbg !{sp_id}"))
            .unwrap_or_default();
        let _ = writeln!(
            self.mod_emit.funcs_ir,
            "define internal {ret_ty} @__vex_fn_{}({}){dbg_attr} {{",
            self.func.id.0,
            params_sig.join(", ")
        );
        let _ = writeln!(self.mod_emit.funcs_ir, "entry_allocas:");
        self.mod_emit.funcs_ir.push_str(&self.entry_allocas);
        let entry_term_dbg = fn_loc
            .map(|loc_id| format!(", !dbg !{loc_id}"))
            .unwrap_or_default();
        if self.func.blocks.iter().any(|b| b.id == BlockId(0)) {
            let _ = writeln!(self.mod_emit.funcs_ir, "  br label %bb0{entry_term_dbg}");
        } else {
            let _ = writeln!(self.mod_emit.funcs_ir, "  unreachable{entry_term_dbg}");
        }
        self.mod_emit.funcs_ir.push_str(&self.body);
        let _ = writeln!(self.mod_emit.funcs_ir, "}}\n");
        if let Some((_, retained_id)) = dbg_fn
            && let Some(dwarf) = self.mod_emit.dwarf.as_mut()
        {
            dwarf.finish_function(retained_id, &dbg_vars);
        }
        Ok(())
    }

    fn lower_inst(&mut self, inst: &IrInst) -> Result<(), Box<Diagnostic>> {
        let out = match &inst.kind {
            IrInstKind::ConstInt { ty, bits } => {
                let Some(llvm_ty) = scalar_llvm_ty(*ty) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid int constant type `{ty:?}`"),
                        format!("ชนิดค่าคงที่จำนวนเต็มไม่ถูกต้อง: `{ty:?}`"),
                    ));
                };
                if let Some(res_id) = inst.result {
                    self.int_consts.insert(res_id, *bits);
                }
                let formatted = if llvm_ty == "ptr" {
                    if *bits == 0 {
                        "null".to_string()
                    } else {
                        format!("inttoptr (i64 {bits} to ptr)")
                    }
                } else {
                    let w = int_bits(*ty).unwrap_or(64);
                    let masked = if w >= 64 {
                        *bits
                    } else {
                        *bits & ((1u64 << w) - 1)
                    };
                    format!("{masked}")
                };
                LlvmVal::Scalar {
                    ty: llvm_ty,
                    name: formatted,
                }
            }
            IrInstKind::ConstFloat { ty, bits } => match ty {
                IrType::F32 => {
                    let r = self.fresh();
                    let _ = writeln!(self.body, "  {r} = bitcast i32 {} to float", (*bits as u32));
                    LlvmVal::Scalar {
                        ty: "float",
                        name: r,
                    }
                }
                IrType::F64 => {
                    let r = self.fresh();
                    let _ = writeln!(self.body, "  {r} = bitcast i64 {bits} to double");
                    LlvmVal::Scalar {
                        ty: "double",
                        name: r,
                    }
                }
                _ => {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid float constant type `{ty:?}`"),
                        format!("ชนิดค่าคงที่ทศนิยมไม่ถูกต้อง: `{ty:?}`"),
                    ));
                }
            },
            IrInstKind::ConstBool(b) => LlvmVal::Scalar {
                ty: "i8",
                name: if *b { "1" } else { "0" }.to_string(),
            },
            IrInstKind::ConstStr { string_id } => {
                let Some((sym, len)) = self.mod_emit.string_syms.get(string_id.0 as usize).cloned()
                else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid string id {}", string_id.0),
                        format!("ไม่พบ string id {}", string_id.0),
                    ));
                };
                LlvmVal::Pair {
                    ptr: sym,
                    len: len.to_string(),
                }
            }
            IrInstKind::SlotAddr { slot } => {
                if inst.result.is_some_and(|r| self.reg_slots.contains_key(&r)) {
                    return Ok(());
                }
                let Some(SlotAlloca::Raw { ptr }) = self.slots.get(slot) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid stack slot {}", slot.0),
                        format!("ไม่พบ stack slot {}", slot.0),
                    ));
                };
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: ptr.clone(),
                }
            }
            IrInstKind::FieldAddr {
                base_ptr,
                struct_id,
                field_idx,
            } => {
                let (_, base) = self.scalar(*base_ptr, &inst.span)?;
                let st = self.struct_def(*struct_id, &inst.span)?;
                let Some(field) = st.fields.get(*field_idx as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid field index {field_idx} on struct `{}`", st.name),
                        format!("ไม่พบฟิลด์ลำดับ {field_idx} ใน struct `{}`", st.name),
                    ));
                };
                let off = field.offset;
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: self.gep_offset(&base, off),
                }
            }
            IrInstKind::Load { ptr, ty } => {
                if let Some(slot_id) = self.reg_slots.get(ptr).copied() {
                    let lv = match self.slots.get(&slot_id).cloned() {
                        Some(SlotAlloca::Scalar { ty: sty, ptr: sp }) => {
                            let r = self.fresh();
                            let _ = writeln!(self.body, "  {r} = load {sty}, ptr {sp}, align 1");
                            LlvmVal::Scalar { ty: sty, name: r }
                        }
                        Some(SlotAlloca::Pair { p_ptr, l_ptr }) => {
                            let p = self.fresh();
                            let l = self.fresh();
                            let _ = writeln!(self.body, "  {p} = load ptr, ptr {p_ptr}, align 8");
                            let _ = writeln!(self.body, "  {l} = load i64, ptr {l_ptr}, align 8");
                            LlvmVal::Pair { ptr: p, len: l }
                        }
                        Some(SlotAlloca::Raw { ptr: sp }) => {
                            self.emit_load_ty(&sp, *ty, &inst.span)?
                        }
                        None => {
                            return Err(backend_err(
                                &inst.span,
                                format!("invalid register slot {}", slot_id.0),
                                format!("ไม่พบ register slot {}", slot_id.0),
                            ));
                        }
                    };
                    if let Some(res_id) = inst.result {
                        self.values.insert(res_id, lv);
                    }
                    return Ok(());
                }
                let (_, p) = self.scalar(*ptr, &inst.span)?;
                self.emit_load_ty(&p, *ty, &inst.span)?
            }
            IrInstKind::Store { ptr, val, ty } => {
                if let Some(slot_id) = self.reg_slots.get(ptr).copied() {
                    let lv = self.val(*val, &inst.span)?;
                    match (self.slots.get(&slot_id).cloned(), lv) {
                        (
                            Some(SlotAlloca::Scalar { ty: sty, ptr: sp }),
                            LlvmVal::Scalar { name: v, .. },
                        ) => {
                            let _ = writeln!(self.body, "  store {sty} {v}, ptr {sp}, align 1");
                        }
                        (
                            Some(SlotAlloca::Pair { p_ptr, l_ptr }),
                            LlvmVal::Pair { ptr: p, len: l },
                        ) => {
                            let _ = writeln!(self.body, "  store ptr {p}, ptr {p_ptr}, align 8");
                            let _ = writeln!(self.body, "  store i64 {l}, ptr {l_ptr}, align 8");
                        }
                        (Some(SlotAlloca::Raw { ptr: sp }), ref v) => {
                            self.emit_store_ty(&sp, v, *ty, &inst.span)?;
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
                let (_, p) = self.scalar(*ptr, &inst.span)?;
                let v = self.val(*val, &inst.span)?;
                self.emit_store_ty(&p, &v, *ty, &inst.span)?;
                LlvmVal::Void
            }
            IrInstKind::FloatUnary { op, operand } => {
                let (oty, val) = self.scalar(*operand, &inst.span)?;
                let (ty, code) = match op {
                    FloatOp::Sqrt => ("double", format!("call double @llvm.sqrt.f64({oty} {val})")),
                    FloatOp::Floor => (
                        "double",
                        format!("call double @llvm.floor.f64({oty} {val})"),
                    ),
                    FloatOp::Ceil => ("double", format!("call double @llvm.ceil.f64({oty} {val})")),
                    FloatOp::Trunc => (
                        "double",
                        format!("call double @llvm.trunc.f64({oty} {val})"),
                    ),
                    FloatOp::ToBits => ("i64", format!("bitcast {oty} {val} to i64")),
                    FloatOp::FromBits => ("double", format!("bitcast {oty} {val} to double")),
                };
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = {code}");
                LlvmVal::Scalar { ty, name: r }
            }
            IrInstKind::UnaryNeg { ty, operand } => {
                let (oty, op) = self.scalar(*operand, &inst.span)?;
                let r = self.fresh();
                if ty.is_float() {
                    let _ = writeln!(self.body, "  {r} = fneg {oty} {op}");
                } else if ty.is_signed_int() && self.mod_emit.ir.profile() == BuildProfile::Dev {
                    self.mod_emit.overflow_decls.insert(("ssub", oty));
                    let pair = self.fresh();
                    let _ = writeln!(
                        self.body,
                        "  {pair} = call {{ {oty}, i1 }} @llvm.ssub.with.overflow.{oty}({oty} 0, {oty} {op})"
                    );
                    let _ = writeln!(self.body, "  {r} = extractvalue {{ {oty}, i1 }} {pair}, 0");
                    let ovf = self.fresh();
                    let _ = writeln!(
                        self.body,
                        "  {ovf} = extractvalue {{ {oty}, i1 }} {pair}, 1"
                    );
                    self.emit_check_i1(
                        &ovf,
                        "integer negation overflow",
                        "เกิด integer overflow จากการกลับเครื่องหมาย",
                        &inst.span,
                    );
                } else {
                    let _ = writeln!(self.body, "  {r} = sub {oty} 0, {op}");
                }
                LlvmVal::Scalar { ty: oty, name: r }
            }
            IrInstKind::UnaryNot { operand } => {
                let (oty, op) = self.scalar(*operand, &inst.span)?;
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = xor {oty} {op}, 1");
                LlvmVal::Scalar { ty: oty, name: r }
            }
            IrInstKind::BinOp {
                op,
                ty,
                overflow,
                lhs,
                rhs,
            } => self.lower_binop(*op, *ty, *overflow, *lhs, *rhs, &inst.span)?,
            IrInstKind::Cmp { op, ty, lhs, rhs } => {
                self.lower_cmp(*op, *ty, *lhs, *rhs, &inst.span)?
            }
            IrInstKind::Select {
                cond,
                then_val,
                else_val,
                ..
            } => {
                let (cty, c) = self.scalar(*cond, &inst.span)?;
                let (vty, tv) = self.scalar(*then_val, &inst.span)?;
                let (_, ev) = self.scalar(*else_val, &inst.span)?;
                let c1 = self.fresh();
                let _ = writeln!(self.body, "  {c1} = icmp ne {cty} {c}, 0");
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = select i1 {c1}, {vty} {tv}, {vty} {ev}");
                LlvmVal::Scalar { ty: vty, name: r }
            }
            IrInstKind::Cast {
                from,
                to,
                val,
                signed,
            } => {
                let res = self.lower_cast(*from, *to, *val, *signed, &inst.span)?;
                if from.is_int()
                    && to.is_int()
                    && let Some(res_id) = inst.result
                    && let Some(&bits) = self.int_consts.get(val)
                    && let (Some(fb), Some(tb)) = (int_bits(*from), int_bits(*to))
                {
                    let fm = if fb >= 64 { u64::MAX } else { (1u64 << fb) - 1 };
                    let tm = if tb >= 64 { u64::MAX } else { (1u64 << tb) - 1 };
                    let ext = if *signed && fb < 64 {
                        let sh = 64 - fb;
                        (((bits & fm) << sh) as i64 >> sh) as u64
                    } else {
                        bits & fm
                    };
                    self.int_consts.insert(res_id, ext & tm);
                }
                res
            }
            IrInstKind::StructInit { struct_id, fields } => {
                let st = self.struct_def(*struct_id, &inst.span)?.clone();
                let base = self.alloc_raw(st.size, st.align);
                for (f_meta, &f_val_id) in st.fields.iter().zip(fields.iter()) {
                    let f_addr = self.gep_offset(&base, f_meta.offset);
                    let f_val = self.val(f_val_id, &inst.span)?;
                    self.emit_store_ty(&f_addr, &f_val, f_meta.ty, &inst.span)?;
                }
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                }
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
                let base = self.alloc_raw(en.size, en.align);
                let _ = writeln!(self.body, "  store i8 {}, ptr {base}, align 1", v.tag);
                for ((f_ty, f_off), &f_val_id) in v
                    .fields
                    .iter()
                    .zip(v.field_offsets.iter())
                    .zip(fields.iter())
                {
                    let f_addr = self.gep_offset(&base, *f_off);
                    let f_val = self.val(f_val_id, &inst.span)?;
                    self.emit_store_ty(&f_addr, &f_val, *f_ty, &inst.span)?;
                }
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                }
            }
            IrInstKind::EnumTag { val, .. } => {
                let (_, base) = self.scalar(*val, &inst.span)?;
                let t8 = self.fresh();
                let _ = writeln!(self.body, "  {t8} = load i8, ptr {base}, align 1");
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = zext i8 {t8} to i32");
                LlvmVal::Scalar { ty: "i32", name: r }
            }
            IrInstKind::EnumFieldGet {
                val,
                enum_id,
                variant,
                field_idx,
            } => {
                let (_, base) = self.scalar(*val, &inst.span)?;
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
                let f_addr = self.gep_offset(&base, f_off);
                self.emit_load_ty(&f_addr, f_ty, &inst.span)?
            }
            IrInstKind::FieldGet {
                base,
                struct_id,
                field_idx,
            } => {
                let (_, base_ptr) = self.scalar(*base, &inst.span)?;
                let st = self.struct_def(*struct_id, &inst.span)?;
                let Some(f_meta) = st.fields.get(*field_idx as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid field index {field_idx} on struct `{}`", st.name),
                        format!("ไม่พบฟิลด์ลำดับ {field_idx} ใน struct `{}`", st.name),
                    ));
                };
                let (f_ty, f_off) = (f_meta.ty, f_meta.offset);
                let f_addr = self.gep_offset(&base_ptr, f_off);
                self.emit_load_ty(&f_addr, f_ty, &inst.span)?
            }
            IrInstKind::StrPtr { val } | IrInstKind::SlicePtr { val } => {
                let (p, _) = self.pair(*val, &inst.span)?;
                LlvmVal::Scalar { ty: "ptr", name: p }
            }
            IrInstKind::StrLen { val } | IrInstKind::SliceLen { val } => {
                let (_, l) = self.pair(*val, &inst.span)?;
                LlvmVal::Scalar { ty: "i64", name: l }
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
                let base = self.alloc_raw(res.size, res.align);
                let _ = writeln!(self.body, "  store i8 0, ptr {base}, align 1");
                if let Some(vid) = val {
                    let v = self.val(*vid, &inst.span)?;
                    let pay = self.gep_offset(&base, res.payload_offset);
                    self.emit_store_ty(&pay, &v, res.ok, &inst.span)?;
                }
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                }
            }
            IrInstKind::ResultErr { result_id, val } => {
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let base = self.alloc_raw(res.size, res.align);
                let _ = writeln!(self.body, "  store i8 1, ptr {base}, align 1");
                if let Some(vid) = val {
                    let v = self.val(*vid, &inst.span)?;
                    let pay = self.gep_offset(&base, res.payload_offset);
                    self.emit_store_ty(&pay, &v, res.err, &inst.span)?;
                }
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                }
            }
            IrInstKind::ResultTag { val, .. } => {
                let (_, base) = self.scalar(*val, &inst.span)?;
                let t = self.fresh();
                let _ = writeln!(self.body, "  {t} = load i8, ptr {base}, align 1");
                LlvmVal::Scalar { ty: "i8", name: t }
            }
            IrInstKind::ResultUnwrapOk { val, result_id } => {
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let (_, base) = self.scalar(*val, &inst.span)?;
                let pay = self.gep_offset(&base, res.payload_offset);
                self.emit_load_ty(&pay, res.ok, &inst.span)?
            }
            IrInstKind::ResultUnwrapErr { val, result_id } => {
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let (_, base) = self.scalar(*val, &inst.span)?;
                let pay = self.gep_offset(&base, res.payload_offset);
                self.emit_load_ty(&pay, res.err, &inst.span)?
            }
            IrInstKind::ErrTraceClear => {
                let _ = writeln!(self.body, "  call void @__vex_err_trace_clear()");
                LlvmVal::Void
            }
            IrInstKind::ErrTracePush { is_origin } => {
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let kind = u8::from(!*is_origin);
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_err_trace_push(ptr {fs}, i64 {}, i32 {}, i32 {}, i8 zeroext {kind})",
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                LlvmVal::Void
            }
            IrInstKind::TraceEvent {
                kind,
                func_id,
                block_id,
            } => {
                let Some(target_fn) = self.mod_emit.ir.functions().get(func_id.0 as usize) else {
                    return Err(backend_err(
                        &inst.span,
                        format!("invalid func_id {} in TraceEvent", func_id.0),
                        format!("func_id {} ใน TraceEvent ไม่ถูกต้อง", func_id.0),
                    ));
                };
                let fn_name_len = target_fn.name.len();
                let fn_sym = self.mod_emit.intern_rodata(target_fn.name.as_bytes());
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_trace_event(i8 zeroext {}, ptr {fn_sym}, i64 {fn_name_len}, i32 {}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    kind.as_u8(),
                    block_id.0,
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                LlvmVal::Void
            }
            IrInstKind::SliceIndex {
                slice,
                index,
                elem_ty,
            } => {
                let (ptr, len) = self.pair(*slice, &inst.span)?;
                let (_, idx) = self.scalar(*index, &inst.span)?;
                self.emit_index_check(
                    &idx,
                    &len,
                    "slice index out of bounds",
                    "ดัชนีของ slice เกินขอบเขต",
                    &inst.span,
                );
                let elem_ptr = self.emit_elem_gep(&ptr, &idx, *elem_ty);
                let start = self.body.len();
                let elem = self.emit_load_ty(&elem_ptr, *elem_ty, &inst.span)?;
                self.mark_elem_access(start, *elem_ty);
                elem
            }
            IrInstKind::SliceIndexAddr {
                slice,
                index,
                elem_ty,
            } => {
                let (ptr, len) = self.pair(*slice, &inst.span)?;
                let (_, idx) = self.scalar(*index, &inst.span)?;
                self.emit_index_check(
                    &idx,
                    &len,
                    "slice index out of bounds",
                    "ดัชนีของ slice เกินขอบเขต",
                    &inst.span,
                );
                let elem_ptr = self.emit_elem_gep(&ptr, &idx, *elem_ty);
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: elem_ptr,
                }
            }
            IrInstKind::SliceIndexStore {
                slice,
                index,
                val,
                elem_ty,
            } => {
                let (ptr, len) = self.pair(*slice, &inst.span)?;
                let (_, idx) = self.scalar(*index, &inst.span)?;
                self.emit_index_check(
                    &idx,
                    &len,
                    "slice index out of bounds",
                    "ดัชนีของ slice เกินขอบเขต",
                    &inst.span,
                );
                let elem_ptr = self.emit_elem_gep(&ptr, &idx, *elem_ty);
                let lv = self.val(*val, &inst.span)?;
                let start = self.body.len();
                self.emit_store_ty(&elem_ptr, &lv, *elem_ty, &inst.span)?;
                self.mark_elem_access(start, *elem_ty);
                LlvmVal::Void
            }
            IrInstKind::SliceRange {
                base,
                start,
                end,
                elem_ty,
            } => {
                let (ptr, len) = self.pair(*base, &inst.span)?;
                let start_v = match start {
                    Some(v) => self.scalar(*v, &inst.span)?.1,
                    None => "0".to_string(),
                };
                let end_v = match end {
                    Some(v) => self.scalar(*v, &inst.span)?.1,
                    None => len.clone(),
                };
                let past = self.fresh();
                let _ = writeln!(self.body, "  {past} = icmp ugt i64 {end_v}, {len}");
                let rev = self.fresh();
                let _ = writeln!(self.body, "  {rev} = icmp ugt i64 {start_v}, {end_v}");
                let bad = self.fresh();
                let _ = writeln!(self.body, "  {bad} = or i1 {past}, {rev}");
                self.emit_check_i1(
                    &bad,
                    "slice range out of bounds",
                    "ช่วงที่ตัดเกินขอบเขต",
                    &inst.span,
                );
                let elem_size = match elem_ty {
                    Some(ty) => {
                        ty.size_and_align_with(
                            self.mod_emit.ir.structs(),
                            self.mod_emit.ir.results(),
                            self.mod_emit.ir.enums(),
                        )
                        .0
                    }
                    None => {
                        if start.is_some() {
                            self.emit_char_boundary_check(&ptr, &len, &start_v, &inst.span);
                        }
                        if end.is_some() {
                            self.emit_char_boundary_check(&ptr, &len, &end_v, &inst.span);
                        }
                        1
                    }
                };
                let off = if elem_size == 1 {
                    start_v.clone()
                } else {
                    let o = self.fresh();
                    let _ = writeln!(self.body, "  {o} = mul i64 {start_v}, {elem_size}");
                    o
                };
                let new_p = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {new_p} = getelementptr inbounds i8, ptr {ptr}, i64 {off}"
                );
                let new_l = self.fresh();
                let _ = writeln!(self.body, "  {new_l} = sub i64 {end_v}, {start_v}");
                LlvmVal::Pair {
                    ptr: new_p,
                    len: new_l,
                }
            }
            IrInstKind::StrByteAt { val, index } => {
                let (ptr, len) = self.pair(*val, &inst.span)?;
                let (_, idx) = self.scalar(*index, &inst.span)?;
                self.emit_index_check(
                    &idx,
                    &len,
                    "string index out of bounds",
                    "ดัชนีของสตริงเกินขอบเขต",
                    &inst.span,
                );
                let bp = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {bp} = getelementptr inbounds i8, ptr {ptr}, i64 {idx}"
                );
                let b = self.fresh();
                let _ = writeln!(self.body, "  {b} = load i8, ptr {bp}, align 1");
                LlvmVal::Scalar { ty: "i8", name: b }
            }
            IrInstKind::ArenaEnter {
                region_id,
                size,
                zero_on_free,
            } => {
                let (_, cap) = self.scalar(*size, &inst.span)?;
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let h = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {h} = call ptr @__vex_arena_enter(i32 {region_id}, i64 {cap}, i8 zeroext {}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    u8::from(*zero_on_free),
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {h}, null");
                self.emit_check_i1(
                    &is_null,
                    "failed to initialize @arena buffer",
                    "ไม่สามารถจองหน่วยความจำสำหรับ @arena ได้",
                    &inst.span,
                );
                LlvmVal::Scalar { ty: "ptr", name: h }
            }
            IrInstKind::ArenaAlloc {
                handle,
                len,
                elem_size,
                elem_align,
            } => {
                let (_, h) = self.scalar(*handle, &inst.span)?;
                let (_, count) = self.scalar(*len, &inst.span)?;
                let ptr = self.emit_arena_alloc(&h, &count, *elem_size, *elem_align, &inst.span);
                LlvmVal::Pair { ptr, len: count }
            }
            IrInstKind::ArenaConcat { handle, parts } => {
                self.lower_arena_concat(*handle, parts, &inst.span)?
            }
            IrInstKind::ArenaCopyStr { handle, src } => {
                let (_, h) = self.scalar(*handle, &inst.span)?;
                let (sp, sl) = self.pair(*src, &inst.span)?;
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let p = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {p} = call ptr @__vex_arena_copy_str(ptr {h}, ptr {sp}, i64 {sl}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {p}, null");
                self.emit_check_i1(
                    &is_null,
                    "arena capacity exceeded",
                    "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                    &inst.span,
                );
                LlvmVal::Pair { ptr: p, len: sl }
            }
            IrInstKind::ArenaExit {
                handle,
                region_id,
                zero_on_free,
            } => {
                let (_, h) = self.scalar(*handle, &inst.span)?;
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_arena_exit(ptr {h}, i32 {region_id}, i8 zeroext {}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    u8::from(*zero_on_free),
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                LlvmVal::Void
            }
            IrInstKind::StackAlloc { size, align } => {
                let ptr = self.alloc_raw(*size, *align);
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: ptr,
                }
            }
            IrInstKind::PtrOffset { base, offset } => {
                let (_, b) = self.scalar(*base, &inst.span)?;
                let ptr = self.gep_offset(&b, *offset);
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: ptr,
                }
            }
            IrInstKind::ScopeEnter => {
                let p = self.fresh();
                let _ = writeln!(self.body, "  {p} = call ptr @__vex_scope_enter()");
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {p}, null");
                self.emit_check_i1(&is_null, "out of memory", "หน่วยความจำไม่พอ", &inst.span);
                LlvmVal::Scalar { ty: "ptr", name: p }
            }
            IrInstKind::ScopeExit { scope, early } => {
                let (_, s) = self.scalar(*scope, &inst.span)?;
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_scope_exit(ptr {s}, i8 zeroext {})",
                    u8::from(*early)
                );
                LlvmVal::Void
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
                let (_, s) = self.scalar(*scope, &inst.span)?;
                let (_, pp) = self.scalar(*payload_ptr, &inst.span)?;
                let drop_arg = drop_thunk_func
                    .map_or_else(|| "null".to_string(), |fid| format!("@__vex_fn_{}", fid.0));
                let task = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {task} = call ptr @__vex_task_spawn(ptr {s}, ptr @__vex_fn_{}, ptr {drop_arg}, ptr {pp}, i64 {payload_len}, i64 {result_offset}, i64 {result_size})",
                    thunk_func.0
                );
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {task}, null");
                self.emit_check_i1(
                    &is_null,
                    "failed to spawn task",
                    "แตก task ขนานไม่สำเร็จ",
                    &inst.span,
                );
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: task,
                }
            }
            IrInstKind::TaskJoin {
                task,
                result_ptr,
                result_size,
            } => {
                let (_, t) = self.scalar(*task, &inst.span)?;
                let rptr = match result_ptr {
                    Some(rp) => self.scalar(*rp, &inst.span)?.1,
                    None => "null".to_string(),
                };
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_task_join(ptr {t}, ptr {rptr}, i64 {result_size})"
                );
                LlvmVal::Void
            }
            IrInstKind::LiveTransfer { ptr, kind, attach } => {
                let (_, p) = self.scalar(*ptr, &inst.span)?;
                let fn_name = if *attach {
                    "@__vex_live_attach"
                } else {
                    "@__vex_live_detach"
                };
                let _ = writeln!(
                    self.body,
                    "  call void {fn_name}(ptr {p}, i8 zeroext {})",
                    *kind as u8
                );
                LlvmVal::Void
            }
            IrInstKind::ScopeIsCancelled { scope } => {
                let (_, s) = self.scalar(*scope, &inst.span)?;
                let raw = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {raw} = call zeroext i8 @__vex_scope_is_cancelled(ptr {s})"
                );
                // runtime คืน 0 หรือ 1 และ `bool` ทุกตัวใน backend นี้เป็น `i8`
                LlvmVal::Scalar {
                    ty: "i8",
                    name: raw,
                }
            }
            IrInstKind::ScopeCancel { scope } => {
                let (_, s) = self.scalar(*scope, &inst.span)?;
                let _ = writeln!(self.body, "  call void @__vex_scope_cancel(ptr {s})");
                LlvmVal::Void
            }
            IrInstKind::ChanNew {
                cap,
                elem_size,
                elem_align,
                drop_elem_thunk,
            } => {
                let (_, c) = self.scalar(*cap, &inst.span)?;
                let drop_arg = drop_elem_thunk
                    .map_or_else(|| "null".to_string(), |fid| format!("@__vex_fn_{}", fid.0));
                let p = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {p} = call ptr @__vex_chan_new(i64 {c}, i64 {elem_size}, i64 {elem_align}, ptr {drop_arg})"
                );
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {p}, null");
                self.emit_check_i1(
                    &is_null,
                    "failed to allocate Channel (capacity must be > 0)",
                    "ไม่สามารถจองหน่วยความจำสำหรับ Channel ได้ (ความจุต้องมากกว่า 0)",
                    &inst.span,
                );
                LlvmVal::Scalar { ty: "ptr", name: p }
            }
            IrInstKind::ChanSend {
                chan,
                val,
                elem_ty,
                result_id,
            } => {
                let (_, cp) = self.scalar(*chan, &inst.span)?;
                let val_ptr = if let Some(v) = val {
                    let (es, ea) = elem_ty.size_and_align_with(
                        self.mod_emit.ir.structs(),
                        self.mod_emit.ir.results(),
                        self.mod_emit.ir.enums(),
                    );
                    let tmp = self.alloc_raw(es, ea);
                    let lv = self.val(*v, &inst.span)?;
                    self.emit_store_ty(&tmp, &lv, *elem_ty, &inst.span)?;
                    tmp
                } else {
                    "null".to_string()
                };
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let base = self.alloc_raw(res.size, res.align);
                let pay = self.gep_offset(&base, res.payload_offset);
                let tag = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_chan_send(ptr {cp}, ptr {val_ptr}, ptr {pay})"
                );
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                }
            }
            IrInstKind::ChanRecv {
                chan, result_id, ..
            } => {
                let (_, cp) = self.scalar(*chan, &inst.span)?;
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let base = self.alloc_raw(res.size, res.align);
                let pay = self.gep_offset(&base, res.payload_offset);
                let tag = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_chan_recv(ptr {cp}, ptr {pay})"
                );
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                }
            }
            IrInstKind::ChanClose { chan } => {
                let (_, cp) = self.scalar(*chan, &inst.span)?;
                let _ = writeln!(self.body, "  call void @__vex_chan_close(ptr {cp})");
                LlvmVal::Void
            }
            IrInstKind::ChanFree { chan } => {
                let (_, cp) = self.scalar(*chan, &inst.span)?;
                let _ = writeln!(self.body, "  call void @__vex_chan_free(ptr {cp})");
                LlvmVal::Void
            }
            IrInstKind::SlotMapNew {
                cap,
                elem_size,
                elem_align,
                zero_on_free,
            } => {
                let (_, c) = self.scalar(*cap, &inst.span)?;
                let p = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {p} = call ptr @__vex_slotmap_new(i64 {c}, i64 {elem_size}, i64 {elem_align}, i8 zeroext {})",
                    u8::from(*zero_on_free)
                );
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {p}, null");
                self.emit_check_i1(
                    &is_null,
                    "failed to allocate SlotMap",
                    "ไม่สามารถจองหน่วยความจำสำหรับ SlotMap ได้",
                    &inst.span,
                );
                LlvmVal::Scalar { ty: "ptr", name: p }
            }
            IrInstKind::SlotMapInsert { map, val, elem_ty } => {
                let (_, m) = self.scalar(*map, &inst.span)?;
                let (esz, eal) = elem_ty.size_and_align_with(
                    self.mod_emit.ir.structs(),
                    self.mod_emit.ir.results(),
                    self.mod_emit.ir.enums(),
                );
                let tmp = self.alloc_raw(esz, eal);
                let lv = self.val(*val, &inst.span)?;
                self.emit_store_ty(&tmp, &lv, *elem_ty, &inst.span)?;
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let h = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {h} = call i64 @__vex_slotmap_insert(ptr {m}, ptr {tmp}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                let full = self.fresh();
                let _ = writeln!(self.body, "  {full} = icmp eq i64 {h}, 0");
                self.emit_check_i1(
                    &full,
                    "SlotMap capacity exceeded",
                    "ขนาดความจุของ SlotMap เต็ม",
                    &inst.span,
                );
                LlvmVal::Scalar { ty: "i64", name: h }
            }
            IrInstKind::SlotMapRemove { map, handle } => {
                let (_, m) = self.scalar(*map, &inst.span)?;
                let (_, h) = self.scalar(*handle, &inst.span)?;
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let ok = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {ok} = call zeroext i8 @__vex_slotmap_remove(ptr {m}, i64 {h}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                LlvmVal::Scalar { ty: "i8", name: ok }
            }
            IrInstKind::SlotMapGet {
                map,
                handle,
                result_id,
                elem_ty,
            } => self.lower_slotmap_get(*map, *handle, *result_id, *elem_ty, &inst.span)?,
            IrInstKind::SlotMapLen { map } => {
                let (_, m) = self.scalar(*map, &inst.span)?;
                let len = self.fresh();
                let _ = writeln!(self.body, "  {len} = call i64 @__vex_slotmap_len(ptr {m})");
                LlvmVal::Scalar {
                    ty: "i64",
                    name: len,
                }
            }
            IrInstKind::SlotMapFree { map } => {
                let (_, m) = self.scalar(*map, &inst.span)?;
                let _ = writeln!(self.body, "  call void @__vex_slotmap_free(ptr {m})");
                LlvmVal::Void
            }
            IrInstKind::TestFail { msg } => {
                let (mp, ml) = self.pair(*msg, &inst.span)?;
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_test_fail(ptr {mp}, i64 {ml}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                LlvmVal::Void
            }
            IrInstKind::TestAssert { cond, msg } => {
                let (cty, c) = self.scalar(*cond, &inst.span)?;
                let c1 = self.fresh();
                let _ = writeln!(self.body, "  {c1} = icmp ne {cty} {c}, 0");
                let ok_lbl = self.fresh_label("assert_ok");
                let fail_lbl = self.fresh_label("assert_fail");
                let _ = writeln!(
                    self.body,
                    "  br i1 {c1}, label %{ok_lbl}, label %{fail_lbl}"
                );
                self.start_block(&fail_lbl);
                let (mp, ml) = self.pair(*msg, &inst.span)?;
                let fs = self.mod_emit.intern_rodata(inst.span.file.as_bytes());
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_test_fail(ptr {mp}, i64 {ml}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    inst.span.file.len(),
                    inst.span.line,
                    inst.span.col
                );
                let _ = writeln!(self.body, "  call void @llvm.trap()");
                let _ = writeln!(self.body, "  unreachable");
                self.start_block(&ok_lbl);
                LlvmVal::Void
            }
            IrInstKind::StdCall {
                op,
                args,
                result_id,
            } => self.lower_std_call(*op, args, *result_id, &inst.span)?,
            IrInstKind::VecNew {
                cap,
                elem_size,
                elem_align,
            } => {
                let (_, c) = self.scalar(*cap, &inst.span)?;
                let p = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {p} = call ptr @__vex_vec_new(i64 {c}, i64 {elem_size}, i64 {elem_align})"
                );
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {p}, null");
                self.emit_check_i1(&is_null, "out of memory", "หน่วยความจำไม่พอ", &inst.span);
                LlvmVal::Scalar { ty: "ptr", name: p }
            }
            IrInstKind::VecPush { vec, val, elem_ty } => {
                let (_, vp) = self.scalar(*vec, &inst.span)?;
                let lv = self.val(*val, &inst.span)?;
                self.emit_vec_push(&vp, &lv, *elem_ty, &inst.span)?;
                LlvmVal::Void
            }
            IrInstKind::VecAppendText { vec, parts } => {
                let (_, vp) = self.scalar(*vec, &inst.span)?;
                let (arr, count) = self.lower_text_parts(parts, &inst.span)?;
                let failed = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {failed} = call zeroext i8 @__vex_vec_append_text(ptr {vp}, ptr {arr}, i64 {count})"
                );
                let is_failed = self.fresh();
                let _ = writeln!(self.body, "  {is_failed} = icmp ne i8 {failed}, 0");
                self.emit_check_i1(&is_failed, "out of memory", "หน่วยความจำไม่พอ", &inst.span);
                LlvmVal::Void
            }
            IrInstKind::VecGet {
                vec,
                index,
                result_id,
                ..
            } => {
                let (_, vp) = self.scalar(*vec, &inst.span)?;
                let (_, idx) = self.scalar(*index, &inst.span)?;
                self.emit_vec_read(&vp, Some(&idx), *result_id, &inst.span)?
            }
            IrInstKind::VecPop { vec, result_id, .. } => {
                let (_, vp) = self.scalar(*vec, &inst.span)?;
                self.emit_vec_read(&vp, None, *result_id, &inst.span)?
            }
            IrInstKind::VecLen { vec } => {
                let (_, vp) = self.scalar(*vec, &inst.span)?;
                let none_lbl = self.fresh_label("len_none");
                let done_lbl = self.fresh_label("len_done");
                let addr = self.emit_vec_len_addr(&vp, &none_lbl);
                let made_lbl = self.current_block.clone();
                let len = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {len} = load i64, ptr {addr}, align 8{VEC_HEADER}"
                );
                let _ = writeln!(self.body, "  br label %{done_lbl}");
                self.start_block(&none_lbl);
                let _ = writeln!(self.body, "  br label %{done_lbl}");
                self.start_block(&done_lbl);
                let r = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {r} = phi i64 [ {len}, %{made_lbl} ], [ 0, %{none_lbl} ]"
                );
                LlvmVal::Scalar { ty: "i64", name: r }
            }
            IrInstKind::VecBytes { vec } => {
                let (_, vp) = self.scalar(*vec, &inst.span)?;
                let none_lbl = self.fresh_label("bytes_none");
                let done_lbl = self.fresh_label("bytes_done");
                let addr = self.emit_vec_len_addr(&vp, &none_lbl);
                let made_lbl = self.current_block.clone();
                let n = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {n} = load i64, ptr {addr}, align 8{VEC_HEADER}"
                );
                let data = self.emit_vec_slot(&vp, "0", 1);
                let _ = writeln!(self.body, "  br label %{done_lbl}");
                self.start_block(&none_lbl);
                let _ = writeln!(self.body, "  br label %{done_lbl}");
                self.start_block(&done_lbl);
                let ptr = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {ptr} = phi ptr [ {data}, %{made_lbl} ], [ null, %{none_lbl} ]"
                );
                let len = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {len} = phi i64 [ {n}, %{made_lbl} ], [ 0, %{none_lbl} ]"
                );
                LlvmVal::Pair { ptr, len }
            }
            IrInstKind::VecFree { vec } => {
                let (_, vp) = self.scalar(*vec, &inst.span)?;
                let _ = writeln!(self.body, "  call void @__vex_vec_free(ptr {vp})");
                LlvmVal::Void
            }
            IrInstKind::MapNew {
                cap,
                key_is_str,
                key_size,
                val_size,
                val_align,
            } => {
                let (_, c) = self.scalar(*cap, &inst.span)?;
                let p = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {p} = call ptr @__vex_map_new(i64 {c}, i8 zeroext {}, i64 {key_size}, i64 {val_size}, i64 {val_align})",
                    u8::from(*key_is_str)
                );
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {p}, null");
                self.emit_check_i1(&is_null, "out of memory", "หน่วยความจำไม่พอ", &inst.span);
                LlvmVal::Scalar { ty: "ptr", name: p }
            }
            IrInstKind::MapInsert {
                map,
                key,
                val,
                key_ty,
                val_ty,
            } => {
                let (_, mp) = self.scalar(*map, &inst.span)?;
                let (vs, va) = val_ty.size_and_align_with(
                    self.mod_emit.ir.structs(),
                    self.mod_emit.ir.results(),
                    self.mod_emit.ir.enums(),
                );
                let vptr = self.alloc_raw(vs, va);
                let vv = self.val(*val, &inst.span)?;
                self.emit_store_ty(&vptr, &vv, *val_ty, &inst.span)?;
                let callee = if key_ty.is_word8() {
                    let k = self.word8(*key, &inst.span)?;
                    format!("@__vex_map_insert_word8(ptr {mp}, i64 {k}, ptr {vptr})")
                } else {
                    let kptr = self.map_key_slot(*key, *key_ty, &inst.span)?;
                    format!("@__vex_map_insert(ptr {mp}, ptr {kptr}, ptr {vptr})")
                };
                let failed = self.fresh();
                let _ = writeln!(self.body, "  {failed} = call zeroext i8 {callee}");
                let f1 = self.fresh();
                let _ = writeln!(self.body, "  {f1} = icmp ne i8 {failed}, 0");
                self.emit_check_i1(&f1, "out of memory", "หน่วยความจำไม่พอ", &inst.span);
                LlvmVal::Void
            }
            IrInstKind::MapGet {
                map,
                key,
                result_id,
                key_ty,
                ..
            } => {
                let (_, mp) = self.scalar(*map, &inst.span)?;
                let res = self.result_def(*result_id, &inst.span)?.clone();
                let base = self.alloc_raw(res.size, res.align);
                let pay = self.gep_offset(&base, res.payload_offset);
                let callee = if key_ty.is_word8() {
                    let k = self.word8(*key, &inst.span)?;
                    format!("@__vex_map_get_word8(ptr {mp}, i64 {k}, ptr {pay})")
                } else {
                    let kptr = self.map_key_slot(*key, *key_ty, &inst.span)?;
                    format!("@__vex_map_get(ptr {mp}, ptr {kptr}, ptr {pay})")
                };
                let tag = self.fresh();
                let _ = writeln!(self.body, "  {tag} = call zeroext i8 {callee}");
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                }
            }
            IrInstKind::MapLen { map } => {
                let (_, mp) = self.scalar(*map, &inst.span)?;
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = call i64 @__vex_map_len(ptr {mp})");
                LlvmVal::Scalar { ty: "i64", name: r }
            }
            IrInstKind::MapFree { map } => {
                let (_, mp) = self.scalar(*map, &inst.span)?;
                let _ = writeln!(self.body, "  call void @__vex_map_free(ptr {mp})");
                LlvmVal::Void
            }
        };
        if let Some(res_id) = inst.result {
            self.values.insert(res_id, out);
        }
        Ok(())
    }

    fn emit_elem_gep(&mut self, base: &str, idx: &str, elem_ty: IrType) -> String {
        let (elem_sz, _) = elem_ty.size_and_align_with(
            self.mod_emit.ir.structs(),
            self.mod_emit.ir.results(),
            self.mod_emit.ir.enums(),
        );
        let p = self.fresh();
        if let Some(llvm_ty) = scalar_llvm_ty(elem_ty) {
            let _ = writeln!(
                self.body,
                "  {p} = getelementptr inbounds {llvm_ty}, ptr {base}, i64 {idx}"
            );
        } else {
            let off = if elem_sz == 1 {
                idx.to_string()
            } else {
                let o = self.fresh();
                let _ = writeln!(self.body, "  {o} = mul i64 {idx}, {elem_sz}");
                o
            };
            let _ = writeln!(
                self.body,
                "  {p} = getelementptr inbounds i8, ptr {base}, i64 {off}"
            );
        }
        p
    }

    /// บอก LLVM ว่าคำสั่งตั้งแต่ `start` ใน `body` แตะเฉพาะสมาชิกของ slice หรือ `Vec` ไม่ใช่หัวของมัน
    fn mark_elem_access(&mut self, start: usize, elem_ty: IrType) {
        // สมาชิกที่ไม่ใช่ scalar อาจมี slice อยู่ข้างใน จึงบอกได้แค่ว่าไม่ใช่หัวของ `Vec`
        let apart = if scalar_llvm_ty(elem_ty).is_some() {
            ", !noalias !5"
        } else {
            ", !noalias !4"
        };
        let tail = self.body.split_off(start);
        for line in tail.lines() {
            self.body.push_str(line);
            if ["= load ", "  store ", "@llvm.memcpy."]
                .iter()
                .any(|access| line.contains(access))
            {
                self.body.push_str(apart);
            }
            self.body.push('\n');
        }
    }

    /// `v.push(x)`: เมื่อเต็มให้ runtime ขยายที่เก็บก่อน แล้วเขียนลงที่ว่างที่จุดเดียว
    ///
    /// runtime ไม่เปลี่ยน `len` LLVM จึงรู้ความยาวหลัง `push` โดยไม่ต้องอ่านใหม่
    fn emit_vec_push(
        &mut self,
        vec: &str,
        val: &LlvmVal,
        elem_ty: IrType,
        span: &Span,
    ) -> Result<(), Box<Diagnostic>> {
        let (size, _) = elem_ty.size_and_align_with(
            self.mod_emit.ir.structs(),
            self.mod_emit.ir.results(),
            self.mod_emit.ir.enums(),
        );
        let grow_lbl = self.fresh_label("push_grow");
        let done_lbl = self.fresh_label("push_done");

        let len_addr = self.emit_vec_len_addr(vec, &done_lbl);
        let len = self.fresh();
        let _ = writeln!(
            self.body,
            "  {len} = load i64, ptr {len_addr}, align 8{VEC_HEADER}"
        );
        let cap_addr = self.gep_offset(vec, VEC_CAP);
        let cap = self.fresh();
        let _ = writeln!(
            self.body,
            "  {cap} = load i64, ptr {cap_addr}, align 8{VEC_HEADER}"
        );
        let full = self.fresh();
        let _ = writeln!(self.body, "  {full} = icmp eq i64 {len}, {cap}");
        let fast_lbl = self.fresh_label("push_fast");
        let _ = writeln!(
            self.body,
            "  br i1 {full}, label %{grow_lbl}, label %{fast_lbl}"
        );
        self.start_block(&grow_lbl);
        let failed = self.fresh();
        let _ = writeln!(
            self.body,
            "  {failed} = call zeroext i8 @__vex_vec_grow(ptr {vec})"
        );
        let is_failed = self.fresh();
        let _ = writeln!(self.body, "  {is_failed} = icmp ne i8 {failed}, 0");
        self.emit_check_i1(&is_failed, "out of memory", "หน่วยความจำไม่พอ", span);
        let _ = writeln!(self.body, "  br label %{fast_lbl}");

        self.start_block(&fast_lbl);
        let slot = self.emit_vec_slot(vec, &len, size);
        let start = self.body.len();
        self.emit_store_ty(&slot, val, elem_ty, span)?;
        self.mark_elem_access(start, elem_ty);
        let next = self.fresh();
        let _ = writeln!(self.body, "  {next} = add i64 {len}, 1");
        let _ = writeln!(
            self.body,
            "  store i64 {next}, ptr {len_addr}, align 8{VEC_HEADER}"
        );
        let _ = writeln!(self.body, "  br label %{done_lbl}");

        self.start_block(&done_lbl);
        Ok(())
    }

    /// `v.get(index)` หรือ `v.pop()` เมื่อไม่มี `index`; runtime เขียน `Err` ให้เมื่ออ่านไม่ได้
    fn emit_vec_read(
        &mut self,
        vec: &str,
        index: Option<&str>,
        result_id: ResultId,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let res = self.result_def(result_id, span)?.clone();
        let base = self.alloc_raw(res.size, res.align);
        let pay = self.gep_offset(&base, res.payload_offset);
        let (size, _) = res.ok.size_and_align_with(
            self.mod_emit.ir.structs(),
            self.mod_emit.ir.results(),
            self.mod_emit.ir.enums(),
        );
        let slow_lbl = self.fresh_label("read_slow");
        let done_lbl = self.fresh_label("read_done");

        let len_addr = self.emit_vec_len_addr(vec, &slow_lbl);
        let len = self.fresh();
        let _ = writeln!(
            self.body,
            "  {len} = load i64, ptr {len_addr}, align 8{VEC_HEADER}"
        );
        let ok = self.fresh();
        let _ = match index {
            Some(i) => writeln!(self.body, "  {ok} = icmp ult i64 {i}, {len}"),
            None => writeln!(self.body, "  {ok} = icmp ne i64 {len}, 0"),
        };
        let fast_lbl = self.fresh_label("read_fast");
        let _ = writeln!(
            self.body,
            "  br i1 {ok}, label %{fast_lbl}, label %{slow_lbl}"
        );
        self.start_block(&fast_lbl);
        let at = if let Some(i) = index {
            i.to_string()
        } else {
            let last = self.fresh();
            let _ = writeln!(self.body, "  {last} = sub i64 {len}, 1");
            let _ = writeln!(
                self.body,
                "  store i64 {last}, ptr {len_addr}, align 8{VEC_HEADER}"
            );
            // หลัง `pop` มีที่ว่างเสมอ `push` ถัดไปจึงไม่ต้องตรวจว่าเต็ม
            let cap_addr = self.gep_offset(vec, VEC_CAP);
            let cap = self.fresh();
            let _ = writeln!(
                self.body,
                "  {cap} = load i64, ptr {cap_addr}, align 8{VEC_HEADER}"
            );
            let has_room = self.fresh();
            let _ = writeln!(self.body, "  {has_room} = icmp ult i64 {last}, {cap}");
            let _ = writeln!(self.body, "  call void @llvm.assume(i1 {has_room})");
            last
        };
        let slot = self.emit_vec_slot(vec, &at, size);
        let start = self.body.len();
        self.emit_memcpy(&pay, &slot, size);
        self.mark_elem_access(start, res.ok);
        let _ = writeln!(self.body, "  store i8 0, ptr {base}, align 1");
        let _ = writeln!(self.body, "  br label %{done_lbl}");

        self.start_block(&slow_lbl);
        // ให้ runtime เขียนลงที่พักแยก ถ้าส่ง `pay` ไปตรงๆ LLVM จะเก็บผลลัพธ์ไว้ใน register ไม่ได้
        let pay_size = res.size - res.payload_offset;
        let tmp = self.alloc_raw(pay_size, res.align);
        let call = match index {
            Some(i) => format!("@__vex_vec_get(ptr {vec}, i64 {i}, ptr {tmp})"),
            None => format!("@__vex_vec_pop(ptr {vec}, ptr {tmp})"),
        };
        let _ = writeln!(self.body, "  call zeroext i8 {call}");
        self.emit_memcpy(&pay, &tmp, pay_size);
        // มาถึงตรงนี้ได้เฉพาะเมื่ออ่านไม่ได้ จึงเป็น `Err` เสมอ; LLVM ต้องรู้ค่านี้จึงจะตัดการตรวจซ้ำในลูปได้
        let _ = writeln!(self.body, "  store i8 1, ptr {base}, align 1");
        let _ = writeln!(self.body, "  br label %{done_lbl}");
        self.start_block(&done_lbl);
        Ok(LlvmVal::Scalar {
            ty: "ptr",
            name: base,
        })
    }

    /// ที่อยู่ของ `len`; ไป `slow_lbl` เมื่อ `vec` ยังไม่ถูกสร้าง เช่น ฟิลด์ใน struct จาก `arena_alloc`
    fn emit_vec_len_addr(&mut self, vec: &str, slow_lbl: &str) -> String {
        let is_null = self.fresh();
        let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {vec}, null");
        let made_lbl = self.fresh_label("vec_made");
        let _ = writeln!(
            self.body,
            "  br i1 {is_null}, label %{slow_lbl}, label %{made_lbl}"
        );
        self.start_block(&made_lbl);
        self.gep_offset(vec, VEC_LEN)
    }

    /// ที่อยู่ของสมาชิกลำดับ `at`
    fn emit_vec_slot(&mut self, vec: &str, at: &str, size: u32) -> String {
        let data = self.fresh();
        let _ = writeln!(
            self.body,
            "  {data} = load ptr, ptr {vec}, align 8{VEC_HEADER}"
        );
        let off = self.fresh();
        let _ = writeln!(self.body, "  {off} = mul i64 {at}, {size}");
        let slot = self.fresh();
        let _ = writeln!(
            self.body,
            "  {slot} = getelementptr inbounds i8, ptr {data}, i64 {off}"
        );
        slot
    }

    fn emit_arena_alloc(
        &mut self,
        handle: &str,
        count: &str,
        elem_size: u32,
        elem_align: u32,
        span: &Span,
    ) -> String {
        let align = i64::from(elem_align.max(1));
        let slow_lbl = self.fresh_label("arena_slow");
        let fast_lbl = self.fresh_label("arena_fast");
        let done_lbl = self.fresh_label("arena_done");

        let used = self.fresh();
        let _ = writeln!(self.body, "  {used} = load i64, ptr {handle}, align 8");
        let bumped = self.fresh();
        let _ = writeln!(self.body, "  {bumped} = add i64 {used}, {}", align - 1);
        let start = self.fresh();
        let _ = writeln!(self.body, "  {start} = and i64 {bumped}, {}", -align);
        let total = self.fresh();
        let _ = writeln!(self.body, "  {total} = mul i64 {count}, {elem_size}");
        let end = self.fresh();
        let _ = writeln!(self.body, "  {end} = add i64 {start}, {total}");
        let fe_ptr = self.gep_offset(handle, 8);
        let fast_end = self.fresh();
        let _ = writeln!(self.body, "  {fast_end} = load i64, ptr {fe_ptr}, align 8");
        let full = self.fresh();
        let _ = writeln!(self.body, "  {full} = icmp ugt i64 {end}, {fast_end}");
        // จำนวนที่ไม่เกิน 31 บิตคูณกับขนาด 32 บิตได้ไม่ถึง 2^63 บวก `start` แล้วจึงไม่ล้น
        let high = self.fresh();
        let _ = writeln!(self.body, "  {high} = lshr i64 {count}, 31");
        let huge = self.fresh();
        let _ = writeln!(self.body, "  {huge} = icmp ne i64 {high}, 0");
        let slow = self.fresh();
        let _ = writeln!(self.body, "  {slow} = or i1 {full}, {huge}");
        let _ = writeln!(
            self.body,
            "  br i1 {slow}, label %{slow_lbl}, label %{fast_lbl}"
        );

        self.start_block(&fast_lbl);
        let _ = writeln!(self.body, "  store i64 {end}, ptr {handle}, align 8");
        let base_ptr_addr = self.gep_offset(handle, 16);
        let base = self.fresh();
        let _ = writeln!(
            self.body,
            "  {base} = load ptr, ptr {base_ptr_addr}, align 8"
        );
        let fast_ptr = self.fresh();
        let _ = writeln!(
            self.body,
            "  {fast_ptr} = getelementptr i8, ptr {base}, i64 {start}"
        );
        let _ = writeln!(self.body, "  br label %{done_lbl}");

        self.start_block(&slow_lbl);
        let fs = self.mod_emit.intern_rodata(span.file.as_bytes());
        let slow_ptr = self.fresh();
        let _ = writeln!(
            self.body,
            "  {slow_ptr} = call ptr @__vex_arena_alloc(ptr {handle}, i64 {count}, i64 {elem_size}, i64 {align}, ptr {fs}, i64 {}, i32 {}, i32 {})",
            span.file.len(),
            span.line,
            span.col
        );
        let is_null = self.fresh();
        let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {slow_ptr}, null");
        self.emit_check_i1(
            &is_null,
            "arena capacity exceeded",
            "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
            span,
        );
        let slow_ok_lbl = self.current_block.clone();
        let _ = writeln!(self.body, "  br label %{done_lbl}");

        self.start_block(&done_lbl);
        let res = self.fresh();
        let _ = writeln!(
            self.body,
            "  {res} = phi ptr [ {fast_ptr}, %{fast_lbl} ], [ {slow_ptr}, %{slow_ok_lbl} ]"
        );
        res
    }

    /// วางค่าที่จะต่อเป็นข้อความเรียงบน stack; คืนที่อยู่กับจำนวน
    fn lower_text_parts(
        &mut self,
        parts: &[(TextKind, ValueId)],
        span: &Span,
    ) -> Result<(String, u32), Box<Diagnostic>> {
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
        let arr = self.alloc_raw(count * 24, 8);
        for (i, (kind, val)) in parts.iter().enumerate() {
            let (a, b) = if *kind == TextKind::Str {
                let (p, l) = self.pair(*val, span)?;
                let pa = self.as_i64_bits("ptr", &p);
                (pa, l)
            } else {
                let (vty, v) = self.scalar(*val, span)?;
                let bits = self.as_i64_bits(vty, &v);
                (bits, "0".to_string())
            };
            let off = (i as u32) * 24;
            let p0 = self.gep_offset(&arr, off);
            let p1 = self.gep_offset(&arr, off + 8);
            let p2 = self.gep_offset(&arr, off + 16);
            let _ = writeln!(self.body, "  store i64 {a}, ptr {p0}, align 8");
            let _ = writeln!(self.body, "  store i64 {b}, ptr {p1}, align 8");
            let _ = writeln!(
                self.body,
                "  store i64 {}, ptr {p2}, align 8",
                text_kind_code(*kind)
            );
        }
        Ok((arr, count))
    }

    fn lower_arena_concat(
        &mut self,
        handle: ValueId,
        parts: &[(TextKind, ValueId)],
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let (_, h) = self.scalar(handle, span)?;
        let (arr, count) = self.lower_text_parts(parts, span)?;
        let len_slot = self.alloc_scalar("i64", 8);
        let fs = self.mod_emit.intern_rodata(span.file.as_bytes());
        let p = self.fresh();
        let _ = writeln!(
            self.body,
            "  {p} = call ptr @__vex_arena_concat(ptr {h}, ptr {arr}, i64 {count}, ptr {len_slot}, ptr {fs}, i64 {}, i32 {}, i32 {})",
            span.file.len(),
            span.line,
            span.col
        );
        let is_null = self.fresh();
        let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {p}, null");
        self.emit_check_i1(
            &is_null,
            "arena capacity exceeded",
            "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
            span,
        );
        let len = self.fresh();
        let _ = writeln!(self.body, "  {len} = load i64, ptr {len_slot}, align 8");
        Ok(LlvmVal::Pair { ptr: p, len })
    }

    fn lower_slotmap_get(
        &mut self,
        map: ValueId,
        handle: ValueId,
        result_id: ResultId,
        elem_ty: IrType,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let (_, m) = self.scalar(map, span)?;
        let (_, h) = self.scalar(handle, span)?;
        let (esz, eal) = elem_ty.size_and_align_with(
            self.mod_emit.ir.structs(),
            self.mod_emit.ir.results(),
            self.mod_emit.ir.enums(),
        );
        let out_ptr = self.alloc_raw(esz, eal);
        let res_meta = self.result_def(result_id, span)?.clone();
        let res_ptr = self.alloc_raw(res_meta.size, res_meta.align);
        let is_dev = u8::from(self.mod_emit.ir.profile() == BuildProfile::Dev);
        let fs = self.mod_emit.intern_rodata(span.file.as_bytes());
        let status = self.fresh();
        let _ = writeln!(
            self.body,
            "  {status} = call zeroext i8 @__vex_slotmap_get(ptr {m}, i64 {h}, ptr {out_ptr}, i8 zeroext {is_dev}, ptr {fs}, i64 {}, i32 {}, i32 {}, i64 {}, i64 {})",
            span.file.len(),
            span.line,
            span.col,
            span.byte_start,
            span.byte_end
        );
        let ok_lbl = self.fresh_label("sm_ok");
        let chk_lbl = self.fresh_label("sm_chk");
        let panic_lbl = self.fresh_label("sm_panic");
        let err_lbl = self.fresh_label("sm_err");
        let done_lbl = self.fresh_label("sm_done");

        let is_ok = self.fresh();
        let _ = writeln!(self.body, "  {is_ok} = icmp eq i8 {status}, 1");
        let _ = writeln!(
            self.body,
            "  br i1 {is_ok}, label %{ok_lbl}, label %{chk_lbl}"
        );

        self.start_block(&chk_lbl);
        let is_panic = self.fresh();
        let _ = writeln!(self.body, "  {is_panic} = icmp eq i8 {status}, 2");
        let _ = writeln!(
            self.body,
            "  br i1 {is_panic}, label %{panic_lbl}, label %{err_lbl}"
        );

        self.start_block(&panic_lbl);
        let _ = writeln!(self.body, "  call void @llvm.trap()");
        let _ = writeln!(self.body, "  unreachable");

        self.start_block(&ok_lbl);
        let _ = writeln!(self.body, "  store i8 0, ptr {res_ptr}, align 1");
        let loaded = self.emit_load_ty(&out_ptr, elem_ty, span)?;
        let pay_ok = self.gep_offset(&res_ptr, res_meta.payload_offset);
        self.emit_store_ty(&pay_ok, &loaded, elem_ty, span)?;
        let _ = writeln!(self.body, "  br label %{done_lbl}");

        self.start_block(&err_lbl);
        let _ = writeln!(self.body, "  call void @__vex_err_trace_clear()");
        let _ = writeln!(
            self.body,
            "  call void @__vex_err_trace_push(ptr {fs}, i64 {}, i32 {}, i32 {}, i8 zeroext 0)",
            span.file.len(),
            span.line,
            span.col
        );
        let _ = writeln!(self.body, "  store i8 1, ptr {res_ptr}, align 1");
        let err_msg = self.mod_emit.intern_rodata(b"stale handle");
        let pay_err = self.gep_offset(&res_ptr, res_meta.payload_offset);
        self.emit_store_ty(
            &pay_err,
            &LlvmVal::Pair {
                ptr: err_msg,
                len: "12".to_string(),
            },
            IrType::Str,
            span,
        )?;
        let _ = writeln!(self.body, "  br label %{done_lbl}");

        self.start_block(&done_lbl);
        Ok(LlvmVal::Scalar {
            ty: "ptr",
            name: res_ptr,
        })
    }

    fn lower_binop(
        &mut self,
        op: BinOpKind,
        ty: IrType,
        overflow: OverflowMode,
        lhs_id: ValueId,
        rhs_id: ValueId,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let (lty, lhs) = self.scalar(lhs_id, span)?;
        let (_, rhs) = self.scalar(rhs_id, span)?;
        let rhs_const = self.int_consts.get(&rhs_id).copied();

        if ty.is_float() {
            let mn = match op {
                BinOpKind::Add => "fadd",
                BinOpKind::Sub => "fsub",
                BinOpKind::Mul => "fmul",
                BinOpKind::Div => "fdiv",
                other => {
                    return Err(backend_err(
                        span,
                        format!("unsupported float binary operator `{other:?}`"),
                        format!("ไม่รองรับตัวดำเนินการทศนิยม `{other:?}`"),
                    ));
                }
            };
            let r = self.fresh();
            let _ = writeln!(self.body, "  {r} = {mn} {lty} {lhs}, {rhs}");
            return Ok(LlvmVal::Scalar { ty: lty, name: r });
        }

        let signed = ty.is_signed_int();
        let checked =
            overflow == OverflowMode::Checked && self.mod_emit.ir.profile() == BuildProfile::Dev;

        if checked && matches!(op, BinOpKind::Add | BinOpKind::Sub | BinOpKind::Mul) {
            let (intrinsic, msg_en, msg_th) = match (op, signed) {
                (BinOpKind::Add, true) => (
                    "sadd",
                    "integer addition overflow",
                    "เกิด integer overflow จากการบวก",
                ),
                (BinOpKind::Add, false) => (
                    "uadd",
                    "integer addition overflow",
                    "เกิด integer overflow จากการบวก",
                ),
                (BinOpKind::Sub, true) => (
                    "ssub",
                    "integer subtraction overflow",
                    "เกิด integer overflow จากการลบ",
                ),
                (BinOpKind::Sub, false) => (
                    "usub",
                    "integer subtraction overflow",
                    "เกิด integer overflow จากการลบ",
                ),
                (BinOpKind::Mul, true) => (
                    "smul",
                    "integer multiplication overflow",
                    "เกิด integer overflow จากการคูณ",
                ),
                _ => (
                    "umul",
                    "integer multiplication overflow",
                    "เกิด integer overflow จากการคูณ",
                ),
            };
            self.mod_emit.overflow_decls.insert((intrinsic, lty));
            let pair = self.fresh();
            let _ = writeln!(
                self.body,
                "  {pair} = call {{ {lty}, i1 }} @llvm.{intrinsic}.with.overflow.{lty}({lty} {lhs}, {lty} {rhs})"
            );
            let r = self.fresh();
            let _ = writeln!(self.body, "  {r} = extractvalue {{ {lty}, i1 }} {pair}, 0");
            let ovf = self.fresh();
            let _ = writeln!(
                self.body,
                "  {ovf} = extractvalue {{ {lty}, i1 }} {pair}, 1"
            );
            self.emit_check_i1(&ovf, msg_en, msg_th, span);
            return Ok(LlvmVal::Scalar { ty: lty, name: r });
        }

        match op {
            BinOpKind::Add | BinOpKind::Sub | BinOpKind::Mul => {
                let mn = match op {
                    BinOpKind::Add => "add",
                    BinOpKind::Sub => "sub",
                    _ => "mul",
                };
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = {mn} {lty} {lhs}, {rhs}");
                Ok(LlvmVal::Scalar { ty: lty, name: r })
            }
            BinOpKind::Div | BinOpKind::Rem => {
                let bits = int_bits(ty).unwrap_or(64);
                let mask = if bits >= 64 {
                    u64::MAX
                } else {
                    (1u64 << bits) - 1
                };
                let rhs_masked = rhs_const.map(|c| c & mask);
                if rhs_masked.is_none_or(|c| c == 0) {
                    let is_zero = self.fresh();
                    let _ = writeln!(self.body, "  {is_zero} = icmp eq {lty} {rhs}, 0");
                    let (msg_en, msg_th) = if op == BinOpKind::Div {
                        ("division by zero", "หารด้วยศูนย์")
                    } else {
                        ("remainder by zero", "หารเอาเศษด้วยศูนย์")
                    };
                    self.emit_check_i1(&is_zero, msg_en, msg_th, span);
                }
                if signed && rhs_masked.is_none_or(|c| c == mask) {
                    let min_lit: i64 = match bits {
                        8 => i64::from(i8::MIN),
                        16 => i64::from(i16::MIN),
                        32 => i64::from(i32::MIN),
                        _ => i64::MIN,
                    };
                    let is_min = self.fresh();
                    let _ = writeln!(self.body, "  {is_min} = icmp eq {lty} {lhs}, {min_lit}");
                    let is_neg1 = self.fresh();
                    let _ = writeln!(self.body, "  {is_neg1} = icmp eq {lty} {rhs}, -1");
                    let ovf = self.fresh();
                    let _ = writeln!(self.body, "  {ovf} = and i1 {is_min}, {is_neg1}");
                    self.emit_check_i1(
                        &ovf,
                        "signed division overflow",
                        "เกิด overflow จากการหารค่าต่ำสุดด้วย -1",
                        span,
                    );
                }
                let mn = match (op, signed) {
                    (BinOpKind::Div, true) => "sdiv",
                    (BinOpKind::Div, false) => "udiv",
                    (BinOpKind::Rem, true) => "srem",
                    _ => "urem",
                };
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = {mn} {lty} {lhs}, {rhs}");
                Ok(LlvmVal::Scalar { ty: lty, name: r })
            }
            BinOpKind::BitAnd | BinOpKind::BitOr | BinOpKind::BitXor => {
                let mn = match op {
                    BinOpKind::BitAnd => "and",
                    BinOpKind::BitOr => "or",
                    _ => "xor",
                };
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = {mn} {lty} {lhs}, {rhs}");
                Ok(LlvmVal::Scalar { ty: lty, name: r })
            }
            BinOpKind::Shl | BinOpKind::Shr => {
                // mask shift amount ให้ตรงกับ Cranelift/hardware เพื่อกัน LLVM shift poison UB
                let bits = int_bits(ty).unwrap_or(64);
                let masked = self.fresh();
                let _ = writeln!(self.body, "  {masked} = and {lty} {rhs}, {}", bits - 1);
                let mn = match (op, signed) {
                    (BinOpKind::Shl, _) => "shl",
                    (_, true) => "ashr",
                    (_, false) => "lshr",
                };
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = {mn} {lty} {lhs}, {masked}");
                Ok(LlvmVal::Scalar { ty: lty, name: r })
            }
        }
    }

    fn lower_cmp(
        &mut self,
        op: CmpOp,
        ty: IrType,
        lhs: ValueId,
        rhs: ValueId,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        if ty == IrType::Str {
            let (lp, ll) = self.pair(lhs, span)?;
            let (rp, rl) = self.pair(rhs, span)?;
            let eq = self.fresh();
            let _ = writeln!(
                self.body,
                "  {eq} = call zeroext i8 @__vex_str_eq(ptr {lp}, i64 {ll}, ptr {rp}, i64 {rl})"
            );
            return match op {
                CmpOp::Eq => Ok(LlvmVal::Scalar { ty: "i8", name: eq }),
                CmpOp::Ne => {
                    let r = self.fresh();
                    let _ = writeln!(self.body, "  {r} = xor i8 {eq}, 1");
                    Ok(LlvmVal::Scalar { ty: "i8", name: r })
                }
                other => Err(backend_err(
                    span,
                    format!("unsupported string comparison `{other:?}`"),
                    format!("ไม่รองรับการเปรียบเทียบสตริง `{other:?}`"),
                )),
            };
        }
        let (lty, lv) = self.scalar(lhs, span)?;
        let (_, rv) = self.scalar(rhs, span)?;
        let c1 = self.fresh();
        if ty.is_float() {
            let pred = match op {
                CmpOp::Eq => "oeq",
                CmpOp::Ne => "une",
                CmpOp::Lt => "olt",
                CmpOp::Le => "ole",
                CmpOp::Gt => "ogt",
                CmpOp::Ge => "oge",
            };
            let _ = writeln!(self.body, "  {c1} = fcmp {pred} {lty} {lv}, {rv}");
        } else {
            let signed = ty.is_signed_int();
            let pred = match (op, signed) {
                (CmpOp::Eq, _) => "eq",
                (CmpOp::Ne, _) => "ne",
                (CmpOp::Lt, true) => "slt",
                (CmpOp::Lt, false) => "ult",
                (CmpOp::Le, true) => "sle",
                (CmpOp::Le, false) => "ule",
                (CmpOp::Gt, true) => "sgt",
                (CmpOp::Gt, false) => "ugt",
                (CmpOp::Ge, true) => "sge",
                (CmpOp::Ge, false) => "uge",
            };
            let _ = writeln!(self.body, "  {c1} = icmp {pred} {lty} {lv}, {rv}");
        }
        let r = self.fresh();
        let _ = writeln!(self.body, "  {r} = zext i1 {c1} to i8");
        Ok(LlvmVal::Scalar { ty: "i8", name: r })
    }

    fn lower_cast(
        &mut self,
        from: IrType,
        to: IrType,
        val_id: ValueId,
        signed: bool,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let (from_ty, val) = self.scalar(val_id, span)?;
        let Some(to_ty) = scalar_llvm_ty(to) else {
            return Err(backend_err(
                span,
                format!("unsupported cast target type `{to:?}`"),
                format!("ไม่รองรับชนิดปลายทางของการแปลง `{to:?}`"),
            ));
        };
        if from_ty == to_ty && from.is_float() == to.is_float() {
            return Ok(LlvmVal::Scalar {
                ty: to_ty,
                name: val,
            });
        }

        // ptr <-> int/bool/ptr
        if from_ty == "ptr" && to_ty == "ptr" {
            return Ok(LlvmVal::Scalar {
                ty: "ptr",
                name: val,
            });
        }
        if from_ty == "ptr" && !to.is_float() {
            let i64v = self.fresh();
            let _ = writeln!(self.body, "  {i64v} = ptrtoint ptr {val} to i64");
            if to_ty == "i64" {
                return Ok(LlvmVal::Scalar {
                    ty: "i64",
                    name: i64v,
                });
            }
            let r = self.fresh();
            let _ = writeln!(self.body, "  {r} = trunc i64 {i64v} to {to_ty}");
            return Ok(LlvmVal::Scalar { ty: to_ty, name: r });
        }
        if !from.is_float() && to_ty == "ptr" {
            let i64v = if from_ty == "i64" {
                val
            } else {
                let ext = self.fresh();
                let op = if signed { "sext" } else { "zext" };
                let _ = writeln!(self.body, "  {ext} = {op} {from_ty} {val} to i64");
                ext
            };
            let r = self.fresh();
            let _ = writeln!(self.body, "  {r} = inttoptr i64 {i64v} to ptr");
            return Ok(LlvmVal::Scalar { ty: "ptr", name: r });
        }

        // float <-> float
        if from.is_float() && to.is_float() {
            let r = self.fresh();
            let op = if to == IrType::F64 {
                "fpext"
            } else {
                "fptrunc"
            };
            let _ = writeln!(self.body, "  {r} = {op} {from_ty} {val} to {to_ty}");
            return Ok(LlvmVal::Scalar { ty: to_ty, name: r });
        }

        // int/ptr -> float
        if !from.is_float() && to.is_float() {
            let (src_ty, src_val) = if from_ty == "ptr" {
                let p = self.fresh();
                let _ = writeln!(self.body, "  {p} = ptrtoint ptr {val} to i64");
                ("i64", p)
            } else {
                (from_ty, val)
            };
            let r = self.fresh();
            let op = if signed { "sitofp" } else { "uitofp" };
            let _ = writeln!(self.body, "  {r} = {op} {src_ty} {src_val} to {to_ty}");
            return Ok(LlvmVal::Scalar { ty: to_ty, name: r });
        }

        // float -> int/ptr (ใช้ saturating intrinsic ให้ตรงกับ Cranelift fcvt_to_*_sat)
        if from.is_float() && !to.is_float() {
            let tb = int_bits(to).unwrap_or(64);
            let wide_ty = if tb < 32 { "i32" } else { "i64" };
            let sat_ty = if tb == 32 { "i32" } else { wide_ty };
            let ft = if from == IrType::F32 { "f32" } else { "f64" };
            let intr = if to.is_signed_int() {
                "llvm.fptosi.sat"
            } else {
                "llvm.fptoui.sat"
            };
            let conv = self.fresh();
            let _ = writeln!(
                self.body,
                "  {conv} = call {sat_ty} @{intr}.{sat_ty}.{ft}({from_ty} {val})"
            );
            if to_ty == "ptr" {
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = inttoptr i64 {conv} to ptr");
                return Ok(LlvmVal::Scalar { ty: "ptr", name: r });
            }
            if tb < 32 {
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = trunc {sat_ty} {conv} to {to_ty}");
                return Ok(LlvmVal::Scalar { ty: to_ty, name: r });
            }
            return Ok(LlvmVal::Scalar {
                ty: to_ty,
                name: conv,
            });
        }

        // int <-> int
        let fb = int_bits(from).unwrap_or(64);
        let tb = int_bits(to).unwrap_or(64);
        if tb > fb {
            let r = self.fresh();
            let op = if signed { "sext" } else { "zext" };
            let _ = writeln!(self.body, "  {r} = {op} {from_ty} {val} to {to_ty}");
            Ok(LlvmVal::Scalar { ty: to_ty, name: r })
        } else if tb < fb {
            let r = self.fresh();
            let _ = writeln!(self.body, "  {r} = trunc {from_ty} {val} to {to_ty}");
            Ok(LlvmVal::Scalar { ty: to_ty, name: r })
        } else {
            Ok(LlvmVal::Scalar {
                ty: to_ty,
                name: val,
            })
        }
    }

    fn lower_vex_call(
        &mut self,
        func_id: FuncId,
        args: &[ValueId],
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let Some(callee) = self.mod_emit.ir.functions().get(func_id.0 as usize) else {
            return Err(backend_err(
                span,
                format!("invalid function id {}", func_id.0),
                format!("ไม่พบ function id {}", func_id.0),
            ));
        };
        let ret_ty = callee.ret;
        let llvm_ret = vex_ret_llvm_ty(ret_ty);
        let mut call_args: Vec<String> = Vec::with_capacity(args.len() + 1);
        let sret = match ret_ty {
            IrType::Struct(sid) => {
                let st = self.struct_def(sid, span)?;
                let (sz, al) = (st.size, st.align);
                let p = self.alloc_raw(sz, al);
                call_args.push(format!("ptr {p}"));
                Some(p)
            }
            IrType::Result(rid) => {
                let res = self.result_def(rid, span)?;
                let (sz, al) = (res.size, res.align);
                let p = self.alloc_raw(sz, al);
                call_args.push(format!("ptr {p}"));
                Some(p)
            }
            IrType::Enum(eid) => {
                let en = self.enum_def(eid, span)?;
                let (sz, al) = (en.size, en.align);
                let p = self.alloc_raw(sz, al);
                call_args.push(format!("ptr {p}"));
                Some(p)
            }
            _ => None,
        };
        for &a in args {
            match self.val(a, span)? {
                LlvmVal::Void => {}
                LlvmVal::Scalar { ty, name } => call_args.push(format!("{ty} {name}")),
                LlvmVal::Pair { ptr, len } => {
                    call_args.push(format!("ptr {ptr}"));
                    call_args.push(format!("i64 {len}"));
                }
            }
        }
        let arg_str = call_args.join(", ");
        if llvm_ret == "void" {
            let _ = writeln!(self.body, "  call void @__vex_fn_{}({arg_str})", func_id.0);
            Ok(match sret {
                Some(p) => LlvmVal::Scalar { ty: "ptr", name: p },
                None => LlvmVal::Void,
            })
        } else if matches!(ret_ty, IrType::Str | IrType::Slice) {
            let agg = self.fresh();
            let _ = writeln!(
                self.body,
                "  {agg} = call {{ ptr, i64 }} @__vex_fn_{}({arg_str})",
                func_id.0
            );
            let p = self.fresh();
            let l = self.fresh();
            let _ = writeln!(self.body, "  {p} = extractvalue {{ ptr, i64 }} {agg}, 0");
            let _ = writeln!(self.body, "  {l} = extractvalue {{ ptr, i64 }} {agg}, 1");
            Ok(LlvmVal::Pair { ptr: p, len: l })
        } else {
            let r = self.fresh();
            let _ = writeln!(
                self.body,
                "  {r} = call {llvm_ret} @__vex_fn_{}({arg_str})",
                func_id.0
            );
            Ok(LlvmVal::Scalar {
                ty: llvm_ret,
                name: r,
            })
        }
    }

    fn lower_extern_call(
        &mut self,
        extern_id: ExternId,
        args: &[ValueId],
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let Some(ext) = self.mod_emit.ir.externs().get(extern_id.0 as usize) else {
            return Err(backend_err(
                span,
                format!("invalid extern id {}", extern_id.0),
                format!("ไม่พบ extern id {}", extern_id.0),
            ));
        };
        let ext_name = ext.name.clone();
        let is_variadic = ext.is_variadic;
        let ret_ty = ext.ret;
        let fixed_params = ext.params.clone();

        let mut call_args: Vec<String> = Vec::with_capacity(args.len());
        for (i, &a) in args.iter().enumerate() {
            let (mut ty, mut v) = self.scalar(a, span)?;
            // กฎ C variadic default argument promotion: float -> double, integer < i32 -> i32
            if is_variadic && i >= fixed_params.len() {
                if ty == "float" {
                    let d = self.fresh();
                    let _ = writeln!(self.body, "  {d} = fpext float {v} to double");
                    ty = "double";
                    v = d;
                } else if matches!(ty, "i8" | "i16") {
                    let w = self.fresh();
                    let signed = self.func.is_signed_value(a);
                    let ext = if signed { "sext" } else { "zext" };
                    let _ = writeln!(self.body, "  {w} = {ext} {ty} {v} to i32");
                    ty = "i32";
                    v = w;
                }
            }
            call_args.push(format!("{ty} {v}"));
        }

        let llvm_ret = if ret_ty == IrType::Void {
            "void"
        } else {
            scalar_llvm_ty(ret_ty).ok_or_else(|| {
                backend_err(
                    span,
                    format!("unsupported extern return type `{ret_ty:?}`"),
                    format!("ไม่รองรับชนิดคืนค่าของ extern: `{ret_ty:?}`"),
                )
            })?
        };
        let sym = fmt_symbol(&ext_name);
        let arg_str = call_args.join(", ");
        let callee_sig = if is_variadic {
            let mut fixed_tys: Vec<&'static str> = Vec::with_capacity(fixed_params.len() + 1);
            for p in &fixed_params {
                if let Some(t) = scalar_llvm_ty(*p) {
                    fixed_tys.push(t);
                }
            }
            fixed_tys.push("...");
            format!("{} ({})", llvm_ret, fixed_tys.join(", "))
        } else {
            llvm_ret.to_string()
        };

        if llvm_ret == "void" {
            let _ = writeln!(self.body, "  call {callee_sig} {sym}({arg_str})");
            Ok(LlvmVal::Void)
        } else {
            let r = self.fresh();
            let _ = writeln!(self.body, "  {r} = call {callee_sig} {sym}({arg_str})");
            Ok(LlvmVal::Scalar {
                ty: llvm_ret,
                name: r,
            })
        }
    }

    fn lower_dbg_print(
        &mut self,
        label_id: vex_ir::StringId,
        ty_name_id: vex_ir::StringId,
        val_id: ValueId,
        val_ty: IrType,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        let label = self
            .mod_emit
            .ir
            .strings()
            .get(label_id.0 as usize)
            .map_or("", String::as_str)
            .to_string();
        let ty_name = self
            .mod_emit
            .ir
            .strings()
            .get(ty_name_id.0 as usize)
            .map_or("", String::as_str)
            .to_string();
        let fs = self.mod_emit.intern_rodata(span.file.as_bytes());
        let ls = self.mod_emit.intern_rodata(label.as_bytes());
        let ts = self.mod_emit.intern_rodata(ty_name.as_bytes());
        let base = format!(
            "ptr {fs}, i64 {}, i32 {}, i32 {}, ptr {ls}, i64 {}, ptr {ts}, i64 {}",
            span.file.len(),
            span.line,
            span.col,
            label.len(),
            ty_name.len()
        );
        let orig = self.val(val_id, span)?;
        match (val_ty, &orig) {
            (IrType::Bool, LlvmVal::Scalar { name: v, .. }) => {
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_dbg_bool({base}, i8 zeroext {v})"
                );
            }
            (IrType::Str, LlvmVal::Pair { ptr: p, len: l }) => {
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_dbg_str({base}, ptr {p}, i64 {l})"
                );
            }
            (IrType::Ptr, LlvmVal::Scalar { name: v, .. }) => {
                let v64 = self.as_i64_bits("ptr", v);
                let _ = writeln!(self.body, "  call void @__vex_dbg_ptr({base}, i64 {v64})");
            }
            (IrType::Struct(_) | IrType::Enum(_), _) => {
                let _ = writeln!(self.body, "  call void @__vex_dbg_struct({base})");
            }
            (t, LlvmVal::Scalar { ty: vty, name: v }) if t.is_float() => {
                let dv = if *vty == "float" {
                    let d = self.fresh();
                    let _ = writeln!(self.body, "  {d} = fpext float {v} to double");
                    d
                } else {
                    v.clone()
                };
                let _ = writeln!(self.body, "  call void @__vex_dbg_f64({base}, double {dv})");
            }
            (t, LlvmVal::Scalar { ty: vty, name: v }) if t.is_signed_int() => {
                let iv = if *vty == "i64" {
                    v.clone()
                } else {
                    let w = self.fresh();
                    let _ = writeln!(self.body, "  {w} = sext {vty} {v} to i64");
                    w
                };
                let _ = writeln!(self.body, "  call void @__vex_dbg_i64({base}, i64 {iv})");
            }
            (t, LlvmVal::Scalar { ty: vty, name: v }) if t.is_int() => {
                let uv = self.as_i64_bits(vty, v);
                let _ = writeln!(self.body, "  call void @__vex_dbg_u64({base}, i64 {uv})");
            }
            _ => {
                let _ = writeln!(self.body, "  call void @__vex_dbg_struct({base})");
            }
        }
        Ok(orig)
    }

    fn lower_std_call(
        &mut self,
        op: StdOp,
        args: &[ValueId],
        result_id: Option<ResultId>,
        span: &Span,
    ) -> Result<LlvmVal, Box<Diagnostic>> {
        match op {
            StdOp::TextUtf8ByteLen
            | StdOp::TextUtf8CodepointCount
            | StdOp::TextUtf8GraphemeCount => {
                let (p, l) = self.pair(args[0], span)?;
                let sym = match op {
                    StdOp::TextUtf8ByteLen => "@__vex_text_byte_len",
                    StdOp::TextUtf8CodepointCount => "@__vex_text_cp_count",
                    _ => "@__vex_text_grapheme_count",
                };
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = call i64 {sym}(ptr {p}, i64 {l})");
                Ok(LlvmVal::Scalar { ty: "i64", name: r })
            }
            StdOp::TextGraphemeNext => {
                let (p, l) = self.pair(args[0], span)?;
                let (_, idx) = self.scalar(args[1], span)?;
                let r = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {r} = call i64 @__vex_text_grapheme_next(ptr {p}, i64 {l}, i64 {idx})"
                );
                Ok(LlvmVal::Scalar { ty: "i64", name: r })
            }
            StdOp::TextNfc => {
                let (p, l) = self.pair(args[0], span)?;
                let slot = self.alloc_raw(16, 8);
                let len_ptr = self.gep_offset(&slot, 8);
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_text_nfc(ptr {p}, i64 {l}, ptr {slot}, ptr {len_ptr})"
                );
                let out_p = self.fresh();
                let _ = writeln!(self.body, "  {out_p} = load ptr, ptr {slot}, align 8");
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {out_p}, null");
                self.emit_check_i1(&is_null, "out of memory", "หน่วยความจำไม่พอ", span);
                let out_l = self.fresh();
                let _ = writeln!(self.body, "  {out_l} = load i64, ptr {len_ptr}, align 8");
                Ok(LlvmVal::Pair {
                    ptr: out_p,
                    len: out_l,
                })
            }
            StdOp::TextIsValidUtf8 => {
                let (p, l) = self.pair(args[0], span)?;
                let r = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {r} = call zeroext i8 @__vex_text_is_valid_utf8(ptr {p}, i64 {l})"
                );
                Ok(LlvmVal::Scalar { ty: "i8", name: r })
            }
            StdOp::TextFromUtf8 => {
                let rid = result_id.ok_or_else(|| {
                    backend_err(span, "missing ResultId for text.from_utf8", "ขาด ResultId")
                })?;
                let res = self.result_def(rid, span)?.clone();
                let (_, h) = self.scalar(args[0], span)?;
                let (p, l) = self.pair(args[1], span)?;
                let (_, start) = self.scalar(args[2], span)?;
                let (_, end) = self.scalar(args[3], span)?;
                let fs = self.mod_emit.intern_rodata(span.file.as_bytes());
                let base = self.alloc_raw(res.size, res.align);
                let pay = self.gep_offset(&base, res.payload_offset);
                let len_ptr = self.gep_offset(&base, res.payload_offset + 8);
                let tag = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_text_from_utf8(ptr {h}, ptr {p}, i64 {l}, i64 {start}, i64 {end}, ptr {fs}, i64 {}, i32 {}, i32 {}, ptr {pay}, ptr {len_ptr})",
                    span.file.len(),
                    span.line,
                    span.col
                );
                let is_full = self.fresh();
                let _ = writeln!(self.body, "  {is_full} = icmp eq i8 {tag}, 2");
                self.emit_check_i1(
                    &is_full,
                    "arena capacity exceeded",
                    "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                    span,
                );
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                })
            }
            StdOp::IoPrint | StdOp::IoPrintln | StdOp::IoEprint => {
                let (p, l) = self.pair(args[0], span)?;
                let sym = match op {
                    StdOp::IoPrint => "@__vex_io_print",
                    StdOp::IoPrintln => "@__vex_io_println",
                    _ => "@__vex_io_eprint",
                };
                let _ = writeln!(self.body, "  call void {sym}(ptr {p}, i64 {l})");
                Ok(LlvmVal::Void)
            }
            StdOp::IoPrintInt { stderr, .. }
            | StdOp::IoPrintBool { stderr }
            | StdOp::IoPrintFloat { stderr, .. } => {
                let (vty, v) = self.scalar(args[0], span)?;
                let kind = match op {
                    StdOp::IoPrintInt { signed, .. } => TextKind::Int { signed },
                    StdOp::IoPrintFloat { single, .. } => TextKind::Float { single },
                    _ => TextKind::Bool,
                };
                let bits = self.as_i64_bits(vty, &v);
                let _ = writeln!(
                    self.body,
                    "  call void @__vex_io_print_scalar(i64 {bits}, i8 zeroext {}, i8 zeroext {})",
                    text_kind_code(kind),
                    u8::from(stderr)
                );
                Ok(LlvmVal::Void)
            }
            StdOp::IoReadLine => {
                let rid = result_id.ok_or_else(|| {
                    backend_err(span, "missing ResultId for io.read_line", "ขาด ResultId")
                })?;
                let res = self.result_def(rid, span)?.clone();
                let base = self.alloc_raw(res.size, res.align);
                let pay = self.gep_offset(&base, res.payload_offset);
                let len_ptr = self.gep_offset(&base, res.payload_offset + 8);
                let tag = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_io_read_line(ptr {pay}, ptr {len_ptr})"
                );
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                })
            }
            StdOp::OsArgs => {
                let slot = self.alloc_raw(16, 8);
                let len_ptr = self.gep_offset(&slot, 8);
                let status = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {status} = call zeroext i8 @__vex_os_args(ptr {slot}, ptr {len_ptr})"
                );
                let oom = self.fresh();
                let _ = writeln!(self.body, "  {oom} = icmp eq i8 {status}, 1");
                self.emit_check_i1(&oom, "out of memory", "หน่วยความจำไม่พอ", span);
                let bad = self.fresh();
                let _ = writeln!(self.body, "  {bad} = icmp eq i8 {status}, 2");
                self.emit_check_i1(
                    &bad,
                    "command-line argument is not valid UTF-8",
                    "อาร์กิวเมนต์ของโปรแกรมไม่ใช่ UTF-8 ที่ถูกต้อง",
                    span,
                );
                let out_p = self.fresh();
                let out_l = self.fresh();
                let _ = writeln!(self.body, "  {out_p} = load ptr, ptr {slot}, align 8");
                let _ = writeln!(self.body, "  {out_l} = load i64, ptr {len_ptr}, align 8");
                Ok(LlvmVal::Pair {
                    ptr: out_p,
                    len: out_l,
                })
            }
            StdOp::OsGetenv => {
                let rid = result_id.ok_or_else(|| {
                    backend_err(span, "missing ResultId for os.getenv", "ขาด ResultId")
                })?;
                let res = self.result_def(rid, span)?.clone();
                let (kp, kl) = self.pair(args[0], span)?;
                let base = self.alloc_raw(res.size, res.align);
                let pay = self.gep_offset(&base, res.payload_offset);
                let len_ptr = self.gep_offset(&base, res.payload_offset + 8);
                let tag = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_os_getenv(ptr {kp}, i64 {kl}, ptr {pay}, ptr {len_ptr})"
                );
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                })
            }
            StdOp::OsExit => {
                let (_, code) = self.scalar(args[0], span)?;
                let _ = writeln!(self.body, "  call void @__vex_os_exit(i32 {code})");
                Ok(LlvmVal::Void)
            }
            StdOp::ClockNowMs => {
                let r = self.fresh();
                let _ = writeln!(self.body, "  {r} = call i64 @__vex_clock_now_ms()");
                Ok(LlvmVal::Scalar { ty: "i64", name: r })
            }
            StdOp::FsReadDir => {
                let rid = result_id.ok_or_else(|| {
                    backend_err(span, "missing ResultId for fs.read_dir", "ขาด ResultId")
                })?;
                let res = self.result_def(rid, span)?.clone();
                let (_, arena) = self.scalar(args[0], span)?;
                let (p, l) = self.pair(args[1], span)?;
                let (_, names) = self.scalar(args[2], span)?;
                let file = self.mod_emit.intern_rodata(span.file.as_bytes());
                let base = self.alloc_raw(res.size, res.align);
                let payload = self.gep_offset(&base, res.payload_offset);
                let tag = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_fs_read_dir(ptr {arena}, ptr {p}, i64 {l}, ptr {names}, ptr {file}, i64 {}, i32 {}, i32 {}, ptr {payload})",
                    span.file.len(),
                    span.line,
                    span.col
                );
                for (code, en, th) in [
                    (
                        2,
                        "arena capacity exceeded",
                        "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                    ),
                    (3, "out of memory", "หน่วยความจำไม่พอ"),
                ] {
                    let failed = self.fresh();
                    let _ = writeln!(self.body, "  {failed} = icmp eq i8 {tag}, {code}");
                    self.emit_check_i1(&failed, en, th, span);
                }
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                })
            }
            StdOp::FsExists => self.lower_fs_call("__vex_fs_exists", args, result_id, span),
            StdOp::FsIsDir => self.lower_fs_call("__vex_fs_is_dir", args, result_id, span),
            StdOp::FsCreateDir => self.lower_fs_call("__vex_fs_create_dir", args, result_id, span),
            StdOp::FsRemoveFile => {
                self.lower_fs_call("__vex_fs_remove_file", args, result_id, span)
            }
            StdOp::FsRemoveDir => self.lower_fs_call("__vex_fs_remove_dir", args, result_id, span),
            StdOp::FsRename => self.lower_fs_call("__vex_fs_rename", args, result_id, span),
            StdOp::FsReadFile => self.lower_fs_call("__vex_fs_read_file", args, result_id, span),
            StdOp::FsReadToVec => {
                let rid = result_id.ok_or_else(|| {
                    backend_err(span, "missing ResultId for fs.read_to_vec", "ขาด ResultId")
                })?;
                let res = self.result_def(rid, span)?.clone();
                let (path_p, path_l) = self.pair(args[0], span)?;
                let (_, out_vec) = self.scalar(args[1], span)?;
                let (_, max_bytes) = self.scalar(args[2], span)?;
                let base = self.alloc_raw(res.size, res.align);
                let payload = self.gep_offset(&base, res.payload_offset);
                let tag = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_fs_read_to_vec(ptr {path_p}, i64 {path_l}, ptr {out_vec}, i64 {max_bytes}, ptr {payload})"
                );
                let oom = self.fresh();
                let _ = writeln!(self.body, "  {oom} = icmp eq i8 {tag}, 2");
                self.emit_check_i1(&oom, "out of memory", "หน่วยความจำไม่พอ", span);
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                })
            }
            StdOp::FsWriteFile { append, .. } => {
                let func = if append {
                    "__vex_fs_append_file"
                } else {
                    "__vex_fs_write_file"
                };
                self.lower_fs_call(func, args, result_id, span)
            }
            StdOp::ProcessRun | StdOp::ProcessRunIn => {
                let with_dir = op == StdOp::ProcessRunIn;
                let rid = result_id.ok_or_else(|| {
                    backend_err(span, "missing ResultId for std/process", "ขาด ResultId")
                })?;
                let res = self.result_def(rid, span)?.clone();
                let (dir_p, dir_l, idx) = if with_dir {
                    let (p, l) = self.pair(args[0], span)?;
                    (p, l, 1)
                } else {
                    ("null".to_string(), "0".to_string(), 0)
                };
                let (args_p, args_l) = self.pair(args[idx], span)?;
                let base = self.alloc_raw(res.size, res.align);
                let payload = self.gep_offset(&base, res.payload_offset);
                let tag = self.fresh();
                let has_dir = u8::from(with_dir);
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_process_run(i8 zeroext {has_dir}, ptr {dir_p}, i64 {dir_l}, ptr {args_p}, i64 {args_l}, ptr {payload})"
                );
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                })
            }
            StdOp::ProcessCapture | StdOp::ProcessCaptureIn => {
                let with_dir = op == StdOp::ProcessCaptureIn;
                let rid = result_id.ok_or_else(|| {
                    backend_err(span, "missing ResultId for std/process", "ขาด ResultId")
                })?;
                let res = self.result_def(rid, span)?.clone();
                let (dir_p, dir_l, idx) = if with_dir {
                    let (p, l) = self.pair(args[0], span)?;
                    (p, l, 1)
                } else {
                    ("null".to_string(), "0".to_string(), 0)
                };
                let (args_p, args_l) = self.pair(args[idx], span)?;
                let (_, out_vec) = self.scalar(args[idx + 1], span)?;
                let (_, err_vec) = self.scalar(args[idx + 2], span)?;
                let (_, max_bytes) = self.scalar(args[idx + 3], span)?;
                let base = self.alloc_raw(res.size, res.align);
                let payload = self.gep_offset(&base, res.payload_offset);
                let tag = self.fresh();
                let has_dir = u8::from(with_dir);
                let _ = writeln!(
                    self.body,
                    "  {tag} = call zeroext i8 @__vex_process_capture(i8 zeroext {has_dir}, ptr {dir_p}, i64 {dir_l}, ptr {args_p}, i64 {args_l}, ptr {out_vec}, ptr {err_vec}, i64 {max_bytes}, ptr {payload})"
                );
                let oom = self.fresh();
                let _ = writeln!(self.body, "  {oom} = icmp eq i8 {tag}, 2");
                self.emit_check_i1(&oom, "out of memory", "หน่วยความจำไม่พอ", span);
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                })
            }
            StdOp::FmtAppend { kind } => {
                let (_, out_vec) = self.scalar(args[0], span)?;
                let (_, raw_num) = self.scalar(args[1], span)?;
                let bits = if kind == vex_ir::FmtKind::Fixed {
                    let b = self.fresh();
                    let _ = writeln!(self.body, "  {b} = bitcast double {raw_num} to i64");
                    b
                } else {
                    raw_num
                };
                let (_, param) = self.scalar(args[2], span)?;
                let failed = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {failed} = call zeroext i8 @__vex_fmt_append(ptr {out_vec}, i8 zeroext {}, i64 {bits}, i64 {param})",
                    kind.code()
                );
                let is_oom = self.fresh();
                let _ = writeln!(self.body, "  {is_oom} = icmp ne i8 {failed}, 0");
                self.emit_check_i1(&is_oom, "out of memory", "หน่วยความจำไม่พอ", span);
                Ok(LlvmVal::Void)
            }
            StdOp::FmtArena { kind } => {
                let (_, h) = self.scalar(args[0], span)?;
                let (_, raw_num) = self.scalar(args[1], span)?;
                let bits = if kind == vex_ir::FmtKind::Fixed {
                    let b = self.fresh();
                    let _ = writeln!(self.body, "  {b} = bitcast double {raw_num} to i64");
                    b
                } else {
                    raw_num
                };
                let (_, param) = self.scalar(args[2], span)?;
                let len_slot = self.alloc_raw(8, 8);
                let fs = self.mod_emit.intern_rodata(span.file.as_bytes());
                let p = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {p} = call ptr @__vex_fmt_arena(ptr {h}, i8 zeroext {}, i64 {bits}, i64 {param}, ptr {len_slot}, ptr {fs}, i64 {}, i32 {}, i32 {})",
                    kind.code(),
                    span.file.len(),
                    span.line,
                    span.col
                );
                let is_null = self.fresh();
                let _ = writeln!(self.body, "  {is_null} = icmp eq ptr {p}, null");
                self.emit_check_i1(
                    &is_null,
                    "arena capacity exceeded",
                    "ขนาดหน่วยความจำใน @arena ไม่เพียงพอ",
                    span,
                );
                let len = self.fresh();
                let _ = writeln!(self.body, "  {len} = load i64, ptr {len_slot}, align 8");
                Ok(LlvmVal::Pair { ptr: p, len })
            }
            StdOp::NetTcpConnect => {
                let rid = result_id.ok_or_else(|| {
                    backend_err(span, "missing ResultId for net.tcp_connect", "ขาด ResultId")
                })?;
                let res = self.result_def(rid, span)?.clone();
                let (ap, al) = self.pair(args[0], span)?;
                let base = self.alloc_raw(res.size, res.align);
                let pay = self.gep_offset(&base, res.payload_offset);
                let len_ptr = self.gep_offset(&base, res.payload_offset + 8);
                let fd = self.fresh();
                let _ = writeln!(
                    self.body,
                    "  {fd} = call i32 @__vex_net_tcp_connect(ptr {ap}, i64 {al}, ptr {pay}, ptr {len_ptr})"
                );
                let is_err = self.fresh();
                let _ = writeln!(self.body, "  {is_err} = icmp eq i32 {fd}, -1");
                let tag = self.fresh();
                let _ = writeln!(self.body, "  {tag} = select i1 {is_err}, i8 1, i8 0");
                let _ = writeln!(self.body, "  store i8 {tag}, ptr {base}, align 1");
                let ok_lbl = self.fresh_label("tcp_ok");
                let done_lbl = self.fresh_label("tcp_done");
                let _ = writeln!(
                    self.body,
                    "  br i1 {is_err}, label %{done_lbl}, label %{ok_lbl}"
                );
                self.start_block(&ok_lbl);
                let _ = writeln!(self.body, "  store i32 {fd}, ptr {pay}, align 4");
                let _ = writeln!(self.body, "  br label %{done_lbl}");
                self.start_block(&done_lbl);
                Ok(LlvmVal::Scalar {
                    ty: "ptr",
                    name: base,
                })
            }
        }
    }

    fn lower_terminator(&mut self, term: &IrTerminator) -> Result<(), Box<Diagnostic>> {
        match term {
            IrTerminator::Br { target, .. } => {
                let _ = writeln!(self.body, "  br label %bb{}", target.0);
                self.block_terminated = true;
            }
            IrTerminator::CondBr {
                cond,
                then_bb,
                else_bb,
                span,
            } => {
                let (cty, c) = self.scalar(*cond, span)?;
                let c1 = self.fresh();
                let _ = writeln!(self.body, "  {c1} = icmp ne {cty} {c}, 0");
                let _ = writeln!(
                    self.body,
                    "  br i1 {c1}, label %bb{}, label %bb{}",
                    then_bb.0, else_bb.0
                );
                self.block_terminated = true;
            }
            IrTerminator::Ret { value, span } => match (self.func.ret, value) {
                (IrType::Void, _) => {
                    let _ = writeln!(self.body, "  ret void");
                    self.block_terminated = true;
                }
                (IrType::Struct(sid), Some(vid)) => {
                    let (_, src) = self.scalar(*vid, span)?;
                    let sz = self.struct_def(sid, span)?.size;
                    if let Some(dst) = self.sret_ptr.clone() {
                        self.emit_memcpy(&dst, &src, sz);
                    }
                    let _ = writeln!(self.body, "  ret void");
                    self.block_terminated = true;
                }
                (IrType::Result(rid), Some(vid)) => {
                    let (_, src) = self.scalar(*vid, span)?;
                    let sz = self.result_def(rid, span)?.size;
                    if let Some(dst) = self.sret_ptr.clone() {
                        self.emit_memcpy(&dst, &src, sz);
                    }
                    let _ = writeln!(self.body, "  ret void");
                    self.block_terminated = true;
                }
                (IrType::Enum(eid), Some(vid)) => {
                    let (_, src) = self.scalar(*vid, span)?;
                    let sz = self.enum_def(eid, span)?.size;
                    if let Some(dst) = self.sret_ptr.clone() {
                        self.emit_memcpy(&dst, &src, sz);
                    }
                    let _ = writeln!(self.body, "  ret void");
                    self.block_terminated = true;
                }
                (IrType::Str | IrType::Slice, Some(vid)) => {
                    let (p, l) = self.pair(*vid, span)?;
                    let a0 = self.fresh();
                    let a1 = self.fresh();
                    let _ = writeln!(
                        self.body,
                        "  {a0} = insertvalue {{ ptr, i64 }} poison, ptr {p}, 0"
                    );
                    let _ = writeln!(
                        self.body,
                        "  {a1} = insertvalue {{ ptr, i64 }} {a0}, i64 {l}, 1"
                    );
                    let _ = writeln!(self.body, "  ret {{ ptr, i64 }} {a1}");
                    self.block_terminated = true;
                }
                (_, Some(vid)) => {
                    let (vty, v) = self.scalar(*vid, span)?;
                    let _ = writeln!(self.body, "  ret {vty} {v}");
                    self.block_terminated = true;
                }
                (_, None) => {
                    let rty = vex_ret_llvm_ty(self.func.ret);
                    if rty == "void" {
                        let _ = writeln!(self.body, "  ret void");
                    } else {
                        let _ = writeln!(self.body, "  ret {rty} zeroinitializer");
                    }
                    self.block_terminated = true;
                }
            },
            IrTerminator::Panic { code, msg, span } => {
                let code_s = self
                    .mod_emit
                    .ir
                    .strings()
                    .get(code.0 as usize)
                    .map_or("E0910", String::as_str)
                    .to_string();
                let msg_s = self
                    .mod_emit
                    .ir
                    .strings()
                    .get(msg.0 as usize)
                    .map_or("runtime panic", String::as_str)
                    .to_string();
                self.emit_panic_and_unreachable(&code_s, &msg_s, &msg_s, span);
            }
        }
        Ok(())
    }
}
