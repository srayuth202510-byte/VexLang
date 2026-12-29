//! โหมด `BackendMode::Object` ด้วย `cranelift-object` และตัว link C99 runtime shim สำหรับ `vex build`
//!
//! โมดูลนี้ปราศจาก `unsafe` โดยสิ้นเชิง (`#[forbid(unsafe_code)]`)

use cranelift_codegen::Context;
use cranelift_codegen::ir::{AbiParam, InstBuilder};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId as ClFuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use vex_diag::{Diagnostic, Lang, Severity};
use vex_ir::{IrModule, IrType, Verified};
use vex_sema::BuildProfile;

use crate::dwarf::{self, FuncLineInfo};
use crate::lower::{backend_err, find_main_func, lower_module};

/// C99 runtime shim สำหรับ native executable (`__vex_panic`, `__vex_dbg_*`, `__vex_str_eq`)
const C_RUNTIME_SHIM: &str = r#"#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef VEX_DEFAULT_LANG_TH
#define VEX_DEFAULT_LANG_TH 0
#endif

static int vex_use_thai(void) {
    const char *env = getenv("VEX_LANG");
    if (env != NULL) {
        if (strcmp(env, "th") == 0) return 1;
        if (strcmp(env, "en") == 0) return 0;
    }
    return VEX_DEFAULT_LANG_TH;
}

void __vex_panic(
    const uint8_t *code_ptr, uint64_t code_len,
    const uint8_t *msg_en_ptr, uint64_t msg_en_len,
    const uint8_t *msg_th_ptr, uint64_t msg_th_len,
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col,
    uint64_t byte_start, uint64_t byte_end
) {
    int th = vex_use_thai();
    const uint8_t *msg_ptr = th ? msg_th_ptr : msg_en_ptr;
    uint64_t msg_len = th ? msg_th_len : msg_en_len;
    fprintf(stderr, "error[%.*s]: %.*s\n  --> %.*s:%u:%u (bytes %llu..%llu)\n",
        (int)code_len, (const char *)code_ptr,
        (int)msg_len, (const char *)msg_ptr,
        (int)file_len, (const char *)file_ptr,
        (unsigned)line, (unsigned)col,
        (unsigned long long)byte_start, (unsigned long long)byte_end);
    fflush(stderr);
    exit(1);
}

uint8_t __vex_panicked(void) {
    return 0;
}

uint8_t __vex_str_eq(const uint8_t *p1, uint64_t l1, const uint8_t *p2, uint64_t l2) {
    if (l1 != l2) return 0;
    if (l1 == 0) return 1;
    if (p1 == NULL || p2 == NULL) return 0;
    return memcmp(p1, p2, (size_t)l1) == 0 ? 1 : 0;
}

static void vex_dbg_header(
    const uint8_t *file_ptr, uint64_t file_len,
    uint32_t line, uint32_t col,
    const uint8_t *label_ptr, uint64_t label_len
) {
    fprintf(stderr, "[%.*s:%u:%u] %.*s = ",
        (int)file_len, (const char *)file_ptr,
        (unsigned)line, (unsigned)col,
        (int)label_len, (const char *)label_ptr);
}

static void vex_dbg_footer(const uint8_t *ty_ptr, uint64_t ty_len) {
    fprintf(stderr, " (%.*s)\n", (int)ty_len, (const char *)ty_ptr);
    fflush(stderr);
}

void __vex_dbg_i64(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, int64_t val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "%lld", (long long)val);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_u64(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, uint64_t val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "%llu", (unsigned long long)val);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_f64(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, double val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "%g", val);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_bool(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, uint8_t val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "%s", val ? "true" : "false");
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_str(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl,
    const uint8_t *vp, uint64_t vl
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "\"%.*s\"", (int)vl, (const char *)vp);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_ptr(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl, uint64_t val
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "0x%llx", (unsigned long long)val);
    vex_dbg_footer(tp, tl);
}

