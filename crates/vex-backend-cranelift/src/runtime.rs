//! ตัวช่วย runtime สำหรับ `cranelift-jit` (`__vex_panic`, `__vex_panicked`, `__vex_dbg_*`, `__vex_str_eq`)
//!
//! เก็บสถานะ panic ไว้ใน `thread_local!` เพื่อไม่ให้ unwind ข้ามเฟรม JIT (ปราศจาก UB และปลอดภัยเมื่อรันเทสต์ขนาน)

use std::cell::RefCell;
use std::io::Write;
use vex_diag::{Diagnostic, Severity, Span};

thread_local! {
    static LAST_PANIC: RefCell<Option<Diagnostic>> = const { RefCell::new(None) };
}

/// ล้างสถานะ panic ก่อนเริ่มเรียก `main` ในรอบใหม่
pub(crate) fn clear_panic() {
    LAST_PANIC.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

/// ดึง `Diagnostic` ของ panic ล่าสุดออก (ถ้ามี)
pub(crate) fn take_panic() -> Option<Diagnostic> {
    LAST_PANIC.with(|slot| slot.borrow_mut().take())
}

/// แปลงคู่ `(ptr, len)` จาก rodata ที่ JIT สร้างให้เป็น `&str`
///
/// # Safety
/// ผู้เรียกต้องรับประกันว่า `ptr` ชี้ไปยังหน่วยความจำที่อ่านได้อย่างน้อย `len` ไบต์และมีอายุตลอดการเรียก
unsafe fn slice_str<'a>(ptr: *const u8, len: u64) -> &'a str {
    if ptr.is_null() || len == 0 {
        return "";
    }
    let byte_len = usize::try_from(len).unwrap_or(0);
    // SAFETY: ผู้เรียกตรวจเงื่อนไข pointer และความยาวจาก rodata ที่โมดูลนี้สร้างเองแล้ว
    let bytes = unsafe { std::slice::from_raw_parts(ptr, byte_len) };
    std::str::from_utf8(bytes).unwrap_or("<invalid-utf8>")
}

/// ตรวจว่าเกิด runtime panic ในเฟรมที่เพิ่งเรียกหรือไม่ (`1` = panic, `0` = ปกติ)
pub(crate) extern "C" fn vex_panicked() -> u8 {
    LAST_PANIC.with(|slot| u8::from(slot.borrow().is_some()))
}

/// บันทึก runtime panic พร้อม `Span` จริงจากซอร์สโค้ดลง `LAST_PANIC`
pub(crate) extern "C" fn vex_panic_jit(
    _code_ptr: *const u8,
    _code_len: u64,
    msg_en_ptr: *const u8,
    msg_en_len: u64,
    msg_th_ptr: *const u8,
    msg_th_len: u64,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    byte_start: u64,
    byte_end: u64,
) {
    // SAFETY: ข้อความ error และชื่อไฟล์ทั้งหมดมาจาก static rodata ที่ Cranelift emit ในโมดูลเดียวกัน
    let (msg_en, msg_th, file) = unsafe {
        (
            slice_str(msg_en_ptr, msg_en_len),
            slice_str(msg_th_ptr, msg_th_len),
            slice_str(file_ptr, file_len),
        )
    };
    let diag = Diagnostic {
        code: "E0910",
        kind: "runtime_panic",
        severity: Severity::Error,
        span: Some(Span {
            file: file.to_string(),
            line,
            col,
            byte_start: usize::try_from(byte_start).unwrap_or(0),
            byte_end: usize::try_from(byte_end).unwrap_or(0),
        }),
        message_en: msg_en.to_string(),
        message_th: msg_th.to_string(),
        suggested_edits: Vec::new(),
    };
    LAST_PANIC.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            *guard = Some(diag);
        }
    });
}

/// เปรียบเทียบเนื้อหาไบต์ของ `str` สองค่า (`1` = เท่ากัน, `0` = ไม่เท่ากัน)
pub(crate) extern "C" fn vex_str_eq(p1: *const u8, l1: u64, p2: *const u8, l2: u64) -> u8 {
    if l1 != l2 {
        return 0;
    }
    if l1 == 0 {
        return 1;
    }
    if p1.is_null() || p2.is_null() {
        return 0;
    }
    let len = usize::try_from(l1).unwrap_or(0);
    // SAFETY: pointer และ length มาจาก `IrType::Str` ที่มีอายุอย่างน้อยตลอดการเปรียบเทียบนี้
    let (b1, b2) = unsafe {
        (
            std::slice::from_raw_parts(p1, len),
            std::slice::from_raw_parts(p2, len),
        )
    };
    u8::from(b1 == b2)
}

