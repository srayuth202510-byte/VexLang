#![forbid(unsafe_code)]
//! Filesystem module resolver และ circular import detector (`E0230`) (`D-018`)

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use vex_diag::{Diagnostic, Severity};
use vex_lexer::tokenize_bytes;
use vex_parser::{Ast, Unchecked, parse};
use vex_sema::{ModuleUnit, is_builtin_std_module, merge_modules_with_embedded};

use crate::embedded_std;
use crate::manifest::Manifest;

const EXIT_COMPILE_ERROR: u8 = 1;
const EXIT_SOFTWARE: u8 = 70;

/// สร้าง `Diagnostic` ระดับ Error สำหรับข้อผิดพลาดในการ resolve หรือโหลดโมดูล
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

/// ดึงชื่อ alias ของโมดูลจาก segment สุดท้ายของ `import_path` (ตัด `.vex` ออกถ้ามี)
fn import_alias(import_path: &str) -> Option<&str> {
    let seg = import_path.rsplit('/').next()?;
    let trimmed = seg.strip_suffix(".vex").unwrap_or(seg);
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// ตรวจว่า non-`std/` import path ไม่หลุดขอบเขตเดียวกับ `vex.lock` (`BUG-010` / `D-054`)
fn validate_import_path(import_path: &str) -> Result<(), (&'static str, &'static str)> {
    if import_path.is_empty()
        || import_path.starts_with('/')
        || import_path.contains('\\')
        || import_path.contains('\0')
    {
        return Err((
            "invalid import path (must be a clean relative path)",
            "import path ไม่ถูกต้อง (ต้องเป็น relative path ที่ปลอดภัย)",
        ));
    }
    for seg in import_path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err((
                "invalid import path segment (empty, `.`, or `..` is forbidden)",
                "พบ segment ต้องห้ามใน import path (ห้ามว่าง, `.`, หรือ `..`)",
            ));
        }
        if seg == "target" || seg.starts_with('.') {
            return Err((
                "importing from `target/` or hidden directories is forbidden",
                "ไม่อนุญาตให้ import จาก `target/` หรือโฟลเดอร์ที่ซ่อน (ขึ้นต้นด้วย `.`)",
            ));
        }
    }
    Ok(())
}

/// หา canonical path ของ dependency root ที่ครอบคลุมไฟล์ปัจจุบันอยู่ (ถ้ามี)
fn find_containing_dep_root(file: &Path, manifest: Option<&Manifest>) -> Option<PathBuf> {
    let m = manifest?;
    for dep_path in m.dependencies.values() {
        if let Ok(dep_canon) = std::fs::canonicalize(dep_path)
            && dep_canon.is_dir()
            && file.starts_with(&dep_canon)
        {
            return Some(dep_canon);
        }
    }
    None
}

/// โฟลเดอร์ที่โมดูลแบบ relative ต้องอยู่ภายใน: โฟลเดอร์ของ `vex.toml` หรือของไฟล์หลักเมื่อไม่มี manifest
fn project_root(entry: &Path, manifest: Option<&Manifest>) -> PathBuf {
    let declared = manifest.and_then(|m| std::fs::canonicalize(&m.root_dir).ok());
    match declared {
        // ไฟล์หลักที่เป็น symlink อาจอยู่นอกโฟลเดอร์ของ manifest โมดูลของมันอยู่ข้างไฟล์จริง
        Some(root) if entry.starts_with(&root) => root,
        _ => entry.parent().unwrap_or(entry).to_path_buf(),
    }
}

/// ตรวจ path จริงของโมดูลที่ import · dependency แบบไฟล์เดียวหรือ symlink ต้องไม่พาไฟล์ชนิดอื่นมาคอมไพล์ (`BUG-022`)
fn verify_module_path(
    target_canon: &Path,
    dep_root: Option<&Path>,
    project_root: &Path,
) -> Result<(), (&'static str, &'static str)> {
    if target_canon.extension() != Some(std::ffi::OsStr::new("vex")) {
        return Err(("module is not a `.vex` file", "โมดูลไม่ใช่ไฟล์ `.vex`"));
    }
    match dep_root {
        Some(root) => verify_dep_containment(target_canon, root),
        None if target_canon.starts_with(project_root) => Ok(()),
        // มีแต่ symlink ที่พามาถึงตรงนี้ได้ และไฟล์นั้นไม่อยู่ใน `vex.lock` (`BUG-063`)
        None => Err((
            "module is outside the project (only `[dependencies]` may point elsewhere)",
            "โมดูลอยู่นอกโปรเจกต์ (มีแต่ `[dependencies]` ที่ชี้ออกไปได้)",
        )),
    }
}

