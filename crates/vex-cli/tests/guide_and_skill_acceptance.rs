//! Acceptance test suite สำหรับ `vex guide [topic]` และ `skills/vex/SKILL.md` (`D-015` #1)
//!
//! ยืนยันตาม `D-054` ว่าทุกตัวอย่าง `.vex` ใน `vex guide` คอมไพล์ผ่าน `vex check` จริง (กันเอกสารเน่า)

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use vex_diag::{explain_code, known_guide_topics, lookup_guide_topic};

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

        // ตัวอย่างต้องทำงานถูกจริง ไม่ใช่แค่ผ่าน type check
        let (cmd, name) = if *topic == "testing" {
            ("test", format!("{topic}_test.vex"))
        } else {
            ("run", format!("{topic}.vex"))
        };
        let file = tmp_dir.join(name);
        if let Err(err) = std::fs::write(&file, entry.example) {
            panic!("failed to write example for `{topic}`: {err}");
        }
        let out = run_cmd(Command::new(vex_bin()).args([cmd, path_str(&file)]));
        assert_eq!(
            out.status.code(),
            Some(0),
            "guide example `{topic}` failed vex {cmd}: {}",
            String::from_utf8_lossy(&out.stderr)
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

/// ตัวอย่างใน `SKILL.md` ต้องรันได้ และเอกสารต้องรู้จักทุกคำสั่งและทุกหัวข้อที่มีจริง (`D-054`)
#[test]
fn vex_skill_example_runs_and_lists_every_command_and_topic() {
    let skill_path = repo_root().join("skills/vex/SKILL.md");
    let content = match std::fs::read_to_string(&skill_path) {
        Ok(s) => s,
        Err(err) => panic!("failed to read {}: {err}", skill_path.display()),
    };

    let help = run_cmd(Command::new(vex_bin()).arg("--help"));
    let help = String::from_utf8_lossy(&help.stdout).into_owned();
    let commands: Vec<&str> = help
        .lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| !l.trim().is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    assert!(commands.contains(&"check"), "cannot read commands: {help}");
    for command in commands {
        assert!(
            content.contains(&format!("\nvex {command} ")),
            "SKILL.md does not list `vex {command}`"
        );
    }
    let Some(topics) = content
        .lines()
        .find(|l| l.starts_with("Built-in guide topics:"))
    else {
        panic!("SKILL.md has no guide topic list");
    };
    for topic in known_guide_topics() {
        assert!(
            topics.contains(&format!("`{topic}`")),
            "SKILL.md does not list guide topic `{topic}`"
        );
    }

    let examples: Vec<&str> = content
        .split("```vex\n")
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
        .collect();
    assert!(!examples.is_empty(), "SKILL.md has no `vex` example");
    let file = std::env::temp_dir().join(format!("vex_skill_{}.vex", std::process::id()));
    for example in examples {
        if let Err(err) = std::fs::write(&file, example) {
            panic!("failed to write SKILL.md example: {err}");
        }
        let out = run_cmd(Command::new(vex_bin()).args(["run", path_str(&file)]));
        assert_eq!(
            out.status.code(),
            Some(0),
            "SKILL.md example failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = std::fs::remove_file(&file);
}

/// ตัวอย่างของ `E0106` ต้องแจ้ง `E0106` จริง และคำสงวนที่ใช้งานแล้วต้องไม่ถูกบอกว่าจองไว้
#[test]
fn explain_e0106_matches_the_lexer() {
    let Some(entry) = explain_code("E0106") else {
        panic!("missing explanation for E0106");
    };
    let file = std::env::temp_dir().join(format!("vex_e0106_{}.vex", std::process::id()));
    let check = |name: &str| {
        let src = format!("package main\nfunc main() {{\n    {name}\n}}\n");
        if let Err(err) = std::fs::write(&file, src) {
            panic!("failed to write example: {err}");
        }
        let out = run_cmd(Command::new(vex_bin()).args(["check", path_str(&file)]));
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let bad = check(entry.bad_example);
    assert!(bad.contains("E0106"), "bad example reported: {bad}");
    for word in ["interface", "switch", "case", "default", "range"] {
        assert!(entry.summary_en.contains(&format!("`{word}`")), "{word}");
        assert!(check(&format!("{word} := 1")).contains("E0106"), "{word}");
    }
    for word in ["defer", "enum", "import", "inout", "move", "match", "use"] {
        let err = check(&format!("{word} := 1"));
        assert!(err.contains("E015"), "`{word}` reported: {err}");
    }
    let _ = std::fs::remove_file(&file);
}

fn read(path: &Path) -> String {
    match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => panic!("failed to read {}: {err}", path.display()),
    }
}

/// ฟังก์ชัน std ที่คู่มือไม่บอก AI จะเขียนเองซ้ำ (`D-052`)
#[test]
fn guide_and_skill_list_every_std_function() {
    let skill = read(&repo_root().join("skills/vex/SKILL.md"));
    let guide = |lang: &str| {
        let out =
            run_cmd(Command::new(vex_bin()).args(["guide", "std", &format!("--lang={lang}")]));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let (en, th) = (guide("en"), guide("th"));
    for module in ["slices", "strings"] {
        let src = read(&repo_root().join(format!("std/{module}.vex")));
        let names: Vec<&str> = src
            .lines()
            .filter_map(|l| l.strip_prefix("pub func "))
            .filter_map(|l| l.split(['(', '[']).next())
            .collect();
        assert!(names.len() > 5, "{module}: {names:?}");
        for (place, text) in [("skill", &skill), ("guide en", &en), ("guide th", &th)] {
            // ชื่ออย่าง `contains` มีทั้งสองโมดูล จึงหาเฉพาะในบรรทัดของโมดูลนั้น
            let Some(line) = text
                .lines()
                .find(|l| l.contains(&format!("`std/{module}`:")))
            else {
                panic!("{place} has no line for `std/{module}`");
            };
            for name in &names {
                assert!(
                    line.contains(&format!("`{name}(")),
                    "{place} does not list {module}.{name}"
                );
            }
        }
    }
}

#[test]
fn skill_does_not_call_working_features_missing() {
    let skill = read(&repo_root().join("skills/vex/SKILL.md"));
    let Some((_, missing)) = skill.split_once("## Not Implemented Yet") else {
        panic!("the skill lost its list of missing features");
    };
    for works in ["LLVM", "find", "split", "reading or writing files"] {
        assert!(!missing.contains(works), "`{works}` works now");
    }
}

/// `NaN` ตัวเดียวทำให้ `sort` คืนข้อมูลที่ยังไม่เรียงได้โดยไม่มี error ผู้ใช้จึงต้องรู้ก่อน (`D-052`)
#[test]
fn guide_and_skill_warn_that_nan_breaks_sorting() {
    let skill = read(&repo_root().join("skills/vex/SKILL.md"));
    let guide = |lang: &str| {
        let out =
            run_cmd(Command::new(vex_bin()).args(["guide", "std", &format!("--lang={lang}")]));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (place, text) in [
        ("skill", skill),
        ("guide en", guide("en")),
        ("guide th", guide("th")),
    ] {
        assert!(
            text.lines()
                .any(|l| l.contains("`std/slices`:") && l.contains("NaN")),
            "{place} does not warn about NaN"
        );
    }
}

/// ข้อจำกัดของ `std/fs` ที่ผู้เขียนโค้ดต้องรู้ก่อนใช้ (`D-056`, `D-059`)
#[test]
fn guide_and_skill_teach_std_fs() {
    let guide = |topic: &str, lang: &str| {
        let out =
            run_cmd(Command::new(vex_bin()).args(["guide", topic, &format!("--lang={lang}")]));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let places = [
        ("skill", read(&repo_root().join("skills/vex/SKILL.md"))),
        ("guide en", guide("std", "en")),
        ("guide th", guide("std", "th")),
    ];
    for (place, text) in &places {
        let Some(line) = text.lines().find(|l| l.contains("`std/fs`:")) else {
            panic!("{place} has no line for `std/fs`");
        };
        for need in [
            "`read_file(",
            "`write_file(",
            "`exists(",
            "`append_file(",
            "`read_dir(",
            "`is_dir(",
            "`create_dir(",
            "`remove_file(",
            "`remove_dir(",
            "`rename(",
            "`Ok(false)`",
            "file too large",
            "atomic",
            "`fs`",
        ] {
            assert!(line.contains(need), "{place} does not mention {need}");
        }
    }
    let topics: Vec<&str> = known_guide_topics()
        .iter()
        .copied()
        .filter(|t| guide(t, "en").contains("capabilities = [\"unsafe\""))
        .collect();
    assert!(!topics.is_empty(), "no topic lists the capabilities");
    for lang in ["en", "th"] {
        for topic in &topics {
            let text = guide(topic, lang);
            assert!(text.contains("\"fs\""), "guide {topic} {lang}: {text}");
        }
    }
}

#[test]
fn guide_and_skill_teach_append_str() {
    let guide = |lang: &str| {
        let out =
            run_cmd(Command::new(vex_bin()).args(["guide", "std", &format!("--lang={lang}")]));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let places = [
        ("skill", read(&repo_root().join("skills/vex/SKILL.md"))),
        ("guide en", guide("en")),
        ("guide th", guide("th")),
    ];
    for (place, text) in &places {
        let Some(line) = text.lines().find(|l| l.contains("`v.append_str(")) else {
            panic!("{place} has no line for `append_str`");
        };
        for need in ["Vec[u8]", "arena_str", "append_str(65)", "push(65)"] {
            assert!(line.contains(need), "{place} does not mention {need}");
        }
        for module in ["`std/fs`:", "from_utf8("] {
            let takes_vec = text
                .lines()
                .any(|l| l.contains(module) && l.contains("Vec[u8]"));
            assert!(takes_vec, "{place}: {module} does not mention Vec[u8]");
        }
        assert!(
            !text.contains("growable string builders"),
            "{place} still says there is no string builder"
        );
    }
}
