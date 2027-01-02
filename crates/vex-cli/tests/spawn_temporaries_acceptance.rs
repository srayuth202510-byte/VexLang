//! ค่าชั่วคราวที่ส่งเข้า `spawn` ต้องอยู่จน task เสร็จ แล้วถูกคืนหนึ่งครั้ง (`BUG-073`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("vex_spawn_temp_{}_{name}", std::process::id()));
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

/// แต่ละรอบของ `main` เรียก `once` ซึ่งมี `@scope { BODY }` และคืน `t`
const PROGRAM: &str = r#"package main
use std/collections
use std/io
type S struct {
    v Vec[u8]
    n usize
}
func big() Vec[u8] {
    var v Vec[u8] = collections.vec_new(1048576)
    v.push(7)
    return v
}
func bigs() S { return S { v: big(), n: 2 } }
func same(v Vec[u8]) usize { return v.len() }
func two(v Vec[u8], n usize) usize { return v.len() + n }
func own(move v Vec[u8], n usize) usize { return v.len() + n }
func lens(s S) usize { return s.v.len() + s.n }
func lenr(r Result[Vec[u8], str]) usize {
    match r {
        Ok(v) { return v.len() }
        Err(e) { return e.len }
    }
}
func first_later(v Vec[u8]) usize {
    var n i64 = 0
    for var i i64 = 0; i < 300000; i += 1 { n = (n * 31 + i) % 1000003 }
    match v.get(0) {
        Ok(x) { return usize(x) }
        Err(e) { return e.len + usize(n) }
    }
}
func remake(v Vec[u8]) Vec[u8] {
    var w Vec[u8] = big()
    w.push(u8(v.len()))
    return w
}
func post(c Channel[i64], v Vec[u8]) usize {
    c.send(move 1)
    return v.len()
}
func refuse(n usize) Result[usize, str] { return Err("no") }
func once() Result[usize, str] {
    var t usize = 0
    @scope {
        BODY
    }
    return Ok(t)
}
func main() i32 {
    var total usize = 0
    for var i i64 = 0; i < ROUNDS; i += 1 {
        match once() {
            Ok(n) { total += n }
            Err(e) { total += e.len }
        }
    }
    io.println(total)
    return 0
}
"#;

/// รันใต้เพดาน 1.5 GiB โดยแต่ละค่าจอง 1 MiB จึงล้มเมื่อรั่วรอบละหนึ่งค่า
///
/// `perturb` ให้ malloc เขียนทับหน่วยความจำที่คืนแล้ว เพื่อให้เห็นการอ่านหลังคืน
fn check(name: &str, cases: &[(&str, usize)], rounds: usize, perturb: &str) {
    let dir = TempDir::new(name);
    let mut failures = Vec::new();
    for (body, each) in cases {
        let source = PROGRAM
            .replace("BODY", body)
            .replace("ROUNDS", &rounds.to_string());
        must(std::fs::write(dir.0.join("main.vex"), source), "write");
        for mode in [&[][..], &["--release"]] {
            let args = [&["build", "main.vex", "-o", "app"], mode].concat();
            let built = dir.vex(&args);
            assert!(built.status.success(), "{body}: {}", text(&built.stderr));
            let out = must(
                Command::new("sh")
                    .args(["-c", "ulimit -v 1572864 && exec ./app"])
                    .env("MALLOC_PERTURB_", perturb)
                    .current_dir(&dir.0)
                    .output(),
                "run app",
            );
            let want = format!("{}\n", each * rounds);
            if text(&out.stdout) != want {
                let (got, err) = (text(&out.stdout), text(&out.stderr));
                failures.push(format!("{body} {mode:?}: want {want}got {got}{err}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn temporaries_are_freed_after_the_task() {
    let cases = [
        ("a := spawn same(big())\n t = a.join()", 1),
        ("spawn same(big())", 0),
        ("a := spawn lens(bigs())\n t = a.join()", 3),
        ("a := spawn lenr(Ok(big()))\n t = a.join()", 1),
        ("v := big()\n a := spawn lenr(Ok(v))\n t = a.join()", 1),
        ("a := spawn two(big(), bigs().n)\n t = a.join()", 3),
        ("a := spawn same(remake(big()))\n t = a.join()", 2),
        ("a := spawn remake(big())\n w := a.join()\n t = w.len()", 2),
        ("spawn remake(big())", 0),
        ("a := spawn post(chan_new(4), big())\n t = a.join()", 1),
        ("a := spawn own(move big(), 1)\n t = a.join()", 2),
    ];
    check("freed", &cases, 1600, "0");
}

/// `?` ออกก่อนสร้าง task ค่าที่คำนวณไว้แล้วจึงยังเป็นของผู้เรียก
#[test]
fn leaving_before_the_task_starts_frees_earlier_arguments() {
    let cases = [
        ("a := spawn two(big(), refuse(1)?)\n t = a.join()", 2),
        (
            "v := big()\n a := spawn own(move v, refuse(1)?)\n t = a.join()",
            2,
        ),
    ];
    check("early", &cases, 1600, "0");
}

/// เจ้าของของฟิลด์เป็นค่าชั่วคราว ซึ่งเคยถูกคืนตอนจบคำสั่งขณะที่ task ยังอ่านอยู่
#[test]
fn a_field_of_a_temporary_lives_until_the_task_ends() {
    let one = "a := spawn first_later(bigs().v)\n t = a.join()";
    let many =
        format!("for var i i64 = 0; i < 4; i += 1 {{ spawn first_later(bigs().v) }}\n {one}");
    check("field_read", &[(one, 7), (&many, 7)], 50, "165");
    check("field_freed", &[("spawn same(bigs().v)", 0)], 1600, "0");
}
