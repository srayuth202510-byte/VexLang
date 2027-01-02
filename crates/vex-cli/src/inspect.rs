#![forbid(unsafe_code)]
//! คำสั่ง `vex inspect [--unsafe] <file> [--format=json|--json]` (`D-020`)
//!
//! ดึง signature, struct/enum C-ABI layout จาก `vex-ir`, dev contracts พร้อมข้อความ source จริง,
//! capability summary และรายการ `unsafe` / `extern "C"` / `@arena(..., zero_on_free)` / pointer cast

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use vex_diag::{Diagnostic, Lang, Span, escape_json_str};
use vex_ir::{IrInstKind, IrModule, StdOp, Verified, lower};
use vex_parser::{
    Ast, Block, ContractKind, DeferBody, ElseBranch, Expr, ExprKind, ForStmt, ParamMode, Stmt,
    TopDecl, Unchecked,
};
use vex_sema::{CheckOptions, check_with_options};

use crate::{OutputFormat, load_and_verify_manifest, modules, render_diagnostics};

const EXIT_COMPILE_ERROR: u8 = 1;

/// รายการ dev contract (`requires` / `ensures`) ของฟังก์ชันพร้อมข้อความซอร์สต้นฉบับ
#[derive(Debug, Clone)]
struct ContractEntry {
    function: String,
    kind: &'static str,
    expr: String,
    span: Span,
}

/// รายการจุดที่เกี่ยวข้องกับความปลอดภัย (`unsafe`, `extern "C"`, `zero_on_free`, pointer cast)
#[derive(Debug, Clone)]
struct UnsafeEntry {
    kind: &'static str,
    detail: String,
    span: Span,
}

/// ข้อมูลชื่อและโหมดพารามิเตอร์ (`let` / `inout` / `move`) จาก AST
#[derive(Debug, Clone)]
struct ParamMeta {
    name: String,
    mode: &'static str,
}

/// ข้อมูลเมตาที่รวบรวมจากการเดิน AST เพื่อใช้ประกอบกับ layout ของ `vex-ir`
#[derive(Default)]
struct AstMetadata {
    func_pub: BTreeMap<String, bool>,
    func_params: BTreeMap<String, Vec<ParamMeta>>,
    func_contracts: BTreeMap<String, Vec<ContractEntry>>,
    all_contracts: Vec<ContractEntry>,
    unsafe_entries: Vec<UnsafeEntry>,
    required_caps: BTreeSet<String>,
}

/// แปลง `Span` เป็น JSON object มาตรฐาน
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

/// แปลง `Span` เป็น JSON object แบบแบนพร้อม `kind` และ `name` สำหรับอาร์เรย์ `spans`
fn flat_span_json(kind: &str, name: &str, span: &Span) -> String {
    format!(
        "{{\"kind\":\"{}\",\"name\":\"{}\",\"file\":\"{}\",\"line\":{},\"col\":{},\"byte_start\":{},\"byte_end\":{}}}",
        escape_json_str(kind),
        escape_json_str(name),
        escape_json_str(&span.file),
        span.line,
        span.col,
        span.byte_start,
        span.byte_end
    )
}

/// แปลง `ParamMode` เป็นชื่อโหมดตัวพิมพ์เล็กสำหรับรายงาน JSON
fn param_mode_str(mode: ParamMode) -> &'static str {
    match mode {
        ParamMode::Let => "let",
        ParamMode::Inout => "inout",
        ParamMode::Move => "move",
    }
}

