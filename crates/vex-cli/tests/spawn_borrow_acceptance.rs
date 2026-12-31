//! ตัวแม่ห้ามแก้ ย้าย หรือคืนค่าที่ `spawn` ยังยืมอยู่ (`BUG-036`, `05-concurrency.md` §3)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_spawn_{}_{name}", std::process::id()));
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

/// `body` อยู่ใน `@scope` ที่มี `v`, `m`, `s`, `h`, `a` และ `x` จากข้างนอก
fn program(body: &str) -> String {
    let body = body.replace("LOOP {", "for var i = 0; i < 3; i += 1 {");
    format!(
        r#"package main
use std/collections
type H struct {{
    v Vec[i64]
    w Vec[i64]
}}
type P struct {{
    x i64
    s str
}}
func ro(v Vec[i64]) i64 {{
    return i64(v.len())
}}
func rh(h H) i64 {{
    return i64(h.v.len())
}}
func rm(m Map[i64, i64]) i64 {{
    return i64(m.len())
}}
func rs(s SlotMap[i64]) i64 {{
    return i64(s.Len())
}}
func ra(a []i64) i64 {{
    return a[0]
}}
func rp(p P) i64 {{
    return p.x
}}
func num(x i64) i64 {{
    return x
}}
func rw(inout v Vec[i64]) i64 {{
    v.push(9)
    return 1
}}
func eat(move v Vec[i64]) i64 {{
    return i64(v.len())
}}
func mk() Vec[i64] {{
    var v Vec[i64] = collections.vec_new(1)
    v.push(5)
    return v
}}
func main() {{
    var v = mk()
    var m Map[i64, i64] = collections.map_new(2)
    var s SlotMap[i64] = slotmap_new(2)
    var hd = s.Insert(1)
    var h = H {{ v: mk(), w: mk() }}
    var p = P {{ x: 1, s: "a" }}
    var x i64 = 1
    @arena(256) {{
        var a []i64 = arena_alloc(4)
        @scope {{
            {body}
        }}
    }}
}}
"#
    )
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
fn container_methods_count_as_writes() {
    assert_rejected(
        "methods",
        "E0204",
        &[
            "spawn ro(v)\nv.push(1)",
            "spawn rm(m)\nm.insert(1, 1)",
            "spawn rs(s)\nhd = s.Insert(1)",
            "spawn rs(s)\ns.Remove(hd)",
            "spawn rh(h)\nh.v.push(1)",
            "spawn ro(h.v)\nh.v.push(1)",
            "spawn rw(inout v)\nv.push(1)",
            "spawn ro(v)\nif x > 0 {\nv.push(1)\n}",
            "spawn ro(v)\n@scope {\nv.push(1)\n}",
            "spawn ro(v)\ndefer { v.push(1) }",
        ],
    );
}

#[test]
fn moving_a_borrowed_container_is_rejected() {
    assert_rejected(
        "moves",
        "E0204",
        &[
            "spawn ro(v)\nw := v",
            "spawn ro(v)\nvar w = v",
            "spawn rh(h)\nvar w = h.v",
            "spawn ro(v)\nh = H { v: v, w: mk() }",
            "spawn ro(v)\nv = mk()",
        ],
    );
}

/// อาร์กิวเมนต์ของ `spawn` คำนวณในตัวแม่ ขณะที่ task ก่อนหน้ายังทำงาน
#[test]
fn writes_inside_spawn_arguments_are_checked() {
    assert_rejected("args", "E0204", &["spawn ro(v)\nspawn num(rw(inout v))"]);
}

/// รอบถัดไปของลูปแก้สิ่งที่ task จากรอบก่อนยังอ่านอยู่
#[test]
fn a_write_before_spawn_in_a_loop_is_rejected() {
    assert_rejected(
        "loops",
        "E0204",
        &[
            "LOOP {\nv.push(1)\nspawn ro(v)\n}",
            "LOOP {\nrw(inout v)\nspawn ro(v)\n}",
            "LOOP {\nv = mk()\nspawn ro(v)\n}",
            "LOOP {\na[0] = 3\nspawn ra(a)\n}",
            "LOOP {\nh.v.push(1)\nspawn ro(h.v)\n}",
            "LOOP {\nif x > 0 {\nv.push(1)\n}\nspawn ro(v)\n}",
            "LOOP {\n@scope {\nspawn rw(inout v)\n}\nspawn ro(v)\n}",
        ],
    );
}

/// `defer` ของบล็อกข้างในทำงานตอนจบบล็อก ก่อน `@scope` รอ task
#[test]
fn an_inner_defer_runs_before_the_join() {
    assert_rejected(
        "defers",
        "E0204",
        &[
            "if x > 0 {\ndefer { v.push(1) }\nspawn ro(v)\n}",
            "if x > 0 {\ndefer { rw(inout v) }\nspawn ro(v)\n}",
            "if x > 0 {\ndefer { ro(v) }\nspawn rw(inout v)\n}",
        ],
    );
}

/// ของที่ประกาศในบล็อกข้างในถูกคืนก่อน `@scope` รอ task
#[test]
fn borrowing_what_dies_before_the_join_is_rejected() {
    assert_rejected(
        "outlives",
        "E0209",
        &[
            "if x > 0 {\nvar u = mk()\nspawn ro(u)\n}",
            "LOOP {\nvar u = mk()\nspawn ro(u)\n}",
            "if x > 0 {\nvar u = mk()\nspawn rw(inout u)\n}",
            "if x > 0 {\nvar u = H { v: mk(), w: mk() }\nspawn ro(u.v)\n}",
            "@arena(64) {\nvar b []i64 = arena_alloc(1)\nspawn ra(b)\n}",
            "@arena(64) {\nvar b []i64 = arena_alloc(2)\nspawn ra(b[0:1])\n}",
        ],
    );
}

#[test]
fn unrelated_and_finished_uses_stay_allowed() {
    let dir = TempDir::new("ok");
    let mut wrong = Vec::new();
    for body in [
        "spawn ro(h.v)\nh.w.push(1)",
        "spawn ro(v)\nx = i64(v.len())\n_ = v.get(0)",
        "v.push(1)\nspawn ro(v)",
        "LOOP {\nv.push(1)\n}\nspawn ro(v)",
        "LOOP {\nspawn ro(v)\n}",
        "LOOP {\nv.push(1)\n@scope {\nspawn ro(v)\n}\n}",
        "@scope {\nspawn ro(v)\n}\nv.push(1)",
        // ค่าที่ถูกคัดลอกเข้า task แล้ว
        "LOOP {\nx = 2\nspawn num(x)\n}",
        "LOOP {\na = a[0:1]\nspawn ra(a)\n}",
        "LOOP {\np.x = 2\nspawn rp(p)\n}",
        "LOOP {\nv.push(1)\nspawn num(i64(v.len()))\n}",
        // `defer` ของ `@scope` เองทำงานหลังรอ task
        "defer { v.push(1) }\nspawn ro(v)",
        "if x > 0 {\ndefer { v.push(1) }\n}\nspawn ro(v)",
        // task เป็นเจ้าของเอง
        "LOOP {\nvar u = mk()\nu.push(1)\nspawn eat(move u)\n}",
        "spawn ro(mk())",
        "var u = mk()\nspawn ro(u)",
        // ชื่อซ้ำแต่คนละตัวแปร
        "spawn ro(v)\nif x > 0 {\nvar v = mk()\nv.push(1)\n}",
        "if x > 0 {\nvar y i64 = 1\nspawn num(y)\n}\nif x > 0 {\nvar y i64 = 1\ny = 2\n}",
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
