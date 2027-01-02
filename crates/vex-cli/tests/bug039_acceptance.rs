//! `BUG-039`: ที่มาของค่าหนึ่งรากโตเกินจน `vex check` ช้าในโปรแกรมสุ่มที่ซับซ้อน
//! ต้องยุบที่มาให้จบเร็วโดยไม่ให้กฎอายุ (`E0209`) หรือ data race ตามหน่วยความจำ (`D-045`, `D-046`) หลุด

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_bug039_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn vex(&self, args: &[&str]) -> Output {
        must(
            Command::new(env!("CARGO_BIN_EXE_vex"))
                .args(args)
                .current_dir(&self.0)
                .output(),
            "run vex",
        )
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn must<T, E: std::fmt::Display>(res: Result<T, E>, what: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// โปรแกรมที่สลับ struct กับ slice ในลูปหลายชั้น พร้อม `spawn` และ `Channel`
/// ก่อนแก้ `BUG-039` ใช้เวลาตรวจราว 18 วินาทีใน dev build
const SOURCE: &str = r#"package main
use std/io
type Two struct {
    xs []i64
    ys []i64
}
func fill(x []i64) i64 { x[0] = 7; return 0 }
func read(x []i64) i64 { return x[0] }
func bump(inout x []i64) i64 { x[0] += 1; return x[0] }
func set(inout r [][]i64, s []i64) { r[0] = s }
func work(ch Channel[[]i64]) i64 {
    match ch.recv() {
        Ok(q) { q[0] += 1; return q[0] }
        Err(_) { return 0 }
    }
}

func fn0(x []i64, y []i64, rr [][]i64, inout t Two) i64 {
    var a []i64 = x
    var b []i64 = y
    var t0 = Two { xs: a, ys: b }
    var rows_local [][]i64 = rr
    bump(inout t0.xs)
    @scope {
        var ch Channel[[]i64] = chan_new(4)
        spawn work(ch)
        ch.send(move a)
    }
    @scope {
        spawn fill(a)
        spawn read(rows_local[0])
    }
    a = b
    _ = fn0(a, t.ys, rows_local, inout t)
    @scope {
        var ch Channel[[]i64] = chan_new(4)
        spawn work(ch)
        ch.send(move a)
    }
    a[0] = b[0]
    x[0] = a[0]
    set(inout rows_local, x)
    set(inout rows_local, b)
    set(inout rows_local, rr[1])
    @scope {
        spawn fill(a)
        spawn read(b)
    }
    a = t0.ys
    t0.xs[0] = 1
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: rows_local[1], ys: t0.ys }
    set(inout rows_local, rr[0])
    a = t0.xs
    t0 = Two { xs: t0.ys, ys: x }
    set(inout rows_local, rows_local[0])
    a = rows_local[1]
    t0 = Two { xs: x, ys: t0.xs }
    set(inout rows_local, t0.xs)
    b = b
    }
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: rows_local[0], ys: rr[1] }
    set(inout rows_local, rr[1])
    a = rr[1]
    t0 = Two { xs: rows_local[1], ys: b }
    set(inout rows_local, rows_local[0])
    b = rows_local[0]
    t0 = Two { xs: y, ys: rows_local[1] }
    set(inout rows_local, t0.xs)
    b = y
    }
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: t0.xs, ys: a }
    set(inout rows_local, rows_local[0])
    a = rows_local[1]
    t0 = Two { xs: x, ys: a }
    set(inout rows_local, rr[0])
    b = rows_local[1]
    t0 = Two { xs: x, ys: rr[1] }
    set(inout rows_local, a)
    b = a
    t0 = Two { xs: t0.xs, ys: rr[1] }
    set(inout rows_local, t0.ys)
    a = t0.ys
    }
    return fill(x)
}

