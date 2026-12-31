//! ตัวแม่แก้ต้นฉบับของค่าที่คัดลอกเข้า task แล้วได้ (`D-048`, `05-concurrency.md` §3.1)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_copy_{}_{name}", std::process::id()));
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

const PRELUDE: &str = r#"package main
use std/io
use std/collections
type P struct {
    x i64
    y i64
}
type Q struct {
    xs []i64
    n i64
}
type H struct {
    v Vec[i64]
    n i64
}
type E enum {
    A(i64)
    B
}
func num(v i64) i64 {
    var k = 0
    for k < 20000 {
        k += 1
    }
    return v
}
func flag(v bool) i64 {
    if v {
        return 1
    }
    return 0
}
func size(v str) i64 {
    return i64(v.len)
}
func pt(v P) i64 {
    return num(v.x) + v.y
}
func pick(v E) i64 {
    match v {
        A(n) {
            return n
        }
        B {
            return 0
        }
    }
}
func qq(v Q) i64 {
    return num(v.xs[0]) + v.n
}
func rd(v []i64) i64 {
    return num(v[0])
}
func fill(v []i64) i64 {
    v[0] = 9
    return 0
}
func inc(inout v i64) i64 {
    v += 1
    return v
}
func two(v i64, inout w i64) i64 {
    w += v
    return v
}
func mk() Vec[i64] {
    var v Vec[i64] = vec_new(4)
    v.push(1)
    return v
}
func ro(v Vec[i64]) i64 {
    return i64(v.len())
}
func rh(h H) i64 {
    return h.n
}
func work(ch Channel[i64]) i64 {
    match ch.recv() {
        Ok(v) {
            return v
        }
        Err(_) {
            return 0
        }
    }
}
"#;

fn case(name: &str, body: &str) -> String {
    format!(
        r#"func {name}() {{
    @arena(4KB) {{
        var a []i64 = arena_alloc(8)
        var c []i64 = arena_alloc(8)
        for var j usize = 0; j < 8; j += 1 {{
            a[j] = 1
            c[j] = 50
        }}
        var x = 1
        var b = true
        var s = "hi"
        var p = P {{ x: 1, y: 2 }}
        var e = E.A(3)
        var q = Q {{ xs: a, n: 1 }}
        {body}
    }}
}}
"#
    )
}

#[test]
fn tasks_keep_the_value_from_the_spawn() {
    let cases = [
        (
            "var ch Channel[i64] = chan_new(1)\n@scope {\nvar sum = 0\nfor var i = 0; i < 6; i += 1 {\nt := spawn num(i)\nu := spawn num(i * 2 + 1)\nif i > 9 {\nsum += t.join() + u.join()\n}\n}\nio.println(sum)\n}",
            "0",
        ),
        (
            "@scope {\nt := spawn num(x)\nx = 5\nu := spawn num(x + 1)\nx = 7\nio.println(t.join(), \" \", u.join(), \" \", x)\n}",
            "1 6 7",
        ),
        (
            "@scope {\nt := spawn flag(b)\nb = false\nu := spawn size(s)\ns = \"longer\"\nio.println(t.join(), u.join(), s)\n}",
            "12longer",
        ),
        (
            "@scope {\nt := spawn pt(p)\np.x = 5\nu := spawn num(p.y)\np = P { x: 8, y: 8 }\nw := spawn pick(e)\ne = E.B\nio.println(t.join(), u.join(), w.join())\n}",
            "323",
        ),
        (
            "@scope {\nt := spawn num(a[0])\na[0] = 5\nu := spawn num(i64(a.len))\na = c\nio.println(t.join(), u.join(), \" \", a[0])\n}",
            "18 50",
        ),
        (
            "@scope {\nt := spawn num(x)\nu := spawn inc(inout x)\nio.println(t.join(), u.join())\n}\nio.println(x)",
            "12\n2",
        ),
        (
            "@scope {\nfor var i usize = 0; i < 8; i += 1 {\nspawn num(a[i])\nspawn inc(inout a[i])\n}\n}\nio.println(a[0] + a[7])",
            "4",
        ),
        (
            "@scope {\nt := spawn rd(a)\na = c\nu := spawn qq(q)\nq.n = 5\nq.xs = c\nio.println(t.join(), u.join(), a[0], q.n)\n}",
            "12505",
        ),
        // ลูปคัดลอกค่าใหม่ทุกรอบ
        (
            "for var i = 0; i < 3; i += 1 {\n@scope {\nt := spawn num(x)\nx += 2\nio.print(t.join(), \" \")\n}\n}\nio.println(\"\")",
            "1 3 5",
        ),
    ];
    let dir = TempDir::new("ok");
    let mut source = PRELUDE.to_string();
    let mut main = String::new();
    let mut want = Vec::new();
    for (i, (body, out)) in cases.iter().enumerate() {
        source += &case(&format!("case{i}"), body);
        main += &format!("    case{i}()\n");
        want.extend(out.lines());
    }
    source += &format!("func main() {{\n{main}}}\n");
    must(std::fs::write(dir.0.join("a.vex"), source), "write");
    let build = dir.vex(&["build", "--release", "a.vex", "-o", "app"]);
    assert!(
        build.status.success(),
        "{}{}",
        text(&build.stdout),
        text(&build.stderr)
    );
    let release = must(Command::new(dir.0.join("app")).output(), "run app");
    for run in [dir.vex(&["run", "a.vex"]), release] {
        let out = text(&run.stdout);
        let got: Vec<&str> = out.lines().map(str::trim_end).collect();
        assert_eq!(got, want, "{}", text(&run.stderr));
    }
}