/// ดึงข้อความซอร์สตามช่วงไบต์ของ `span` พร้อม cache เพื่อไม่ให้อ่านไฟล์เดิมซ้ำ
fn slice_source_span(span: &Span, cache: &mut BTreeMap<String, String>) -> String {
    if !cache.contains_key(&span.file)
        && let Ok(text) = std::fs::read_to_string(&span.file)
    {
        cache.insert(span.file.clone(), text);
    }
    cache
        .get(&span.file)
        .and_then(|text| text.get(span.byte_start..span.byte_end))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// เดิน AST ทั้งโมดูลเพื่อเก็บ visibility, พารามิเตอร์, dev contracts, `unsafe` และ capabilities ที่จำเป็น
fn collect_metadata(ast: &Ast<Unchecked>) -> AstMetadata {
    let mut meta = AstMetadata::default();
    let mut file_cache = BTreeMap::new();

    for imp in ast.imports() {
        match imp.path.as_str() {
            "std/os" => {
                meta.required_caps.insert("os".to_string());
            }
            "std/net" => {
                meta.required_caps.insert("net".to_string());
            }
            "std/clock" => {
                meta.required_caps.insert("clock".to_string());
            }
            "std/fs" => {
                meta.required_caps.insert("fs".to_string());
            }
            "std/process" => {
                meta.required_caps.insert("process".to_string());
                meta.unsafe_entries.push(UnsafeEntry {
                    kind: "process_import",
                    detail: "use std/process".to_string(),
                    span: imp.span.clone(),
                });
            }
            _ => {}
        }
    }

    for decl in ast.decls() {
        match decl {
            TopDecl::Func(func) => {
                meta.func_pub.insert(func.name.clone(), func.is_pub);
                meta.func_params.insert(
                    func.name.clone(),
                    func.params
                        .iter()
                        .map(|p| ParamMeta {
                            name: p.name.clone(),
                            mode: param_mode_str(p.mode),
                        })
                        .collect(),
                );
                let mut f_contracts = Vec::new();
                for clause in &func.contracts {
                    let kind = match clause.kind {
                        ContractKind::Requires => "requires",
                        ContractKind::Ensures => "ensures",
                    };
                    let expr_text = slice_source_span(&clause.expr.span, &mut file_cache);
                    let entry = ContractEntry {
                        function: func.name.clone(),
                        kind,
                        expr: expr_text,
                        span: clause.span.clone(),
                    };
                    f_contracts.push(entry.clone());
                    meta.all_contracts.push(entry);
                }
                if !f_contracts.is_empty() {
                    meta.func_contracts.insert(func.name.clone(), f_contracts);
                }
                walk_block(&func.body, &mut meta);
            }
            TopDecl::Extern(ext) => {
                meta.required_caps.insert("ffi".to_string());
                for f in &ext.fns {
                    meta.unsafe_entries.push(UnsafeEntry {
                        kind: "extern_c",
                        detail: format!("extern \"{}\" func {}", ext.abi, f.name),
                        span: f.span.clone(),
                    });
                }
            }
            TopDecl::Struct(_) | TopDecl::Enum(_) => {}
        }
    }

    meta
}

/// เดินทุกคำสั่งภายในบล็อกเพื่อเก็บรายการ `unsafe` และ capabilities
fn walk_block(block: &Block, meta: &mut AstMetadata) {
    for stmt in &block.stmts {
        walk_stmt(stmt, meta);
    }
}

/// เดินคำสั่งหนึ่งคำสั่งและบันทึก `unsafe`, `@arena(..., zero_on_free)` รวมถึง expression ภายใน
fn walk_stmt(stmt: &Stmt, meta: &mut AstMetadata) {
    match stmt {
        Stmt::ShortVarDecl { value, .. } => walk_expr(value, meta),
        Stmt::VarDecl { value, .. } => {
            if let Some(v) = value {
                walk_expr(v, meta);
            }
        }
        Stmt::Assign {
            target,
            value,
            compound,
            ..
        } => {
            // `op=` มีสำเนาของ `target` อยู่ใน `value` แล้ว
            if !compound {
                walk_expr(target, meta);
            }
            walk_expr(value, meta);
        }
        Stmt::If(if_stmt) => {
            walk_expr(&if_stmt.cond, meta);
            walk_block(&if_stmt.then_block, meta);
            if let Some(eb) = &if_stmt.else_branch {
                match eb {
                    ElseBranch::If(nested) => walk_stmt(&Stmt::If((**nested).clone()), meta),
                    ElseBranch::Block(b) => walk_block(b, meta),
                }
            }
        }
        Stmt::Match(m) => {
            walk_expr(&m.scrutinee, meta);
            for arm in &m.arms {
                walk_block(&arm.body, meta);
            }
            if let Some(b) = &m.else_block {
                walk_block(b, meta);
            }
        }
        Stmt::For(for_stmt) => match for_stmt {
            ForStmt::Infinite { body, .. } => walk_block(body, meta),
            ForStmt::While { cond, body, .. } => {
                walk_expr(cond, meta);
                walk_block(body, meta);
            }
            ForStmt::Classic {
                init,
                cond,
                post,
                body,
                ..
            } => {
                if let Some(s) = init {
                    walk_stmt(s, meta);
                }
                if let Some(e) = cond {
                    walk_expr(e, meta);
                }
                if let Some(s) = post {
                    walk_stmt(s, meta);
                }
                walk_block(body, meta);
            }
        },
        Stmt::Return { value, .. } => {
            if let Some(v) = value {
                walk_expr(v, meta);
            }
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::Unsafe { body, span } => {
            meta.required_caps.insert("unsafe".to_string());
            meta.unsafe_entries.push(UnsafeEntry {
                kind: "unsafe_block",
                detail: "unsafe { ... }".to_string(),
                span: span.clone(),
            });
            walk_block(body, meta);
        }
        Stmt::Arena {
            size,
            zero_on_free,
            body,
            span,
        } => {
            walk_expr(size, meta);
            if *zero_on_free {
                meta.unsafe_entries.push(UnsafeEntry {
                    kind: "arena_zero_on_free",
                    detail: "@arena(..., zero_on_free)".to_string(),
                    span: span.clone(),
                });
            }
            walk_block(body, meta);
        }
        Stmt::Scope { body, .. } => walk_block(body, meta),
        Stmt::Defer { body, .. } => match body {
            DeferBody::Block(b) => walk_block(b, meta),
            DeferBody::Expr(e) => walk_expr(e, meta),
        },
        Stmt::ContractCheck { cond, .. } => walk_expr(cond, meta),
        Stmt::Expr { expr, .. } => walk_expr(expr, meta),
    }
}

/// เดิน expression เพื่อบันทึก `unsafe { ... }` expression block และ pointer cast
fn walk_expr(expr: &Expr, meta: &mut AstMetadata) {
    match &expr.kind {
        ExprKind::IntLit(_)
        | ExprKind::UnitLit { .. }
        | ExprKind::FloatLit(_)
        | ExprKind::StrLit(_)
        | ExprKind::ByteLit(_)
        | ExprKind::BoolLit(_)
        | ExprKind::Ident(_) => {}
        ExprKind::Unary { operand, .. } => walk_expr(operand, meta),
        ExprKind::Binary { lhs, rhs, .. } => {
            walk_expr(lhs, meta);
            walk_expr(rhs, meta);
        }
        ExprKind::Call { callee, args } => {
            walk_expr(callee, meta);
            for a in args {
                walk_expr(&a.expr, meta);
            }
        }
        ExprKind::Dbg { expr: inner }
        | ExprKind::Try { expr: inner }
        | ExprKind::Spawn { expr: inner } => walk_expr(inner, meta),
        ExprKind::Field { base, .. } => walk_expr(base, meta),
        ExprKind::Slice { base, start, end } => {
            walk_expr(base, meta);
            for bound in [start, end].into_iter().flatten() {
                walk_expr(bound, meta);
            }
        }
        ExprKind::Index { base, index } => {
            walk_expr(base, meta);
            walk_expr(index, meta);
        }
        ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
            for f in fields {
                walk_expr(&f.value, meta);
            }
        }
        ExprKind::UnsafeBlock(block) => {
            meta.required_caps.insert("unsafe".to_string());
            meta.unsafe_entries.push(UnsafeEntry {
                kind: "unsafe_block",
                detail: "unsafe { ... }".to_string(),
                span: expr.span.clone(),
            });
            walk_block(block, meta);
        }
        ExprKind::EnumVariant { args, .. } => {
            for a in args {
                walk_expr(a, meta);
            }
        }
        ExprKind::PointerCast { expr: inner, .. } => {
            meta.required_caps.insert("unsafe".to_string());
            meta.unsafe_entries.push(UnsafeEntry {
                kind: "pointer_cast",
                detail: "pointer cast".to_string(),
                span: expr.span.clone(),
            });
            walk_expr(inner, meta);
        }
    }
}

/// บริบทข้อมูลทั้งหมดสำหรับเรนเดอร์ผลลัพธ์ `vex inspect --json`
struct InspectContext<'a> {
    package: &'a str,
    package_span: &'a Span,
    unsafe_only: bool,
    project_mode: bool,
    allowed_caps: &'a BTreeSet<String>,
    meta: &'a AstMetadata,
    typed: &'a vex_sema::TypedAst,
    ir: &'a IrModule<Verified>,
}

