//! `std/fs`: ไฟล์และโฟลเดอร์ โดยไม่ต้องใช้ `ffi` หรือ `unsafe` (`D-056`, `D-059`)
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

#[test]
fn read_file_fills_the_buffer() {
    let src = count_program(
        r#"
        var b []u8 = arena_alloc(8)
        show(fs.read_file("f0", inout b))
        show(fs.read_file("f7", inout b))
        io.println(b[0], " ", b[6], " ", b[7])
        show(fs.read_file("f8", inout b))
        io.println(b[7])
        show(fs.read_file("f9", inout b))
        show(fs.read_file("f0", inout b[:0]))
        show(fs.read_file("f1", inout b[:0]))
        for var i usize = 0; i < b.len; i += 1 { b[i] = 9 }
        show(fs.read_file("f1", inout b[4:]))
        io.println(b[3], " ", b[4], " ", b[5])"#,
    );
    check_all(
        &src,
        |dir| {
            for n in [0, 1, 7, 8, 9] {
                must(
                    std::fs::write(dir.join(format!("f{n}")), &b"abcdefghi"[..n]),
                    "write",
                );
            }
        },
        "ok 0\nok 7\n97 103 0\nok 8\n104\nerr file too large\nok 0\nerr file too large\nok 1\n9 97 9\n",
    );
}

#[test]
fn read_file_reports_why_it_failed() {
    let src = count_program(
        r#"
        var b []u8 = arena_alloc(8)
        show(fs.read_file("none", inout b))
        show(fs.read_file("dir", inout b))
        show(fs.read_file("dir", inout b[:0]))
        show(fs.read_file("a.txt\0x", inout b))
        show(fs.read_file("", inout b))"#,
    );
    check_all(
        &src,
        |dir| {
            must(std::fs::create_dir(dir.join("dir")), "mkdir");
            must(std::fs::write(dir.join("a.txt"), "x"), "write");
        },
        "err not found\nerr is a directory\nerr is a directory\nerr invalid path\nerr invalid path\n",
    );
}

#[test]
fn read_file_reports_missing_permission() {
    if permissions_are_ignored() {
        return;
    }
    check_all(
        &count_program("var b []u8 = arena_alloc(8)\nshow(fs.read_file(\"locked\", inout b))"),
        |dir| {
            must(std::fs::write(dir.join("locked"), "x"), "write");
            set_mode(&dir.join("locked"), 0o000);
        },
        "err permission denied\n",
    );
}

/// `/proc` บอกขนาดเป็น 0 แต่มีเนื้อหา ส่วน `/dev/zero` ไม่มีวันจบ
#[test]
#[cfg(target_os = "linux")]
fn read_file_ignores_the_reported_size() {
    let src = count_program(
        r#"
        var b []u8 = arena_alloc(65536)
        match fs.read_file("/proc/self/status", inout b) {
            Ok(n) { io.println(n > 0, " ", b[0] == 'N') }
            Err(e) { io.println(e) }
        }
        show(fs.read_file("/dev/zero", inout b))"#,
    );
    check_all(&src, |_| {}, "true true\nerr file too large\n");
}

#[test]
fn read_file_round_trips_large_data() {
    let src = count_program(
        r#"
        var b []u8 = arena_alloc(8388608)
        for var i usize = 0; i < b.len; i += 1 { b[i] = u8(i % 251) }
        show(fs.write_file("big", b))
        for var i usize = 0; i < b.len; i += 1 { b[i] = 0 }
        show(fs.read_file("big", inout b))
        var wrong i64 = 0
        for var i usize = 0; i < b.len; i += 1 {
            if b[i] != u8(i % 251) { wrong += 1 }
        }
        io.println(wrong)"#,
    );
    check_all(&src, |_| {}, "ok 8388608\nok 8388608\n0\n");
}

/// `read_file` เขียนแค่ไบต์ ไม่เก็บ path ไว้ใน `buf` จึงใช้ path จาก `@arena` ชั้นในและใช้ `?` ได้
#[test]
fn path_from_inner_arena_is_accepted() {
    let src = r#"package main
use std/fs
use std/io
func load(dir str, inout buf []u8) Result[usize, str] {
    @arena(64) {
        n := fs.read_file(arena_str(dir, "/a.txt"), inout buf)?
        return Ok(n)
    }
}
func main() Result[void, str] {
    @arena(64) {
        var buf []u8 = arena_alloc(8)
        io.println(load("d", inout buf)?, " ", buf[0])
    }
    return Ok()
}
"#;
    check_all(
        src,
        |dir| {
            must(std::fs::create_dir(dir.join("d")), "mkdir");
            must(std::fs::write(dir.join("d/a.txt"), "hey"), "write");
        },
        "3 104\n",
    );
}

#[test]
fn read_file_arguments_follow_the_inout_rules() {
    let with_buf =
        |call: &str| count_program(&format!("var b []u8 = arena_alloc(8)\nshow({call})"));
    check_rejected(&with_buf("fs.read_file(\"a\", b)"), "E0204", "`inout`");
    check_rejected(
        &count_program(
            "var b []u8 = arena_alloc(8)\nvar p str = \"a\"\nshow(fs.read_file(inout p, inout b))",
        ),
        "E0204",
        "`let`",
    );
    check_rejected(
        &count_program("var a []u8 = arena_alloc(8)\nb := a\nshow(fs.read_file(\"a\", inout b))"),
        "E0205",
        "`b`",
    );
    check_rejected(
        "package main\nuse std/fs\nfunc f(b []u8) bool {\n return fs.read_file(\"a\", inout b).is_ok\n}\nfunc main() {}\n",
        "E0205",
        "`b`",
    );
    check_rejected(
        &count_program("var b []i64 = arena_alloc(8)\nshow(fs.read_file(\"a\", inout b))"),
        "E0202",
        "`[]u8`",
    );
    let suggests = TempDir::new();
    suggests.write("main.vex", with_buf("fs.read_file(\"a\", b)"));
    let json = text(&suggests.vex(&["check", "--format=json", "main.vex"]).stdout);
    assert!(json.contains("\"replacement\":\"inout b\""), "{json}");
}

