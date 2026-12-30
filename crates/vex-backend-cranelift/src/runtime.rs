//! ฝั่ง Rust ของ runtime สำหรับ `cranelift-jit`: รับรายงานจาก `rt/vexrt.zig` และส่วนที่ยังไม่ย้าย (`D-039`)
//!
//! เก็บรายงานไว้ใน `thread_local!` แล้วให้โค้ด JIT return ออกมาเอง จึงไม่ unwind ข้ามเฟรม JIT

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use vex_diag::{Diagnostic, Severity, Span};

/// จำนวนเหตุการณ์ล่าสุดที่ `exec_trace` ใน `vexrt.zig` เก็บไว้ (`D-021`, `INH-002`)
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

thread_local! {
    static LAST_PANIC: RefCell<Option<Diagnostic>> = const { RefCell::new(None) };
    static LAST_TEST_FAILURE: RefCell<Option<TestFailure>> = const { RefCell::new(None) };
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

/// ดึง `TestFailure` ล่าสุด (ถ้ามี)
pub(crate) fn take_test_failure() -> Option<TestFailure> {
    LAST_TEST_FAILURE.with(|slot| slot.borrow_mut().take())
}

/// เริ่มรอบใหม่: ล้างรายงานและ trace ของรอบก่อน แล้วให้ `vexrt.zig` ส่งรายงานมาที่เธรดนี้
pub(crate) fn begin_run(trace_arena: bool) {
    LAST_PANIC.with(|slot| *slot.borrow_mut() = None);
    LAST_TEST_FAILURE.with(|slot| *slot.borrow_mut() = None);
    // SAFETY: เปลี่ยนเฉพาะสถานะของเธรดนี้ และ `receive_report` อยู่ตลอดโปรแกรม
    // ภาษาไม่มีผลเพราะตัวรับได้ข้อความทั้งสองภาษา
    unsafe { __vex_rt_begin(Some(receive_report), 0, u8::from(trace_arena)) };
}

/// จดรายงานแรกของรอบไว้; รายงานหลังจากนั้นเป็นผลพวงของรายงานแรก
extern "C" fn receive_report(report: *const Report) {
    // SAFETY: `vexrt.zig` ส่ง `Report` ที่ใช้ได้ตลอดการเรียกนี้ และทุกข้อความถูกคัดลอกก่อนกลับ
    let (r, code, en, th, file) = unsafe {
        let r = &*report;
        (r, r.code.get(), r.en.get(), r.th.get(), r.file.get())
    };
    if r.kind == REPORT_TEST_FAILURE {
        LAST_TEST_FAILURE.with(|slot| {
            let _ = slot.borrow_mut().get_or_insert_with(|| TestFailure {
                message: en.to_string(),
                file: file.to_string(),
                line: r.line,
                col: r.col,
            });
        });
        return;
    }
    let unhandled = r.kind == REPORT_UNHANDLED_ERR;
    let (code, kind) = match code {
        _ if unhandled => ("E0910", "unhandled_result_err"),
        "E0911" => ("E0911", "stale_slotmap_handle"),
        "E0214" => ("E0214", "contract_violation"),
        "E0912" => ("E0912", "slice_bounds"),
        "E0913" => ("E0913", "division_by_zero"),
        _ => ("E0910", "runtime_panic"),
    };
    let span = (!unhandled).then(|| Span {
        file: file.to_string(),
        line: r.line,
        col: r.col,
        byte_start: usize::try_from(r.byte_start).unwrap_or(0),
        byte_end: usize::try_from(r.byte_end).unwrap_or(0),
    });
    LAST_PANIC.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(existing) = guard.as_mut() {
            if existing.kind == "forbidden_os_exit_in_test" && existing.span.is_none() {
                existing.span = span;
            }
        } else {
            *guard = Some(Diagnostic {
                code,
                kind,
                severity: Severity::Error,
                span,
                message_en: en.to_string(),
                message_th: th.to_string(),
                suggested_edits: Vec::new(),
            });
        }
    });
}

/// คืนภาพรวม Error Return Trace เป็นข้อความ metadata (ห้ามมี payload ตาม `INH-002`)
///
/// ต้องเรียกก่อน drop `JITModule` เพราะชื่อไฟล์อยู่ใน rodata ของโมดูล
pub(crate) fn snapshot_err_trace() -> Vec<String> {
    extern "C" fn push(out: *mut c_void, ptr: *const u8, len: u64) {
        // SAFETY: `out` คือตัวแปรของฟังก์ชันที่ครอบอยู่ และข้อความใช้ได้ตลอดการเรียกนี้
        unsafe { (*out.cast::<Vec<String>>()).push(slice_str(ptr, len).to_string()) };
    }
    let mut out: Vec<String> = Vec::new();
    // SAFETY: `push` ใช้ `out` เฉพาะระหว่างการเรียกนี้
    unsafe { __vex_rt_err_trace((&raw mut out).cast(), push) };
    out
}

