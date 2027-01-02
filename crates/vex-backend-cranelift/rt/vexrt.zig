//! runtime ของ Vex ชุดเดียวที่ทั้ง `vex run` และ `vex build` ใช้ (`D-039`)
//!
//! ห้ามเขียนฟังก์ชันในไฟล์นี้ซ้ำใน `runtime.rs` หรือ C shim ของ `object.rs`
const std = @import("std");
const builtin = @import("builtin");

extern fn realloc(ptr: ?*anyopaque, size: usize) ?*anyopaque;
extern fn calloc(count: usize, size: usize) ?*anyopaque;
extern fn free(ptr: ?*anyopaque) void;
extern fn write(fd: c_int, ptr: [*]const u8, len: usize) isize;
extern fn access(path: [*:0]const u8, mode: c_int) c_int;
extern fn open(path: [*:0]const u8, flags: std.c.O, ...) c_int;
extern fn read(fd: c_int, buf: [*]u8, len: usize) isize;
extern fn close(fd: c_int) c_int;
extern fn mkdir(path: [*:0]const u8, mode: std.c.mode_t) c_int;
extern fn unlink(path: [*:0]const u8) c_int;
extern fn rmdir(path: [*:0]const u8) c_int;
extern fn rename(from: [*:0]const u8, to: [*:0]const u8) c_int;
extern fn readlink(path: [*:0]const u8, buf: [*]u8, len: usize) isize;
extern fn closedir(dir: *std.c.DIR) c_int;
extern fn fork() c_int;
extern fn _exit(code: c_int) noreturn;
extern fn execve(path: [*:0]const u8, argv: [*:null]const ?[*:0]const u8, envp: [*:null]const ?[*:0]const u8) c_int;
extern fn waitpid(pid: c_int, status: *c_int, options: c_int) c_int;
extern fn chdir(path: [*:0]const u8) c_int;
extern fn pipe(fds: *[2]c_int) c_int;
extern fn fcntl(fd: c_int, cmd: c_int, ...) c_int;
extern fn dup2(oldfd: c_int, newfd: c_int) c_int;
extern fn kill(pid: c_int, sig: c_int) c_int;
extern fn poll(fds: [*]std.c.pollfd, nfds: std.c.nfds_t, timeout: c_int) c_int;
// บน macOS รุ่น x86_64 ชื่อเดิมของสองตัวนี้คืน `dirent` แบบเก่า
const inode64 = if (is_mac and builtin.cpu.arch == .x86_64) "$INODE64" else "";
const opendir = @extern(*const fn ([*:0]const u8) callconv(.c) ?*std.c.DIR, .{ .name = "opendir" ++ inode64 });
const readdir = @extern(*const fn (*std.c.DIR) callconv(.c) ?*std.c.dirent, .{ .name = "readdir" ++ inode64 });
extern fn exit(code: c_int) noreturn;
extern fn getentropy(out: *anyopaque, len: usize) c_int;
extern fn getenv(name: [*:0]const u8) ?[*:0]const u8;
extern fn clock_gettime(clock: c_int, out: *std.c.timespec) c_int;
extern fn getline(line: *?[*]u8, cap: *usize, stream: *File) isize;
extern fn feof(stream: *File) c_int;
extern fn fflush(stream: *File) c_int;
const Pthread = ?*anyopaque;
const PthreadStart = *const fn (?*anyopaque) callconv(.c) ?*anyopaque;
extern fn pthread_create(thread: *Pthread, attr: ?*const anyopaque, start: PthreadStart, arg: ?*anyopaque) c_int;
extern fn pthread_attr_init(attr: *std.c.pthread_attr_t) c_int;
extern fn pthread_attr_setstacksize(attr: *std.c.pthread_attr_t, size: usize) c_int;
extern fn pthread_attr_destroy(attr: *std.c.pthread_attr_t) c_int;
extern fn pthread_join(thread: Pthread, retval: ?*?*anyopaque) c_int;
extern fn pthread_exit(retval: ?*anyopaque) noreturn;
extern fn pthread_mutex_lock(mutex: *std.c.pthread_mutex_t) c_int;
extern fn pthread_mutex_unlock(mutex: *std.c.pthread_mutex_t) c_int;
extern fn pthread_mutex_destroy(mutex: *std.c.pthread_mutex_t) c_int;
extern fn pthread_cond_wait(cond: *std.c.pthread_cond_t, mutex: *std.c.pthread_mutex_t) c_int;
extern fn pthread_cond_signal(cond: *std.c.pthread_cond_t) c_int;
extern fn pthread_cond_broadcast(cond: *std.c.pthread_cond_t) c_int;
extern fn pthread_cond_destroy(cond: *std.c.pthread_cond_t) c_int;
extern fn sched_yield() c_int;
/// `FILE` ของ C ใช้ร่วมกับโค้ดที่เรียกผ่าน `extern "C"` เพื่อให้ข้อมูลเข้าและออกเรียงตามลำดับ
const File = opaque {};
const is_mac = builtin.os.tag == .macos;
const has_futex = builtin.os.tag == .linux;
const c_stdin = @extern(**File, .{ .name = if (is_mac) "__stdinp" else "stdin" });
const c_stdout = @extern(**File, .{ .name = if (is_mac) "__stdoutp" else "stdout" });
const errno = @extern(*const fn () callconv(.c) *c_int, .{
    .name = if (is_mac) "__error" else "__errno_location",
});

/// บั๊กใน runtime เอง (เกินขอบเขต, overflow) ต้องหยุดทันที (`P1`)
pub const panic = std.debug.FullPanic(struct {
    fn stop(msg: []const u8, _: ?usize) noreturn {
        for ([_][]const u8{ "error[E0910]: internal runtime error: ", msg, "\n" }) |part| _ = write(2, part.ptr, part.len);
        exit(1);
    }
}.stop);

fn alloc(comptime T: type, count: usize) ?[]T {
    const bytes = std.math.mul(usize, count, @sizeOf(T)) catch return null;
    const raw = realloc(null, @max(bytes, 1)) orelse return null;
    return @as([*]T, @ptrCast(@alignCast(raw)))[0..count];
}

fn view(ptr: ?[*]const u8, len: u64) []const u8 {
    const p = ptr orelse return "";
    return p[0..@intCast(len)];
}

/// ตำแหน่งในซอร์ส; ชื่อไฟล์ชี้ข้อมูลคงที่ของโปรแกรม
const Origin = struct {
    file: []const u8 = "",
    line: u32 = 0,
    col: u32 = 0,

    fn describe(at: Origin, msg: *Message, name: []const u8) void {
        if (at.file.len > 0) return msg.frame(name, at, "");
        msg.put(name);
        msg.put("<unknown>");
    }
};

/// ล้างแบบที่คอมไพเลอร์ตัดทิ้งไม่ได้
fn wipe(bytes: []u8) void {
    @memset(@as([]volatile u8, bytes), 0);
}

/// หน่วยความจำที่มีอายุเท่าการรันหนึ่งครั้ง; `vex run`/`vex test` คืนด้วย `__vex_rt_cleanup`
/// ส่วนโปรแกรมจาก `vex build` ให้ระบบปฏิบัติการคืนตอนจบ
const Kept = struct { next: ?*Kept, ptr: *anyopaque };
threadlocal var kept: ?*Kept = null;

fn keep(ptr: *anyopaque) bool {
    const node = &(alloc(Kept, 1) orelse return false)[0];
    node.* = .{ .next = kept, .ptr = ptr };
    kept = node;
    return true;
}

/// container ที่ยังไม่ถูกคืน; panic ใน `vex run` ข้ามคำสั่งคืนได้ จึงต้องเก็บกวาดภายหลัง
const Live = struct {
    prev: ?*Live = null,
    next: ?*Live = null,
    destroy: *const fn (*Live) void,

    fn link(node: *Live) void {
        node.prev = null;
        node.next = live;
        if (live) |head| head.prev = node;
        live = node;
    }
    fn unlink(node: *Live) void {
        if (node.prev) |prev| prev.next = node.next else live = node.next;
        if (node.next) |after| after.prev = node.prev;
        node.prev = null;
        node.next = null;
    }
};
threadlocal var live: ?*Live = null;

fn findLiveScope() ?*Live {
    var cur = live;
    while (cur) |node| : (cur = node.next) {
        if (node.destroy == Scope.destroy) return node;
    }
    return null;
}

/// คืนหน่วยความจำของรอบนี้; สถานะ panic และ trace ยังอ่านได้จนกว่าจะเริ่มรอบใหม่
export fn __vex_rt_cleanup() void {
    trace_arena = false;
    testing = false;
    args = null;
    // ปิด `@scope` ก่อนเสมอเพื่อให้ child threads จบครบก่อนคืน `Channel` ที่สร้างข้างใน (`D-041`)
    while (findLiveScope()) |node| node.destroy(node);
    while (live) |node| node.destroy(node);
    dropCachedArena();
    while (kept) |node| {
        kept = node.next;
        free(node.ptr);
        free(node);
    }
}

// --- panic และ trace (`D-013`, `D-021`) ---
// เก็บเฉพาะตำแหน่ง ห้ามเก็บค่าของโปรแกรม (`INH-002`)

const Str = extern struct {
    ptr: ?[*]const u8,
    len: u64,

    fn of(text: []const u8) Str {
        return .{ .ptr = text.ptr, .len = text.len };
    }
    fn get(s: Str) []const u8 {
        return view(s.ptr, s.len);
    }
};
/// ข้อผิดพลาดที่ทำให้หยุด; ตรงกับ `Report` ใน `runtime.rs` และใช้ได้เฉพาะระหว่างที่ตัวรับทำงาน
const Report = extern struct {
    code: Str,
    en: Str,
    th: Str,
    file: Str = .of(""),
    byte_start: u64 = 0,
    byte_end: u64 = 0,
    line: u32 = 0,
    col: u32 = 0,
    kind: Kind,

    const Kind = enum(u32) { panic, unhandled_err, test_failure, forbidden_exit };

    fn print(r: *const Report) void {
        var out: Out = .{ .fd = 2 };
        const msg = (if (thai) r.th else r.en).get();
        if (r.kind == .test_failure) {
            out.put("test failed at ");
            out.place(r.file.get(), r.line, r.col);
            out.put(": ");
            out.put(msg);
        } else {
            out.put("error[");
            out.put(r.code.get());
            out.put("]: ");
            out.put(msg);
        }
        if (r.kind == .panic) {
            out.put("\n  --> ");
            out.place(r.file.get(), r.line, r.col);
            out.field(" (bytes ", r.byte_start);
            out.field("..", r.byte_end);
            out.put(")");
        }
        out.put("\n");
        out.flush();
    }
};
const Receiver = *const fn (*const Report) callconv(.c) void;

/// จุดเดียวที่สองทางต่างกัน: `vex run` มีตัวรับจดไว้แล้วกลับมาให้โค้ดที่คอมไพล์ return ออกไปเอง
/// ส่วนโปรแกรมจาก `vex build` ไม่มี จึงพิมพ์แล้วจบทันที
threadlocal var receiver: ?Receiver = null;
threadlocal var stopped = false;
threadlocal var thai = false;
threadlocal var trace_arena = false;
/// `vex test`: นาฬิกาเดินทีละ 1 จาก 0 และห้าม `os.exit` (`D-022`, `BUG-009`)
threadlocal var testing = false;
threadlocal var virtual_ms: u64 = 0;

/// เริ่มรอบใหม่ของเธรดนี้
export fn __vex_rt_begin(on_report: ?Receiver, use_thai: u8, arena_events: u8, in_test: u8) void {
    receiver = on_report;
    thai = use_thai != 0;
    trace_arena = arena_events != 0;
    testing = in_test != 0;
    virtual_ms = 0;
    stopped = false;
    err_trace = .{};
    exec_trace.clear();
}
/// `main` ของโปรแกรมจาก `vex build`; `VEX_LANG` ชนะภาษาที่เลือกตอน build
export fn __vex_rt_main(argc: c_int, argv: [*]const [*:0]const u8, build_thai: u8, entry: *const fn () callconv(.c) i32) c_int {
    var use_thai = build_thai;
    if (getenv("VEX_LANG")) |lang| {
        if (std.mem.eql(u8, std.mem.span(lang), "th")) use_thai = 1;
        if (std.mem.eql(u8, std.mem.span(lang), "en")) use_thai = 0;
    }
    const events = if (getenv("VEX_TRACE_ARENA")) |on| std.mem.eql(u8, std.mem.span(on), "1") else false;
    __vex_rt_begin(null, use_thai, @intFromBool(events), 0);
    raw_args = argv[0..@intCast(@max(argc, 0))];
    return entry();
}
export fn __vex_panicked() u8 {
    return @intFromBool(stopped);
}

fn stop(report: Report) void {
    const receive = receiver orelse {
        report.print();
        exit(1);
    };
    // `t.Fail` จบเฉพาะฟังก์ชันที่เรียก
    if (report.kind != .test_failure) stopped = true;
    receive(&report);
}

export fn __vex_panic(code: ?[*]const u8, code_len: u64, en: ?[*]const u8, en_len: u64, th: ?[*]const u8, th_len: u64, file: ?[*]const u8, file_len: u64, line: u32, col: u32, byte_start: u64, byte_end: u64) void {
    stop(.{
        .code = .{ .ptr = code, .len = code_len },
        .en = .{ .ptr = en, .len = en_len },
        .th = .{ .ptr = th, .len = th_len },
        .file = .{ .ptr = file, .len = file_len },
        .line = line,
        .col = col,
        .byte_start = byte_start,
        .byte_end = byte_end,
        .kind = .panic,
    });
}
export fn __vex_test_fail(msg: ?[*]const u8, msg_len: u64, file: ?[*]const u8, file_len: u64, line: u32, col: u32) void {
    const text: Str = .{ .ptr = msg, .len = msg_len };
    stop(.{ .code = .of("E0910"), .en = text, .th = text, .file = .{ .ptr = file, .len = file_len }, .line = line, .col = col, .kind = .test_failure });
}

/// เก็บ `size` ตัวล่าสุด และนับตัวที่ถูกทับ
fn Ring(comptime T: type, comptime size: usize) type {
    return struct {
        items: [size]T = undefined,
        head: usize = 0,
        len: usize = 0,
        dropped: u64 = 0,

        const Self = @This();
        fn clear(ring: *Self) void {
            ring.head = 0;
            ring.len = 0;
            ring.dropped = 0;
        }
        fn push(ring: *Self, item: T) void {
            if (ring.len < size) {
                ring.items[(ring.head + ring.len) % size] = item;
                ring.len += 1;
            } else {
                ring.items[ring.head] = item;
                ring.head = (ring.head + 1) % size;
                ring.dropped += 1;
            }
        }
        /// ตัวที่ `i` นับจากเก่าสุด
        fn at(ring: *const Self, i: usize) *const T {
            return &ring.items[(ring.head + i) % size];
        }
    };
}

/// Error Return Trace: จุดกำเนิด `Err(...)` ไม่ถูกทับ แม้ `?` จะเกิน 15 จุด (`BUG-005`)
const ErrTrace = struct {
    origin: ?Origin = null,
    passed: Ring(Origin, 15) = .{},

    /// จำนวนไบต์ที่พอสำหรับทุกบรรทัด
    fn room(t: *const ErrTrace) usize {
        var total: usize = 128;
        if (t.origin) |o| total += o.file.len + 40;
        for (0..t.passed.len) |i| total += t.passed.at(i).file.len + 40;
        return total;
    }
};
threadlocal var err_trace: ErrTrace = .{};

export fn __vex_err_trace_clear() void {
    err_trace.origin = null;
    err_trace.passed.clear();
}
/// `kind`: 0 = จุดกำเนิด `Err(...)`, 1 = จุดส่งต่อ `?`
export fn __vex_err_trace_push(file: ?[*]const u8, file_len: u64, line: u32, col: u32, kind: u8) void {
    const at: Origin = .{ .file = view(file, file_len), .line = line, .col = col };
    if (kind != 0) return err_trace.passed.push(at);
    err_trace.origin = at;
    err_trace.passed.clear();
}
/// `main` คืน `Err`
export fn __vex_err_trace_report() void {
    const room = err_trace.room();
    const buf = alloc(u8, room * 2);
    defer if (buf) |b| free(b.ptr);
    const en_head = "unhandled `Err` returned from `main`";
    const th_head = "ฟังก์ชัน `main` คืนค่า `Err` ที่ยังไม่ได้จัดการ";
    var en: Message = .{ .buf = if (buf) |b| b[0..room] else &.{} };
    var th: Message = .{ .buf = if (buf) |b| b[room..] else &.{} };
    en.put(en_head);
    th.put(th_head);
    if (err_trace.origin) |at| for ([_]*Message{ &en, &th }) |msg| msg.frame("\n  at ", at, " (Err)");
    if (err_trace.passed.dropped > 0) {
        en.field("\n  ... (", err_trace.passed.dropped);
        en.put(" older frames dropped)");
        th.field("\n  ... (ละเว้นเฟรมเก่ากว่า ", err_trace.passed.dropped);
        th.put(" เฟรม)");
    }
    for (0..err_trace.passed.len) |i| {
        for ([_]*Message{ &en, &th }) |msg| msg.frame("\n  at ", err_trace.passed.at(i).*, " (?)");
    }
    stop(.{ .code = .of("E0910"), .en = .of(en.text(en_head)), .th = .of(th.text(th_head)), .kind = .unhandled_err });
}
/// ส่ง Error Return Trace ให้ `emit` ทีละบรรทัด
export fn __vex_rt_err_trace(ctx: ?*anyopaque, emit: *const fn (?*anyopaque, ?[*]const u8, u64) callconv(.c) void) void {
    const buf = alloc(u8, err_trace.room()) orelse return;
    defer free(buf.ptr);
    var msg: Message = .{ .buf = buf };
    if (err_trace.origin) |at| {
        msg.frame("", at, " (Err)");
        emit(ctx, msg.buf.ptr, msg.len);
    }
    if (err_trace.passed.dropped > 0) {
        msg.len = 0;
        msg.field("... (", err_trace.passed.dropped);
        msg.put(" older frames dropped)");
        emit(ctx, msg.buf.ptr, msg.len);
    }
    for (0..err_trace.passed.len) |i| {
        msg.len = 0;
        msg.frame("", err_trace.passed.at(i).*, " (?)");
        emit(ctx, msg.buf.ptr, msg.len);
    }
}

/// เหตุการณ์ของ `--trace`; ตรงกับ `TraceEvent` ใน `runtime.rs`
const TraceEvent = extern struct { function: Str, file: Str, block: u32, line: u32, col: u32, kind: u32 };
threadlocal var exec_trace: Ring(TraceEvent, 256) = .{};

export fn __vex_trace_event(kind: u8, func: ?[*]const u8, func_len: u64, block: u32, file: ?[*]const u8, file_len: u64, line: u32, col: u32) void {
    exec_trace.push(.{
        .function = .{ .ptr = func, .len = func_len },
        .file = .{ .ptr = file, .len = file_len },
        .block = block,
        .line = line,
        .col = col,
        .kind = kind,
    });
}
/// เหตุการณ์ที่ `i` นับจากเก่าสุด หรือ null เมื่อหมด
export fn __vex_rt_trace_at(i: u64) ?*const TraceEvent {
    return if (i < exec_trace.len) exec_trace.at(@intCast(i)) else null;
}
export fn __vex_rt_trace_dropped() u64 {
    return exec_trace.dropped;
}

/// ข้อความที่ประกอบตอนหยุด; ถ้าจองบัฟเฟอร์ไม่ได้จะเหลือแค่หัวข้อความ
const Message = struct {
    buf: []u8,
    len: usize = 0,

    fn text(msg: *const Message, head: []const u8) []const u8 {
        return if (msg.len > 0) msg.buf[0..msg.len] else head;
    }
    fn put(msg: *Message, bytes: []const u8) void {
        const n = @min(bytes.len, msg.buf.len - msg.len);
        @memcpy(msg.buf[msg.len..][0..n], bytes[0..n]);
        msg.len += n;
    }
    fn field(msg: *Message, name: []const u8, value: u64) void {
        const number = formatScalar(value, 0);
        msg.put(name);
        msg.put(number.text());
    }
    fn frame(msg: *Message, before: []const u8, at: Origin, after: []const u8) void {
        msg.put(before);
        msg.put(at.file);
        msg.field(":", at.line);
        msg.field(":", at.col);
        msg.put(after);
    }
};

// --- `@arena` ---

/// ส่วนที่โค้ดที่คอมไพล์อ่านและเขียนเอง; ลำดับและขนาดต้องตรงกับ `emit_arena_alloc` ใน `lower.rs`
const Bump = extern struct {
    used: u64 = 0,
    /// จองเองได้ถึงตรงนี้ เกินแล้วต้องเรียก `__vex_arena_alloc`; เป็น 0 เมื่อต้องรายงานทุกการจอง
    fast_end: u64,
    base: [*]u8,
};
/// เก็บบัฟเฟอร์ `@arena` ที่ไม่ใช่ `zero_on_free` ไว้ใช้ซ้ำในเธรดเดิม เพื่อลด `mmap`/`munmap` ในลูป
const CachedArena = struct {
    base: [*]u8,
    alloc_cap: usize,
    dirty: usize,
};
const MAX_CACHED_ARENA_BYTES: usize = 32 * 1024 * 1024;
threadlocal var cached_arena: ?CachedArena = null;

fn dropCachedArena() void {
    if (cached_arena) |c| {
        free(c.base);
        cached_arena = null;
    }
}