/// อาร์กิวเมนต์อื่นห้ามอ่าน `buf` ในการเรียกเดียวกัน เหมือนฟังก์ชันของผู้ใช้
#[test]
fn read_file_keeps_exclusivity() {
    let src = r#"package main
use std/fs
func pick(b []u8) str { return "a.txt" }
func main() {
    @arena(64) {
        var b []u8 = arena_alloc(8)
        _ = fs.read_file(pick(b), inout b)
    }
}
"#;
    check_rejected(src, "E0204", "exclusivity");
}

/// โปรแกรมที่ `load` เขียน `b` ด้วย `write` แล้ว `tasks` เรียก `load` พร้อมกัน
fn task_program(write: &str, tasks: &str) -> String {
    format!(
        "package main
use std/fs
use std/io
func load(path str, inout b []u8) i64 {{
    {write}
    return 0
}}
func main() {{
    @arena(64) {{
        var b []u8 = arena_alloc(8)
        @scope {{
{tasks}
        }}
        io.println(b.len)
    }}
}}
"
    )
}

const READ: &str = "match fs.read_file(path, inout b) { Ok(_) {} Err(_) {} }";

/// error ของโปรแกรมที่ `load` อ่านไฟล์ต้องเหมือนของโปรแกรมที่ `load` เขียน `b[0]` เอง
#[test]
fn tasks_cannot_read_into_one_buffer() {
    let both = "s := spawn load(\"a\", inout b)\nt := spawn load(\"b\", inout b)\nio.println(s.join() + t.join())";
    let copied = "var c []u8 = b\ns := spawn load(\"a\", inout b)\nt := spawn load(\"b\", inout c)\nio.println(s.join() + t.join())";
    let parent = "s := spawn load(\"a\", inout b)\n_ = load(\"b\", inout b)\nio.println(s.join())";
    for tasks in [both, copied, parent] {
        let errors = |write: &str| {
            let dir = TempDir::new();
            dir.write("main.vex", task_program(write, tasks));
            let out = dir.vex(&["check", "--lang=en", "main.vex"]);
            assert_eq!(out.status.code(), Some(1), "accepted:\n{write}\n{tasks}");
            text(&out.stderr)
                .lines()
                .filter(|l| l.starts_with("error"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(errors(READ), errors("b[0] = 1"), "{tasks}");
    }
    // เรียก `fs.read_file` ตรงๆ จากตัวแม่ ทั้งผ่านชื่อเดิมและชื่ออื่นที่ชี้ก้อนเดียวกัน
    for name in ["b", "c"] {
        let direct = format!(
            "var c []u8 = b\ns := spawn load(\"a\", inout b)\nmatch fs.read_file(\"b\", inout {name}) {{ Ok(_) {{}} Err(_) {{}} }}\nio.println(s.join())"
        );
        check_rejected(&task_program("b[0] = 1", &direct), "E02", "");
    }
}

#[test]
fn tasks_can_read_into_separate_ranges() {
    let tasks = "s := spawn load(\"a\", inout b[:4])\nt := spawn load(\"b\", inout b[4:])\nio.println(s.join() + t.join())";
    let setup = |dir: &Path| {
        must(std::fs::write(dir.join("a"), "aaaa"), "write");
        must(std::fs::write(dir.join("b"), "bbbb"), "write");
    };
    check_all(&task_program(READ, tasks), setup, "0\n8\n");
}

/// จำนวนไบต์ไม่ใช่เนื้อหาของ `@arena(..., zero_on_free)` แต่ตัวไบต์ใช่ (`INH-002`)
#[test]
fn byte_count_of_a_secret_is_not_secret() {
    let program = |shown: &str| {
        format!(
            "package main
use std/fs
func main() Result[void, str] {{
    @arena(64, zero_on_free) {{
        var b []u8 = arena_alloc(8)
        n := fs.read_file(\"key\", inout b)?
        _ = dbg({shown})
        _ = n
    }}
    return Ok()
}}
"
        )
    };
    let dir = TempDir::new();
    dir.write("main.vex", program("n"));
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    check_rejected(&program("b[0]"), "E0221", "zero_on_free");
}

#[test]
fn append_file_adds_to_the_end() {
    let src = count_program(
        r#"
        show(fs.append_file("old.txt", "ไทย"))
        show(fs.append_file("new.txt", "one"))
        show(fs.append_file("new.txt", "two"))
        show(fs.append_file("empty", ""))
        var b []u8 = arena_alloc(2)
        b[1] = 255
        show(fs.append_file("bytes", b))
        var v Vec[u8] = collections.vec_new(1)
        v.append_str("v", 7)
        show(fs.append_file("bytes", v))
        show(fs.append_file("link", "via"))"#,
    )
    .replace("use std/io", "use std/collections\nuse std/io");
    check_files(
        &src,
        |dir| {
            must(std::fs::write(dir.join("old.txt"), "ab"), "write");
            must(std::fs::write(dir.join("target.txt"), "x"), "write");
            must(symlink("target.txt", dir.join("link")), "symlink");
        },
        "ok 9\nok 3\nok 3\nok 0\nok 2\nok 2\nok 3\n",
        |dir, how| {
            assert_eq!(read(dir, "old.txt"), "abไทย".as_bytes(), "{how}");
            assert_eq!(read(dir, "new.txt"), b"onetwo", "{how}");
            assert_eq!(read(dir, "empty"), b"", "{how}");
            assert_eq!(read(dir, "bytes"), [0, 255, b'v', b'7'], "{how}");
            assert_eq!(read(dir, "target.txt"), b"xvia", "{how}");
            assert!(dir.join("link").is_symlink(), "{how}");
        },
    );
}

#[test]
fn append_file_reports_why_it_failed() {
    let src = count_program(
        r#"
        show(fs.append_file("dir", "x"))
        show(fs.append_file("none/b", "x"))
        show(fs.append_file("", "x"))"#,
    );
    check_all(
        &src,
        |dir| must(std::fs::create_dir(dir.join("dir")), "mkdir"),
        "err is a directory\nerr not found\nerr invalid path\n",
    );
    if permissions_are_ignored() {
        return;
    }
    check_files(
        &count_program("show(fs.append_file(\"locked\", \"x\"))"),
        |dir| {
            must(std::fs::write(dir.join("locked"), "old"), "write");
            set_mode(&dir.join("locked"), 0o444);
        },
        "err permission denied\n",
        |dir, how| assert_eq!(read(dir, "locked"), b"old", "{how}"),
    );
}

/// `O_APPEND` ทำให้แต่ละครั้งไปต่อท้ายจริง แม้โปรแกรมอื่นเขียนไฟล์เดียวกันอยู่
#[test]
fn programs_appending_together_keep_every_line() {
    let dir = TempDir::new();
    dir.write(
        "main.vex",
        r#"package main
use std/fs
func main() Result[void, str] {
    for var i i64 = 0; i < 500; i += 1 {
        _ = fs.append_file("log", "0123456789abcdefghi\n")?
    }
    return Ok()
}
"#,
    );
    let built = dir.vex(&["build", "main.vex", "-o", "main.bin"]);
    assert!(built.status.success(), "{}", text(&built.stderr));
    let children: Vec<_> = (0..4)
        .map(|_| {
            must(
                Command::new(dir.0.join("main.bin"))
                    .current_dir(&dir.0)
                    .spawn(),
                "spawn",
            )
        })
        .collect();
    for mut child in children {
        assert!(must(child.wait(), "wait").success());
    }
    let log = text(&read(&dir.0, "log"));
    assert_eq!(log.lines().count(), 2000);
    assert!(log.lines().all(|l| l == "0123456789abcdefghi"));
}

#[test]
fn append_file_rejects_other_types() {
    check_rejected(
        &count_program("show(fs.append_file(\"a\", 5))"),
        "E0202",
        "`fs.append_file` writes ",
    );
}

/// แต่ละการเรียกพิมพ์ `ok true`, `ok false`, `ok` (ของ `rename`) หรือ `err <ข้อความ>`
fn path_program(calls: &[String]) -> String {
    let body: String = calls
        .iter()
        .map(|c| {
            let show = if c.starts_with("rename") {
                "done"
            } else {
                "show"
            };
            format!("    {show}(fs.{c})\n")
        })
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
func done(r Result[void, str]) {{
    match r {{
        Ok {{ io.println(\"ok\") }}
        Err(e) {{ io.println(\"err \", e) }}
    }}
}}
func main() {{
{body}}}
"
    )
}

/// `a.txt`, โฟลเดอร์ว่าง `dir`, `full/x` และ symlink `ld` → `dir`, `lf` → `a.txt`, `dang` → ไม่มี
fn sample_tree(dir: &Path) {
    must(std::fs::write(dir.join("a.txt"), "a"), "write");
    must(std::fs::create_dir(dir.join("dir")), "mkdir");
    must(std::fs::create_dir(dir.join("full")), "mkdir");
    must(std::fs::write(dir.join("full/x"), "x"), "write");
    for (to, link) in [("dir", "ld"), ("a.txt", "lf"), ("gone", "dang")] {
        must(symlink(to, dir.join(link)), "symlink");
    }
}

/// เรียกทีละรายการตามลำดับบน `sample_tree` แล้วเทียบผลทีละบรรทัด
fn check_paths(cases: &[(&str, &str)], verify: impl Fn(&Path, &str)) {
    let calls: Vec<String> = cases.iter().map(|(c, _)| (*c).to_string()).collect();
    let expected: String = cases.iter().map(|(_, want)| format!("{want}\n")).collect();
    check_files(&path_program(&calls), sample_tree, &expected, verify);
}

#[test]
fn is_dir_follows_links() {
    check_paths(
        &[
            ("is_dir(\"dir\")", "ok true"),
            ("is_dir(\"dir/\")", "ok true"),
            ("is_dir(\"ld\")", "ok true"),
            ("is_dir(\".\")", "ok true"),
            ("is_dir(\"/\")", "ok true"),
            ("is_dir(\"a.txt\")", "ok false"),
            ("is_dir(\"lf\")", "ok false"),
            ("is_dir(\"dang\")", "ok false"),
            ("is_dir(\"none\")", "ok false"),
            ("is_dir(\"a.txt/b\")", "ok false"),
        ],
        |_, _| {},
    );
    if permissions_are_ignored() {
        return;
    }
    check_files(
        &path_program(&["is_dir(\"dir\")".into(), "is_dir(\"dir/in\")".into()]),
        |dir| {
            sample_tree(dir);
            set_mode(&dir.join("dir"), 0o000);
        },
        "ok true\nerr permission denied\n",
        |_, _| {},
    );
}

#[test]
fn create_dir_says_whether_it_created() {
    check_paths(
        &[
            ("create_dir(\"new\")", "ok true"),
            ("create_dir(\"ไทย\")", "ok true"),
            ("create_dir(\"new\")", "ok false"),
            ("create_dir(\"dir\")", "ok false"),
            ("create_dir(\"ld\")", "ok false"),
            ("create_dir(\"/\")", "ok false"),
            ("create_dir(\"a.txt\")", "err already exists"),
            ("create_dir(\"dang\")", "err already exists"),
            ("create_dir(\"none/b\")", "err not found"),
            ("create_dir(\"a.txt/b\")", "err not found"),
        ],
        |dir, how| {
            assert!(dir.join("new").is_dir(), "{how}");
            assert!(dir.join("ไทย").is_dir(), "{how}");
            assert!(!dir.join("none").exists(), "{how}");
        },
    );
}

#[test]
fn remove_file_removes_only_files_and_links() {
    check_paths(
        &[
            ("remove_file(\"ld/\")", "err is a directory"),
            ("remove_file(\"lf\")", "ok true"),
            ("exists(\"a.txt\")", "ok true"),
            ("remove_file(\"ld\")", "ok true"),
            ("remove_file(\"dang\")", "ok true"),
            ("remove_file(\"a.txt/b\")", "ok false"),
            ("remove_file(\"a.txt\")", "ok true"),
            ("remove_file(\"a.txt\")", "ok false"),
            ("remove_file(\"none/b\")", "ok false"),
            ("remove_file(\"dir\")", "err is a directory"),
        ],
        |dir, how| {
            assert!(dir.join("dir").is_dir(), "{how}");
            for gone in ["lf", "ld", "dang", "a.txt"] {
                assert!(
                    dir.join(gone).symlink_metadata().is_err(),
                    "{how}: {gone} is still there"
                );
            }
        },
    );
}

#[test]
fn remove_dir_removes_only_empty_directories() {
    check_paths(
        &[
            ("remove_dir(\"ld\")", "err not a directory"),
            ("remove_dir(\"dang\")", "err not a directory"),
            ("remove_dir(\"a.txt\")", "err not a directory"),
            ("remove_dir(\"full\")", "err directory not empty"),
            ("remove_dir(\"a.txt/b\")", "ok false"),
            ("remove_dir(\"none\")", "ok false"),
            ("remove_dir(\"dir\")", "ok true"),
            ("remove_dir(\"dir\")", "ok false"),
        ],
        |dir, how| {
            assert!(!dir.join("dir").exists(), "{how}");
            assert_eq!(read(dir, "full/x"), b"x", "{how}");
            assert!(dir.join("ld").is_symlink(), "{how}");
        },
    );
}

#[test]
fn rename_replaces_in_one_step() {
    check_paths(
        &[
            ("rename(\"none\", \"z\")", "err not found"),
            ("rename(\"a.txt/b\", \"z\")", "err not found"),
            ("rename(\"a.txt\", \"none/z\")", "err not found"),
            ("rename(\"dir\", \"a.txt/z\")", "err not found"),
            ("rename(\"a.txt\", \"dir\")", "err is a directory"),
            ("rename(\"dir\", \"a.txt\")", "err not a directory"),
            ("rename(\"dir\", \"full\")", "err directory not empty"),
            ("rename(\"a.txt\", \"a.txt\")", "ok"),
            ("rename(\"a.txt\", \"full/x\")", "ok"),
            ("rename(\"dir\", \"dir2\")", "ok"),
            ("rename(\"lf\", \"moved\")", "ok"),
        ],
        |dir, how| {
            assert_eq!(read(dir, "full/x"), b"a", "{how}");
            assert!(!dir.join("a.txt").exists(), "{how}");
            assert!(dir.join("dir2").is_dir(), "{how}");
            assert!(!dir.join("dir").exists(), "{how}");
            assert!(dir.join("moved").is_symlink(), "{how}");
        },
    );
}

#[test]
fn path_functions_reject_bad_paths() {
    let long = "a".repeat(5000);
    let mut calls = Vec::new();
    for bad in ["", "a\\0b", &long] {
        for f in ["is_dir", "create_dir", "remove_file", "remove_dir"] {
            calls.push(format!("{f}(\"{bad}\")"));
        }
        calls.push(format!("rename(\"{bad}\", \"z\")"));
        calls.push(format!("rename(\"a\", \"{bad}\")"));
    }
    check_files(
        &path_program(&calls),
        |dir| must(std::fs::write(dir.join("a"), "a"), "write"),
        &"err invalid path\n".repeat(calls.len()),
        |dir, how| assert_eq!(read(dir, "a"), b"a", "{how}"),
    );
}

#[test]
fn path_functions_report_missing_permission() {
    if permissions_are_ignored() {
        return;
    }
    let calls = [
        "create_dir(\"locked/new\")",
        "remove_file(\"locked/f\")",
        "remove_dir(\"locked/d\")",
        "rename(\"locked/f\", \"out\")",
    ]
    .map(String::from);
    check_files(
        &path_program(&calls),
        |dir| {
            must(std::fs::create_dir_all(dir.join("locked/d")), "mkdir");
            must(std::fs::write(dir.join("locked/f"), "f"), "write");
            set_mode(&dir.join("locked"), 0o555);
        },
        &"err permission denied\n".repeat(4),
        |dir, how| {
            assert_eq!(read(dir, "locked/f"), b"f", "{how}");
            assert!(dir.join("locked/d").is_dir(), "{how}");
            set_mode(&dir.join("locked"), 0o755);
        },
    );
}

#[test]
fn rename_reports_another_filesystem() {
    use std::os::unix::fs::MetadataExt;
    let here = TempDir::new();
    let shm = Path::new("/dev/shm");
    let other = std::fs::metadata(shm)
        .is_ok_and(|m| m.dev() != must(std::fs::metadata(&here.0), "metadata").dev());
    // โฟลเดอร์เทสต์มักอยู่ใน tmpfs อีกก้อน แต่บางเครื่องใช้ก้อนเดียวกันหรือไม่มี `/dev/shm`
    if !other {
        eprintln!("SKIP: /dev/shm is missing or shares a filesystem with the temp directory");
        return;
    }
    let target = shm.join(format!("vex_fs_{}", std::process::id()));
    let call = format!("rename(\"a.txt\", \"{}\")", target.display());
    check_files(
        &path_program(&[call]),
        sample_tree,
        "err different filesystem\n",
        |dir, how| {
            assert_eq!(read(dir, "a.txt"), b"a", "{how}");
            assert!(!target.exists(), "{how}");
        },
    );
}

/// `body` อยู่ใน `@arena(1MB)` ที่มี `names` เป็น `Vec[str]` และ `list(names)` พิมพ์ชื่อทั้งหมดในบรรทัดเดียว
fn names_program(body: &str) -> String {
    format!(
        "package main
use std/collections
use std/fs
use std/io
func show(r Result[usize, str]) {{
    match r {{
        Ok(n) {{ io.println(\"ok \", n) }}
        Err(e) {{ io.println(\"err \", e) }}
    }}
}}
func list(names Vec[str]) {{
    for var i usize = 0; i < names.len(); i += 1 {{
        match names.get(i) {{
            Ok(n) {{ io.print(n, \"|\") }}
            Err(e) {{ io.print(e) }}
        }}
    }}
    io.println(\"\")
}}
func main() {{
    @arena(1MB) {{
        var names Vec[str] = collections.vec_new(1)
{body}
    }}
}}
"
    )
}

#[test]
fn read_dir_lists_names_in_byte_order() {
    let src = names_program(
        r#"
        show(fs.read_dir("d", inout names))
        list(names)
        var linked Vec[str] = collections.vec_new(0)
        show(fs.read_dir("link", inout linked))
        list(linked)
        var none Vec[str] = collections.vec_new(1)
        show(fs.read_dir("d/sub", inout none))
        list(none)"#,
    );
    check_all(
        &src,
        |dir| {
            must(std::fs::create_dir_all(dir.join("d/sub")), "mkdir");
            for name in ["b", "a", "B", "ab", "ไทย", ".hidden"] {
                must(std::fs::write(dir.join("d").join(name), ""), "write");
            }
            must(symlink("d", dir.join("link")), "symlink");
        },
        "ok 7\n.hidden|B|a|ab|b|sub|ไทย|\nok 7\n.hidden|B|a|ab|b|sub|ไทย|\nok 0\n\n",
    );
}

#[test]
fn read_dir_keeps_earlier_names() {
    let src = names_program(
        r#"
        names.push("z")
        show(fs.read_dir("one", inout names))
        show(fs.read_dir("two", inout names))
        list(names)"#,
    );
    check_all(
        &src,
        |dir| {
            for path in ["one/d", "one/c", "two/b", "two/a"] {
                must(std::fs::create_dir_all(dir.join(path)), "mkdir");
            }
        },
        "ok 2\nok 2\nz|c|d|a|b|\n",
    );
}

#[test]
fn read_dir_reports_why_it_failed() {
    let src = names_program(
        r#"
        names.push("z")
        show(fs.read_dir("none", inout names))
        show(fs.read_dir("dang", inout names))
        show(fs.read_dir("a.txt/b", inout names))
        show(fs.read_dir("a.txt", inout names))
        show(fs.read_dir("lf", inout names))
        show(fs.read_dir("", inout names))
        show(fs.read_dir("dir\0x", inout names))
        list(names)"#,
    );
    check_all(
        &src,
        sample_tree,
        "err not found\nerr not found\nerr not found\nerr not a directory\nerr not a directory\nerr invalid path\nerr invalid path\nz|\n",
    );
    if permissions_are_ignored() {
        return;
    }
    check_all(
        &names_program("show(fs.read_dir(\"dir\", inout names))\nlist(names)"),
        |dir| {
            sample_tree(dir);
            set_mode(&dir.join("dir"), 0o000);
        },
        "err permission denied\n\n",
    );
}

/// macOS ไม่ยอมสร้างชื่อแบบนี้
#[test]
#[cfg(target_os = "linux")]
fn read_dir_rejects_names_that_are_not_utf8() {
    use std::os::unix::ffi::OsStrExt;
    check_all(
        &names_program(
            "names.push(\"z\")\nshow(fs.read_dir(\"d\", inout names))\nio.println(names.len())\nlist(names)",
        ),
        |dir| {
            let d = dir.join("d");
            must(std::fs::create_dir(&d), "mkdir");
            for i in 0..20 {
                must(std::fs::write(d.join(format!("f{i}")), ""), "write");
            }
            let bad = std::ffi::OsStr::from_bytes(b"bad\xff");
            must(std::fs::write(d.join(bad), ""), "write");
        },
        "err invalid utf-8\n1\nz|\n",
    );
}

#[test]
fn read_dir_handles_ten_thousand_files() {
    let src = names_program(
        r#"
        show(fs.read_dir("d", inout names))
        var sorted bool = true
        for var i usize = 0; i < names.len(); i += 1 {
            match names.get(i) {
                Ok(n) { if n != arena_str("f", 10000 + i) { sorted = false } }
                Err(_) { sorted = false }
            }
        }
        io.println(names.len(), " ", sorted)"#,
    );
    check_all(
        &src,
        |dir| {
            must(std::fs::create_dir(dir.join("d")), "mkdir");
            for i in (10_000..20_000).rev() {
                must(std::fs::write(dir.join(format!("d/f{i}")), ""), "write");
            }
        },
        "ok 10000\n10000 true\n",
    );
}

#[test]
fn read_dir_stops_when_the_arena_is_full() {
    let dir = TempDir::new();
    must(
        std::fs::create_dir_all(dir.0.join("d/a_name_longer_than_the_arena")),
        "mkdir",
    );
    dir.write(
        "main.vex",
        names_program("show(fs.read_dir(\"d\", inout names))").replace("1MB", "8"),
    );
    let line = text(&read(&dir.0, "main.vex"))
        .lines()
        .position(|l| l.contains("read_dir"))
        .map_or(0, |i| i + 1);
    let mut outs = vec![dir.vex(&["run", "--lang=en", "main.vex"])];
    for release in [false, true] {
        let mut args = vec!["build", "--lang=en", "main.vex", "-o", "main.bin"];
        if release {
            args.push("--release");
        }
        let built = dir.vex(&args);
        assert!(built.status.success(), "{}", text(&built.stderr));
        outs.push(run(Command::new(dir.0.join("main.bin")).current_dir(&dir.0)));
    }
    for out in outs {
        let err = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{err}");
        assert!(
            err.contains("E0910") && err.contains("arena capacity exceeded"),
            "{err}"
        );
        assert!(err.contains(&format!("main.vex:{line}:")), "{err}");
    }
}

#[test]
fn names_must_be_a_mutable_vec_of_str() {
    let call = "show(fs.read_dir(\"d\", inout v))";
    let with = |decl: &str| names_program(&format!("{decl}\n{call}"));
    check_rejected(
        &with("var v Vec[u8] = collections.vec_new(1)"),
        "E0202",
        "`Vec[str]`",
    );
    check_rejected(&with("var v []str = arena_alloc(1)"), "E0202", "`Vec[str]`");
    check_rejected(
        &with("var w Vec[str] = collections.vec_new(1)\nv := w"),
        "E0205",
        "`v`",
    );
    check_rejected(
        &names_program("show(fs.read_dir(\"d\", names))"),
        "E0204",
        "`inout`",
    );
    check_rejected(
        "package main\nuse std/fs\nfunc f(v Vec[str]) bool {\n @arena(64) {\n return fs.read_dir(\"d\", inout v).is_ok\n }\n}\nfunc main() {}\n",
        "E0205",
        "`v`",
    );
    check_rejected(
        &names_program(call).replace(
            "    @arena(1MB) {\n        var names Vec[str] = collections.vec_new(1)",
            "    var v Vec[str] = collections.vec_new(1)\n    if true {",
        ),
        "E0202",
        "`fs.read_dir(...)` can only be called inside an `@arena",
    );
}

/// `fs.read_dir` เขียน `names` จึงต้องได้ error รหัสเดียวกับ `names.push(..)` ในทุกที่
#[test]
fn read_dir_follows_the_rules_of_push() {
    let codes = |write: &str, program: &str| {
        let dir = TempDir::new();
        dir.write("main.vex", program.replace("WRITE", write));
        let out = dir.vex(&["check", "--lang=en", "main.vex"]);
        assert_eq!(out.status.code(), Some(1), "accepted:\n{write}\n{program}");
        text(&out.stderr)
            .lines()
            .filter_map(|l| l.strip_prefix("error[").and_then(|l| l.get(..5)))
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let head = "package main
use std/collections
use std/fs
use std/io
type H struct {
    v Vec[str]
}
type E enum {
    None
    M(H)
}
func count(names Vec[str]) usize { return names.len() }
";
    for body in [
        // task อ่านอยู่
        "func main() {
    @arena(1024) {
        var names Vec[str] = collections.vec_new(1)
        @scope {
            t := spawn count(names)
            WRITE
            io.println(t.join())
        }
    }
}
",
        // ผู้เรียกเป็นเจ้าของ
        "func fill(inout names Vec[str]) {
    @arena(1024) {
        WRITE
    }
}
func main() {}
",
        "func main() {
    var names Vec[str] = collections.vec_new(1)
    @arena(1024) {
        WRITE
    }
}
",
        // ย้ายไปแล้ว
        "func main() {
    @arena(1024) {
        var names Vec[str] = collections.vec_new(1)
        var other = names
        WRITE
        io.println(other.len())
    }
}
",
    ] {
        let program = format!("{head}{body}");
        assert_eq!(
            codes(
                "match fs.read_dir(\"d\", inout names) { Ok(_) {} Err(_) {} }",
                &program
            ),
            codes("names.push(arena_str(\"x\"))", &program),
            "{body}"
        );
    }
    let program = format!(
        "{head}func main() {{
    @arena(1024) {{
        var e E = E.M(H {{ v: collections.vec_new(1) }})
        match e {{
            M(h) {{ WRITE }}
            None {{ }}
        }}
    }}
}}
"
    );
    assert_eq!(
        codes(
            "match fs.read_dir(\"d\", inout h.v) { Ok(_) {} Err(_) {} }",
            &program
        ),
        codes("h.v.push(arena_str(\"x\"))", &program),
    );
}

#[test]
fn names_from_a_zeroed_arena_are_secret() {
    let show = "match names.get(0) { Ok(n) { _ = dbg(n) } Err(_) {} }";
    let src = names_program(&format!("show(fs.read_dir(\"d\", inout names))\n{show}"));
    let dir = TempDir::new();
    dir.write("main.vex", &src);
    let out = dir.vex(&["check", "--lang=en", "main.vex"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    check_rejected(
        &src.replace("@arena(1MB)", "@arena(1MB, zero_on_free)"),
        "E0221",
        "zero_on_free",
    );
}

/// path ที่ยาวที่สุดที่ระบบรับไม่เหลือที่ให้ต่อ `/` ตอนถามว่าเป็นโฟลเดอร์หรือไม่
#[test]
#[cfg(target_os = "linux")]
fn longest_path_gives_the_same_answers() {
    let long = |name: &str| format!("{}{name}", "./".repeat((4095 - name.len()) / 2));
    let (dir, file, missing) = (long("dir"), long("a.b"), long("gon"));
    assert_eq!(dir.len(), 4095);
    let calls = [
        format!("exists(\"{dir}\")"),
        format!("is_dir(\"{dir}\")"),
        format!("is_dir(\"{file}\")"),
        format!("is_dir(\"{missing}\")"),
        format!("create_dir(\"{dir}\")"),
        format!("create_dir(\"{file}\")"),
        format!("remove_file(\"{dir}\")"),
        format!("rename(\"{dir}\", \"{file}\")"),
        format!("is_dir(\"{}\")", "a".repeat(300)),
    ];
    let expected = "ok true\nok true\nok false\nok false\nok false\nerr already exists\nerr is a directory\nerr not a directory\nerr invalid path\n";
    let setup = |root: &Path| {
        must(std::fs::create_dir(root.join("dir")), "mkdir");
        must(std::fs::write(root.join("a.b"), "a"), "write");
    };
    check_all(&path_program(&calls), setup, expected);
    if permissions_are_ignored() {
        return;
    }
    check_all(
        &path_program(&calls[1..2]),
        |root| {
            setup(root);
            set_mode(&root.join("dir"), 0o000);
        },
        "ok true\n",
    );
}

#[test]
fn read_to_vec_grows_enforces_max_bytes_and_rolls_back() {
    let check_perm = !permissions_are_ignored();
    if !check_perm {
        eprintln!("SKIP: permission denied check for read_to_vec skipped when running as root");
    }
    let src = format!(
        r#"package main

use std/collections
use std/fs
use std/io
use std/text

func show(tag str, r Result[usize, str], v_len usize) {{
    match r {{
        Ok(n) {{ io.println(tag, ":ok:", n, ":", v_len) }}
        Err(e) {{ io.println(tag, ":err:", e, ":", v_len) }}
    }}
}}

func main() i32 {{
    var out Vec[u8] = collections.vec_new(2)
    out.append_str("!")
    show("empty0", fs.read_to_vec("empty.txt", inout out, 0), out.len())
    show("nonempty0", fs.read_to_vec("five.txt", inout out, 0), out.len())
    show("too_small", fs.read_to_vec("five.txt", inout out, 4), out.len())
    show("exact", fs.read_to_vec("five.txt", inout out, 5), out.len())
    show("thai", fs.read_to_vec("สวัสดี.txt", inout out, 64), out.len())
    @arena(1024) {{
        match text.from_utf8(out, 0, out.len()) {{
            Ok(s) {{ io.println("text:", s) }}
            Err(e) {{ io.println("bad:", e) }}
        }}
    }}
    show("missing", fs.read_to_vec("no_such.txt", inout out, 64), out.len())
    show("isdir", fs.read_to_vec("adir", inout out, 64), out.len())
    show("empty_path", fs.read_to_vec("", inout out, 64), out.len())
    show("nul_path", fs.read_to_vec("a\0b", inout out, 64), out.len())
    if {check_perm} {{
        show("denied", fs.read_to_vec("secret.txt", inout out, 64), out.len())
    }} else {{
        io.println("denied:skip")
    }}
    return 0
}}
"#
    );
    let expected = format!(
        "empty0:ok:0:1\nnonempty0:err:file too large:1\ntoo_small:err:file too large:1\nexact:ok:5:6\nthai:ok:10:16\ntext:!helloไทย!\nmissing:err:not found:16\nisdir:err:is a directory:16\nempty_path:err:invalid path:16\nnul_path:err:invalid path:16\n{}\n",
        if check_perm {
            "denied:err:permission denied:16"
        } else {
            "denied:skip"
        }
    );
    check_all(
        &src,
        |root| {
            must(std::fs::write(root.join("empty.txt"), ""), "write empty");
            must(std::fs::write(root.join("five.txt"), "hello"), "write five");
            must(std::fs::write(root.join("สวัสดี.txt"), "ไทย!"), "write thai");
            must(std::fs::create_dir(root.join("adir")), "mkdir adir");
            must(
                std::fs::write(root.join("secret.txt"), "nope"),
                "write secret",
            );
            set_mode(&root.join("secret.txt"), 0o000);
        },
        &expected,
    );

    // ไฟล์พิเศษ `/proc/self/status`, `/dev/zero` และไฟล์ 2 MiB ขยายเองตรงทุกไบต์
    let big_src = r#"package main

use std/collections
use std/fs
use std/io

func main() i32 {
    var proc_buf Vec[u8] = collections.vec_new(4)
    match fs.read_to_vec("/proc/self/status", inout proc_buf, 1048576) {
        Ok(n) { io.println("proc:", n > 0 && n == proc_buf.len()) }
        Err(e) { io.println("proc:err:", e) }
    }
    var zero_buf Vec[u8] = collections.vec_new(4)
    match fs.read_to_vec("/dev/zero", inout zero_buf, 4096) {
        Ok(_) { io.println("zero:ok") }
        Err(e) { io.println("zero:", e, ":", zero_buf.len()) }
    }
    var big Vec[u8] = collections.vec_new(1)
    match fs.read_to_vec("big.bin", inout big, 2097152) {
        Ok(n) {
            var ok bool = n == 2097152 && big.len() == 2097152
            if ok {
                match big.get(0) {
                    Ok(b0) { ok = b0 == 65 }
                    Err(_) { ok = false }
                }
            }
            if ok {
                match big.get(2097151) {
                    Ok(b1) { ok = b1 == 90 }
                    Err(_) { ok = false }
                }
            }
            io.println("big:", ok)
        }
        Err(e) { io.println("big:err:", e) }
    }
    return 0
}
"#;
    let mut big_bytes = vec![b'B'; 2_097_152];
    big_bytes[0] = b'A';
    big_bytes[2_097_151] = b'Z';
    check_all(
        big_src,
        |root| {
            must(
                std::fs::write(root.join("big.bin"), &big_bytes),
                "write big",
            );
        },
        "proc:true\nzero:file too large:0\nbig:true\n",
    );
}

#[test]
fn read_to_vec_enforces_types_mutability_exclusivity_and_capability() {
    let dir = TempDir::new();
    // ส่ง `[]u8` -> E0202
    dir.write(
        "slice_buf.vex",
        "package main\nuse std/fs\nfunc main() i32 {\n    @arena(1024) {\n        var b []u8 = arena_alloc(8)\n        _ = fs.read_to_vec(\"a\", inout b, 16)\n    }\n    return 0\n}\n",
    );
    let o1 = dir.vex(&["check", "slice_buf.vex"]);
    assert_eq!(o1.status.code(), Some(1));
    assert!(text(&o1.stderr).contains("E0202"), "{}", text(&o1.stderr));

    // ส่ง `Vec[i64]` -> E0202
    dir.write(
        "vec_i64.vex",
        "package main\nuse std/collections\nuse std/fs\nfunc main() i32 {\n    var v Vec[i64] = collections.vec_new(4)\n    _ = fs.read_to_vec(\"a\", inout v, 16)\n    return 0\n}\n",
    );
    let o2 = dir.vex(&["check", "vec_i64.vex"]);
    assert_eq!(o2.status.code(), Some(1));
    assert!(text(&o2.stderr).contains("E0202"), "{}", text(&o2.stderr));

    // `out` เป็นพารามิเตอร์ `let` -> E0205
    dir.write(
        "immut.vex",
        "package main\nuse std/collections\nuse std/fs\nfunc r(v Vec[u8]) {\n    _ = fs.read_to_vec(\"a\", inout v, 16)\n}\nfunc main() i32 {\n    var v Vec[u8] = collections.vec_new(4)\n    r(move v)\n    return 0\n}\n",
    );
    let o3 = dir.vex(&["check", "immut.vex"]);
    assert_eq!(o3.status.code(), Some(1));
    assert!(text(&o3.stderr).contains("E0205"), "{}", text(&o3.stderr));

    // `spawn` แย่ง `inout out` ตัวเดียวกัน -> E0204
    dir.write(
        "race.vex",
        "package main\nuse std/collections\nuse std/fs\nfunc r(inout v Vec[u8]) i32 {\n    match fs.read_to_vec(\"a\", inout v, 16) {\n        Ok(_) { return 0 }\n        Err(_) { return 1 }\n    }\n}\nfunc main() i32 {\n    var v Vec[u8] = collections.vec_new(4)\n    @scope {\n        t1 := spawn r(inout v)\n        t2 := spawn r(inout v)\n        _ = t1.join()\n        _ = t2.join()\n    }\n    return 0\n}\n",
    );
    let o4 = dir.vex(&["check", "race.vex"]);
    assert_eq!(o4.status.code(), Some(1));
    assert!(text(&o4.stderr).contains("E0204"), "{}", text(&o4.stderr));

    // โปรเจกต์ที่ไม่มี capability `fs` -> E0242
    let proj = TempDir::new();
    proj.write(
        "vex.toml",
        "name = \"nofs\"\nversion = \"0.1.0\"\ncapabilities = []\n",
    );
    proj.write(
        "main.vex",
        "package main\nuse std/collections\nuse std/fs\nfunc main() i32 {\n    var v Vec[u8] = collections.vec_new(4)\n    _ = fs.read_to_vec(\"a\", inout v, 16)\n    return 0\n}\n",
    );
    let o5 = proj.vex(&["check", "main.vex"]);
    assert_eq!(o5.status.code(), Some(1));
    assert!(text(&o5.stderr).contains("E0242"), "{}", text(&o5.stderr));
}
