//! ค่าที่กำลังจะโอนต้องมีเจ้าของจนกว่าจะโอนจริง แม้คำสั่งออกกลางทางด้วย `?` (`BUG-074`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_move_temp_{}_{name}", std::process::id()));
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

/// แต่ละรอบของ `main` เรียก `once` ซึ่งคืน `t` หลัง BODY
const PROGRAM: &str = r#"package main
use std/collections
use std/io
type S struct {
    v Vec[u8]
    n usize
}
type D struct {
    s S
    w Vec[u8]
    n usize
}
type E enum {
    None
    M(Vec[u8], usize)
}
func big() Vec[u8] {
    var v Vec[u8] = collections.vec_new(1048576)
    v.push(7)
    return v
}
func wrap(move v Vec[u8]) Vec[u8] { return v }
func copy(v Vec[u8]) Vec[u8] {
    var w = big()
    w.push(u8(v.len()))
    return w
}
func len(v Vec[u8]) Result[usize, str] { return Ok(v.len()) }
func own(move v Vec[u8], n usize) usize { return v.len() + n }
func own2(move v Vec[u8], move w Vec[u8], n usize) usize { return v.len() + w.len() + n }
func owns(move s S, n usize) usize { return s.v.len() + s.n + n }
func ownd(move d D) usize { return d.s.v.len() + d.w.len() + d.n }
func ownr(move r Result[Vec[u8], str], n usize) usize {
    match r {
        Ok(v) { return v.len() + n }
        Err(e) { return e.len }
    }
}
func lenr(r Result[Vec[u8], str], n usize) usize {
    match r {
        Ok(v) { return v.len() + n }
        Err(e) { return e.len }
    }
}
func lene(e E) usize {
    match e {
        M(v, n) { return v.len() + n }
        None { return 0 }
    }
}
func give(n usize) Result[usize, str] { return Ok(n) }
func refuse(n usize) Result[usize, str] { return Err("no") }
func once() Result[usize, str] {
    var t usize = 0
    BODY
    return Ok(t)
}
func main() i32 {
    var total usize = 0
    for var i i64 = 0; i < 1600; i += 1 {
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
fn check(name: &str, cases: &[(String, usize)]) {
    let dir = TempDir::new(name);
    let mut failures = Vec::new();
    for (body, each) in cases {
        must(
            std::fs::write(dir.0.join("main.vex"), PROGRAM.replace("BODY", body)),
            "write",
        );
        for mode in [&[][..], &["--release"]] {
            let args = [&["build", "main.vex", "-o", "app"], mode].concat();
            let built = dir.vex(&args);
            assert!(built.status.success(), "{body}: {}", text(&built.stderr));
            let out = must(
                Command::new("sh")
                    .args(["-c", "ulimit -v 1572864 && exec ./app"])
                    .env("MALLOC_PERTURB_", "165")
                    .current_dir(&dir.0)
                    .output(),
                "run app",
            );
            let want = format!("{}\n", each * 1600);
            if text(&out.stdout) != want {
                let (got, err) = (text(&out.stdout), text(&out.stderr));
                failures.push(format!("{body} {mode:?}: want {want}got {got}{err}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `(คำสั่งที่มี `NEXT(5)?`, ผลเมื่อไม่ออกกลางทาง)`
const MOVES: &[(&str, usize)] = &[
    ("t = own(move big(), NEXT(5)?)", 6),
    ("t = own2(move big(), move big(), NEXT(5)?)", 7),
    ("t = own(move wrap(move copy(big())), NEXT(5)?)", 7),
    ("t = own(move unsafe { big() }, NEXT(5)?)", 6),
    ("t = ownr(move Ok(big()), NEXT(5)?)", 6),
    ("t = owns(move S { v: big(), n: 1 }, NEXT(5)?)", 7),
    ("t = owns(move S { v: copy(big()), n: NEXT(5)? }, 1)", 8),
    (
        "t = ownd(move D { s: S { v: big(), n: 1 }, w: big(), n: NEXT(5)? })",
        7,
    ),
    ("t = lenr(Ok(big()), NEXT(5)?)", 6),
    ("t = lene(E.M(big(), NEXT(5)?))", 6),
    ("s := S { v: big(), n: NEXT(5)? }\n t = s.v.len() + s.n", 6),
    ("v := big()\n t = ownr(move Ok(v), NEXT(5)?)", 6),
    ("v := big()\n t = own2(move v, move big(), NEXT(5)?)", 7),
    (
        "v := big()\n t = ownd(move D { s: S { v: v, n: 1 }, w: big(), n: NEXT(5)? })",
        7,
    ),
    // ออกด้วยทางอื่น
    (
        "for var i i64 = 0; i < 2; i += 1 {\n t = own(move big(), unsafe { if NEXT(5).is_err { break }; usize(5) })\n }",
        6,
    ),
];

#[test]
fn leaving_early_frees_values_waiting_to_move() {
    let cases: Vec<_> = MOVES
        .iter()
        .map(|(body, _)| {
            let each = if body.contains('?') { 2 } else { 0 };
            (body.replace("NEXT", "refuse"), each)
        })
        .collect();
    check("early", &cases);
}

#[test]
fn values_that_did_move_are_freed_once() {
    let cases: Vec<_> = MOVES
        .iter()
        .map(|(body, each)| (body.replace("NEXT", "give"), *each))
        .collect();
    check("moved", &cases);
}

/// ตัวแปรที่ถูกห่อแล้วส่ง เช่น `Ok(v)` ยังใช้ได้จนคำนวณครบทุกอาร์กิวเมนต์
#[test]
fn a_wrapped_variable_is_readable_by_later_arguments() {
    let cases = [
        ("v := big()\n t = lenr(Ok(v), len(v)?)", 2),
        ("v := big()\n t = ownr(move Ok(v), len(v)?)", 2),
        ("v := big()\n t = owns(move S { v: v, n: 1 }, len(v)?)", 3),
        ("v := big()\n t = lene(E.M(v, len(v)?))", 2),
        (
            "v := big()\n @scope {\n a := spawn lenr(Ok(v), len(v)?)\n t = a.join()\n }",
            2,
        ),
    ];
    check(
        "wrapped",
        &cases.map(|(body, each)| (body.to_string(), each)),
    );
}
