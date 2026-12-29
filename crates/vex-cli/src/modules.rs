#![forbid(unsafe_code)]
//! Filesystem module resolver และ circular import detector (`E0230`) (`D-018`)

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use vex_diag::{Diagnostic, Severity};
use vex_lexer::tokenize_bytes;
use vex_parser::{Ast, Unchecked, parse};
use vex_sema::{ModuleUnit, is_builtin_std_module, merge_modules};

use crate::manifest::Manifest;

const EXIT_COMPILE_ERROR: u8 = 1;
const EXIT_SOFTWARE: u8 = 70;

fn mod_err(
    code: &'static str,
    kind: &'static str,
    span: Option<vex_diag::Span>,
    message_en: impl Into<String>,
    message_th: impl Into<String>,
) -> Diagnostic {
    Diagnostic {
        code,
        kind,
        severity: Severity::Error,
        span,
        message_en: message_en.into(),
        message_th: message_th.into(),
        suggested_edits: Vec::new(),
    }
}

fn import_alias(import_path: &str) -> Option<&str> {
    let seg = import_path.rsplit('/').next()?;
    let trimmed = seg.strip_suffix(".vex").unwrap_or(seg);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn resolve_non_std_path(
    current_file: &Path,
    import_path: &str,
    manifest: Option<&Manifest>,
) -> Option<PathBuf> {
    // 1. ตรวจ dependency จาก `vex.toml` ก่อน
    if let Some(m) = manifest {
        let (first, rest) = match import_path.split_once('/') {
            Some((a, b)) => (a, Some(b)),
            None => (import_path, None),
        };
        if let Some(dep_path) = m.dependencies.get(first) {
            if let Some(rest_path) = rest {
                let candidate = if rest_path.ends_with(".vex") {
                    dep_path.join(rest_path)
                } else {
                    dep_path.join(format!("{rest_path}.vex"))
                };
                if candidate.is_file() {
                    return Some(candidate);
                }
            } else if dep_path.is_file() {
                return Some(dep_path.clone());
            } else {
                let candidates = [
                    dep_path.join(format!("{first}.vex")),
                    dep_path.join("lib.vex"),
                    dep_path.join("src").join(format!("{first}.vex")),
                    dep_path.join("src").join("lib.vex"),
                ];
                for c in candidates {
                    if c.is_file() {
                        return Some(c);
                    }
                }
            }
        }
    }

    // 2. resolve แบบ relative กับไฟล์ที่ import
    let parent = current_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let candidate = if import_path.ends_with(".vex") {
        parent.join(import_path)
    } else {
        parent.join(format!("{import_path}.vex"))
    };
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

fn format_cycle_chain(visiting: &[PathBuf], target: &Path) -> String {
    let start = visiting.iter().position(|p| p == target).unwrap_or(0);
    let mut parts: Vec<String> = visiting[start..]
        .iter()
        .map(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string())
        })
        .collect();
    parts.push(
        target
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| target.display().to_string()),
    );
    parts.join(" -> ")
}

struct Loader<'a> {
    manifest: Option<&'a Manifest>,
    visiting: Vec<PathBuf>,
    loaded_ids: BTreeMap<PathBuf, usize>,
    units: Vec<ModuleUnit>,
    next_id: usize,
}

