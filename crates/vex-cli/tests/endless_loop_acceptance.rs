//! ลูปที่ไม่มีทางออกไม่ต้องมี `return` ต่อท้าย (`D-049`) ถ้าในลูปมีจุดคืนค่า (`D-050`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_endless_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, source: &str) {
        must(std::fs::write(self.0.join("a.vex"), source), "write");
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

fn log(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

const PRELUDE: &str = r#"package main
use std/io
use std/collections
func next(n i64) Result[i64, str] {
    if n > 5 {
        return Err("done")
    }
    return Ok(1)
}
func eat(move v Vec[i64]) i64 {
    return i64(v.len())
}
func step(x i64) i64 {
    return x + 1
}
"#;

/// ฟังก์ชันที่คืน `i64`; `m` เป็น 1 และ `r` เป็น `Err`
fn case(name: &str, body: &str) -> String {
    format!("func {name}(m i64, r Result[i64, str]) i64 {{\n    var n = m\n    {body}\n}}\n")
}

#[test]
fn a_loop_with_no_way_out_ends_the_function() {
    let cases = [
        ("for {\nn += 1\nif n > 5 { return n }\n}", "6"),
        (
            "for var i = m; ; i += 1 {\nif i > 5 { return i * 2 }\n}",
            "12",
        ),
        (
            "for {\nfor { break }\nfor var i = 0; i < 9; i += 1 { if i > 2 { break } }\nn += 1\nif n > 5 { return n }\n}",
            "6",
        ),
        ("for {\nfor {\nn += 1\nif n > 7 { return n }\n}\n}", "8"),
        ("for {\nn += 1\nif n < 5 { continue }\nreturn n\n}", "5"),
        (
            "@arena(1KB) {\nfor {\nvar a []i64 = arena_alloc(2)\na[0] = n\nn += 1\nif n > 5 { return a[0] }\n}\n}",
            "5",
        ),
        (
            "for {\n@arena(1KB) {\nn += 1\nif n > 5 { return n }\n}\n}",
            "6",
        ),
        (
            "@scope {\nt := spawn step(n)\nfor {\nn += 1\nif n > 5 { return n + t.join() }\n}\n}",
            "8",
        ),
        ("unsafe {\nfor {\nn += 1\nif n > 5 { return n }\n}\n}", "6"),
        (
            "if n > 5 { return 0 } else {\nfor {\nn += 1\nif n > 5 { return n }\n}\n}",
            "6",
        ),
        (
            "match r {\nOk(v) { return v }\nErr(_) {\nfor {\nn += 1\nif n > 5 { return n }\n}\n}\n}",
            "6",
        ),
        (
            "for {\nmatch next(n) {\nOk(v) { n += v }\nErr(_) { return n }\n}\n}",
            "6",
        ),
        // `defer` ทำงานตอน `return` จากในลูป
        (
            "defer { io.print(\"bye \") }\nfor {\nn += 1\nif n > 5 { return n }\n}",
            "bye 6",
        ),
        // แขนที่ย้าย `v` ไม่มีวันกลับมา
        (
            "var v Vec[i64] = collections.vec_new(1)\nv.push(4)\nif n > 5 {\n_ = eat(move v)\nfor { if n > 0 { return 1 } }\n}\nreturn i64(v.len()) + 1",
            "2",
        ),
        ("for {\nn += 1\nif n > 5 { return n }\n}\nreturn 0", "6"),
        // ลูปที่ไม่มีจุดคืนค่า แต่มี `return` รับต่อ
        ("if n > 5 { for { } }\nreturn 7", "7"),
        ("if n > 5 { for { } }\nfor { return 8 }", "8"),
        (
            "if n > 5 {\nfor { n += 1 }\nreturn 0\n} else { return 9 }",
            "9",
        ),
        (
            "var v Vec[i64] = collections.vec_new(1)\nif n > 5 {\n_ = eat(move v)\nfor { }\n}\nreturn i64(v.len())",
            "0",
        ),
        ("return unsafe {\nif n > 5 { for { } }\n3\n}", "3"),
        // มีจุดคืนค่าในลูปนอกแล้ว ลูปข้างในจึงไม่ถูกนับแยก
        ("for {\nif n > 0 { return 4 }\nfor { n += 1 }\n}", "4"),
    ];
    let dir = TempDir::new("ok");
    let mut source = PRELUDE.to_string();
    let mut main = String::new();
    let mut want = Vec::new();
    for (i, (body, out)) in cases.iter().enumerate() {
        source += &case(&format!("case{i}"), body);
        main += &format!("    io.println(case{i}(1, Err(\"x\")))\n");
        want.push(*out);
    }
    source += "func total(m i64) Result[i64, str] {\n    var n = m\n    for { n += next(n)? }\n}\n";
    source += "func nested(m i64) Result[i64, str] {\n    for { _ = step(next(m + 5)?) }\n}\n";
    // ไม่เรียก เพราะไม่มีวันจบ แต่ต้องคอมไพล์ได้
    source += "func serve() {\n    for { }\n}\n";
    main += "    match total(1) {\n        Ok(_) { io.println(\"no\") }\n        Err(e) { io.println(e) }\n    }\n    match nested(1) {\n        Ok(_) { io.println(\"no\") }\n        Err(e) { io.println(e) }\n    }\n    if m > 1 { serve() }\n";
    want.extend(["done", "done"]);
    source += &format!(
        "func main() i32 {{\n    var m = 1\n{main}    for {{\n        m += 1\n        if m > 3 {{ return 0 }}\n    }}\n}}\n"
    );
    dir.write(&source);
    let build = dir.vex(&["build", "--release", "a.vex", "-o", "app"]);
    assert!(build.status.success(), "{}", log(&build));
    let release = must(Command::new(dir.0.join("app")).output(), "run app");
    for run in [dir.vex(&["run", "a.vex"]), release] {
        assert_eq!(run.status.code(), Some(0), "{}", log(&run));
        let out = String::from_utf8_lossy(&run.stdout).into_owned();
        assert_eq!(out.lines().collect::<Vec<_>>(), want, "{}", log(&run));
    }
}

#[test]
fn a_loop_that_can_end_still_needs_a_return() {
    let dir = TempDir::new("bad");
    let mut wrong = Vec::new();
    for (code, body) in [
        ("E0203", "for {\nn += 1\nif n > 5 { break }\n}"),
        ("E0203", "for {\nif n > 5 { return n } else { break }\n}"),
        (
            "E0203",
            "for {\nif n > 5 { return n } else if n > 3 { break }\n}",
        ),
        ("E0203", "for var i = 0; ; i += 1 {\nif i > 5 { break }\n}"),
        (
            "E0203",
            "for {\nmatch r {\nOk(v) { return v }\nErr(_) { break }\n}\n}",
        ),
        (
            "E0203",
            "for {\nmatch r {\nOk(v) { return v }\nelse { break }\n}\n}",
        ),
        ("E0203", "for {\n@arena(1KB) { break }\n}"),
        ("E0203", "for {\n@scope { break }\n}"),
        ("E0203", "for {\nunsafe { break }\n}"),
        ("E0203", "for {\nfor { return 1 }\nbreak\n}"),
        ("E0203", "for {\nreturn 1\nbreak\n}"),
        ("E0203", "for true {\nif n > 5 { return n }\n}"),
        ("E0203", "for n < 9 {\nfor { return 1 }\n}"),
        ("E0203", "for var i = 0; i < 9; i += 1 { return i }"),
        ("E0203", "if n > 5 {\nfor { return 1 }\n}"),
        // ออกด้วย `break` ได้ จึงใช้ `v` ที่ย้ายไปแล้ว
        (
            "E0208",
            "var v Vec[i64] = collections.vec_new(1)\nif n > 5 {\n_ = eat(move v)\nfor { if n > 0 { break } }\n}\nreturn i64(v.len())",
        ),
        // ในลูปยังตรวจตามปกติ
        (
            "E0208",
            "var v Vec[i64] = collections.vec_new(1)\nfor {\n_ = eat(move v)\nif n > 5 { return 1 }\n}",
        ),
    ] {
        dir.write(&format!(
            "{PRELUDE}{}func main() {{\n    io.println(f(1, Ok(1)))\n}}\n",
            case("f", body)
        ));
        let out = dir.vex(&["check", "a.vex"]);
        let log = log(&out);
        if out.status.success()
            || !log.contains(&format!("error[{code}]"))
            || log.matches("error[").count() != 1
        {
            wrong.push(format!("{code}: {body}\n=> {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// ลูปที่วนตลอดและไม่มีจุดคืนค่าแทน `return` ไม่ได้ (`D-050`)
#[test]
fn a_loop_that_never_returns_is_reported_at_the_loop() {
    let dir = TempDir::new("stuck");
    // `f` เริ่มที่บรรทัด 1 ของตัวเอง และ body เริ่มที่บรรทัด 3
    let first = PRELUDE.lines().count() + 3;
    let mut wrong = Vec::new();
    for (body, lines) in [
        ("for { n += 1 }", &[0][..]),
        ("for { }", &[0]),
        ("for var i = 0; ; i += 1 { n += i }", &[0]),
        ("for {\nfor { n += 1 }\n}", &[0]),
        ("for {\nfor { break }\n}", &[0]),
        ("for { os.exit(0) }", &[0]),
        ("if n > 5 { return n }\nfor { n += 1 }", &[1]),
        ("if n > 5 { for { } }\nfor { n += 1 }", &[1]),
        ("for { n += 1 }\nfor { n += 2 }", &[0]),
        ("if n > 5 { return n } else {\nfor { n += 1 }\n}", &[1]),
        (
            "if n > 5 {\nfor { n += 1 }\n} else {\nfor { n += 2 }\n}",
            &[1, 3],
        ),
        (
            "match r {\nOk(v) { return v }\nErr(_) {\nfor { n += 1 }\n}\n}",
            &[3],
        ),
        ("@arena(1KB) {\nfor { n += 1 }\n}", &[1]),
        ("@scope {\nfor { n += 1 }\n}", &[1]),
        ("unsafe {\nfor { n += 1 }\n}", &[1]),
    ] {
        dir.write(&format!(
            "{}{}func main() {{\n    io.println(f(1, Ok(1)))\n}}\n",
            PRELUDE.replace("use std/io\n", "use std/io\nuse std/os\n"),
            case("f", body)
        ));
        let out = dir.vex(&["check", "a.vex"]);
        let log = log(&out);
        let right = lines
            .iter()
            .all(|line| log.contains(&format!("--> a.vex:{}:", first + 1 + line)));
        if out.status.code() != Some(1)
            || log.matches("error[E0203]: this loop never ends").count() != lines.len()
            || log.matches("error[").count() != lines.len()
            || !right
        {
            wrong.push(format!("{body}\n=> {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));

    // ทางที่ไปต่อได้ยังรายงานที่ฟังก์ชันเหมือนเดิม
    dir.write(&format!(
        "{PRELUDE}{}func main() {{ }}\n",
        case("f", "if n > 5 { for { } }")
    ));
    let log = log(&dir.vex(&["check", "a.vex"]));
    assert!(log.contains("on all control-flow paths"), "{log}");
    assert_eq!(log.matches("error[").count(), 1, "{log}");
}
