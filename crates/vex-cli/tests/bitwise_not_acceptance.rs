//! `~x` กลับบิตของจำนวนเต็ม (`D-042`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_bitnot_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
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

fn vex(dir: &TempDir, args: &[&str]) -> Output {
    must(
        Command::new(env!("CARGO_BIN_EXE_vex"))
            .args(args)
            .current_dir(&dir.0)
            .output(),
        "run vex",
    )
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// ผลของ `src` ต้องเหมือนกันทั้ง `vex run`, `vex build` และ `vex build --release`
fn prints(name: &str, src: &str, want: &str) {
    let dir = TempDir::new(name);
    must(std::fs::write(dir.0.join("a.vex"), src), "write source");
    let run = vex(&dir, &["run", "a.vex"]);
    assert_eq!(text(&run.stdout), want, "vex run: {}", text(&run.stderr));
    for (bin, extra) in [("dev", None), ("rel", Some("--release"))] {
        let mut args = vec!["build", "a.vex", "-o", bin];
        args.extend(extra);
        let built = vex(&dir, &args);
        assert!(built.status.success(), "{bin}: {}", text(&built.stderr));
        let out = must(Command::new(dir.0.join(bin)).output(), "run binary");
        assert_eq!(text(&out.stdout), want, "{bin}: {}", text(&out.stderr));
        assert!(out.status.success(), "{bin}");
    }
}

/// `line` ใน `main` ต้องคอมไพล์ไม่ผ่านด้วย `code` และข้อความที่มี `hint`
fn rejects(line: &str, code: &str, hint: &str) {
    let dir = TempDir::new("reject");
    let src = format!("package main\nfunc main() {{\n    var a u8 = 5\n    {line}\n}}\n");
    must(std::fs::write(dir.0.join("a.vex"), src), "write source");
    let out = vex(&dir, &["check", "a.vex"]);
    let log = text(&out.stdout) + &text(&out.stderr);
    assert!(!out.status.success(), "accepted `{line}`");
    assert!(log.contains(code) && log.contains(hint), "`{line}`: {log}");
}

#[test]
fn flips_every_bit_at_every_width() {
    prints(
        "widths",
        r#"package main
use std/io
func main() {
    var a i8 = 5
    var b i16 = 5
    var c i32 = 5
    var d i64 = 5
    var e isize = 5
    io.println(~a, " ", ~b, " ", ~c, " ", ~d, " ", ~e)
    var f u8 = 5
    var g u16 = 5
    var h u32 = 5
    var i u64 = 5
    var j usize = 5
    io.println(~f, " ", ~g, " ", ~h, " ", ~i, " ", ~j)
    var low i8 = -128
    var top i64 = -9223372036854775807 - 1
    io.println(~low, " ", ~top, " ", ~~f)
    // บิตที่เกินความกว้างต้องไม่หลุดเข้ามาเมื่อขยายชนิดหรือเลื่อนบิต
    io.println(u64(~f), " ", ~f >> 4, " ", ~f == 250)
}
"#,
        "-6 -6 -6 -6 -6\n250 65530 4294967290 18446744073709551610 18446744073709551610\n127 9223372036854775807 5\n250 15 true\n",
    );
}

#[test]
fn literals_take_their_type_from_context() {
    prints(
        "literals",
        r#"package main
use std/io
func show(x u16) {
    io.println(x)
}
func same[T](a T, b T) T {
    return b
}
func main() {
    var a u8 = 0xff
    var all u8 = ~0
    var wide u64 = ~0
    io.println(all, " ", wide, " ", ~0, " ", u32(~0))
    io.println(a & ~0x0f, " ", ~0x0f & a, " ", ~~0x0f & a)
    io.println(~0 == a, " ", a == ~0, " ", same(a, ~1))
    show(~1)
    a &= ~1
    io.println(a)
    var m u64 = 8191
    io.println(m & ~4KB)
}
"#,
        "255 18446744073709551615 -1 4294967295\n240 240 15\ntrue true 254\n65534\n254\n4095\n",
    );
}

#[test]
fn binds_like_the_other_unary_operators() {
    prints(
        "precedence",
        r#"package main
use std/io
type P struct {
    x u8
}
func f(x u8) u8 {
    return x +% 1
}
func main() {
    p := P { x: 1 }
    var s u8 = 6
    // แต่ละคู่ต้องเท่ากัน และต่างจากการจัดกลุ่มอีกแบบ
    io.println(~s & 3, " ", (~s) & 3, " ", ~(s & 3))
    io.println(~s | 1, " ", ~p.x, " ", ~f(s))
    var n i64 = 5
    io.println(-~n, " ", ~-n)
    if !(~s == 0) && ~s != 6 { io.println("ok") }
}
"#,
        "1 1 253\n249 254 248\n6 4\nok\n",
    );
}

#[test]
fn rejects_everything_but_integers() {
    rejects("x := ~true", "E0202", "use `!`");
    rejects("x := ~1.5", "E0202", "requires integer");
    rejects("x := ~\"a\"", "E0202", "requires integer");
    rejects("var m u8 = ~0x1ff", "E0202", "does not fit in `u8`");
    rejects("var m u16 = ~a", "E0202", "expected `u16`");
    rejects("x := a ~ a", "E015", "");
    rejects("a ~= a", "E015", "");
    rejects("~a = 1", "E0", "");
}

#[test]
fn fmt_keeps_it_next_to_its_operand() {
    let dir = TempDir::new("fmt");
    let src = "package main\nfunc main() {\n    var a i64 = 5\n    b := a&~ a|~~a\n    c := ~ -b\n    a = ~(b + c)\n}\n";
    must(std::fs::write(dir.0.join("a.vex"), src), "write source");
    let out = vex(&dir, &["fmt", "-w", "a.vex"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let got = must(std::fs::read_to_string(dir.0.join("a.vex")), "read");
    assert!(
        got.contains("b := a & ~a | ~~a\n    c := ~-b\n    a = ~(b + c)\n"),
        "{got}"
    );
    assert!(
        vex(&dir, &["fmt", "--check", "a.vex"]).status.success(),
        "not stable"
    );
}
