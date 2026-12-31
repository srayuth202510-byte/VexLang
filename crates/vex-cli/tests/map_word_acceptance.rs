//! `Map` ทุกชนิด key และค่าให้ผลเหมือนกันทั้ง `run`, `build` และ `build --release`

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_mapkv_{}_{name}", std::process::id()));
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

/// ใส่ 40 key ให้ตารางขยายหลายรอบ เขียนทับ key 5 แล้วอ่านทั้งที่มีและไม่มี
fn program(key: &str, val: &str, make: &str, show: &str) -> String {
    format!(
        r#"package main
use std/collections
use std/io
type One struct {{
    a i64
}}
type Two struct {{
    a i32
    b i32
}}
type Color enum {{
    Red
    Num(i32)
}}
func code(c Color) i32 {{
    match c {{
        Red {{ return -1 }}
        Num(n) {{ return n }}
    }}
}}
func main() {{
    var x i64 = 11
    var m Map[{key}, {val}] = collections.map_new(2)
    for var i i64 = 0; i < 40; i += 1 {{
        m.insert({key}(i), {make})
    }}
    for var i i64 = 5; i < 6; i += 1 {{
        var j = i
        i = 100
        m.insert({key}(j), {make})
        i = j
    }}
    for var k i64 = 4; k < 6; k += 1 {{
        match m.get({key}(k)) {{
            Ok(v) {{ io.println({show}) }}
            Err(_) {{ io.println("none") }}
        }}
    }}
    match m.get({key}(77)) {{
        Ok(_) {{ io.println("found") }}
        Err(e) {{ io.println(e) }}
    }}
    io.println(m.len())
}}
"#
    )
}

#[test]
fn every_key_and_value_type_agrees_in_all_builds() {
    let dir = TempDir::new("types");
    let int = |ty: &str| (ty.to_string(), format!("{ty}(i)"), "v", "4\n100\n");
    let mut cases: Vec<(&str, String, String, &str, &str)> = Vec::new();
    for key in ["i64", "u64", "usize", "isize", "i32", "u8"] {
        cases.push((key, "i64".into(), "i - 50".into(), "v", "-46\n50\n"));
    }
    for val in ["u64", "usize", "isize", "i32", "u8"] {
        let (ty, make, show, want) = int(val);
        cases.push(("i64", ty, make, show, want));
    }
    cases.push((
        "i64",
        "f64".into(),
        "f64(i) + 0.5".into(),
        "v",
        "4.5\n100.5\n",
    ));
    cases.push((
        "i64",
        "f32".into(),
        "f32(i) + 0.5".into(),
        "v",
        "4.5\n100.5\n",
    ));
    cases.push(("i64", "bool".into(), "i > 50".into(), "v", "false\ntrue\n"));
    cases.push(("i64", "str".into(), "\"s\"".into(), "v", "s\ns\n"));
    // ขนาด 8 ไบต์เหมือนตัวเลข แต่ backend เก็บเป็นที่อยู่
    cases.push((
        "i64",
        "One".into(),
        "One { a: i }".into(),
        "v.a",
        "4\n100\n",
    ));
    cases.push((
        "i64",
        "Two".into(),
        "Two { a: i32(i), b: 7 }".into(),
        "v.a + v.b",
        "11\n107\n",
    ));
    cases.push((
        "i64",
        "Color".into(),
        "Color.Num(i32(i))".into(),
        "code(v)",
        "4\n100\n",
    ));
    cases.push((
        "i64",
        "*mut i64".into(),
        "PTR".into(),
        "unsafe { *v }",
        "11\n11\n",
    ));

    let mut wrong = Vec::new();
    for (n, (key, val, make, show, want)) in cases.iter().enumerate() {
        let make = make.replace("PTR", "&x");
        let src = format!("c{n}.vex");
        must(
            std::fs::write(dir.0.join(&src), program(key, val, &make, show)),
            "write",
        );
        let want = format!("{want}key not found\n40\n");
        let mut got = vec![("run", dir.vex(&["run", &src]))];
        for (name, flags) in [
            ("dev", &["build"][..]),
            ("release", &["build", "--release"][..]),
        ] {
            let bin = format!("c{n}.{name}");
            let mut args = flags.to_vec();
            args.extend([src.as_str(), "-o", bin.as_str()]);
            let built = dir.vex(&args);
            let out = if built.status.success() {
                must(Command::new(dir.0.join(&bin)).output(), "run binary")
            } else {
                built
            };
            got.push((name, out));
        }
        for (name, out) in got {
            let stdout = text(&out.stdout);
            if !out.status.success() || stdout != want {
                let err: String = text(&out.stderr).chars().take(300).collect();
                wrong.push(format!("Map[{key}, {val}] {name}: {stdout:?} {err}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