/// ดึง snapshot ของ IR Execution Trace (ต้องเรียกก่อน drop `JITModule` เพื่อให้ rodata pointers ยังมีชีวิต)
pub(crate) fn snapshot_exec_trace() -> ExecutionTrace {
    let events = (0..)
        // SAFETY: คืน null เมื่อหมด นอกนั้นชี้เหตุการณ์ของเธรดนี้ซึ่งไม่เปลี่ยนระหว่างอ่าน
        .map_while(|i| unsafe { __vex_rt_trace_at(i).as_ref() })
        .map(|ev| TraceEventRecord {
            kind: match ev.kind {
                0 => "func_enter",
                1 => "func_exit",
                2 => "branch",
                _ => "unknown",
            },
            // SAFETY: ชี้ static rodata ของ JITModule ซึ่งยังมีชีวิตตอนเรียกฟังก์ชันนี้
            function: unsafe { ev.function.get() }.to_string(),
            block: ev.block,
            // SAFETY: เช่นเดียวกับด้านบน
            file: unsafe { ev.file.get() }.to_string(),
            line: ev.line,
            col: ev.col,
        })
        .collect();
    ExecutionTrace {
        events,
        // SAFETY: อ่านตัวนับของเธรดนี้
        dropped: unsafe { __vex_rt_trace_dropped() },
    }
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

/// ล้าง buffer สตริง/slice ของ stdlib หลังจบการรัน JIT
pub(crate) fn cleanup_std_allocations() {
    ALLOCATED_STRS.with(|pool| pool.borrow_mut().clear());
    ALLOCATED_SLICE_BUFS.with(|pool| pool.borrow_mut().clear());
}

// --- runtime ภาษา Zig (`rt/vexrt.zig`, `D-039`) ---

/// ไลบรารีที่ `build.rs` คอมไพล์ไว้
pub(crate) const STATIC_LIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libvexrt.a"));

/// ข้อความใน `vexrt.zig`
#[repr(C)]
pub(crate) struct Str {
    ptr: *const u8,
    len: u64,
}

impl Str {
    /// # Safety
    /// ข้อความต้องยังมีชีวิตตลอดที่ใช้ผลลัพธ์
    unsafe fn get(&self) -> &str {
        // SAFETY: ผู้เรียกรับประกันแล้ว
        unsafe { slice_str(self.ptr, self.len) }
    }
}

/// ตรงกับ `Report` ใน `vexrt.zig`; `kind` 0 คือ panic
#[repr(C)]
pub(crate) struct Report {
    code: Str,
    en: Str,
    th: Str,
    file: Str,
    byte_start: u64,
    byte_end: u64,
    line: u32,
    col: u32,
    kind: u32,
}
const REPORT_UNHANDLED_ERR: u32 = 1;
const REPORT_TEST_FAILURE: u32 = 2;

/// ตรงกับ `TraceEvent` ใน `vexrt.zig`
#[repr(C)]
pub(crate) struct TraceEvent {
    function: Str,
    file: Str,
    block: u32,
    line: u32,
    col: u32,
    kind: u32,
}

unsafe extern "C" {
    /// เริ่มรอบใหม่ของเธรดนี้; ไม่มีตัวรับแปลว่าพิมพ์รายงานแล้วจบโปรเซส
    fn __vex_rt_begin(
        on_report: Option<extern "C" fn(*const Report)>,
        use_thai: u8,
        trace_arena: u8,
    );
    /// ให้โค้ด JIT หยุดโดยไม่มีรายงานจาก `vexrt.zig`
    fn __vex_rt_stop();
    fn __vex_rt_err_trace(out: *mut c_void, emit: extern "C" fn(*mut c_void, *const u8, u64));
    fn __vex_rt_trace_at(i: u64) -> *const TraceEvent;
    fn __vex_rt_trace_dropped() -> u64;
    pub(crate) fn __vex_panicked() -> u8;
    pub(crate) fn __vex_panic(
        code: *const u8,
        code_len: u64,
        en: *const u8,
        en_len: u64,
        th: *const u8,
        th_len: u64,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        byte_start: u64,
        byte_end: u64,
    );
    pub(crate) fn __vex_test_fail(
        msg: *const u8,
        msg_len: u64,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    );
    pub(crate) fn __vex_err_trace_clear();
    pub(crate) fn __vex_err_trace_push(
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        kind: u8,
    );
    pub(crate) fn __vex_err_trace_report();
    pub(crate) fn __vex_trace_event(
        kind: u8,
        func: *const u8,
        func_len: u64,
        block: u32,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    );
    /// คืนหน่วยความจำที่มีอายุเท่าการรันหนึ่งครั้ง ต้องไม่มีโค้ด JIT ใช้อยู่แล้ว
    pub(crate) fn __vex_rt_cleanup();
    pub(crate) fn __vex_str_eq(a: *const u8, a_len: u64, b: *const u8, b_len: u64) -> u8;
    pub(crate) fn __vex_text_byte_len(p: *const u8, len: u64) -> u64;
    pub(crate) fn __vex_text_cp_count(p: *const u8, len: u64) -> u64;
    pub(crate) fn __vex_text_grapheme_count(p: *const u8, len: u64) -> u64;
    pub(crate) fn __vex_text_grapheme_next(p: *const u8, len: u64, idx: u64) -> u64;
    pub(crate) fn __vex_text_nfc(p: *const u8, len: u64, out_p: *mut *const u8, out_l: *mut u64);
    pub(crate) fn __vex_text_is_valid_utf8(p: *const u8, len: u64) -> u8;
    pub(crate) fn __vex_text_from_utf8(
        arena: *mut u8,
        p: *const u8,
        len: u64,
        start: u64,
        end: u64,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        out_p: *mut *const u8,
        out_l: *mut u64,
    ) -> u8;
    pub(crate) fn __vex_vec_new(cap: u64, size: u64, align: u64) -> *mut u8;
    pub(crate) fn __vex_vec_push(vec: *mut u8, val: *const u8) -> u8;
    pub(crate) fn __vex_vec_get(vec: *const u8, idx: u64, out: *mut u8) -> u8;
    pub(crate) fn __vex_vec_len(vec: *const u8) -> u64;
    pub(crate) fn __vex_vec_free(vec: *mut u8);
    pub(crate) fn __vex_map_new(
        cap: u64,
        key_is_str: u8,
        key_size: u64,
        val_size: u64,
        val_align: u64,
    ) -> *mut u8;
    pub(crate) fn __vex_map_insert(map: *mut u8, key: *const u8, val: *const u8) -> u8;
    pub(crate) fn __vex_map_get(map: *const u8, key: *const u8, out: *mut u8) -> u8;
    pub(crate) fn __vex_map_len(map: *const u8) -> u64;
    pub(crate) fn __vex_map_free(map: *mut u8);
    pub(crate) fn __vex_slotmap_new(cap: u64, size: u64, align: u64, zero_on_free: u8) -> *mut u8;
    pub(crate) fn __vex_slotmap_insert(
        map: *mut u8,
        val: *const u8,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    ) -> u64;
    pub(crate) fn __vex_slotmap_remove(
        map: *mut u8,
        handle: u64,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    ) -> u8;
    pub(crate) fn __vex_slotmap_get(
        map: *const u8,
        handle: u64,
        out: *mut u8,
        is_dev: u8,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        byte_start: u64,
        byte_end: u64,
    ) -> u8;
    pub(crate) fn __vex_slotmap_len(map: *const u8) -> u64;
    pub(crate) fn __vex_slotmap_free(map: *mut u8);
    pub(crate) fn __vex_io_print_scalar(bits: u64, kind: u8, to_stderr: u8);
    pub(crate) fn __vex_io_print(p: *const u8, len: u64);
    pub(crate) fn __vex_io_println(p: *const u8, len: u64);
    pub(crate) fn __vex_io_eprint(p: *const u8, len: u64);
    pub(crate) fn __vex_arena_enter(
        region_id: u32,
        cap: u64,
        zero_on_free: u8,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    ) -> *mut u8;
    pub(crate) fn __vex_arena_alloc(
        arena: *mut u8,
        count: u64,
        size: u64,
        align: u64,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    ) -> *mut u8;
    pub(crate) fn __vex_arena_copy_str(
        arena: *mut u8,
        p: *const u8,
        len: u64,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    ) -> *const u8;
    pub(crate) fn __vex_arena_exit(
        arena: *mut u8,
        region_id: u32,
        zero_on_free: u8,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    );
    pub(crate) fn __vex_arena_concat(
        arena: *mut u8,
        parts: *const [u64; 3],
        count: u64,
        out_len: *mut u64,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    ) -> *const u8;
    pub(crate) fn __vex_dbg_i64(
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        label: *const u8,
        label_len: u64,
        ty: *const u8,
        ty_len: u64,
        val: i64,
    );
    pub(crate) fn __vex_dbg_u64(
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        label: *const u8,
        label_len: u64,
        ty: *const u8,
        ty_len: u64,
        val: u64,
    );
    pub(crate) fn __vex_dbg_f64(
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        label: *const u8,
        label_len: u64,
        ty: *const u8,
        ty_len: u64,
        val: f64,
    );
    pub(crate) fn __vex_dbg_bool(
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        label: *const u8,
        label_len: u64,
        ty: *const u8,
        ty_len: u64,
        val: u8,
    );
    pub(crate) fn __vex_dbg_str(
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        label: *const u8,
        label_len: u64,
        ty: *const u8,
        ty_len: u64,
        val: *const u8,
        val_len: u64,
    );
    pub(crate) fn __vex_dbg_ptr(
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        label: *const u8,
        label_len: u64,
        ty: *const u8,
        ty_len: u64,
        val: u64,
    );
    pub(crate) fn __vex_dbg_struct(
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        label: *const u8,
        label_len: u64,
        ty: *const u8,
        ty_len: u64,
    );
}

// --- std/io (`D-022`) ---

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
        // SAFETY: เปลี่ยนเฉพาะสถานะของเธรดนี้
        unsafe { __vex_rt_stop() };
        return;
    }
    cleanup_std_allocations();
    // SAFETY: โปรเซสกำลังจบ จึงไม่กลับไปรันโค้ด JIT ที่ใช้หน่วยความจำนี้อีก
    unsafe { __vex_rt_cleanup() };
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

