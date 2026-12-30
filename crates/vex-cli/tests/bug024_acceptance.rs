//! Regression ของ `BUG-024`/`BUG-025`: `ensures` ต้องถูกตรวจทุกทางออก และตัวตรวจ `defer` ต้องเห็นโค้ดทุกชั้น

use std::process::{Command, Output};

fn must<T>(res: std::io::Result<T>, what: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

fn vex(name: &str, args: &[&str], src: &str) -> Output {
    let dir = std::env::temp_dir().join(format!("vex_bug024_{}_{name}", std::process::id()));
    must(std::fs::create_dir_all(&dir), "create temp dir");
    let file = dir.join("main.vex");
    must(std::fs::write(&file, src), "write source");
    let out = must(
        Command::new(env!("CARGO_BIN_EXE_vex"))
            .args(args)
            .arg(&file)
            .output(),
        "run vex",
    );
    let _ = std::fs::remove_dir_all(&dir);
    out
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

const DEEP_ELSE: &str = "    if k == 1 {\n        return 1\n    } else if k == 2 {\n        return 2\n    } else if k == 3 {\n        return 3\n    } else if k == 4 {\n        return 4\n    } else {\n        return 5\n    }";

#[test]
fn ensures_is_checked_at_every_return() {
    // (ชื่อ, ชนิดคืนค่า, เนื้อฟังก์ชัน, ค่า k ที่พาไปถึง return)
    let cases = [
        ("else_if_1", "i64", DEEP_ELSE, 1),
        ("else_if_2", "i64", DEEP_ELSE, 2),
        ("else_if_3", "i64", DEEP_ELSE, 3),
        ("else_if_4", "i64", DEEP_ELSE, 4),
        ("last_else", "i64", DEEP_ELSE, 5),
        (
            "unsafe_value",
            "i64",
            "    x := unsafe {\n        if k == 1 {\n            return 1\n        }\n        k\n    }\n    return x",
            1,
        ),
        ("void_end", "", "    _ = k", 1),
        (
            "void_named",
            "void",
            "    if k == 2 {\n        return\n    }",
            1,
        ),
        (
            "void_return",
            "",
            "    if k == 1 {\n        return\n    }",
            1,
        ),
    ];
    for (name, ret, body, k) in cases {
        for (n, violated) in [(0, true), (1, false)] {
            let src = format!(
                "package main\nfunc f(k i64, n i64) {ret} ensures n > 0 {{\n{body}\n}}\npub func main() i32 {{\n    f({k}, {n})\n    return 0\n}}\n"
            );
            let out = vex(&format!("{name}_{n}"), &["run"], &src);
            let err = stderr(&out);
            if violated {
                assert_eq!(out.status.code(), Some(1), "{name}: {err}");
                assert!(err.contains("error[E0214]"), "{name}: {err}");
                assert!(err.contains("main.vex:2:"), "{name}: {err}");
            } else {
                assert_eq!(out.status.code(), Some(0), "{name}: {err}");
            }
        }
    }
}

#[test]
fn defer_sees_moved_variables_at_every_depth() {
    let read = "_ = v.len()";
    let cases = [
        (
            "else_if_else",
            format!("if k == 1 {{ }} else if k == 2 {{ }} else {{ {read} }}"),
        ),
        (
            "else_if_3",
            format!("if k == 1 {{ }} else if k == 2 {{ }} else if k == 3 {{ {read} }}"),
        ),
        ("nested_defer", format!("defer {{ {read} }}")),
        (
            "for_init",
            "for var i usize = v.len(); i < usize(1); i = i + usize(1) { }".to_string(),
        ),
        (
            "for_post",
            "for var i usize = usize(0); i < usize(1); i = i + v.len() { }".to_string(),
        ),
    ];
    for (name, body) in cases {
        for (tail, code) in [("w := v", 1), ("_ = k", 0)] {
            let src = format!(
                "package main\nuse std/collections\npub func main() i32 {{\n    var v Vec[i64] = vec_new(2)\n    v.push(1)\n    k := 9\n    defer {{ {body} }}\n    {tail}\n    return 0\n}}\n"
            );
            let out = vex(&format!("{name}_{code}"), &["check"], &src);
            let err = stderr(&out);
            assert_eq!(out.status.code(), Some(code), "{name}/{tail}: {err}");
            assert_eq!(err.contains("error[E0208]"), code == 1, "{name}: {err}");
        }
    }
}

#[test]
fn bug025_ensures_reads_parameters_and_covers_try() {
    let prelude = "package main\nuse std/collections\nfunc g(ok bool) Result[i64, str] {\n    if ok {\n        return Ok(1)\n    }\n    return Err(\"x\")\n}\nfunc eat(move v Vec[i64]) Result[i64, str] {\n    return Err(\"x\")\n}\nfunc mkv() Vec[i64] {\n    var v Vec[i64] = vec_new(1)\n    return v\n}\n";
    let shadow = |n: i64, inner: i64| {
        format!(
            "func f(n i64) i64 ensures n > 0 {{\n    if true {{\n        n := {inner}\n        return n\n    }}\n    return 1\n}}\npub func main() i32 {{\n    _ = f({n})\n    return 0\n}}\n"
        )
    };
    let shadow_match = |n: i64| {
        format!(
            "func f(n i64) i64 ensures n > 0 {{\n    match g(true) {{\n        Ok(n) {{ return n }}\n        Err(_) {{ return 0 }}\n    }}\n}}\npub func main() i32 {{\n    _ = f({n})\n    return 0\n}}\n"
        )
    };
    let try_err = |n: i64, ok: bool| {
        format!(
            "func f(n i64) Result[i64, str] ensures n > 0 {{\n    if true {{\n        n := 5\n        x := g({ok})?\n        for {{\n            _ = x + n\n            break\n        }}\n    }}\n    return Ok(1)\n}}\npub func main() i32 {{\n    _ = f({n})\n    return 0\n}}\n"
        )
    };
    // เงื่อนไขที่มี `?` ในฟังก์ชันที่มี `?` ต้องไม่วนซ้อน
    let try_in_cond = "func f(n i64) Result[i64, str] ensures g(true)? == n {\n    x := g(false)?\n    return Ok(x)\n}\npub func main() i32 {\n    _ = f(2)\n    return 0\n}\n".to_string();
    let runs = [
        ("shadow_bad", shadow(0, 5), 1),
        ("shadow_good", shadow(5, 0), 0),
        ("match_bad", shadow_match(0), 1),
        ("match_good", shadow_match(1), 0),
        ("try_bad", try_err(0, false), 1),
        ("try_good", try_err(1, false), 0),
        ("try_in_cond", try_in_cond, 1),
    ];
    for (name, body, code) in runs {
        let src = format!("{prelude}{body}");
        let out = vex(name, &["run"], &src);
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(code), "{name}: {err}");
        assert_eq!(err.contains("error[E0214]"), code == 1, "{name}: {err}");
        // `--release` ไม่ตรวจ contract (`D-018`)
        let rel = vex(&format!("{name}_rel"), &["run", "--release"], &src);
        assert_eq!(rel.status.code(), Some(0), "{name}: {}", stderr(&rel));
    }

    // พารามิเตอร์ที่ย้ายไปแล้วใช้ใน `ensures` ตอน `?` คืนค่าไม่ได้
    let moved = format!(
        "{prelude}func f(move v Vec[i64]) Result[i64, str] ensures v.len() == usize(0) {{\n    return Ok(eat(move v)?)\n}}\npub func main() i32 {{\n    _ = mkv()\n    return 0\n}}\n"
    );
    let out = vex("moved", &["check"], &moved);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("error[E0208]"), "{}", stderr(&out));
}
