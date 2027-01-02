//! `std/process`: รันโปรแกรมภายนอกและจับผลลัพธ์พร้อมสิทธิ์เข้มงวด (`D-060`)
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("vex_proc_{}_{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            must(std::fs::create_dir_all(parent), "create parent dir");
        }
        must(std::fs::write(&path, data), "write file");
        path
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.write(name, body);
        set_mode(&path, 0o755);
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

fn set_mode(path: &Path, mode: u32) {
    must(
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)),
        "set mode",
    );
}

fn is_root() -> bool {
    let out = run(Command::new("id").arg("-u"));
    text(&out.stdout).trim() == "0"
}

/// รันโค้ด `src` ให้ตรงกันทั้ง `vex run`, `vex build` และ `vex build --release` (single-file + `--allow-process`)
fn check_all_modes(src: &str, setup: impl Fn(&Path), check_out: impl Fn(&str, &Output)) {
    for how in ["run", "build", "release"] {
        let code = TempDir::new();
        let main = code.write("main.vex", src);
        let work = TempDir::new();
        setup(&work.0);
        let out = if how == "run" {
            run(Command::new(env!("CARGO_BIN_EXE_vex"))
                .args(["run", "--allow-process", "--lang=en"])
                .arg(&main)
                .current_dir(&work.0))
        } else {
            let bin = code.0.join("main.bin");
            let mut build = Command::new(env!("CARGO_BIN_EXE_vex"));
            build
                .args(["build", "--allow-process", "--lang=en"])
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
            run(Command::new(&bin).current_dir(&work.0))
        };
        check_out(how, &out);
    }
}

#[test]
fn run_and_run_in_cover_slice_vec_cwd_exit_and_signal() {
    let scripts = TempDir::new();
    let exit_script = scripts.write_script("exit_with.sh", "#!/bin/sh\nexit \"$1\"\n");
    let sig_script = scripts.write_script("die_term.sh", "#!/bin/sh\nkill -TERM $$\n");
    let pwd_script = scripts.write_script("show_pwd.sh", "#!/bin/sh\npwd\n");
    let echo_script = scripts.write_script(
        "echo_args.sh",
        "#!/bin/sh\nfor a in \"$@\"; do printf '[%s]' \"$a\"; done\nprintf '\\n'\n",
    );

    let src = format!(
        r#"package main

use std/collections
use std/io
use std/process

func show(r Result[i32, str]) {{
    match r {{
        Ok(c) {{ io.println("ok:", c) }}
        Err(e) {{ io.println("err:", e) }}
    }}
}}

func main() i32 {{
    @arena(16384) {{
        var a []str = arena_alloc(2)
        a[0] = "{}"
        a[1] = "0"
        show(process.run(a))

        var v Vec[str] = collections.vec_new(2)
        v.push("{}")
        v.push("42")
        show(process.run(v))

        var s []str = arena_alloc(1)
        s[0] = "{}"
        show(process.run(s))

        var p []str = arena_alloc(1)
        p[0] = "{}"
        show(process.run_in("sub", p))

        // กัน command injection: อักขระ shell และภาษาไทยต้องไปถึงลูกตามตัวอักษร
        var inj []str = arena_alloc(4)
        inj[0] = "{}"
        inj[1] = "a; echo NOPE"
        inj[2] = "$(touch pwned) | cat"
        inj[3] = "สวัสดี ชาวโลก"
        show(process.run(inj))

        // ค้นใน PATH
        show(process.run(v_true()))
    }}
    return 0
}}

func v_true() Vec[str] {{
    var v Vec[str] = collections.vec_new(1)
    v.push("true")
    return v
}}
"#,
        exit_script.display(),
        exit_script.display(),
        sig_script.display(),
        pwd_script.display(),
        echo_script.display(),
    );

    check_all_modes(
        &src,
        |work| {
            must(std::fs::create_dir_all(work.join("sub")), "mkdir sub");
        },
        |how, out| {
            assert!(out.status.success(), "{how}: {}", text(&out.stderr));
            let stdout = text(&out.stdout);
            let lines: Vec<&str> = stdout.lines().collect();
            assert_eq!(lines.len(), 8, "{how}: {stdout:?}");
            assert_eq!(lines[0], "ok:0", "{how}");
            assert_eq!(lines[1], "ok:42", "{how}");
            assert_eq!(lines[2], "ok:143", "{how}"); // 128 + SIGTERM(15)
            assert!(
                lines[3].ends_with("/sub"),
                "{how}: expected pwd ending in /sub, got {:?}",
                lines[3]
            );
            assert_eq!(lines[4], "ok:0", "{how}");
            assert_eq!(
                lines[5], "[a; echo NOPE][$(touch pwned) | cat][สวัสดี ชาวโลก]",
                "{how}"
            );
            assert_eq!(lines[6], "ok:0", "{how}");
            assert_eq!(lines[7], "ok:0", "{how}");
        },
    );
}