/// ที่เก็บก้อนเดียวที่คืนพร้อมกันเมื่อจบขอบเขต; ห้าม log สิ่งที่เก็บ (`INH-002`)
const Arena = struct {
    live: Live = .{ .destroy = destroy },
    bump: Bump,
    buf: []u8,
    alloc_cap: usize,
    region_id: u32,
    zero_on_free: bool,

    fn destroy(node: *Live) void {
        const a: *Arena = @fieldParentPtr("live", node);
        node.unlink();
        if (a.zero_on_free) wipe(a.filled());
        free(a.buf.ptr);
        free(a);
    }
    fn of(handle: ?*Bump) ?*Arena {
        return @fieldParentPtr("bump", handle orelse return null);
    }
    fn filled(a: *const Arena) []u8 {
        return a.buf[0..@intCast(a.bump.used)];
    }
    /// JSON หนึ่งบรรทัดต่อเหตุการณ์ออก stderr เมื่อเปิด `--trace-arena` หรือ `VEX_TRACE_ARENA=1`
    fn trace(a: *const Arena, event: []const u8, at: Origin) void {
        if (!trace_arena) return;
        var out: Out = .{ .fd = 2 };
        out.put("{\"event\":\"");
        out.put(event);
        out.field("\",\"region_id\":", a.region_id);
        out.put(",\"file\":\"");
        out.json(at.file);
        out.field("\",\"line\":", at.line);
        out.field(",\"col\":", at.col);
        out.field(",\"capacity_bytes\":", a.buf.len);
        out.field(",\"used_bytes\":", a.bump.used);
        // arena ไม่ถอยกลับ จุดสูงสุดจึงเท่ากับที่ใช้อยู่เสมอ
        out.field(",\"peak_bytes\":", a.bump.used);
        out.put(",\"zero_on_free\":");
        out.put(if (a.zero_on_free) "true}\n" else "false}\n");
        out.flush();
    }
};
/// คืน null เมื่อจองไม่ได้
export fn __vex_arena_enter(region_id: u32, cap: u64, zero_on_free: u8, file: ?[*]const u8, file_len: u64, line: u32, col: u32) ?*Bump {
    const size = std.math.cast(usize, cap) orelse return null;
    var base: [*]u8 = undefined;
    var alloc_cap: usize = undefined;
    if (zero_on_free == 0) {
        if (cached_arena) |c| {
            if (c.alloc_cap >= size and c.alloc_cap <= @max(size *| 4, 65536)) {
                cached_arena = null;
                if (c.dirty > 0) @memset(c.base[0..c.dirty], 0);
                base = c.base;
                alloc_cap = c.alloc_cap;
            } else {
                const raw = calloc(@max(size, 1), 1) orelse fresh: {
                    dropCachedArena();
                    break :fresh calloc(@max(size, 1), 1) orelse return null;
                };
                base = @ptrCast(raw);
                alloc_cap = @max(size, 1);
            }
        } else {
            const raw = calloc(@max(size, 1), 1) orelse return null;
            base = @ptrCast(raw);
            alloc_cap = @max(size, 1);
        }
    } else {
        // โค้ดที่คอมไพล์ถือว่าพื้นที่ใหม่เป็นศูนย์
        const raw = calloc(@max(size, 1), 1) orelse fresh: {
            if (cached_arena == null) return null;
            dropCachedArena();
            break :fresh calloc(@max(size, 1), 1) orelse return null;
        };
        base = @ptrCast(raw);
        alloc_cap = @max(size, 1);
    }
    const a = &(alloc(Arena, 1) orelse {
        free(base);
        return null;
    })[0];
    a.* = .{
        .bump = .{ .fast_end = if (trace_arena) 0 else size, .base = base },
        .buf = base[0..size],
        .alloc_cap = alloc_cap,
        .region_id = region_id,
        .zero_on_free = zero_on_free != 0,
    };
    a.live.link();
    a.trace("arena_enter", .{ .file = view(file, file_len), .line = line, .col = col });
    return &a.bump;
}
/// คืน null เมื่อเกินความจุ โดยของเดิมไม่เปลี่ยน
export fn __vex_arena_alloc(arena: ?*Bump, count: u64, size: u64, alignment: u64, file: ?[*]const u8, file_len: u64, line: u32, col: u32) ?[*]u8 {
    const a = Arena.of(arena) orelse return null;
    const total = std.math.mul(u64, count, size) catch return null;
    const unit = @max(alignment, 1);
    const start = std.math.add(u64, a.bump.used, (unit - a.bump.used % unit) % unit) catch return null;
    const end = std.math.add(u64, start, total) catch return null;
    if (end > a.buf.len) return null;
    a.bump.used = end;
    a.trace("arena_alloc", .{ .file = view(file, file_len), .line = line, .col = col });
    return a.buf.ptr + @as(usize, @intCast(start));
}
/// คัดลอก `str` โดยมี NUL ปิดท้าย; คืน null เมื่อ arena เต็ม
export fn __vex_arena_copy_str(arena: ?*Bump, p: ?[*]const u8, len: u64, file: ?[*]const u8, file_len: u64, line: u32, col: u32) ?[*]const u8 {
    const needed = std.math.add(u64, len, 1) catch return null;
    const dst = (__vex_arena_alloc(arena, needed, 1, 1, file, file_len, line, col) orelse return null)[0..@intCast(needed)];
    const text = view(p, len);
    @memcpy(dst[0..text.len], text);
    dst[dst.len - 1] = 0;
    return dst.ptr;
}
export fn __vex_arena_exit(arena: ?*Bump, _: u32, _: u8, file: ?[*]const u8, file_len: u64, line: u32, col: u32) void {
    const a = Arena.of(arena) orelse return;
    const at: Origin = .{ .file = view(file, file_len), .line = line, .col = col };
    if (a.zero_on_free) {
        wipe(a.filled());
        a.trace("arena_zero_wipe", at);
        a.trace("arena_free", at);
        Arena.destroy(&a.live);
        return;
    }
    a.trace("arena_free", at);
    if (a.alloc_cap <= MAX_CACHED_ARENA_BYTES) {
        a.live.unlink();
        dropCachedArena();
        cached_arena = .{
            .base = a.buf.ptr,
            .alloc_cap = a.alloc_cap,
            .dirty = @intCast(a.bump.used),
        };
        free(a);
        return;
    }
    Arena.destroy(&a.live);
}

// --- std/text (`D-022`) ---

/// ช่วงอักขระขยาย grapheme cluster แบบ inclusive (`KL-001`): ไทยรวม `ำ`, ลาว, combining mark, VS, ZWJ
const Range = struct { u21, u21 };
const extenders = [_]Range{
    .{ 0xE31, 0xE31 },
    .{ 0xE33, 0xE3A },
    .{ 0xE47, 0xE4E },
    .{ 0xEB1, 0xEB1 },
    .{ 0xEB3, 0xEBC },
    .{ 0xEC8, 0xECD },
    .{ 0x300, 0x36F },
    .{ 0x1AB0, 0x1AFF },
    .{ 0x1DC0, 0x1DFF },
    .{ 0x20D0, 0x20FF },
    .{ 0xFE20, 0xFE2F },
    .{ 0xFE00, 0xFE0F },
    .{ 0x200D, 0x200D },
};
/// ช่วง Canonical Combining Class: ต้น, ท้าย, class; ช่วงแคบต้องมาก่อนช่วงกว้างที่ครอบมัน
const classes = [_]struct { u21, u21, u8 }{
    .{ 0xE3A, 0xE3A, 9 },
    .{ 0xE38, 0xE39, 103 },
    .{ 0xE48, 0xE4B, 107 },
    .{ 0x327, 0x327, 202 },
    .{ 0x316, 0x333, 220 },
    .{ 0x300, 0x314, 230 },
    .{ 0x33E, 0x344, 230 },
    .{ 0x346, 0x34E, 230 },
};
/// คู่ที่ประกอบกันได้ใน NFC: ฐาน, mark, ผลลัพธ์
const pairs = [_]struct { u21, u21, u21 }{
    .{ 0x61, 0x300, 0xE0 },
    .{ 0x61, 0x301, 0xE1 },
    .{ 0x61, 0x302, 0xE2 },
    .{ 0x61, 0x303, 0xE3 },
    .{ 0x61, 0x308, 0xE4 },
    .{ 0x65, 0x300, 0xE8 },
    .{ 0x65, 0x301, 0xE9 },
    .{ 0x65, 0x302, 0xEA },
    .{ 0x65, 0x308, 0xEB },
    .{ 0x69, 0x300, 0xEC },
    .{ 0x69, 0x301, 0xED },
    .{ 0x69, 0x302, 0xEE },
    .{ 0x69, 0x308, 0xEF },
    .{ 0x6F, 0x300, 0xF2 },
    .{ 0x6F, 0x301, 0xF3 },
    .{ 0x6F, 0x302, 0xF4 },
    .{ 0x6F, 0x303, 0xF5 },
    .{ 0x6F, 0x308, 0xF6 },
    .{ 0x75, 0x300, 0xF9 },
    .{ 0x75, 0x301, 0xFA },
    .{ 0x75, 0x302, 0xFB },
    .{ 0x75, 0x308, 0xFC },
    .{ 0x6E, 0x303, 0xF1 },
    .{ 0x63, 0x327, 0xE7 },
    .{ 0x41, 0x300, 0xC0 },
    .{ 0x41, 0x301, 0xC1 },
    .{ 0x41, 0x302, 0xC2 },
    .{ 0x41, 0x303, 0xC3 },
    .{ 0x41, 0x308, 0xC4 },
    .{ 0x45, 0x300, 0xC8 },
    .{ 0x45, 0x301, 0xC9 },
    .{ 0x45, 0x302, 0xCA },
    .{ 0x45, 0x308, 0xCB },
    .{ 0x49, 0x300, 0xCC },
    .{ 0x49, 0x301, 0xCD },
    .{ 0x49, 0x302, 0xCE },
    .{ 0x49, 0x308, 0xCF },
    .{ 0x4F, 0x300, 0xD2 },
    .{ 0x4F, 0x301, 0xD3 },
    .{ 0x4F, 0x302, 0xD4 },
    .{ 0x4F, 0x303, 0xD5 },
    .{ 0x4F, 0x308, 0xD6 },
    .{ 0x55, 0x300, 0xD9 },
    .{ 0x55, 0x301, 0xDA },
    .{ 0x55, 0x302, 0xDB },
    .{ 0x55, 0x308, 0xDC },
    .{ 0x4E, 0x303, 0xD1 },
    .{ 0x43, 0x327, 0xC7 },
};

fn isExtender(cp: u21) bool {
    for (extenders) |r| if (cp >= r[0] and cp <= r[1]) return true;
    return false;
}
fn combiningClass(cp: u21) u8 {
    for (classes) |r| if (cp >= r[0] and cp <= r[1]) return r[2];
    return 0;
}
fn compose(base: u21, mark: u21) ?u21 {
    for (pairs) |p| if (p[0] == base and p[1] == mark) return p[2];
    return null;
}

/// ถอดรหัสหนึ่งตัวที่ `pos` แล้วเลื่อน `pos`; `text` ผ่านการตรวจ UTF-8 แล้ว ถ้าผิดรูปได้ U+FFFD
fn next(text: []const u8, pos: *usize) u21 {
    const n = std.unicode.utf8ByteSequenceLength(text[pos.*]) catch 1;
    if (pos.* + n <= text.len) {
        if (std.unicode.utf8Decode(text[pos.*..][0..n])) |cp| {
            pos.* += n;
            return cp;
        } else |_| {}
    }
    pos.* += 1;
    return 0xFFFD;
}

/// ขอบเขต grapheme cluster ถัดจาก `from`
fn graphemeNext(text: []const u8, from: usize) usize {
    var pos = from;
    while (pos < text.len and text[pos] & 0xC0 == 0x80) pos += 1;
    if (pos >= text.len) return text.len;
    const first = next(text, &pos);
    if (first == '\r' and pos < text.len and text[pos] == '\n') return pos + 1;
    var joined = first == 0x200D;
    while (pos < text.len) {
        var after = pos;
        const cp = next(text, &after);
        if (!joined and !isExtender(cp)) break;
        pos = after;
        joined = cp == 0x200D;
    }
    return pos;
}

export fn __vex_str_eq(a: ?[*]const u8, a_len: u64, b: ?[*]const u8, b_len: u64) u8 {
    if (a_len != b_len) return 0;
    if (a_len > 0 and (a == null or b == null)) return 0;
    return @intFromBool(std.mem.eql(u8, view(a, a_len), view(b, b_len)));
}
export fn __vex_text_byte_len(_: ?[*]const u8, len: u64) u64 {
    return len;
}
export fn __vex_text_cp_count(p: ?[*]const u8, len: u64) u64 {
    var n: u64 = 0;
    for (view(p, len)) |b| n += @intFromBool(b & 0xC0 != 0x80);
    return n;
}
export fn __vex_text_grapheme_next(p: ?[*]const u8, len: u64, idx: u64) u64 {
    return graphemeNext(view(p, len), std.math.cast(usize, idx) orelse return len);
}
export fn __vex_text_grapheme_count(p: ?[*]const u8, len: u64) u64 {
    const text = view(p, len);
    var n: u64 = 0;
    var pos: usize = 0;
    while (pos < text.len) : (n += 1) pos = graphemeNext(text, pos);
    return n;
}
export fn __vex_text_is_valid_utf8(p: ?[*]const u8, len: u64) u8 {
    if (len > 0 and p == null) return 0;
    return @intFromBool(std.unicode.utf8ValidateSlice(view(p, len)));
}

/// Canonical Ordering แล้วประกอบตัวอักษร; คืนข้อความใหม่เสมอ หรือ null เมื่อหน่วยความจำไม่พอ
export fn __vex_text_nfc(p: ?[*]const u8, len: u64, out_p: *?[*]const u8, out_l: *u64) void {
    out_p.* = null;
    out_l.* = 0;
    const text = view(p, len);
    const cps = alloc(u21, text.len) orelse return;
    defer free(cps.ptr);
    var n: usize = 0;
    var pos: usize = 0;
    while (pos < text.len) : (n += 1) cps[n] = next(text, &pos);
    // เรียง combining mark ที่ติดกันตามลำดับมาตรฐาน โดยไม่สลับตัวที่ class เท่ากัน
    for (1..@max(n, 1)) |i| {
        const cp = cps[i];
        const c = combiningClass(cp);
        var j = i;
        while (c != 0 and j > 0 and combiningClass(cps[j - 1]) > c) : (j -= 1) cps[j] = cps[j - 1];
        cps[j] = cp;
    }
    var w: usize = 0;
    var i: usize = 0;
    while (i < n) {
        const base = w;
        w += 1;
        const starter = combiningClass(cps[i]) == 0;
        cps[base] = cps[i];
        i += 1;
        var last: u8 = 0;
        while (starter and i < n) {
            const c = combiningClass(cps[i]);
            if (c == 0) break;
            const mark = cps[i];
            i += 1;
            if (if (last < c) compose(cps[base], mark) else null) |made| {
                cps[base] = made;
            } else {
                cps[w] = mark;
                w += 1;
                last = c;
            }
        }
    }
    const bytes = alloc(u8, w * 4) orelse return;
    if (!keep(bytes.ptr)) return free(bytes.ptr);
    var o: usize = 0;
    for (cps[0..w]) |cp| o += std.unicode.utf8Encode(cp, bytes[o..]) catch unreachable;
    out_p.* = bytes.ptr;
    out_l.* = o;
}

/// `text.from_utf8` (`D-029`): 0 = `Ok`, 1 = `Err`, 2 = arena เต็ม; ตรวจทุกอย่างก่อนจองพื้นที่
export fn __vex_text_from_utf8(
    arena: ?*Bump,
    p: ?[*]const u8,
    len: u64,
    start: u64,
    end: u64,
    file: ?[*]const u8,
    file_len: u64,
    line: u32,
    col: u32,
    out_p: *[*]const u8,
    out_l: *u64,
) u8 {
    const problem: []const u8 = msg: {
        if (start > end or end > len) break :msg "byte range out of bounds";
        const text = view(p, len);
        if (text.len != len) break :msg "invalid utf-8";
        const part = text[@intCast(start)..@intCast(end)];
        if (!std.unicode.utf8ValidateSlice(part)) break :msg "invalid utf-8";
        out_p.* = __vex_arena_copy_str(arena, part.ptr, part.len, file, file_len, line, col) orelse return 2;
        out_l.* = part.len;
        return 0;
    };
    out_p.* = problem.ptr;
    out_l.* = problem.len;
    return 1;
}

// --- การพิมพ์: `std/io` (`D-029`), `arena_str` (`D-032`) และ `dbg` ---

/// รวมข้อความสั้นเป็นการเขียนครั้งเดียว บรรทัดจากหลายโปรเซสจะได้ไม่แทรกกัน; เขียนไม่ได้ก็ทิ้ง
const Out = struct {
    fd: c_int,
    len: usize = 0,
    buf: [512]u8 = undefined,

    fn put(out: *Out, bytes: []const u8) void {
        if (bytes.len > out.buf.len - out.len) out.flush();
        if (bytes.len > out.buf.len) return writeAll(out.fd, bytes);
        @memcpy(out.buf[out.len..][0..bytes.len], bytes);
        out.len += bytes.len;
    }
    fn field(out: *Out, name: []const u8, value: u64) void {
        const number = formatScalar(value, 0);
        out.put(name);
        out.put(number.text());
    }
    fn place(out: *Out, file: []const u8, line: u32, col: u32) void {
        out.put(file);
        out.field(":", line);
        out.field(":", col);
    }
    /// เนื้อในของสตริง JSON
    fn json(out: *Out, text: []const u8) void {
        for (text) |c| switch (c) {
            '"' => out.put("\\\""),
            '\\' => out.put("\\\\"),
            0x08 => out.put("\\b"),
            0x0C => out.put("\\f"),
            '\n' => out.put("\\n"),
            '\r' => out.put("\\r"),
            '\t' => out.put("\\t"),
            0...0x07, 0x0B, 0x0E...0x1F => {
                const hex = "0123456789abcdef";
                out.put(&.{ '\\', 'u', '0', '0', hex[c >> 4], hex[c & 15] });
            },
            else => out.put(&.{c}),
        };
    }
    fn flush(out: *Out) void {
        writeAll(out.fd, out.buf[0..out.len]);
        out.len = 0;
    }
};

fn writeAll(fd: c_int, bytes: []const u8) void {
    var rest = bytes;
    while (rest.len > 0) {
        // macOS ไม่รับเกิน `INT_MAX` ต่อครั้ง
        const n = write(fd, rest.ptr, @min(rest.len, 1 << 30));
        if (n > 0) {
            rest = rest[@intCast(n)..];
        } else if (n == 0 or errno().* != @backingInt(std.posix.E.INTR)) return;
    }
}

/// ข้อความของค่าหนึ่งตัวบน stack; ยาวสุดที่เกิดได้คือ 24 ไบต์ เช่น `-0.00012345678901234567`
const Scalar = struct {
    len: usize = 0,
    buf: [40]u8 = undefined,

    fn put(out: *Scalar, bytes: []const u8) void {
        @memcpy(out.buf[out.len..][0..bytes.len], bytes);
        out.len += bytes.len;
    }
    fn zeros(out: *Scalar, count: usize) void {
        @memset(out.buf[out.len..][0..count], '0');
        out.len += count;
    }
    fn int(out: *Scalar, value: anytype, base: u8) void {
        out.len += std.fmt.printInt(out.buf[out.len..], value, base, .lower, .{});
    }
    fn text(out: *const Scalar) []const u8 {
        return out.buf[0..out.len];
    }
};

/// `kind`: 0 = unsigned, 1 = signed, 2 = bool, 3 = `f64`, 4 = `f32` (ทศนิยมส่งมาเป็นบิตของ `f64` เสมอ)
fn formatScalar(bits: u64, kind: u64) Scalar {
    var out: Scalar = .{};
    switch (kind) {
        3, 4 => formatFloat(&out, @bitCast(bits), kind == 4),
        2 => out.put(if (bits != 0) "true" else "false"),
        1 => out.int(@as(i64, @bitCast(bits)), 10),
        else => out.int(bits, 10),
    }
    return out;
}

/// รูปแบบตาม `D-031`; `single` บอกว่าค่าเดิมเป็น `f32`
fn formatFloat(out: *Scalar, val: f64, single: bool) void {
    if (std.math.isNan(val)) return out.put("NaN");
    if (std.math.signbit(val)) out.put("-");
    const mag = @abs(val);
    if (std.math.isInf(mag)) return out.put("inf");

    // หลักน้อยที่สุดที่อ่านกลับได้ค่าเดิม ในรูป `d.ddde-x`
    var buf: [std.fmt.float.min_buffer_size]u8 = undefined;
    const sci = (if (single)
        std.fmt.float.render(&buf, @as(f32, @floatCast(mag)), .{})
    else
        std.fmt.float.render(&buf, mag, .{})) catch unreachable;
    const e = std.mem.indexOfScalar(u8, sci, 'e').?;
    const exp = std.fmt.parseInt(i32, sci[e + 1 ..], 10) catch unreachable;
    const first = sci[0..1];
    const rest = if (e > 2) sci[2..e] else "";

    if (exp < -4 or exp >= 16) {
        out.put(first);
        if (rest.len > 0) out.put(".");
        out.put(rest);
        out.put(if (exp < 0) "e-" else "e+");
        if (@abs(exp) < 10) out.zeros(1);
        return out.int(@abs(exp), 10);
    }
    if (exp < 0) {
        out.put("0.");
        out.zeros(@abs(exp) - 1);
        out.put(first);
        return out.put(rest);
    }
    const whole: usize = @abs(exp);
    out.put(first);
    if (rest.len > whole) {
        out.put(rest[0..whole]);
        out.put(".");
        return out.put(rest[whole..]);
    }
    out.put(rest);
    out.zeros(whole - rest.len);
    out.put(".0");
}

// --- std/fmt (`D-062`) ---

const FormattedNumber = struct {
    prefix: []const u8 = "",
    lead_zeros: u64 = 0,
    digits: []const u8 = "",
    trail_zeros: u64 = 0,

    fn totalLen(self: FormattedNumber) ?u64 {
        var total: u64 = self.prefix.len;
        total = std.math.add(u64, total, self.lead_zeros) catch return null;
        total = std.math.add(u64, total, self.digits.len) catch return null;
        total = std.math.add(u64, total, self.trail_zeros) catch return null;
        return total;
    }

    fn writeTo(self: FormattedNumber, dst: [*]u8) void {
        var at: usize = 0;
        if (self.prefix.len > 0) {
            @memcpy(dst[at .. at + self.prefix.len], self.prefix);
            at += self.prefix.len;
        }
        if (self.lead_zeros > 0) {
            const n: usize = @intCast(self.lead_zeros);
            @memset(dst[at .. at + n], '0');
            at += n;
        }
        if (self.digits.len > 0) {
            @memcpy(dst[at .. at + self.digits.len], self.digits);
            at += self.digits.len;
        }
        if (self.trail_zeros > 0) {
            const n: usize = @intCast(self.trail_zeros);
            @memset(dst[at .. at + n], '0');
        }
    }
};

