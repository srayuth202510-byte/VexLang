#![forbid(unsafe_code)]
//! Parser แบบ zero-dep สำหรับ `vex.toml`, SHA-256 (FIPS 180-4) และ canonical `vex.lock` (`D-019`)

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use vex_diag::{Diagnostic, Severity, Span};

/// รายชื่อ capability ที่อนุญาตใน `vex.toml` (`D-019`)
pub const ALLOWED_CAPABILITIES: &[&str] = &["unsafe", "ffi", "os", "net", "clock", "fs", "process"];

/// ข้อมูล manifest ที่ผ่านการตรวจจาก `vex.toml`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub root_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub raw_bytes: Vec<u8>,
    pub name: String,
    pub version: String,
    pub edition: Option<String>,
    pub capabilities: BTreeSet<String>,
    pub dependencies: BTreeMap<String, PathBuf>,
}

/// สร้าง `Box<Diagnostic>` ระดับ Error สำหรับข้อผิดพลาดการอ่าน/ตรวจ `vex.toml` และ `vex.lock`
fn manifest_err(
    code: &'static str,
    kind: &'static str,
    span: Option<Span>,
    message_en: impl Into<String>,
    message_th: impl Into<String>,
) -> Box<Diagnostic> {
    Box::new(Diagnostic {
        code,
        kind,
        severity: Severity::Error,
        span,
        message_en: message_en.into(),
        message_th: message_th.into(),
        suggested_edits: Vec::new(),
    })
}

/// ค้นหาไฟล์ `vex.toml` จากโฟลเดอร์ของ `start_path` ไล่ขึ้นไปยัง ancestor
pub fn discover_manifest(start_path: &Path) -> Option<PathBuf> {
    let start_dir = if start_path.is_dir() {
        start_path
    } else if let Some(parent) = start_path.parent() {
        if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        }
    } else {
        Path::new(".")
    };

    let abs_dir = if start_dir.is_absolute() {
        start_dir.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(start_dir)
    };

    for dir in abs_dir.ancestors() {
        let candidate = dir.join("vex.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// หัวข้อ `[...]` ปัจจุบันระหว่าง parse `vex.toml` ทีละบรรทัด
#[derive(Debug, Clone, PartialEq, Eq)]
enum Section {
    Root,
    Capabilities,
    Dependencies,
    Dependency(String),
}

/// สร้าง `Span` ครอบทั้งบรรทัดสำหรับชี้ตำแหน่ง error ใน manifest
fn line_span(file: &str, line_no: usize, line_start: usize, line_len: usize) -> Span {
    Span {
        file: file.to_string(),
        line: line_no as u32,
        col: 1,
        byte_start: line_start,
        byte_end: line_start + line_len,
    }
}

/// ตัด comment หลังเครื่องหมาย `#` ออก โดยละเว้น `#` ที่อยู่ภายในสตริง
fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

/// อ่านค่าสตริงแบบ double-quoted พร้อมถอด escape sequence ที่รองรับ (`\"`, `\\`, `\n`, `\r`, `\t`)
/// กลับด้านของ [`parse_quoted_string`]: ชื่อที่มี `"` หรือขึ้นบรรทัดใหม่ต้องไม่เพิ่มคีย์ใน `vex.lock` (`BUG-064`)
fn escape_quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn parse_quoted_string(raw: &str, file: &str, span: &Span) -> Result<String, Box<Diagnostic>> {
    let s = raw.trim();
    if s.len() < 2 || !s.starts_with('"') || !s.ends_with('"') {
        return Err(manifest_err(
            "E0240",
            "invalid_manifest",
            Some(span.clone()),
            format!("expected double-quoted string in `{file}`, found `{s}`"),
            format!("คาดว่าพบสตริงในเครื่องหมายคำพูดคู่ใน `{file}` แต่พบ `{s}`"),
        ));
    }
    let inner = &s[1..s.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span.clone()),
                        format!("unsupported escape `\\{other}` in string"),
                        format!("ไม่รองรับ escape `\\{other}` ในสตริง"),
                    ));
                }
                None => {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span.clone()),
                        "unterminated escape sequence in string",
                        "ลำดับ escape ในสตริงไม่สมบูรณ์",
                    ));
                }
            }
        } else if ch == '"' {
            return Err(manifest_err(
                "E0240",
                "invalid_manifest",
                Some(span.clone()),
                "unexpected quote inside string value",
                "พบเครื่องหมายคำพูดคู่กลางสตริง",
            ));
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

/// อ่านอาร์เรย์ของสตริง `[ "...", "..." ]` แบบ fail-closed
fn parse_string_array(raw: &str, file: &str, span: &Span) -> Result<Vec<String>, Box<Diagnostic>> {
    let s = raw.trim();
    if s.len() < 2 || !s.starts_with('[') || !s.ends_with(']') {
        return Err(manifest_err(
            "E0240",
            "invalid_manifest",
            Some(span.clone()),
            format!("expected string array `[...]` in `{file}`, found `{s}`"),
            format!("คาดว่าพบอาร์เรย์สตริง `[...]` ใน `{file}` แต่พบ `{s}`"),
        ));
    }
    let inner = s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (idx, ch) in inner.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == ',' {
            let elem = inner[start..idx].trim();
            if elem.is_empty() {
                return Err(manifest_err(
                    "E0240",
                    "invalid_manifest",
                    Some(span.clone()),
                    "empty element in array",
                    "พบสมาชิกว่างในอาร์เรย์",
                ));
            }
            items.push(parse_quoted_string(elem, file, span)?);
            start = idx + 1;
        }
    }
    if in_str {
        return Err(manifest_err(
            "E0240",
            "invalid_manifest",
            Some(span.clone()),
            "unterminated string inside array",
            "พบสตริงที่ยังไม่ปิดภายในอาร์เรย์",
        ));
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        items.push(parse_quoted_string(tail, file, span)?);
    }
    Ok(items)
}