/// เรนเดอร์ข้อมูลฟังก์ชัน struct/enum layout, contracts, capabilities และจุด `unsafe` เป็น JSON (`D-020`)
fn render_inspect_json(ctx: &InspectContext<'_>) -> String {
    let InspectContext {
        package,
        package_span,
        unsafe_only,
        project_mode,
        allowed_caps,
        meta,
        typed,
        ir,
    } = *ctx;
    let mut flat_spans = Vec::new();
    flat_spans.push(flat_span_json("package", package, package_span));

    let mut funcs_json = Vec::new();
    for (name, sig) in typed.functions() {
        if sig.is_extern {
            continue;
        }
        let is_pub = meta.func_pub.get(name).copied().unwrap_or(false);
        let pmeta = meta.func_params.get(name);
        let params_json: Vec<String> = sig
            .params
            .iter()
            .enumerate()
            .map(|(i, ty)| {
                let pname = pmeta
                    .and_then(|pm| pm.get(i))
                    .map_or("", |p| p.name.as_str());
                let pmode = pmeta
                    .and_then(|pm| pm.get(i))
                    .map_or_else(|| param_mode_str(sig.param_modes[i]), |p| p.mode);
                format!(
                    "{{\"name\":\"{}\",\"mode\":\"{pmode}\",\"type\":\"{}\"}}",
                    escape_json_str(pname),
                    escape_json_str(&ty.display_name()),
                )
            })
            .collect();
        let f_contracts: Vec<String> = meta
            .func_contracts
            .get(name)
            .into_iter()
            .flatten()
            .map(|c| {
                format!(
                    "{{\"kind\":\"{}\",\"expr\":\"{}\",\"span\":{}}}",
                    escape_json_str(c.kind),
                    escape_json_str(&c.expr),
                    span_json(&c.span),
                )
            })
            .collect();
        flat_spans.push(flat_span_json("function", name, &sig.span));
        funcs_json.push(format!(
            "{{\"name\":\"{}\",\"is_pub\":{is_pub},\"params\":[{}],\"return\":\"{}\",\"contracts\":[{}],\"span\":{}}}",
            escape_json_str(name),
            params_json.join(","),
            escape_json_str(&sig.ret.display_name()),
            f_contracts.join(","),
            span_json(&sig.span),
        ));
    }

    let mut structs_json = Vec::new();
    for ir_st in ir.structs() {
        let sema_st = typed.structs().get(&ir_st.name);
        let is_pub = sema_st.is_some_and(|s| s.is_pub);
        let fields_json: Vec<String> = ir_st
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let sema_f = sema_st.and_then(|s| s.fields.get(i));
                let f_pub = sema_f.is_some_and(|sf| sf.is_pub);
                let f_ty = sema_f
                    .map(|sf| sf.ty.display_name())
                    .unwrap_or_else(|| format!("{:?}", f.ty));
                let f_span = sema_f.map_or(&ir_st.span, |sf| &sf.span);
                format!(
                    "{{\"name\":\"{}\",\"is_pub\":{f_pub},\"type\":\"{}\",\"offset\":{},\"span\":{}}}",
                    escape_json_str(&f.name),
                    escape_json_str(&f_ty),
                    f.offset,
                    span_json(f_span),
                )
            })
            .collect();
        flat_spans.push(flat_span_json("struct", &ir_st.name, &ir_st.span));
        structs_json.push(format!(
            "{{\"name\":\"{}\",\"is_pub\":{is_pub},\"size\":{},\"align\":{},\"fields\":[{}],\"span\":{}}}",
            escape_json_str(&ir_st.name),
            ir_st.size,
            ir_st.align,
            fields_json.join(","),
            span_json(&ir_st.span),
        ));
    }

    let mut enums_json = Vec::new();
    for ir_en in ir.enums() {
        let sema_en = typed.enums().get(&ir_en.name);
        let is_pub = sema_en.is_some_and(|e| e.is_pub);
        let variants_json: Vec<String> = ir_en
            .variants
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let sema_v = sema_en.and_then(|e| e.variants.get(i));
                let f_types: Vec<String> = sema_v
                    .map(|sv| {
                        sv.fields
                            .iter()
                            .map(|ft| format!("\"{}\"", escape_json_str(&ft.display_name())))
                            .collect()
                    })
                    .unwrap_or_default();
                let v_span = sema_v.map_or(&ir_en.span, |sv| &sv.span);
                format!(
                    "{{\"name\":\"{}\",\"tag\":{},\"fields\":[{}],\"span\":{}}}",
                    escape_json_str(&v.name),
                    v.tag,
                    f_types.join(","),
                    span_json(v_span),
                )
            })
            .collect();
        flat_spans.push(flat_span_json("enum", &ir_en.name, &ir_en.span));
        enums_json.push(format!(
            "{{\"name\":\"{}\",\"is_pub\":{is_pub},\"size\":{},\"align\":{},\"payload_offset\":{},\"variants\":[{}],\"span\":{}}}",
            escape_json_str(&ir_en.name),
            ir_en.size,
            ir_en.align,
            ir_en.payload_offset,
            variants_json.join(","),
            span_json(&ir_en.span),
        ));
    }

    let contracts_json: Vec<String> = meta
        .all_contracts
        .iter()
        .map(|c| {
            format!(
                "{{\"function\":\"{}\",\"kind\":\"{}\",\"expr\":\"{}\",\"span\":{}}}",
                escape_json_str(&c.function),
                escape_json_str(c.kind),
                escape_json_str(&c.expr),
                span_json(&c.span),
            )
        })
        .collect();

    let unsafe_json: Vec<String> = meta
        .unsafe_entries
        .iter()
        .map(|u| {
            flat_spans.push(flat_span_json(u.kind, &u.detail, &u.span));
            format!(
                "{{\"kind\":\"{}\",\"detail\":\"{}\",\"span\":{}}}",
                escape_json_str(u.kind),
                escape_json_str(&u.detail),
                span_json(&u.span),
            )
        })
        .collect();

    let allowed_list: Vec<String> = allowed_caps
        .iter()
        .map(|c| format!("\"{}\"", escape_json_str(c)))
        .collect();
    let required_list: Vec<String> = meta
        .required_caps
        .iter()
        .map(|c| format!("\"{}\"", escape_json_str(c)))
        .collect();

    format!(
        "{{\"ok\":true,\"package\":\"{}\",\"unsafe_only\":{unsafe_only},\"functions\":[{}],\"structs\":[{}],\"enums\":[{}],\"contracts\":[{}],\"capabilities\":{{\"project_mode\":{project_mode},\"allowed\":[{}],\"required\":[{}]}},\"unsafe_blocks\":[{}],\"spans\":[{}]}}",
        escape_json_str(package),
        funcs_json.join(","),
        structs_json.join(","),
        enums_json.join(","),
        contracts_json.join(","),
        allowed_list.join(","),
        required_list.join(","),
        unsafe_json.join(","),
        flat_spans.join(","),
    )
}