func fn1(x []i64, y []i64, rr [][]i64, inout t Two) i64 {
    var a []i64 = x
    var b []i64 = y
    var t0 = Two { xs: a, ys: b }
    var rows_local [][]i64 = rr
    @scope {
        spawn fill(b)
        spawn read(rows_local[0])
    }
    _ = fn1(b, b, rows_local, inout t)
    _ = fn1(a, t.ys, rows_local, inout t)
    t0 = Two { xs: t0.ys, ys: rows_local[1] }
    @scope {
        var ch Channel[[]i64] = chan_new(4)
        spawn work(ch)
        ch.send(move b)
    }
    set(inout rows_local, rows_local[1])
    bump(inout a)
    bump(inout t0.xs)
    bump(inout b)
    t0 = Two { xs: t0.xs, ys: rows_local[0] }
    @scope {
        spawn fill(a)
        spawn read(rows_local[0])
    }
    a = rr[1]
    @scope {
        var ch Channel[[]i64] = chan_new(4)
        spawn work(ch)
        ch.send(move b)
    }
    a = rr[1]
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: rows_local[0], ys: y }
    set(inout rows_local, x)
    a = a
    t0 = Two { xs: a, ys: y }
    set(inout rows_local, rows_local[1])
    a = t0.xs
    t0 = Two { xs: rr[1], ys: t0.xs }
    set(inout rows_local, x)
    a = t0.xs
    }
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: rows_local[1], ys: t0.xs }
    set(inout rows_local, a)
    b = rows_local[0]
    t0 = Two { xs: t0.xs, ys: y }
    set(inout rows_local, rr[1])
    a = rr[0]
    t0 = Two { xs: y, ys: y }
    set(inout rows_local, rows_local[1])
    b = rows_local[0]
    }
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: y, ys: x }
    set(inout rows_local, t0.xs)
    a = x
    t0 = Two { xs: rr[0], ys: t0.xs }
    set(inout rows_local, y)
    b = t0.xs
    t0 = Two { xs: b, ys: y }
    set(inout rows_local, rows_local[0])
    b = b
    }
    return fill(x)
}

func fn2(x []i64, y []i64, rr [][]i64, inout t Two) i64 {
    var a []i64 = x
    var b []i64 = y
    var t0 = Two { xs: a, ys: b }
    var rows_local [][]i64 = rr
    _ = fn2(t.xs, rows_local[0], rows_local, inout t)
    b = rows_local[1]
    @scope {
        var ch Channel[[]i64] = chan_new(4)
        spawn work(ch)
        ch.send(move b)
    }
    @scope {
        spawn fill(b)
        spawn read(rows_local[0])
    }
    bump(inout t0.xs)
    set(inout rows_local, rr[1])
    b = rr[0]
    bump(inout t0.xs)
    bump(inout t0.ys)
    bump(inout t0.xs)
    _ = fn1(t.xs, t.ys, rows_local, inout t)
    var u1 []i64 = rows_local[1]
    u1[0] = 2
    set(inout rows_local, y)
    _ = fn1(t.xs, b, rows_local, inout t)
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: t0.xs, ys: t0.ys }
    set(inout rows_local, rows_local[1])
    b = rows_local[0]
    t0 = Two { xs: b, ys: x }
    set(inout rows_local, t0.xs)
    b = rows_local[0]
    t0 = Two { xs: rr[1], ys: rr[0] }
    set(inout rows_local, rows_local[0])
    a = t0.ys
    t0 = Two { xs: t0.xs, ys: rr[1] }
    set(inout rows_local, y)
    a = t0.ys
    }
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: t0.xs, ys: a }
    set(inout rows_local, y)
    a = t0.xs
    t0 = Two { xs: a, ys: t0.xs }
    set(inout rows_local, b)
    b = t0.xs
    t0 = Two { xs: y, ys: t0.ys }
    set(inout rows_local, rr[0])
    a = x
    t0 = Two { xs: y, ys: rows_local[1] }
    set(inout rows_local, x)
    a = rr[1]
    }
    for var k = 0; k < 2; k += 1 {
    t0 = Two { xs: t0.ys, ys: rows_local[1] }
    set(inout rows_local, a)
    b = x
    t0 = Two { xs: rows_local[0], ys: x }
    set(inout rows_local, b)
    b = a
    }
    return fill(x)
}