/// ตัวเรียกแบบปลอดภัยสำหรับเทสต์ใน `text_runtime`
#[cfg(test)]
pub(crate) mod text {
    use super::*;

    pub(crate) fn str_eq(a: &str, b: &str) -> bool {
        // SAFETY: ptr/len แต่ละคู่มาจาก `str` เดียวกัน
        unsafe { __vex_str_eq(a.as_ptr(), a.len() as u64, b.as_ptr(), b.len() as u64) == 1 }
    }

    pub(crate) fn is_valid_utf8(s: &[u8]) -> bool {
        // SAFETY: ptr/len มาจาก slice เดียวกัน
        unsafe { __vex_text_is_valid_utf8(s.as_ptr(), s.len() as u64) == 1 }
    }

    pub(crate) fn utf8_byte_len(s: &[u8]) -> usize {
        // SAFETY: ptr/len มาจาก slice เดียวกัน
        unsafe { __vex_text_byte_len(s.as_ptr(), s.len() as u64) as usize }
    }

    pub(crate) fn utf8_codepoint_count(s: &str) -> usize {
        // SAFETY: ptr/len มาจาก `str` เดียวกัน
        unsafe { __vex_text_cp_count(s.as_ptr(), s.len() as u64) as usize }
    }

    pub(crate) fn utf8_grapheme_count(s: &str) -> usize {
        // SAFETY: ptr/len มาจาก `str` เดียวกัน
        unsafe { __vex_text_grapheme_count(s.as_ptr(), s.len() as u64) as usize }
    }

