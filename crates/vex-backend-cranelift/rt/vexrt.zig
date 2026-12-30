//! runtime ของ Vex ชุดเดียวที่ทั้ง `vex run` และ `vex build` ใช้ (`D-039`)
//!
//! ห้ามเขียนฟังก์ชันในไฟล์นี้ซ้ำใน `runtime.rs` หรือ C shim ของ `object.rs`
const std = @import("std");
const builtin = @import("builtin");

extern fn realloc(ptr: ?*anyopaque, size: usize) ?*anyopaque;
extern fn free(ptr: ?*anyopaque) void;
extern fn write(fd: c_int, ptr: [*]const u8, len: usize) isize;
extern fn exit(code: c_int) noreturn;
const errno = @extern(*const fn () callconv(.c) *c_int, .{
    .name = if (builtin.os.tag == .macos) "__error" else "__errno_location",
});

/// สองฟังก์ชันนี้ยังอยู่ใน `runtime.rs` และ C shim จนกว่าจะย้ายกลุ่ม arena
extern fn __vex_arena_alloc(arena: ?*anyopaque, count: u64, size: u64, alignment: u64, file: ?[*]const u8, file_len: u64, line: u32, col: u32) ?[*]u8;
extern fn __vex_arena_copy_str(arena: ?*anyopaque, p: ?[*]const u8, len: u64, file: ?[*]const u8, file_len: u64, line: u32, col: u32) ?[*]const u8;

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

export fn __vex_rt_cleanup() void {
    while (kept) |node| {
        kept = node.next;
        free(node.ptr);
        free(node);
    }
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
    arena: ?*anyopaque,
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

export fn __vex_io_print_scalar(bits: u64, kind: u8, to_stderr: u8) void {
    const value = formatScalar(bits, kind);
    writeAll(if (to_stderr != 0) 2 else 1, value.text());
}
export fn __vex_io_print(p: ?[*]const u8, len: u64) void {
    writeAll(1, view(p, len));
}
export fn __vex_io_println(p: ?[*]const u8, len: u64) void {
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
    arena: ?*anyopaque,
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
    var at: Scalar = .{};
    at.put(":");
    at.int(line, 10);
    at.put(":");
    at.int(col, 10);
    var out: Out = .{ .fd = 2 };
    for ([_][]const u8{ "[", file, at.text(), "] ", label, " = " }) |part| out.put(part);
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
