//! runtime ของ Vex ชุดเดียวที่ทั้ง `vex run` และ `vex build` ใช้ (`D-039`)
//!
//! ห้ามเขียนฟังก์ชันในไฟล์นี้ซ้ำใน `runtime.rs` หรือ C shim ของ `object.rs`
const std = @import("std");

extern fn realloc(ptr: ?*anyopaque, size: usize) ?*anyopaque;
extern fn free(ptr: ?*anyopaque) void;
extern fn write(fd: c_int, ptr: [*]const u8, len: usize) isize;
extern fn exit(code: c_int) noreturn;

/// ยังอยู่ใน `runtime.rs` และ C shim จนกว่าจะย้ายกลุ่ม arena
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
