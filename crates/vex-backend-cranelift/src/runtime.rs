//! ตัวช่วย runtime สำหรับ `cranelift-jit` (`__vex_panic`, `__vex_panicked`, `__vex_dbg_*`, `__vex_str_eq`)
//!
//! เก็บสถานะ panic ไว้ใน `thread_local!` เพื่อไม่ให้ unwind ข้ามเฟรม JIT (ปราศจาก UB และปลอดภัยเมื่อรันเทสต์ขนาน)

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::sync::atomic::{Ordering, compiler_fence};
use vex_diag::{Diagnostic, Severity, Span, escape_json_str};

/// ขนาดคงที่ของ Error Return Trace buffer (zero heap allocation, `D-013`, `BUG-005`)
/// แบ่งเป็น 1 slot ปักหมุดจุดกำเนิด `Err(...)` + 15 slots ring buffer สำหรับจุดส่งต่อ `?`
const MAX_ERR_TRACE_FRAMES: usize = 16;
const MAX_PROP_FRAMES: usize = MAX_ERR_TRACE_FRAMES - 1;

/// ขนาดคงที่ของ IR Execution Trace ring buffer (`D-021`, `INH-002`)
pub const TRACE_RING_CAPACITY: usize = 256;

/// หนึ่ง event ของ IR-level execution trace (metadata เท่านั้น ห้ามมี payload ตาม `INH-002`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceEventRecord {
    pub kind: &'static str,
    pub function: String,
    pub block: u32,
    pub file: String,
    pub line: u32,
    pub col: u32,
}

/// ผลลัพธ์ของ IR-level execution trace หลังจบการรัน
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionTrace {
    pub events: Vec<TraceEventRecord>,
    pub dropped: u64,
}

#[derive(Clone, Copy)]
/// ช่องเก็บ trace event 1 รายการใน fixed ring buffer (metadata เท่านั้นตาม `INH-002`)
struct TraceSlot {
    kind: u8,
    func_ptr: usize,
    func_len: u64,
    block_id: u32,
    file_ptr: usize,
    file_len: u64,
    line: u32,
    col: u32,
}

impl TraceSlot {
    /// สร้างช่อง trace ว่างสำหรับเริ่มต้น buffer
    const fn empty() -> Self {
        Self {
            kind: 0,
            func_ptr: 0,
            func_len: 0,
            block_id: 0,
            file_ptr: 0,
            file_len: 0,
            line: 0,
            col: 0,
        }
    }
}

/// Thread-local bounded ring buffer ขนาด 256 รายการสำหรับ IR-level execution trace (`D-021`)
struct TraceRingBuffer {
    slots: [TraceSlot; TRACE_RING_CAPACITY],
    head: usize,
    len: usize,
    dropped: u64,
}

impl TraceRingBuffer {
    /// สร้าง ring buffer ว่างที่ยังไม่เคยมี event ถูกทิ้ง
    const fn new() -> Self {
        Self {
            slots: [TraceSlot::empty(); TRACE_RING_CAPACITY],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }
}

#[derive(Clone, Copy)]
/// เฟรมตำแหน่งของจุดสร้าง `Err` หรือจุดส่งต่อ `?` (ไม่เก็บ payload ตาม `INH-002`)
struct ErrTraceFrame {
    file_ptr: usize,
    file_len: u64,
    line: u32,
    col: u32,
    /// `0` = จุดกำเนิด `Err(...)`, `1` = จุดส่งต่อ `?`
    kind: u8,
}

impl ErrTraceFrame {
    /// สร้างเฟรมว่างสำหรับเริ่มต้น `ErrTraceBuffer`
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

/// Fixed stack/TLS ring buffer 16 เฟรม: ปักหมุด `origin` (`Err`) ไว้ที่ slot 0 และเก็บเฟรม `?` ล่าสุด 15 ช่อง (`BUG-005`)
struct ErrTraceBuffer {
    has_origin: bool,
    origin: ErrTraceFrame,
    prop_frames: [ErrTraceFrame; MAX_PROP_FRAMES],
    prop_head: usize,
    prop_len: usize,
    dropped: u32,
}

impl ErrTraceBuffer {
    /// สร้าง `ErrTraceBuffer` ว่าง
    const fn new() -> Self {
        Self {
            has_origin: false,
            origin: ErrTraceFrame::empty(),
            prop_frames: [ErrTraceFrame::empty(); MAX_PROP_FRAMES],
            prop_head: 0,
            prop_len: 0,
            dropped: 0,
        }
    }
}

thread_local! {
    static LAST_PANIC: RefCell<Option<Diagnostic>> = const { RefCell::new(None) };
    static LAST_TEST_FAILURE: RefCell<Option<TestFailure>> = const { RefCell::new(None) };
    static ERR_TRACE: RefCell<ErrTraceBuffer> = const { RefCell::new(ErrTraceBuffer::new()) };
    static EXEC_TRACE: RefCell<TraceRingBuffer> = const { RefCell::new(TraceRingBuffer::new()) };
    static TRACE_ARENA: Cell<bool> = const { Cell::new(false) };
    static ACTIVE_ARENAS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_SLOTMAPS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_VECS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_MAPS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static ALLOCATED_STRS: RefCell<Vec<Box<[u8]>>> = const { RefCell::new(Vec::new()) };
    static ALLOCATED_SLICE_BUFS: RefCell<Vec<Box<[u64]>>> = const { RefCell::new(Vec::new()) };
    static VIRTUAL_CLOCK_MODE: Cell<bool> = const { Cell::new(false) };
    static VIRTUAL_CLOCK_MS: Cell<u64> = const { Cell::new(0) };
    static IN_TEST_RUNNER: Cell<bool> = const { Cell::new(false) };
}

/// ข้อมูลความล้มเหลวของเทสต์จาก `t.Fail(msg)` หรือ `t.Assert(cond, msg)`
pub(crate) struct TestFailure {
    pub message: String,
    pub file: String,
    pub line: u32,
    pub col: u32,
}

/// ล้างสถานะ test failure ก่อนรันเทสต์ใหม่
pub(crate) fn clear_test_failure() {
    LAST_TEST_FAILURE.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

/// ดึง `TestFailure` ล่าสุด (ถ้ามี)
pub(crate) fn take_test_failure() -> Option<TestFailure> {
    LAST_TEST_FAILURE.with(|slot| slot.borrow_mut().take())
}

/// คืนภาพรวม Error Return Trace เป็นข้อความ metadata (ห้ามมี payload ตาม `INH-002`)
pub(crate) fn snapshot_err_trace() -> Vec<String> {
    ERR_TRACE.with(|slot| {
        let buf = slot.borrow();
        let cap = usize::from(buf.has_origin) + usize::from(buf.dropped > 0) + buf.prop_len;
        let mut out = Vec::with_capacity(cap);
        if buf.has_origin {
            let frame = buf.origin;
            // SAFETY: file_ptr/file_len มาจาก static rodata ที่ Cranelift emit ไว้ใน JITModule ที่ยังมีชีวิต
            let file = unsafe { slice_str(frame.file_ptr as *const u8, frame.file_len) };
            out.push(format!("{file}:{}:{} (Err)", frame.line, frame.col));
        }
        if buf.dropped > 0 {
            out.push(format!("... ({} older frames dropped)", buf.dropped));
        }
        for i in 0..buf.prop_len {
            let frame = buf.prop_frames[(buf.prop_head + i) % MAX_PROP_FRAMES];
            // SAFETY: file_ptr/file_len มาจาก static rodata ที่ Cranelift emit ไว้ใน JITModule ที่ยังมีชีวิต
            let file = unsafe { slice_str(frame.file_ptr as *const u8, frame.file_len) };
            let label = if frame.kind == 0 { "Err" } else { "?" };
            out.push(format!("{file}:{}:{} ({label})", frame.line, frame.col));
        }
        out
    })
}

/// callback สำหรับ `t.Fail(msg)` และ `t.Assert(cond, msg)` ฝั่ง JIT
pub(crate) extern "C" fn vex_test_fail_jit(
    msg_ptr: *const u8,
    msg_len: u64,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) {
    // SAFETY: msg/file มาจากสตริงที่ยัง live ระหว่างการเรียกและ static rodata ใน JITModule
    let (msg, file) = unsafe { (slice_str(msg_ptr, msg_len), slice_str(file_ptr, file_len)) };
    LAST_TEST_FAILURE.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            *guard = Some(TestFailure {
                message: msg.to_string(),
                file: file.to_string(),
                line,
                col,
            });
        }
    });
}