impl<'a> Loader<'a> {
    fn visit(
        &mut self,
        canon_path: PathBuf,
        display_path: &str,
    ) -> Result<usize, (u8, Vec<Diagnostic>)> {
        let id = self.next_id;
        self.next_id += 1;
        self.loaded_ids.insert(canon_path.clone(), id);
        self.visiting.push(canon_path.clone());

        let bytes = std::fs::read(&canon_path).map_err(|err| {
            (
                EXIT_SOFTWARE,
                vec![mod_err(
                    "E0003",
                    "file_io_error",
                    None,
                    format!("failed to read `{display_path}`: {err}"),
                    format!("อ่านไฟล์ `{display_path}` ไม่สำเร็จ: {err}"),
                )],
            )
        })?;
        let tokens =
            tokenize_bytes(display_path, &bytes).map_err(|d| (EXIT_COMPILE_ERROR, vec![*d]))?;
        let ast = parse(display_path, &tokens).map_err(|d| (EXIT_COMPILE_ERROR, vec![*d]))?;

        let mut import_targets = BTreeMap::new();
        let mut seen_aliases = BTreeSet::new();

        for imp in ast.imports() {
            let Some(alias) = import_alias(&imp.path) else {
                return Err((
                    EXIT_COMPILE_ERROR,
                    vec![mod_err(
                        "E0201",
                        "invalid_import",
                        Some(imp.span.clone()),
                        format!("invalid import path `{}`", imp.path),
                        format!("import path `{}` ไม่ถูกต้อง", imp.path),
                    )],
                ));
            };
            if !seen_aliases.insert(alias.to_string()) {
                return Err((
                    EXIT_COMPILE_ERROR,
                    vec![mod_err(
                        "E0201",
                        "duplicate_import",
                        Some(imp.span.clone()),
                        format!("duplicate import alias `{alias}`"),
                        format!("พบชื่อ alias `{alias}` ของ import ซ้ำ"),
                    )],
                ));
            }

            if imp.path.starts_with("std/") {
                if !is_builtin_std_module(&imp.path) {
                    return Err((
                        EXIT_COMPILE_ERROR,
                        vec![mod_err(
                            "E0201",
                            "unknown_import",
                            Some(imp.span.clone()),
                            format!("unknown standard library module `{}`", imp.path),
                            format!("ไม่รู้จักโมดูลมาตรฐาน `{}`", imp.path),
                        )],
                    ));
                }
                continue;
            }

            let Some(target_path) = resolve_non_std_path(&canon_path, &imp.path, self.manifest)
            else {
                return Err((
                    EXIT_COMPILE_ERROR,
                    vec![mod_err(
                        "E0201",
                        "unknown_import",
                        Some(imp.span.clone()),
                        format!("cannot find imported module `{}`", imp.path),
                        format!("ไม่พบโมดูลที่นำเข้า `{}`", imp.path),
                    )],
                ));
            };
            let target_canon = std::fs::canonicalize(&target_path).map_err(|err| {
                (
                    EXIT_SOFTWARE,
                    vec![mod_err(
                        "E0003",
                        "file_io_error",
                        Some(imp.span.clone()),
                        format!("failed to resolve `{}`: {err}", target_path.display()),
                        format!("ไม่สามารถ resolve `{}`: {err}", target_path.display()),
                    )],
                )
            })?;

            if self.visiting.contains(&target_canon) {
                let chain = format_cycle_chain(&self.visiting, &target_canon);
                return Err((
                    EXIT_COMPILE_ERROR,
                    vec![mod_err(
                        "E0230",
                        "circular_import",
                        Some(imp.span.clone()),
                        format!("circular module import detected: {chain}"),
                        format!("พบการ import โมดูลเป็นวงจร: {chain}"),
                    )],
                ));
            }

            let target_id = if let Some(&existing_id) = self.loaded_ids.get(&target_canon) {
                existing_id
            } else {
                let target_display = target_path.to_string_lossy().to_string();
                self.visit(target_canon, &target_display)?
            };
            import_targets.insert(alias.to_string(), target_id);
        }

        let _ = self.visiting.pop();
        self.units.push(ModuleUnit {
            id,
            ast,
            import_targets,
        });
        Ok(id)
    }
}

/// โหลดไฟล์หลักพร้อม dependency ทั้งหมดแบบ DFS และตรวจ circular import (`E0230`)
pub fn load_program_ast(
    entry_path: &Path,
    manifest: Option<&Manifest>,
) -> Result<Ast<Unchecked>, (u8, Vec<Diagnostic>)> {
    let display = entry_path.to_string_lossy().to_string();
    let canon = std::fs::canonicalize(entry_path).map_err(|err| {
        (
            EXIT_SOFTWARE,
            vec![mod_err(
                "E0003",
                "file_io_error",
                None,
                format!("failed to read `{display}`: {err}"),
                format!("อ่านไฟล์ `{display}` ไม่สำเร็จ: {err}"),
            )],
        )
    })?;

    let mut loader = Loader {
        manifest,
        visiting: Vec::new(),
        loaded_ids: BTreeMap::new(),
        units: Vec::new(),
        next_id: 0,
    };
    let _ = loader.visit(canon, &display)?;

    // จัดเรียง units ให้ root (id = 0) มาก่อน และตามด้วย dependency ตามลำดับ deterministic
    loader.units.sort_by_key(|u| u.id);

    if loader.units.len() == 1
        && loader.units[0].import_targets.is_empty()
        && let Some(single) = loader.units.pop()
    {
        return Ok(single.ast);
    }

    merge_modules(&loader.units).map_err(|diags| (EXIT_COMPILE_ERROR, diags))
}