fn formatUintInto(buf: *[64]u8, value: u64, base: u64) []const u8 {
    const alphabet = "0123456789abcdef";
    var i: usize = buf.len;
    var n = value;
    while (true) {
        i -= 1;
        buf[i] = alphabet[@intCast(n % base)];
        n /= base;
        if (n == 0) break;
    }
    return buf[i..];
}

const DEC_BASE: u64 = 1_000_000_000;
const POW5_13: u64 = 1_220_703_125;
const POW2_29: u64 = 1 << 29;

fn pow5(n: usize) u64 {
    var r: u64 = 1;
    var i: usize = 0;
    while (i < n) : (i += 1) r *= 5;
    return r;
}

fn decMul(dec: *[160]u32, len: *usize, mult: u64) void {
    var carry: u64 = 0;
    var i: usize = 0;
    while (i < len.*) : (i += 1) {
        const cur = @as(u64, dec[i]) * mult + carry;
        dec[i] = @intCast(cur % DEC_BASE);
        carry = cur / DEC_BASE;
    }
    while (carry > 0) {
        dec[len.*] = @intCast(carry % DEC_BASE);
        len.* += 1;
        carry /= DEC_BASE;
    }
}

fn binMul(bin: *[84]u32, len: *usize, mult: u64) void {
    var carry: u64 = 0;
    var i: usize = 0;
    while (i < len.*) : (i += 1) {
        const cur = @as(u64, bin[i]) * mult + carry;
        bin[i] = @truncate(cur);
        carry = cur >> 32;
    }
    while (carry > 0) {
        bin[len.*] = @truncate(carry);
        len.* += 1;
        carry >>= 32;
    }
}

fn binGetBit(bin: *const [84]u32, len: usize, bit_idx: usize) u1 {
    const word = bit_idx / 32;
    if (word >= len) return 0;
    const shift: u5 = @intCast(bit_idx % 32);
    return @truncate(bin[word] >> shift);
}

fn binHasAnyBitBelow(bin: *const [84]u32, len: usize, bit_idx: usize) bool {
    const word = bit_idx / 32;
    const rem: u5 = @intCast(bit_idx % 32);
    const full = @min(word, len);
    var i: usize = 0;
    while (i < full) : (i += 1) {
        if (bin[i] != 0) return true;
    }
    if (word < len and rem > 0) {
        const mask: u32 = (@as(u32, 1) << rem) - 1;
        if ((bin[word] & mask) != 0) return true;
    }
    return false;
}

fn binShiftRight(bin: *[84]u32, len: *usize, shift: usize) void {
    const word_shift = shift / 32;
    if (word_shift >= len.*) {
        len.* = 0;
        return;
    }
    const bit_shift: u5 = @intCast(shift % 32);
    const new_len = len.* - word_shift;
    if (bit_shift == 0) {
        var i: usize = 0;
        while (i < new_len) : (i += 1) bin[i] = bin[i + word_shift];
    } else {
        const r_comp: u5 = @intCast(32 - @as(usize, bit_shift));
        var i: usize = 0;
        while (i < new_len) : (i += 1) {
            var v = bin[i + word_shift] >> bit_shift;
            if (i + word_shift + 1 < len.*) v |= bin[i + word_shift + 1] << r_comp;
            bin[i] = v;
        }
    }
    len.* = new_len;
    while (len.* > 0 and bin[len.* - 1] == 0) len.* -= 1;
}

fn binAddOne(bin: *[84]u32, len: *usize) void {
    var carry: u64 = 1;
    var i: usize = 0;
    while (i < len.* and carry > 0) : (i += 1) {
        const cur = @as(u64, bin[i]) + carry;
        bin[i] = @truncate(cur);
        carry = cur >> 32;
    }
    if (carry > 0) {
        bin[len.*] = @truncate(carry);
        len.* += 1;
    }
}

/// แปลง `mag >= 0` (ค่าจำกัด) เป็นทศนิยม `eff_prec` หลักด้วย **exact binary64 round half to even** (`D-062`)
fn formatFixedExact(fbuf: *[1536]u8, mag: f64, eff_prec: usize) []const u8 {
    if (mag == 0.0) {
        fbuf[0] = '0';
        if (eff_prec == 0) return fbuf[0..1];
        fbuf[1] = '.';
        @memset(fbuf[2 .. 2 + eff_prec], '0');
        return fbuf[0 .. 2 + eff_prec];
    }

    const raw: u64 = @bitCast(mag);
    const exp_bits = (raw >> 52) & 0x7ff;
    const frac_bits = raw & ((@as(u64, 1) << 52) - 1);
    const mant: u64 = if (exp_bits == 0) frac_bits else (@as(u64, 1) << 52) | frac_bits;
    const exp2: i32 = if (exp_bits == 0) -1074 else @as(i32, @intCast(exp_bits)) - 1075;
    const shift2: i32 = exp2 + @as(i32, @intCast(eff_prec));

    var dec: [160]u32 = undefined;
    var dec_len: usize = 0;

    if (shift2 >= 0) {
        var m = mant;
        while (m > 0) {
            dec[dec_len] = @intCast(m % DEC_BASE);
            dec_len += 1;
            m /= DEC_BASE;
        }
        var p5 = eff_prec;
        while (p5 >= 13) : (p5 -= 13) decMul(&dec, &dec_len, POW5_13);
        if (p5 > 0) decMul(&dec, &dec_len, pow5(p5));

        var p2: usize = @intCast(shift2);
        while (p2 >= 29) : (p2 -= 29) decMul(&dec, &dec_len, POW2_29);
        if (p2 > 0) decMul(&dec, &dec_len, @as(u64, 1) << @as(u6, @intCast(p2)));
    } else {
        var bin: [84]u32 = undefined;
        var bin_len: usize = 0;
        if (mant != 0) {
            bin[0] = @truncate(mant);
            bin_len = 1;
            const hi: u32 = @truncate(mant >> 32);
            if (hi != 0) {
                bin[1] = hi;
                bin_len = 2;
            }
        }
        var p5 = eff_prec;
        while (p5 >= 13) : (p5 -= 13) binMul(&bin, &bin_len, POW5_13);
        if (p5 > 0) binMul(&bin, &bin_len, pow5(p5));

        const k: usize = @intCast(-shift2);
        const half = binGetBit(&bin, bin_len, k - 1);
        const sticky = binHasAnyBitBelow(&bin, bin_len, k - 1);
        const lsb = binGetBit(&bin, bin_len, k);
        const round_up = (half == 1) and (sticky or lsb == 1);

        binShiftRight(&bin, &bin_len, k);
        if (round_up) binAddOne(&bin, &bin_len);

        while (bin_len > 0) {
            var rem: u64 = 0;
            var i = bin_len;
            while (i > 0) {
                i -= 1;
                const cur = (rem << 32) | @as(u64, bin[i]);
                bin[i] = @intCast(cur / DEC_BASE);
                rem = cur % DEC_BASE;
            }
            while (bin_len > 0 and bin[bin_len - 1] == 0) bin_len -= 1;
            dec[dec_len] = @intCast(rem);
            dec_len += 1;
        }
    }

    var dbuf: [1440]u8 = undefined;
    var dlen: usize = 0;
    if (dec_len == 0) {
        dbuf[0] = '0';
        dlen = 1;
    } else {
        var top_buf: [16]u8 = undefined;
        var ti: usize = top_buf.len;
        var top = dec[dec_len - 1];
        while (true) {
            ti -= 1;
            top_buf[ti] = '0' + @as(u8, @intCast(top % 10));
            top /= 10;
            if (top == 0) break;
        }
        const top_slice = top_buf[ti..];
        @memcpy(dbuf[0..top_slice.len], top_slice);
        dlen = top_slice.len;
        var li = dec_len - 1;
        while (li > 0) {
            li -= 1;
            var v = dec[li];
            var di: usize = 9;
            while (di > 0) {
                di -= 1;
                dbuf[dlen + di] = '0' + @as(u8, @intCast(v % 10));
                v /= 10;
            }
            dlen += 9;
        }
    }

    const digits = dbuf[0..dlen];
    if (eff_prec == 0) {
        @memcpy(fbuf[0..digits.len], digits);
        return fbuf[0..digits.len];
    }
    if (digits.len <= eff_prec) {
        fbuf[0] = '0';
        fbuf[1] = '.';
        const zeros = eff_prec - digits.len;
        @memset(fbuf[2 .. 2 + zeros], '0');
        @memcpy(fbuf[2 + zeros .. 2 + zeros + digits.len], digits);
        return fbuf[0 .. 2 + eff_prec];
    }
    const split = digits.len - eff_prec;
    @memcpy(fbuf[0..split], digits[0..split]);
    fbuf[split] = '.';
    @memcpy(fbuf[split + 1 .. split + 1 + eff_prec], digits[split..]);
    return fbuf[0 .. digits.len + 1];
}

/// จัดรูปแบบตัวเลขตาม `D-062`: 0 = fixed (`round half to even`), 1 = int, 2 = uint, 3 = hex
fn formatNumber(fbuf: *[1536]u8, ibuf: *[64]u8, kind: u8, bits: u64, param: u64) ?FormattedNumber {
    switch (kind) {
        0 => {
            const val: f64 = @bitCast(bits);
            if (std.math.isNan(val)) return .{ .digits = "NaN" };
            const prefix: []const u8 = if (std.math.signbit(val)) "-" else "";
            const mag = @abs(val);
            if (std.math.isInf(mag)) return .{ .prefix = prefix, .digits = "inf" };
            const eff_prec: usize = @intCast(@min(param, 1074));
            const trail_zeros = param - @as(u64, eff_prec);
            const digits = formatFixedExact(fbuf, mag, eff_prec);
            return .{
                .prefix = prefix,
                .digits = digits,
                .trail_zeros = trail_zeros,
            };
        },
        1 => {
            const n: i64 = @bitCast(bits);
            const prefix: []const u8 = if (n < 0) "-" else "";
            const digits = formatUintInto(ibuf, @abs(n), 10);
            const used = @as(u64, prefix.len + digits.len);
            return .{
                .prefix = prefix,
                .lead_zeros = if (param > used) param - used else 0,
                .digits = digits,
            };
        },
        2, 3 => {
            const base: u64 = if (kind == 3) 16 else 10;
            const digits = formatUintInto(ibuf, bits, base);
            const used: u64 = digits.len;
            return .{
                .lead_zeros = if (param > used) param - used else 0,
                .digits = digits,
            };
        },
        else => return null,
    }
}

/// ต่อท้ายตัวเลขที่จัดรูปแบบแล้วลง `Vec[u8]`; คืน 0 เมื่อสำเร็จ, 1 เมื่อ OOM หรือความยาวล้น (`D-062`)
export fn __vex_fmt_append(out_vec: ?*Vec, kind: u8, bits: u64, param: u64) u8 {
    const v = out_vec orelse return 1;
    std.debug.assert(v.size == 1);
    var fbuf: [1536]u8 = undefined;
    var ibuf: [64]u8 = undefined;
    const fmt = formatNumber(&fbuf, &ibuf, kind, bits, param) orelse return 1;
    const add_u64 = fmt.totalLen() orelse return 1;
    const add = std.math.cast(usize, add_u64) orelse return 1;
    const end = std.math.add(usize, v.len, add) catch return 1;
    if (end > v.cap) {
        const cap = @max(std.math.mul(usize, v.cap, 2) catch end, end);
        v.data = @ptrCast(grow(v.data, cap, 1) orelse return 1);
        v.cap = cap;
    }
    fmt.writeTo(v.data + v.len);
    v.len = end;
    return 0;
}

/// จองผลลัพธ์พร้อม NUL ท้ายใน `@arena`; คืน `null` เมื่อ arena เต็มหรือความยาวล้น (`D-062`)
export fn __vex_fmt_arena(
    arena: ?*Bump,
    kind: u8,
    bits: u64,
    param: u64,
    out_len: ?*u64,
    file: ?[*]const u8,
    file_len: u64,
    line: u32,
    col: u32,
) ?[*]const u8 {
    const len_dst = out_len orelse return null;
    var fbuf: [1536]u8 = undefined;
    var ibuf: [64]u8 = undefined;
    const fmt = formatNumber(&fbuf, &ibuf, kind, bits, param) orelse return null;
    const total = fmt.totalLen() orelse return null;
    const needed = std.math.add(u64, total, 1) catch return null;
    const dst = __vex_arena_alloc(arena, needed, 1, 1, file, file_len, line, col) orelse return null;
    fmt.writeTo(dst);
    dst[@intCast(total)] = 0;
    len_dst.* = total;
    return dst;
}

/// สิ่งที่ `puts`/`printf` ของ C ค้างไว้ต้องออกก่อน
fn syncStdout() void {
    _ = fflush(c_stdout.*);
}

export fn __vex_io_print_scalar(bits: u64, kind: u8, to_stderr: u8) void {
    const value = formatScalar(bits, kind);
    if (to_stderr != 0) return writeAll(2, value.text());
    syncStdout();
    writeAll(1, value.text());
}
export fn __vex_io_print(p: ?[*]const u8, len: u64) void {
    syncStdout();
    writeAll(1, view(p, len));
}
export fn __vex_io_println(p: ?[*]const u8, len: u64) void {
    syncStdout();
    var out: Out = .{ .fd = 1 };
    out.put(view(p, len));
    out.put("\n");
    out.flush();
}
export fn __vex_io_eprint(p: ?[*]const u8, len: u64) void {
    writeAll(2, view(p, len));
}

/// ค่าหนึ่งตัวของ `arena_str(a, b, ...)`; `kind` = 5 คือ `str` (`a` = ptr, `b` = len) นอกนั้นดู `formatScalar`
const TextPart = extern struct {
    a: u64,
    b: u64,
    kind: u64,

    fn bytes(part: *const TextPart, scratch: *Scalar) []const u8 {
        if (part.kind == 5) return view(@ptrFromInt(@as(usize, @intCast(part.a))), part.b);
        scratch.* = formatScalar(part.a, part.kind);
        return scratch.text();
    }
};

/// ต่อหลายค่าเป็น `str` เดียวใน `@arena` ด้วยการจองครั้งเดียว มี NUL ปิดท้าย; คืน null เมื่อ arena เต็ม
export fn __vex_arena_concat(
    arena: ?*Bump,
    parts_ptr: ?[*]const TextPart,
    count: u64,
    out_len: ?*u64,
    file: ?[*]const u8,
    file_len: u64,
    line: u32,
    col: u32,
) ?[*]const u8 {
    const parts = (parts_ptr orelse return null)[0..@intCast(count)];
    const total_out = out_len orelse return null;
    if (parts.len == 0) return null;
    var scratch: Scalar = undefined;
    var total: u64 = 0;
    for (parts) |*part| total = std.math.add(u64, total, part.bytes(&scratch).len) catch return null;
    const needed = std.math.add(u64, total, 1) catch return null;
    const dst = (__vex_arena_alloc(arena, needed, 1, 1, file, file_len, line, col) orelse return null)[0..@intCast(needed)];
    var pos: usize = 0;
    for (parts) |*part| {
        const bytes = part.bytes(&scratch);
        @memcpy(dst[pos..][0..bytes.len], bytes);
        pos += bytes.len;
    }
    dst[pos] = 0;
    total_out.* = total;
    return dst.ptr;
}

/// `[file:line:col] label = value (type)` ออก stderr
fn dbgLine(file: []const u8, line: u32, col: u32, label: []const u8, ty: []const u8, value: []const []const u8) void {
    var out: Out = .{ .fd = 2 };
    out.put("[");
    out.place(file, line, col);
    for ([_][]const u8{ "] ", label, " = " }) |part| out.put(part);
    for (value) |part| out.put(part);
    for ([_][]const u8{ " (", ty, ")\n" }) |part| out.put(part);
    out.flush();
}

export fn __vex_dbg_i64(fp: ?[*]const u8, fl: u64, line: u32, col: u32, lp: ?[*]const u8, ll: u64, tp: ?[*]const u8, tl: u64, val: i64) void {
    const value = formatScalar(@bitCast(val), 1);
    dbgLine(view(fp, fl), line, col, view(lp, ll), view(tp, tl), &.{value.text()});
}
export fn __vex_dbg_u64(fp: ?[*]const u8, fl: u64, line: u32, col: u32, lp: ?[*]const u8, ll: u64, tp: ?[*]const u8, tl: u64, val: u64) void {
    const value = formatScalar(val, 0);
    dbgLine(view(fp, fl), line, col, view(lp, ll), view(tp, tl), &.{value.text()});
}
export fn __vex_dbg_f64(fp: ?[*]const u8, fl: u64, line: u32, col: u32, lp: ?[*]const u8, ll: u64, tp: ?[*]const u8, tl: u64, val: f64) void {
    const ty = view(tp, tl);
    const kind: u64 = if (std.mem.eql(u8, ty, "f32")) 4 else 3;
    const value = formatScalar(@bitCast(val), kind);
    dbgLine(view(fp, fl), line, col, view(lp, ll), ty, &.{value.text()});
}
export fn __vex_dbg_bool(fp: ?[*]const u8, fl: u64, line: u32, col: u32, lp: ?[*]const u8, ll: u64, tp: ?[*]const u8, tl: u64, val: u8) void {
    const value = formatScalar(val, 2);
    dbgLine(view(fp, fl), line, col, view(lp, ll), view(tp, tl), &.{value.text()});
}
export fn __vex_dbg_str(fp: ?[*]const u8, fl: u64, line: u32, col: u32, lp: ?[*]const u8, ll: u64, tp: ?[*]const u8, tl: u64, vp: ?[*]const u8, vl: u64) void {
    dbgLine(view(fp, fl), line, col, view(lp, ll), view(tp, tl), &.{ "\"", view(vp, vl), "\"" });
}
export fn __vex_dbg_ptr(fp: ?[*]const u8, fl: u64, line: u32, col: u32, lp: ?[*]const u8, ll: u64, tp: ?[*]const u8, tl: u64, val: u64) void {
    var hex: Scalar = .{};
    hex.put("0x");
    hex.int(val, 16);
    dbgLine(view(fp, fl), line, col, view(lp, ll), view(tp, tl), &.{hex.text()});
}
export fn __vex_dbg_struct(fp: ?[*]const u8, fl: u64, line: u32, col: u32, lp: ?[*]const u8, ll: u64, tp: ?[*]const u8, tl: u64) void {
    dbgLine(view(fp, fl), line, col, view(lp, ll), view(tp, tl), &.{"<struct>"});
}

// --- std/collections (`D-022`) และ `SlotMap` ---
// ฟังก์ชันที่จองหน่วยความจำไม่ได้ต้องบอกผู้เรียก แล้วโค้ดที่คอมไพล์รายงาน `E0910` พร้อมตำแหน่ง (`BUG-033`)

/// ขยายที่เก็บเป็น `count` ช่อง ช่องละ `size` ไบต์; คืน null เมื่อล้นหรือจองไม่ได้ โดยของเดิมยังอยู่
fn grow(old: ?*anyopaque, count: usize, size: usize) ?*anyopaque {
    return realloc(old, @max(std.math.mul(usize, count, size) catch return null, 1));
}

/// เขียน `Err(msg)` ลง payload ของ `Result[T, str]` ที่ผู้เรียกจองไว้; `msg` ต้องอยู่ตลอดโปรแกรม
fn writeErr(out: [*]u8, comptime msg: []const u8) void {
    @as(*align(1) [2]u64, @ptrCast(out)).* = .{ @intFromPtr(msg.ptr), msg.len };
}

const Vec = struct {
    data: [*]u8,
    len: usize = 0,
    cap: usize,
    size: usize,
    live: Live = .{ .destroy = destroy },

    // `vex-backend-llvm` อ่านและเขียนสามช่องนี้ตรงๆ (`VEC_LEN`, `VEC_CAP`)
    comptime {
        std.debug.assert(@offsetOf(Vec, "data") == 0);
        std.debug.assert(@offsetOf(Vec, "len") == 8);
        std.debug.assert(@offsetOf(Vec, "cap") == 16);
    }

    fn appendBytes(v: *Vec, bytes: []const u8) bool {
        if (bytes.len == 0) return true;
        std.debug.assert(v.size == 1);
        const end = std.math.add(usize, v.len, bytes.len) catch return false;
        if (end > v.cap) {
            const cap = @max(std.math.mul(usize, v.cap, 2) catch end, end);
            v.data = @ptrCast(grow(v.data, cap, 1) orelse return false);
            v.cap = cap;
        }
        @memcpy(v.data[v.len..end], bytes);
        v.len = end;
        return true;
    }

    fn at(v: *const Vec, i: usize) []u8 {
        return v.data[i * v.size ..][0..v.size];
    }
    fn destroy(node: *Live) void {
        const v: *Vec = @fieldParentPtr("live", node);
        node.unlink();
        free(v.data);
        free(v);
    }
};

