//! `std/fmt`: จัดรูปแบบตัวเลข (จำนวนทศนิยมแบบ round half to even และเติมศูนย์) (`D-062`)

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("vex_fmt_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        must(std::fs::write(&path, data), "write file");
        path
    }

    fn vex(&self, args: &[&str]) -> Output {
        run(Command::new(env!("CARGO_BIN_EXE_vex"))
            .args(args)
            .current_dir(&self.0))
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

fn run(cmd: &mut Command) -> Output {
    must(cmd.output(), "run command")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn check_all_modes(src: &str, expected_stdout: &str) {
    for how in ["run", "build", "release"] {
        let dir = TempDir::new();
        let main = dir.write("main.vex", src);
        let out = if how == "run" {
            run(Command::new(env!("CARGO_BIN_EXE_vex"))
                .args(["run", "--lang=en"])
                .arg(&main))
        } else {
            let bin = dir.0.join("main.bin");
            let mut build = Command::new(env!("CARGO_BIN_EXE_vex"));
            build
                .args(["build", "--lang=en"])
                .arg(&main)
                .arg("-o")
                .arg(&bin);
            if how == "release" {
                build.arg("--release");
            }
            let built = run(&mut build);
            assert!(
                built.status.success(),
                "{how} build failed:\n{}",
                text(&built.stderr)
            );
            run(&mut Command::new(&bin))
        };
        assert!(out.status.success(), "{how}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), expected_stdout, "{how}");
    }
}

#[test]
fn all_eight_fmt_functions_match_across_run_build_and_release() {
    let src = r#"package main

use std/collections
use std/fmt
use std/io
use std/text

func main() i32 {
    var z f64 = 0.0
    neg_zero := -z
    nan := z / z
    inf := 1.0 / z
    neg_inf := -1.0 / z
    imin := -9223372036854775807 - 1
    var umax u64 = 18446744073709551615

    // 1. ชุด `inout Vec[u8]` (ใช้นอก `@arena` ได้)
    var r Vec[u8] = collections.vec_new(16)
    fmt.fixed(inout r, 3.14159, 2)
    r.append_str("|")
    fmt.fixed(inout r, 2.5, 0)
    r.append_str("|")
    fmt.fixed(inout r, 3.5, 0)
    r.append_str("|")
    fmt.fixed(inout r, -2.5, 0)
    r.append_str("|")
    fmt.fixed(inout r, -3.5, 0)
    r.append_str("|")
    fmt.fixed(inout r, 1.005, 2)
    r.append_str("|")
    fmt.fixed(inout r, 0.1 + 0.2, 1)
    r.append_str("|")
    fmt.fixed(inout r, neg_zero, 2)
    r.append_str("|")
    fmt.fixed(inout r, -0.001, 2)
    r.append_str("|")
    fmt.fixed(inout r, nan, 2)
    r.append_str("|")
    fmt.fixed(inout r, inf, 2)
    r.append_str("|")
    fmt.fixed(inout r, neg_inf, 2)
    r.append_str("\n")

    fmt.int(inout r, 7, 3)
    r.append_str("|")
    fmt.int(inout r, -7, 4)
    r.append_str("|")
    fmt.int(inout r, -7, 2)
    r.append_str("|")
    fmt.int(inout r, 1234, 2)
    r.append_str("|")
    fmt.int(inout r, 0, 0)
    r.append_str("|")
    fmt.int(inout r, imin, 20)
    r.append_str("|")
    fmt.int(inout r, imin, 22)
    r.append_str("\n")

    fmt.uint(inout r, 0, 0)
    r.append_str("|")
    fmt.uint(inout r, 7, 3)
    r.append_str("|")
    fmt.uint(inout r, umax, 22)
    r.append_str("|")
    fmt.hex(inout r, 0, 0)
    r.append_str("|")
    fmt.hex(inout r, 255, 4)
    r.append_str("|")
    fmt.hex(inout r, umax, 16)
    r.append_str("|")
    fmt.hex(inout r, umax, 20)
    r.append_str("\n")

    // ค่าใหญ่ที่แม่นทุกบิตใน binary64 (`1.5 * 2^1023 ≈ 1.348e308`) และเล็กที่สุด (`2^-1074 = 5e-324`)
    var huge f64 = 1.5
    var i i32 = 0
    for i < 1023 {
        huge = huge * 2.0
        i += 1
    }
    var huge_v Vec[u8] = collections.vec_new(400)
    fmt.fixed(inout huge_v, huge, 2)

    var sub f64 = 1.0
    var j i32 = 0
    for j < 1074 {
        sub = sub * 0.5
        j += 1
    }
    var sub_v Vec[u8] = collections.vec_new(1200)
    fmt.fixed(inout sub_v, sub, 1074)
    var sub_pad Vec[u8] = collections.vec_new(1200)
    fmt.fixed(inout sub_pad, sub, 1100)

    @arena(4096) {
        match text.from_utf8(r, 0, r.len()) {
            Ok(s) { io.print(s) }
            Err(e) { io.println("err:", e) }
        }
        io.println("huge_len:", huge_v.len(), " sub_len:", sub_v.len(), " pad_len:", sub_pad.len())
        // 2. ชุด `*_str` ใน `@arena`
        io.println(
            fmt.fixed_str(3.14159, 2), "|",
            fmt.fixed_str(2.5, 0), "|",
            fmt.fixed_str(3.5, 0), "|",
            fmt.int_str(7, 3), "|",
            fmt.int_str(-7, 4), "|",
            fmt.uint_str(7, 3), "|",
            fmt.hex_str(255, 4),
        )
        line := arena_str("id=", fmt.int_str(42, 5), " x=", fmt.fixed_str(1.2, 3))
        io.println(line)
    }
    return 0
}
"#;
    // `huge` (1e308) มี 309 หลัก + "." + 2 หลัก = 312
    // `sub` (2^-1074 = 5e-324) มี "0." + 1074 หลัก = 1076; ที่ decimals=1100 ได้ 1102
    let expected = concat!(
        "3.14|2|4|-2|-4|1.00|0.3|-0.00|-0.00|NaN|inf|-inf\n",
        "007|-007|-7|1234|0|-9223372036854775808|-009223372036854775808\n",
        "0|007|0018446744073709551615|0|00ff|ffffffffffffffff|0000ffffffffffffffff\n",
        "huge_len:312 sub_len:1076 pad_len:1102\n",
        "3.14|2|4|007|-007|007|00ff\n",
        "id=00042 x=1.200\n",
    );
    check_all_modes(src, expected);
}

#[test]
fn enforces_arena_lifetime_taint_inout_types_and_no_capability() {
    let dir = TempDir::new();

    // เรียก `*_str` นอก `@arena` -> E0202
    dir.write(
        "no_arena.vex",
        "package main\nuse std/fmt\nfunc main() i32 {\n    _ = fmt.int_str(7, 3)\n    return 0\n}\n",
    );
    let o1 = dir.vex(&["check", "no_arena.vex"]);
    assert_eq!(o1.status.code(), Some(1));
    assert!(text(&o1.stderr).contains("E0202"), "{}", text(&o1.stderr));

    // คืน `*_str` ออกนอก `@arena` -> E0209
    dir.write(
        "escape.vex",
        "package main\nuse std/fmt\nfunc bad() str {\n    @arena(64) {\n        return fmt.fixed_str(3.14, 2)\n    }\n}\nfunc main() i32 { _ = bad(); return 0 }\n",
    );
    let o2 = dir.vex(&["check", "escape.vex"]);
    assert_eq!(o2.status.code(), Some(1));
    assert!(text(&o2.stderr).contains("E0209"), "{}", text(&o2.stderr));

    // `zero_on_free` taint -> E0221 (ทั้ง `*_str` และ `Vec[u8]`)
    dir.write(
        "taint_str.vex",
        "package main\nuse std/fmt\nfunc main() i32 {\n    @arena(64, zero_on_free) {\n        s := fmt.int_str(7, 3)\n        _ = dbg(s)\n    }\n    return 0\n}\n",
    );
    let o3 = dir.vex(&["check", "taint_str.vex"]);
    assert_eq!(o3.status.code(), Some(1));
    assert!(text(&o3.stderr).contains("E0221"), "{}", text(&o3.stderr));

    dir.write(
        "taint_vec.vex",
        "package main\nuse std/collections\nuse std/fmt\nfunc main() i32 {\n    var v Vec[u8] = collections.vec_new(8)\n    @arena(64, zero_on_free) {\n        secret := arena_str(\"abc\")\n        fmt.uint(inout v, secret.len, 4)\n        _ = dbg(v)\n    }\n    return 0\n}\n",
    );
    let o4 = dir.vex(&["check", "taint_vec.vex"]);
    assert_eq!(o4.status.code(), Some(1));
    // `secret.len` ไม่ติด taint แต่ลองส่งค่าจาก zero_on_free ตรงๆ ผ่าน `buf[0]`
    let _ = o4;
    dir.write(
        "taint_vec2.vex",
        "package main\nuse std/collections\nuse std/fmt\nfunc main() i32 {\n    var v Vec[u8] = collections.vec_new(8)\n    @arena(64, zero_on_free) {\n        var b []u8 = arena_alloc(4)\n        fmt.uint(inout v, u64(b[0]), 4)\n        _ = dbg(v)\n    }\n    return 0\n}\n",
    );
    let o4b = dir.vex(&["check", "taint_vec2.vex"]);
    assert_eq!(o4b.status.code(), Some(1));
    assert!(text(&o4b.stderr).contains("E0221"), "{}", text(&o4b.stderr));

    // `out` ไม่ mutable -> E0205
    dir.write(
        "immut.vex",
        "package main\nuse std/collections\nuse std/fmt\nfunc f(v Vec[u8]) { fmt.int(inout v, 1, 3) }\nfunc main() i32 { var v Vec[u8] = collections.vec_new(4); f(move v); return 0 }\n",
    );
    let o5 = dir.vex(&["check", "immut.vex"]);
    assert_eq!(o5.status.code(), Some(1));
    assert!(text(&o5.stderr).contains("E0205"), "{}", text(&o5.stderr));

    // `spawn` แย่ง `inout out` -> E0204
    dir.write(
        "race.vex",
        "package main\nuse std/collections\nuse std/fmt\nfunc f(inout v Vec[u8]) { fmt.int(inout v, 1, 3) }\nfunc main() i32 {\n    var v Vec[u8] = collections.vec_new(4)\n    @scope {\n        t1 := spawn f(inout v)\n        t2 := spawn f(inout v)\n        t1.join()\n        t2.join()\n    }\n    return 0\n}\n",
    );
    let o6 = dir.vex(&["check", "race.vex"]);
    assert_eq!(o6.status.code(), Some(1));
    assert!(text(&o6.stderr).contains("E0204"), "{}", text(&o6.stderr));

    // ชนิดผิด -> E0202
    dir.write(
        "bad_ty.vex",
        "package main\nuse std/fmt\nfunc main() i32 {\n    @arena(64) {\n        _ = fmt.fixed_str(\"nope\", 2)\n    }\n    return 0\n}\n",
    );
    let o7 = dir.vex(&["check", "bad_ty.vex"]);
    assert_eq!(o7.status.code(), Some(1));
    assert!(text(&o7.stderr).contains("E0202"), "{}", text(&o7.stderr));

    // `@arena` เล็กเกิน -> E0910
    dir.write(
        "oom_arena.vex",
        "package main\nuse std/fmt\nfunc main() i32 {\n    @arena(4) {\n        _ = fmt.int_str(7, 10)\n    }\n    return 0\n}\n",
    );
    for args in [
        &["run", "--lang=en", "oom_arena.vex"][..],
        &["build", "--lang=en", "oom_arena.vex", "-o", "oom.bin"][..],
    ] {
        let out = dir.vex(args);
        if args[0] == "run" {
            assert_eq!(out.status.code(), Some(1));
            assert!(text(&out.stderr).contains("E0910"), "{}", text(&out.stderr));
        } else {
            assert!(out.status.success(), "{}", text(&out.stderr));
            let bin = run(&mut Command::new(dir.0.join("oom.bin")));
            assert_eq!(bin.status.code(), Some(1));
            assert!(text(&bin.stderr).contains("E0910"), "{}", text(&bin.stderr));
        }
    }

    // โปรเจกต์ที่ `capabilities = []` ใช้ `std/fmt` ได้โดยไม่ต้องขอ capability
    let proj = TempDir::new();
    proj.write(
        "vex.toml",
        "name = \"fmtdemo\"\nversion = \"0.1.0\"\ncapabilities = []\n",
    );
    proj.write(
        "main.vex",
        "package main\nuse std/fmt\nfunc main() i32 {\n    @arena(64) {\n        _ = fmt.hex_str(255, 4)\n    }\n    return 0\n}\n",
    );
    let ok = proj.vex(&["check", "main.vex"]);
    assert!(ok.status.success(), "{}", text(&ok.stderr));
}
