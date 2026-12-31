//! ตัวแปรที่ได้ค่าคนละก้อนในแต่ละแขนยังนับว่าถึงทุกก้อนหลังรวมแขน (`BUG-040`)

use std::path::PathBuf;
use std::process::Command;

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `TASK` ใช้ก้อนของ `b` ผ่านชื่อที่หมดอายุแล้ว จึงเหลือแค่ `b` ที่ถึงก้อนนั้น
fn check(dir: &TempDir, body: &str) -> (bool, String) {
    let body = body.replace("TASK", "if n > 0 {\nk := b\nspawn fill(k)\n}");
    let source = format!(
        r#"package main
func fill(x []i64) i64 {{
    x[0] = 1
    return 0
}}
func work(ch Channel[[]i64]) i64 {{
    match ch.recv() {{
        Ok(q) {{
            q[0] += 1
        }}
        Err(_) {{
            return 0
        }}
    }}
    return 0
}}
func main() {{
    @arena(4KB) {{
        var g Channel[[]i64] = chan_new(8)
        var c []i64 = arena_alloc(8)
        var n = 2
        @scope {{
            spawn work(g)
            var b []i64 = arena_alloc(8)
            {body}
        }}
    }}
}}
"#
    );
    if let Err(e) = std::fs::write(dir.0.join("a.vex"), source) {
        panic!("write: {e}");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_vex"))
        .args(["check", "a.vex"])
        .current_dir(&dir.0)
        .output();
    match out {
        Ok(out) => (
            out.status.success(),
            String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned(),
        ),
        Err(e) => panic!("run vex: {e}"),
    }
}

fn temp_dir(name: &str) -> TempDir {
    let dir =
        TempDir(std::env::temp_dir().join(format!("vex_bug040_{}_{name}", std::process::id())));
    if let Err(e) = std::fs::create_dir_all(&dir.0) {
        panic!("create temp dir: {e}");
    }
    dir
}

#[test]
fn memory_from_every_path_is_remembered() {
    let dir = temp_dir("bad");
    let fresh = "var q []i64 = arena_alloc(2)\nb = q\nvar z = q\ng.send(move z)";
    let received = "var q = p\nb = q\nvar z = q\ng.send(move z)";
    let mut wrong = Vec::new();
    for body in [
        // แขนแรกส่งไป แขนหลังไม่แตะ
        format!("match g.recv() {{\nOk(p) {{\n{received}\n}}\nErr(_) {{}}\n}}\nb[0] = 1"),
        format!("match g.recv() {{\nErr(_) {{}}\nOk(p) {{\n{received}\n}}\n}}\nb[0] = 1"),
        format!("match g.recv() {{\nOk(p) {{\n{received}\n}}\nelse {{}}\n}}\nb[0] = 1"),
        format!("match g.recv() {{\nOk(p) {{\n{received}\n}}\nErr(_) {{}}\n}}\nvar y = b\ng.send(move y)"),
        format!("if n > 1 {{\n{fresh}\n}} else {{\nc[0] = 2\n}}\nb[0] = 1"),
        format!("if n > 1 {{\n{fresh}\n}} else if n > 0 {{\nc[0] = 2\n}}\nb[0] = 1"),
        format!("if n > 1 {{\nc[0] = 2\n}} else {{\n{fresh}\n}}\nb[0] = 1"),
        "if n > 1 {\nvar q []i64 = arena_alloc(2)\nb = q\nspawn fill(q)\n} else {\nc[0] = 2\n}\nb[0] = 1".to_string(),
        // task ใช้ก้อนเดิม ซึ่งเส้นทางที่ข้ามบล็อกไปยังถืออยู่
        "TASK\nif n > 9 {\nb = c\n}\nb[0] = 1".to_string(),
        "TASK\nfor var i = 0; i < n; i += 1 {\nb = c\n}\nb[0] = 1".to_string(),
        "TASK\nfor n > 9 {\nb = c\n}\nb[0] = 1".to_string(),
        "TASK\nmatch g.recv() {\nOk(_) {\nb = c\n}\nErr(_) {}\n}\nb[0] = 1".to_string(),
        "TASK\nfor {\nif n > 9 {\nbreak\n}\nb = c\nif n > 1 {\nbreak\n}\n}\nb[0] = 1".to_string(),
    ] {
        let (ok, log) = check(&dir, &body);
        if ok || log.matches("error[E0204]").count() != 1 || log.matches("error[").count() != 1 {
            wrong.push(format!("{body}\n=> {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn memory_no_path_can_reach_is_forgotten() {
    let dir = temp_dir("ok");
    let mut wrong = Vec::new();
    for body in [
        // ทุกแขนเปลี่ยนไปก้อนอื่น
        "TASK\nif n > 1 {\nb = c\n} else {\nb = arena_alloc(3)\n}\nb[0] = 1",
        // แขนที่ส่งไปแล้วออกจากฟังก์ชัน
        "if n > 1 {\nvar q []i64 = arena_alloc(2)\nb = q\ng.send(move q)\nreturn\n} else {\nc[0] = 2\n}\nb[0] = 1",
        // แต่ละรอบจองก้อนของตัวเอง
        "for var i = 0; i < 3; i += 1 {\nvar q []i64 = arena_alloc(1)\nif i > 1 {\nq[0] = 1\n} else {\nq[0] = 2\n}\nspawn fill(q)\n}",
        "for var i = 0; i < 3; i += 1 {\nmatch g.recv() {\nOk(p) {\nvar q = p\nq[0] = 1\ng.send(move q)\n}\nErr(_) {}\n}\n}",
    ] {
        let (ok, log) = check(&dir, body);
        if !ok {
            wrong.push(format!("{body}\n=> {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
