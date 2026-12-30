//! Acceptance tests ของการตัดช่วง `x[a:b]` และการต่อข้อความด้วย `arena_str(a, b, ...)` (`D-032`)

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn path_str(path: &Path) -> &str {
    match path.to_str() {
        Some(s) => s,
        None => panic!("non-UTF-8 path"),
    }
}

fn must<T>(res: std::io::Result<T>, what: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{what}: {e}"),
    }
}

fn vex(args: &[&str]) -> Output {
    must(
        Command::new(env!("CARGO_BIN_EXE_vex")).args(args).output(),
        "failed to run vex",
    )
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_slice_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, src: &str) -> PathBuf {
        let path = self.0.join("case.vex");
        must(std::fs::write(&path, src), "write file");
        path
    }

    /// คืนผลจาก JIT, AOT และ AOT `--release` ตามลำดับ
    fn run_all(&self, src: &str) -> [(&'static str, Output); 3] {
        let file = self.write(src);
        let build = |name: &str, extra: &[&str]| {
            let bin = self.0.join(name);
            let mut args = vec!["build", path_str(&file), "-o", path_str(&bin)];
            args.extend(extra);
            let built = vex(&args);
            assert!(built.status.success(), "build: {}", text(&built.stderr));
            must(Command::new(&bin).output(), "run built binary")
        };
        [
            ("JIT", vex(&["run", path_str(&file)])),
            ("AOT", build("dev.bin", &[])),
            ("AOT release", build("release.bin", &["--release"])),
        ]
    }

    fn expect_output(&self, src: &str, stdout: &str) {
        for (name, out) in self.run_all(src) {
            assert_eq!(text(&out.stdout), stdout, "{name}: {}", text(&out.stderr));
            assert_eq!(out.status.code(), Some(0), "{name} exit code");
        }
    }

    fn expect_panic(&self, src: &str, message: &str) {
        for (name, out) in self.run_all(src) {
            let err = text(&out.stderr);
            assert!(!out.status.success(), "{name} must stop: {src}");
            assert!(err.contains("E0910"), "{name}: {err}");
            assert!(err.contains(message), "{name}: {err}");
            assert_eq!(text(&out.stdout), "start\n", "{name}: {src}");
        }
    }

    fn expect_error(&self, src: &str, code: &str) -> String {
        let out = vex(&["check", path_str(&self.write(src))]);
        let err = text(&out.stderr);
        assert!(!out.status.success(), "must be rejected: {src}");
        assert!(err.contains(code), "expected {code}, got: {err}");
        err
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn program(body: &str) -> String {
    format!(
        "package main\nuse std/io\nuse std/text\n\nfunc set(inout b []u8) {{ b[0] = 9 }}\nfunc copy(inout a []u8, b []u8) {{ a[0] = b[0] }}\nfunc id(n usize) usize {{ return n }}\n\npub func main() i32 {{\n{body}\n    return 0\n}}\n"
    )
}

#[test]
fn slices_text_without_an_arena() {
    let dir = TempDir::new("text");
    dir.expect_output(
        &program(
            r#"    s := "target/กา.vex"
    io.println(s[0:6], "|", s[7:], "|", s[:6], "|", s[:], "|", s[7:10], "|", s[3:3], "|")
    io.println(s[s.len:].len, " ", s[7:][3:6], " ", s[id(1):id(2) + 1], " ", s[0:6] == "target")"#,
        ),
        "target|กา.vex|target|target/กา.vex|ก||\n0 า ar true\n",
    );
}

#[test]
fn slices_share_memory_and_scale_by_element_size() {
    let dir = TempDir::new("elems");
    dir.expect_output(
        &program(
            r#"    @arena(256) {
        var n []i64 = arena_alloc(4)
        for var i usize = 0; i < n.len; i = i + usize(1) { n[i] = i64(i) * 10 }
        mid := n[1:3]
        n[2] = 77
        io.println(mid.len, " ", mid[0], " ", mid[1], " ", n[3:][0], " ", n[4:].len)
        var words []str = arena_alloc(3)
        words[0] = "a"
        words[1] = "b"
        words[2] = "c"
        io.println(words[1:][1], words[1:2][0])
        var flags []bool = arena_alloc(3)
        flags[2] = true
        io.println(flags[2:][0], " ", flags[:2][1])
    }"#,
        ),
        "2 10 77 30 0\ncb\ntrue false\n",
    );
}

#[test]
fn bad_ranges_stop_the_program_in_every_build() {
    let dir = TempDir::new("range");
    let bounds = "slice range out of bounds";
    let split = "slice range splits a UTF-8 character";
    for (expr, message) in [
        ("\"abc\"[id(0):id(4)]", bounds),
        ("\"abc\"[id(2):id(1)]", bounds),
        ("\"abc\"[id(4):]", bounds),
        ("\"กา\"[id(0):id(1)]", split),
        ("\"กา\"[id(2):]", split),
        ("\"กา\"[:id(5)]", split),
    ] {
        dir.expect_panic(
            &program(&format!(
                "    io.println(\"start\")\n    io.println({expr})"
            )),
            message,
        );
    }
    for expr in ["b[id(0):id(5)]", "b[id(3):id(2)]", "b[id(5):]"] {
        dir.expect_panic(
            &program(&format!(
                "    @arena(64) {{\n        var b []i64 = arena_alloc(4)\n        io.println(\"start\")\n        io.println({expr}.len)\n    }}"
            )),
            bounds,
        );
    }
}

#[test]
fn joins_every_printable_type_like_println() {
    let dir = TempDir::new("join");
    let values = "\"กำ\", -3, big, i8(-128), true, false, 1.0, f32(0.1), 0.1 + 0.2, \"\", \"!\"";
    dir.expect_output(
        &program(&format!(
            "    var big u64 = 18446744073709551615\n    @arena(512) {{\n        s := arena_str({values})\n        io.println(s)\n        io.println({values})\n        n := arena_str(42)\n        io.println(n, \" \", n.len, \" \", arena_str(\"a\", \"b\")[1:], arena_str(\"\", \"\").len)\n        io.println(arena_str(s[:6], \"-\", n[1:]))\n    }}"
        )),
        "กำ-318446744073709551615-128truefalse1.00.10.30000000000000004!\nกำ-318446744073709551615-128truefalse1.00.10.30000000000000004!\n42 2 b0\nกำ-2\n",
    );
}

#[test]
fn joined_text_ends_with_nul_and_uses_one_exact_allocation() {
    let dir = TempDir::new("exact");
    // "ab" + "12" + NUL = 5 ไบต์พอดี
    let fits = |cap: usize| {
        program(&format!(
            "    io.println(\"start\")\n    @arena({cap}) {{\n        s := arena_str(\"ab\", 12)\n        io.println(s)\n    }}"
        ))
    };
    dir.expect_output(&fits(5), "start\nab12\n");
    dir.expect_panic(&fits(4), "arena capacity exceeded");
    dir.expect_output(
        "package main\nuse std/io\nextern \"C\" {\n    func strlen(s *const u8) usize\n}\npub func main() i32 {\n    @arena(64) {\n        var dirty []u8 = arena_alloc(8)\n        s := arena_str(\"ab\", 12)\n        after := arena_str(\"zz\")\n        unsafe {\n            io.println(strlen(s.ptr), after, dirty.len)\n        }\n    }\n    return 0\n}\n",
        "4zz8\n",
    );
}

#[test]
fn slices_keep_arena_secret_and_exclusivity_rules() {
    let dir = TempDir::new("rules");
    let arena = |body: &str| {
        program(&format!(
            "    var out str = \"\"\n    @arena(64) {{\n        var buf []u8 = arena_alloc(4)\n        {body}\n    }}\n    io.println(out)"
        ))
    };
    for (body, code) in [
        ("out = arena_str(\"ab\")[0:1]", "E0209"),
        ("out = arena_str(\"a\", 1)", "E0209"),
        ("copy(inout buf, buf[1:])", "E0204"),
        ("set(inout out[0:0])", "E0205"),
        ("buf[0:2] = buf", "E0151"),
        ("_ = buf[0:true]", "E0202"),
        ("_ = buf[\"a\":]", "E0202"),
    ] {
        dir.expect_error(&arena(body), code);
    }
    for expr in [
        "key[0:1]",
        "arena_str(key, 1)",
        "arena_str(\"k=\", key[1:])",
    ] {
        dir.expect_error(
            &program(&format!(
                "    @arena(64, zero_on_free) {{\n        key := arena_str(\"token\")\n        @arena(64) {{\n            _ = dbg({expr})\n        }}\n    }}"
            )),
            "E0221",
        );
    }
    // ช่วงของ slice ที่ถือ pointer ไปยังตัวแปรในฟังก์ชันต้องคืนออกไปไม่ได้
    for ret in ["q", "q[0:1]"] {
        dir.expect_error(
            &format!(
                "package main\nfunc keep(b []*mut i64, p *mut i64) []*mut i64 {{ return b }}\nfunc leak(b []*mut i64) []*mut i64 {{\n    var x i64 = 5\n    q := keep(b, &x)\n    return {ret}\n}}\nfunc main() i32 {{ return 0 }}\n"
            ),
            "E0209",
        );
    }
    // slice ที่ชี้ arena ชั้นในต้องไม่ถูกเก็บผ่านช่วงของ slice ชั้นนอก
    dir.expect_error(
        &program(
            "    @arena(64) {\n        var outer []str = arena_alloc(1)\n        @arena(64) {\n            outer[0:1][0] = arena_str(\"x\")\n        }\n        io.println(outer[0])\n    }",
        ),
        "E0209",
    );
}

#[test]
fn rejects_misuse_with_helpful_messages() {
    let dir = TempDir::new("misuse");
    let err = dir.expect_error(&program("    x := \"a\" + \"b\""), "E0202");
    assert!(err.contains("arena_str(a, b)"), "{err}");
    let err = dir.expect_error(&program("    n := 5\n    _ = n[0:1]"), "E0202");
    assert!(err.contains("cannot slice type `i64`"), "{err}");
    let err = dir.expect_error(
        &program("    @arena(64) {\n        var b []u8 = arena_alloc(1)\n        _ = arena_str(\"a\", b)\n    }"),
        "E0202",
    );
    assert!(err.contains("`[]u8`"), "{err}");
    dir.expect_error(&program("    @arena(64) { _ = arena_str() }"), "E0202");
    dir.expect_error(&program("    _ = arena_str(\"a\", 1)"), "E0202");
    dir.expect_error(&program("    _ = \"abc\"[]"), "E01");
}

#[test]
fn formatter_and_labels_keep_ranges_tight() {
    let dir = TempDir::new("fmt");
    let file = dir.write(
        "package main\n\ntype P struct {\n    a i64\n}\n\nfunc main() i32 {\n    s := \"abc\"\n    _ = dbg(s[ 1 : s.len - usize(1) ])\n    _ = s[ : 2 ]\n    _ = s[1 : ]\n    _ = s[ : ]\n    p := P{a:1}\n    return i32(p.a) - 1\n}\n",
    );
    assert!(vex(&["fmt", "-w", path_str(&file)]).status.success());
    let formatted = must(std::fs::read_to_string(&file), "read formatted file");
    for want in [
        "dbg(s[1:s.len - usize(1)])",
        "_ = s[:2]\n",
        "_ = s[1:]\n",
        "_ = s[:]\n",
        "a: 1",
    ] {
        assert!(
            formatted.contains(want),
            "missing {want:?} in:\n{formatted}"
        );
    }
    let out = vex(&["run", path_str(&file)]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("s[1:"), "{}", text(&out.stderr));
}