/// อ่านตาราง inline `{ path = "..." }` ของ dependency โดยไม่อนุญาตคีย์อื่น
fn parse_dep_inline_table(raw: &str, file: &str, span: &Span) -> Result<String, Box<Diagnostic>> {
    let s = raw.trim();
    if s.len() < 2 || !s.starts_with('{') || !s.ends_with('}') {
        return Err(manifest_err(
            "E0240",
            "invalid_manifest",
            Some(span.clone()),
            format!("expected dependency inline table `{{ path = \"...\" }}`, found `{s}`"),
            format!("คาดว่าพบตาราง dependency `{{ path = \"...\" }}` แต่พบ `{s}`"),
        ));
    }
    let inner = s[1..s.len() - 1].trim();
    let Some((k, v)) = inner.split_once('=') else {
        return Err(manifest_err(
            "E0240",
            "invalid_manifest",
            Some(span.clone()),
            "dependency inline table must contain `path = \"...\"`",
            "ตาราง dependency ต้องระบุ `path = \"...\"`",
        ));
    };
    let key = k.trim();
    if key != "path" {
        return Err(manifest_err(
            "E0240",
            "invalid_manifest",
            Some(span.clone()),
            format!("unknown key `{key}` in dependency table (only `path` is supported)"),
            format!("ไม่รู้จักคีย์ `{key}` ในตาราง dependency (รองรับเฉพาะ `path`)"),
        ));
    }
    let val = v.trim();
    if val.contains(',') {
        return Err(manifest_err(
            "E0240",
            "invalid_manifest",
            Some(span.clone()),
            "unexpected extra keys in dependency table (only `path` is supported)",
            "พบคีย์เกินมาในตาราง dependency (รองรับเฉพาะ `path`)",
        ));
    }
    parse_quoted_string(val, file, span)
}

/// ตรวจว่าชื่อคีย์ใน `vex.toml` มีเฉพาะ `[A-Za-z0-9_-]` และไม่ว่าง
fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// ตรวจรายชื่อ capability กับ `ALLOWED_CAPABILITIES` ก่อนเพิ่มลงชุดสิทธิ์ที่อนุญาต (`E0240`)
fn validate_and_insert_caps(
    caps: Vec<String>,
    out: &mut BTreeSet<String>,
    span: &Span,
) -> Result<(), Box<Diagnostic>> {
    for cap in caps {
        if !ALLOWED_CAPABILITIES.contains(&cap.as_str()) {
            return Err(manifest_err(
                "E0240",
                "unknown_capability",
                Some(span.clone()),
                format!(
                    "unknown capability `{cap}` (allowed: {})",
                    ALLOWED_CAPABILITIES.join(", ")
                ),
                format!(
                    "ไม่รู้จัก capability `{cap}` (ค่าที่อนุญาต: {})",
                    ALLOWED_CAPABILITIES.join(", ")
                ),
            ));
        }
        out.insert(cap);
    }
    Ok(())
}