export fn __vex_vec_new(cap: u64, size: u64, _: u64) ?*Vec {
    const count = std.math.cast(usize, if (cap == 0) 4 else cap) orelse return null;
    const elem: usize = @intCast(@max(size, 1));
    const data = grow(null, count, elem) orelse return null;
    const v = &(alloc(Vec, 1) orelse {
        free(data);
        return null;
    })[0];
    v.* = .{ .data = @ptrCast(data), .cap = count, .size = elem };
    v.live.link();
    return v;
}
/// เพิ่มที่เก็บเป็นสองเท่าโดยไม่แตะ `len`; คืน 1 เมื่อหน่วยความจำไม่พอ
///
/// `vex-backend-llvm` เรียกเมื่อเต็ม แล้วเขียนสมาชิกเอง
export fn __vex_vec_grow(v: *Vec) u8 {
    const cap = std.math.mul(usize, v.cap, 2) catch return 1;
    v.data = @ptrCast(grow(v.data, cap, v.size) orelse return 1);
    v.cap = cap;
    return 0;
}
/// คืน 1 เมื่อหน่วยความจำไม่พอ
export fn __vex_vec_push(vec: ?*Vec, val: ?[*]const u8) u8 {
    const v = vec orelse return 0;
    const src = val orelse return 0;
    if (v.len == v.cap and __vex_vec_grow(v) != 0) return 1;
    v.len += 1;
    @memcpy(v.at(v.len - 1), src);
    return 0;
}
/// ต่อหลายค่าเป็นข้อความท้าย `Vec[u8]` โดยขยายไม่เกินหนึ่งครั้ง; คืน 1 เมื่อหน่วยความจำไม่พอ โดย `v` ไม่เปลี่ยน
export fn __vex_vec_append_text(vec: ?*Vec, parts_ptr: ?[*]const TextPart, count: u64) u8 {
    const v = vec orelse return 0;
    const parts = (parts_ptr orelse return 0)[0..@intCast(count)];
    std.debug.assert(v.size == 1);
    var scratch: Scalar = undefined;
    var end = v.len;
    for (parts) |*part| end = std.math.add(usize, end, part.bytes(&scratch).len) catch return 1;
    if (end > v.cap) {
        const cap = @max(std.math.mul(usize, v.cap, 2) catch end, end);
        v.data = @ptrCast(grow(v.data, cap, 1) orelse return 1);
        v.cap = cap;
    }
    for (parts) |*part| {
        const bytes = part.bytes(&scratch);
        @memcpy(v.data[v.len..][0..bytes.len], bytes);
        v.len += bytes.len;
    }
    return 0;
}
export fn __vex_vec_get(vec: ?*const Vec, idx: u64, out: ?[*]u8) u8 {
    const dst = out orelse return 1;
    if (vec) |v| if (idx < v.len) {
        const src = v.at(@intCast(idx));
        @memcpy(dst, src);
        return 0;
    };
    writeErr(dst, "index out of bounds");
    return 1;
}
/// ย้ายตัวท้ายลง `out`; คืน 1 พร้อมข้อความเมื่อว่าง
export fn __vex_vec_pop(vec: ?*Vec, out: ?[*]u8) u8 {
    const dst = out orelse return 1;
    if (vec) |v| if (v.len > 0) {
        v.len -= 1;
        @memcpy(dst, v.at(v.len));
        return 0;
    };
    writeErr(dst, "vec is empty");
    return 1;
}
export fn __vex_vec_len(vec: ?*const Vec) u64 {
    return if (vec) |v| v.len else 0;
}
export fn __vex_vec_free(vec: ?*Vec) void {
    if (vec) |v| Vec.destroy(&v.live);
}

const Map = struct {
    live: Live = .{ .destroy = destroy },
    /// รายการติดกันตามลำดับที่ใส่ครั้งแรก แต่ละรายการคือค่าตามด้วย key เพื่อให้ค้นเจอโดยไม่ต้องตามตัวชี้
    data: [*]u8,
    len: usize = 0,
    cap: usize,
    /// tag ของแต่ละช่องในตารางแฮช ต่อท้ายด้วยสำเนา `window` ช่องแรกเพื่อให้อ่านข้ามปลายตารางได้
    /// แยกจาก `places` เพื่อให้อยู่ใน cache ได้มาก การค้น key ที่ไม่มีจึงมักไม่ต้องรอหน่วยความจำ
    /// 0 คือว่าง มิฉะนั้นคือ 7 บิตบนของแฮชกับบิตสูงสุด
    tags: [*]u8,
    /// ลำดับใน `data` ของแต่ละช่อง และเป็นต้นก้อนที่ `tags` อยู่ข้างใน สำหรับคืน
    places: [*]u32,
    /// จำนวนช่องลบ 1; จำนวนช่องเป็นกำลังของ 2
    mask: usize,
    kind: Kind,
    key_size: usize,
    val_size: usize,
    /// ขนาดของหนึ่งรายการ
    stride: usize,
    /// ค่าลับของแฮช เพื่อไม่ให้คนที่ส่ง key มาเลือก key ที่ชนกันได้
    secret: Secret,

    /// `factor` เป็นเลขคี่
    const Secret = struct { seed: u64, factor: u64 };
    /// สุ่มจากระบบปฏิบัติการครั้งเดียวต่อ thread
    threadlocal var random: ?Secret = null;

    /// ค่าลับของ map ที่ `m`; ผสมที่อยู่เพื่อให้แต่ละ map เรียง key ต่างกัน
    fn newSecret(m: *const Map) Secret {
        const base = random orelse blk: {
            var fresh: Secret = undefined;
            // ไม่มีค่าสุ่มก็หยุด ดีกว่าใช้แฮชที่เดาได้โดยไม่บอก
            if (getentropy(&fresh, @sizeOf(Secret)) != 0) @panic("no random source for `Map`");
            fresh.factor |= 1;
            random = fresh;
            break :blk fresh;
        };
        return .{ .seed = base.seed ^ @intFromPtr(m), .factor = base.factor };
    }
    /// `word` คือ key ขนาด 8 ไบต์ที่ไม่ใช่ข้อความ เช่น `i64`; แยกไว้เพื่อให้การค้นสั้นพอที่ CPU
    /// จะเริ่มอ่านหน่วยความจำของการค้นครั้งถัดไปได้ระหว่างรอครั้งนี้
    const Kind = enum { word, bytes, str };
    /// key แบบ `str` ที่คัดลอกไว้; เก็บแฮชเพื่อให้ขยายตารางได้โดยไม่ต้องอ่านข้อความซ้ำ
    const StrKey = extern struct { ptr: u64, len: u64, hash: u64 };
    /// จำนวนช่องที่ตรวจพร้อมกัน
    const window = 16;
    const Tags = @Vector(window, u8);
    const Table = struct { places: [*]u32, tags: [*]u8, mask: usize };

    /// ตารางว่างที่ใส่ได้อย่างน้อย `cap` รายการ
    /// ใช้ `calloc` เพื่อไม่ให้ `cap` ที่ใหญ่ใช้หน่วยความจำจริงก่อนใส่ของ
    fn newTable(cap: usize) ?Table {
        const wanted = std.math.add(usize, cap, cap / 7 + 1) catch return null;
        const slots = std.math.ceilPowerOfTwo(usize, @max(wanted, window)) catch return null;
        const bytes = std.math.mul(usize, slots, @sizeOf(u32) + 1) catch return null;
        const raw = calloc(std.math.add(usize, bytes, window) catch return null, 1) orelse return null;
        const places: [*]u32 = @ptrCast(@alignCast(raw));
        return .{ .places = places, .tags = @ptrCast(places + slots), .mask = slots - 1 };
    }
    /// ขยายเมื่อเต็ม 7/8 เพื่อให้มีช่องว่างที่ทำให้การค้นหยุดเสมอ
    fn limit(m: *const Map) usize {
        return (m.mask + 1) / 8 * 7;
    }
    inline fn match(tags: Tags, tag: u8) u16 {
        return @bitCast(tags == @as(Tags, @splat(tag)));
    }
    fn tagOf(hash: u64) u8 {
        return @as(u8, @truncate(hash >> 57)) | 0x80;
    }
    inline fn hashOf(m: *const Map, comptime kind: Kind, key: Key(kind)) u64 {
        return if (kind == .word) m.hashWord(key) else std.hash.Wyhash.hash(m.secret.seed, key);
    }
    inline fn readWord(ptr: [*]const u8) u64 {
        return @bitCast(ptr[0..8].*);
    }

    /// ที่อยู่ของรายการ `pos`; `cap * stride` ผ่านการตรวจตอนจอง จึงคูณแล้วไม่ล้น
    fn entry(m: *const Map, pos: usize) [*]u8 {
        std.debug.assert(pos < m.cap);
        return m.data + pos *% m.stride;
    }
    fn storedKey(m: *const Map, pos: usize) []u8 {
        return (m.entry(pos) + m.val_size)[0..m.key_size];
    }
    fn strKey(m: *const Map, pos: usize) *align(1) StrKey {
        return @ptrCast(m.storedKey(pos));
    }
    /// key ที่ส่งไปมาภายใน; `word` อยู่ใน register
    fn Key(comptime kind: Kind) type {
        return if (kind == .word) u64 else []const u8;
    }
    inline fn hasKey(m: *const Map, comptime kind: Kind, at: [*]const u8, size: usize, key: Key(kind)) bool {
        switch (kind) {
            .word => return readWord(at + size) == key,
            .bytes => return std.mem.eql(u8, (at + size)[0..m.key_size], key),
            .str => {
                const stored = @as(*align(1) const StrKey, @ptrCast(at + size)).*;
                return std.mem.eql(u8, view(@ptrFromInt(@as(usize, @intCast(stored.ptr))), stored.len), key);
            },
        }
    }
    fn storedHash(m: *const Map, comptime kind: Kind, pos: usize) u64 {
        return switch (kind) {
            .word => m.hashWord(readWord(m.entry(pos) + m.val_size)),
            .bytes => m.hashOf(kind, m.storedKey(pos)),
            .str => m.strKey(pos).hash,
        };
    }
    /// key แบบ `str` ส่งมาเป็นที่อยู่ของ `{ ptr, len }`
    inline fn keyAt(m: *const Map, comptime kind: Kind, key: [*]const u8) Key(kind) {
        switch (kind) {
            .word => return readWord(key),
            .bytes => return key[0..m.key_size],
            .str => {
                const pair = @as(*align(1) const [2]u64, @ptrCast(key)).*;
                return view(@ptrFromInt(@as(usize, @intCast(pair[0]))), pair[1]);
            },
        }
    }
    /// รายการของ `key`; `size` คือขนาดค่า ซึ่งผู้เรียกมักรู้ตอนคอมไพล์
    /// inline และสั้นไว้ เพื่อให้ CPU เริ่มอ่านหน่วยความจำของการค้นครั้งถัดๆ ไปได้ระหว่างรอครั้งนี้
    inline fn find(m: *const Map, comptime kind: Kind, size: usize, key: Key(kind), hash: u64) ?[*]u8 {
        const stride = size + if (kind == .word) 8 else m.key_size;
        var slot = @as(usize, @truncate(hash)) & m.mask;
        while (true) : (slot = (slot +% window) & m.mask) {
            const tags: Tags = m.tags[slot..][0..window].*;
            var same = match(tags, tagOf(hash));
            while (same != 0) : (same &= same - 1) {
                const pos: usize = m.places[(slot +% @ctz(same)) & m.mask];
                std.debug.assert(pos < m.cap);
                const at = m.data + pos *% stride;
                if (m.hasKey(kind, at, size, key)) return at;
            }
            // ไม่มีการลบ ช่วงที่ยังมีช่องว่างจึงเป็นช่วงสุดท้ายที่ `key` อยู่ได้
            if (match(tags, 0) != 0) return null;
        }
    }
    /// ชี้ช่องว่างแรกไปที่ `pos` สำหรับ key ที่รู้แล้วว่ายังไม่มี
    inline fn link(table: Table, pos: usize, hash: u64) void {
        var slot = @as(usize, @truncate(hash)) & table.mask;
        while (true) : (slot = (slot +% window) & table.mask) {
            const empty = match(table.tags[slot..][0..window].*, 0);
            if (empty == 0) continue;
            const free_slot = (slot +% @ctz(empty)) & table.mask;
            table.places[free_slot] = @intCast(pos);
            table.tags[free_slot] = tagOf(hash);
            if (free_slot < window) table.tags[table.mask + 1 + free_slot] = tagOf(hash);
            return;
        }
    }
    /// ค่าขนาด 1 และ 8 ไบต์ใช้บ่อย จึงไม่ต้องเรียก `memcpy`
    inline fn copyValue(dst: [*]u8, src: [*]const u8, size: usize) void {
        switch (size) {
            1 => dst[0] = src[0],
            8 => dst[0..8].* = src[0..8].*,
            else => @memcpy(dst[0..size], src),
        }
    }
    /// คืน 1 เมื่อหน่วยความจำไม่พอ
    inline fn insert(m: *Map, comptime kind: Kind, size: usize, key: Key(kind), src: [*]const u8) u8 {
        const hash = m.hashOf(kind, key);
        if (m.find(kind, size, key, hash)) |at| {
            copyValue(at, src, size);
            return 0;
        }
        const pos = m.len;
        // `places` เป็น `u32`
        if (pos == std.math.maxInt(u32)) return 1;
        if (pos == m.cap and !m.growData()) return 1;
        if (pos == m.limit() and !m.growTable()) return 1;
        const at = m.entry(pos);
        switch (kind) {
            .word => at[size..][0..8].* = @bitCast(key),
            .bytes => @memcpy((at + size)[0..m.key_size], key),
            .str => {
                const copy = alloc(u8, key.len) orelse return 1;
                @memcpy(copy, key);
                m.strKey(pos).* = .{ .ptr = @intFromPtr(copy.ptr), .len = key.len, .hash = hash };
            },
        }
        copyValue(at, src, size);
        link(.{ .places = m.places, .tags = m.tags, .mask = m.mask }, pos, hash);
        m.len = pos + 1;
        return 0;
    }
    /// `insert` ของ key แบบ `word` เมื่อไม่รู้ขนาดค่าตอนคอมไพล์
    inline fn insertWord(m: *Map, key: u64, src: [*]const u8) u8 {
        return switch (m.val_size) {
            inline 1, 8 => |size| m.insert(.word, size, key, src),
            else => |size| m.insert(.word, size, key, src),
        };
    }
    /// คัดลอกค่าของ `key` ลง `dst`; คืน 1 เมื่อไม่มี
    inline fn get(m: *const Map, comptime kind: Kind, size: usize, key: Key(kind), dst: [*]u8) u8 {
        const at = m.find(kind, size, key, m.hashOf(kind, key)) orelse return missing(dst);
        copyValue(dst, at, size);
        return 0;
    }
    noinline fn missing(dst: [*]u8) u8 {
        writeErr(dst, "key not found");
        return 1;
    }

    /// คูณครั้งเดียวแล้วพับครึ่งบนลงมา ซึ่งเป็นแกนของ Wyhash แต่ตัวคูณเป็นค่าลับด้วย
    inline fn hashWord(m: *const Map, key: u64) u64 {
        return mix(m.secret, key);
    }
    inline fn mix(secret: Secret, key: u64) u64 {
        const wide = @as(u128, key ^ secret.seed) * secret.factor;
        return @as(u64, @truncate(wide)) ^ @as(u64, @truncate(wide >> 64));
    }

    /// เพิ่มที่เก็บรายการเป็นสองเท่า; เมื่อจองไม่ได้ map เดิมยังใช้ได้
    noinline fn growData(m: *Map) bool {
        const cap = std.math.mul(usize, m.cap, 2) catch return false;
        m.data = @ptrCast(grow(m.data, cap, m.stride) orelse return false);
        m.cap = cap;
        return true;
    }
    /// ใส่ key แบบ `word` ทุกตัวลง `table`; ไม่อ่านอะไรจาก `m` ในลูป เพราะลูปนี้เป็นงานส่วนใหญ่ของการขยาย
    inline fn relinkWords(m: *const Map, size: usize, table: Table) void {
        const secret = m.secret;
        const entries = m.data[0 .. m.len * (size + 8)];
        for (0..m.len) |pos| link(table, pos, mix(secret, readWord(entries.ptr + pos *% (size + 8) + size)));
    }
    /// ขยายตารางแฮช; เมื่อจองไม่ได้ map เดิมยังใช้ได้
    noinline fn growTable(m: *Map) bool {
        // ตารางเล็กกระโดดทีละสี่เท่า เพราะการเรียงใหม่บ่อยแพงกว่าหน่วยความจำไม่กี่ KB
        const factor: usize = if (m.mask < 4096) 2 else 1;
        const table = newTable(std.math.mul(usize, m.limit() + 1, factor) catch return false) orelse return false;
        free(m.places);
        m.places = table.places;
        m.tags = table.tags;
        m.mask = table.mask;
        switch (m.kind) {
            .word => switch (m.val_size) {
                inline 1, 8 => |size| m.relinkWords(size, table),
                else => |size| m.relinkWords(size, table),
            },
            inline .bytes, .str => |kind| for (0..m.len) |pos| link(table, pos, m.storedHash(kind, pos)),
        }
        return true;
    }
    fn destroy(node: *Live) void {
        const m: *Map = @fieldParentPtr("live", node);
        node.unlink();
        if (m.kind == .str) {
            for (0..m.len) |pos| free(@ptrFromInt(@as(usize, @intCast(m.strKey(pos).ptr))));
        }
        free(m.data);
        free(m.places);
        free(m);
    }
};

export fn __vex_map_new(cap: u64, key_is_str: u8, key_size: u64, val_size: u64, _: u64) ?*Map {
    const count = std.math.cast(usize, if (cap == 0) 4 else cap) orelse return null;
    const val_bytes: usize = @intCast(@max(val_size, 1));
    const key_bytes: usize = if (key_is_str != 0) @sizeOf(Map.StrKey) else @intCast(@max(key_size, 1));
    const stride = std.math.add(usize, val_bytes, key_bytes) catch return null;
    const data = grow(null, count, stride) orelse return null;
    const table = Map.newTable(count) orelse {
        free(data);
        return null;
    };
    const m = &(alloc(Map, 1) orelse {
        free(data);
        free(table.places);
        return null;
    })[0];
    m.* = .{
        .data = @ptrCast(data),
        .cap = count,
        .places = table.places,
        .tags = table.tags,
        .mask = table.mask,
        .kind = if (key_is_str != 0) .str else if (key_bytes == 8) .word else .bytes,
        .key_size = key_bytes,
        .val_size = val_bytes,
        .stride = stride,
        .secret = Map.newSecret(m),
    };
    m.live.link();
    return m;
}
/// คืน 1 เมื่อหน่วยความจำไม่พอ
export fn __vex_map_insert(map: ?*Map, key: ?[*]const u8, val: ?[*]const u8) u8 {
    const m = map orelse return 0;
    const k = key orelse return 0;
    const src = val orelse return 0;
    return switch (m.kind) {
        .word => m.insertWord(Map.readWord(k), src),
        inline .bytes, .str => |kind| m.insert(kind, m.val_size, m.keyAt(kind, k), src),
    };
}
/// `__vex_map_insert` เมื่อ key เป็น `IrType::is_word8`; ค่าขนาดใดก็ได้
export fn __vex_map_insert_word8(map: ?*Map, key: u64, val: ?[*]const u8) u8 {
    const m = map orelse return 0;
    const src = val orelse return 0;
    if (m.kind != .word) return 1;
    return m.insertWord(key, src);
}
export fn __vex_map_get(map: ?*const Map, key: ?[*]const u8, out: ?[*]u8) u8 {
    const dst = out orelse return 1;
    const m = map orelse return Map.missing(dst);
    const k = key orelse return Map.missing(dst);
    return switch (m.kind) {
        .word => __vex_map_get_word8(m, Map.readWord(k), dst),
        inline .bytes, .str => |kind| m.get(kind, m.val_size, m.keyAt(kind, k), dst),
    };
}
/// `__vex_map_get` เมื่อ key เป็น `IrType::is_word8`; ค่าขนาดใดก็ได้
export fn __vex_map_get_word8(map: ?*const Map, key: u64, out: ?[*]u8) u8 {
    const dst = out orelse return 1;
    const m = map orelse return Map.missing(dst);
    if (m.kind != .word) return Map.missing(dst);
    return switch (m.val_size) {
        inline 1, 8 => |size| m.get(.word, size, key, dst),
        else => |size| m.get(.word, size, key, dst),
    };
}
export fn __vex_map_len(map: ?*const Map) u64 {
    return if (map) |m| m.len else 0;
}
export fn __vex_map_free(map: ?*Map) void {
    if (map) |m| Map.destroy(&m.live);
}

/// ที่เก็บขนาดคงที่ซึ่ง handle เก่าใช้ไม่ได้หลังลบ (`E0911`); ห้ามพิมพ์ค่าที่เก็บ (`INH-002`)
const SlotMap = struct {
    live: Live = .{ .destroy = destroy },
    data: [*]u8,
    slots: []Slot,
    /// ช่องว่างเรียงแบบ stack; ใช้ได้ `slots.len - len` ตัวแรก
    vacant: [*]u32,
    len: usize = 0,
    stride: usize,
    size: usize,
    zero_on_free: bool,

    const Slot = struct {
        occupied: bool = false,
        generation: u32 = 1,
        created: Origin = .{},
        removed: Origin = .{},
    };

    fn at(sm: *const SlotMap, idx: usize) []u8 {
        return sm.data[idx * sm.stride ..][0..sm.size];
    }
    /// ช่องที่ handle ชี้ เมื่อยังไม่ถูกลบ
    fn get(sm: *const SlotMap, handle: Handle) ?*Slot {
        if (handle.index >= sm.slots.len) return null;
        const slot = &sm.slots[handle.index];
        return if (slot.occupied and slot.generation == handle.generation) slot else null;
    }
    fn destroy(node: *Live) void {
        const sm: *SlotMap = @fieldParentPtr("live", node);
        node.unlink();
        if (sm.zero_on_free) wipe(sm.data[0 .. sm.slots.len * sm.stride]);
        free(sm.data);
        free(sm.slots.ptr);
        free(sm.vacant);
        free(sm);
    }
};
const Handle = packed struct(u64) { index: u32, generation: u32 };

