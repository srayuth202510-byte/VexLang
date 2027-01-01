//! `std/fs`: อ่าน เขียน และตรวจว่ามีไฟล์ โดยไม่ต้องใช้ `ffi` หรือ `unsafe` (`D-056`)
#![cfg(unix)]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("vex_fs_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        must(std::fs::write(self.0.join(name), data), "write file");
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

fn set_mode(path: &Path, mode: u32) {
    must(
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)),
        "set mode",
    );
}

/// รัน `src` ใน `vex run`, `vex build` และ `vex build --release` โดยใช้โฟลเดอร์ใหม่ทุกครั้ง
/// แล้วให้ `verify` ดูไฟล์ที่เหลืออยู่
fn check_files(
    src: &str,
    setup: impl Fn(&Path),
    expected_stdout: &str,
    verify: impl Fn(&Path, &str),
) {
    for how in ["run", "build", "release"] {
        let code = TempDir::new();
        code.write("main.vex", src);
        let work = TempDir::new();
        setup(&work.0);
        let main = code.0.join("main.vex");
        let out = if how == "run" {
            run(Command::new(env!("CARGO_BIN_EXE_vex"))
                .args(["run", "--lang=en"])
                .arg(&main)
                .current_dir(&work.0))
        } else {
            let bin = code.0.join("main.bin");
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
            assert!(built.status.success(), "{how}: {}", text(&built.stderr));
            run(Command::new(&bin).current_dir(&work.0))
        };
        assert!(out.status.success(), "{how}: {out:?}");
        assert_eq!(text(&out.stdout), expected_stdout, "{how}");
        verify(&work.0, how);
    }
}

fn check_all(src: &str, setup: impl Fn(&Path), expected_stdout: &str) {
    check_files(src, setup, expected_stdout, |_, _| {});
}

/// root อ่านและเขียนได้ทุกไฟล์ จึงไม่มีวันได้ `permission denied`
fn permissions_are_ignored() -> bool {
    let dir = TempDir::new();
    dir.write("locked", "x");
    set_mode(&dir.0.join("locked"), 0o000);
    let ignored = std::fs::read(dir.0.join("locked")).is_ok();
    if ignored {
        eprintln!("SKIP: running as root, so file permissions are not enforced");
    }
    ignored
}

fn exists_program(paths: &[&str]) -> String {
    let calls: String = paths
        .iter()
        .map(|p| format!("    show(fs.exists(\"{p}\"))\n"))
        .collect();
    format!(
        "package main
use std/fs
use std/io
func show(r Result[bool, str]) {{
    match r {{
        Ok(v) {{ io.println(\"ok \", v) }}
        Err(e) {{ io.println(\"err \", e) }}
    }}
}}
func main() {{
{calls}}}
"
    )
}

#[test]
fn exists_answers_only_what_the_system_confirms() {
    let long = "a".repeat(5000);
    let src = exists_program(&[
        "a.txt",
        "ไทย.txt",
        "dir",
        "link",
        "none",
        "none/b",
        "a.txt/b",
        "dangling",
        "",
        "a.txt\\0x",
        &long,
    ]);
    let setup = |dir: &Path| {
        must(std::fs::write(dir.join("a.txt"), "x"), "write");
        must(std::fs::write(dir.join("ไทย.txt"), "x"), "write");
        must(std::fs::create_dir(dir.join("dir")), "mkdir");
        must(symlink("a.txt", dir.join("link")), "symlink");
        must(symlink("gone", dir.join("dangling")), "symlink");
    };
    let expected =
        "ok true\n".repeat(4) + &"ok false\n".repeat(4) + &"err invalid path\n".repeat(3);
    check_all(&src, setup, &expected);
}

#[test]
fn exists_reports_missing_permission() {
    if permissions_are_ignored() {
        return;
    }
    check_files(
        &exists_program(&["locked/a.txt"]),
        |dir| {
            must(std::fs::create_dir(dir.join("locked")), "mkdir");
            set_mode(&dir.join("locked"), 0o000);
        },
        "err permission denied\n",
        |dir, _| set_mode(&dir.join("locked"), 0o755),
    );
}

#[test]
fn fs_needs_its_own_capability() {
    let dir = TempDir::new();
    dir.write("main.vex", exists_program(&["a.txt"]));
    let manifest = |caps: &str| {
        dir.write(
            "vex.toml",
            format!("name = \"demo\"\nversion = \"0.1.0\"\ncapabilities = [{caps}]\n"),
        );
    };
    manifest("\"os\"");
    let denied = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert_eq!(denied.status.code(), Some(1));
    let message = text(&denied.stderr);
    assert!(
        message.contains("E0242") && message.contains("`fs`"),
        "{message}"
    );

    manifest("\"fs\"");
    let allowed = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert!(allowed.status.success(), "{}", text(&allowed.stderr));
    let inspected = text(&dir.vex(&["inspect", "main.vex", "--json"]).stdout);
    let caps = inspected.split("\"capabilities\"").nth(1).unwrap_or("");
    assert!(caps.contains("\"fs\""), "{inspected}");
}

#[test]
fn user_module_named_fs_still_works() {
    let dir = TempDir::new();
    dir.write(
        "fs.vex",
        "package fs\npub func exists() i64 { return 41 }\n",
    );
    dir.write(
        "main.vex",
        "package main\nuse fs\nuse std/io\nfunc main() { io.println(fs.exists() + 1) }\n",
    );
    let out = dir.vex(&["run", "--lang=en", "main.vex"]);
    assert_eq!(text(&out.stdout), "42\n", "{}", text(&out.stderr));
}