/// อ่านและตรวจสอบไฟล์ `vex.toml` แบบ fail-closed (`E0240`)
pub fn parse_manifest(path: &Path) -> Result<Manifest, Box<Diagnostic>> {
    let display = path.to_string_lossy().to_string();
    let raw_bytes = std::fs::read(path).map_err(|err| {
        manifest_err(
            "E0003",
            "file_io_error",
            None,
            format!("failed to read `{display}`: {err}"),
            format!("อ่านไฟล์ `{display}` ไม่สำเร็จ: {err}"),
        )
    })?;
    let text = std::str::from_utf8(&raw_bytes).map_err(|err| {
        manifest_err(
            "E0240",
            "invalid_manifest",
            Some(Span::point(&display, 1, 1, 0)),
            format!("`{display}` is not valid UTF-8: {err}"),
            format!("ไฟล์ `{display}` ไม่ใช่ UTF-8 ที่ถูกต้อง: {err}"),
        )
    })?;

    let root_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let mut section = Section::Root;
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut edition: Option<String> = None;
    let mut saw_caps = false;
    let mut capabilities = BTreeSet::new();
    let mut raw_deps: BTreeMap<String, (String, Span)> = BTreeMap::new();
    let mut seen_sections: BTreeSet<String> = BTreeSet::new();

    let mut byte_offset = 0usize;
    for (idx, raw_line) in text.split('\n').enumerate() {
        let line_no = idx + 1;
        let line_len = raw_line.len();
        let span = line_span(&display, line_no, byte_offset, line_len);
        byte_offset += line_len + 1;

        let line = strip_comment(raw_line.trim_end_matches('\r')).trim();
        if line.is_empty() {
            continue;
        }

        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(manifest_err(
                    "E0240",
                    "invalid_manifest",
                    Some(span),
                    "unterminated section header in `vex.toml`",
                    "หัวข้อ section ใน `vex.toml` ยังไม่ปิดด้วย `]`",
                ));
            }
            let header = line[1..line.len() - 1].trim();
            if header == "capabilities" {
                if !seen_sections.insert(header.to_string()) {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span),
                        "duplicate `[capabilities]` section",
                        "พบ section `[capabilities]` ซ้ำ",
                    ));
                }
                section = Section::Capabilities;
            } else if header == "dependencies" {
                if !seen_sections.insert(header.to_string()) {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span),
                        "duplicate `[dependencies]` section",
                        "พบ section `[dependencies]` ซ้ำ",
                    ));
                }
                section = Section::Dependencies;
            } else if let Some(dep_name) = header.strip_prefix("dependencies.") {
                if !is_valid_key(dep_name) {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span),
                        format!("invalid dependency section name `{header}`"),
                        format!("ชื่อ section dependency `{header}` ไม่ถูกต้อง"),
                    ));
                }
                if !seen_sections.insert(header.to_string()) {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span),
                        format!("duplicate `[{header}]` section"),
                        format!("พบ section `[{header}]` ซ้ำ"),
                    ));
                }
                section = Section::Dependency(dep_name.to_string());
            } else {
                return Err(manifest_err(
                    "E0240",
                    "invalid_manifest",
                    Some(span),
                    format!("unknown section `[{header}]` in `vex.toml`"),
                    format!("ไม่รู้จัก section `[{header}]` ใน `vex.toml`"),
                ));
            }
            continue;
        }

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(manifest_err(
                "E0240",
                "invalid_manifest",
                Some(span),
                format!("expected `key = value` in `vex.toml`, found `{line}`"),
                format!("คาดว่าพบ `key = value` ใน `vex.toml` แต่พบ `{line}`"),
            ));
        };
        let key = raw_key.trim();
        let val = raw_val.trim();
        if !is_valid_key(key) {
            return Err(manifest_err(
                "E0240",
                "invalid_manifest",
                Some(span),
                format!("invalid key `{key}` in `vex.toml`"),
                format!("ชื่อคีย์ `{key}` ใน `vex.toml` ไม่ถูกต้อง"),
            ));
        }

        match &section {
            Section::Root => match key {
                "name" => {
                    if name.is_some() {
                        return Err(manifest_err(
                            "E0240",
                            "invalid_manifest",
                            Some(span),
                            "duplicate key `name`",
                            "พบคีย์ `name` ซ้ำ",
                        ));
                    }
                    name = Some(parse_quoted_string(val, &display, &span)?);
                }
                "version" => {
                    if version.is_some() {
                        return Err(manifest_err(
                            "E0240",
                            "invalid_manifest",
                            Some(span),
                            "duplicate key `version`",
                            "พบคีย์ `version` ซ้ำ",
                        ));
                    }
                    version = Some(parse_quoted_string(val, &display, &span)?);
                }
                "edition" => {
                    if edition.is_some() {
                        return Err(manifest_err(
                            "E0240",
                            "invalid_manifest",
                            Some(span),
                            "duplicate key `edition`",
                            "พบคีย์ `edition` ซ้ำ",
                        ));
                    }
                    edition = Some(parse_quoted_string(val, &display, &span)?);
                }
                "capabilities" => {
                    if saw_caps {
                        return Err(manifest_err(
                            "E0240",
                            "invalid_manifest",
                            Some(span),
                            "duplicate `capabilities` declaration",
                            "ประกาศ `capabilities` ซ้ำ",
                        ));
                    }
                    saw_caps = true;
                    let items = parse_string_array(val, &display, &span)?;
                    validate_and_insert_caps(items, &mut capabilities, &span)?;
                }
                other => {
                    return Err(manifest_err(
                        "E0240",
                        "unknown_manifest_key",
                        Some(span),
                        format!("unknown key `{other}` in `vex.toml`"),
                        format!("ไม่รู้จักคีย์ `{other}` ใน `vex.toml`"),
                    ));
                }
            },
            Section::Capabilities => {
                if key != "allow" {
                    return Err(manifest_err(
                        "E0240",
                        "unknown_manifest_key",
                        Some(span),
                        format!("unknown key `{key}` in `[capabilities]` (expected `allow`)"),
                        format!("ไม่รู้จักคีย์ `{key}` ใน `[capabilities]` (คาดว่า `allow`)"),
                    ));
                }
                if saw_caps {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span),
                        "duplicate `capabilities` declaration",
                        "ประกาศ `capabilities` ซ้ำ",
                    ));
                }
                saw_caps = true;
                let items = parse_string_array(val, &display, &span)?;
                validate_and_insert_caps(items, &mut capabilities, &span)?;
            }
            Section::Dependencies => {
                if raw_deps.contains_key(key) {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span),
                        format!("duplicate dependency `{key}`"),
                        format!("พบ dependency `{key}` ซ้ำ"),
                    ));
                }
                let dep_path = parse_dep_inline_table(val, &display, &span)?;
                raw_deps.insert(key.to_string(), (dep_path, span));
            }
            Section::Dependency(dep_name) => {
                if key != "path" {
                    return Err(manifest_err(
                        "E0240",
                        "unknown_manifest_key",
                        Some(span),
                        format!(
                            "unknown key `{key}` in `[dependencies.{dep_name}]` (only `path` is supported)"
                        ),
                        format!(
                            "ไม่รู้จักคีย์ `{key}` ใน `[dependencies.{dep_name}]` (รองรับเฉพาะ `path`)"
                        ),
                    ));
                }
                if raw_deps.contains_key(dep_name) {
                    return Err(manifest_err(
                        "E0240",
                        "invalid_manifest",
                        Some(span),
                        format!("duplicate dependency `{dep_name}`"),
                        format!("พบ dependency `{dep_name}` ซ้ำ"),
                    ));
                }
                let dep_path = parse_quoted_string(val, &display, &span)?;
                raw_deps.insert(dep_name.clone(), (dep_path, span));
            }
        }
    }

    let Some(name) = name.filter(|s| !s.trim().is_empty()) else {
        return Err(manifest_err(
            "E0240",
            "missing_manifest_field",
            Some(Span::point(&display, 1, 1, 0)),
            "`vex.toml` must declare a non-empty `name`",
            "`vex.toml` ต้องระบุคีย์ `name` ที่ไม่ว่าง",
        ));
    };
    let Some(version) = version.filter(|s| !s.trim().is_empty()) else {
        return Err(manifest_err(
            "E0240",
            "missing_manifest_field",
            Some(Span::point(&display, 1, 1, 0)),
            "`vex.toml` must declare a non-empty `version`",
            "`vex.toml` ต้องระบุคีย์ `version` ที่ไม่ว่าง",
        ));
    };

    let mut dependencies = BTreeMap::new();
    for (dep_name, (rel, span)) in raw_deps {
        let joined = root_dir.join(&rel);
        if !joined.exists() {
            return Err(manifest_err(
                "E0240",
                "missing_dependency_path",
                Some(span),
                format!("dependency `{dep_name}` path `{rel}` does not exist"),
                format!("ไม่พบ path `{rel}` ของ dependency `{dep_name}`"),
            ));
        }
        dependencies.insert(dep_name, joined);
    }

    Ok(Manifest {
        root_dir,
        manifest_path: path.to_path_buf(),
        raw_bytes,
        name,
        version,
        edition,
        capabilities,
        dependencies,
    })
}

