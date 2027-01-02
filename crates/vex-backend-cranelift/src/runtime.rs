//! ฝั่ง Rust ของ runtime สำหรับ `cranelift-jit`: เริ่มรอบและรับรายงานจาก `rt/vexrt.zig` (`D-039`)
//!
//! เก็บรายงานไว้ใน `thread_local!` แล้วให้โค้ด JIT return ออกมาเอง จึงไม่ unwind ข้ามเฟรม JIT

use std::cell::RefCell;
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
///
/// `testing` ใช้นาฬิกาจำลองและห้าม `os.exit`
pub(crate) fn begin_run(trace_arena: bool, testing: bool) {
    LAST_PANIC.with(|slot| *slot.borrow_mut() = None);
    LAST_TEST_FAILURE.with(|slot| *slot.borrow_mut() = None);
    // SAFETY: เปลี่ยนเฉพาะสถานะของเธรดนี้ และ `receive_report` อยู่ตลอดโปรแกรม
    // ภาษาไม่มีผลเพราะตัวรับได้ข้อความทั้งสองภาษา
    unsafe {
        __vex_rt_begin(
            Some(receive_report),
            0,
            u8::from(trace_arena),
            u8::from(testing),
        )
    };
}

/// ค่าของ `os.args()` ในรอบนี้; ต้องอยู่จนกว่าจะเรียก `end_run`
pub(crate) struct ProgramArgs<'a> {
    list: Vec<Str>,
    text: std::marker::PhantomData<&'a str>,
}

impl<'a> ProgramArgs<'a> {
    pub(crate) fn new(args: impl Iterator<Item = &'a str>) -> Self {
        let list = args
            .map(|arg| Str {
                ptr: arg.as_ptr(),
                len: arg.len() as u64,
            })
            .collect();
        Self {
            list,
            text: std::marker::PhantomData,
        }
    }

    pub(crate) fn install(&mut self) {
        // SAFETY: ผู้เรียกเก็บ `self` ไว้จน `end_run` ล้างตัวชี้นี้
        unsafe { __vex_rt_set_args(self.list.as_mut_ptr(), self.list.len() as u64) };
    }
}