/// ยืนยันว่าไฟล์โมดูลหลัง canonicalize ยังอยู่ภายในโฟลเดอร์ dependency และไม่เข้า `target/` หรือ hidden dir
fn verify_dep_containment(
    target_canon: &Path,
    dep_root: &Path,
) -> Result<(), (&'static str, &'static str)> {
    let Ok(root_canon) = std::fs::canonicalize(dep_root) else {
        return Err((
            "failed to canonicalize dependency root",
            "ไม่สามารถ canonicalize โฟลเดอร์ dependency ได้",
        ));
    };
    if !root_canon.is_dir() {
        return Ok(());
    }
    let Ok(rel) = target_canon.strip_prefix(&root_canon) else {
        return Err((
            "imported module escapes dependency root directory",
            "โมดูลที่นำเข้าหลุดออกนอกขอบเขตโฟลเดอร์ dependency",
        ));
    };
    for comp in rel.components() {
        if let Component::Normal(seg) = comp {
            let s = seg.to_string_lossy();
            if s == "target" || s.starts_with('.') {
                return Err((
                    "imported module resolves into `target/` or a hidden directory inside dependency",
                    "โมดูลที่นำเข้าชี้เข้าไปใน `target/` หรือโฟลเดอร์ซ่อนภายใน dependency",
                ));
            }
        }
    }
    Ok(())
}

/// ค้นหาไฟล์โมดูลที่ไม่ใช่ `std/*` จาก dependency ใน `vex.toml` ก่อน แล้วจึงหาแบบ relative กับไฟล์ปัจจุบัน
fn resolve_non_std_path(
    current_file: &Path,
    import_path: &str,
    manifest: Option<&Manifest>,
) -> Option<(PathBuf, Option<PathBuf>)> {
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
                    return Some((candidate, Some(dep_path.clone())));
                }
            } else if dep_path.is_file() {
                return Some((dep_path.clone(), Some(dep_path.clone())));
            } else {
                let candidates = [
                    dep_path.join(format!("{first}.vex")),
                    dep_path.join("lib.vex"),
                    dep_path.join("src").join(format!("{first}.vex")),
                    dep_path.join("src").join("lib.vex"),
                ];
                for c in candidates {
                    if c.is_file() {
                        return Some((c, Some(dep_path.clone())));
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
        let containing_dep = find_containing_dep_root(current_file, manifest);
        Some((candidate, containing_dep))
    } else {
        None
    }
}

/// จัดข้อความแสดงห่วงโซ่การ import เป็นวงจร (เช่น `a.vex -> b.vex -> a.vex`) สำหรับ `E0230`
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

/// อ่านและ parse โมดูลจากซอร์สที่ฝังไว้ หรือจากดิสก์เมื่อเป็น `None`
fn parse_module(
    path: &Path,
    display_path: &str,
    embedded: Option<&'static str>,
) -> Result<Ast<Unchecked>, (u8, Vec<Diagnostic>)> {
    let bytes = match embedded {
        Some(src) => src.as_bytes().to_vec(),
        None => std::fs::read(path).map_err(|err| {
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
        })?,
    };
    let tokens =
        tokenize_bytes(display_path, &bytes).map_err(|d| (EXIT_COMPILE_ERROR, vec![*d]))?;
    parse(display_path, &tokens).map_err(|d| (EXIT_COMPILE_ERROR, vec![*d]))
}

/// ตัวโหลดโมดูลแบบ DFS ที่จำ `visiting` เพื่อดัก cycle และ `loaded_ids` เพื่อไม่โหลดซ้ำ
struct Loader<'a> {
    manifest: Option<&'a Manifest>,
    root: PathBuf,
    visiting: Vec<PathBuf>,
    loaded_ids: BTreeMap<PathBuf, usize>,
    /// โมดูลที่มาจากซอร์สในตัว compiler ไม่ใช่จากดิสก์
    embedded_ids: BTreeSet<usize>,
    units: Vec<ModuleUnit>,
    next_id: usize,
}