void __vex_dbg_struct(
    const uint8_t *fp, uint64_t fl, uint32_t line, uint32_t col,
    const uint8_t *lp, uint64_t ll, const uint8_t *tp, uint64_t tl
) {
    vex_dbg_header(fp, fl, line, col, lp, ll);
    fprintf(stderr, "<struct>");
    vex_dbg_footer(tp, tl);
}
"#;

/// RAII guard สำหรับลบโฟลเดอร์ชั่วคราวหลัง link เสร็จ (หรือล้มเหลว)
struct TempDirGuard {
    path: PathBuf,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// สร้าง C-ABI entrypoint `main() -> i32` ที่เรียก `__vex_fn_<main_id>`
fn define_c_main_wrapper(
    module: &mut ObjectModule,
    vex_main_id: ClFuncId,
    vex_main_ret: IrType,
    ir: &IrModule<Verified>,
) -> Result<(), Box<Diagnostic>> {
    let mut sig = module.make_signature();
    sig.returns
        .push(AbiParam::new(cranelift_codegen::ir::types::I32));
    let wrapper_id = module
        .declare_function("main", Linkage::Export, &sig)
        .map_err(|e| {
            backend_err(
                ir.span(),
                format!("failed to declare C `main` wrapper: {e}"),
                format!("ประกาศ C `main` wrapper ไม่สำเร็จ: {e}"),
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

        let callee = module.declare_func_in_func(vex_main_id, builder.func);
        let call = builder.ins().call(callee, &[]);
        let exit_val = if vex_main_ret == IrType::I32 {
            let results = builder.inst_results(call);
            results[0]
        } else {
            builder.ins().iconst(cranelift_codegen::ir::types::I32, 0)
        };
        builder.ins().return_(&[exit_val]);
        builder.finalize();
    }

    module.define_function(wrapper_id, &mut ctx).map_err(|e| {
        backend_err(
            ir.span(),
            format!("failed to define C `main` wrapper: {e}"),
            format!("สร้าง C `main` wrapper ไม่สำเร็จ: {e}"),
        )
    })?;
    module.clear_context(&mut ctx);
    Ok(())
}

/// คอมไพล์ `IrModule<Verified>` เป็นไบต์ของ ELF object (`.o`) พร้อม `.debug_line`
pub(crate) fn compile_object(ir: &IrModule<Verified>) -> Result<Vec<u8>, Box<Diagnostic>> {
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
    // จำเป็นสำหรับ Linux linker ที่เปิด PIE โดยค่าเริ่มต้น
    flag_builder.set("is_pic", "true").map_err(|e| {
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

    let obj_builder = ObjectBuilder::new(
        isa,
        ir.package().to_string(),
        cranelift_module::default_libcall_names(),
    )
    .map_err(|e| {
        backend_err(
            ir.span(),
            format!("failed to create object builder: {e}"),
            format!("สร้าง object builder ไม่สำเร็จ: {e}"),
        )
    })?;
    let mut module = ObjectModule::new(obj_builder);

    type RawLineRecord = (ClFuncId, u32, String, Vec<(u32, u32)>);
    let mut raw_lines: Vec<RawLineRecord> = Vec::new();
    let func_ids = lower_module(
        &mut module,
        ir,
        false,
        |cl_id, ctx: &Context, file: &str| {
            if let Some(compiled) = ctx.compiled_code() {
                let code_len = u32::try_from(compiled.code_buffer().len()).unwrap_or(0);
                let mut entries = Vec::new();
                for loc in compiled.buffer.get_srclocs_sorted() {
                    let line = loc.loc.bits();
                    if line != 0 && line != u32::MAX {
                        entries.push((loc.start, line));
                    }
                }
                if !entries.is_empty() {
                    raw_lines.push((cl_id, code_len, file.to_string(), entries));
                }
            }
        },
    )?;

    let Some(&main_cl_id) = func_ids.get(&main_ir_id) else {
        return Err(backend_err(
            ir.span(),
            "internal error: lowered `main` function id missing",
            "ข้อผิดพลาดภายใน: ไม่พบ id ของฟังก์ชัน `main` หลังแปลง IR",
        ));
    };
    define_c_main_wrapper(&mut module, main_cl_id, main_ret, ir)?;

    let mut product = module.finish();
    let mut sym_lines: Vec<FuncLineInfo> = Vec::with_capacity(raw_lines.len());
    let mut seen_ids: BTreeMap<ClFuncId, ()> = BTreeMap::new();
    for (cl_id, code_len, file, entries) in raw_lines {
        if seen_ids.insert(cl_id, ()).is_some() {
            continue;
        }
        let symbol_id = product.function_symbol(cl_id);
        sym_lines.push(FuncLineInfo {
            symbol_id,
            code_len,
            file,
            entries,
        });
    }
    dwarf::emit_debug_line(&mut product.object, &sym_lines);

    product.emit().map_err(|e| {
        backend_err(
            ir.span(),
            format!("failed to emit object file: {e}"),
            format!("สร้างไบต์ของไฟล์ object ไม่สำเร็จ: {e}"),
        )
    })
}

/// สร้าง native executable ที่ `output_path` ด้วย `cc`
pub(crate) fn build_executable(
    ir: &IrModule<Verified>,
    output_path: &Path,
    lang: Lang,
) -> Result<(), Box<Diagnostic>> {
    let obj_bytes = compile_object(ir)?;

    let tmp_dir = std::env::temp_dir().join(format!(
        "vex_build_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| {
        Box::new(Diagnostic {
            code: "E0402",
            kind: "linker_failed",
            severity: Severity::Error,
            span: Some(ir.span().clone()),
            message_en: format!("failed to create temporary build directory: {e}"),
            message_th: format!("สร้างโฟลเดอร์ชั่วคราวสำหรับ link ไม่สำเร็จ: {e}"),
            suggested_edits: Vec::new(),
        })
    })?;
    let _guard = TempDirGuard {
        path: tmp_dir.clone(),
    };

    let obj_path = tmp_dir.join("module.o");
    let rt_path = tmp_dir.join("vex_rt.c");
    std::fs::write(&obj_path, &obj_bytes).map_err(|e| {
        Box::new(Diagnostic {
            code: "E0402",
            kind: "linker_failed",
            severity: Severity::Error,
            span: Some(ir.span().clone()),
            message_en: format!("failed to write object file: {e}"),
            message_th: format!("เขียนไฟล์ object ชั่วคราวไม่สำเร็จ: {e}"),
            suggested_edits: Vec::new(),
        })
    })?;
    std::fs::write(&rt_path, C_RUNTIME_SHIM).map_err(|e| {
        Box::new(Diagnostic {
            code: "E0402",
            kind: "linker_failed",
            severity: Severity::Error,
            span: Some(ir.span().clone()),
            message_en: format!("failed to write runtime shim: {e}"),
            message_th: format!("เขียนไฟล์ runtime shim ไม่สำเร็จ: {e}"),
            suggested_edits: Vec::new(),
        })
    })?;

    let default_th = if lang == Lang::Th { "1" } else { "0" };
    let output = Command::new("cc")
        .arg("-g")
        .arg("-std=c99")
        .arg(format!("-DVEX_DEFAULT_LANG_TH={default_th}"))
        .arg(&obj_path)
        .arg(&rt_path)
        .arg("-o")
        .arg(output_path)
        .output()
        .map_err(|e| {
            Box::new(Diagnostic {
                code: "E0402",
                kind: "linker_failed",
                severity: Severity::Error,
                span: Some(ir.span().clone()),
                message_en: format!("failed to invoke linker `cc`: {e}"),
                message_th: format!("เรียก linker `cc` ไม่สำเร็จ: {e}"),
                suggested_edits: Vec::new(),
            })
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Box::new(Diagnostic {
            code: "E0402",
            kind: "linker_failed",
            severity: Severity::Error,
            span: Some(ir.span().clone()),
            message_en: format!("linker `cc` failed: {}", stderr.trim()),
            message_th: format!("linker `cc` ทำงานล้มเหลว: {}", stderr.trim()),
            suggested_edits: Vec::new(),
        }));
    }
    Ok(())
}