pub func main() {
    @arena(4KB) {
        var a []i64 = arena_alloc(8)
        var b []i64 = arena_alloc(8)
        var rows [][]i64 = arena_alloc(2)
        rows[0] = a
        rows[1] = b
        var t = Two { xs: a, ys: b }
        _ = fn0(a, b, rows, inout t)
    }
}
"#;

#[test]
fn complex_random_shape_checks_quickly_without_losing_diagnostics() {
    let dir = TempDir::new("quick");
    must(std::fs::write(dir.0.join("a.vex"), SOURCE), "write");
    let start = std::time::Instant::now();
    let out = dir.vex(&["check", "a.vex", "--format=json"]);
    let elapsed = start.elapsed();
    assert!(elapsed.as_secs() < 8, "ตรวจช้าเกินไป: {elapsed:?}");
    let log = text(&out.stdout);
    // จำนวน diagnostic ตรงกับก่อนยุบที่มา ทุกข้อความครบถ้วน (P1, P4, D-045, D-046)
    // `E0209` เคยเป็น 37: `set(inout rows_local, rr[1])` สองจุดเท่ากับ `rr[0] = rr[1]` ซึ่ง `D-033` ข้อ 2 อนุญาต
    for (code, count) in [("E0204", 24), ("E0208", 7), ("E0209", 35)] {
        let found = log.matches(&format!("\"code\":\"{code}\"")).count();
        assert_eq!(found, count, "{code} เปลี่ยนไป: {log}");
    }
    assert!(
        log.contains("requires `move"),
        "กฎส่งหน่วยความจำเข้า Channel หายไป: {log}"
    );
    assert!(
        log.contains("spawned task in this `@scope`"),
        "กฎ data race ของ spawn หายไป: {log}"
    );
}

/// `v` มีที่มาได้ 8 ทางจึงถูกยุบ แต่ยังต้องเห็นว่า `w[0] = q` ทำให้ `v[0]` เป็น `q`
const MANY_ALIASES: &str = r#"package main
use std/io
type T struct {
    a [][][]i64
    b [][][]i64
    c [][][]i64
    d [][][]i64
    e [][][]i64
    f [][][]i64
    g [][][]i64
    h [][][]i64
}
func fill(x []i64) i64 {
    x[0] = 7
    return 0
}
func f(inout t T, move q []i64, n i64) {
    var w = t.a[0]
    var v = t.a[0]
    if n > 0 { v = t.a[0] }
    if n > 1 { v = t.b[0] }
    if n > 2 { v = t.c[0] }
    if n > 3 { v = t.d[0] }
    if n > 4 { v = t.e[0] }
    if n > 5 { v = t.f[0] }
    if n > 6 { v = t.g[0] }
    if n > 7 { v = t.h[0] }
    w[0] = q
    var z = v[0]
    @scope {
        spawn fill(q)
        z[0] = 1
    }
}
func main() { }
"#;

/// ข้อความจาก `@arena` สองชั้นอยู่ใน struct เดียวกัน ต้องไม่ยุบอายุสั้นรวมกับอายุยาว
const MIXED_LIFETIMES: &str = r#"package main
use std/io
type S struct {
    a str
    b str
    c str
    d str
    e str
}
func main() {
    @arena(1KB) {
        var x = arena_str("outer")
        var out = S { a: x, b: x, c: x, d: x, e: x }
        @arena(1KB) {
            var y = arena_str("inner")
            var u = S { a: y, b: x, c: x, d: x, e: x }
            out = u
        }
        io.println(out.a)
    }
}
"#;

#[test]
fn summaries_keep_races_and_short_lifetimes() {
    let dir = TempDir::new("summary");
    for (code, src) in [("E0204", MANY_ALIASES), ("E0209", MIXED_LIFETIMES)] {
        must(std::fs::write(dir.0.join("a.vex"), src), "write");
        let out = dir.vex(&["check", "a.vex"]);
        let log = text(&out.stdout) + &text(&out.stderr);
        assert_eq!(
            log.matches(&format!("error[{code}]")).count(),
            1,
            "{src}\n=> {log}"
        );
        assert_eq!(log.matches("error[").count(), 1, "{src}\n=> {log}");
    }
}
