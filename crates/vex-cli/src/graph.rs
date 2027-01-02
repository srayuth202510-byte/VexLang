#![forbid(unsafe_code)]
//! คำสั่ง `vex graph [file|dir] [--format=json|--json]` (`D-020`)
//!
//! สร้างทั้ง module import graph และ IR call graph พร้อมตรวจวงจร `E0230` แบบ fail-closed

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use vex_diag::{Diagnostic, DiagnosticsReport, Lang, Severity, Span, escape_json_str};
use vex_ir::IrInstKind;

use crate::{OutputFormat, compile_to_ir, load_and_verify_manifest, modules, render_diagnostics};

const EXIT_COMPILE_ERROR: u8 = 1;
const EXIT_SOFTWARE: u8 = 70;

/// โหนดในกราฟ (โมดูลหรือฟังก์ชัน) พร้อมตำแหน่งที่ประกาศ
#[derive(Debug, Clone)]
struct GraphNode {
    name: String,
    kind: &'static str,
    span: Span,
}

/// เส้นเชื่อมในกราฟ (`import` ระหว่างโมดูล หรือ `call` ระหว่างฟังก์ชัน)
#[derive(Debug, Clone)]
struct GraphEdge {
    kind: &'static str,
    caller: String,
    callee: String,
    span: Span,
}

/// แปลง `Span` เป็น JSON object มาตรฐานสำหรับผลลัพธ์ `vex graph`
fn span_json(span: &Span) -> String {
    format!(
        "{{\"file\":\"{}\",\"line\":{},\"col\":{},\"byte_start\":{},\"byte_end\":{}}}",
        escape_json_str(&span.file),
        span.line,
        span.col,
        span.byte_start,
        span.byte_end
    )
}

/// ค้นหาไฟล์ `.vex` ทั้งหมดภายใต้ path ที่ระบุ โดยข้ามโฟลเดอร์ `target` และโฟลเดอร์ซ่อน
fn discover_vex_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), std::io::Error> {
    if root.is_file() {
        out.push(root.to_path_buf());
        return Ok(());
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        // ลิงก์ที่ชี้ในโปรเจกต์พบจากที่อยู่จริงอยู่แล้ว ส่วนที่ชี้ออกนอกหรือวนกลับต้องไม่ตาม (`BUG-048`)
        if entry.file_type()?.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if name_str == "target" || name_str.starts_with('.') {
                continue;
            }
            discover_vex_files(&path, out)?;
        } else if name_str.ends_with(".vex") {
            out.push(path);
        }
    }
    Ok(())
}

/// แปลงผลลัพธ์กราฟ วงจร และ diagnostics เป็น JSON ตาม schema ของ `D-020`
fn render_graph_json(
    ok: bool,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    cycles: &[Vec<String>],
    diags: &[Diagnostic],
    lang: Lang,
) -> String {
    let nodes_json: Vec<String> = nodes
        .iter()
        .map(|n| {
            format!(
                "{{\"name\":\"{}\",\"kind\":\"{}\",\"span\":{}}}",
                escape_json_str(&n.name),
                escape_json_str(n.kind),
                span_json(&n.span),
            )
        })
        .collect();
    let edges_json: Vec<String> = edges
        .iter()
        .map(|e| {
            format!(
                "{{\"kind\":\"{}\",\"caller\":\"{}\",\"callee\":\"{}\",\"span\":{}}}",
                escape_json_str(e.kind),
                escape_json_str(&e.caller),
                escape_json_str(&e.callee),
                span_json(&e.span),
            )
        })
        .collect();
    let cycles_json: Vec<String> = cycles
        .iter()
        .map(|c| {
            let items: Vec<String> = c
                .iter()
                .map(|s| format!("\"{}\"", escape_json_str(s)))
                .collect();
            format!("[{}]", items.join(","))
        })
        .collect();

    let diag_report = DiagnosticsReport::from_diagnostics(diags.to_vec()).to_json(lang);
    let diag_array = diag_report
        .split_once("\"diagnostics\":")
        .map_or("[]", |(_, rest)| rest.trim_end_matches('}'));

    format!(
        "{{\"ok\":{ok},\"nodes\":[{}],\"edges\":[{}],\"cycles\":[{}],\"diagnostics\":{diag_array}}}",
        nodes_json.join(","),
        edges_json.join(","),
        cycles_json.join(","),
    )
}

