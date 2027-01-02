//! Acceptance tests ปิด Phase 3 (`D-023`): `tools/vexctl` ใช้งานได้จริง และ JIT/AOT ให้ผลตรงกันทุก golden program

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    match Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2) {
        Some(root) => root.to_path_buf(),
        None => panic!("repo root not found"),
    }
}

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

fn output(cmd: &mut Command) -> Output {
    must(cmd.output(), "failed to run command")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("vex_p3_close_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        must(std::fs::create_dir_all(&dir), "create temp dir");
        Self(dir)
    }

    fn write(&self, name: &str, content: &str) {
        must(std::fs::write(self.0.join(name), content), "write file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn vex_build(src: &Path, bin: &Path) {
    let out = output(Command::new(env!("CARGO_BIN_EXE_vex")).args([
        "build",
        path_str(src),
        "-o",
        path_str(bin),
    ]));
    assert!(
        out.status.success(),
        "{}: {}",
        src.display(),
        text(&out.stderr)
    );
}

/// ทุกไฟล์ใน `tests/spec` ต้องให้ stdout, stderr และ exit code เดียวกันทั้ง `vex run` และไบนารีจาก `vex build`
///
/// อ่านรายชื่อจากโฟลเดอร์จริงเพื่อให้ golden program ใหม่ถูกคุมอัตโนมัติ (`D-054`)
#[test]
fn every_spec_program_behaves_the_same_in_jit_and_aot() {
    let dir = TempDir::new("parity");
    let mut programs: Vec<PathBuf> = must(
        std::fs::read_dir(repo_root().join("tests/spec")),
        "read tests/spec",
    )
    .map(|e| must(e, "read entry").path())
    .filter(|p| p.extension().is_some_and(|x| x == "vex"))
    .collect();
    programs.sort();
    assert!(programs.len() >= 17, "found only {}", programs.len());

    let mut mismatches = Vec::new();
    for src in &programs {
        let bin = dir.0.join("program");
        vex_build(src, &bin);
        let aot = output(&mut Command::new(&bin));
        let jit = output(Command::new(env!("CARGO_BIN_EXE_vex")).args(["run", path_str(src)]));
        let view = |o: &Output| (o.status.code(), text(&o.stdout), text(&o.stderr));
        if view(&aot) != view(&jit) {
            mismatches.push(format!(
                "{}\n  jit: {:?}\n  aot: {:?}",
                src.display(),
                view(&jit),
                view(&aot)
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn vexctl_drives_a_real_project() {
    let dir = TempDir::new("vexctl");
    let ctl = dir.0.join("vexctl");
    vex_build(&repo_root().join("tools/vexctl/main.vex"), &ctl);

    let project = TempDir::new("vexctl_project");
    project.write("vex.toml", "name = \"demo\"\nversion = \"1.2.3\"\n");
    project.write(
        "main.vex",
        "package main\npub func main() i32 { return 7 }\n",
    );
    project.write(
        "demo_test.vex",
        "package demo_test\nuse std/testing\nfunc TestOk(inout t testing.T) { t.eq(1, 1) }\n",
    );
    let run = |args: &[&str]| {
        output(
            Command::new(&ctl)
                .args(args)
                .env("VEX_BIN", env!("CARGO_BIN_EXE_vex")),
        )
    };
    let p = path_str(&project.0);

    let info = run(&["info", p]);
    assert_eq!(info.status.code(), Some(0), "{}", text(&info.stderr));
    assert_eq!(text(&info.stdout), "demo 1.2.3\n");

    let ci = run(&["ci", p]);
    assert_eq!(ci.status.code(), Some(0), "{}", text(&ci.stderr));
    assert!(
        text(&ci.stdout).contains("ran=1 passed=1"),
        "{}",
        text(&ci.stdout)
    );
    let built = output(&mut Command::new(project.0.join("target/demo")));
    assert_eq!(built.status.code(), Some(7));

    // มี `target/` อยู่แล้วต้อง build ซ้ำได้ แต่ถ้า `target` เป็นไฟล์ต้องบอกสาเหตุ
    let again = run(&["build", p]);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again.stderr));
    let blocked = TempDir::new("vexctl_blocked");
    for file in ["vex.toml", "main.vex"] {
        must(
            std::fs::copy(project.0.join(file), blocked.0.join(file)),
            "copy project",
        );
    }
    blocked.write("target", "not a directory");
    let failed = run(&["build", path_str(&blocked.0)]);
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(
        text(&failed.stderr),
        "vexctl: cannot create target: already exists\n"
    );

    // เทสต์ตก: `ci` ต้องส่ง exit code ต่อและไม่ build ต่อ
    must(
        std::fs::remove_file(project.0.join("target/demo")),
        "remove binary",
    );
    project.write(
        "demo_test.vex",
        "package demo_test\nuse std/testing\nfunc TestBad(inout t testing.T) { t.eq(1, 2) }\n",
    );
    assert_eq!(run(&["ci", p]).status.code(), Some(1));
    assert!(!project.0.join("target/demo").exists());

    // `--locked` ต้องส่งถึง vex: manifest เปลี่ยนหลังล็อก
    project.write("vex.toml", "name = \"demo\"\nversion = \"9.9.9\"\n");
    let locked = run(&["check", p, "--locked"]);
    assert_eq!(locked.status.code(), Some(1));
    assert!(
        text(&locked.stderr).contains("E0241"),
        "{}",
        text(&locked.stderr)
    );

    project.write("vex.toml", "name = \"../evil\"\nversion = \"1\"\n");
    let unsafe_name = run(&["build", p]);
    assert_eq!(unsafe_name.status.code(), Some(1));
    assert_eq!(
        text(&unsafe_name.stderr),
        "vexctl: package name must use only A-Z, a-z, 0-9, `_` and `-`\n"
    );

    // buffer ของ `vexctl` ยาว 65,536 ไบต์: พอดีต้องผ่าน เกินไปหนึ่งไบต์ต้องไม่ผ่าน
    let padded = |len: usize| {
        let head = "name = \"demo\"\nversion = \"1.2.3\"\n#";
        format!("{head}{}", "x".repeat(len - head.len()))
    };
    project.write("vex.toml", &padded(65_536));
    let exact = run(&["info", p]);
    assert_eq!(text(&exact.stdout), "demo 1.2.3\n", "{exact:?}");
    project.write("vex.toml", &padded(65_537));
    let too_big = run(&["info", p]);
    assert_eq!(too_big.status.code(), Some(1));
    assert_eq!(text(&too_big.stderr), "vexctl: vex.toml is over 64 KB\n");

    must(
        std::fs::remove_file(project.0.join("vex.toml")),
        "remove manifest",
    );
    let no_manifest = run(&["info", p]);
    assert_eq!(no_manifest.status.code(), Some(1));
    assert_eq!(
        text(&no_manifest.stderr),
        "vexctl: cannot open vex.toml in the project directory\n"
    );
    assert_eq!(run(&["frobnicate", p]).status.code(), Some(64));
    assert_eq!(run(&[]).status.code(), Some(64));

    let missing = output(
        Command::new(&ctl)
            .args(["check", path_str(&repo_root().join("tools/vexctl"))])
            .env("VEX_BIN", "/nonexistent/vex"),
    );
    assert_eq!(missing.status.code(), Some(127));

    // `tools/vexctl` ต้องปลอด `ffi` และ `unsafe` และผ่าน `--locked` (`D-060`)
    let ctl_main = repo_root().join("tools/vexctl/main.vex");
    let locked_ok = output(
        Command::new(env!("CARGO_BIN_EXE_vex"))
            .args(["check", "--locked"])
            .arg(&ctl_main),
    );
    assert!(locked_ok.status.success(), "{}", text(&locked_ok.stderr));
    let insp = output(
        Command::new(env!("CARGO_BIN_EXE_vex"))
            .args(["inspect", "--unsafe", "--json"])
            .arg(&ctl_main),
    );
    assert!(insp.status.success(), "{}", text(&insp.stderr));
    let json = text(&insp.stdout);
    assert!(
        json.contains("\"allowed\":[\"fs\",\"os\",\"process\"]"),
        "{json}"
    );
    assert!(!json.contains("\"unsafe_block\""), "{json}");
    assert!(!json.contains("\"extern_c\""), "{json}");
    assert!(json.contains("\"process_import\""), "{json}");
    assert!(json.contains("\"process_call\""), "{json}");
}
