//! ข้อมูลที่ส่งเข้า `Channel` เป็นของผู้รับ ใช้ผ่านชื่ออื่นต่อไม่ได้ (`D-046`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_chanrace_{}_{name}", std::process::id()));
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

/// `funcs` คือฟังก์ชันเพิ่ม, `body` อยู่ใน `main` ที่มี slice `a`, `c` แยกก้อนกัน และ `b` เป็นชื่ออื่นของ `a`
fn source(funcs: &str, body: &str) -> String {
    let body = body
        .replace("LOOP {", "for var i = 0; i < 3; i += 1 {")
        .replace("CH", "var ch Channel[[]i64] = chan_new(8)");
    format!(
        r#"package main
use std/io
type Two struct {{
    xs []i64
    ys []i64
}}
func fill(x []i64) i64 {{
    x[0] = 7
    return 0
}}
func work(ch Channel[[]i64]) i64 {{
    match ch.recv() {{
        Ok(q) {{
            q[0] += 1
            return q[0]
        }}
        Err(_) {{
            return 0
        }}
    }}
}}
func relay(ch Channel[[]i64], move x []i64) {{
    y := x
    ch.send(move y)
}}
func relay2(ch Channel[[]i64], move x []i64) {{
    relay(ch, move x)
}}
func sendtwo(ch Channel[[]i64], move x []i64, move y []i64) {{
    ch.send(move x)
    ch.send(move y)
}}
func eat(move x []i64) i64 {{
    x[0] = 2
    return x[0]
}}
func sendstr(ch Channel[str], s str) {{
    ch.send(move s)
}}
{funcs}
func main() {{
    @arena(4KB) {{
        var a []i64 = arena_alloc(8)
        var c []i64 = arena_alloc(8)
        var rows [][]i64 = arena_alloc(2)
        rows[0] = a
        rows[1] = c
        var b = a
        {body}
    }}
}}
"#
    )
}

fn program(body: &str) -> String {
    source("", body)
}

fn check(dir: &TempDir, body: &str) -> (bool, String) {
    must(std::fs::write(dir.0.join("a.vex"), program(body)), "write");
    let out = dir.vex(&["check", "a.vex"]);
    (out.status.success(), text(&out.stdout) + &text(&out.stderr))
}

