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

/// โปรแกรมที่พิมพ์ผลของ `Result[usize, str]` ด้วย `show`
fn count_program(body: &str) -> String {
    format!(
        "package main
use std/fs
use std/io
func show(r Result[usize, str]) {{
    match r {{
        Ok(n) {{ io.println(\"ok \", n) }}
        Err(e) {{ io.println(\"err \", e) }}
    }}
}}
func main() {{
    @arena(9MB) {{
{body}
    }}
}}
"
    )
}

fn read(dir: &Path, name: &str) -> Vec<u8> {
    must(std::fs::read(dir.join(name)), name)
}

#[test]
fn write_file_replaces_the_whole_file() {
    let src = count_program(
        r#"
        show(fs.write_file("new.txt", "สวัสดี"))
        show(fs.write_file("old.txt", "ab"))
        var b []u8 = arena_alloc(3)
        b[1] = 255
        b[2] = 10
        show(fs.write_file("bytes", b))
        show(fs.write_file("empty1", ""))
        show(fs.write_file("empty2", b[:0]))
        show(fs.write_file("link", "via link"))"#,
    );
    check_files(
        &src,
        |dir| {
            must(std::fs::write(dir.join("old.txt"), "0123456789"), "write");
            must(std::fs::write(dir.join("empty1"), "old"), "write");
            must(std::fs::write(dir.join("empty2"), "old"), "write");
            must(symlink("target.txt", dir.join("link")), "symlink");
        },
        "ok 18\nok 2\nok 3\nok 0\nok 0\nok 8\n",
        |dir, how| {
            assert_eq!(read(dir, "new.txt"), "สวัสดี".as_bytes(), "{how}");
            assert_eq!(read(dir, "old.txt"), b"ab", "{how}");
            assert_eq!(read(dir, "bytes"), [0, 255, 10], "{how}");
            assert_eq!(read(dir, "empty1"), b"", "{how}");
            assert_eq!(read(dir, "empty2"), b"", "{how}");
            assert_eq!(read(dir, "target.txt"), b"via link", "{how}");
            assert!(dir.join("link").is_symlink(), "{how}");
        },
    );
}

#[test]
fn write_file_reports_why_it_failed() {
    let src = count_program(
        r#"
        show(fs.write_file("dir", "x"))
        show(fs.write_file("none/b", "x"))
        show(fs.write_file("", "x"))
        show(fs.write_file("a\0b", "x"))"#,
    );
    check_files(
        &src,
        |dir| must(std::fs::create_dir(dir.join("dir")), "mkdir"),
        "err is a directory\nerr not found\nerr invalid path\nerr invalid path\n",
        |dir, how| assert!(!dir.join("a").exists(), "{how}"),
    );
}

#[test]
#[cfg(target_os = "linux")]
fn write_file_reports_a_full_disk() {
    check_all(
        &count_program("show(fs.write_file(\"/dev/full\", \"x\"))"),
        |_| {},
        "err io error\n",
    );
}

#[test]
fn write_file_reports_missing_permission() {
    if permissions_are_ignored() {
        return;
    }
    check_files(
        &count_program("show(fs.write_file(\"locked\", \"x\"))"),
        |dir| {
            must(std::fs::write(dir.join("locked"), "old"), "write");
            set_mode(&dir.join("locked"), 0o444);
        },
        "err permission denied\n",
        |dir, how| assert_eq!(read(dir, "locked"), b"old", "{how}"),
    );
}

#[test]
fn write_file_writes_large_data() {
    let src = count_program(
        r#"
        var b []u8 = arena_alloc(8388608)
        for var i usize = 0; i < b.len; i += 1 { b[i] = u8(i % 251) }
        show(fs.write_file("big", b))"#,
    );
    check_files(
        &src,
        |_| {},
        "ok 8388608\n",
        |dir, how| {
            let data = read(dir, "big");
            assert_eq!(data.len(), 8_388_608, "{how}");
            assert!(
                data.iter()
                    .enumerate()
                    .all(|(i, b)| usize::from(*b) == i % 251),
                "{how}"
            );
        },
    );
}

/// `vex check` ต้องไม่ผ่านด้วย `code` และข้อความที่มี `message`
fn check_rejected(src: &str, code: &str, message: &str) {
    let dir = TempDir::new();
    dir.write("main.vex", src);
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    let err = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "accepted:\n{src}");
    assert!(err.contains(code) && err.contains(message), "{err}\n{src}");
}

#[test]
fn write_file_rejects_other_types() {
    for data in ["5", "true", "wide"] {
        let src = count_program(&format!(
            "var wide []i64 = arena_alloc(1)\nwide[0] = 1\nshow(fs.write_file(\"a\", {data}))"
        ));
        check_rejected(&src, "E0202", "`str` or `[]u8`");
    }
}
