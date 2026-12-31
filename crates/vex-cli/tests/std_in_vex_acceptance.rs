//! โมดูล `std` ที่เขียนด้วย Vex และฝังไปกับ compiler (`D-052`)

use std::path::PathBuf;
use std::process::{Command, Output};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_std_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(dir.join("std")), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, src: &str) {
        must(std::fs::write(self.0.join(name), src), "write source");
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

    /// รัน `main.vex` ทั้งแบบ dev และ `--release` แล้วเทียบ stdout
    fn check_both(&self, expected: &str) {
        let dev = self.vex(&["run", "--lang=en", "main.vex"]);
        assert!(dev.status.success(), "{dev:?}");
        assert_eq!(text(&dev.stdout), expected, "dev");
        let built = self.vex(&[
            "build",
            "--release",
            "--lang=en",
            "main.vex",
            "-o",
            "main.bin",
        ]);
        assert!(built.status.success(), "{built:?}");
        let native = must(Command::new(self.0.join("main.bin")).output(), "run binary");
        assert!(native.status.success(), "{native:?}");
        assert_eq!(text(&native.stdout), expected, "release");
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

const REVERSE: &str = "package main
use std/io
use std/slices
func main() {
    @arena(1KB) {
        var a []i64 = arena_alloc(3)
        for var i usize = 0; i < a.len; i += 1 { a[i] = i64(i) + 1 }
        slices.reverse(inout a)
        io.println(a[0], a[1], a[2])
    }
}
";

#[test]
fn embedded_module_runs_in_dev_and_release() {
    let dir = TempDir::new("run");
    dir.write("main.vex", REVERSE);
    dir.check_both("321\n");
}

#[test]
fn user_files_do_not_replace_embedded_modules() {
    let dir = TempDir::new("shadow");
    dir.write("main.vex", REVERSE);
    dir.write("std/slices.vex", "not vex at all");
    dir.write("slices.vex", "not vex at all");
    dir.check_both("321\n");

    dir.write(
        "slices.vex",
        "package slices\npub func reverse(n i64) i64 { return n + 1 }\n",
    );
    dir.write(
        "main.vex",
        "package main\nuse std/io\nuse slices\nfunc main() { io.println(slices.reverse(6)) }\n",
    );
    dir.check_both("7\n");
}

#[test]
fn embedded_module_is_shared() {
    let dir = TempDir::new("shared");
    dir.write(
        "flip.vex",
        "package flip\nuse std/slices\npub func twice(inout a []i64) {\n    slices.reverse(inout a)\n    slices.reverse(inout a)\n}\n",
    );
    dir.write(
        "main.vex",
        &REVERSE
            .replace("use std/slices\n", "use std/slices\nuse flip\n")
            .replace(
                "        io.println",
                "        flip.twice(inout a)\n        io.println",
            ),
    );
    dir.check_both("321\n");
}

#[test]
fn unknown_std_module_is_rejected() {
    let dir = TempDir::new("unknown");
    dir.write("main.vex", "package main\nuse std/slice\nfunc main() { }\n");
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = text(&out.stderr);
    assert!(err.contains("E0201"), "{err}");
    assert!(
        err.contains("unknown standard library module `std/slice`"),
        "{err}"
    );
}

#[test]
fn graph_lists_embedded_modules() {
    let dir = TempDir::new("graph");
    dir.write("main.vex", REVERSE);
    let out = dir.vex(&["graph", "main.vex", "--json"]);
    let json = text(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(json.contains("std/slices"), "{json}");
}