/// เรนเดอร์ผลลัพธ์ `vex inspect` เป็นข้อความอ่านง่าย (รองรับ EN/TH)
fn render_inspect_text(
    package: &str,
    unsafe_only: bool,
    allowed_caps: &BTreeSet<String>,
    meta: &AstMetadata,
    ir: &IrModule<Verified>,
    lang: Lang,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!("package {package}"));
    if !unsafe_only {
        lines.push(match lang {
            Lang::En => format!(
                "functions: {}  structs: {}  enums: {}  contracts: {}",
                ir.functions().len(),
                ir.structs().len(),
                ir.enums().len(),
                meta.all_contracts.len()
            ),
            Lang::Th => format!(
                "ฟังก์ชัน: {}  struct: {}  enum: {}  สัญญา: {}",
                ir.functions().len(),
                ir.structs().len(),
                ir.enums().len(),
                meta.all_contracts.len()
            ),
        });
        for st in ir.structs() {
            lines.push(format!(
                "  struct {} (size={} align={})",
                st.name, st.size, st.align
            ));
        }
        for en in ir.enums() {
            lines.push(format!(
                "  enum {} (size={} align={} payload_offset={})",
                en.name, en.size, en.align, en.payload_offset
            ));
        }
    }
    let req: Vec<&str> = meta.required_caps.iter().map(String::as_str).collect();
    let allow: Vec<&str> = allowed_caps.iter().map(String::as_str).collect();
    lines.push(format!(
        "capabilities: required=[{}] allowed=[{}]",
        req.join(", "),
        allow.join(", ")
    ));
    lines.push(format!("unsafe_entries: {}", meta.unsafe_entries.len()));
    for u in &meta.unsafe_entries {
        lines.push(format!(
            "  {} {} at {}:{}:{}",
            u.kind, u.detail, u.span.file, u.span.line, u.span.col
        ));
    }
    lines.join("\n")
}