impl<'a> Loader<'a> {
    /// โหลดและตรวจสอบไฟล์โมดูลหนึ่งไฟล์พร้อมไล่โหลด import ทั้งหมดแบบ recursive
    fn visit(
        &mut self,
        canon_path: PathBuf,
        display_path: &str,
        embedded: Option<&'static str>,
    ) -> Result<usize, (u8, Vec<Diagnostic>)> {
        let id = self.next_id;
        self.next_id += 1;
        self.loaded_ids.insert(canon_path.clone(), id);
        if embedded.is_some() {
            self.embedded_ids.insert(id);
        }
        self.visiting.push(canon_path.clone());

        let ast = parse_module(&canon_path, display_path, embedded)?;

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

            if let Some(src) = embedded_std::source(&imp.path) {
                // path จริงเป็น absolute เสมอ key นี้จึงไม่ชนกับไฟล์ของผู้ใช้
                let key = PathBuf::from(format!("{}.vex", imp.path));
                let target_id = match self.loaded_ids.get(&key) {
                    Some(&existing_id) => existing_id,
                    None => {
                        let display = key.to_string_lossy().to_string();
                        self.visit(key, &display, Some(src))?
                    }
                };
                import_targets.insert(alias.to_string(), target_id);
                continue;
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

            if let Err((msg_en, msg_th)) = validate_import_path(&imp.path) {
                return Err((
                    EXIT_COMPILE_ERROR,
                    vec![mod_err(
                        "E0201",
                        "invalid_import",
                        Some(imp.span.clone()),
                        format!("invalid import `{}`: {msg_en}", imp.path),
                        format!("import `{}` ไม่ถูกต้อง: {msg_th}", imp.path),
                    )],
                ));
            }

            let Some((target_path, dep_root)) =
                resolve_non_std_path(&canon_path, &imp.path, self.manifest)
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
            if let Err((msg_en, msg_th)) =
                verify_module_path(&target_canon, dep_root.as_deref(), &self.root)
            {
                return Err((
                    EXIT_COMPILE_ERROR,
                    vec![mod_err(
                        "E0201",
                        "invalid_import",
                        Some(imp.span.clone()),
                        format!("invalid import `{}`: {msg_en}", imp.path),
                        format!("import `{}` ไม่ถูกต้อง: {msg_th}", imp.path),
                    )],
                ));
            }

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
                self.visit(target_canon, &target_display, None)?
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
        root: project_root(&canon, manifest),
        visiting: Vec::new(),
        loaded_ids: BTreeMap::new(),
        embedded_ids: BTreeSet::new(),
        units: Vec::new(),
        next_id: 0,
    };
    let _ = loader.visit(canon, &display, None)?;

    // จัดเรียง units ให้ root (id = 0) มาก่อน และตามด้วย dependency ตามลำดับ deterministic
    loader.units.sort_by_key(|u| u.id);

    if loader.units.len() == 1
        && loader.units[0].import_targets.is_empty()
        && let Some(single) = loader.units.pop()
    {
        return Ok(single.ast);
    }

    merge_modules_with_embedded(&loader.units, &loader.embedded_ids)
        .map_err(|diags| (EXIT_COMPILE_ERROR, diags))
}

/// โหนดโมดูลใน dependency graph (`D-020`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleNode {
    pub name: String,
    pub path: PathBuf,
    pub span: vex_diag::Span,
}

/// เส้นเชื่อม import ระหว่างสองโมดูล (`D-020`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleEdge {
    pub from: String,
    pub to: String,
    pub span: vex_diag::Span,
}

/// ข้อมูล module graph พร้อมรายการวงจรและ diagnostic ทั้งหมด
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleGraphData {
    pub nodes: Vec<ModuleNode>,
    pub edges: Vec<ModuleEdge>,
    pub cycles: Vec<Vec<String>>,
    pub diagnostics: Vec<Diagnostic>,
}