#[test]
fn shared_memory_is_still_protected() {
    let dir = TempDir::new("bad");
    let mut wrong = Vec::new();
    for body in [
        "@scope {\nspawn inc(inout x)\nspawn num(x)\n}",
        "@scope {\nspawn inc(inout x)\nspawn num(x + 1)\n}",
        "@scope {\nspawn inc(inout x)\nio.println(x)\n}",
        "@scope {\nspawn inc(inout x)\nx = 5\n}",
        // รอบถัดไปอ่าน `a[0]` ขณะ task ของรอบแรกอาจกำลังแก้
        "@scope {\nfor var i usize = 0; i < 8; i += 1 {\nspawn num(a[0])\nspawn inc(inout a[i])\n}\n}",
        "@scope {\nfor var i usize = 0; i < 8; i += 1 {\nspawn num(a[0] + 1)\nspawn inc(inout a[i])\n}\n}",
        "@scope {\nfor var i usize = 0; i < 8; i += 1 {\nspawn num(a[0])\nspawn fill(a)\n}\n}",
        "@scope {\nspawn fill(a)\nspawn num(a[0])\n}",
        "@scope {\nspawn rd(a)\na[0] = 5\n}",
        "@scope {\nspawn qq(q)\nq.xs[0] = 5\n}",
        "@scope {\nspawn rd(a)\nspawn inc(inout a[0])\n}",
        // `a` ชี้ที่อื่นแล้ว แต่ก้อนเดิมยังมีชื่ออื่น
        "var d = a\n@scope {\nspawn rd(a)\na = c\nd[0] = 1\n}",
        "@scope {\nspawn rd(a)\na = c\nq.xs[0] = 1\n}",
        "@scope {\nspawn rd(a)\nspawn fill(c)\na = c\nio.println(a[0])\n}",
        // task ถือ container และ `Channel` ตัวจริง
        "var v = mk()\n@scope {\nspawn ro(v)\nv = mk()\n}",
        "var h = H { v: mk(), n: 1 }\n@scope {\nspawn rh(h)\nh = H { v: mk(), n: 2 }\n}",
        "var h = H { v: mk(), n: 1 }\n@scope {\nspawn rh(h)\nh.n = 2\n}",
        "var ch Channel[i64] = chan_new(1)\n@scope {\nspawn work(ch)\nch = chan_new(1)\n}",
        "@scope {\nspawn two(x, inout x)\n}",
    ] {
        let source = format!(
            "{PRELUDE}{}func main() {{\n    run()\n}}\n",
            case("run", body)
        );
        must(std::fs::write(dir.0.join("a.vex"), source), "write");
        let out = dir.vex(&["check", "a.vex"]);
        let log = text(&out.stdout) + &text(&out.stderr);
        if out.status.success()
            || log.matches("error[").count() != log.matches("error[E0204]").count()
        {
            wrong.push(format!("{body}\n=> {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