export fn __vex_slotmap_new(cap: u64, size: u64, alignment: u64, zero_on_free: u8) ?*SlotMap {
    const count = std.math.cast(u32, @max(cap, 1)) orelse return null;
    const elem = std.math.cast(usize, size) orelse return null;
    const unit: usize = @intCast(@max(alignment, 1));
    const padded = std.math.add(usize, elem, (unit - elem % unit) % unit) catch return null;
    const stride = @max(padded, 1);
    const data = calloc(count, stride);
    const slots = alloc(SlotMap.Slot, count);
    const vacant = alloc(u32, count);
    const box = alloc(SlotMap, 1);
    if (data == null or slots == null or vacant == null or box == null) {
        free(data);
        if (slots) |p| free(p.ptr);
        if (vacant) |p| free(p.ptr);
        if (box) |p| free(p.ptr);
        return null;
    }
    @memset(slots.?, .{});
    for (vacant.?, 0..) |*idx, i| idx.* = @intCast(count - 1 - i);
    const sm = &box.?[0];
    sm.* = .{
        .data = @ptrCast(data.?),
        .slots = slots.?,
        .vacant = vacant.?.ptr,
        .stride = stride,
        .size = elem,
        .zero_on_free = zero_on_free != 0,
    };
    sm.live.link();
    return sm;
}
/// คืน handle หรือ 0 เมื่อเต็ม (generation เริ่มที่ 1 จึงไม่ซ้ำกับ handle จริง)
export fn __vex_slotmap_insert(map: ?*SlotMap, val: ?[*]const u8, file: ?[*]const u8, file_len: u64, line: u32, col: u32) u64 {
    const sm = map orelse return 0;
    if (sm.len == sm.slots.len) return 0;
    const idx = sm.vacant[sm.slots.len - sm.len - 1];
    sm.len += 1;
    if (val) |src| @memcpy(sm.at(idx), src);
    const slot = &sm.slots[idx];
    slot.* = .{
        .occupied = true,
        .generation = slot.generation,
        .created = .{ .file = view(file, file_len), .line = line, .col = col },
    };
    return @bitCast(Handle{ .index = idx, .generation = slot.generation });
}
export fn __vex_slotmap_remove(map: ?*SlotMap, handle: u64, file: ?[*]const u8, file_len: u64, line: u32, col: u32) u8 {
    const sm = map orelse return 0;
    const key: Handle = @bitCast(handle);
    const slot = sm.get(key) orelse return 0;
    if (sm.zero_on_free) wipe(sm.at(key.index));
    slot.occupied = false;
    slot.generation = @max(slot.generation +% 1, 1);
    slot.removed = .{ .file = view(file, file_len), .line = line, .col = col };
    sm.len -= 1;
    sm.vacant[sm.slots.len - sm.len - 1] = key.index;
    return 1;
}
/// คืน 1 เมื่อพบ, 0 เมื่อ handle ใช้ไม่ได้ในโหมด release, 2 เมื่อรายงาน `E0911` ในโหมด dev แล้ว
export fn __vex_slotmap_get(
    map: ?*const SlotMap,
    handle: u64,
    out: ?[*]u8,
    is_dev: u8,
    file: ?[*]const u8,
    file_len: u64,
    line: u32,
    col: u32,
    byte_start: u64,
    byte_end: u64,
) u8 {
    const sm = map orelse return 0;
    const key: Handle = @bitCast(handle);
    if (sm.get(key) != null) {
        if (out) |dst| @memcpy(dst, sm.at(key.index));
        return 1;
    }
    if (is_dev == 0) return 0;

    const slot: ?*const SlotMap.Slot = if (key.index < sm.slots.len) &sm.slots[key.index] else null;
    // ส่วนที่ไม่ใช่ชื่อไฟล์ยาวไม่ถึง 400 ไบต์
    const room = 400 + if (slot) |s| s.created.file.len + s.removed.file.len else 0;
    const buf = alloc(u8, room * 2);
    defer if (buf) |b| free(b.ptr);
    var en: Message = .{ .buf = if (buf) |b| b[0..room] else &.{} };
    var th: Message = .{ .buf = if (buf) |b| b[room..] else &.{} };
    const en_head = if (slot != null) "stale SlotMap handle" else "out-of-bounds SlotMap handle";
    const th_head = if (slot != null) "เข้าถึง Handle ของ SlotMap ที่ถูกลบไปแล้ว" else "Handle ของ SlotMap เกินขอบเขต";
    en.put(en_head);
    th.put(th_head);
    for ([_]*Message{ &en, &th }) |msg| {
        msg.field(" (index=", key.index);
        if (slot) |s| {
            msg.field(", handle_gen=", key.generation);
            msg.field(", current_gen=", s.generation);
            s.created.describe(msg, ", created_at ");
            s.removed.describe(msg, ", removed_at ");
        } else msg.field(", cap=", sm.slots.len);
        msg.put(")");
    }
    stop(.{
        .code = .of("E0911"),
        .en = .of(en.text(en_head)),
        .th = .of(th.text(th_head)),
        .file = .{ .ptr = file, .len = file_len },
        .line = line,
        .col = col,
        .byte_start = byte_start,
        .byte_end = byte_end,
        .kind = .panic,
    });
    return 2;
}
export fn __vex_slotmap_len(map: ?*const SlotMap) u64 {
    return if (map) |sm| sm.len else 0;
}
export fn __vex_slotmap_free(map: ?*SlotMap) void {
    if (map) |sm| SlotMap.destroy(&sm.live);
}

// --- io.read_line, std/os, std/clock, std/net (`D-022`) ---
// ข้อความ error เป็นข้อความคงที่ เพราะ sema ถือว่าอยู่ตลอดโปรแกรม (`D-036`)

const TextResult = struct {
    ptr: *[*]const u8,
    len: *u64,

    fn ok(out: TextResult, text: []const u8) u8 {
        out.ptr.* = text.ptr;
        out.len.* = text.len;
        return 0;
    }
    fn err(out: TextResult, comptime msg: []const u8) u8 {
        _ = out.ok(msg);
        return 1;
    }
};

/// หนึ่งบรรทัดโดยไม่รวม `\n` หรือ `\r\n`; `\r` ที่จบไฟล์ก็ตัดด้วย
export fn __vex_io_read_line(out_p: *[*]const u8, out_l: *u64) u8 {
    const out: TextResult = .{ .ptr = out_p, .len = out_l };
    var buf: ?[*]u8 = null;
    var cap: usize = 0;
    const n = getline(&buf, &cap, c_stdin.*);
    const line = buf orelse return out.err("out of memory");
    if (n < 0) {
        free(line);
        return if (feof(c_stdin.*) != 0) out.err("eof") else out.err("io error");
    }
    var text: []const u8 = line[0..@intCast(n)];
    if (std.mem.endsWith(u8, text, "\n")) text.len -= 1;
    if (std.mem.endsWith(u8, text, "\r")) text.len -= 1;
    if (!std.unicode.utf8ValidateSlice(text)) {
        free(line);
        return out.err("invalid utf-8");
    }
    if (!keep(line)) {
        free(line);
        return out.err("out of memory");
    }
    return out.ok(text);
}

/// อาร์กิวเมนต์ของโปรแกรมจาก `vex build`; แปลงเป็น `args` เมื่อเรียก `os.args()` ครั้งแรก
var raw_args: []const [*:0]const u8 = &.{};
/// อาร์เรย์ชุดเดียวตลอดโปรแกรม ซึ่งโปรแกรมเขียนทับได้
threadlocal var args: ?[]Str = null;

/// `vex run` ส่งอาร์กิวเมนต์มาเอง; อาร์เรย์ต้องอยู่จนถึง `__vex_rt_cleanup`
export fn __vex_rt_set_args(ptr: [*]Str, len: u64) void {
    args = ptr[0..@intCast(len)];
}
/// คืน 1 เมื่อหน่วยความจำไม่พอ, 2 เมื่ออาร์กิวเมนต์ไม่ใช่ UTF-8
export fn __vex_os_args(out_p: *[*]Str, out_l: *u64) u8 {
    const list = args orelse made: {
        const list = alloc(Str, raw_args.len) orelse return 1;
        for (list, raw_args) |*arg, raw| {
            arg.* = .of(std.mem.span(raw));
            if (!std.unicode.utf8ValidateSlice(arg.get())) {
                free(list.ptr);
                return 2;
            }
        }
        args = list;
        break :made list;
    };
    out_p.* = list.ptr;
    out_l.* = list.len;
    return 0;
}

/// คัดลอกค่าไว้ เพราะ `setenv` ของ C อาจคืนที่เก็บเดิม
export fn __vex_os_getenv(key_ptr: ?[*]const u8, key_len: u64, out_p: *[*]const u8, out_l: *u64) u8 {
    const out: TextResult = .{ .ptr = out_p, .len = out_l };
    const key = view(key_ptr, key_len);
    // C จะอ่านชื่อถึงแค่ NUL แล้วไปเจอตัวแปรอื่น
    if (std.mem.indexOfScalar(u8, key, 0) != null) return out.err("env var not set");
    const name = alloc(u8, key.len + 1) orelse return out.err("out of memory");
    defer free(name.ptr);
    @memcpy(name[0..key.len], key);
    name[key.len] = 0;
    const value = std.mem.span(getenv(name[0..key.len :0]) orelse return out.err("env var not set"));
    if (!std.unicode.utf8ValidateSlice(value)) return out.err("invalid utf-8");
    const copy = alloc(u8, value.len) orelse return out.err("out of memory");
    if (!keep(copy.ptr)) {
        free(copy.ptr);
        return out.err("out of memory");
    }
    @memcpy(copy, value);
    return out.ok(copy);
}

/// ใน `vex test` รายงานแล้วกลับ เพื่อไม่ให้ปิดตัวรันเทสต์
export fn __vex_os_exit(code: i32) void {
    if (!testing) {
        __vex_rt_cleanup();
        exit(code);
    }
    const number = formatScalar(@bitCast(@as(i64, code)), 1);
    var bufs: [2][160]u8 = undefined;
    var en: Message = .{ .buf = &bufs[0] };
    var th: Message = .{ .buf = &bufs[1] };
    for ([_][]const u8{ "`os.exit(", number.text(), ")` is forbidden inside `vex test`" }) |part| en.put(part);
    for ([_][]const u8{ "ไม่อนุญาตให้เรียก `os.exit(", number.text(), ")` ภายใน `vex test`" }) |part| th.put(part);
    stop(.{ .code = .of("E0910"), .en = .of(en.text("")), .th = .of(th.text("")), .kind = .forbidden_exit });
}

export fn __vex_clock_now_ms() u64 {
    if (testing) {
        defer virtual_ms += 1;
        return virtual_ms;
    }
    var now: std.c.timespec = undefined;
    // 0 คือ `CLOCK_REALTIME`
    if (clock_gettime(0, &now) != 0) @panic("cannot read system clock");
    const sec: u64 = @intCast(@max(now.sec, 0));
    return sec * 1000 + @as(u64, @intCast(now.nsec)) / 1_000_000;
}

/// ยังไม่อนุญาตให้ต่อออกนอกเครื่อง
export fn __vex_net_tcp_connect(_: ?[*]const u8, _: u64, out_p: *[*]const u8, out_l: *u64) i32 {
    const out: TextResult = .{ .ptr = out_p, .len = out_l };
    _ = out.err("network disabled in safe runtime");
    return -1;
}

// --- std/fs (`D-056`, `D-059`) ---

/// payload ของ `Result` ทั้งสามแบบเริ่มที่ offset เดียวกัน เพราะ `Err` เป็น `str` เสมอ
const FsResult = extern union {
    count: u64,
    found: u8,
    text: Str,

    fn err(out: *FsResult, comptime msg: []const u8) u8 {
        out.* = .{ .text = .of(msg) };
        return 1;
    }
    fn yes(out: *FsResult, answer: bool) u8 {
        out.* = .{ .found = @intFromBool(answer) };
        return 0;
    }
    /// แปลง `errno` ของคำสั่งที่เพิ่งล้ม
    fn fail(out: *FsResult) u8 {
        return out.failWith(lastError());
    }
    fn failWith(out: *FsResult, code: std.c.E) u8 {
        return switch (code) {
            .NOENT, .NOTDIR => out.err("not found"),
            .ACCES, .PERM => out.err("permission denied"),
            .ISDIR => out.err("is a directory"),
            .NAMETOOLONG => out.err("invalid path"),
            else => out.err("io error"),
        };
    }
};

fn lastError() std.c.E {
    return @enumFromInt(errno().*);
}

/// path ที่จบด้วย NUL บน stack; ถ้ามี NUL อยู่ข้างใน C จะตัดชื่อแล้วไปเปิดไฟล์อื่น จึงต้องปฏิเสธก่อน
const CPath = struct {
    buf: [4096]u8,

    fn set(self: *CPath, ptr: ?[*]const u8, len: u64) ?[*:0]const u8 {
        const path = view(ptr, len);
        if (path.len == 0 or path.len >= self.buf.len) return null;
        if (std.mem.indexOfScalar(u8, path, 0) != null) return null;
        @memcpy(self.buf[0..path.len], path);
        self.buf[path.len] = 0;
        return self.buf[0..path.len :0];
    }
};

/// ใช้ `access` เพราะ glibc รุ่นเก่าไม่มีสัญลักษณ์ `stat`
export fn __vex_fs_exists(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    // 0 คือ `F_OK`
    if (access(path, 0) == 0) return out.yes(true);
    return switch (lastError()) {
        .NOENT, .NOTDIR => out.yes(false),
        else => |code| out.failWith(code),
    };
}

/// ถามด้วย `/` ต่อท้าย ระบบจะตอบสำเร็จเฉพาะโฟลเดอร์ และไม่ต้องมีสิทธิ์อ่านโฟลเดอร์นั้น; `false` มีสาเหตุใน `errno`
fn isDir(path: [*:0]const u8) bool {
    const name = std.mem.span(path);
    var buf: [@sizeOf(CPath) + 1]u8 = undefined;
    @memcpy(buf[0..name.len], name);
    buf[name.len..][0..2].* = .{ '/', 0 };
    if (access(buf[0 .. name.len + 1 :0], 0) == 0) return true;
    if (lastError() != .NAMETOOLONG) return false;
    // path ยาวสุดที่ระบบรับไม่เหลือที่ให้ `/` จึงเปิดดูแทน; บน Linux `O_PATH` ไม่ต้องมีสิทธิ์อ่านเช่นกัน
    var flags: std.c.O = .{ .DIRECTORY = true, .CLOEXEC = true };
    if (@hasField(std.c.O, "PATH")) flags.PATH = true;
    const fd = openFile(path, flags) orelse return false;
    _ = close(fd);
    return true;
}

/// มี path นี้จริง รวม symlink ที่ปลายทางหาย; ใช้แยกว่า `ENOTDIR` มาจากตัว path เองหรือมีไฟล์อยู่กลางทาง
fn present(path: [*:0]const u8) bool {
    var byte: [1]u8 = undefined;
    return access(path, 0) == 0 or readlink(path, &byte, byte.len) >= 0;
}

export fn __vex_fs_is_dir(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    if (isDir(path)) return out.yes(true);
    return switch (lastError()) {
        .NOENT, .NOTDIR => out.yes(false),
        else => |code| out.failWith(code),
    };
}

export fn __vex_fs_create_dir(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    if (mkdir(path, 0o777) == 0) return out.yes(true);
    return switch (lastError()) {
        // macOS ตอบ `EISDIR` สำหรับ `/`
        .EXIST, .ISDIR => if (isDir(path)) out.yes(false) else out.err("already exists"),
        else => |code| out.failWith(code),
    };
}

export fn __vex_fs_remove_file(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    if (unlink(path) == 0) return out.yes(true);
    return switch (lastError()) {
        .NOENT => out.yes(false),
        .NOTDIR => if (isDir(path)) out.err("is a directory") else out.yes(false),
        // macOS ตอบ `EPERM` เมื่อเป็นโฟลเดอร์
        .PERM => |code| if (isDir(path)) out.err("is a directory") else out.failWith(code),
        else => |code| out.failWith(code),
    };
}

export fn __vex_fs_remove_dir(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    if (rmdir(path) == 0) return out.yes(true);
    return switch (lastError()) {
        .NOENT => out.yes(false),
        .NOTDIR => if (present(path)) out.err("not a directory") else out.yes(false),
        .NOTEMPTY, .EXIST => out.err("directory not empty"),
        else => |code| out.failWith(code),
    };
}

export fn __vex_fs_rename(from_p: ?[*]const u8, from_l: u64, to_p: ?[*]const u8, to_l: u64, out: *FsResult) u8 {
    var cfrom: CPath = undefined;
    var cto: CPath = undefined;
    const from = cfrom.set(from_p, from_l) orelse return out.err("invalid path");
    const to = cto.set(to_p, to_l) orelse return out.err("invalid path");
    if (rename(from, to) == 0) return 0;
    return switch (lastError()) {
        .XDEV => out.err("different filesystem"),
        .NOTEMPTY, .EXIST => out.err("directory not empty"),
        .NOTDIR => if (isDir(from) and present(to)) out.err("not a directory") else out.err("not found"),
        else => |code| out.failWith(code),
    };
}

fn interrupted() bool {
    return errno().* == @intFromEnum(std.c.E.INTR);
}

fn openFile(path: [*:0]const u8, flags: std.c.O) ?c_int {
    while (true) {
        // สิทธิ์ของไฟล์ใหม่ ก่อนหักด้วย umask
        const fd = open(path, flags, @as(c_uint, 0o666));
        if (fd >= 0) return fd;
        if (!interrupted()) return null;
    }
}

/// macOS ไม่รับการอ่านหรือเขียนเกิน `INT_MAX` ในครั้งเดียว
const max_io = 1 << 30;

/// อ่านหนึ่งครั้ง; 0 คือจบไฟล์ และ `null` คือล้มโดยมีสาเหตุใน `errno`
fn readSome(fd: c_int, buf: []u8) ?usize {
    while (true) {
        const n = read(fd, buf.ptr, @min(buf.len, max_io));
        if (n >= 0) return @intCast(n);
        if (!interrupted()) return null;
    }
}

/// อ่านจนจบไฟล์จริง ไม่เชื่อขนาดจากระบบ เพราะ `/proc` บอก 0 และ pipe ไม่มีขนาด
export fn __vex_fs_read_file(path_p: ?[*]const u8, path_l: u64, buf_p: ?[*]u8, buf_l: u64, out: *FsResult) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    const fd = openFile(path, .{ .ACCMODE = .RDONLY, .CLOEXEC = true }) orelse return out.fail();
    defer _ = close(fd);
    const buf: []u8 = if (buf_p) |p| p[0..@intCast(buf_l)] else &.{};
    var used: usize = 0;
    while (used < buf.len) {
        const n = readSome(fd, buf[used..]) orelse return out.fail();
        if (n == 0) break;
        used += n;
    } else {
        // `buf` เต็มแล้ว ต้องอ่านต่ออีกหนึ่งไบต์จึงรู้ว่าไฟล์พอดีหรือใหญ่กว่า
        var extra: [1]u8 = undefined;
        defer wipe(&extra);
        const n = readSome(fd, &extra) orelse return out.fail();
        if (n > 0) return out.err("file too large");
    }
    out.* = .{ .count = used };
    return 0;
}

/// อ่านจนจบไฟล์จริงแล้วต่อท้าย `Vec[u8]` โดยคุมยอดไบต์ใหม่ด้วย `max_bytes` (`D-061`)
/// 0 = `Ok(count)`, 1 = `Err(str)`, 2 = หน่วยความจำไม่พอ; เมื่อไม่ `Ok` จะคืน `out_vec.len` กลับเท่าเดิม
export fn __vex_fs_read_to_vec(path_p: ?[*]const u8, path_l: u64, out_vec: ?*Vec, max_bytes: u64, out: *FsResult) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    const fd = openFile(path, .{ .ACCMODE = .RDONLY, .CLOEXEC = true }) orelse return out.fail();
    defer _ = close(fd);
    const orig_len = if (out_vec) |v| v.len else 0;
    var read_total: u64 = 0;
    var buf: [4096]u8 = undefined;
    defer wipe(&buf);
    while (read_total < max_bytes) {
        const n = readSome(fd, &buf) orelse {
            if (out_vec) |v| v.len = orig_len;
            return out.fail();
        };
        if (n == 0) {
            out.* = .{ .count = read_total };
            return 0;
        }
        if (@as(u64, n) > max_bytes - read_total) {
            if (out_vec) |v| v.len = orig_len;
            return out.err("file too large");
        }
        const v = out_vec orelse return 2;
        if (!v.appendBytes(buf[0..n])) {
            v.len = orig_len;
            return 2;
        }
        read_total += @as(u64, n);
    }
    // `read_total == max_bytes` (รวมกรณี `max_bytes == 0`): อ่านอีกหนึ่งไบต์เพื่อดูว่าไฟล์พอดีหรือใหญ่กว่า
    var extra: [1]u8 = undefined;
    defer wipe(&extra);
    const n = readSome(fd, &extra) orelse {
        if (out_vec) |v| v.len = orig_len;
        return out.fail();
    };
    if (n > 0) {
        if (out_vec) |v| v.len = orig_len;
        return out.err("file too large");
    }
    out.* = .{ .count = read_total };
    return 0;
}

export fn __vex_fs_write_file(path_p: ?[*]const u8, path_l: u64, data_p: ?[*]const u8, data_l: u64, out: *FsResult) u8 {
    return storeFile(path_p, path_l, data_p, data_l, .{ .TRUNC = true }, out);
}

export fn __vex_fs_append_file(path_p: ?[*]const u8, path_l: u64, data_p: ?[*]const u8, data_l: u64, out: *FsResult) u8 {
    return storeFile(path_p, path_l, data_p, data_l, .{ .APPEND = true }, out);
}

/// ถ้าล้มกลางทาง ข้อมูลอาจลงไปแค่บางส่วน (`D-056` ข้อ 3, `D-059` ข้อ 6)
fn storeFile(path_p: ?[*]const u8, path_l: u64, data_p: ?[*]const u8, data_l: u64, how: std.c.O, out: *FsResult) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    var flags = how;
    flags.ACCMODE = .WRONLY;
    flags.CREAT = true;
    flags.CLOEXEC = true;
    const fd = openFile(path, flags) orelse return out.fail();
    const data = view(data_p, data_l);
    var done: usize = 0;
    while (done < data.len) {
        const n = write(fd, data[done..].ptr, @min(data.len - done, max_io));
        if (n > 0) {
            done += @intCast(n);
        } else if (n == 0 or !interrupted()) {
            const tag = if (n == 0) out.err("io error") else out.fail();
            _ = close(fd);
            return tag;
        }
    }
    // บางระบบไฟล์รายงานว่าเขียนไม่สำเร็จตอนปิด; เมื่อถูก signal ขัด fd ปิดไปแล้วจึงห้ามปิดซ้ำ
    if (close(fd) != 0 and !interrupted()) return out.fail();
    out.* = .{ .count = data.len };
    return 0;
}