/// ข้อมูลตำแหน่งซอร์สของจุดเรียก `dbg(...)` ที่ส่งจากโค้ด JIT
struct DbgSite {
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    label_ptr: *const u8,
    label_len: u64,
    ty_ptr: *const u8,
    ty_len: u64,
}

fn write_dbg_line(site: DbgSite, val_display: &str) {
    // SAFETY: ชื่อไฟล์ ป้ายนิพจน์ และชื่อชนิดมาจาก static rodata ที่โมดูลนี้สร้างเอง
    let (file, label, ty_name) = unsafe {
        (
            slice_str(site.file_ptr, site.file_len),
            slice_str(site.label_ptr, site.label_len),
            slice_str(site.ty_ptr, site.ty_len),
        )
    };
    let mut stderr = std::io::stderr();
    let _ = writeln!(
        stderr,
        "[{file}:{}:{}] {label} = {val_display} ({ty_name})",
        site.line, site.col
    );
    let _ = stderr.flush();
}

pub(crate) extern "C" fn vex_dbg_i64(
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    label_ptr: *const u8,
    label_len: u64,
    ty_ptr: *const u8,
    ty_len: u64,
    val: i64,
) {
    write_dbg_line(
        DbgSite {
            file_ptr,
            file_len,
            line,
            col,
            label_ptr,
            label_len,
            ty_ptr,
            ty_len,
        },
        &val.to_string(),
    );
}

pub(crate) extern "C" fn vex_dbg_u64(
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    label_ptr: *const u8,
    label_len: u64,
    ty_ptr: *const u8,
    ty_len: u64,
    val: u64,
) {
    write_dbg_line(
        DbgSite {
            file_ptr,
            file_len,
            line,
            col,
            label_ptr,
            label_len,
            ty_ptr,
            ty_len,
        },
        &val.to_string(),
    );
}

pub(crate) extern "C" fn vex_dbg_f64(
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    label_ptr: *const u8,
    label_len: u64,
    ty_ptr: *const u8,
    ty_len: u64,
    val: f64,
) {
    write_dbg_line(
        DbgSite {
            file_ptr,
            file_len,
            line,
            col,
            label_ptr,
            label_len,
            ty_ptr,
            ty_len,
        },
        &format!("{val}"),
    );
}

pub(crate) extern "C" fn vex_dbg_bool(
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    label_ptr: *const u8,
    label_len: u64,
    ty_ptr: *const u8,
    ty_len: u64,
    val: u8,
) {
    let text = if val != 0 { "true" } else { "false" };
    write_dbg_line(
        DbgSite {
            file_ptr,
            file_len,
            line,
            col,
            label_ptr,
            label_len,
            ty_ptr,
            ty_len,
        },
        text,
    );
}

pub(crate) extern "C" fn vex_dbg_str(
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    label_ptr: *const u8,
    label_len: u64,
    ty_ptr: *const u8,
    ty_len: u64,
    val_ptr: *const u8,
    val_len: u64,
) {
    // SAFETY: pointer และ length มาจากค่า `IrType::Str` ที่ยังคงมีชีวิตในเฟรมผู้เรียก
    let val = unsafe { slice_str(val_ptr, val_len) };
    write_dbg_line(
        DbgSite {
            file_ptr,
            file_len,
            line,
            col,
            label_ptr,
            label_len,
            ty_ptr,
            ty_len,
        },
        &format!("\"{val}\""),
    );
}

pub(crate) extern "C" fn vex_dbg_ptr(
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    label_ptr: *const u8,
    label_len: u64,
    ty_ptr: *const u8,
    ty_len: u64,
    val: u64,
) {
    write_dbg_line(
        DbgSite {
            file_ptr,
            file_len,
            line,
            col,
            label_ptr,
            label_len,
            ty_ptr,
            ty_len,
        },
        &format!("0x{val:x}"),
    );
}

pub(crate) extern "C" fn vex_dbg_struct(
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    label_ptr: *const u8,
    label_len: u64,
    ty_ptr: *const u8,
    ty_len: u64,
) {
    write_dbg_line(
        DbgSite {
            file_ptr,
            file_len,
            line,
            col,
            label_ptr,
            label_len,
            ty_ptr,
            ty_len,
        },
        "<struct>",
    );
}