/// จัดรูปแบบผลลัพธ์กราฟเป็นข้อความสำหรับแสดงผลบน terminal
fn render_graph_text(
    ok: bool,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    cycles: &[Vec<String>],
    diags: &[Diagnostic],
    lang: Lang,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "graph: ok={ok} nodes={} edges={} cycles={}",
        nodes.len(),
        edges.len(),
        cycles.len()
    ));
    for n in nodes {
        lines.push(format!("  node [{}] {}", n.kind, n.name));
    }
    for e in edges {
        lines.push(format!("  edge [{}] {} -> {}", e.kind, e.caller, e.callee));
    }
    for c in cycles {
        lines.push(format!("  cycle: {}", c.join(" -> ")));
    }
    for d in diags {
        lines.push(d.to_text(lang));
    }
    lines.join("\n")
}

/// รันคำสั่ง `vex graph [file|dir] [--format=json]`
pub fn run_graph(
    target: &str,
    release: bool,
    locked: bool,
    allow_process: bool,
    format: OutputFormat,
    lang: Lang,
) -> (u8, String, bool) {
    let target_path = Path::new(target);
    if !target_path.exists() {
        let diag = Diagnostic {
            code: "E0003",
            kind: "file_io_error",
            severity: Severity::Error,
            span: None,
            message_en: format!("path `{target}` does not exist"),
            message_th: format!("ไม่พบ path `{target}`"),
            suggested_edits: Vec::new(),
        };
        let to_stdout = format == OutputFormat::Json;
        return (
            EXIT_SOFTWARE,
            render_diagnostics(vec![diag], format, lang),
            to_stdout,
        );
    }

    let manifest = match load_and_verify_manifest(target_path, locked, false) {
        Ok(m) => m,
        Err((code, diags)) => {
            let to_stdout = format == OutputFormat::Json;
            return (code, render_diagnostics(diags, format, lang), to_stdout);
        }
    };

    let mut entry_files = Vec::new();
    if let Err(err) = discover_vex_files(target_path, &mut entry_files) {
        let diag = Diagnostic {
            code: "E0003",
            kind: "file_io_error",
            severity: Severity::Error,
            span: None,
            message_en: format!("failed to scan `{target}`: {err}"),
            message_th: format!("สแกนไฟล์ใน `{target}` ไม่สำเร็จ: {err}"),
            suggested_edits: Vec::new(),
        };
        let to_stdout = format == OutputFormat::Json;
        return (
            EXIT_SOFTWARE,
            render_diagnostics(vec![diag], format, lang),
            to_stdout,
        );
    }
    entry_files.sort();

    if entry_files.is_empty() {
        let diag = Diagnostic {
            code: "E0921",
            kind: "empty_graph_target",
            severity: Severity::Error,
            span: None,
            message_en: format!("no `.vex` source files found in `{target}`"),
            message_th: format!("ไม่พบไฟล์ซอร์ส `.vex` ใน `{target}`"),
            suggested_edits: Vec::new(),
        };
        let to_stdout = format == OutputFormat::Json;
        return (
            EXIT_COMPILE_ERROR,
            render_diagnostics(vec![diag], format, lang),
            to_stdout,
        );
    }

    let base_dir = match std::fs::canonicalize(target_path) {
        Ok(canon) if canon.is_dir() => canon,
        Ok(canon) => canon
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
        Err(_) => target_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
    };
    let mod_graph = modules::collect_module_graph(&entry_files, &base_dir, manifest.as_ref());
    let mut nodes: Vec<GraphNode> = Vec::new();
    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut seen_nodes: BTreeSet<(&'static str, String, String)> = BTreeSet::new();
    let mut seen_edges: BTreeSet<(String, String, String, String, u32, u32)> = BTreeSet::new();

    for mn in mod_graph.nodes {
        let key = ("module", mn.name.clone(), mn.span.file.clone());
        if seen_nodes.insert(key) {
            nodes.push(GraphNode {
                name: mn.name,
                kind: "module",
                span: mn.span,
            });
        }
    }
    for me in mod_graph.edges {
        let key = (
            "import".to_string(),
            me.from.clone(),
            me.to.clone(),
            me.span.file.clone(),
            me.span.line,
            me.span.col,
        );
        if seen_edges.insert(key) {
            edges.push(GraphEdge {
                kind: "import",
                caller: me.from,
                callee: me.to,
                span: me.span,
            });
        }
    }

    if !mod_graph.cycles.is_empty() || !mod_graph.diagnostics.is_empty() {
        let out = match format {
            OutputFormat::Json => render_graph_json(
                false,
                &nodes,
                &edges,
                &mod_graph.cycles,
                &mod_graph.diagnostics,
                lang,
            ),
            OutputFormat::Text => render_graph_text(
                false,
                &nodes,
                &edges,
                &mod_graph.cycles,
                &mod_graph.diagnostics,
                lang,
            ),
        };
        let to_stdout = format == OutputFormat::Json;
        return (EXIT_COMPILE_ERROR, out, to_stdout);
    }

    let mut diags = Vec::new();
    for file in &entry_files {
        let Some(p_str) = file.to_str() else {
            continue;
        };
        let ir = match compile_to_ir(p_str, release, locked, false, allow_process) {
            Ok(ir) => ir,
            Err((_, mut ds)) => {
                diags.append(&mut ds);
                continue;
            }
        };

        for ext in ir.externs() {
            let key = ("extern", ext.name.clone(), ext.span.file.clone());
            if seen_nodes.insert(key) {
                nodes.push(GraphNode {
                    name: ext.name.clone(),
                    kind: "extern",
                    span: ext.span.clone(),
                });
            }
        }
        for func in ir.functions() {
            let key = ("function", func.name.clone(), func.span.file.clone());
            if seen_nodes.insert(key) {
                nodes.push(GraphNode {
                    name: func.name.clone(),
                    kind: "function",
                    span: func.span.clone(),
                });
            }
        }
        for func in ir.functions() {
            for block in &func.blocks {
                for inst in &block.insts {
                    match inst.kind {
                        IrInstKind::Call { func_id, .. } => {
                            if let Some(target_fn) = ir.functions().get(func_id.0 as usize) {
                                let key = (
                                    "call".to_string(),
                                    func.name.clone(),
                                    target_fn.name.clone(),
                                    inst.span.file.clone(),
                                    inst.span.line,
                                    inst.span.col,
                                );
                                if seen_edges.insert(key) {
                                    edges.push(GraphEdge {
                                        kind: "call",
                                        caller: func.name.clone(),
                                        callee: target_fn.name.clone(),
                                        span: inst.span.clone(),
                                    });
                                }
                            }
                        }
                        IrInstKind::CallExtern { extern_id, .. } => {
                            if let Some(target_ext) = ir.externs().get(extern_id.0 as usize) {
                                let key = (
                                    "extern_call".to_string(),
                                    func.name.clone(),
                                    target_ext.name.clone(),
                                    inst.span.file.clone(),
                                    inst.span.line,
                                    inst.span.col,
                                );
                                if seen_edges.insert(key) {
                                    edges.push(GraphEdge {
                                        kind: "extern_call",
                                        caller: func.name.clone(),
                                        callee: target_ext.name.clone(),
                                        span: inst.span.clone(),
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    let ok = diags.is_empty();
    let exit_code = if ok { 0 } else { EXIT_COMPILE_ERROR };
    let out = match format {
        OutputFormat::Json => render_graph_json(ok, &nodes, &edges, &[], &diags, lang),
        OutputFormat::Text => render_graph_text(ok, &nodes, &edges, &[], &diags, lang),
    };
    let to_stdout = format == OutputFormat::Json || ok;
    (exit_code, out, to_stdout)
}