/// คืนหน่วยความจำของรอบนี้; เรียกหลังฟังก์ชันของ Vex คืนค่าแล้วเท่านั้น
pub(crate) fn end_run() {
    // SAFETY: ไม่มีโค้ด JIT ใช้หน่วยความจำนี้อยู่แล้ว
    unsafe { __vex_rt_cleanup() };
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
    let (code, kind) = match code {
        _ if r.kind == REPORT_UNHANDLED_ERR => ("E0910", "unhandled_result_err"),
        _ if r.kind == REPORT_FORBIDDEN_EXIT => ("E0910", "forbidden_os_exit_in_test"),
        "E0911" => ("E0911", "stale_slotmap_handle"),
        "E0214" => ("E0214", "contract_violation"),
        "E0912" => ("E0912", "slice_bounds"),
        "E0913" => ("E0913", "division_by_zero"),
        _ => ("E0910", "runtime_panic"),
    };
    let span = (r.kind == REPORT_PANIC).then(|| Span {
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

/// ตรงกับ `Report` ใน `vexrt.zig`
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
const REPORT_PANIC: u32 = 0;
const REPORT_UNHANDLED_ERR: u32 = 1;
const REPORT_TEST_FAILURE: u32 = 2;
const REPORT_FORBIDDEN_EXIT: u32 = 3;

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
        testing: u8,
    );
    fn __vex_rt_set_args(args: *mut Str, len: u64);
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
    pub(crate) fn __vex_io_read_line(out_p: *mut *const u8, out_l: *mut u64) -> u8;
    pub(crate) fn __vex_os_args(out_p: *mut *mut Str, out_l: *mut u64) -> u8;
    pub(crate) fn __vex_os_getenv(
        key: *const u8,
        key_len: u64,
        out_p: *mut *const u8,
        out_l: *mut u64,
    ) -> u8;
    pub(crate) fn __vex_os_exit(code: i32);
    pub(crate) fn __vex_clock_now_ms() -> u64;
    pub(crate) fn __vex_net_tcp_connect(
        addr: *const u8,
        addr_len: u64,
        out_p: *mut *const u8,
        out_l: *mut u64,
    ) -> i32;
    pub(crate) fn __vex_fs_exists(path: *const u8, path_len: u64, out: *mut u8) -> u8;
    pub(crate) fn __vex_fs_is_dir(path: *const u8, path_len: u64, out: *mut u8) -> u8;
    pub(crate) fn __vex_fs_create_dir(path: *const u8, path_len: u64, out: *mut u8) -> u8;
    pub(crate) fn __vex_fs_remove_file(path: *const u8, path_len: u64, out: *mut u8) -> u8;
    pub(crate) fn __vex_fs_remove_dir(path: *const u8, path_len: u64, out: *mut u8) -> u8;
    pub(crate) fn __vex_fs_rename(
        from: *const u8,
        from_len: u64,
        to: *const u8,
        to_len: u64,
        out: *mut u8,
    ) -> u8;
    pub(crate) fn __vex_fs_read_file(
        path: *const u8,
        path_len: u64,
        buf: *mut u8,
        buf_len: u64,
        out: *mut u8,
    ) -> u8;
    pub(crate) fn __vex_fs_read_to_vec(
        path: *const u8,
        path_len: u64,
        out_vec: *mut u8,
        max_bytes: u64,
        out: *mut u8,
    ) -> u8;
    pub(crate) fn __vex_fs_write_file(
        path: *const u8,
        path_len: u64,
        data: *const u8,
        data_len: u64,
        out: *mut u8,
    ) -> u8;
    pub(crate) fn __vex_fs_append_file(
        path: *const u8,
        path_len: u64,
        data: *const u8,
        data_len: u64,
        out: *mut u8,
    ) -> u8;
    pub(crate) fn __vex_fs_read_dir(
        arena: *mut u8,
        path: *const u8,
        path_len: u64,
        names: *mut u8,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
        out: *mut u8,
    ) -> u8;
    pub(crate) fn __vex_process_run(
        has_dir: u8,
        dir: *const u8,
        dir_len: u64,
        args: *const u8,
        args_len: u64,
        out: *mut u8,
    ) -> u8;
    pub(crate) fn __vex_process_capture(
        has_dir: u8,
        dir: *const u8,
        dir_len: u64,
        args: *const u8,
        args_len: u64,
        out_vec: *mut u8,
        err_vec: *mut u8,
        max_bytes: u64,
        out: *mut u8,
    ) -> u8;
    pub(crate) fn __vex_fmt_append(out_vec: *mut u8, kind: u8, bits: u64, param: u64) -> u8;
    pub(crate) fn __vex_fmt_arena(
        arena: *mut u8,
        kind: u8,
        bits: u64,
        param: u64,
        out_len: *mut u64,
        file: *const u8,
        file_len: u64,
        line: u32,
        col: u32,
    ) -> *const u8;
    pub(crate) fn __vex_vec_new(cap: u64, size: u64, align: u64) -> *mut u8;
    pub(crate) fn __vex_vec_push(vec: *mut u8, val: *const u8) -> u8;
    pub(crate) fn __vex_vec_append_text(vec: *mut u8, parts: *const [u64; 3], count: u64) -> u8;
    pub(crate) fn __vex_vec_get(vec: *const u8, idx: u64, out: *mut u8) -> u8;
    pub(crate) fn __vex_vec_pop(vec: *mut u8, out: *mut u8) -> u8;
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
    pub(crate) fn __vex_map_insert_word8(map: *mut u8, key: u64, val: *const u8) -> u8;
    pub(crate) fn __vex_map_get_word8(map: *const u8, key: u64, out: *mut u8) -> u8;
    pub(crate) fn __vex_map_len(map: *const u8) -> u64;
    pub(crate) fn __vex_map_free(map: *mut u8);
    pub(crate) fn __vex_scope_enter() -> *mut u8;
    pub(crate) fn __vex_scope_exit(scope: *mut u8, early: u8);
    pub(crate) fn __vex_task_spawn(
        scope: *mut u8,
        thunk: *const u8,
        drop_thunk: *const u8,
        payload: *const u8,
        payload_len: u64,
        result_offset: u64,
        result_size: u64,
    ) -> *mut u8;
    pub(crate) fn __vex_task_join(task: *mut u8, result_out: *mut u8, result_size: u64);
    pub(crate) fn __vex_live_detach(ptr: *mut u8, kind: u8);
    pub(crate) fn __vex_live_attach(ptr: *mut u8, kind: u8);
    pub(crate) fn __vex_scope_is_cancelled(scope: *const u8) -> u8;
    pub(crate) fn __vex_scope_cancel(scope: *mut u8);
    pub(crate) fn __vex_chan_new(
        cap: u64,
        elem_size: u64,
        elem_align: u64,
        drop_elem_thunk: *const u8,
    ) -> *mut u8;
    pub(crate) fn __vex_chan_send(chan: *mut u8, val: *const u8, err_out: *mut u8) -> u8;
    pub(crate) fn __vex_chan_recv(chan: *mut u8, out: *mut u8) -> u8;
    pub(crate) fn __vex_chan_close(chan: *mut u8);
    pub(crate) fn __vex_chan_free(chan: *mut u8);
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