/// 0 = `Ok`, 1 = `Err`, 2 = arena เต็ม, 3 = หน่วยความจำไม่พอ; `names` ยาวขึ้นเฉพาะเมื่อ `Ok`
export fn __vex_fs_read_dir(
    arena: ?*Bump,
    path_p: ?[*]const u8,
    path_l: u64,
    names: ?*Vec,
    file: ?[*]const u8,
    file_len: u64,
    line: u32,
    col: u32,
    out: *FsResult,
) u8 {
    var cpath: CPath = undefined;
    const path = cpath.set(path_p, path_l) orelse return out.err("invalid path");
    const dir = opendir(path) orelse return switch (lastError()) {
        .NOTDIR => if (present(path)) out.err("not a directory") else out.err("not found"),
        else => |code| out.failWith(code),
    };
    defer _ = closedir(dir);
    // `Vec` ที่ยังไม่ถูกสร้างไม่รับสมาชิก เหมือน `push`
    const v = names orelse {
        out.* = .{ .count = 0 };
        return 0;
    };
    std.debug.assert(v.size == @sizeOf(Str));
    const before = v.len;
    const tag = listNames(arena, dir, v, .{ .file = view(file, file_len), .line = line, .col = col }, out);
    if (tag != 0) {
        v.len = before;
        return tag;
    }
    const items = @as([*]Str, @ptrCast(@alignCast(v.data)))[before..v.len];
    std.mem.sortUnstable(Str, items, {}, struct {
        fn less(_: void, a: Str, b: Str) bool {
            return std.mem.lessThan(u8, a.get(), b.get());
        }
    }.less);
    out.* = .{ .count = items.len };
    return 0;
}

fn listNames(arena: ?*Bump, dir: *std.c.DIR, v: *Vec, at: Origin, out: *FsResult) u8 {
    while (true) {
        // `null` แปลว่าจบหรือล้มก็ได้ ต่างกันที่ `errno`
        errno().* = 0;
        const entry = readdir(dir) orelse return if (errno().* == 0) 0 else out.fail();
        const name = std.mem.span(@as([*:0]const u8, @ptrCast(&entry.name)));
        if (std.mem.eql(u8, name, ".") or std.mem.eql(u8, name, "..")) continue;
        if (!std.unicode.utf8ValidateSlice(name)) return out.err("invalid utf-8");
        const copy = __vex_arena_copy_str(arena, name.ptr, name.len, at.file.ptr, at.file.len, at.line, at.col) orelse return 2;
        const item: Str = .{ .ptr = copy, .len = name.len };
        if (__vex_vec_push(v, std.mem.asBytes(&item)) != 0) return 3;
    }
}

// --- std/process (`D-060`) ---

const ProcessResult = extern union {
    code: i32,
    text: Str,

    fn ok(out: *ProcessResult, code: i32) u8 {
        out.* = .{ .code = code };
        return 0;
    }
    fn err(out: *ProcessResult, comptime msg: []const u8) u8 {
        out.* = .{ .text = .of(msg) };
        return 1;
    }
};

const ChildErr = extern struct {
    stage: u8,
    idx: u32,
    code: i32,
};

fn getEnviron() [*:null]const ?[*:0]const u8 {
    if (is_mac) {
        const Mac = struct {
            extern fn _NSGetEnviron() *[*:null]const ?[*:0]const u8;
        };
        return Mac._NSGetEnviron().*;
    }
    const linux_environ = @extern(*const [*:null]const ?[*:0]const u8, .{ .name = "environ" });
    return linux_environ.*;
}

fn setCloexec(fd: c_int) bool {
    return fcntl(fd, std.c.F.SETFD, @as(c_int, std.c.FD_CLOEXEC)) == 0;
}

fn openPipe() ?[2]c_int {
    var fds: [2]c_int = undefined;
    if (pipe(&fds) != 0) return null;
    if (!setCloexec(fds[0]) or !setCloexec(fds[1])) {
        _ = close(fds[0]);
        _ = close(fds[1]);
        return null;
    }
    return fds;
}

fn dupTo(src: c_int, dst: c_int) bool {
    if (src == dst) return fcntl(dst, std.c.F.SETFD, @as(c_int, 0)) == 0;
    while (true) {
        if (dup2(src, dst) >= 0) return true;
        if (!interrupted()) return false;
    }
}

fn writeChildErr(fd: c_int, info: ChildErr) void {
    const bytes = std.mem.asBytes(&info);
    var done: usize = 0;
    while (done < bytes.len) {
        const n = write(fd, bytes[done..].ptr, bytes.len - done);
        if (n > 0) {
            done += @intCast(n);
        } else if (n == 0 or !interrupted()) {
            return;
        }
    }
}

fn readChildErr(fd: c_int) ?ChildErr {
    var info: ChildErr = undefined;
    const bytes = std.mem.asBytes(&info);
    var done: usize = 0;
    while (done < bytes.len) {
        const n = read(fd, bytes[done..].ptr, bytes.len - done);
        if (n > 0) {
            done += @intCast(n);
        } else if (n == 0) {
            return null;
        } else if (!interrupted()) {
            return null;
        }
    }
    return info;
}

fn waitChild(pid: c_int) ?c_int {
    var status: c_int = 0;
    while (true) {
        const r = waitpid(pid, &status, 0);
        if (r == pid) return status;
        if (!interrupted()) return null;
    }
}

fn childExitCode(status: c_int) i32 {
    const sig = status & 0x7f;
    if (sig != 0) return 128 + sig;
    return (status >> 8) & 0xff;
}

fn dupCString(bytes: []const u8) ?[*:0]u8 {
    const buf = alloc(u8, bytes.len + 1) orelse return null;
    @memcpy(buf[0..bytes.len], bytes);
    buf[bytes.len] = 0;
    return buf[0..bytes.len :0].ptr;
}

fn joinPathCString(dir: []const u8, name: []const u8) ?[*:0]u8 {
    const base = if (dir.len == 0) "." else dir;
    const need_slash = base[base.len - 1] != '/';
    const len = std.math.add(usize, base.len, name.len + @intFromBool(need_slash)) catch return null;
    const buf = alloc(u8, len + 1) orelse return null;
    @memcpy(buf[0..base.len], base);
    var at = base.len;
    if (need_slash) {
        buf[at] = '/';
        at += 1;
    }
    @memcpy(buf[at .. at + name.len], name);
    buf[len] = 0;
    return buf[0..len :0].ptr;
}

const PreparedExec = struct {
    argv: [][*:0]u8,
    argv_ptrs: []?[*:0]const u8,
    candidates: [][*:0]u8,

    fn deinit(self: *PreparedExec) void {
        for (self.candidates) |c| {
            // ข้าม pointer ที่ใช้ร่วมกับ `argv[0]`
            if (self.argv.len == 0 or c != self.argv[0]) free(c);
        }
        if (self.candidates.len > 0) free(@ptrCast(self.candidates.ptr));
        for (self.argv) |a| free(a);
        if (self.argv.len > 0) free(@ptrCast(self.argv.ptr));
        if (self.argv_ptrs.len > 0) free(@ptrCast(self.argv_ptrs.ptr));
    }
};

/// เตรียม `argv` และรายการ path จาก `PATH` ในโปรเซสแม่ก่อน `fork` เพื่อไม่จอง heap ในลูก (`D-060`)
fn prepareExec(args_p: ?[*]const Str, args_l: u64, out: *ProcessResult, prep: *PreparedExec) u8 {
    if (args_l == 0) return out.err("empty args");
    const count = std.math.cast(usize, args_l) orelse return out.err("process error");
    const items = (args_p orelse return out.err("empty args"))[0..count];
    if (items[0].get().len == 0) return out.err("empty args");
    for (items) |item| {
        if (std.mem.indexOfScalar(u8, item.get(), 0) != null) return out.err("invalid argument");
    }

    const argv = alloc([*:0]u8, count) orelse return out.err("process error");
    const argv_ptrs = alloc(?[*:0]const u8, count + 1) orelse {
        free(@ptrCast(argv.ptr));
        return out.err("process error");
    };
    var made: usize = 0;
    for (items, 0..) |item, i| {
        argv[i] = dupCString(item.get()) orelse {
            for (argv[0..made]) |a| free(a);
            free(@ptrCast(argv.ptr));
            free(@ptrCast(argv_ptrs.ptr));
            return out.err("process error");
        };
        argv_ptrs[i] = argv[i];
        made += 1;
    }
    argv_ptrs[count] = null;

    const prog = items[0].get();
    var candidates: [][*:0]u8 = &.{};
    if (std.mem.indexOfScalar(u8, prog, '/') != null) {
        const list = alloc([*:0]u8, 1) orelse {
            for (argv) |a| free(a);
            free(@ptrCast(argv.ptr));
            free(@ptrCast(argv_ptrs.ptr));
            return out.err("process error");
        };
        list[0] = argv[0];
        candidates = list;
    } else {
        const raw_path = if (getenv("PATH")) |p| std.mem.span(p) else "/bin:/usr/bin";
        if (raw_path.len > 0) {
            var n: usize = 1;
            for (raw_path) |b| {
                if (b == ':') n += 1;
            }
            const list = alloc([*:0]u8, n) orelse {
                for (argv) |a| free(a);
                free(@ptrCast(argv.ptr));
                free(@ptrCast(argv_ptrs.ptr));
                return out.err("process error");
            };
            var c_made: usize = 0;
            var it = std.mem.splitScalar(u8, raw_path, ':');
            while (it.next()) |seg| {
                if (std.mem.indexOfScalar(u8, seg, 0) != null) continue;
                list[c_made] = joinPathCString(seg, prog) orelse {
                    for (list[0..c_made]) |c| free(c);
                    free(@ptrCast(list.ptr));
                    for (argv) |a| free(a);
                    free(@ptrCast(argv.ptr));
                    free(@ptrCast(argv_ptrs.ptr));
                    return out.err("process error");
                };
                c_made += 1;
            }
            candidates = list[0..c_made];
        }
    }
    prep.* = .{ .argv = argv, .argv_ptrs = argv_ptrs, .candidates = candidates };
    return 0;
}

fn candidateIsDir(dir: ?[*:0]const u8, cand: [*:0]const u8) bool {
    const name = std.mem.span(cand);
    if (name.len > 0 and name[0] != '/') {
        if (dir) |d| {
            const joined = joinPathCString(std.mem.span(d), name) orelse return false;
            defer free(joined);
            return isDir(joined);
        }
    }
    return isDir(cand);
}

fn mapChildErr(dir: ?[*:0]const u8, info: ChildErr, candidates: [][*:0]u8, out: *ProcessResult) u8 {
    const code: std.c.E = @enumFromInt(info.code);
    if (info.stage == 1) {
        return switch (code) {
            .NOENT => out.err("directory not found"),
            .NOTDIR => out.err("not a directory"),
            .ACCES, .PERM => out.err("permission denied"),
            .NAMETOOLONG => out.err("invalid path"),
            else => out.err("process error"),
        };
    }
    return switch (code) {
        .NOENT, .NOTDIR => out.err("not found"),
        .ISDIR => out.err("is a directory"),
        .ACCES => if (info.idx < candidates.len and candidateIsDir(dir, candidates[info.idx]))
            out.err("is a directory")
        else
            out.err("permission denied"),
        .PERM => out.err("permission denied"),
        .NOEXEC => out.err("not executable"),
        else => out.err("process error"),
    };
}

fn execPrepared(
    dir: ?[*:0]const u8,
    prep: *const PreparedExec,
    envp: [*:null]const ?[*:0]const u8,
    err_wr_initial: c_int,
    capture_fds: ?struct { dev_null: c_int, out_wr: c_int, err_wr: c_int },
) noreturn {
    var err_wr = err_wr_initial;
    if (capture_fds) |cf| {
        if (err_wr <= 2) {
            const moved = fcntl(err_wr, std.c.F.DUPFD_CLOEXEC, @as(c_int, 3));
            if (moved >= 0) err_wr = moved;
        }
        if (!dupTo(cf.dev_null, 0) or !dupTo(cf.out_wr, 1) or !dupTo(cf.err_wr, 2)) {
            writeChildErr(err_wr, .{ .stage = 2, .idx = 0, .code = errno().* });
            _exit(127);
        }
    }
    if (dir) |d| {
        if (chdir(d) != 0) {
            writeChildErr(err_wr, .{ .stage = 1, .idx = 0, .code = errno().* });
            _exit(127);
        }
    }
    var best_code: i32 = @intFromEnum(std.c.E.NOENT);
    var best_idx: u32 = 0;
    var has_meaningful = false;
    for (prep.candidates, 0..) |cand, i| {
        _ = execve(cand, @ptrCast(prep.argv_ptrs.ptr), envp);
        const e = errno().*;
        const tag: std.c.E = @enumFromInt(e);
        if (!has_meaningful and (tag == .ACCES or tag == .ISDIR or tag == .NOEXEC or tag == .PERM)) {
            best_code = e;
            best_idx = @intCast(i);
            has_meaningful = true;
        } else if (!has_meaningful and tag != .NOENT and tag != .NOTDIR) {
            best_code = e;
            best_idx = @intCast(i);
        }
    }
    writeChildErr(err_wr, .{ .stage = 2, .idx = best_idx, .code = best_code });
    _exit(127);
}

/// 0 = `Ok`, 1 = `Err` (`D-060`)
export fn __vex_process_run(
    has_dir: u8,
    dir_p: ?[*]const u8,
    dir_l: u64,
    args_p: ?[*]const Str,
    args_l: u64,
    out: *ProcessResult,
) u8 {
    var cdir: CPath = undefined;
    const dir: ?[*:0]const u8 = if (has_dir != 0)
        cdir.set(dir_p, dir_l) orelse return out.err("invalid path")
    else
        null;
    var prep: PreparedExec = undefined;
    if (prepareExec(args_p, args_l, out, &prep) != 0) return 1;
    defer prep.deinit();

    const err_pipe = openPipe() orelse return out.err("process error");
    const envp = getEnviron();
    _ = fflush(c_stdout.*);
    const pid = fork();
    if (pid < 0) {
        _ = close(err_pipe[0]);
        _ = close(err_pipe[1]);
        return out.err("process error");
    }
    if (pid == 0) {
        _ = close(err_pipe[0]);
        execPrepared(dir, &prep, envp, err_pipe[1], null);
    }
    _ = close(err_pipe[1]);
    const child_err = readChildErr(err_pipe[0]);
    _ = close(err_pipe[0]);
    const status = waitChild(pid) orelse return out.err("process error");
    if (child_err) |info| return mapChildErr(dir, info, prep.candidates, out);
    return out.ok(childExitCode(status));
}

/// 0 = `Ok`, 1 = `Err`, 2 = หน่วยความจำไม่พอ (`D-060`)
export fn __vex_process_capture(
    has_dir: u8,
    dir_p: ?[*]const u8,
    dir_l: u64,
    args_p: ?[*]const Str,
    args_l: u64,
    out_vec: ?*Vec,
    err_vec: ?*Vec,
    max_bytes: u64,
    out: *ProcessResult,
) u8 {
    var cdir: CPath = undefined;
    const dir: ?[*:0]const u8 = if (has_dir != 0)
        cdir.set(dir_p, dir_l) orelse return out.err("invalid path")
    else
        null;
    var prep: PreparedExec = undefined;
    if (prepareExec(args_p, args_l, out, &prep) != 0) return 1;
    defer prep.deinit();

    const err_pipe = openPipe() orelse return out.err("process error");
    const out_pipe = openPipe() orelse {
        _ = close(err_pipe[0]);
        _ = close(err_pipe[1]);
        return out.err("process error");
    };
    const err_out_pipe = openPipe() orelse {
        _ = close(err_pipe[0]);
        _ = close(err_pipe[1]);
        _ = close(out_pipe[0]);
        _ = close(out_pipe[1]);
        return out.err("process error");
    };
    const dev_null = openFile("/dev/null", .{ .ACCMODE = .RDONLY, .CLOEXEC = true }) orelse {
        _ = close(err_pipe[0]);
        _ = close(err_pipe[1]);
        _ = close(out_pipe[0]);
        _ = close(out_pipe[1]);
        _ = close(err_out_pipe[0]);
        _ = close(err_out_pipe[1]);
        return out.err("process error");
    };

    const envp = getEnviron();
    _ = fflush(c_stdout.*);
    const pid = fork();
    if (pid < 0) {
        _ = close(err_pipe[0]);
        _ = close(err_pipe[1]);
        _ = close(out_pipe[0]);
        _ = close(out_pipe[1]);
        _ = close(err_out_pipe[0]);
        _ = close(err_out_pipe[1]);
        _ = close(dev_null);
        return out.err("process error");
    }
    if (pid == 0) {
        _ = close(err_pipe[0]);
        _ = close(out_pipe[0]);
        _ = close(err_out_pipe[0]);
        execPrepared(dir, &prep, envp, err_pipe[1], .{
            .dev_null = dev_null,
            .out_wr = out_pipe[1],
            .err_wr = err_out_pipe[1],
        });
    }
    _ = close(err_pipe[1]);
    _ = close(out_pipe[1]);
    _ = close(err_out_pipe[1]);
    _ = close(dev_null);

    const child_err = readChildErr(err_pipe[0]);
    _ = close(err_pipe[0]);
    if (child_err) |info| {
        _ = close(out_pipe[0]);
        _ = close(err_out_pipe[0]);
        _ = waitChild(pid);
        return mapChildErr(dir, info, prep.candidates, out);
    }

    const orig_out = if (out_vec) |v| v.len else 0;
    const orig_err = if (err_vec) |v| v.len else 0;
    var captured: u64 = 0;
    var pfds = [2]std.c.pollfd{
        .{ .fd = out_pipe[0], .events = std.c.POLL.IN, .revents = 0 },
        .{ .fd = err_out_pipe[0], .events = std.c.POLL.IN, .revents = 0 },
    };
    const targets = [2]?*Vec{ out_vec, err_vec };
    var open_count: usize = 2;
    var buf: [4096]u8 = undefined;
    var fail_code: u8 = 0;

    while (open_count > 0 and fail_code == 0) {
        const ready = poll(&pfds, pfds.len, -1);
        if (ready < 0) {
            if (interrupted()) continue;
            fail_code = 3;
            break;
        }
        for (&pfds, targets) |*pfd, dst_opt| {
            if (pfd.fd < 0) continue;
            if (pfd.revents & (std.c.POLL.IN | std.c.POLL.HUP | std.c.POLL.ERR) == 0) {
                if (pfd.revents & std.c.POLL.NVAL != 0) {
                    pfd.fd = -1;
                    open_count -= 1;
                    fail_code = 3;
                    break;
                }
                continue;
            }
            const n = readSome(pfd.fd, &buf) orelse {
                fail_code = 3;
                break;
            };
            if (n == 0) {
                _ = close(pfd.fd);
                pfd.fd = -1;
                open_count -= 1;
                continue;
            }
            if (@as(u64, n) > max_bytes - captured) {
                fail_code = 1;
                break;
            }
            captured += @as(u64, n);
            const dst = dst_opt orelse {
                fail_code = 2;
                break;
            };
            if (!dst.appendBytes(buf[0..n])) {
                fail_code = 2;
                break;
            }
        }
    }

    if (fail_code != 0) {
        for (&pfds) |*pfd| {
            if (pfd.fd >= 0) {
                _ = close(pfd.fd);
                pfd.fd = -1;
            }
        }
        _ = kill(pid, @intFromEnum(std.c.SIG.KILL));
        _ = waitChild(pid);
        if (out_vec) |v| v.len = orig_out;
        if (err_vec) |v| v.len = orig_err;
        if (fail_code == 1) return out.err("output too large");
        if (fail_code == 2) return 2;
        return out.err("process error");
    }

    const status = waitChild(pid) orelse {
        if (out_vec) |v| v.len = orig_out;
        if (err_vec) |v| v.len = orig_err;
        return out.err("process error");
    };
    return out.ok(childExitCode(status));
}

// --- Phase 4 Structured Concurrency M1 (`@scope`, `spawn`, `Task[T]`, `D-041`) ---

fn cloneBytes(bytes: []const u8) []u8 {
    if (bytes.len == 0) return &.{};
    const buf = alloc(u8, bytes.len) orelse return &.{};
    @memcpy(buf, bytes);
    return buf;
}

fn freeBytes(bytes: []u8) void {
    if (bytes.len > 0) free(bytes.ptr);
}

/// สำเนา `Report` ของ child task ที่อยู่นานกว่า stack ของ child thread
const OwnedReport = struct {
    code: []u8,
    en: []u8,
    th: []u8,
    file: []u8,
    byte_start: u64,
    byte_end: u64,
    line: u32,
    col: u32,
    kind: Report.Kind,

    fn clone(r: *const Report) OwnedReport {
        return .{
            .code = cloneBytes(r.code.get()),
            .en = cloneBytes(r.en.get()),
            .th = cloneBytes(r.th.get()),
            .file = cloneBytes(r.file.get()),
            .byte_start = r.byte_start,
            .byte_end = r.byte_end,
            .line = r.line,
            .col = r.col,
            .kind = r.kind,
        };
    }

    fn asReport(o: *const OwnedReport) Report {
        return .{
            .code = .of(o.code),
            .en = .of(o.en),
            .th = .of(o.th),
            .file = .of(o.file),
            .byte_start = o.byte_start,
            .byte_end = o.byte_end,
            .line = o.line,
            .col = o.col,
            .kind = o.kind,
        };
    }

    fn deinit(o: *OwnedReport) void {
        freeBytes(o.code);
        freeBytes(o.en);
        freeBytes(o.th);
        freeBytes(o.file);
        o.code = &.{};
        o.en = &.{};
        o.th = &.{};
        o.file = &.{};
    }
};

const ThunkFn = *const fn (?*anyopaque) callconv(.c) void;

const Scope = struct {
    live: Live = .{ .destroy = destroy },
    parent_scope: ?*Scope = null,
    cancelled: std.atomic.Value(bool) = .init(false),
    /// 0 = ไม่มี panic, 1 = child แรกกำลังเขียนรายงาน, 2 = รายงานพร้อมอ่าน
    panic_state: std.atomic.Value(u8) = .init(0),
    first_panic: OwnedReport = undefined,
    tasks: ?*Task = null,
    exited: bool = false,
    parent_receiver: ?Receiver,
    parent_thai: bool,
    parent_trace_arena: bool,
    parent_testing: bool,

    fn destroy(node: *Live) void {
        const s: *Scope = @fieldParentPtr("live", node);
        node.unlink();
        if (current_scope == s) current_scope = s.parent_scope;
        finishScope(s, true, false);
        if (s.panic_state.load(.acquire) == 2) {
            s.first_panic.deinit();
            s.panic_state.store(0, .release);
        }
        free(s);
    }
};