/// ตัวเลือกสำหรับคำสั่ง `vex inspect`
pub struct InspectOptions {
    pub unsafe_only: bool,
    pub release: bool,
    pub locked: bool,
    pub allow_process: bool,
    pub format: OutputFormat,
    pub lang: Lang,
}

/// รันคำสั่ง `vex inspect [--unsafe] <file> [--format=json]`
pub fn run_inspect(path: &str, opts_in: InspectOptions) -> (u8, String, bool) {
    let InspectOptions {
        unsafe_only,
        release,
        locked,
        allow_process,
        format,
        lang,
    } = opts_in;
    let entry = Path::new(path);
    let manifest = match load_and_verify_manifest(entry, locked, false) {
        Ok(m) => m,
        Err((code, diags)) => {
            let to_stdout = format == OutputFormat::Json;
            return (code, render_diagnostics(diags, format, lang), to_stdout);
        }
    };
    let ast = match modules::load_program_ast(entry, manifest.as_ref()) {
        Ok(a) => a,
        Err((code, diags)) => {
            let to_stdout = format == OutputFormat::Json;
            return (code, render_diagnostics(diags, format, lang), to_stdout);
        }
    };

    let package = ast.package().to_string();
    let package_span = ast.package_span().clone();
    let mut meta = collect_metadata(&ast);

    let mut opts = if release {
        CheckOptions::release()
    } else {
        CheckOptions::dev()
    };
    let project_mode = manifest.is_some();
    let allowed_caps = manifest
        .as_ref()
        .map(|m| m.capabilities.clone())
        .unwrap_or_default();
    if let Some(ref m) = manifest {
        opts = opts.with_capabilities(m.capabilities.clone());
    } else {
        opts = opts.with_allow_process(allow_process);
    }

    let typed = match check_with_options(ast, opts) {
        Ok(t) => t,
        Err(diags) => {
            let to_stdout = format == OutputFormat::Json;
            return (
                EXIT_COMPILE_ERROR,
                render_diagnostics(diags, format, lang),
                to_stdout,
            );
        }
    };
    let ir = match lower(typed.clone()) {
        Ok(ir) => ir,
        Err(diags) => {
            let to_stdout = format == OutputFormat::Json;
            return (
                EXIT_COMPILE_ERROR,
                render_diagnostics(diags, format, lang),
                to_stdout,
            );
        }
    };

    let mut seen_process_calls = BTreeSet::new();
    for func in ir.functions() {
        for block in &func.blocks {
            for inst in &block.insts {
                if let IrInstKind::StdCall { op, .. } = &inst.kind {
                    let detail = match op {
                        StdOp::ProcessRun => "process.run",
                        StdOp::ProcessRunIn => "process.run_in",
                        StdOp::ProcessCapture => "process.capture",
                        StdOp::ProcessCaptureIn => "process.capture_in",
                        _ => continue,
                    };
                    let key = (
                        detail,
                        inst.span.file.clone(),
                        inst.span.byte_start,
                        inst.span.byte_end,
                    );
                    if seen_process_calls.insert(key) {
                        meta.unsafe_entries.push(UnsafeEntry {
                            kind: "process_call",
                            detail: detail.to_string(),
                            span: inst.span.clone(),
                        });
                    }
                }
            }
        }
    }

    // ป้องกัน unused import warning ถ้ามีการเปลี่ยน schema ในอนาคต
    let _: fn(&Diagnostic) = |_| {};

    let out = match format {
        OutputFormat::Json => render_inspect_json(&InspectContext {
            package: &package,
            package_span: &package_span,
            unsafe_only,
            project_mode,
            allowed_caps: &allowed_caps,
            meta: &meta,
            typed: &typed,
            ir: &ir,
        }),
        OutputFormat::Text => {
            render_inspect_text(&package, unsafe_only, &allowed_caps, &meta, &ir, lang)
        }
    };
    (0, out, true)
}