/// เก็บไฟล์ทั้งหมดของ dependency เพื่อคำนวณ digest ใน `vex.lock`
///
/// `ancestors` คือ canonical path ของโฟลเดอร์ที่กำลังเดินอยู่ตั้งแต่ราก ใช้จับ symlink ที่วนกลับหรือชี้ออกนอกราก (`BUG-021`)
fn collect_dep_files(
    base: &Path,
    current: &Path,
    ancestors: &mut Vec<PathBuf>,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), std::io::Error> {
    if current.is_file() {
        let rel = if base == current {
            current
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            current
                .strip_prefix(base)
                .map(|p| {
                    p.components()
                        .map(|c| c.as_os_str().to_string_lossy().to_string())
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_default()
        };
        out.push((rel, current.to_path_buf()));
        return Ok(());
    }
    let canonical = std::fs::canonicalize(current)?;
    let problem = if ancestors.contains(&canonical) {
        Some("directory symlink loop")
    } else if ancestors
        .first()
        .is_some_and(|root| !canonical.starts_with(root))
    {
        Some("directory symlink points outside the dependency root")
    } else {
        None
    };
    if let Some(problem) = problem {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{problem}: `{}`", current.display()),
        ));
    }
    ancestors.push(canonical);
    for entry in std::fs::read_dir(current)? {
        let entry = entry?;
        let p = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if p.is_dir() && (name_str == "target" || name_str.starts_with('.')) {
            continue;
        }
        collect_dep_files(base, &p, ancestors, out)?;
    }
    let _ = ancestors.pop();
    Ok(())
}

