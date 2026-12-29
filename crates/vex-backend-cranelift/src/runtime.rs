//! ตัวช่วย runtime สำหรับ `cranelift-jit` (`__vex_panic`, `__vex_panicked`, `__vex_dbg_*`, `__vex_str_eq`)
//!
//! เก็บสถานะ panic ไว้ใน `thread_local!` เพื่อไม่ให้ unwind ข้ามเฟรม JIT (ปราศจาก UB และปลอดภัยเมื่อรันเทสต์ขนาน)

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::sync::atomic::{Ordering, compiler_fence};
use vex_diag::{Diagnostic, Severity, Span, escape_json_str};

/// ขนาดคงที่ของ Error Return Trace ring buffer (zero heap allocation, `D-013`)
const MAX_ERR_TRACE_FRAMES: usize = 16;

#[derive(Clone, Copy)]
struct ErrTraceFrame {
    file_ptr: usize,
    file_len: u64,
    line: u32,
    col: u32,
    /// `0` = จุดกำเนิด `Err(...)`, `1` = จุดส่งต่อ `?`
    kind: u8,
}

impl ErrTraceFrame {
    const fn empty() -> Self {
        Self {
            file_ptr: 0,
            file_len: 0,
            line: 0,
            col: 0,
            kind: 0,
        }
    }
}

struct ErrTraceBuffer {
    frames: [ErrTraceFrame; MAX_ERR_TRACE_FRAMES],
    head: usize,
    len: usize,
    dropped: u32,
}

