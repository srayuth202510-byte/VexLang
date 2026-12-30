//! โหมด `BackendMode::Object` ด้วย `cranelift-object` และตัว link C99 runtime shim สำหรับ `vex build`
//!
//! โมดูลนี้ปราศจาก `unsafe` โดยสิ้นเชิง (`#[forbid(unsafe_code)]`)

use cranelift_codegen::Context;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_module::{FuncId as ClFuncId, Linkage};
use cranelift_object::{ObjectBuilder, ObjectModule};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use vex_diag::{Diagnostic, Lang, Severity};
use vex_ir::{IrModule, Verified};
use vex_sema::BuildProfile;

use crate::dwarf::{self, FuncLineInfo};
use crate::lower::{backend_err, define_entry_wrapper, find_main_func, lower_module};

/// `main` ของโปรแกรม; อยู่ในไลบรารีไม่ได้เพราะตัว `vex` ลิงก์ไลบรารีเดียวกันและมี `main` ของตัวเอง
const C_RUNTIME_SHIM: &str = r#"#include <stdint.h>
extern int32_t __vex_entry(void);
extern int __vex_rt_main(int argc, char **argv, uint8_t build_thai, int32_t (*entry)(void));
int main(int argc, char **argv) {
    return __vex_rt_main(argc, argv, VEX_DEFAULT_LANG_TH, __vex_entry);
}
"#;

/// RAII guard สำหรับลบโฟลเดอร์ชั่วคราวหลัง link เสร็จ (หรือล้มเหลว)
struct TempDirGuard {
    path: PathBuf,
}

impl Drop for TempDirGuard {
    /// ลบทั้งโฟลเดอร์ชั่วคราวเมื่อ `TempDirGuard` ออกจากขอบเขต
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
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

    /// บันทึกตำแหน่งบรรทัดของฟังก์ชันหนึ่งตัว (`func_id`, `symbol_len`, `file`, รายการ `(offset, line)`) สำหรับ DWARF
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
    let _ = define_entry_wrapper(
        &mut module,
        // `main` ตัวจริงอยู่ใน C shim เพื่อรับ argc/argv ให้ `os.args()`
        "__vex_entry",
        Linkage::Export,
        main_cl_id,
        main_ret,
        ir,
    )?;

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
    let lib_path = tmp_dir.join("libvexrt.a");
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
    std::fs::write(&lib_path, crate::runtime::STATIC_LIB)
        .and_then(|()| std::fs::write(&rt_path, C_RUNTIME_SHIM))
        .map_err(|e| {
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
        .arg(&lib_path)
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
