//! `v.pop()` เอาตัวท้ายของ `Vec` ออก (`D-044`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_pop_{}_{name}", std::process::id()));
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

/// `body` อยู่ในฟังก์ชันที่คืน `Result` โดยมี `v = [1, 2]`
fn program(body: &str) -> String {
    format!(
        r#"package main
use std/collections
use std/io
type P struct {{
    x i64
    s str
    ok bool
}}
func rw(inout v Vec[i64], n i64) {{
    v.push(n)
}}
func ro(v Vec[i64]) i64 {{
    return i64(v.len())
}}
func sub(a i64, b i64) i64 {{
    return a - b
}}
func last(inout v Vec[i64]) Result[i64, str] {{
    return v.pop()
}}
func body() Result[i64, str] {{
    var v Vec[i64] = collections.vec_new(1)
    v.push(1)
    v.push(2)
    {body}
    return Ok(0)
}}
func main() {{
    match body() {{
        Ok(_) {{ }}
        Err(e) {{ io.println("err ", e) }}
    }}
}}
"#
    )
}

#[test]
fn pop_takes_the_last_element() {
    let dir = TempDir::new("ok");
    for (body, want) in [
        ("io.println(v.pop()?, \" \", v.len())", "2 1\n"),
        ("io.println(v.pop()? - v.pop()?)", "1\n"),
        ("io.println(sub(v.pop()?, v.pop()?))", "1\n"),
        ("io.println(last(inout v)?, \" \", v.len())", "2 1\n"),
        ("v.pop()\nv.pop()\nio.println(v.len())", "0\n"),
        // ว่างแล้วไม่เปลี่ยน และใช้ต่อได้
        (
            "v.pop()\nv.pop()\nmatch v.pop() {\nOk(_) { io.println(\"bad\") }\nErr(e) { io.println(e, \" \", v.len()) }\n}\nv.push(7)\nio.println(v.pop()?)",
            "vec is empty 0\n7\n",
        ),
        (
            "v.pop()\nv.pop()\nx := v.pop()?\nio.println(x)",
            "err vec is empty\n",
        ),
        (
            "v.push(v.pop()? + v.pop()?)\nio.println(v.len(), \" \", v.get(0)?)",
            "1 3\n",
        ),
        (
            "match v.pop() {\nOk(x) { v.push(x * 10) }\nErr(_) { }\n}\nio.println(v.get(1)?)",
            "20\n",
        ),
        // ค่าที่ได้เป็นสำเนา จึงไม่เปลี่ยนตามการเขียนทับที่เดิม
        (
            "r := v.pop()\nv.push(9)\nio.println(r?, \" \", v.get(1)?)",
            "2 9\n",
        ),
        (
            "var ps Vec[P] = collections.vec_new(1)\nps.push(P { x: 1, s: \"one\", ok: false })\nps.push(P { x: 2, s: \"สอง\", ok: true })\np := ps.pop()?\nps.push(P { x: 3, s: \"three\", ok: false })\nio.println(p.x, p.s, p.ok, ps.len())",
            "2สองtrue2\n",
        ),
        (
            "var ss Vec[str] = collections.vec_new(1)\nss.push(\"a\")\nss.push(\"bc\")\nio.println(ss.pop()?, ss.pop()?)",
            "bca\n",
        ),
        (
            "var bs Vec[u8] = collections.vec_new(1)\nbs.push(200)\nbs.push(255)\nio.println(bs.pop()?, \" \", bs.pop()?)",
            "255 200\n",
        ),
        // ใส่และเอาออกสลับกันจนต้องขยายหลายรอบ
        (
            "var sum i64 = 0\nfor var i i64 = 0; i < 3000; i += 1 {\nv.push(i)\nv.push(i)\nsum += v.pop()?\n}\nfor v.len() > 0 {\nsum -= v.pop()?\n}\nio.println(sum, \" \", v.len())",
            "-3 0\n",
        ),
        // task ได้สำเนาไปแล้ว ตัวแม่จึง `pop` ต่อได้
        (
            "@scope {\na := spawn sub(v.pop()?, 0)\nb := spawn sub(v.pop()?, 0)\nio.println(a.join() - b.join())\n}",
            "1\n",
        ),
    ] {
        must(std::fs::write(dir.0.join("a.vex"), program(body)), "write");
        let run = dir.vex(&["run", "a.vex"]);
        assert_eq!(text(&run.stdout), want, "{body}: {}", text(&run.stderr));
        for release in [false, true] {
            let mut args = vec!["build", "a.vex", "-o", "a.bin"];
            if release {
                args.push("--release");
            }
            let built = dir.vex(&args);
            assert!(built.status.success(), "{body}: {}", text(&built.stderr));
            let out = must(Command::new(dir.0.join("a.bin")).output(), "run binary");
            assert_eq!(text(&out.stdout), want, "release={release} {body}");
        }
    }
}