/// สร้างเนื้อหา `vex.lock` แบบ canonical deterministic (`D-019`)
pub fn compute_lock_content(manifest: &Manifest) -> Result<String, Box<Diagnostic>> {
    let manifest_sha = sha256_hex(&manifest.raw_bytes);
    let mut lines = vec![
        "version = 1".to_string(),
        format!("package = \"{}\"", escape_quoted(&manifest.name)),
        format!("manifest_sha256 = \"{manifest_sha}\""),
    ];

    for (dep_name, dep_path) in &manifest.dependencies {
        let mut files = Vec::new();
        collect_dep_files(dep_path, dep_path, &mut Vec::new(), &mut files).map_err(|err| {
            manifest_err(
                "E0003",
                "file_io_error",
                None,
                format!("failed to scan dependency `{dep_name}`: {err}"),
                format!("สแกนไฟล์ dependency `{dep_name}` ไม่สำเร็จ: {err}"),
            )
        })?;
        files.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

        let mut tree_buf = String::new();
        let root = std::fs::canonicalize(dep_path).ok();
        for (rel, full_path) in &files {
            // ไฟล์อาจเป็น symlink เนื้อหานอก dependency ต้องไม่ถูกนับเป็นของ dependency (`BUG-055`)
            if let (Some(root), Ok(real)) = (&root, std::fs::canonicalize(full_path))
                && !real.starts_with(root)
            {
                return Err(manifest_err(
                    "E0201",
                    "dependency_escape",
                    None,
                    format!(
                        "file symlink points outside the dependency root: `{}`",
                        full_path.display()
                    ),
                    format!(
                        "symlink ของไฟล์ชี้ออกนอกโฟลเดอร์ของ dependency: `{}`",
                        full_path.display()
                    ),
                ));
            }
            let bytes = std::fs::read(full_path).map_err(|err| {
                manifest_err(
                    "E0003",
                    "file_io_error",
                    None,
                    format!("failed to read `{}`: {err}", full_path.display()),
                    format!("อ่านไฟล์ `{}` ไม่สำเร็จ: {err}", full_path.display()),
                )
            })?;
            tree_buf.push_str(rel);
            tree_buf.push('\0');
            tree_buf.push_str(&sha256_hex(&bytes));
            tree_buf.push('\n');
        }
        let tree_sha = sha256_hex(tree_buf.as_bytes());
        lines.push(format!(
            "dependency = \"{dep_name} {tree_sha} {}\"",
            files.len()
        ));
    }

    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

/// ตรวจสอบหรืออัปเดต `vex.lock` (`--locked` fail-closed ด้วย `E0241` โดยไม่เขียนไฟล์)
pub fn sync_or_verify_lock(manifest: &Manifest, locked: bool) -> Result<(), Box<Diagnostic>> {
    let expected = compute_lock_content(manifest)?;
    let lock_path = manifest.root_dir.join("vex.lock");
    let display = lock_path.to_string_lossy().to_string();

    if locked {
        if !lock_path.exists() {
            return Err(manifest_err(
                "E0241",
                "missing_lockfile",
                None,
                format!("`{display}` is missing (required by `--locked`)"),
                format!("ไม่พบไฟล์ `{display}` (จำเป็นเมื่อระบุ `--locked`)"),
            ));
        }
        let existing = std::fs::read(&lock_path).map_err(|err| {
            manifest_err(
                "E0003",
                "file_io_error",
                None,
                format!("failed to read `{display}`: {err}"),
                format!("อ่านไฟล์ `{display}` ไม่สำเร็จ: {err}"),
            )
        })?;
        if existing != expected.as_bytes() {
            return Err(manifest_err(
                "E0241",
                "lockfile_mismatch",
                None,
                format!(
                    "`{display}` is out of sync with `vex.toml` or dependency sources (`--locked`)"
                ),
                format!("ไฟล์ `{display}` ไม่ตรงกับ `vex.toml` หรือซอร์สของ dependency (`--locked`)"),
            ));
        }
        return Ok(());
    }

    if let Ok(existing) = std::fs::read(&lock_path)
        && existing == expected.as_bytes()
    {
        return Ok(());
    }
    std::fs::write(&lock_path, expected.as_bytes()).map_err(|err| {
        manifest_err(
            "E0003",
            "file_io_error",
            None,
            format!("failed to write `{display}`: {err}"),
            format!("เขียนไฟล์ `{display}` ไม่สำเร็จ: {err}"),
        )
    })?;
    Ok(())
}

/// สร้าง error `E0241` เมื่อระบุ `--locked` แต่ไม่พบ `vex.toml`
pub fn missing_manifest_for_locked() -> Box<Diagnostic> {
    manifest_err(
        "E0241",
        "missing_lockfile",
        None,
        "`--locked` requires a `vex.toml` manifest and matching `vex.lock`",
        "การใช้ `--locked` ต้องมีไฟล์ `vex.toml` และ `vex.lock` ที่ตรงกัน",
    )
}

/// ค่า SHA-256 (FIPS 180-4) แบบ pure safe Rust คืนข้อความ hex ตัวพิมพ์เล็ก 64 ตัวอักษร
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for (i, slot) in w[..16].iter_mut().enumerate() {
            let base = i * 4;
            *slot = u32::from_be_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn parses_valid_manifest_and_rejects_invalid() {
        let dir = std::env::temp_dir().join(format!("vex_manifest_test_{}", std::process::id()));
        let dep = dir.join("dep");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dep).unwrap();
        std::fs::write(dep.join("dep.vex"), "package dep\n").unwrap();

        let toml = dir.join("vex.toml");
        std::fs::write(
            &toml,
            "name = \"demo\"\nversion = \"0.1.0\"\nedition = \"phase3\"\ncapabilities = [\"ffi\"]\n[dependencies]\ndep = { path = \"dep\" }\n",
        )
        .unwrap();
        let m = parse_manifest(&toml).unwrap();
        assert_eq!(m.name, "demo");
        assert!(m.capabilities.contains("ffi"));
        assert!(m.dependencies.contains_key("dep"));

        // Lock round-trip + mismatch detection
        sync_or_verify_lock(&m, false).unwrap();
        sync_or_verify_lock(&m, true).unwrap();
        std::fs::write(dep.join("dep.vex"), "package dep\n// modified\n").unwrap();
        let err = sync_or_verify_lock(&m, true).unwrap_err();
        assert_eq!(err.code, "E0241");

        // Unknown capability -> E0240
        std::fs::write(
            &toml,
            "name = \"demo\"\nversion = \"0.1.0\"\ncapabilities = [\"quantum\"]\n",
        )
        .unwrap();
        assert_eq!(parse_manifest(&toml).unwrap_err().code, "E0240");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