const Task = struct {
    next: ?*Task = null,
    scope: *Scope,
    thunk: ThunkFn,
    drop_result_thunk: ?ThunkFn,
    payload: ?[*]u8,
    result_offset: usize,
    result_size: usize,
    thread: Pthread = null,
    has_thread: bool = false,
    joined: bool = false,
    completed_ok: std.atomic.Value(bool) = .init(false),
};

/// ล็อกของ `Channel`: Linux ใช้ futex ตรงๆ ระบบอื่นใช้ pthread
const Lock = struct {
    const free_state = 0;
    const held = 1;
    /// มี thread อื่นอาจหลับรอล็อกอยู่ ผู้คืนต้องปลุก
    const contended = 2;

    state: std.atomic.Value(u32) = .init(free_state),
    mutex: if (!has_futex) std.c.pthread_mutex_t else void = if (!has_futex) std.c.PTHREAD_MUTEX_INITIALIZER else {},

    fn lock(l: *Lock) void {
        if (!has_futex) {
            _ = pthread_mutex_lock(&l.mutex);
            return;
        }
        if (l.state.cmpxchgStrong(free_state, held, .acquire, .monotonic) == null) return;
        while (l.state.swap(contended, .acquire) != free_state) {
            futexWait(&l.state, contended);
        }
    }

    fn unlock(l: *Lock) void {
        if (!has_futex) {
            _ = pthread_mutex_unlock(&l.mutex);
            return;
        }
        if (l.state.swap(free_state, .release) == contended) futexWake(&l.state, 1);
    }

    fn deinit(l: *Lock) void {
        if (!has_futex) _ = pthread_mutex_destroy(&l.mutex);
    }
};

/// ที่หลับรอของฝั่งหนึ่งของ `Channel` ทุกฟิลด์แก้และอ่านขณะถือล็อกเท่านั้น
const Bell = struct {
    /// เปลี่ยนทุกครั้งที่ปลุก ผู้ที่ปล่อยล็อกแล้วแต่ยังไม่ทันหลับจึงไม่พลาดการปลุก
    seq: std.atomic.Value(u32) = .init(0),
    asleep: usize = 0,
    /// ปลุกไปแล้วแต่ยังไม่กลับมาถือล็อก จะตรวจคิวเองแน่ จึงไม่ต้องปลุกซ้ำ
    waking: usize = 0,
    cond: if (!has_futex) std.c.pthread_cond_t else void = if (!has_futex) std.c.PTHREAD_COND_INITIALIZER else {},

    /// หลับจนถูกปลุก เรียกและคืนขณะถือ `mu`; อาจตื่นเองได้
    fn sleep(b: *Bell, mu: *Lock) void {
        b.asleep += 1;
        if (!has_futex) {
            _ = pthread_cond_wait(&b.cond, &mu.mutex);
        } else {
            const seen = b.seq.load(.monotonic);
            mu.unlock();
            futexWait(&b.seq, seen);
            mu.lock();
        }
        b.asleep -= 1;
        b.waking -|= 1;
    }

    /// จองการปลุกหนึ่งตัวขณะถือล็อก; `true` = ผู้เรียกต้อง `wake` หลังคืนล็อก
    fn ring(b: *Bell) bool {
        if (b.asleep <= b.waking) return false;
        b.waking += 1;
        _ = b.seq.fetchAdd(1, .monotonic);
        return true;
    }

    fn wake(b: *Bell) void {
        if (!has_futex) _ = pthread_cond_signal(&b.cond) else futexWake(&b.seq, 1);
    }

    fn wakeAll(b: *Bell) void {
        if (b.asleep == 0) return;
        b.waking = b.asleep;
        _ = b.seq.fetchAdd(1, .monotonic);
        if (!has_futex) _ = pthread_cond_broadcast(&b.cond) else futexWake(&b.seq, std.math.maxInt(i32));
    }

    fn deinit(b: *Bell) void {
        if (!has_futex) _ = pthread_cond_destroy(&b.cond);
    }
};

/// หลับถ้า `word` ยังเป็น `expected`; อาจตื่นเองได้
fn futexWait(word: *const std.atomic.Value(u32), expected: u32) void {
    _ = std.os.linux.futex_4arg(&word.raw, .{ .cmd = .WAIT, .private = true }, expected, null);
}

fn futexWake(word: *const std.atomic.Value(u32), count: u32) void {
    _ = std.os.linux.futex_3arg(&word.raw, .{ .cmd = .WAKE, .private = true }, count);
}

const ScopeWaiter = struct {
    prev: ?*ScopeWaiter = null,
    next: ?*ScopeWaiter = null,
    scope: *Scope,
    ch: *Channel,
    bell: *Bell,
};

var scope_wait_mu: Lock = .{};
var scope_waiters: ?*ScopeWaiter = null;

threadlocal var child_scope: ?*Scope = null;
threadlocal var current_scope: ?*Scope = null;

fn scopeDescendsFrom(maybe_desc: *const Scope, ancestor: *const Scope) bool {
    var cur: ?*const Scope = maybe_desc;
    while (cur) |s| : (cur = s.parent_scope) {
        if (s == ancestor) return true;
    }
    return false;
}

fn isCurrentScopeCancelled() bool {
    var cur = current_scope;
    while (cur) |s| : (cur = s.parent_scope) {
        if (s.cancelled.load(.acquire)) return true;
    }
    return false;
}

/// ตั้ง cancel flag และปลุกทุก `Channel` waiter ภายใน `@scope` นี้ (ลำดับล็อก: `scope_wait_mu` → `ch.mu`)
fn cancelScope(s: *Scope) void {
    s.cancelled.store(true, .release);
    scope_wait_mu.lock();
    var w = scope_waiters;
    while (w) |node| : (w = node.next) {
        if (scopeDescendsFrom(node.scope, s)) {
            node.ch.mu.lock();
            node.bell.wakeAll();
            node.ch.mu.unlock();
        }
    }
    scope_wait_mu.unlock();
}

fn linkWaiter(node: *ScopeWaiter) void {
    scope_wait_mu.lock();
    node.prev = null;
    node.next = scope_waiters;
    if (scope_waiters) |head| head.prev = node;
    scope_waiters = node;
    scope_wait_mu.unlock();
}

fn unlinkWaiter(node: *ScopeWaiter) void {
    scope_wait_mu.lock();
    if (node.prev) |prev| prev.next = node.next else scope_waiters = node.next;
    if (node.next) |after| after.prev = node.prev;
    node.prev = null;
    node.next = null;
    scope_wait_mu.unlock();
}

fn childReportReceiver(r: *const Report) callconv(.c) void {
    stopped = true;
    const scope = child_scope orelse return;
    cancelScope(scope);
    if (scope.panic_state.cmpxchgStrong(0, 1, .acq_rel, .monotonic) == null) {
        scope.first_panic = OwnedReport.clone(r);
        scope.panic_state.store(2, .release);
    }
    // โหมด AOT มี `unreachable` หลัง `__vex_panic` จึงต้องคืนหน่วยความจำ/wipe แล้วจบเฉพาะ thread นี้
    if (scope.parent_receiver == null) {
        child_scope = null;
        current_scope = null;
        __vex_rt_cleanup();
        pthread_exit(null);
    }
}

fn taskTrampoline(raw: ?*anyopaque) callconv(.c) ?*anyopaque {
    const task: *Task = @ptrCast(@alignCast(raw orelse return null));
    __vex_rt_begin(
        childReportReceiver,
        @intFromBool(task.scope.parent_thai),
        @intFromBool(task.scope.parent_trace_arena),
        @intFromBool(task.scope.parent_testing),
    );
    child_scope = task.scope;
    current_scope = task.scope;
    task.thunk(task.payload);
    if (!stopped) task.completed_ok.store(true, .release);
    child_scope = null;
    current_scope = null;
    __vex_rt_cleanup();
    return null;
}

fn containerLiveNode(ptr: ?*anyopaque, kind: u8) ?*Live {
    const raw = ptr orelse return null;
    return switch (kind) {
        0 => &@as(*Vec, @ptrCast(@alignCast(raw))).live,
        1 => &@as(*Map, @ptrCast(@alignCast(raw))).live,
        2 => &@as(*SlotMap, @ptrCast(@alignCast(raw))).live,
        3 => &@as(*Channel, @ptrCast(@alignCast(raw))).live,
        else => null,
    };
}

/// แยก `Live` node ของ container (`0=Vec, 1=Map, 2=SlotMap, 3=Channel`) ออกจาก `threadlocal var live` ก่อนโอนข้าม thread (`D-041`)
export fn __vex_live_detach(ptr: ?*anyopaque, kind: u8) void {
    const node = containerLiveNode(ptr, kind) orelse return;
    node.unlink();
}

/// แนบ `Live` node ของ container เข้า `threadlocal var live` ของ thread ผู้รับ (`D-041`)
export fn __vex_live_attach(ptr: ?*anyopaque, kind: u8) void {
    const node = containerLiveNode(ptr, kind) orelse return;
    node.link();
}

export fn __vex_scope_enter() ?*Scope {
    const mem = alloc(Scope, 1) orelse return null;
    const s = &mem[0];
    s.* = .{
        .parent_scope = current_scope,
        .parent_receiver = receiver,
        .parent_thai = thai,
        .parent_trace_arena = trace_arena,
        .parent_testing = testing,
    };
    current_scope = s;
    s.live.link();
    return s;
}

/// สแตกของ task เท่ากันทุกระบบ; ค่าปริยาย 8 MB ของ glibc เกินที่มันเก็บไว้ใช้ซ้ำ ทุก `spawn` จึงต้องขอหน่วยความจำใหม่
const task_stack_size = 2 * 1024 * 1024;

fn startThread(t: *Task) bool {
    var attr: std.c.pthread_attr_t = undefined;
    if (pthread_attr_init(&attr) != 0) return false;
    defer _ = pthread_attr_destroy(&attr);
    if (pthread_attr_setstacksize(&attr, task_stack_size) != 0) return false;
    return pthread_create(&t.thread, &attr, taskTrampoline, t) == 0;
}

export fn __vex_task_spawn(
    scope: ?*Scope,
    thunk: ?ThunkFn,
    drop_thunk: ?ThunkFn,
    payload: ?[*]const u8,
    payload_len: u64,
    result_offset: u64,
    result_size: u64,
) ?*Task {
    const s = scope orelse return null;
    const fn_ptr = thunk orelse return null;
    const plen = std.math.cast(usize, payload_len) orelse return null;
    const roff = std.math.cast(usize, result_offset) orelse return null;
    const rsz = std.math.cast(usize, result_size) orelse return null;
    if (roff + rsz > plen) return null;

    var buf: ?[*]u8 = null;
    if (plen > 0) {
        const slice = alloc(u8, plen) orelse return null;
        if (payload) |src| {
            @memcpy(slice, src[0..plen]);
        } else {
            @memset(slice, 0);
        }
        buf = slice.ptr;
    }

    const mem = alloc(Task, 1) orelse {
        if (buf) |p| free(p);
        return null;
    };
    const t = &mem[0];
    t.* = .{
        .scope = s,
        .thunk = fn_ptr,
        .drop_result_thunk = drop_thunk,
        .payload = buf,
        .result_offset = roff,
        .result_size = rsz,
    };
    if (!startThread(t)) {
        if (buf) |p| free(p);
        free(t);
        return null;
    }
    t.has_thread = true;
    t.next = s.tasks;
    s.tasks = t;
    return t;
}

fn finishScope(s: *Scope, early: bool, report_panic: bool) void {
    if (s.exited) return;
    s.exited = true;
    if (early) cancelScope(s);

    var cur = s.tasks;
    s.tasks = null;
    while (cur) |t| {
        const next_task = t.next;
        if (!t.joined) {
            if (t.has_thread) {
                _ = pthread_join(t.thread, null);
                t.has_thread = false;
            }
            t.joined = true;
            if (t.completed_ok.load(.acquire)) {
                if (t.drop_result_thunk) |drop_fn| {
                    drop_fn(t.payload);
                }
            }
        }
        if (t.payload) |p| free(p);
        free(t);
        cur = next_task;
    }

    if (report_panic and s.panic_state.load(.acquire) == 2) {
        const rep = s.first_panic.asReport();
        stop(rep);
        s.first_panic.deinit();
        s.panic_state.store(0, .release);
    }
}

export fn __vex_task_join(task: ?*Task, result_out: ?[*]u8, result_size: u64) void {
    const t = task orelse return;
    if (!t.joined) {
        if (t.has_thread) {
            _ = pthread_join(t.thread, null);
            t.has_thread = false;
        }
        t.joined = true;
    }
    if (!t.completed_ok.load(.acquire)) {
        // งานอื่นอาจ panic ก่อนและยังคัดลอกรายงานไม่เสร็จ (`panic_state == 1`) ถ้ากลับตอนนี้ผู้เรียกจะอ่าน
        // `result_out` ที่ไม่มีใครเขียน `finishScope` รอทุกงานก่อนจึงเห็นรายงานเสมอ (`BUG-049`)
        finishScope(t.scope, true, true);
        return;
    }
    const rsz = std.math.cast(usize, result_size) orelse return;
    if (rsz > 0 and rsz <= t.result_size) {
        if (result_out) |dst| {
            if (t.payload) |src| {
                @memcpy(dst[0..rsz], src[t.result_offset..][0..rsz]);
            }
        }
    }
}

export fn __vex_scope_exit(scope: ?*Scope, early: u8) void {
    const s = scope orelse return;
    s.live.unlink();
    if (current_scope == s) current_scope = s.parent_scope;
    finishScope(s, early != 0, true);
    if (s.panic_state.load(.acquire) == 2) {
        s.first_panic.deinit();
        s.panic_state.store(0, .release);
    }
    free(s);
}

// --- Phase 4 Structured Concurrency M2 (`CancelToken`, bounded `Channel[T]`, `D-041`) ---

export fn __vex_scope_is_cancelled(scope: ?*const Scope) u8 {
    const s = scope orelse return 0;
    return @intFromBool(s.cancelled.load(.acquire));
}

export fn __vex_scope_cancel(scope: ?*Scope) void {
    const s = scope orelse return;
    cancelScope(s);
}

const Channel = struct {
    live: Live = .{ .destroy = destroy },
    mu: Lock = .{},
    /// ผู้รับหลับที่นี่เมื่อคิวว่าง
    receivers: Bell = .{},
    /// ผู้ส่งหลับที่นี่เมื่อคิวเต็ม
    senders: Bell = .{},
    buf: ?[*]u8,
    cap: usize,
    elem_size: usize,
    head: usize = 0,
    tail: usize = 0,
    len: usize = 0,
    closed: bool = false,
    drop_elem_thunk: ?ThunkFn,

    const Side = enum { send, recv };

    /// จำนวนครั้งที่สละ CPU ให้อีกฝั่งก่อนหลับ การหลับและปลุกแพงกว่าการส่งค่ามาก
    /// ไม่วนรอเฉยๆ เพราะบนเครื่องคอร์เดียวจะกันอีกฝั่งไม่ให้ทำงาน
    const yields = 3;

    fn blocked(ch: *Channel, side: Side) bool {
        const len = @atomicLoad(usize, &ch.len, .monotonic);
        return switch (side) {
            .send => len >= ch.cap,
            .recv => len == 0,
        };
    }

    /// เขียนแบบ atomic เพราะ `wait` อ่านโดยไม่ถือ `mu`
    fn setLen(ch: *Channel, len: usize) void {
        @atomicStore(usize, &ch.len, len, .monotonic);
    }

    /// รอให้ `side` ทำงานต่อได้ เรียกและคืนขณะถือ `mu`; ผู้เรียกต้องตรวจสภาพซ้ำเสมอ
    fn wait(ch: *Channel, comptime side: Side) void {
        ch.mu.unlock();
        for (0..yields) |_| {
            _ = sched_yield();
            if (!ch.blocked(side)) {
                ch.mu.lock();
                return;
            }
        }
        const bell = if (side == .send) &ch.senders else &ch.receivers;
        var waiter: ?ScopeWaiter = if (current_scope) |scope| .{ .scope = scope, .ch = ch, .bell = bell } else null;
        if (waiter) |*w| linkWaiter(w);
        ch.mu.lock();
        // ตรวจซ้ำขณะถือ `mu` เพื่อไม่ให้พลาดการปลุกที่เกิดก่อนหลับ
        if (ch.blocked(side) and !ch.closed and !isCurrentScopeCancelled()) bell.sleep(&ch.mu);
        if (waiter) |*w| {
            ch.mu.unlock();
            unlinkWaiter(w);
            ch.mu.lock();
        }
    }

    fn slotAt(ch: *Channel, idx: usize) ?[*]u8 {
        const base = ch.buf orelse return null;
        return base + idx * ch.elem_size;
    }

    fn destroy(node: *Live) void {
        const ch: *Channel = @fieldParentPtr("live", node);
        node.unlink();
        while (ch.len > 0) {
            if (ch.drop_elem_thunk) |drop_fn| {
                drop_fn(ch.slotAt(ch.head));
            }
            ch.head = (ch.head + 1) % ch.cap;
            ch.len -= 1;
        }
        ch.receivers.deinit();
        ch.senders.deinit();
        ch.mu.deinit();
        if (ch.buf) |p| free(p);
        free(ch);
    }
};

export fn __vex_chan_new(cap: u64, elem_size: u64, _: u64, drop_elem_thunk: ?ThunkFn) ?*Channel {
    if (cap == 0) return null;
    const cap_usize = std.math.cast(usize, cap) orelse return null;
    const esz = std.math.cast(usize, elem_size) orelse return null;
    var buf: ?[*]u8 = null;
    if (esz > 0) {
        const total = std.math.mul(usize, cap_usize, esz) catch return null;
        const slice = alloc(u8, total) orelse return null;
        buf = slice.ptr;
    }
    const mem = alloc(Channel, 1) orelse {
        if (buf) |p| free(p);
        return null;
    };
    const ch = &mem[0];
    ch.* = .{
        .buf = buf,
        .cap = cap_usize,
        .elem_size = esz,
        .drop_elem_thunk = drop_elem_thunk,
    };
    ch.live.link();
    return ch;
}

/// ส่งค่าเข้า `Channel` (คืน 0 เมื่อสำเร็จ, 1 เมื่อปิดหรือถูกยกเลิกพร้อมข้อความใน `err_out`)
export fn __vex_chan_send(chan: ?*Channel, val: ?[*]const u8, err_out: ?[*]u8) u8 {
    const ch = chan orelse {
        if (err_out) |dst| writeErr(dst, "channel closed");
        return 1;
    };
    ch.mu.lock();
    while (true) {
        if (ch.closed) {
            ch.mu.unlock();
            if (err_out) |dst| writeErr(dst, "channel closed");
            return 1;
        }
        if (isCurrentScopeCancelled()) {
            // การปลุกที่ได้มาอาจเป็นของช่องที่ว่าง ส่งต่อให้ผู้ส่งของ `@scope` อื่น (`BUG-041`)
            const wakes = !ch.blocked(.send) and ch.senders.ring();
            ch.mu.unlock();
            if (wakes) ch.senders.wake();
            if (err_out) |dst| writeErr(dst, "cancelled");
            return 1;
        }
        if (ch.len < ch.cap) break;

        ch.wait(.send);
    }
    if (ch.elem_size > 0) {
        if (ch.slotAt(ch.tail)) |dst| {
            if (val) |src| @memcpy(dst[0..ch.elem_size], src[0..ch.elem_size]);
        }
    }
    ch.tail = (ch.tail + 1) % ch.cap;
    ch.setLen(ch.len + 1);
    const wakes = ch.receivers.ring();
    ch.mu.unlock();
    if (wakes) ch.receivers.wake();
    return 0;
}

/// รับค่าจาก `Channel` (คืน 0 เมื่อสำเร็จพร้อมคัดลอกลง `out`, 1 เมื่อปิดหรือถูกยกเลิกพร้อมข้อความใน `out`)
export fn __vex_chan_recv(chan: ?*Channel, out: ?[*]u8) u8 {
    const ch = chan orelse {
        if (out) |dst| writeErr(dst, "channel closed");
        return 1;
    };
    ch.mu.lock();
    while (true) {
        if (ch.len > 0) break;
        if (ch.closed) {
            ch.mu.unlock();
            if (out) |dst| writeErr(dst, "channel closed");
            return 1;
        }
        if (isCurrentScopeCancelled()) {
            ch.mu.unlock();
            if (out) |dst| writeErr(dst, "cancelled");
            return 1;
        }

        ch.wait(.recv);
    }
    if (ch.elem_size > 0) {
        if (out) |dst| {
            if (ch.slotAt(ch.head)) |src| @memcpy(dst[0..ch.elem_size], src[0..ch.elem_size]);
        }
    }
    ch.head = (ch.head + 1) % ch.cap;
    ch.setLen(ch.len - 1);
    const wakes = ch.senders.ring();
    ch.mu.unlock();
    if (wakes) ch.senders.wake();
    return 0;
}

export fn __vex_chan_close(chan: ?*Channel) void {
    const ch = chan orelse return;
    ch.mu.lock();
    ch.closed = true;
    ch.receivers.wakeAll();
    ch.senders.wakeAll();
    ch.mu.unlock();
}

export fn __vex_chan_free(chan: ?*Channel) void {
    if (chan) |ch| Channel.destroy(&ch.live);
}

// --- เทสต์ (`zig test`; เรียกจาก `tests/runtime_zig.rs`) ---