impl ErrTraceBuffer {
    const fn new() -> Self {
        Self {
            frames: [ErrTraceFrame::empty(); MAX_ERR_TRACE_FRAMES],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }
}

thread_local! {
    static LAST_PANIC: RefCell<Option<Diagnostic>> = const { RefCell::new(None) };
    static ERR_TRACE: RefCell<ErrTraceBuffer> = const { RefCell::new(ErrTraceBuffer::new()) };
    static TRACE_ARENA: Cell<bool> = const { Cell::new(false) };
    static ACTIVE_ARENAS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// ล้าง Error Return Trace ring buffer ก่อนรันรอบใหม่
pub(crate) fn clear_err_trace() {
    ERR_TRACE.with(|slot| {
        let mut buf = slot.borrow_mut();
        buf.head = 0;
        buf.len = 0;
        buf.dropped = 0;
    });
}

/// callback สำหรับโค้ด JIT เมื่อเริ่มสร้าง `Err(...)`
pub(crate) extern "C" fn vex_err_trace_clear_jit() {
    clear_err_trace();
}

/// บันทึกตำแหน่ง `(file, line, col)` ลง fixed ring buffer (ห้ามเก็บ payload ตาม `INH-002`)
pub(crate) extern "C" fn vex_err_trace_push_jit(
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    kind: u8,
) {
    ERR_TRACE.with(|slot| {
        let mut buf = slot.borrow_mut();
        let frame = ErrTraceFrame {
            file_ptr: file_ptr as usize,
            file_len,
            line,
            col,
            kind,
        };
        if buf.len < MAX_ERR_TRACE_FRAMES {
            let idx = (buf.head + buf.len) % MAX_ERR_TRACE_FRAMES;
            buf.frames[idx] = frame;
            buf.len += 1;
        } else {
            let head = buf.head;
            buf.frames[head] = frame;
            buf.head = (head + 1) % MAX_ERR_TRACE_FRAMES;
            buf.dropped = buf.dropped.saturating_add(1);
        }
    });
}

/// พิมพ์ Error Return Trace จาก ring buffer ออก `stderr` (ไม่เก็บ/ไม่พิมพ์ payload ของ `Err`)
pub(crate) extern "C" fn vex_err_trace_report_jit() {
    ERR_TRACE.with(|slot| {
        let buf = slot.borrow();
        let mut stderr = std::io::stderr();
        let _ = writeln!(stderr, "error[E0910]: unhandled `Err` returned from `main`");
        if buf.dropped > 0 {
            let _ = writeln!(stderr, "  ... ({} older frames dropped)", buf.dropped);
        }
        for i in 0..buf.len {
            let frame = buf.frames[(buf.head + i) % MAX_ERR_TRACE_FRAMES];
            // SAFETY: file_ptr/file_len มาจาก static rodata ที่ Cranelift emit ไว้ใน JITModule ที่ยังมีชีวิต
            let file = unsafe { slice_str(frame.file_ptr as *const u8, frame.file_len) };
            let label = if frame.kind == 0 { "Err" } else { "?" };
            let _ = writeln!(stderr, "  at {file}:{}:{} ({label})", frame.line, frame.col);
        }
        let _ = stderr.flush();
    });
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

/// โครงสร้างข้อมูลภายในของ `@arena` ฝั่ง JIT (ไม่เก็บ/ไม่ log payload ตาม `INH-002`)
struct JitArena {
    buf: Vec<u8>,
    cap: u64,
    used: u64,
    peak: u64,
    region_id: u32,
    zero_on_free: bool,
}

struct ArenaTraceMeta<'a> {
    event: &'static str,
    region_id: u32,
    file: &'a str,
    line: u32,
    col: u32,
    cap: u64,
    used: u64,
    peak: u64,
    zero_on_free: bool,
}

/// เปิด/ปิดการพิมพ์ metadata JSON ของ `@arena` ออก `stderr`
pub(crate) fn set_trace_arena(enabled: bool) {
    TRACE_ARENA.with(|flag| flag.set(enabled));
}

fn emit_arena_trace(meta: ArenaTraceMeta<'_>) {
    if !TRACE_ARENA.with(Cell::get) {
        return;
    }
    let mut stderr = std::io::stderr();
    let _ = writeln!(
        stderr,
        "{{\"event\":\"{}\",\"region_id\":{},\"file\":\"{}\",\"line\":{},\"col\":{},\"capacity_bytes\":{},\"used_bytes\":{},\"peak_bytes\":{},\"zero_on_free\":{}}}",
        meta.event,
        meta.region_id,
        escape_json_str(meta.file),
        meta.line,
        meta.col,
        meta.cap,
        meta.used,
        meta.peak,
        meta.zero_on_free,
    );
    let _ = stderr.flush();
}

fn volatile_zero_wipe(buf: &mut [u8], len: usize) {
    let end = len.min(buf.len());
    for byte in &mut buf[..end] {
        // SAFETY: `byte` เป็น `&mut u8` ที่ถูกต้องและอยู่ในขอบเขตของ `buf`
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

fn align_up_u64(off: u64, align: u64) -> Option<u64> {
    let a = align.max(1);
    let rem = off % a;
    if rem == 0 {
        Some(off)
    } else {
        off.checked_add(a - rem)
    }
}

/// ล้างและคืน `@arena` ที่ยังค้างอยู่กรณี runtime panic ข้ามคำสั่ง `ArenaExit`
pub(crate) fn cleanup_leaked_arenas() {
    let pending: Vec<usize> = ACTIVE_ARENAS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    for raw in pending {
        // SAFETY: pointer มาจาก `Box::into_raw(Box::new(JitArena { ... }))` และยังไม่ถูกคืน
        let mut arena = unsafe { Box::from_raw(raw as *mut JitArena) };
        if arena.zero_on_free {
            let peak = usize::try_from(arena.peak).unwrap_or(arena.buf.len());
            volatile_zero_wipe(&mut arena.buf, peak);
        }
    }
}

/// เปิดขอบเขต `@arena(cap[, zero_on_free])` ฝั่ง JIT
pub(crate) extern "C" fn vex_arena_enter_jit(
    region_id: u32,
    cap: u64,
    zero_on_free: u8,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) -> *mut u8 {
    let alloc_cap = usize::try_from(cap.max(1)).unwrap_or(usize::MAX);
    let mut buf = Vec::new();
    if buf.try_reserve_exact(alloc_cap).is_err() {
        return std::ptr::null_mut();
    }
    buf.resize(alloc_cap, 0);

    let zof = zero_on_free != 0;
    let arena = Box::new(JitArena {
        buf,
        cap,
        used: 0,
        peak: 0,
        region_id,
        zero_on_free: zof,
    });
    let raw = Box::into_raw(arena);
    ACTIVE_ARENAS.with(|slot| slot.borrow_mut().push(raw as usize));

    // SAFETY: `file_ptr`/`file_len` มาจาก static rodata ที่โมดูล JIT ยังมีชีวิตอยู่
    let file = unsafe { slice_str(file_ptr, file_len) };
    emit_arena_trace(ArenaTraceMeta {
        event: "arena_enter",
        region_id,
        file,
        line,
        col,
        cap,
        used: 0,
        peak: 0,
        zero_on_free: zof,
    });
    raw.cast::<u8>()
}

/// จองหน่วยความจำ `count * elem_size` แบบจัดแนวภายใน `@arena` (คืน null เมื่อเกินความจุ)
pub(crate) extern "C" fn vex_arena_alloc_jit(
    handle: *mut u8,
    count: u64,
    elem_size: u64,
    elem_align: u64,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) -> *mut u8 {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `handle` มาจาก `vex_arena_enter_jit` ที่ยังไม่ถูกปิดใน scope เดียวกัน
    let arena = unsafe { &mut *handle.cast::<JitArena>() };
    let Some(total) = count.checked_mul(elem_size) else {
        return std::ptr::null_mut();
    };
    let Some(start) = align_up_u64(arena.used, elem_align) else {
        return std::ptr::null_mut();
    };
    let Some(end) = start.checked_add(total) else {
        return std::ptr::null_mut();
    };
    if end > arena.cap {
        return std::ptr::null_mut();
    }
    arena.used = end;
    if end > arena.peak {
        arena.peak = end;
    }

    // SAFETY: `file_ptr`/`file_len` มาจาก static rodata ที่โมดูล JIT ยังมีชีวิตอยู่
    let file = unsafe { slice_str(file_ptr, file_len) };
    emit_arena_trace(ArenaTraceMeta {
        event: "arena_alloc",
        region_id: arena.region_id,
        file,
        line,
        col,
        cap: arena.cap,
        used: arena.used,
        peak: arena.peak,
        zero_on_free: arena.zero_on_free,
    });

    let start_idx = usize::try_from(start).unwrap_or(0);
    // SAFETY: ตรวจ `end <= arena.cap` และ `arena.buf.len() == max(cap, 1)` แล้ว
    unsafe { arena.buf.as_mut_ptr().add(start_idx) }
}

/// คัดลอก `str` ลง `@arena` (ไม่ log เนื้อหาสตริงตาม `INH-002`)
pub(crate) extern "C" fn vex_arena_copy_str_jit(
    handle: *mut u8,
    src_ptr: *const u8,
    src_len: u64,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) -> *mut u8 {
    let Some(needed) = src_len.checked_add(1) else {
        return std::ptr::null_mut();
    };
    let dst = vex_arena_alloc_jit(handle, needed, 1, 1, file_ptr, file_len, line, col);
    if dst.is_null() {
        return std::ptr::null_mut();
    }
    let copy_len = usize::try_from(src_len).unwrap_or(0);
    if !src_ptr.is_null() && copy_len > 0 {
        // SAFETY: `dst` มีพื้นที่อย่างน้อย `copy_len + 1` ไบต์และไม่ซ้อนกับ `src_ptr`
        unsafe {
            std::ptr::copy_nonoverlapping(src_ptr, dst, copy_len);
        }
    }
    // SAFETY: จอง `needed = src_len + 1` ไบต์ไว้แล้วจึงเขียน NUL terminator ได้ปลอดภัย
    unsafe {
        *dst.add(copy_len) = 0;
    }
    dst
}

/// ปิดขอบเขต `@arena` พร้อม volatile zero-wipe เมื่อ `zero_on_free != 0`
pub(crate) extern "C" fn vex_arena_exit_jit(
    handle: *mut u8,
    region_id: u32,
    zero_on_free: u8,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) {
    if handle.is_null() {
        return;
    }
    let raw = handle.cast::<JitArena>();
    ACTIVE_ARENAS.with(|slot| {
        let mut list = slot.borrow_mut();
        if let Some(pos) = list.iter().position(|&p| p == raw as usize) {
            let _ = list.swap_remove(pos);
        }
    });

    // SAFETY: ลบออกจาก `ACTIVE_ARENAS` แล้วและ `handle` มาจาก `Box::into_raw` ใน `vex_arena_enter_jit`
    let mut arena = unsafe { Box::from_raw(raw) };
    // SAFETY: `file_ptr`/`file_len` มาจาก static rodata ที่โมดูล JIT ยังมีชีวิตอยู่
    let file = unsafe { slice_str(file_ptr, file_len) };
    let zof = zero_on_free != 0;
    if zof {
        let peak = usize::try_from(arena.peak).unwrap_or(arena.buf.len());
        volatile_zero_wipe(&mut arena.buf, peak);
        emit_arena_trace(ArenaTraceMeta {
            event: "arena_zero_wipe",
            region_id,
            file,
            line,
            col,
            cap: arena.cap,
            used: arena.used,
            peak: arena.peak,
            zero_on_free: true,
        });
    }
    emit_arena_trace(ArenaTraceMeta {
        event: "arena_free",
        region_id,
        file,
        line,
        col,
        cap: arena.cap,
        used: arena.used,
        peak: arena.peak,
        zero_on_free: zof,
    });
}
