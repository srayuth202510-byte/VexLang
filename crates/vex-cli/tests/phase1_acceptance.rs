//! Acceptance test suite สำหรับ Phase 1 MVP (`docs/spec/01-mvp.md` §6.4)
//!
//! ทดสอบครบทั้ง 6 golden programs ใน `tests/spec/` (ทั้ง `vex run` JIT และ `vex build` AOT)
//! และ 7 negative programs ใน `tests/compile_fail/` (ทั้ง `--format=text --lang=th` และ `--format=json --lang=en|th`)

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

/// Strict recursive-descent JSON syntax validator (ไม่พึ่ง crate ภายนอก)
fn is_valid_json(input: &str) -> bool {
    struct Parser<'a> {
        bytes: &'a [u8],
        pos: usize,
    }
    impl<'a> Parser<'a> {
        fn ws(&mut self) {
            while let Some(&b) = self.bytes.get(self.pos) {
                if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        fn parse_value(&mut self) -> bool {
            self.ws();
            match self.bytes.get(self.pos) {
                Some(b'{') => self.parse_object(),
                Some(b'[') => self.parse_array(),
                Some(b'"') => self.parse_string(),
                Some(b't') => self.consume(b"true"),
                Some(b'f') => self.consume(b"false"),
                Some(b'n') => self.consume(b"null"),
                Some(b'-' | b'0'..=b'9') => self.parse_number(),
                _ => false,
            }
        }
        fn consume(&mut self, lit: &[u8]) -> bool {
            if self.bytes[self.pos..].starts_with(lit) {
                self.pos += lit.len();
                true
            } else {
                false
            }
        }
        fn parse_string(&mut self) -> bool {
            if self.bytes.get(self.pos) != Some(&b'"') {
                return false;
            }
            self.pos += 1;
            while let Some(&b) = self.bytes.get(self.pos) {
                self.pos += 1;
                match b {
                    b'"' => return true,
                    b'\\' => match self.bytes.get(self.pos) {
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {
                            self.pos += 1;
                        }
                        Some(b'u') => {
                            self.pos += 1;
                            for _ in 0..4 {
                                match self.bytes.get(self.pos) {
                                    Some(b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F') => {
                                        self.pos += 1;
                                    }
                                    _ => return false,
                                }
                            }
                        }
                        _ => return false,
                    },
                    0..=0x1f => return false,
                    _ => {}
                }
            }
            false
        }
        fn parse_number(&mut self) -> bool {
            if self.bytes.get(self.pos) == Some(&b'-') {
                self.pos += 1;
            }
            let start = self.pos;
            while let Some(&b) = self.bytes.get(self.pos) {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.pos == start {
                return false;
            }
            if self.bytes.get(self.pos) == Some(&b'.') {
                self.pos += 1;
                let frac_start = self.pos;
                while let Some(&b) = self.bytes.get(self.pos) {
                    if b.is_ascii_digit() {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.pos == frac_start {
                    return false;
                }
            }
            if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                let exp_start = self.pos;
                while let Some(&b) = self.bytes.get(self.pos) {
                    if b.is_ascii_digit() {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.pos == exp_start {
                    return false;
                }
            }
            true
        }
        fn parse_array(&mut self) -> bool {
            self.pos += 1;
            self.ws();
            if self.bytes.get(self.pos) == Some(&b']') {
                self.pos += 1;
                return true;
            }
            loop {
                if !self.parse_value() {
                    return false;
                }
                self.ws();
                match self.bytes.get(self.pos) {
                    Some(b',') => self.pos += 1,
                    Some(b']') => {
                        self.pos += 1;
                        return true;
                    }
                    _ => return false,
                }
            }
        }
        fn parse_object(&mut self) -> bool {
            self.pos += 1;
            self.ws();
            if self.bytes.get(self.pos) == Some(&b'}') {
                self.pos += 1;
                return true;
            }
            loop {
                self.ws();
                if !self.parse_string() {
                    return false;
                }
                self.ws();
                if self.bytes.get(self.pos) != Some(&b':') {
                    return false;
                }
                self.pos += 1;
                if !self.parse_value() {
                    return false;
                }
                self.ws();
                match self.bytes.get(self.pos) {
                    Some(b',') => self.pos += 1,
                    Some(b'}') => {
                        self.pos += 1;
                        return true;
                    }
                    _ => return false,
                }
            }
        }
    }

    let mut p = Parser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    if !p.parse_value() {
        return false;
    }
    p.ws();
    p.pos == p.bytes.len()
}

fn extract_u64_field(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle)? + needle.len();
    let rest = &json[start..];
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    rest[..digits_len].parse::<u64>().ok()
}

fn run_golden_case(rel: &str, expected_stdout: &str, expected_stderr_substr: Option<&str>) {
    let path = repo_root().join(rel);
    let p_str = path_str(&path);

    // 1) vex check --format=json
    let check_out = run_cmd(Command::new(vex_bin()).args(["check", p_str, "--format=json"]));
    assert_eq!(
        check_out.status.code(),
        Some(0),
        "vex check failed for {rel}: stderr={}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&check_out.stdout).trim(),
        "{\"ok\":true,\"diagnostics\":[]}"
    );

    // 2) vex run (JIT)
    let run_out = run_cmd(Command::new(vex_bin()).args(["run", p_str]));
    assert_eq!(
        run_out.status.code(),
        Some(0),
        "vex run failed for {rel}: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_out.stdout), expected_stdout);
    if let Some(needle) = expected_stderr_substr {
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stderr.contains(needle),
            "JIT stderr for {rel} missing `{needle}`: {stderr}"
        );
    }

    // 3) vex build (AOT native executable) + execute
    let Some(bin_name) = Path::new(rel).file_stem().and_then(|s| s.to_str()) else {
        panic!("missing file stem for {rel}");
    };
    let out_bin =
        std::env::temp_dir().join(format!("vex_accept_{}_{bin_name}", std::process::id()));
    let _ = std::fs::remove_file(&out_bin);
    let build_out =
        run_cmd(Command::new(vex_bin()).args(["build", p_str, "-o", path_str(&out_bin)]));
    assert_eq!(
        build_out.status.code(),
        Some(0),
        "vex build failed for {rel}: stderr={}",
        String::from_utf8_lossy(&build_out.stderr)
    );

    let bin_run = run_cmd(&mut Command::new(&out_bin));
    let _ = std::fs::remove_file(&out_bin);
    assert_eq!(
        bin_run.status.code(),
        Some(0),
        "native binary failed for {rel}: stderr={}",
        String::from_utf8_lossy(&bin_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&bin_run.stdout), expected_stdout);
    if let Some(needle) = expected_stderr_substr {
        let stderr = String::from_utf8_lossy(&bin_run.stderr);
        assert!(
            stderr.contains(needle),
            "AOT stderr for {rel} missing `{needle}`: {stderr}"
        );
    }
}

#[test]
fn golden_spec_programs_pass_jit_and_aot() {
    run_golden_case("tests/spec/hello_printf.vex", "Hello from Vex!\n", None);
    run_golden_case(
        "tests/spec/struct_and_math.vex",
        "struct_and_math ok\n",
        None,
    );
    run_golden_case("tests/spec/thai_ident.vex", "thai_ident ok\n", None);
    run_golden_case("tests/spec/unit_literals.vex", "unit_literals ok\n", None);
    run_golden_case(
        "tests/spec/dbg_expr.vex",
        "dbg_expr ok\n",
        Some("dbg_expr.vex:16:12] bump(&count) + 41 = 42 (i64)"),
    );
}

#[test]
fn overflow_panic_reports_real_span_in_jit_and_aot() {
    let path = repo_root().join("tests/spec/overflow_panic.vex");
    let p_str = path_str(&path);

    // JIT text (EN)
    let jit_text =
        run_cmd(Command::new(vex_bin()).args(["run", p_str, "--format=text", "--lang=en"]));
    assert_eq!(jit_text.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&jit_text.stderr);
    assert!(stderr.contains("E0910"), "stderr: {stderr}");
    assert!(stderr.contains("overflow_panic.vex:4:"), "stderr: {stderr}");
    assert!(stderr.contains("(bytes "), "stderr: {stderr}");

    // JIT JSON (TH)
    let jit_json =
        run_cmd(Command::new(vex_bin()).args(["run", p_str, "--format=json", "--lang=th"]));
    assert_eq!(jit_json.status.code(), Some(1));
    let json_s = String::from_utf8_lossy(&jit_json.stdout);
    let json = json_s.trim();
    assert!(is_valid_json(json), "invalid JSON: {json}");
    assert!(json.contains("\"ok\":false"));
    assert!(json.contains("\"code\":\"E0910\""));
    assert_eq!(extract_u64_field(json, "line"), Some(4));

    // AOT native binary
    let out_bin =
        std::env::temp_dir().join(format!("vex_accept_{}_overflow_panic", std::process::id()));
    let _ = std::fs::remove_file(&out_bin);
    let build_out = run_cmd(Command::new(vex_bin()).args([
        "build",
        p_str,
        "-o",
        path_str(&out_bin),
        "--lang=th",
    ]));
    assert_eq!(build_out.status.code(), Some(0));

    let bin_run = run_cmd(&mut Command::new(&out_bin));
    let _ = std::fs::remove_file(&out_bin);
    assert_eq!(bin_run.status.code(), Some(1));
    let aot_stderr = String::from_utf8_lossy(&bin_run.stderr);
    assert!(aot_stderr.contains("E0910"), "aot stderr: {aot_stderr}");
    assert!(
        aot_stderr.contains("overflow_panic.vex:4:"),
        "aot stderr: {aot_stderr}"
    );
    assert!(aot_stderr.contains("(bytes "), "aot stderr: {aot_stderr}");
}

#[test]
fn compile_fail_suite_matches_codes_spans_and_languages() {
    let cases = [
        ("tests/compile_fail/implicit_cast.vex", "E0202", false, true),
        (
            "tests/compile_fail/assign_immutable.vex",
            "E0205",
            false,
            true,
        ),
        ("tests/compile_fail/unsafe_extern.vex", "E0210", false, true),
        (
            "tests/compile_fail/dbg_in_release.vex",
            "E0220",
            true,
            false,
        ),
        ("tests/compile_fail/invalid_utf8.vex", "E0101", false, false),
        (
            "tests/compile_fail/unit_overflow.vex",
            "E0104",
            false,
            false,
        ),
        (
            "tests/compile_fail/reserved_keyword.vex",
            "E0106",
            false,
            false,
        ),
        (
            "tests/compile_fail/const_ptr_field_mut.vex",
            "E0205",
            false,
            false,
        ),
        (
            "tests/compile_fail/const_ptr_launder.vex",
            "E0202",
            false,
            false,
        ),
        (
            "tests/compile_fail/duplicate_var.vex",
            "E0201",
            false,
            false,
        ),
        (
            "tests/compile_fail/nfc_nfd_collision.vex",
            "E0201",
            false,
            false,
        ),
    ];

    for (rel, code, release, expect_suggested_edit) in cases {
        let path = repo_root().join(rel);
        let p_str = path_str(&path);
        let Some(file_name) = Path::new(rel).file_name().and_then(|s| s.to_str()) else {
            panic!("missing file name for {rel}");
        };

        // 1) --format=text --lang=th
        let mut text_cmd = Command::new(vex_bin());
        text_cmd.args(["check", p_str, "--format=text", "--lang=th"]);
        if release {
            text_cmd.arg("--release");
        }
        let text_out = run_cmd(&mut text_cmd);
        assert_eq!(text_out.status.code(), Some(1), "case {rel} text status");
        let stderr = String::from_utf8_lossy(&text_out.stderr);
        assert!(stderr.contains(code), "{rel} text missing {code}: {stderr}");
        assert!(
            stderr.contains(file_name),
            "{rel} text missing filename: {stderr}"
        );
        assert!(
            stderr.contains("(bytes "),
            "{rel} text missing byte span: {stderr}"
        );

        // 2) --format=json --lang=en and --lang=th
        for lang in ["en", "th"] {
            let mut json_cmd = Command::new(vex_bin());
            json_cmd.args(["check", p_str, "--format=json", &format!("--lang={lang}")]);
            if release {
                json_cmd.arg("--release");
            }
            let json_out = run_cmd(&mut json_cmd);
            assert_eq!(
                json_out.status.code(),
                Some(1),
                "case {rel} json ({lang}) status"
            );
            let json_s = String::from_utf8_lossy(&json_out.stdout);
            let json = json_s.trim();
            assert!(
                is_valid_json(json),
                "{rel} ({lang}) emitted invalid JSON: {json}"
            );
            assert!(json.contains("\"ok\":false"), "{rel} ({lang}): {json}");
            assert!(
                json.contains(&format!("\"code\":\"{code}\"")),
                "{rel} ({lang}) missing {code}: {json}"
            );
            assert!(
                json.contains(file_name),
                "{rel} ({lang}) missing file {file_name}: {json}"
            );
            if expect_suggested_edit {
                assert!(
                    json.contains("\"suggested_edits\":[{"),
                    "{rel} ({lang}) expected suggested_edits: {json}"
                );
            }
            let line = extract_u64_field(json, "line").unwrap_or(0);
            let col = extract_u64_field(json, "col").unwrap_or(0);
            let byte_start = extract_u64_field(json, "byte_start").unwrap_or(0);
            let byte_end = extract_u64_field(json, "byte_end").unwrap_or(0);
            assert!(
                line >= 1 && col >= 1,
                "{rel} ({lang}) invalid line/col: {json}"
            );
            assert!(
                byte_end >= byte_start,
                "{rel} ({lang}) invalid byte range: {json}"
            );
        }
    }
}

#[test]
fn vex_explain_supports_en_th_and_json_and_fails_closed_on_unknown() {
    let text_th =
        run_cmd(Command::new(vex_bin()).args(["explain", "E0205", "--format=text", "--lang=th"]));
    assert_eq!(text_th.status.code(), Some(0));
    let text_stdout = String::from_utf8_lossy(&text_th.stdout);
    assert!(text_stdout.contains("[E0205]"), "stdout: {text_stdout}");
    assert!(text_stdout.contains("var"), "stdout: {text_stdout}");

    let json_en =
        run_cmd(Command::new(vex_bin()).args(["explain", "e0210", "--format=json", "--lang=en"]));
    assert_eq!(json_en.status.code(), Some(0));
    let json_s = String::from_utf8_lossy(&json_en.stdout);
    let json = json_s.trim();
    assert!(is_valid_json(json), "invalid JSON: {json}");
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(json.contains("\"command\":\"explain\""), "{json}");
    assert!(json.contains("\"code\":\"E0210\""), "{json}");
    assert!(json.contains("\"bad_example\""), "{json}");
    assert!(json.contains("\"good_example\""), "{json}");

    let unknown =
        run_cmd(Command::new(vex_bin()).args(["explain", "E9999", "--format=json", "--lang=th"]));
    assert_eq!(unknown.status.code(), Some(64));
    let unk_s = String::from_utf8_lossy(&unknown.stdout);
    let unk = unk_s.trim();
    assert!(is_valid_json(unk), "invalid JSON: {unk}");
    assert!(unk.contains("\"ok\":false"), "{unk}");
    assert!(unk.contains("\"code\":\"E0001\""), "{unk}");
}