/// ล้าง Error Return Trace ring buffer ก่อนรันรอบใหม่
pub(crate) fn clear_err_trace() {
    ERR_TRACE.with(|slot| {
        let mut buf = slot.borrow_mut();
        buf.has_origin = false;
        buf.prop_head = 0;
        buf.prop_len = 0;
        buf.dropped = 0;
    });
}

/// ล้าง IR Execution Trace ring buffer ก่อนรันรอบใหม่ (`D-021`)
pub(crate) fn clear_exec_trace() {
    EXEC_TRACE.with(|slot| {
        let mut buf = slot.borrow_mut();
        buf.head = 0;
        buf.len = 0;
        buf.dropped = 0;
    });
}

/// callback ฝั่ง JIT สำหรับบันทึก IR `TraceEvent` ลง fixed 256-slot ring buffer (zero alloc ต่อ event)
#[allow(clippy::too_many_arguments)]
pub(crate) extern "C" fn vex_trace_event_jit(
    kind: u8,
    func_ptr: *const u8,
    func_len: u64,
    block_id: u32,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) {
    let entry = TraceSlot {
        kind,
        func_ptr: func_ptr as usize,
        func_len,
        block_id,
        file_ptr: file_ptr as usize,
        file_len,
        line,
        col,
    };
    EXEC_TRACE.with(|slot| {
        let mut buf = slot.borrow_mut();
        if buf.len < TRACE_RING_CAPACITY {
            let idx = (buf.head + buf.len) % TRACE_RING_CAPACITY;
            buf.slots[idx] = entry;
            buf.len += 1;
        } else {
            let idx = buf.head;
            buf.slots[idx] = entry;
            buf.head = (buf.head + 1) % TRACE_RING_CAPACITY;
            buf.dropped = buf.dropped.saturating_add(1);
        }
    });
}

/// ดึง snapshot ของ IR Execution Trace (ต้องเรียกก่อน drop `JITModule` เพื่อให้ rodata pointers ยังมีชีวิต)
pub(crate) fn snapshot_exec_trace() -> ExecutionTrace {
    EXEC_TRACE.with(|slot| {
        let buf = slot.borrow();
        let mut events = Vec::with_capacity(buf.len);
        for i in 0..buf.len {
            let ev = buf.slots[(buf.head + i) % TRACE_RING_CAPACITY];
            let kind = match ev.kind {
                0 => "func_enter",
                1 => "func_exit",
                2 => "branch",
                _ => "unknown",
            };
            // SAFETY: func_ptr/file_ptr ชี้ไปยัง static rodata ของ JITModule ซึ่งยังมีชีวิตตอนเรียกฟังก์ชันนี้
            let function = unsafe { slice_str(ev.func_ptr as *const u8, ev.func_len) }.to_string();
            // SAFETY: เช่นเดียวกับด้านบน
            let file = unsafe { slice_str(ev.file_ptr as *const u8, ev.file_len) }.to_string();
            events.push(TraceEventRecord {
                kind,
                function,
                block: ev.block_id,
                file,
                line: ev.line,
                col: ev.col,
            });
        }
        ExecutionTrace {
            events,
            dropped: buf.dropped,
        }
    })
}

/// callback สำหรับโค้ด JIT เมื่อเริ่มสร้าง `Err(...)`
pub(crate) extern "C" fn vex_err_trace_clear_jit() {
    clear_err_trace();
}

/// บันทึกตำแหน่ง `(file, line, col)` ลง fixed buffer (ห้ามเก็บ payload ตาม `INH-002`)
///
/// เฟรมต้นทาง `Err(...)` (`kind == 0`) จะถูกปักหมุดไว้เสมอ ไม่ถูก evict เมื่อ `?` เกิน 15 เฟรม (`BUG-005`)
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
        if kind == 0 {
            buf.origin = frame;
            buf.has_origin = true;
            buf.prop_head = 0;
            buf.prop_len = 0;
            buf.dropped = 0;
        } else if buf.prop_len < MAX_PROP_FRAMES {
            let idx = (buf.prop_head + buf.prop_len) % MAX_PROP_FRAMES;
            buf.prop_frames[idx] = frame;
            buf.prop_len += 1;
        } else {
            let head = buf.prop_head;
            buf.prop_frames[head] = frame;
            buf.prop_head = (head + 1) % MAX_PROP_FRAMES;
            buf.dropped = buf.dropped.saturating_add(1);
        }
    });
}