/// ใส่ key ที่เลือกให้เริ่มค้นที่ช่องเดียวกันโดยรู้แค่ที่อยู่ของ map แล้วคืนจำนวนช่องที่ key ถูกดันไปไกลที่สุด
/// `weak` ให้ map ใช้แฮชที่ผู้โจมตีเดาไว้จริงๆ
fn worstShift(comptime kind: Map.Kind, weak: bool) !usize {
    const m = __vex_map_new(10240, @intFromBool(kind == .str), 8, 1, 1) orelse return error.OutOfMemory;
    defer __vex_map_free(m);
    try std.testing.expectEqual(kind, m.kind);
    var guess = m.*;
    guess.secret = .{ .seed = @intFromPtr(m), .factor = 0x9E3779B97F4A7C15 };
    if (weak) m.secret = guess.secret;

    var word: u64 = 0;
    while (m.len < 7000) : (word += 1) {
        const key = if (kind == .word) word else @as([]const u8, std.mem.asBytes(&word));
        if (guess.hashOf(kind, key) & m.mask != 77) continue;
        try std.testing.expectEqual(0, m.insert(kind, 1, key, "v"));
    }
    var worst: usize = 0;
    for (m.tags[0 .. m.mask + 1], m.places, 0..) |tag, pos, slot| {
        if (tag != 0) worst = @max(worst, (slot -% @as(usize, @truncate(m.storedHash(kind, pos)))) & m.mask);
    }
    return worst;
}

test "keys chosen from the address of a map do not pile up" {
    inline for (.{ Map.Kind.word, Map.Kind.str }) |kind| {
        // ตัวควบคุม: key ชุดนี้ต้องกองรวมกันจริงเมื่อแฮชเดาได้
        try std.testing.expectEqual(6999, try worstShift(kind, true));
        try std.testing.expect(try worstShift(kind, false) < 32 * Map.window);
    }
}

fn expectEntries(m: *Map, kind: Map.Kind, count: usize) !void {
    // ค้นเลยจำนวนที่ใส่ไปเท่าตัว เพื่อตรวจ key ที่ไม่มีด้วย
    for (0..2 * count) |i| {
        const key = TestKey.init(i);
        var out: [2]u64 = undefined;
        try std.testing.expectEqual(@intFromBool(i >= count), __vex_map_get(m, key.ptr(kind), @ptrCast(&out)));
        if (i < count) try std.testing.expectEqual(i, out[0]);
    }
}

const TestKey = struct {
    word: u64,
    fn init(i: usize) TestKey {
        return .{ .word = i * 64 };
    }
    fn ptr(key: *const TestKey, kind: Map.Kind) [*]const u8 {
        const Pair = struct {
            threadlocal var value: [2]u64 = undefined;
        };
        if (kind != .str) return @ptrCast(&key.word);
        Pair.value = .{ @intFromPtr(&key.word), 8 };
        return @ptrCast(&Pair.value);
    }
};

test "map keeps every entry while it grows" {
    for ([_]Map.Kind{ .word, .bytes, .str }) |kind| {
        // ความจุเริ่มต้นรอบขอบของตาราง และจำนวนที่ผ่านการขยายทั้งสองแบบ
        for ([_]u64{ 0, 1, 14, 15, 16, 28, 29, 3584, 3585 }) |cap| {
            const m = __vex_map_new(cap, @intFromBool(kind == .str), if (kind == .bytes) 4 else 8, 8, 8) orelse return error.OutOfMemory;
            defer __vex_map_free(m);
            const count = 9_000;
            for (0..count) |i| {
                const key = TestKey.init(i);
                try std.testing.expectEqual(0, __vex_map_insert(m, key.ptr(kind), @ptrCast(&i)));
                try std.testing.expect(m.len <= m.limit() and m.len <= m.cap);
                // สำเนาท้ายตารางต้องตรงกับช่องแรกๆ เสมอ
                try std.testing.expectEqualSlices(u8, m.tags[0..Map.window], (m.tags + m.mask + 1)[0..Map.window]);
                // ตารางเล็กที่เกือบเต็มมีรายการที่ล้นข้ามปลายตารางไปช่องแรกๆ แทบทุกครั้ง
                if (i < 64) try expectEntries(m, kind, i + 1);
            }
            try std.testing.expectEqual(count, m.len);
            try expectEntries(m, kind, count);
        }
    }
}

test "append_text grows a logarithmic number of times" {
    const v = __vex_vec_new(1, 1, 1) orelse return error.OutOfMemory;
    defer __vex_vec_free(v);
    const part: TextPart = .{ .a = @intFromPtr("x"), .b = 1, .kind = 5 };
    var grown: usize = 0;
    for (0..1_000_000) |_| {
        const before = v.cap;
        try std.testing.expectEqual(0, __vex_vec_append_text(v, @ptrCast(&part), 1));
        grown += @intFromBool(v.cap != before);
    }
    try std.testing.expectEqual(1_000_000, v.len);
    try std.testing.expect(grown <= 20);
    for (v.data[0..v.len]) |b| try std.testing.expectEqual('x', b);
}

test "append_text leaves the vec alone when the length overflows" {
    const v = __vex_vec_new(4, 1, 1) orelse return error.OutOfMemory;
    defer __vex_vec_free(v);
    const parts = [_]TextPart{
        .{ .a = @intFromPtr("x"), .b = 1, .kind = 5 },
        .{ .a = @intFromPtr("x"), .b = std.math.maxInt(u64), .kind = 5 },
    };
    try std.testing.expectEqual(1, __vex_vec_append_text(v, &parts, parts.len));
    try std.testing.expectEqual(0, v.len);
    try std.testing.expectEqual(4, v.cap);
}

test "map secrets are random" {
    const Other = struct {
        fn run(out: *?Map.Secret) void {
            const m = __vex_map_new(1, 0, 8, 1, 1) orelse return;
            defer __vex_map_free(m);
            out.* = .{ .seed = m.secret.seed ^ @intFromPtr(m), .factor = m.secret.factor };
        }
    };
    var here: ?Map.Secret = null;
    var there: ?Map.Secret = null;
    Other.run(&here);
    const thread = try std.Thread.spawn(.{}, Other.run, .{&there});
    thread.join();
    const a = here orelse return error.OutOfMemory;
    const b = there orelse return error.OutOfMemory;
    // แต่ละ thread สุ่มเอง ค่าคงที่หรือที่อยู่อย่างเดียวจึงให้ผลเท่ากันและไม่ผ่าน
    try std.testing.expect(a.seed != b.seed);
    try std.testing.expect(a.factor != b.factor);
    try std.testing.expect(a.factor & b.factor & 1 == 1);
}

/// thread ที่ใช้ `Channel` ในเทสต์ เริ่มใน `scope` ที่กำหนด
const ChanUser = struct {
    fn sendAll(ch: *Channel, scope: ?*Scope, count: u64) void {
        current_scope = scope;
        for (1..count + 1) |v| {
            var err: [64]u8 = undefined;
            if (__vex_chan_send(ch, @ptrCast(&@as(u64, v)), &err) != 0) return;
        }
    }

    fn recvAll(ch: *Channel, scope: ?*Scope, sum: *std.atomic.Value(u64)) void {
        current_scope = scope;
        var out: [64]u8 align(8) = undefined;
        while (__vex_chan_recv(ch, &out) == 0) {
            _ = sum.fetchAdd(std.mem.readInt(u64, out[0..8], .native), .monotonic);
        }
    }

    /// รอจน `count` thread หลับอยู่จริง
    fn untilAsleep(ch: *Channel, count: usize) void {
        while (true) {
            ch.mu.lock();
            const asleep = ch.receivers.asleep + ch.senders.asleep;
            ch.mu.unlock();
            if (asleep == count) return;
            _ = sched_yield();
        }
    }
};

fn exchange(comptime users: usize, cap: u64, count: u64) !void {
    // อยู่ใน `@scope` เหมือน task จริง ช่วงระหว่างตรวจคิวกับหลับจึงกว้างพอให้การปลุกแทรกได้
    var scope: Scope = undefined;
    scope.parent_scope = null;
    scope.cancelled = .init(false);
    const ch = __vex_chan_new(cap, 8, 8, null) orelse return error.OutOfMemory;
    defer __vex_chan_free(ch);
    var sum: std.atomic.Value(u64) = .init(0);
    var receivers: [users]std.Thread = undefined;
    var senders: [users]std.Thread = undefined;
    for (&receivers) |*t| t.* = try std.Thread.spawn(.{}, ChanUser.recvAll, .{ ch, &scope, &sum });
    for (&senders) |*t| t.* = try std.Thread.spawn(.{}, ChanUser.sendAll, .{ ch, &scope, count });
    for (senders) |t| t.join();
    __vex_chan_close(ch);
    for (receivers) |t| t.join();
    try std.testing.expectEqual(users * count * (count + 1) / 2, sum.load(.monotonic));
    try std.testing.expectEqual(0, ch.receivers.asleep + ch.senders.asleep);
}

test "channel hands over every value" {
    // ฝั่งละ 1 thread ไม่มี thread อื่นมาช่วยปลุกแทน การปลุกที่หายไปครั้งเดียวจึงค้าง
    try exchange(1, 1, 300_000);
    try exchange(16, 1, 5_000);
    try exchange(16, 3, 5_000);
}

test "sleeping receivers wake for a value, a close and a cancel" {
    var scope: Scope = undefined;
    scope.parent_scope = null;
    scope.cancelled = .init(false);
    for (0..200) |round| {
        const ch = __vex_chan_new(4, 8, 8, null) orelse return error.OutOfMemory;
        defer __vex_chan_free(ch);
        scope.cancelled.store(false, .monotonic);
        var sum: std.atomic.Value(u64) = .init(0);
        var threads: [4]std.Thread = undefined;
        for (&threads) |*t| t.* = try std.Thread.spawn(.{}, ChanUser.recvAll, .{ ch, &scope, &sum });
        ChanUser.untilAsleep(ch, threads.len);
        ChanUser.sendAll(ch, null, 4);
        while (sum.load(.monotonic) != 10) _ = sched_yield();
        ChanUser.untilAsleep(ch, threads.len);
        if (round % 2 == 0) __vex_chan_close(ch) else cancelScope(&scope);
        for (threads) |t| t.join();
        try std.testing.expectEqual(0, ch.receivers.asleep);
    }
}

test "a lone sleeping receiver wakes for a value" {
    const ch = __vex_chan_new(1, 8, 8, null) orelse return error.OutOfMemory;
    defer __vex_chan_free(ch);
    var sum: std.atomic.Value(u64) = .init(0);
    const thread = try std.Thread.spawn(.{}, ChanUser.recvAll, .{ ch, null, &sum });
    ChanUser.untilAsleep(ch, 1);
    ChanUser.sendAll(ch, null, 1);
    while (sum.load(.monotonic) != 1) _ = sched_yield();
    __vex_chan_close(ch);
    thread.join();
}

test "sleeping senders wake for a close" {
    for (0..200) |_| {
        const ch = __vex_chan_new(1, 8, 8, null) orelse return error.OutOfMemory;
        defer __vex_chan_free(ch);
        ChanUser.sendAll(ch, null, 1);
        var threads: [4]std.Thread = undefined;
        for (&threads) |*t| t.* = try std.Thread.spawn(.{}, ChanUser.sendAll, .{ ch, null, 1 });
        ChanUser.untilAsleep(ch, threads.len);
        __vex_chan_close(ch);
        for (threads) |t| t.join();
        try std.testing.expectEqual(1, ch.len);
    }
}

test "a cancelled sender passes its wakeup on" {
    // `BUG-041`: ถ้าการปลุกหาย ผู้ส่งที่ไม่ถูกยกเลิกจะค้างที่ `join`
    for (0..20) |_| {
        const ch = __vex_chan_new(1, 8, 8, null) orelse return error.OutOfMemory;
        defer __vex_chan_free(ch);
        var cancelled: Scope = undefined;
        cancelled.parent_scope = null;
        cancelled.cancelled = .init(false);
        var other = cancelled;
        ChanUser.sendAll(ch, null, 1);
        const first = try std.Thread.spawn(.{}, ChanUser.sendAll, .{ ch, &cancelled, 1 });
        ChanUser.untilAsleep(ch, 1);
        const second = try std.Thread.spawn(.{}, ChanUser.sendAll, .{ ch, &other, 1 });
        ChanUser.untilAsleep(ch, 2);
        // `cancelScope` ตั้ง flag แล้วถูกสลับออกก่อนปลุก ระหว่างนั้นมีช่องว่าง
        cancelled.cancelled.store(true, .release);
        var out: [64]u8 align(8) = undefined;
        try std.testing.expectEqual(0, __vex_chan_recv(ch, &out));
        // ไม่มีตัวใดออกจากการหลับจนกว่าจะถูกปลุก จึงรอให้ตื่นก่อนยกเลิกต่อ
        while (true) {
            ch.mu.lock();
            const asleep = ch.senders.asleep;
            ch.mu.unlock();
            if (asleep < 2) break;
            _ = sched_yield();
        }
        second.join();
        cancelScope(&cancelled);
        first.join();
        try std.testing.expectEqual(1, ch.len);
    }
}

/// งานที่ panic ก่อนและยังคัดลอกรายงานอยู่ตอนที่งานอื่นถูก `join`
const SlowPanic = struct {
    var scope: ?*Scope = null;
    var reported: bool = false;

    extern "c" fn usleep(usec: c_uint) c_int;

    fn finish(_: ?*anyopaque) callconv(.c) void {
        _ = usleep(20_000);
        const s = scope orelse return;
        s.first_panic = .clone(&.{ .code = .of("E0910"), .en = .of("first"), .th = .of("first"), .kind = .panic });
        s.panic_state.store(2, .release);
    }
    fn receive(r: *const Report) callconv(.c) void {
        reported = std.mem.eql(u8, r.en.get(), "first");
    }
    fn task(s: *Scope) !*Task {
        const mem = alloc(Task, 1) orelse return error.OutOfMemory;
        mem[0] = .{
            .scope = s,
            .thunk = finish,
            .drop_result_thunk = null,
            .payload = null,
            .result_offset = 0,
            .result_size = 0,
        };
        mem[0].next = s.tasks;
        s.tasks = &mem[0];
        return &mem[0];
    }
};

test "join waits for the report of a panic in another task" {
    // `BUG-049`: เดิมกลับไปหาผู้เรียกโดยไม่เขียนผลลัพธ์ เพราะรายงานของงานแรกยังไม่เสร็จ
    const s = __vex_scope_enter() orelse return error.OutOfMemory;
    s.panic_state.store(1, .release);
    SlowPanic.scope = s;
    const first = try SlowPanic.task(s);
    if (!startThread(first)) return error.NoThread;
    first.has_thread = true;
    const second = try SlowPanic.task(s);

    const old = receiver;
    receiver = SlowPanic.receive;
    defer receiver = old;
    __vex_task_join(second, null, 0);
    const reported = SlowPanic.reported;
    stopped = false;
    __vex_scope_exit(s, 1);
    try std.testing.expect(reported);
}

test "process_run and process_capture work and roll back on limit" {
    var res: ProcessResult = undefined;
    try std.testing.expectEqual(@as(u8, 1), __vex_process_run(0, null, 0, null, 0, &res));
    try std.testing.expectEqualStrings("empty args", res.text.get());

    const ok_args = [_]Str{.of("true")};
    try std.testing.expectEqual(@as(u8, 0), __vex_process_run(0, null, 0, &ok_args, ok_args.len, &res));
    try std.testing.expectEqual(@as(i32, 0), res.code);

    const out_v = __vex_vec_new(4, 1, 1) orelse return error.OutOfMemory;
    defer __vex_vec_free(out_v);
    const err_v = __vex_vec_new(4, 1, 1) orelse return error.OutOfMemory;
    defer __vex_vec_free(err_v);
    try std.testing.expect(out_v.appendBytes("!"));
    try std.testing.expect(err_v.appendBytes("?"));

    const cap_args = [_]Str{ .of("sh"), .of("-c"), .of("printf hi; printf er >&2") };
    try std.testing.expectEqual(@as(u8, 0), __vex_process_capture(0, null, 0, &cap_args, cap_args.len, out_v, err_v, 4, &res));
    try std.testing.expectEqual(@as(i32, 0), res.code);
    try std.testing.expectEqualStrings("!hi", out_v.data[0..out_v.len]);
    try std.testing.expectEqualStrings("?er", err_v.data[0..err_v.len]);

    try std.testing.expectEqual(@as(u8, 1), __vex_process_capture(0, null, 0, &cap_args, cap_args.len, out_v, err_v, 3, &res));
    try std.testing.expectEqualStrings("output too large", res.text.get());
    try std.testing.expectEqualStrings("!hi", out_v.data[0..out_v.len]);
    try std.testing.expectEqualStrings("?er", err_v.data[0..err_v.len]);
}

test "fs_read_to_vec appends, enforces max_bytes, and rolls back" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    try tmp.dir.writeFile(std.testing.io, .{ .sub_path = "empty", .data = "" });
    try tmp.dir.writeFile(std.testing.io, .{ .sub_path = "data", .data = "hello" });

    var path_buf: [std.fs.max_path_bytes]u8 = undefined;
    const empty_n = try tmp.dir.realPathFile(std.testing.io, "empty", &path_buf);
    const empty_path = path_buf[0..empty_n];
    var data_buf: [std.fs.max_path_bytes]u8 = undefined;
    const data_n = try tmp.dir.realPathFile(std.testing.io, "data", &data_buf);
    const data_path = data_buf[0..data_n];

    const v = __vex_vec_new(2, 1, 1) orelse return error.OutOfMemory;
    defer __vex_vec_free(v);
    try std.testing.expect(v.appendBytes("!"));

    var res: FsResult = undefined;
    try std.testing.expectEqual(@as(u8, 1), __vex_fs_read_to_vec("", 0, v, 10, &res));
    try std.testing.expectEqualStrings("invalid path", res.text.get());
    try std.testing.expectEqualStrings("!", v.data[0..v.len]);

    try std.testing.expectEqual(@as(u8, 0), __vex_fs_read_to_vec(empty_path.ptr, empty_path.len, v, 0, &res));
    try std.testing.expectEqual(@as(u64, 0), res.count);
    try std.testing.expectEqualStrings("!", v.data[0..v.len]);

    try std.testing.expectEqual(@as(u8, 1), __vex_fs_read_to_vec(data_path.ptr, data_path.len, v, 0, &res));
    try std.testing.expectEqualStrings("file too large", res.text.get());
    try std.testing.expectEqualStrings("!", v.data[0..v.len]);

    try std.testing.expectEqual(@as(u8, 1), __vex_fs_read_to_vec(data_path.ptr, data_path.len, v, 4, &res));
    try std.testing.expectEqualStrings("file too large", res.text.get());
    try std.testing.expectEqualStrings("!", v.data[0..v.len]);

    try std.testing.expectEqual(@as(u8, 0), __vex_fs_read_to_vec(data_path.ptr, data_path.len, v, 5, &res));
    try std.testing.expectEqual(@as(u64, 5), res.count);
    try std.testing.expectEqualStrings("!hello", v.data[0..v.len]);
}

fn checkFmt(kind: u8, bits: u64, param: u64, expected: []const u8) !void {
    const v = __vex_vec_new(4, 1, 1) orelse return error.OutOfMemory;
    defer __vex_vec_free(v);
    try std.testing.expectEqual(@as(u8, 0), __vex_fmt_append(v, kind, bits, param));
    try std.testing.expectEqualStrings(expected, v.data[0..v.len]);
}

test "fmt formats fixed half-to-even, ints, uints, and hex" {
    try checkFmt(0, @bitCast(@as(f64, 3.14159)), 2, "3.14");
    try checkFmt(0, @bitCast(@as(f64, 0.5)), 0, "0");
    try checkFmt(0, @bitCast(@as(f64, 1.5)), 0, "2");
    try checkFmt(0, @bitCast(@as(f64, 2.5)), 0, "2");
    try checkFmt(0, @bitCast(@as(f64, 3.5)), 0, "4");
    try checkFmt(0, @bitCast(@as(f64, 4.5)), 0, "4");
    try checkFmt(0, @bitCast(@as(f64, -2.5)), 0, "-2");
    try checkFmt(0, @bitCast(@as(f64, -3.5)), 0, "-4");
    try checkFmt(0, @bitCast(@as(f64, 1.005)), 2, "1.00");
    try checkFmt(0, @bitCast(@as(f64, 2.675)), 2, "2.67");
    try checkFmt(0, @bitCast(@as(f64, 0.004)), 2, "0.00");
    try checkFmt(0, @bitCast(@as(f64, 0.999)), 2, "1.00");
    try checkFmt(0, @bitCast(@as(f64, -0.0)), 2, "-0.00");
    try checkFmt(0, @bitCast(@as(f64, 5e-324)), 0, "0");
    try checkFmt(0, @bitCast(std.math.nan(f64)), 2, "NaN");
    try checkFmt(0, @bitCast(std.math.inf(f64)), 2, "inf");
    try checkFmt(0, @bitCast(-std.math.inf(f64)), 2, "-inf");
    try checkFmt(1, @bitCast(@as(i64, 7)), 3, "007");
    try checkFmt(1, @bitCast(@as(i64, -7)), 4, "-007");
    try checkFmt(1, @bitCast(@as(i64, std.math.minInt(i64))), 22, "-009223372036854775808");
    try checkFmt(2, std.math.maxInt(u64), 22, "0018446744073709551615");
    try checkFmt(3, 255, 4, "00ff");
    try checkFmt(3, std.math.maxInt(u64), 18, "00ffffffffffffffff");

    const huge = __vex_vec_new(400, 1, 1) orelse return error.OutOfMemory;
    defer __vex_vec_free(huge);
    try std.testing.expectEqual(@as(u8, 0), __vex_fmt_append(huge, 0, @bitCast(@as(f64, 1e308)), 2));
    try std.testing.expectEqual(@as(usize, 312), huge.len);

    const tiny = __vex_vec_new(4, 1, 1) orelse return error.OutOfMemory;
    defer __vex_vec_free(tiny);
    try std.testing.expectEqual(@as(u8, 0), __vex_fmt_append(tiny, 0, @bitCast(@as(f64, 5e-324)), 1200));
    try std.testing.expectEqual(@as(usize, 1202), tiny.len);
    try std.testing.expectEqualStrings("0.", tiny.data[0..2]);
    try std.testing.expectEqual(@as(u8, '5'), tiny.data[1075]);
    for (tiny.data[1076..1202]) |b| try std.testing.expectEqual(@as(u8, '0'), b);
}