#[test]
fn capture_handles_interleaved_streams_limits_and_rollback() {
    let scripts = TempDir::new();
    // เขียนสลับกันทั้ง stdout และ stderr เกิน 128 KB เพื่อยืนยันว่าไม่ deadlock
    let flood = scripts.write_script(
        "flood.sh",
        "#!/bin/sh\ni=0\nwhile [ \"$i\" -lt 2000 ]; do\n  printf 'O%04d0123456789abcdef0123456789\\n' \"$i\"\n  printf 'E%04d0123456789abcdef0123456789\\n' \"$i\" >&2\n  i=$((i + 1))\ndone\n",
    );
    let forever = scripts.write_script(
        "forever.sh",
        "#!/bin/sh\nwhile true; do printf '0123456789abcdef'; done\n",
    );
    let both = scripts.write_script(
        "both.sh",
        "#!/bin/sh\nprintf 'hello'\nprintf 'world' >&2\npwd\n",
    );
    let empty = scripts.write_script("empty.sh", "#!/bin/sh\nexit 7\n");

    let src = format!(
        r#"package main

use std/collections
use std/io
use std/process
use std/text

func main() i32 {{
    @arena(16384) {{
        var out Vec[u8] = collections.vec_new(16)
        var err Vec[u8] = collections.vec_new(16)
        out.append_str("pre:")
        err.append_str("epre:")

        var empty_cmd []str = arena_alloc(1)
        empty_cmd[0] = "{}"
        match process.capture(empty_cmd, inout out, inout err, 0) {{
            Ok(c0) {{ io.println("empty:", c0, ":", out.len(), ":", err.len()) }}
            Err(e) {{ io.println("bad:empty:", e) }}
        }}

        var both_cmd []str = arena_alloc(1)
        both_cmd[0] = "{}"
        match process.capture_in("sub", both_cmd, inout out, inout err, 1) {{
            Ok(_) {{ io.println("bad:should_fail") }}
            Err(e) {{ io.println("over0:", e, ":", out.len(), ":", err.len()) }}
        }}

        // เกินไปหนึ่งไบต์: ทั้ง out และ err ต้องกลับไปเท่าเดิม ("pre:" = 4, "epre:" = 5)
        var flood_cmd []str = arena_alloc(1)
        flood_cmd[0] = "{}"
        match process.capture(flood_cmd, inout out, inout err, 200000) {{
            Ok(total) {{ io.println("flood:", total, ":", out.len(), ":", err.len()) }}
            Err(e) {{ io.println("bad:flood:", e) }}
        }}

        // ทดสอบพอดีและเกิน 1 ไบต์บน out/err สั้น
        var tiny_out Vec[u8] = collections.vec_new(8)
        var tiny_err Vec[u8] = collections.vec_new(8)
        tiny_out.append_str("!")
        tiny_err.append_str("?")
        exact_cmd := make_printf("ab", "cd")
        match process.capture(exact_cmd, inout tiny_out, inout tiny_err, 4) {{
            Ok(c_ok) {{
                match text.from_utf8(tiny_out, 0, tiny_out.len()) {{
                    Ok(os) {{
                        match text.from_utf8(tiny_err, 0, tiny_err.len()) {{
                            Ok(es) {{ io.println("exact:", c_ok, ":", os, ":", es) }}
                            Err(e) {{ io.println("bad:utf8e:", e) }}
                        }}
                    }}
                    Err(e) {{ io.println("bad:utf8o:", e) }}
                }}
            }}
            Err(e) {{ io.println("bad:exact:", e) }}
        }}

        match process.capture(exact_cmd, inout tiny_out, inout tiny_err, 3) {{
            Ok(_) {{ io.println("bad:exact_over") }}
            Err(e) {{ io.println("exact_over:", e, ":", tiny_out.len(), ":", tiny_err.len()) }}
        }}

        // ลูกที่ไม่จบเองต้องถูก SIGKILL และคืน "output too large" โดยไม่ค้าง
        var inf_cmd []str = arena_alloc(1)
        inf_cmd[0] = "{}"
        match process.capture(inf_cmd, inout tiny_out, inout tiny_err, 4096) {{
            Ok(_) {{ io.println("bad:forever") }}
            Err(e) {{ io.println("forever:", e, ":", tiny_out.len(), ":", tiny_err.len()) }}
        }}

        // `capture_in` ที่สำเร็จต้องรันในโฟลเดอร์ `sub` และแยก stdout/stderr ถูกต้อง
        var sub_out Vec[u8] = collections.vec_new(32)
        var sub_err Vec[u8] = collections.vec_new(32)
        match process.capture_in("sub", both_cmd, inout sub_out, inout sub_err, 4096) {{
            Ok(c) {{
                match text.from_utf8(sub_out, 0, sub_out.len()) {{
                    Ok(so) {{
                        match text.from_utf8(sub_err, 0, sub_err.len()) {{
                            Ok(se) {{ io.println("sub:", c, ":", so, se) }}
                            Err(e) {{ io.println("bad:sube:", e) }}
                        }}
                    }}
                    Err(e) {{ io.println("bad:subo:", e) }}
                }}
            }}
            Err(e) {{ io.println("bad:sub:", e) }}
        }}

        // `stdin` ของลูกเชื่อม `/dev/null`: `cat` ต้องจบ `Ok(0)` ทันทีและไม่ค้าง
        var cat_out Vec[u8] = collections.vec_new(8)
        var cat_err Vec[u8] = collections.vec_new(8)
        var cat_cmd []str = arena_alloc(1)
        cat_cmd[0] = "cat"
        match process.capture(cat_cmd, inout cat_out, inout cat_err, 64) {{
            Ok(c) {{ io.println("cat:", c, ":", cat_out.len(), ":", cat_err.len()) }}
            Err(e) {{ io.println("bad:cat:", e) }}
        }}
    }}
    return 0
}}

func make_printf(a str, b str) Vec[str] {{
    var v Vec[str] = collections.vec_new(3)
    v.push("sh")
    v.push("-c")
    v.push("printf ab; printf cd >&2")
    _ = a
    _ = b
    return v
}}
"#,
        empty.display(),
        both.display(),
        flood.display(),
        forever.display(),
    );

    check_all_modes(
        &src,
        |work| {
            must(std::fs::create_dir_all(work.join("sub")), "mkdir sub");
        },
        |how, out| {
            assert!(out.status.success(), "{how}: {}", text(&out.stderr));
            let stdout = text(&out.stdout);
            let lines: Vec<&str> = stdout.lines().collect();
            // 2000 * 32 = 64000 bytes on stdout + "pre:" (4) = 64004
            // 2000 * 32 = 64000 bytes on stderr + "epre:" (5) = 64005
            assert_eq!(lines.len(), 9, "{how}: {stdout:?}");
            assert_eq!(
                &lines[..6],
                &[
                    "empty:7:4:5",
                    "over0:output too large:4:5",
                    "flood:0:64004:64005",
                    "exact:0:!ab:?cd",
                    "exact_over:output too large:3:3",
                    "forever:output too large:3:3",
                ],
                "{how}: {stdout:?}"
            );
            assert!(
                lines[6].starts_with("sub:0:hello/"),
                "{how}: unexpected sub_out line {:?}",
                lines[6]
            );
            assert!(
                lines[6].ends_with("/sub"),
                "{how}: expected pwd ending in /sub, got {:?}",
                lines[6]
            );
            assert_eq!(lines[7], "world", "{how}: expected stderr 'world'");
            assert_eq!(lines[8], "cat:0:0:0", "{how}");
        },
    );
}

