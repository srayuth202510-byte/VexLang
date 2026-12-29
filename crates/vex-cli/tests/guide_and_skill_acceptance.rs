//! Acceptance test suite สำหรับ `vex guide [topic]` และ `skills/vex/SKILL.md` (`D-015` #1)
//!
//! ยืนยันตาม `D-054` ว่าทุกตัวอย่าง `.vex` ใน `vex guide` คอมไพล์ผ่าน `vex check` จริง (กันเอกสารเน่า)

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use vex_diag::{known_guide_topics, lookup_guide_topic};

fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let Some(crates_dir) = manifest.parent() else {
        panic!("CARGO_MANIFEST_DIR has no parent: {}", manifest.display());
    };
    let Some(root) = crates_dir.parent() else {
        panic!("crates dir has no parent: {}", crates_dir.display());
    };
    root.to_path_buf()
}

fn path_str(path: &Path) -> &str {
    match path.to_str() {
        Some(s) => s,
        None => panic!("non-UTF-8 path: {}", path.display()),
    }
}

fn run_cmd(cmd: &mut Command) -> Output {
    match cmd.output() {
        Ok(out) => out,
        Err(err) => panic!("failed to execute {cmd:?}: {err}"),
    }
}

fn vex_bin() -> &'static str {
    env!("CARGO_BIN_EXE_vex")
}

#[test]
fn vex_guide_index_and_all_topics_work_in_en_and_th_and_fail_closed_on_unknown() {
    for lang in ["en", "th"] {
        let idx_text = run_cmd(Command::new(vex_bin()).args([
            "guide",
            "--format=text",
            &format!("--lang={lang}"),
        ]));
        assert_eq!(idx_text.status.code(), Some(0));
        let text = String::from_utf8_lossy(&idx_text.stdout);
        for topic in known_guide_topics() {
            assert!(text.contains(topic), "missing topic `{topic}` in: {text}");
        }

        let idx_json = run_cmd(Command::new(vex_bin()).args([
            "guide",
            "--format=json",
            &format!("--lang={lang}"),
        ]));
        assert_eq!(idx_json.status.code(), Some(0));
        let json = String::from_utf8_lossy(&idx_json.stdout);
        assert!(json.contains("\"ok\":true"), "{json}");
        assert!(json.contains("\"command\":\"guide\""), "{json}");
        for topic in known_guide_topics() {
            assert!(
                json.contains(&format!("\"topic\":\"{topic}\"")),
                "missing topic `{topic}` in: {json}"
            );
        }

        for topic in known_guide_topics() {
            let t_out = run_cmd(Command::new(vex_bin()).args([
                "guide",
                topic,
                "--format=text",
                &format!("--lang={lang}"),
            ]));
            assert_eq!(t_out.status.code(), Some(0), "{topic} {lang} text");
            assert!(
                String::from_utf8_lossy(&t_out.stdout).contains(&format!("[guide:{topic}]")),
                "{topic} {lang} text"
            );

            let j_out = run_cmd(Command::new(vex_bin()).args([
                "guide",
                topic,
                "--format=json",
                &format!("--lang={lang}"),
            ]));
            assert_eq!(j_out.status.code(), Some(0), "{topic} {lang} json");
            let j_str = String::from_utf8_lossy(&j_out.stdout);
            assert!(j_str.contains("\"ok\":true"), "{j_str}");
            assert!(j_str.contains(&format!("\"topic\":\"{topic}\"")), "{j_str}");
            assert!(j_str.contains("\"rules\":["), "{j_str}");
            assert!(j_str.contains("\"example\":\""), "{j_str}");
        }
    }

    let unknown = run_cmd(Command::new(vex_bin()).args([
        "guide",
        "bogus_topic",
        "--format=json",
        "--lang=th",
    ]));
    assert_eq!(unknown.status.code(), Some(64));
    let u_json = String::from_utf8_lossy(&unknown.stdout);
    assert!(u_json.contains("\"ok\":false"), "{u_json}");
    assert!(u_json.contains("\"code\":\"E0001\""), "{u_json}");
}

#[test]
fn every_vex_guide_example_passes_vex_check() {
    let tmp_dir = std::env::temp_dir().join(format!("vex_guide_examples_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    if let Err(err) = std::fs::create_dir_all(&tmp_dir) {
        panic!("failed to create temp dir: {err}");
    }

    for topic in known_guide_topics() {
        let Some(entry) = lookup_guide_topic(topic) else {
            panic!("missing guide entry for `{topic}`");
        };
        let file = tmp_dir.join(format!("{topic}.vex"));
        if let Err(err) = std::fs::write(&file, entry.example) {
            panic!("failed to write example for `{topic}`: {err}");
        }
        let out =
            run_cmd(Command::new(vex_bin()).args(["check", path_str(&file), "--format=json"]));
        assert_eq!(
            out.status.code(),
            Some(0),
            "guide example `{topic}` failed vex check!\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("\"ok\":true"),
            "guide example `{topic}` did not return ok:true"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn vex_skill_file_exists_with_valid_frontmatter_and_key_references() {
    let skill_path = repo_root().join("skills/vex/SKILL.md");
    let content = match std::fs::read_to_string(&skill_path) {
        Ok(s) => s,
        Err(err) => panic!("failed to read {}: {err}", skill_path.display()),
    };
    assert!(content.starts_with("---\n"), "missing YAML frontmatter");
    assert!(content.contains("name: vex"), "missing skill name");
    assert!(
        content.contains("description:"),
        "missing skill description"
    );
    for needle in [
        "vex guide",
        "vex explain",
        "vex test",
        "E0920",
        "E0221",
        "@arena",
    ] {
        assert!(
            content.contains(needle),
            "SKILL.md missing expected reference `{needle}`"
        );
    }
}