/// สร้างชื่อโหนดโมดูลแบบ relative path เพื่อแยกไฟล์ชื่อเดียวกันจากคนละโฟลเดอร์ (`BUG-014`)
fn node_label(path: &Path, base_dir: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(base_dir) {
        let parts: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().to_string()),
                _ => None,
            })
            .collect();
        if !parts.is_empty() {
            return parts.join("/");
        }
    }
    path.to_string_lossy().replace('\\', "/")
}

/// ตัวรวบรวมโหนด ขอบ และวงจรของ module dependency graph สำหรับ `vex graph`
struct GraphCollector<'a> {
    manifest: Option<&'a Manifest>,
    root: PathBuf,
    base_dir: &'a Path,
    visiting: Vec<PathBuf>,
    visited: BTreeSet<PathBuf>,
    seen_nodes: BTreeSet<PathBuf>,
    seen_std_nodes: BTreeSet<String>,
    data: ModuleGraphData,
}

impl<'a> GraphCollector<'a> {
    /// เดินโมดูลแบบ DFS เพื่อเก็บโหนด เส้นเชื่อม `import` และวงจรทั้งหมดโดยไม่หยุดตั้งแต่ข้อผิดพลาดแรก
    fn visit(&mut self, canon_path: PathBuf, display_path: &str) {
        let from_name = node_label(&canon_path, self.base_dir);
        if self.visited.contains(&canon_path) {
            return;
        }
        self.visited.insert(canon_path.clone());
        self.visiting.push(canon_path.clone());

        let bytes = match std::fs::read(&canon_path) {
            Ok(b) => b,
            Err(err) => {
                self.data.diagnostics.push(mod_err(
                    "E0003",
                    "file_io_error",
                    None,
                    format!("failed to read `{display_path}`: {err}"),
                    format!("อ่านไฟล์ `{display_path}` ไม่สำเร็จ: {err}"),
                ));
                let _ = self.visiting.pop();
                return;
            }
        };
        let tokens = match tokenize_bytes(display_path, &bytes) {
            Ok(t) => t,
            Err(d) => {
                self.data.diagnostics.push(*d);
                let _ = self.visiting.pop();
                return;
            }
        };
        let ast = match parse(display_path, &tokens) {
            Ok(a) => a,
            Err(d) => {
                self.data.diagnostics.push(*d);
                let _ = self.visiting.pop();
                return;
            }
        };

        if self.seen_nodes.insert(canon_path.clone()) {
            self.data.nodes.push(ModuleNode {
                name: from_name.clone(),
                path: canon_path.clone(),
                span: ast.span().clone(),
            });
        }

        for imp in ast.imports() {
            if imp.path.starts_with("std/") {
                if !is_builtin_std_module(&imp.path) && embedded_std::source(&imp.path).is_none() {
                    self.data.diagnostics.push(mod_err(
                        "E0201",
                        "unknown_import",
                        Some(imp.span.clone()),
                        format!("unknown standard library module `{}`", imp.path),
                        format!("ไม่รู้จักโมดูลมาตรฐาน `{}`", imp.path),
                    ));
                    continue;
                }
                if self.seen_std_nodes.insert(imp.path.clone()) {
                    self.data.nodes.push(ModuleNode {
                        name: imp.path.clone(),
                        path: PathBuf::from(&imp.path),
                        span: imp.span.clone(),
                    });
                }
                self.data.edges.push(ModuleEdge {
                    from: from_name.clone(),
                    to: imp.path.clone(),
                    span: imp.span.clone(),
                });
                continue;
            }

            if let Err((msg_en, msg_th)) = validate_import_path(&imp.path) {
                self.data.diagnostics.push(mod_err(
                    "E0201",
                    "invalid_import",
                    Some(imp.span.clone()),
                    format!("invalid import `{}`: {msg_en}", imp.path),
                    format!("import `{}` ไม่ถูกต้อง: {msg_th}", imp.path),
                ));
                continue;
            }

            let Some((target_path, dep_root)) =
                resolve_non_std_path(&canon_path, &imp.path, self.manifest)
            else {
                self.data.diagnostics.push(mod_err(
                    "E0201",
                    "unknown_import",
                    Some(imp.span.clone()),
                    format!("cannot find imported module `{}`", imp.path),
                    format!("ไม่พบโมดูลที่นำเข้า `{}`", imp.path),
                ));
                continue;
            };
            let target_canon = match std::fs::canonicalize(&target_path) {
                Ok(c) => c,
                Err(err) => {
                    self.data.diagnostics.push(mod_err(
                        "E0003",
                        "file_io_error",
                        Some(imp.span.clone()),
                        format!("failed to resolve `{}`: {err}", target_path.display()),
                        format!("ไม่สามารถ resolve `{}`: {err}", target_path.display()),
                    ));
                    continue;
                }
            };
            if let Err((msg_en, msg_th)) =
                verify_module_path(&target_canon, dep_root.as_deref(), &self.root)
            {
                self.data.diagnostics.push(mod_err(
                    "E0201",
                    "invalid_import",
                    Some(imp.span.clone()),
                    format!("invalid import `{}`: {msg_en}", imp.path),
                    format!("import `{}` ไม่ถูกต้อง: {msg_th}", imp.path),
                ));
                continue;
            }
            let to_name = node_label(&target_canon, self.base_dir);
            self.data.edges.push(ModuleEdge {
                from: from_name.clone(),
                to: to_name,
                span: imp.span.clone(),
            });

            if let Some(pos) = self.visiting.iter().position(|p| p == &target_canon) {
                let mut cycle: Vec<String> = self.visiting[pos..]
                    .iter()
                    .map(|p| node_label(p, self.base_dir))
                    .collect();
                cycle.push(node_label(&target_canon, self.base_dir));
                let chain = cycle.join(" -> ");
                self.data.cycles.push(cycle);
                self.data.diagnostics.push(mod_err(
                    "E0230",
                    "circular_import",
                    Some(imp.span.clone()),
                    format!("circular module import detected: {chain}"),
                    format!("พบการ import โมดูลเป็นวงจร: {chain}"),
                ));
                continue;
            }

            let target_display = target_path.to_string_lossy().to_string();
            self.visit(target_canon, &target_display);
        }

        let _ = self.visiting.pop();
    }
}