    pub(crate) fn grapheme_next(s: &str, byte_idx: usize) -> usize {
        // SAFETY: ptr/len มาจาก `str` เดียวกัน
        unsafe { __vex_text_grapheme_next(s.as_ptr(), s.len() as u64, byte_idx as u64) as usize }
    }

    pub(crate) fn normalize_nfc(s: &str) -> String {
        let (mut p, mut l) = (std::ptr::null(), 0u64);
        // SAFETY: ผลลัพธ์อ่านให้เสร็จก่อนคืนหน่วยความจำด้วย `__vex_rt_cleanup`
        unsafe {
            __vex_text_nfc(s.as_ptr(), s.len() as u64, &raw mut p, &raw mut l);
            assert!(!p.is_null());
            let out = std::slice::from_raw_parts(p, l as usize).to_vec();
            __vex_rt_cleanup();
            String::from_utf8(out).unwrap()
        }
    }
    /// ข้อความที่ `arena_str` สร้างจากค่าเดียว; `kind` ดู `formatScalar` ใน `vexrt.zig`
    pub(crate) fn format_scalar(bits: u64, kind: u64) -> String {
        let (file, mut len) = (std::ptr::null(), 0u64);
        // SAFETY: คัดลอกผลลัพธ์ออกมาก่อนปิด arena ที่เป็นเจ้าของ
        unsafe {
            let arena = __vex_arena_enter(0, 64, 0, file, 0, 0, 0);
            let part = [bits, 0, kind];
            let p = __vex_arena_concat(arena, &raw const part, 1, &raw mut len, file, 0, 0, 0);
            assert!(!p.is_null());
            let out = std::slice::from_raw_parts(p, len as usize).to_vec();
            __vex_arena_exit(arena, 0, 0, file, 0, 0, 0);
            String::from_utf8(out).unwrap()
        }
    }

    pub(crate) fn format_float(val: f64, single: bool) -> String {
        format_scalar(val.to_bits(), if single { 4 } else { 3 })
    }
}