fn assert_rejected(name: &str, code: &str, bodies: &[&str]) {
    let dir = TempDir::new(name);
    let mut wrong = Vec::new();
    for body in bodies {
        let (ok, log) = check(&dir, body);
        let errors = log.matches("error[").count();
        if ok || errors != 1 || !log.contains(&format!("error[{code}]")) {
            wrong.push(format!("{body}\n=> {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn using_another_name_after_send_is_rejected() {
    assert_rejected(
        "alias",
        "E0204",
        &[
            "@scope {\nCH\nspawn work(ch)\nch.send(move a)\nb[0] = 3\n}",
            "@scope {\nCH\nspawn work(ch)\nch.send(move a)\nio.println(b[0])\n}",
            "@scope {\nCH\nspawn work(ch)\nch.send(move a)\nspawn fill(b)\n}",
            "@scope {\nCH\nspawn work(ch)\nch.send(move a)\nch.send(move b)\n}",
            "@scope {\nCH\nspawn work(ch)\nspawn fill(a)\nch.send(move b)\n}",
            "@scope {\nCH\nspawn work(ch)\nl := a[0:3]\nr := a[2:4]\nch.send(move l)\nch.send(move r)\n}",
            "@scope {\nCH\nspawn work(ch)\nr := rows[0]\nch.send(move r)\nrows[0][0] = 1\n}",
            // ตัวแปรเดิมได้ค่าใหม่ที่ชี้ข้อมูลเดิม
            "@scope {\nCH\nspawn work(ch)\nch.send(move a)\na = b\na[0] = 1\n}",
            "@scope {\nspawn eat(move a)\na = b\na[0] = 1\n}",
            // รอบถัดไปของลูป และ `defer`
            "@scope {\nCH\nspawn work(ch)\nLOOP {\nvar d = b\nch.send(move d)\n}\n}",
            "@scope {\nCH\nspawn work(ch)\nLOOP {\nb[0] = i\nvar d = c\nif i > 1 {\nd = b\n}\nch.send(move d)\nbreak\n}\nb[0] = 1\n}",
            "@scope {\nCH\nspawn work(ch)\nif c.len > 0 {\ndefer { b[0] = 1 }\nch.send(move a)\n}\n}",
            // ส่งผ่านฟังก์ชัน
            "@scope {\nCH\nspawn work(ch)\nrelay(ch, move a)\nb[0] = 1\n}",
            "@scope {\nCH\nspawn work(ch)\nrelay2(ch, move a)\nb[0] = 1\n}",
            "@scope {\nCH\nspawn work(ch)\nspawn relay2(ch, move a)\nb[0] = 1\n}",
            "@scope {\nCH\nspawn work(ch)\nsendtwo(ch, move a, move b)\n}",
            // `ch` อยู่นานกว่า `@scope` ผู้รับจึงอาจเริ่มทีหลัง
            "CH\n@scope {\nch.send(move a)\n}\n@scope {\nspawn work(ch)\nb[0] = 1\n}",
            // ผู้รับส่งต่อแล้วใช้เอง
            "@scope {\nCH\nspawn work(ch)\nmatch ch.recv() {\nOk(q) {\nk := q\nch.send(move k)\nq[0] = 1\n}\nErr(_) {}\n}\n}",
        ],
    );
}

#[test]
fn sending_borrowed_parameters_requires_move() {
    let dir = TempDir::new("params");
    let start = "@scope {\nCH\nspawn work(ch)\n}";
    for (func, wants_move) in [
        (
            "func f(ch Channel[[]i64], x []i64) {\ny := x\nch.send(move y)\n}",
            true,
        ),
        (
            "func f(ch Channel[[]i64], inout x []i64) {\ny := x[0:1]\nch.send(move y)\n}",
            true,
        ),
        (
            "func f(ch Channel[[]i64], t Two) {\ny := t.xs\nch.send(move y)\n}",
            true,
        ),
        (
            "func f(ch Channel[[]i64], x []i64) {\ny := x\nrelay(ch, move y)\n}",
            true,
        ),
        (
            "func f(ch Channel[[]i64], x []i64) {\nch.send(move x)\n}",
            false,
        ),
        // ใช้ชื่ออื่นต่อหลังส่ง แม้ฟังก์ชันนี้ไม่มี `@scope`
        (
            "func f(ch Channel[[]i64], move x []i64) {\nz := x\nch.send(move x)\nz[0] = 1\n}",
            false,
        ),
        (
            "func f(ch Channel[[]i64], move x []i64) {\nz := x\ndefer { z[0] = 1 }\nch.send(move x)\n}",
            false,
        ),
    ] {
        must(
            std::fs::write(dir.0.join("a.vex"), source(func, start)),
            "write",
        );
        let out = dir.vex(&["check", "a.vex"]);
        let log = text(&out.stdout) + &text(&out.stderr);
        assert_eq!(log.matches("error[E0204]").count(), 1, "{func}\n=> {log}");
        assert_eq!(log.matches("error[").count(), 1, "{func}\n=> {log}");
        if wants_move {
            assert!(log.contains("requires `move "), "{func}\n=> {log}");
        }
    }
}

#[test]
fn giving_memory_away_and_receiving_it_stay_allowed() {
    let dir = TempDir::new("ok");
    let mut wrong = Vec::new();
    for body in [
        "@scope {\nCH\nspawn work(ch)\nch.send(move a)\nc[0] = 1\n}",
        "@scope {\nCH\nspawn work(ch)\nch.send(move a)\nch.send(move c)\n}",
        "@scope {\nCH\nspawn work(ch)\nLOOP {\nvar n []i64 = arena_alloc(1)\nn[0] = i\nch.send(move n)\n}\n}",
        "@scope {\nCH\nspawn work(ch)\nch.send(move a)\n}\nb[0] = 1\nio.println(b[0])",
        "@scope {\nCH\nspawn work(ch)\nrelay(ch, move a)\n}\nb[0] = 1",
        // ผู้รับใช้และส่งต่อได้เต็มที่
        "@scope {\nCH\nch.send(move a)\nLOOP {\nmatch ch.recv() {\nOk(q) {\nq[0] += 1\nch.send(move q)\n}\nErr(_) {}\n}\n}\n}",
        "@scope {\nCH\nvar back Channel[[]i64] = chan_new(8)\nch.send(move a)\nmatch ch.recv() {\nOk(q) {\nfill(q)\nback.send(move q)\n}\nErr(_) {}\n}\n}",
        // ไม่ได้ส่งต่อ
        "eat(move a)\nb[0] = 1",
        // ข้อความและตัวเลขแก้ร่วมกันไม่ได้อยู่แล้ว
        "@scope {\nvar sc Channel[str] = chan_new(2)\ns := \"x\"\nu := s\nsendstr(sc, s)\nsc.send(move s)\nio.println(u)\n}",
        "@scope {\nvar nc Channel[i64] = chan_new(2)\nn := b[0]\nnc.send(move n)\nb[0] = 1\n}",
    ] {
        let (ok, log) = check(&dir, body);
        if !ok {
            wrong.push(format!("{body}\n=> {log}"));
            continue;
        }
        let run = dir.vex(&["run", "a.vex"]);
        if !run.status.success() {
            wrong.push(format!("run {body}\n=> {}", text(&run.stderr)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// ลูปที่สลับ struct กับ slice เคยทำให้ที่มาโตเป็นเท่าตัวทุกชั้นจนตรวจไม่จบใน 40 วินาที
#[test]
fn swapping_structs_and_rows_in_a_loop_checks_quickly() {
    let dir = TempDir::new("quick");
    let step =
        "t = Two { xs: rows[1], ys: t.ys }\nset(inout rows, t.xs)\nt = Two { xs: t.ys, ys: c }";
    let funcs = format!(
        "func set(inout r [][]i64, s []i64) {{\nr[0] = s\n}}\nfunc g(c []i64, inout rows [][]i64, inout t Two) {{\nfor var i = 0; i < 2; i += 1 {{\n{step}\n}}\n}}"
    );
    let body = format!("var t = Two {{ xs: a, ys: c }}\nLOOP {{\n{step}\n}}");
    must(
        std::fs::write(dir.0.join("a.vex"), source(&funcs, &body)),
        "write",
    );
    let start = std::time::Instant::now();
    let out = dir.vex(&["check", "a.vex"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}