#[test]
fn all_error_messages_match_spec_across_modes() {
    let dir = TempDir::new();
    let plain_file = dir.write("plain.txt", "hello");
    let bad_exec = dir.write_script("bad.bin", "not a valid executable format\n");
    let no_exec = dir.write_script("noexec.sh", "#!/bin/sh\necho hi\n");
    set_mode(&no_exec, 0o644);
    let sub_dir = dir.0.join("adir");
    must(std::fs::create_dir_all(&sub_dir), "mkdir adir");
    let check_perm = !is_root();

    let src = format!(
        r#"package main

use std/collections
use std/io
use std/process

func show(tag str, r Result[i32, str]) {{
    match r {{
        Ok(c) {{ io.println(tag, ":ok:", c) }}
        Err(e) {{ io.println(tag, ":err:", e) }}
    }}
}}

func main() i32 {{
    @arena(16384) {{
        var none []str = arena_alloc(0)
        show("empty_slice", process.run(none))

        var empty0 []str = arena_alloc(1)
        empty0[0] = ""
        show("empty_prog", process.run(empty0))

        var with_nul []str = arena_alloc(2)
        with_nul[0] = "true"
        with_nul[1] = "a\0b"
        show("nul_arg", process.run(with_nul))

        var ok_cmd []str = arena_alloc(1)
        ok_cmd[0] = "true"
        show("empty_dir", process.run_in("", ok_cmd))
        show("nul_dir", process.run_in("a\0b", ok_cmd))
        show("missing_dir", process.run_in("no_such_dir_xyz", ok_cmd))
        show("file_as_dir", process.run_in("{}", ok_cmd))

        var missing_prog []str = arena_alloc(1)
        missing_prog[0] = "/no/such/vex/prog"
        show("missing_prog", process.run(missing_prog))

        var dir_prog []str = arena_alloc(1)
        dir_prog[0] = "{}"
        show("dir_prog", process.run(dir_prog))

        var rel_dir_prog []str = arena_alloc(1)
        rel_dir_prog[0] = "./adir"
        show("rel_dir_prog", process.run_in("{}", rel_dir_prog))

        var bad_prog []str = arena_alloc(1)
        bad_prog[0] = "{}"
        show("bad_exec", process.run(bad_prog))

        if {} {{
            var noexec_prog []str = arena_alloc(1)
            noexec_prog[0] = "{}"
            show("noexec", process.run(noexec_prog))
        }} else {{
            io.println("noexec:skip")
        }}
    }}
    return 0
}}
"#,
        plain_file.display(),
        sub_dir.display(),
        dir.0.display(),
        bad_exec.display(),
        check_perm,
        no_exec.display(),
    );

    if !check_perm {
        eprintln!("SKIP: permission denied check skipped when running as root");
    }

    check_all_modes(
        &src,
        |_| {},
        |how, out| {
            assert!(out.status.success(), "{how}: {}", text(&out.stderr));
            let stdout = text(&out.stdout);
            let lines: Vec<&str> = stdout.lines().collect();
            assert_eq!(
                lines,
                vec![
                    "empty_slice:err:empty args",
                    "empty_prog:err:empty args",
                    "nul_arg:err:invalid argument",
                    "empty_dir:err:invalid path",
                    "nul_dir:err:invalid path",
                    "missing_dir:err:directory not found",
                    "file_as_dir:err:not a directory",
                    "missing_prog:err:not found",
                    "dir_prog:err:is a directory",
                    "rel_dir_prog:err:is a directory",
                    "bad_exec:err:not executable",
                    if check_perm {
                        "noexec:err:permission denied"
                    } else {
                        "noexec:skip"
                    },
                ],
                "{how}: {stdout:?}"
            );
        },
    );
}