/// สร้าง module dependency graph จากรายการไฟล์เริ่มต้นและตรวจวงจร `E0230` (`D-020`)
pub fn collect_module_graph(
    entry_files: &[PathBuf],
    base_dir: &Path,
    manifest: Option<&Manifest>,
) -> ModuleGraphData {
    let mut collector = GraphCollector {
        manifest,
        root: PathBuf::new(),
        base_dir,
        visiting: Vec::new(),
        visited: BTreeSet::new(),
        seen_nodes: BTreeSet::new(),
        seen_std_nodes: BTreeSet::new(),
        data: ModuleGraphData {
            nodes: Vec::new(),
            edges: Vec::new(),
            cycles: Vec::new(),
            diagnostics: Vec::new(),
        },
    };

    for entry in entry_files {
        let display = entry.to_string_lossy().to_string();
        match std::fs::canonicalize(entry) {
            Ok(canon) => {
                collector.root = project_root(&canon, manifest);
                collector.visit(canon, &display);
            }
            Err(err) => collector.data.diagnostics.push(mod_err(
                "E0003",
                "file_io_error",
                None,
                format!("failed to read `{display}`: {err}"),
                format!("อ่านไฟล์ `{display}` ไม่สำเร็จ: {err}"),
            )),
        }
    }

    collector.data
}

#[cfg(test)]
mod tests {
    use super::validate_import_path;

    /// parser กัน path เหล่านี้แล้ว (`D-027`) แต่ตัวโหลดต้องปฏิเสธเองได้ ถ้า AST มาจากทางอื่น (`BUG-010`)
    #[test]
    fn loader_rejects_unsafe_paths_independently_of_the_parser() {
        for ok in ["calc", "std/io", "lib/ภาษี"] {
            assert!(validate_import_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "/etc/x",
            "../x",
            "a/../b",
            "./a",
            "a//b",
            "a\\b",
            "a\0b",
            "dep/.hidden/x",
            "dep/target/x",
        ] {
            assert!(validate_import_path(bad).is_err(), "{bad:?}");
        }
    }
}