/// บันทึก Error Return Trace เป็น `Diagnostic` (`E0910`) ใน `LAST_PANIC` เพื่อให้ `vex run`
/// เรนเดอร์ผ่าน `render_diagnostics` ได้ทั้ง `--format=text|json` และ `--lang=en|th` (`BUG-005`)
pub(crate) extern "C" fn vex_err_trace_report_jit() {
    let diag = ERR_TRACE.with(|slot| {
        let buf = slot.borrow();
        let mut msg_en = String::from("unhandled `Err` returned from `main`");
        let mut msg_th = String::from("ฟังก์ชัน `main` คืนค่า `Err` ที่ยังไม่ได้จัดการ");
        if buf.has_origin {
            let frame = buf.origin;
            // SAFETY: file_ptr/file_len มาจาก static rodata ที่ Cranelift emit ไว้ใน JITModule ที่ยังมีชีวิต
            let file = unsafe { slice_str(frame.file_ptr as *const u8, frame.file_len) };
            let line = format!("\n  at {file}:{}:{} (Err)", frame.line, frame.col);
            msg_en.push_str(&line);
            msg_th.push_str(&line);
        }
        if buf.dropped > 0 {
            msg_en.push_str(&format!("\n  ... ({} older frames dropped)", buf.dropped));
            msg_th.push_str(&format!("\n  ... (ละเว้นเฟรมเก่ากว่า {} เฟรม)", buf.dropped));
        }
        for i in 0..buf.prop_len {
            let frame = buf.prop_frames[(buf.prop_head + i) % MAX_PROP_FRAMES];
            // SAFETY: file_ptr/file_len มาจาก static rodata ที่ Cranelift emit ไว้ใน JITModule ที่ยังมีชีวิต
            let file = unsafe { slice_str(frame.file_ptr as *const u8, frame.file_len) };
            let label = if frame.kind == 0 { "Err" } else { "?" };
            let line = format!("\n  at {file}:{}:{} ({label})", frame.line, frame.col);
            msg_en.push_str(&line);
            msg_th.push_str(&line);
        }
        Diagnostic {
            code: "E0910",
            kind: "unhandled_result_err",
            severity: Severity::Error,
            span: None,
            message_en: msg_en,
            message_th: msg_th,
            suggested_edits: Vec::new(),
        }
    });
    LAST_PANIC.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(existing) = guard.as_mut() {
            if existing.kind == "forbidden_os_exit_in_test" && existing.span.is_none() {
                existing.span = diag.span;
            }
        } else {
            *guard = Some(diag);
        }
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
    code_ptr: *const u8,
    code_len: u64,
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
    let (code_str, msg_en, msg_th, file) = unsafe {
        (
            slice_str(code_ptr, code_len),
            slice_str(msg_en_ptr, msg_en_len),
            slice_str(msg_th_ptr, msg_th_len),
            slice_str(file_ptr, file_len),
        )
    };
    let (code, kind) = match code_str {
        "E0911" => ("E0911", "stale_slotmap_handle"),
        "E0214" => ("E0214", "contract_violation"),
        "E0912" => ("E0912", "slice_bounds"),
        "E0913" => ("E0913", "division_by_zero"),
        "E0910" => ("E0910", "runtime_panic"),
        other => (other, "runtime_panic"),
    };
    let diag = Diagnostic {
        code,
        kind,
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
        if let Some(existing) = guard.as_mut() {
            if existing.kind == "forbidden_os_exit_in_test" && existing.span.is_none() {
                existing.span = diag.span;
            }
        } else {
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

/// พิมพ์ผลลัพธ์ของ `dbg(expr)` 1 บรรทัดลง stderr พร้อมตำแหน่ง `file:line:col`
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
    // SAFETY: ชื่อชนิดมาจาก static rodata ที่โมดูลนี้สร้างเอง
    let single = unsafe { slice_str(ty_ptr, ty_len) } == "f32";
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
        crate::float_fmt::format_float(val, single).as_str(),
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

/// ข้อมูลเมตาของ `@arena` สำหรับพ่น `--trace-arena` JSON line ลง stderr (ไม่แตะ payload ตาม `INH-002`)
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

/// พ่นข้อมูลการใช้หน่วยความจำของ `@arena` ลง stderr เมื่อเปิด `--trace-arena`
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

/// ล้างหน่วยความจำเป็นศูนย์ด้วย `write_volatile` เพื่อกัน optimizer ลบทิ้ง (`zero_on_free`)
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

/// ปัดค่า `off` ขึ้นให้หารด้วย `align` ลงตัว (คืน `None` เมื่อ overflow)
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

/// ค่าหนึ่งตัวของ `arena_str(a, b, ...)`; `kind` = 5 คือ `str` (`a` = ptr, `b` = len) นอกนั้นดู `format_scalar`
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct TextPart {
    a: u64,
    b: u64,
    kind: u64,
}

impl TextPart {
    /// ส่งไบต์ของค่านี้ให้ `f`
    ///
    /// # Safety
    /// ถ้า `kind` = 5 แล้ว `a`/`b` ต้องเป็น ptr/len ของ `str` ที่ยังมีชีวิต
    unsafe fn with_bytes<R>(self, f: impl FnOnce(&[u8]) -> R) -> R {
        if self.kind != 5 {
            return f(crate::float_fmt::format_scalar(self.a, self.kind)
                .as_str()
                .as_bytes());
        }
        let len = usize::try_from(self.b).unwrap_or(0);
        if self.a == 0 || len == 0 {
            return f(&[]);
        }
        // SAFETY: ผู้เรียกรับประกันว่า `a`/`b` เป็น ptr/len ของ `str` ที่ยังมีชีวิต
        f(unsafe { std::slice::from_raw_parts(self.a as usize as *const u8, len) })
    }
}

/// ต่อหลายค่าเป็น `str` เดียวใน `@arena` ด้วยการจองครั้งเดียว (`D-032`)
#[allow(clippy::too_many_arguments)]
pub(crate) extern "C" fn vex_arena_concat_jit(
    handle: *mut u8,
    parts: *const TextPart,
    count: u64,
    out_len: *mut u64,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) -> *mut u8 {
    let count = usize::try_from(count).unwrap_or(0);
    if parts.is_null() || out_len.is_null() || count == 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: โค้ดที่สร้างเตรียม `count` ช่องไว้บน stack ของผู้เรียกและเขียนครบทุกช่องแล้ว
    let parts = unsafe { std::slice::from_raw_parts(parts, count) };
    let mut total = 0u64;
    for part in parts {
        // SAFETY: ค่า `str` ทุกตัวยังมีชีวิตตลอดการเรียกนี้
        let len = unsafe { part.with_bytes(|b| b.len() as u64) };
        let Some(sum) = total.checked_add(len) else {
            return std::ptr::null_mut();
        };
        total = sum;
    }
    let Some(needed) = total.checked_add(1) else {
        return std::ptr::null_mut();
    };
    let dst = vex_arena_alloc_jit(handle, needed, 1, 1, file_ptr, file_len, line, col);
    if dst.is_null() {
        return std::ptr::null_mut();
    }
    let mut pos = 0usize;
    for part in parts {
        // SAFETY: ผลรวมความยาวทุกส่วนคือ `total` จึงเขียนไม่เกินพื้นที่ที่จองใหม่ ซึ่งไม่ซ้อนกับค่าเดิม
        pos += unsafe {
            part.with_bytes(|b| {
                std::ptr::copy_nonoverlapping(b.as_ptr(), dst.add(pos), b.len());
                b.len()
            })
        };
    }
    // SAFETY: จองไว้ `total + 1` ไบต์ และ `out_len` ชี้ stack slot ของผู้เรียก
    unsafe {
        *dst.add(pos) = 0;
        *out_len = total;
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

#[derive(Clone)]
/// ตำแหน่งไฟล์:บรรทัด:คอลัมน์ ที่สร้างหรือลบ slot ใน `SlotMap[T]` สำหรับ stale-handle diagnostics
struct SlotOrigin {
    file: String,
    line: u32,
    col: u32,
}

impl SlotOrigin {
    /// สร้างข้อมูลตำแหน่งว่าง
    const fn empty() -> Self {
        Self {
            file: String::new(),
            line: 0,
            col: 0,
        }
    }

    /// จัดรูปแบบตำแหน่ง origin เป็น `file:line:col` (หรือ `<unknown>` หากไม่ทราบ)
    fn display(&self) -> String {
        if self.file.is_empty() {
            "<unknown>".to_string()
        } else {
            format!("{}:{}:{}", self.file, self.line, self.col)
        }
    }
}

/// ข้อมูลเมตาประจำแต่ละ slot ของ `SlotMap[T]` (generation, สถานะ live, และ origin สร้าง/ลบ)
struct SlotMeta {
    occupied: bool,
    generation: u32,
    created_at: SlotOrigin,
    removed_at: SlotOrigin,
}

/// โครงสร้าง `SlotMap[T]` ฝั่ง JIT พร้อม generational index และ origin metadata (`E0911`)
///
/// ห้ามเก็บหรือพิมพ์ค่า payload `T` ลง diagnostic เมื่อเกิด stale handle (`INH-002`)
struct JitSlotMap {
    data: Vec<u8>,
    slots: Vec<SlotMeta>,
    free_list: Vec<u32>,
    cap: u32,
    len: u64,
    stride: usize,
    elem_size: usize,
    zero_on_free: bool,
}

/// ล้างและคืน `SlotMap` ที่ยังค้างอยู่กรณี runtime panic ข้าม `SlotMapFree`
pub(crate) fn cleanup_leaked_slotmaps() {
    let pending: Vec<usize> = ACTIVE_SLOTMAPS.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    for raw in pending {
        // SAFETY: pointer มาจาก `Box::into_raw(Box::new(JitSlotMap { ... }))` และยังไม่ถูกคืน
        let mut sm = unsafe { Box::from_raw(raw as *mut JitSlotMap) };
        if sm.zero_on_free {
            let len = sm.data.len();
            volatile_zero_wipe(&mut sm.data, len);
        }
    }
}

/// เพิ่มเลข generation ของ slot โดยไม่ให้กลับไปเป็น 0 (0 สงวนไว้สำหรับ handle ว่าง/invalid)
fn next_generation(cur: u32) -> u32 {
    let next = cur.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

/// สร้าง `SlotMap[T]` ใหม่ฝั่ง JIT
pub(crate) extern "C" fn vex_slotmap_new_jit(
    cap: u64,
    elem_size: u64,
    elem_align: u64,
    zero_on_free: u8,
) -> *mut u8 {
    let Ok(cap_u32) = u32::try_from(cap.max(1)) else {
        return std::ptr::null_mut();
    };
    let esz = usize::try_from(elem_size).unwrap_or(0);
    let eal = usize::try_from(elem_align.max(1)).unwrap_or(1);
    let rem = esz % eal;
    let Some(stride) = (if rem == 0 {
        Some(esz)
    } else {
        esz.checked_add(eal - rem)
    }) else {
        return std::ptr::null_mut();
    };
    let stride = stride.max(1);
    let Some(total_bytes) = (cap_u32 as usize).checked_mul(stride) else {
        return std::ptr::null_mut();
    };

    let mut data = Vec::new();
    if data.try_reserve_exact(total_bytes).is_err() {
        return std::ptr::null_mut();
    }
    data.resize(total_bytes, 0);

    let mut slots = Vec::with_capacity(cap_u32 as usize);
    let mut free_list = Vec::with_capacity(cap_u32 as usize);
    for idx in (0..cap_u32).rev() {
        free_list.push(idx);
    }
    for _ in 0..cap_u32 {
        slots.push(SlotMeta {
            occupied: false,
            generation: 1,
            created_at: SlotOrigin::empty(),
            removed_at: SlotOrigin::empty(),
        });
    }

    let sm = Box::new(JitSlotMap {
        data,
        slots,
        free_list,
        cap: cap_u32,
        len: 0,
        stride,
        elem_size: esz,
        zero_on_free: zero_on_free != 0,
    });
    let raw = Box::into_raw(sm);
    ACTIVE_SLOTMAPS.with(|slot| slot.borrow_mut().push(raw as usize));
    raw.cast::<u8>()
}

/// แทรกค่าลง `SlotMap[T]` และคืน generational handle (`0` เมื่อเต็ม)
pub(crate) extern "C" fn vex_slotmap_insert_jit(
    map: *mut u8,
    val_ptr: *const u8,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) -> u64 {
    if map.is_null() {
        return 0;
    }
    // SAFETY: `map` มาจาก `vex_slotmap_new_jit` ที่ยังไม่ถูก free
    let sm = unsafe { &mut *map.cast::<JitSlotMap>() };
    let Some(idx) = sm.free_list.pop() else {
        return 0;
    };
    let offset = (idx as usize).saturating_mul(sm.stride);
    if sm.elem_size > 0 && !val_ptr.is_null() {
        // SAFETY: `offset + elem_size <= sm.data.len()` ตามการคำนวณใน `vex_slotmap_new_jit`
        unsafe {
            std::ptr::copy_nonoverlapping(val_ptr, sm.data.as_mut_ptr().add(offset), sm.elem_size);
        }
    }
    // SAFETY: `file_ptr`/`file_len` มาจาก static rodata ที่โมดูล JIT ยังมีชีวิตอยู่
    let file = unsafe { slice_str(file_ptr, file_len) };
    let meta = &mut sm.slots[idx as usize];
    meta.occupied = true;
    meta.created_at = SlotOrigin {
        file: file.to_string(),
        line,
        col,
    };
    meta.removed_at = SlotOrigin::empty();
    let slot_gen = meta.generation;
    sm.len = sm.len.saturating_add(1);
    (u64::from(slot_gen) << 32) | u64::from(idx)
}

/// ลบสมาชิกจาก `SlotMap[T]` พร้อมเพิ่ม generation และ volatile wipe เมื่อ `zero_on_free`
pub(crate) extern "C" fn vex_slotmap_remove_jit(
    map: *mut u8,
    handle: u64,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
) -> u8 {
    if map.is_null() {
        return 0;
    }
    // SAFETY: `map` มาจาก `vex_slotmap_new_jit` ที่ยังไม่ถูก free
    let sm = unsafe { &mut *map.cast::<JitSlotMap>() };
    let idx = (handle & 0xffff_ffff) as u32;
    let handle_gen = (handle >> 32) as u32;
    if idx >= sm.cap {
        return 0;
    }
    let meta = &mut sm.slots[idx as usize];
    if !meta.occupied || meta.generation != handle_gen {
        return 0;
    }
    if sm.zero_on_free && sm.elem_size > 0 {
        let offset = (idx as usize).saturating_mul(sm.stride);
        let end = offset.saturating_add(sm.elem_size).min(sm.data.len());
        volatile_zero_wipe(&mut sm.data[offset..end], end - offset);
    }
    // SAFETY: `file_ptr`/`file_len` มาจาก static rodata ที่โมดูล JIT ยังมีชีวิตอยู่
    let file = unsafe { slice_str(file_ptr, file_len) };
    meta.occupied = false;
    meta.generation = next_generation(meta.generation);
    meta.removed_at = SlotOrigin {
        file: file.to_string(),
        line,
        col,
    };
    sm.free_list.push(idx);
    sm.len = sm.len.saturating_sub(1);
    1
}

/// อ่านสมาชิกจาก `SlotMap[T]`
///
/// คืน `1` เมื่อสำเร็จ, `2` เมื่อ stale ในโหมด dev (ตั้งค่า `E0911` ใน `LAST_PANIC` แล้ว), หรือ `0` เมื่อ stale ในโหมด release
pub(crate) extern "C" fn vex_slotmap_get_jit(
    map: *mut u8,
    handle: u64,
    out_ptr: *mut u8,
    is_dev: u8,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    byte_start: u64,
    byte_end: u64,
) -> u8 {
    if map.is_null() {
        return 0;
    }
    // SAFETY: `map` มาจาก `vex_slotmap_new_jit` ที่ยังไม่ถูก free
    let sm = unsafe { &*map.cast::<JitSlotMap>() };
    let idx = (handle & 0xffff_ffff) as u32;
    let handle_gen = (handle >> 32) as u32;

    if idx < sm.cap {
        let meta = &sm.slots[idx as usize];
        if meta.occupied && meta.generation == handle_gen {
            if sm.elem_size > 0 && !out_ptr.is_null() {
                let offset = (idx as usize).saturating_mul(sm.stride);
                // SAFETY: `out_ptr` ชี้ไปยัง stack slot ที่ขนาดพอสำหรับ `elem_size` และไม่ซ้อนกับ `sm.data`
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        sm.data.as_ptr().add(offset),
                        out_ptr,
                        sm.elem_size,
                    );
                }
            }
            return 1;
        }
    }

    if is_dev == 0 {
        return 0;
    }

    // SAFETY: `file_ptr`/`file_len` มาจาก static rodata ที่โมดูล JIT ยังมีชีวิตอยู่
    let file = unsafe { slice_str(file_ptr, file_len) };
    let (msg_en, msg_th) = if idx < sm.cap {
        let meta = &sm.slots[idx as usize];
        let created = meta.created_at.display();
        let removed = meta.removed_at.display();
        (
            format!(
                "stale SlotMap handle (index={idx}, handle_gen={handle_gen}, current_gen={}, created_at {created}, removed_at {removed})",
                meta.generation
            ),
            format!(
                "เข้าถึง Handle ของ SlotMap ที่ถูกลบไปแล้ว (index={idx}, handle_gen={handle_gen}, current_gen={}, created_at {created}, removed_at {removed})",
                meta.generation
            ),
        )
    } else {
        (
            format!("out-of-bounds SlotMap handle (index={idx}, cap={})", sm.cap),
            format!("Handle ของ SlotMap เกินขอบเขต (index={idx}, cap={})", sm.cap),
        )
    };
    let diag = Diagnostic {
        code: "E0911",
        kind: "stale_slotmap_handle",
        severity: Severity::Error,
        span: Some(Span {
            file: file.to_string(),
            line,
            col,
            byte_start: usize::try_from(byte_start).unwrap_or(0),
            byte_end: usize::try_from(byte_end).unwrap_or(0),
        }),
        message_en: msg_en,
        message_th: msg_th,
        suggested_edits: Vec::new(),
    };
    LAST_PANIC.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(existing) = guard.as_mut() {
            if existing.kind == "forbidden_os_exit_in_test" && existing.span.is_none() {
                existing.span = diag.span;
            }
        } else {
            *guard = Some(diag);
        }
    });
    2
}

/// คืนจำนวนสมาชิกที่ยังใช้งานอยู่ใน `SlotMap[T]`
pub(crate) extern "C" fn vex_slotmap_len_jit(map: *mut u8) -> u64 {
    if map.is_null() {
        return 0;
    }
    // SAFETY: `map` มาจาก `vex_slotmap_new_jit` ที่ยังไม่ถูก free
    let sm = unsafe { &*map.cast::<JitSlotMap>() };
    sm.len
}

/// คืนหน่วยความจำของ `SlotMap[T]` พร้อม volatile zero-wipe เมื่อ `zero_on_free`
pub(crate) extern "C" fn vex_slotmap_free_jit(map: *mut u8) {
    if map.is_null() {
        return;
    }
    let raw = map.cast::<JitSlotMap>();
    ACTIVE_SLOTMAPS.with(|slot| {
        let mut list = slot.borrow_mut();
        if let Some(pos) = list.iter().position(|&p| p == raw as usize) {
            let _ = list.swap_remove(pos);
        }
    });
    // SAFETY: ลบออกจาก `ACTIVE_SLOTMAPS` แล้วและ `map` มาจาก `Box::into_raw`
    let mut sm = unsafe { Box::from_raw(raw) };
    if sm.zero_on_free {
        let len = sm.data.len();
        volatile_zero_wipe(&mut sm.data, len);
    }
}

/// ตั้งโหมด virtual clock สำหรับ `std/clock` ใน test runner (`D-022`)
pub(crate) fn set_virtual_clock(enabled: bool) {
    VIRTUAL_CLOCK_MODE.with(|c| c.set(enabled));
    VIRTUAL_CLOCK_MS.with(|c| c.set(0));
}

/// ตั้งโหมด test runner เพื่อบล็อก `os.exit` ไม่ให้ปิดกระบวนการ `vex test` (`BUG-009`)
pub(crate) fn set_test_runner_mode(enabled: bool) {
    IN_TEST_RUNNER.with(|c| c.set(enabled));
}

/// เก็บ buffer สตริง owned ที่สร้างจาก stdlib (`text.nfc`, `io.read_line`, `os.getenv`, `os.args`)
fn leak_owned_str(s: String) -> (*const u8, u64) {
    let boxed: Box<[u8]> = s.into_bytes().into_boxed_slice();
    let ptr = boxed.as_ptr();
    let len = boxed.len() as u64;
    ALLOCATED_STRS.with(|pool| pool.borrow_mut().push(boxed));
    (ptr, len)
}

/// เขียนข้อความ `Err` ลง payload ของ `Result[T, str]` ที่ผู้เรียกจองไว้
fn write_err_payload(out_ptr: *mut u8, msg: &str) {
    let (ep, el) = leak_owned_str(msg.to_string());
    let slot = out_ptr.cast::<u64>();
    // SAFETY: out_ptr ไม่เป็น null และมีพื้นที่ payload >= 16 ไบต์ตาม layout ของ `Result[T, str]`
    unsafe {
        slot.write_unaligned(ep as usize as u64);
        slot.add(1).write_unaligned(el);
    }
}

/// ล้าง `Vec`, `Map`, และ buffer สตริง/slice ของ stdlib หลังจบการรัน JIT
pub(crate) fn cleanup_std_allocations() {
    let pending_vecs: Vec<usize> = ACTIVE_VECS.with(|s| std::mem::take(&mut *s.borrow_mut()));
    for ptr in pending_vecs {
        if ptr != 0 {
            // SAFETY: ptr มาจาก `Box::into_raw` ใน `vex_vec_new_jit` และถูกนำออกจาก `ACTIVE_VECS` แล้ว
            let _ = unsafe { Box::from_raw(ptr as *mut JitVec) };
        }
    }
    let pending_maps: Vec<usize> = ACTIVE_MAPS.with(|s| std::mem::take(&mut *s.borrow_mut()));
    for ptr in pending_maps {
        if ptr != 0 {
            // SAFETY: ptr มาจาก `Box::into_raw` ใน `vex_map_new_jit` และถูกนำออกจาก `ACTIVE_MAPS` แล้ว
            let _ = unsafe { Box::from_raw(ptr as *mut JitMap) };
        }
    }
    ALLOCATED_STRS.with(|pool| pool.borrow_mut().clear());
    ALLOCATED_SLICE_BUFS.with(|pool| pool.borrow_mut().clear());
}

// --- std/text (`D-022`) ---

pub(crate) extern "C" fn vex_text_byte_len_jit(ptr: *const u8, len: u64) -> u64 {
    if len == 0 {
        return 0;
    }
    // SAFETY: ptr/len มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let s = unsafe { slice_str(ptr, len) };
    crate::text_runtime::utf8_byte_len(s.as_bytes()) as u64
}

pub(crate) extern "C" fn vex_text_cp_count_jit(ptr: *const u8, len: u64) -> u64 {
    // SAFETY: ptr/len มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let s = unsafe { slice_str(ptr, len) };
    crate::text_runtime::utf8_codepoint_count(s) as u64
}

pub(crate) extern "C" fn vex_text_grapheme_count_jit(ptr: *const u8, len: u64) -> u64 {
    // SAFETY: ptr/len มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let s = unsafe { slice_str(ptr, len) };
    crate::text_runtime::utf8_grapheme_count(s) as u64
}

pub(crate) extern "C" fn vex_text_grapheme_next_jit(ptr: *const u8, len: u64, idx: u64) -> u64 {
    // SAFETY: ptr/len มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let s = unsafe { slice_str(ptr, len) };
    let i = usize::try_from(idx).unwrap_or(s.len());
    crate::text_runtime::grapheme_next(s, i) as u64
}

pub(crate) extern "C" fn vex_text_nfc_jit(
    ptr: *const u8,
    len: u64,
    out_ptr: *mut *const u8,
    out_len: *mut u64,
) {
    // SAFETY: ptr/len มาจาก `str` และ out_ptr/out_len ชี้ stack slot ที่เขียนได้
    let s = unsafe { slice_str(ptr, len) };
    let normalized = crate::text_runtime::normalize_nfc(s);
    let (p, l) = leak_owned_str(normalized);
    // SAFETY: caller ส่ง pointer ที่จัดแนวและเขียนได้
    unsafe {
        if !out_ptr.is_null() {
            *out_ptr = p;
        }
        if !out_len.is_null() {
            *out_len = l;
        }
    }
}

pub(crate) extern "C" fn vex_text_is_valid_utf8_jit(ptr: *const u8, len: u64) -> u8 {
    if len == 0 {
        return 1;
    }
    if ptr.is_null() {
        return 0;
    }
    let Ok(n) = usize::try_from(len) else {
        return 0;
    };
    // SAFETY: ptr/n มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let bytes = unsafe { std::slice::from_raw_parts(ptr, n) };
    u8::from(crate::text_runtime::is_valid_utf8(bytes))
}

/// `text.from_utf8` (`D-029`): คืน 0 = `Ok`, 1 = `Err`, 2 = arena เต็ม; ตรวจทุกอย่างก่อนจองพื้นที่
pub(crate) extern "C" fn vex_text_from_utf8_jit(
    handle: *mut u8,
    ptr: *const u8,
    len: u64,
    start: u64,
    end: u64,
    file_ptr: *const u8,
    file_len: u64,
    line: u32,
    col: u32,
    out_ptr: *mut *const u8,
    out_len: *mut u64,
) -> u8 {
    let (p, l, tag) = if start > end || end > len {
        let msg = "byte range out of bounds";
        (msg.as_ptr(), msg.len() as u64, 1)
    } else {
        let n = end - start;
        let offset = usize::try_from(start).unwrap_or(0);
        let src = if n == 0 {
            std::ptr::null()
        } else {
            // SAFETY: `start < end <= len` จึงยังอยู่ใน `[]u8` ต้นทาง
            unsafe { ptr.add(offset) }
        };
        if vex_text_is_valid_utf8_jit(src, n) == 0 {
            let msg = "invalid utf-8";
            (msg.as_ptr(), msg.len() as u64, 1)
        } else {
            let dst = vex_arena_copy_str_jit(handle, src, n, file_ptr, file_len, line, col);
            if dst.is_null() {
                return 2;
            }
            (dst.cast_const(), n, 0)
        }
    };
    // SAFETY: caller ส่ง pointer ไปยัง payload ของ `Result[str, str]` บน stack ที่เขียนได้
    unsafe {
        *out_ptr = p;
        *out_len = l;
    }
    tag
}

// --- std/io (`D-022`) ---

/// พิมพ์ตัวเลข/`bool` (`D-029`, `D-031`); `kind`: 0 = unsigned, 1 = signed, 2 = bool, 3 = `f64`, 4 = `f32`
/// (ทศนิยมส่งมาเป็นบิตของ `f64` เสมอ)
pub(crate) extern "C" fn vex_io_print_scalar_jit(bits: u64, kind: u8, to_stderr: u8) {
    /// เขียนข้อความออก `out` โดยรายงาน `E0910` ผ่าน `record_panic` แทน panic ของ Rust เมื่อเขียนล้มเหลว
    fn put(out: &mut dyn std::io::Write, text: &str) {
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }
    let text = crate::float_fmt::format_scalar(bits, u64::from(kind));
    if to_stderr == 0 {
        put(&mut std::io::stdout().lock(), text.as_str());
    } else {
        put(&mut std::io::stderr().lock(), text.as_str());
    }
}

pub(crate) extern "C" fn vex_io_print_jit(ptr: *const u8, len: u64) {
    // SAFETY: ptr/len มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let s = unsafe { slice_str(ptr, len) };
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

pub(crate) extern "C" fn vex_io_println_jit(ptr: *const u8, len: u64) {
    // SAFETY: ptr/len มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let s = unsafe { slice_str(ptr, len) };
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

pub(crate) extern "C" fn vex_io_eprint_jit(ptr: *const u8, len: u64) {
    // SAFETY: ptr/len มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let s = unsafe { slice_str(ptr, len) };
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(s.as_bytes());
    let _ = err.flush();
}

pub(crate) extern "C" fn vex_io_read_line_jit(out_ptr: *mut *const u8, out_len: *mut u64) -> u8 {
    let mut buf = String::new();
    match std::io::stdin().read_line(&mut buf) {
        Ok(0) => {
            let (p, l) = leak_owned_str("eof".to_string());
            // SAFETY: caller ส่ง out pointers ที่เขียนได้
            unsafe {
                if !out_ptr.is_null() {
                    *out_ptr = p;
                }
                if !out_len.is_null() {
                    *out_len = l;
                }
            }
            1
        }
        Ok(_) => {
            if buf.ends_with('\n') {
                let _ = buf.pop();
                if buf.ends_with('\r') {
                    let _ = buf.pop();
                }
            }
            let (p, l) = leak_owned_str(buf);
            // SAFETY: caller ส่ง out pointers ที่เขียนได้
            unsafe {
                if !out_ptr.is_null() {
                    *out_ptr = p;
                }
                if !out_len.is_null() {
                    *out_len = l;
                }
            }
            0
        }
        Err(err) => {
            let (p, l) = leak_owned_str(format!("io error: {err}"));
            // SAFETY: caller ส่ง out pointers ที่เขียนได้
            unsafe {
                if !out_ptr.is_null() {
                    *out_ptr = p;
                }
                if !out_len.is_null() {
                    *out_len = l;
                }
            }
            1
        }
    }
}

// --- std/os, std/clock, std/net (`D-022`) ---

pub(crate) extern "C" fn vex_os_args_jit(out_ptr: *mut *const u8, out_len: *mut u64) {
    let args: Vec<String> = std::env::args().collect();
    let mut raw_pairs: Vec<u64> = Vec::with_capacity(args.len() * 2);
    for a in args {
        let (p, l) = leak_owned_str(a);
        raw_pairs.push(p as usize as u64);
        raw_pairs.push(l);
    }
    let count = (raw_pairs.len() / 2) as u64;
    let boxed = raw_pairs.into_boxed_slice();
    let ptr = boxed.as_ptr().cast::<u8>();
    ALLOCATED_SLICE_BUFS.with(|pool| pool.borrow_mut().push(boxed));
    // SAFETY: caller ส่ง out pointers ที่เขียนได้
    unsafe {
        if !out_ptr.is_null() {
            *out_ptr = ptr;
        }
        if !out_len.is_null() {
            *out_len = count;
        }
    }
}

pub(crate) extern "C" fn vex_os_getenv_jit(
    key_ptr: *const u8,
    key_len: u64,
    out_ptr: *mut *const u8,
    out_len: *mut u64,
) -> u8 {
    // SAFETY: key_ptr/key_len มาจาก `str` ที่ยังมีชีวิตในโค้ด JIT
    let key = unsafe { slice_str(key_ptr, key_len) };
    match std::env::var(key) {
        Ok(val) => {
            let (p, l) = leak_owned_str(val);
            // SAFETY: caller ส่ง out pointers ที่เขียนได้
            unsafe {
                if !out_ptr.is_null() {
                    *out_ptr = p;
                }
                if !out_len.is_null() {
                    *out_len = l;
                }
            }
            0
        }
        Err(_) => {
            let (p, l) = leak_owned_str(format!("env var `{key}` not set"));
            // SAFETY: caller ส่ง out pointers ที่เขียนได้
            unsafe {
                if !out_ptr.is_null() {
                    *out_ptr = p;
                }
                if !out_len.is_null() {
                    *out_len = l;
                }
            }
            1
        }
    }
}

pub(crate) extern "C" fn vex_os_exit_jit(code: i32) {
    if IN_TEST_RUNNER.with(Cell::get) {
        LAST_PANIC.with(|slot| {
            let mut guard = slot.borrow_mut();
            if guard.is_none() {
                *guard = Some(Diagnostic {
                    code: "E0910",
                    kind: "forbidden_os_exit_in_test",
                    severity: Severity::Error,
                    span: None,
                    message_en: format!("`os.exit({code})` is forbidden inside `vex test`"),
                    message_th: format!("ไม่อนุญาตให้เรียก `os.exit({code})` ภายใน `vex test`"),
                    suggested_edits: Vec::new(),
                });
            }
        });
        return;
    }
    cleanup_std_allocations();
    cleanup_leaked_slotmaps();
    cleanup_leaked_arenas();
    std::process::exit(code);
}

pub(crate) extern "C" fn vex_clock_now_ms_jit() -> u64 {
    if VIRTUAL_CLOCK_MODE.with(Cell::get) {
        return VIRTUAL_CLOCK_MS.with(|c| {
            let cur = c.get();
            c.set(cur.saturating_add(1));
            cur
        });
    }
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) extern "C" fn vex_net_tcp_connect_jit(
    _addr_ptr: *const u8,
    _addr_len: u64,
    out_err_ptr: *mut *const u8,
    out_err_len: *mut u64,
) -> i32 {
    // fail-closed: เปิด capability `net` แล้วแต่ runtime ไม่อนุญาต outbound socket ใน Phase 3 (`D-022`)
    let (p, l) = leak_owned_str("network disabled in safe runtime".to_string());
    // SAFETY: caller ส่ง out pointers ที่เขียนได้
    unsafe {
        if !out_err_ptr.is_null() {
            *out_err_ptr = p;
        }
        if !out_err_len.is_null() {
            *out_err_len = l;
        }
    }
    -1
}

// --- std/collections: Vec[T] (`D-022`) ---

struct JitVec {
    data: Vec<u8>,
    len: usize,
    elem_size: usize,
}

pub(crate) extern "C" fn vex_vec_new_jit(cap: u64, elem_size: u64, _elem_align: u64) -> *mut u8 {
    let es = usize::try_from(elem_size).unwrap_or(8).max(1);
    let c = usize::try_from(cap).unwrap_or(0);
    let bytes = c.saturating_mul(es);
    let raw = Box::into_raw(Box::new(JitVec {
        data: Vec::with_capacity(bytes),
        len: 0,
        elem_size: es,
    }));
    ACTIVE_VECS.with(|s| s.borrow_mut().push(raw as usize));
    raw.cast::<u8>()
}

pub(crate) extern "C" fn vex_vec_push_jit(vec_ptr: *mut u8, val_ptr: *const u8) {
    if vec_ptr.is_null() || val_ptr.is_null() {
        return;
    }
    // SAFETY: vec_ptr มาจาก `vex_vec_new_jit` ที่ยังไม่ถูก free และ val_ptr มีขนาด `elem_size`
    unsafe {
        let v = &mut *vec_ptr.cast::<JitVec>();
        let src = std::slice::from_raw_parts(val_ptr, v.elem_size);
        v.data.extend_from_slice(src);
        v.len += 1;
    }
}

pub(crate) extern "C" fn vex_vec_get_jit(vec_ptr: *mut u8, idx: u64, out_ptr: *mut u8) -> u8 {
    if out_ptr.is_null() {
        return 1;
    }
    if vec_ptr.is_null() {
        write_err_payload(out_ptr, "index out of bounds");
        return 1;
    }
    // SAFETY: vec_ptr มาจาก `vex_vec_new_jit` และ out_ptr มีพื้นที่ >= max(elem_size, 16)
    unsafe {
        let v = &*vec_ptr.cast::<JitVec>();
        let i = usize::try_from(idx).unwrap_or(usize::MAX);
        if i >= v.len {
            write_err_payload(out_ptr, "index out of bounds");
            return 1;
        }
        let off = i * v.elem_size;
        std::ptr::copy_nonoverlapping(v.data.as_ptr().add(off), out_ptr, v.elem_size);
        0
    }
}

pub(crate) extern "C" fn vex_vec_len_jit(vec_ptr: *mut u8) -> u64 {
    if vec_ptr.is_null() {
        return 0;
    }
    // SAFETY: vec_ptr มาจาก `vex_vec_new_jit`
    let v = unsafe { &*vec_ptr.cast::<JitVec>() };
    v.len as u64
}

pub(crate) extern "C" fn vex_vec_free_jit(vec_ptr: *mut u8) {
    if vec_ptr.is_null() {
        return;
    }
    let raw = vec_ptr.cast::<JitVec>();
    ACTIVE_VECS.with(|s| {
        let mut list = s.borrow_mut();
        if let Some(pos) = list.iter().position(|&p| p == raw as usize) {
            let _ = list.swap_remove(pos);
        }
    });
    // SAFETY: ลบออกจาก `ACTIVE_VECS` แล้ว
    let _ = unsafe { Box::from_raw(raw) };
}

// --- std/collections: Map[K, V] (`D-022`) ---

struct JitMap {
    key_is_str: bool,
    key_size: usize,
    val_size: usize,
    entries: Vec<(Vec<u8>, Vec<u8>)>,
}

pub(crate) extern "C" fn vex_map_new_jit(
    cap: u64,
    key_is_str: u8,
    key_size: u64,
    val_size: u64,
    _val_align: u64,
) -> *mut u8 {
    let raw = Box::into_raw(Box::new(JitMap {
        key_is_str: key_is_str != 0,
        key_size: usize::try_from(key_size).unwrap_or(8).max(1),
        val_size: usize::try_from(val_size).unwrap_or(8).max(1),
        entries: Vec::with_capacity(usize::try_from(cap).unwrap_or(0)),
    }));
    ACTIVE_MAPS.with(|s| s.borrow_mut().push(raw as usize));
    raw.cast::<u8>()
}

/// อ่าน byte slice ของ key จาก pointer สำหรับ lookup/insert ใน `JitMap`
fn read_map_key_bytes(m: &JitMap, key_ptr: *const u8) -> Vec<u8> {
    if m.key_is_str {
        // SAFETY: key_ptr ชี้ไปยัง `{ ptr: u64, len: u64 }` บน stack ของผู้เรียก
        unsafe {
            let kp = key_ptr.cast::<u64>().read_unaligned() as *const u8;
            let kl = key_ptr.cast::<u64>().add(1).read_unaligned();
            slice_str(kp, kl).as_bytes().to_vec()
        }
    } else {
        // SAFETY: key_ptr ชี้ไปยัง scalar key ขนาด `m.key_size`
        unsafe { std::slice::from_raw_parts(key_ptr, m.key_size).to_vec() }
    }
}

pub(crate) extern "C" fn vex_map_insert_jit(
    map_ptr: *mut u8,
    key_ptr: *const u8,
    val_ptr: *const u8,
) {
    if map_ptr.is_null() || key_ptr.is_null() || val_ptr.is_null() {
        return;
    }
    // SAFETY: map_ptr มาจาก `vex_map_new_jit`, key/val มีขนาดตามสัญญา
    unsafe {
        let m = &mut *map_ptr.cast::<JitMap>();
        let key_bytes = read_map_key_bytes(m, key_ptr);
        let val_bytes = std::slice::from_raw_parts(val_ptr, m.val_size).to_vec();
        if let Some(existing) = m.entries.iter_mut().find(|(k, _)| *k == key_bytes) {
            existing.1 = val_bytes;
        } else {
            m.entries.push((key_bytes, val_bytes));
        }
    }
}

pub(crate) extern "C" fn vex_map_get_jit(
    map_ptr: *mut u8,
    key_ptr: *const u8,
    out_ptr: *mut u8,
) -> u8 {
    if out_ptr.is_null() {
        return 1;
    }
    if map_ptr.is_null() || key_ptr.is_null() {
        write_err_payload(out_ptr, "key not found");
        return 1;
    }
    // SAFETY: map_ptr มาจาก `vex_map_new_jit`, out_ptr มีพื้นที่ >= max(val_size, 16)
    unsafe {
        let m = &*map_ptr.cast::<JitMap>();
        let key_bytes = read_map_key_bytes(m, key_ptr);
        if let Some((_, val_bytes)) = m.entries.iter().find(|(k, _)| *k == key_bytes) {
            std::ptr::copy_nonoverlapping(val_bytes.as_ptr(), out_ptr, m.val_size);
            0
        } else {
            write_err_payload(out_ptr, "key not found");
            1
        }
    }
}

pub(crate) extern "C" fn vex_map_len_jit(map_ptr: *mut u8) -> u64 {
    if map_ptr.is_null() {
        return 0;
    }
    // SAFETY: map_ptr มาจาก `vex_map_new_jit`
    let m = unsafe { &*map_ptr.cast::<JitMap>() };
    m.entries.len() as u64
}

pub(crate) extern "C" fn vex_map_free_jit(map_ptr: *mut u8) {
    if map_ptr.is_null() {
        return;
    }
    let raw = map_ptr.cast::<JitMap>();
    ACTIVE_MAPS.with(|s| {
        let mut list = s.borrow_mut();
        if let Some(pos) = list.iter().position(|&p| p == raw as usize) {
            let _ = list.swap_remove(pos);
        }
    });
    // SAFETY: ลบออกจาก `ACTIVE_MAPS` แล้ว
    let _ = unsafe { Box::from_raw(raw) };
}