#[test]
fn invalid_pops_are_rejected() {
    let dir = TempDir::new("reject");
    for (body, code) in [
        ("w := v\nw.pop()", "E0205"),
        ("v.pop(1)", "E0202"),
        ("x := v\nv.pop()", "E0208"),
        ("rw(inout v, v.pop()?)", "E0204"),
        ("rw(inout v, 1 + v.pop()?)", "E0204"),
        ("@scope {\nspawn ro(v)\nv.pop()\n}", "E0204"),
        ("@scope {\nspawn ro(v)\nspawn sub(v.pop()?, 1)\n}", "E0204"),
        (
            "@scope {\nfor var i = 0; i < 3; i += 1 {\nv.pop()\nspawn ro(v)\n}\n}",
            "E0204",
        ),
        (
            "var m Map[i64, i64] = collections.map_new(1)\nm.pop()",
            "E0201",
        ),
    ] {
        must(std::fs::write(dir.0.join("a.vex"), program(body)), "write");
        let out = dir.vex(&["check", "a.vex"]);
        let log = text(&out.stdout) + &text(&out.stderr);
        assert!(!out.status.success(), "accepted: {body}");
        assert_eq!(log.matches("error[").count(), 1, "{body}: {log}");
        assert!(log.contains(&format!("error[{code}]")), "{body}: {log}");
    }
}

#[test]
fn borrowed_parameters_and_arena_values_keep_their_rules() {
    let dir = TempDir::new("source");
    for (src, code) in [
        (
            "func f(v Vec[i64]) {\n    v.pop()\n}\nfunc main() {\n}\n",
            "E0205",
        ),
        (
            "func f() Result[[]i64, str] {\n    @arena(64) {\n        var a []i64 = arena_alloc(1)\n        var v Vec[[]i64] = collections.vec_new(1)\n        v.push(a)\n        return v.pop()\n    }\n}\nfunc main() {\n}\n",
            "E0209",
        ),
        (
            "func f(inout out []i64) Result[i64, str] {\n    @arena(64) {\n        var a []i64 = arena_alloc(1)\n        var v Vec[[]i64] = collections.vec_new(1)\n        v.push(a)\n        out = v.pop()?\n    }\n    return Ok(0)\n}\nfunc main() {\n}\n",
            "E0209",
        ),
    ] {
        let src = format!("package main\nuse std/collections\n{src}");
        must(std::fs::write(dir.0.join("a.vex"), &src), "write");
        let out = dir.vex(&["check", "a.vex"]);
        let log = text(&out.stdout) + &text(&out.stderr);
        assert!(!out.status.success(), "accepted: {src}");
        assert!(log.contains(&format!("error[{code}]")), "{src}: {log}");
    }
    // ข้อความ `Err` เป็นค่าคงที่ จึงส่งต่อออกนอก `@arena` ได้
    let ok = "package main\nuse std/collections\nfunc f() Result[i64, str] {\n    @arena(64) {\n        var v Vec[str] = collections.vec_new(1)\n        s := v.pop()?\n        return Ok(i64(s.len))\n    }\n}\nfunc main() {\n}\n";
    must(std::fs::write(dir.0.join("a.vex"), ok), "write");
    let out = dir.vex(&["check", "a.vex"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
}