#[test]
fn capability_rules_and_inspect_audit_are_fail_closed() {
    // 1. Single-file mode: ไม่มี `--allow-process` ต้องได้ E0242 ทุกคำสั่ง
    let single = TempDir::new();
    single.write(
        "main.vex",
        "package main\nuse std/process\nfunc main() i32 {\n    @arena(1024) {\n        var a []str = arena_alloc(1)\n        a[0] = \"true\"\n        _ = process.run(a)\n    }\n    return 0\n}\n",
    );
    single.write(
        "p_test.vex",
        "package p_test\nuse std/process\nuse std/testing\nfunc TestP(inout t testing.T) { t.Assert(true, \"ok\") }\n",
    );
    for args in [
        &["check", "main.vex"][..],
        &["run", "main.vex"][..],
        &["build", "main.vex", "-o", "out"][..],
        &["test", "p_test.vex"][..],
        &["inspect", "main.vex", "--json"][..],
    ] {
        let out = single.vex(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {:?}", out);
        let combined = format!("{}{}", text(&out.stdout), text(&out.stderr));
        assert!(combined.contains("E0242"), "{args:?}: {combined}");
    }

    // มี `--allow-process` ใน single-file mode ต้องผ่าน และ inspect --unsafe รายงานครบ
    let ok_check = single.vex(&["check", "--allow-process", "main.vex"]);
    assert!(ok_check.status.success(), "{}", text(&ok_check.stderr));
    let insp = single.vex(&[
        "inspect",
        "--unsafe",
        "--allow-process",
        "--json",
        "main.vex",
    ]);
    assert!(insp.status.success(), "{}", text(&insp.stderr));
    let json = text(&insp.stdout);
    assert!(json.contains("\"required\":[\"process\"]"), "{json}");
    assert!(json.contains("\"kind\":\"process_import\""), "{json}");
    assert!(json.contains("\"kind\":\"process_call\""), "{json}");
    assert!(json.contains("\"detail\":\"process.run\""), "{json}");

    // 2. Project mode: มี ["os", "fs"] แต่ไม่มี "process" -> E0242 แม้ส่ง `--allow-process`
    let proj = TempDir::new();
    proj.write(
        "vex.toml",
        "name = \"demo\"\nversion = \"0.1.0\"\ncapabilities = [\"os\", \"fs\"]\n",
    );
    proj.write(
        "main.vex",
        "package main\nuse std/process\nfunc main() i32 { return 0 }\n",
    );
    for args in [
        &["check", "main.vex"][..],
        &["check", "--allow-process", "main.vex"][..],
    ] {
        let out = proj.vex(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {:?}", out);
        assert!(text(&out.stderr).contains("E0242"), "{}", text(&out.stderr));
    }

    // 3. Dependency ใช้ `std/process` แต่ root `vex.toml` ไม่มี "process" -> E0242
    let dep_proj = TempDir::new();
    dep_proj.write(
        "vex.toml",
        "name = \"root\"\nversion = \"0.1.0\"\ncapabilities = [\"fs\"]\n[dependencies]\nhelper = { path = \"dep\" }\n",
    );
    dep_proj.write(
        "dep/helper.vex",
        "package helper\nuse std/process\npub func go() i32 {\n    @arena(1024) {\n        var a []str = arena_alloc(1)\n        a[0] = \"true\"\n        _ = process.run(a)\n    }\n    return 0\n}\n",
    );
    dep_proj.write(
        "main.vex",
        "package main\nuse helper\nfunc main() i32 { return helper.go() }\n",
    );
    let dep_denied = dep_proj.vex(&["check", "--allow-process", "main.vex"]);
    assert_eq!(dep_denied.status.code(), Some(1));
    assert!(
        text(&dep_denied.stderr).contains("E0242"),
        "{}",
        text(&dep_denied.stderr)
    );

    // เมื่ออนุญาต "process" แล้ว inspect --unsafe ต้องชี้ตำแหน่งใน dependency ด้วย
    dep_proj.write(
        "vex.toml",
        "name = \"root\"\nversion = \"0.1.0\"\ncapabilities = [\"fs\", \"process\"]\n[dependencies]\nhelper = { path = \"dep\" }\n",
    );
    let dep_insp = dep_proj.vex(&["inspect", "--unsafe", "--json", "main.vex"]);
    assert!(dep_insp.status.success(), "{}", text(&dep_insp.stderr));
    let dep_json = text(&dep_insp.stdout);
    assert!(dep_json.contains("\"process_import\""), "{dep_json}");
    assert!(dep_json.contains("\"process_call\""), "{dep_json}");
    assert!(dep_json.contains("helper.vex"), "{dep_json}");
}

#[test]
fn rejects_zero_on_free_secrets_and_aliased_inout_buffers() {
    let dir = TempDir::new();

    // `zero_on_free` ใน `args` ([]str)
    dir.write(
        "secret_slice.vex",
        "package main\nuse std/process\nfunc main() i32 {\n    @arena(4096, zero_on_free) {\n        var a []str = arena_alloc(1)\n        a[0] = arena_str(\"tok\")\n        _ = process.run(a)\n    }\n    return 0\n}\n",
    );
    let out1 = dir.vex(&["check", "--allow-process", "secret_slice.vex"]);
    assert_eq!(out1.status.code(), Some(1));
    assert!(
        text(&out1.stderr).contains("E0221"),
        "{}",
        text(&out1.stderr)
    );

    // `zero_on_free` ใน `args` (Vec[str])
    dir.write(
        "secret_vec.vex",
        "package main\nuse std/collections\nuse std/process\nfunc main() i32 {\n    @arena(4096, zero_on_free) {\n        var v Vec[str] = collections.vec_new(1)\n        v.push(arena_str(\"tok\"))\n        _ = process.run(v)\n    }\n    return 0\n}\n",
    );
    let out2 = dir.vex(&["check", "--allow-process", "secret_vec.vex"]);
    assert_eq!(out2.status.code(), Some(1));
    assert!(
        text(&out2.stderr).contains("E0221"),
        "{}",
        text(&out2.stderr)
    );

    // `zero_on_free` ใน `dir`
    dir.write(
        "secret_dir.vex",
        "package main\nuse std/process\nfunc main() i32 {\n    @arena(4096, zero_on_free) {\n        d := arena_str(\"/tmp\")\n        var a []str = arena_alloc(1)\n        a[0] = \"true\"\n        _ = process.run_in(d, a)\n    }\n    return 0\n}\n",
    );
    let out3 = dir.vex(&["check", "--allow-process", "secret_dir.vex"]);
    assert_eq!(out3.status.code(), Some(1));
    assert!(
        text(&out3.stderr).contains("E0221"),
        "{}",
        text(&out3.stderr)
    );

    // ส่ง `inout` ตัวเดียวกันให้ทั้ง out และ err -> E0204
    dir.write(
        "alias.vex",
        "package main\nuse std/collections\nuse std/process\nfunc main() i32 {\n    @arena(1024) {\n        var buf Vec[u8] = collections.vec_new(8)\n        var a []str = arena_alloc(1)\n        a[0] = \"true\"\n        _ = process.capture(a, inout buf, inout buf, 64)\n    }\n    return 0\n}\n",
    );
    let out4 = dir.vex(&["check", "--allow-process", "alias.vex"]);
    assert_eq!(out4.status.code(), Some(1));
    assert!(
        text(&out4.stderr).contains("E0204"),
        "{}",
        text(&out4.stderr)
    );

    // `out` เป็นพารามิเตอร์ `let` (ไม่ mutable) -> E0205
    dir.write(
        "immut.vex",
        "package main\nuse std/collections\nuse std/process\nfunc run_bad(out Vec[u8]) {\n    @arena(1024) {\n        var err Vec[u8] = collections.vec_new(8)\n        var a []str = arena_alloc(1)\n        a[0] = \"true\"\n        _ = process.capture(a, inout out, inout err, 64)\n    }\n}\nfunc main() i32 {\n    var b Vec[u8] = collections.vec_new(8)\n    run_bad(move b)\n    return 0\n}\n",
    );
    let out5 = dir.vex(&["check", "--allow-process", "immut.vex"]);
    assert_eq!(out5.status.code(), Some(1));
    assert!(
        text(&out5.stderr).contains("E0205"),
        "{}",
        text(&out5.stderr)
    );

    // `spawn` สองตัวที่ใช้ `inout out` ตัวเดียวกัน -> E0204
    dir.write(
        "spawn_alias.vex",
        "package main\nuse std/collections\nuse std/process\nfunc cap(inout out Vec[u8]) i32 {\n    @arena(1024) {\n        var err Vec[u8] = collections.vec_new(8)\n        var a []str = arena_alloc(1)\n        a[0] = \"true\"\n        match process.capture(a, inout out, inout err, 64) {\n            Ok(c) { return c }\n            Err(_) { return 1 }\n        }\n    }\n}\nfunc main() i32 {\n    var shared Vec[u8] = collections.vec_new(8)\n    @scope {\n        t1 := spawn cap(inout shared)\n        t2 := spawn cap(inout shared)\n        _ = t1.join()\n        _ = t2.join()\n    }\n    return 0\n}\n",
    );
    let out6 = dir.vex(&["check", "--allow-process", "spawn_alias.vex"]);
    assert_eq!(out6.status.code(), Some(1));
    assert!(
        text(&out6.stderr).contains("E0204"),
        "{}",
        text(&out6.stderr)
    );
}

#[test]
fn capture_works_safely_inside_scope_spawn() {
    let src = r#"package main

use std/collections
use std/io
use std/process
use std/text

func run_msg(msg str, inout out Vec[u8]) i32 {
    @arena(4096) {
        var err Vec[u8] = collections.vec_new(8)
        var a []str = arena_alloc(3)
        a[0] = "sh"
        a[1] = "-c"
        a[2] = msg
        match process.capture(a, inout out, inout err, 1024) {
            Ok(c) { return c }
            Err(_) { return 1 }
        }
    }
}

func main() i32 {
    var o1 Vec[u8] = collections.vec_new(16)
    var o2 Vec[u8] = collections.vec_new(16)
    var c1 i32 = 0
    var c2 i32 = 0
    @scope {
        t1 := spawn run_msg("printf one", inout o1)
        t2 := spawn run_msg("printf two", inout o2)
        c1 = t1.join()
        c2 = t2.join()
    }
    @arena(1024) {
        match text.from_utf8(o1, 0, o1.len()) {
            Ok(s1) {
                match text.from_utf8(o2, 0, o2.len()) {
                    Ok(s2) { io.println(c1, ":", s1, ":", c2, ":", s2) }
                    Err(e) { io.println("err:", e) }
                }
            }
            Err(e) { io.println("err:", e) }
        }
    }
    return 0
}
"#;
    check_all_modes(
        src,
        |_| {},
        |how, out| {
            assert!(out.status.success(), "{how}: {}", text(&out.stderr));
            assert_eq!(text(&out.stdout), "0:one:0:two\n", "{how}");
        },
    );
}
