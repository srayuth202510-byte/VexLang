//! Stage 2 ของ `vex-sema`: ตรวจ Local Ownership, Second-Class References และ
//! กฎ Exclusivity แบบ O(n) ภายในฟังก์ชัน (`docs/spec/02-safety.md` §4, `D-004`, `D-013`)
//!
//! ฟังก์ชัน [`verify_ownership`] เป็นจุดเดียวที่สามารถเลื่อนสถานะจาก [`TypeCheckedAst`]
//! เป็น [`TypedAst`] ได้ เพื่อให้แน่ใจว่าโค้ดที่ผ่านไป `vex-ir` ผ่านทั้ง type-check
//! และ safety/exclusivity rules ครบถ้วน (`P8`)

use std::collections::{BTreeMap, BTreeSet};
use vex_diag::{Diagnostic, Severity, Span, SuggestedEdit};
use vex_parser::{
    BinaryOp, Block, CallArg, ContractKind, DeferBody, ElseBranch, Expr, ExprKind, ForStmt,
    FuncDecl, IfStmt, MatchStmt, ParamMode, Stmt, TopDecl, TypeExpr, TypeKind, UnaryOp,
};

use crate::provenance::{OS_ARGS, REACH_NONE, Reach, Sources, UNKNOWN};
use crate::types::{FuncSig, StructInfo, Type, is_place_expr};
use crate::{BuildProfile, TypeCheckedAst, TypedAst};

/// สถานะความเป็นเจ้าของของตัวแปรตาม Control-Flow Move Lattice
#[derive(Debug, Clone, PartialEq, Eq)]
enum MoveState {
    Live,
    Moved(Span),
    MaybeMoved(Span),
}

impl MoveState {
    /// รวมสถานะของตัวแปรเดียวกันจากสองแขนงการไหลของโปรแกรม
    fn join(a: &Self, b: &Self) -> Self {
        match (a, b) {
            (Self::Live, Self::Live) => Self::Live,
            (Self::Moved(s), Self::Moved(_)) => Self::Moved(s.clone()),
            (Self::Moved(s), _)
            | (_, Self::Moved(s))
            | (Self::MaybeMoved(s), _)
            | (_, Self::MaybeMoved(s)) => Self::MaybeMoved(s.clone()),
        }
    }

    fn move_span(&self) -> Option<&Span> {
        match self {
            Self::Live => None,
            Self::Moved(s) | Self::MaybeMoved(s) => Some(s),
        }
    }
}

/// แท็กขอบเขต `@arena` สำหรับตรวจ Region Escape (`E0209`) และ `INH-002` (`E0221`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RegionTag {
    id: u32,
    scope_depth: usize,
    zero_on_free: bool,
}

/// แหล่งกำเนิดของการอ้างอิงแบบ Second-Class (ห้ามหลุดออกนอกขอบเขต)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalRefOrigin {
    /// `&local` ที่ชี้ไปยัง stack slot ที่ประกาศที่ `scope_depth` ของฟังก์ชันปัจจุบัน
    LocalStack(usize),
    /// `&param` ที่ชี้ไปยังพารามิเตอร์ `inout`
    InoutParam,
}

/// ข้อมูล ownership ของตัวแปรหนึ่งตัวใน lexical scope
#[derive(Debug, Clone)]
struct OwnVar {
    ty: Option<Type>,
    is_inout_param: bool,
    is_let_param: bool,
    /// ชื่อที่ `match` แกะออกมา: container ข้างในยังเป็นของค่าต้นทาง จึงอ่านได้อย่างเดียว (`D-028`)
    is_match_payload: bool,
    state: MoveState,
    local_ref_origin: Option<LocalRefOrigin>,
    declared_loop_depth: usize,
    declared_scope_depth: usize,
    escape_region: Option<RegionTag>,
    zero_on_free_tainted: bool,
    /// ที่มาและอายุของค่า และของสิ่งที่อ่านได้ผ่านค่านี้ แยกทีละชั้น (`BUG-028`, `BUG-029`, `D-033`)
    sources: Sources,
}

/// พารามิเตอร์ของฟังก์ชันที่กำลังตรวจ
#[derive(Debug, Clone)]
struct ParamInfo {
    mode: ParamMode,
    span: Span,
}

/// เส้นทางการเข้าถึงตำแหน่งหน่วยความจำสำหรับตรวจ Law of Exclusivity (`p`, `p.x`, `p.a.b`)
#[derive(Debug, Clone, PartialEq, Eq)]
struct AccessPath {
    root: String,
    fields: Vec<String>,
}

impl AccessPath {
    /// คืน `true` เมื่อ path หนึ่งเป็น prefix ของอีก path หนึ่ง (เช่น `p` ซ้อน `p.x`, แต่ `p.x` ไม่ซ้อน `p.y`)
    fn overlaps(&self, other: &Self) -> bool {
        if self.root != other.root {
            return false;
        }
        let min_len = self.fields.len().min(other.fields.len());
        self.fields[..min_len] == other.fields[..min_len]
    }

    fn display(&self) -> String {
        if self.fields.is_empty() {
            self.root.clone()
        } else {
            format!("{}.{}", self.root, self.fields.join("."))
        }
    }
}

/// ข้อมูลการเข้าถึงในหนึ่งอาร์กิวเมนต์ของจุดเรียกฟังก์ชัน
#[derive(Debug, Clone)]
struct ArgAccess {
    arg_idx: usize,
    mode: ParamMode,
    path: AccessPath,
    span: Span,
}

/// ตัวแปรต้นทางที่ `match` กำลังแกะ container ออกมาอ่านอยู่ (ห้ามแก้หรือย้ายจนกว่าจะจบ `match`)
#[derive(Debug, Clone)]
struct MatchSource {
    path: AccessPath,
    scope_depth: usize,
}

type ScopeSnapshot = Vec<BTreeMap<String, OwnVar>>;

/// เฟรมติดตามสถานะ `continue` และ `break` ของลูป `for` ที่ครอบอยู่
#[derive(Debug, Clone)]
struct LoopFrame {
    /// ลำดับ scope แรกของ body ลูป (ใช้รันผลของ `defer` ตอน `break`/`continue`)
    scope_depth: usize,
    /// รายชื่อตัวแปรนอกลูปที่อยู่ในสถานะ `Live` ตอนเริ่มเข้าลูป
    pre_live_outer: Vec<(String, Span)>,
    continue_snapshots: Vec<ScopeSnapshot>,
    break_snapshots: Vec<ScopeSnapshot>,
}

/// ตัวตรวจ ownership และ exclusivity ระดับทั้งโมดูล (Stage 2 ของ `vex-sema`)
pub(crate) fn verify_ownership(checked: TypeCheckedAst) -> Result<TypedAst, Vec<Diagnostic>> {
    let mut verifier = OwnershipVerifier {
        functions: checked.program.functions().clone(),
        structs: checked.program.structs().clone(),
        enums: checked.program.enums().clone(),
        scopes: Vec::new(),
        defer_reads: Vec::new(),
        defer_moves: Vec::new(),
        loop_depth: 0,
        loop_frames: Vec::new(),
        next_region_id: 0,
        region_stack: Vec::new(),
        match_sources: Vec::new(),
        params: BTreeMap::new(),
        is_dev: checked.program.profile() == BuildProfile::Dev,
        ensures: Vec::new(),
        diagnostics: Vec::new(),
    };

    for decl in checked.ast.decls() {
        if let TopDecl::Func(func) = decl {
            verifier.check_func(func);
        }
    }

    if verifier.diagnostics.is_empty() {
        Ok(TypedAst {
            ast: checked.ast,
            program: checked.program,
        })
    } else {
        crate::dedupe_diagnostics(&mut verifier.diagnostics);
        Err(verifier.diagnostics)
    }
}

struct OwnershipVerifier {
    functions: BTreeMap<String, FuncSig>,
    structs: BTreeMap<String, StructInfo>,
    enums: BTreeMap<String, crate::EnumInfo>,
    scopes: ScopeSnapshot,
    /// รายการตัวแปรที่ถูกอ่านภายใน `defer` แยกตาม lexical scope
    defer_reads: Vec<Vec<(String, Span)>>,
    /// ตัวแปรที่ `defer` จะโอนความเป็นเจ้าของออกไปตอนจบ scope (มีผลหลัง scope นั้นจบ)
    defer_moves: Vec<Vec<(String, Span)>>,
    loop_depth: usize,
    loop_frames: Vec<LoopFrame>,
    next_region_id: u32,
    region_stack: Vec<RegionTag>,
    match_sources: Vec<MatchSource>,
    params: BTreeMap<String, ParamInfo>,
    is_dev: bool,
    /// เงื่อนไข `ensures` ของฟังก์ชันปัจจุบัน ซึ่ง `?` ต้องตรวจด้วย (ว่างเสมอใน `--release`)
    ensures: Vec<Expr>,
    diagnostics: Vec<Diagnostic>,
}

impl OwnershipVerifier {
    fn emit_with_edit(
        &mut self,
        code: &'static str,
        kind: &'static str,
        span: Span,
        message_en: impl Into<String>,
        message_th: impl Into<String>,
        edit: SuggestedEdit,
    ) {
        self.diagnostics.push(Diagnostic {
            code,
            kind,
            severity: Severity::Error,
            span: Some(span),
            message_en: message_en.into(),
            message_th: message_th.into(),
            suggested_edits: vec![edit],
        });
    }

    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
        self.defer_reads.push(Vec::new());
        self.defer_moves.push(Vec::new());
    }

    fn pop_scope(&mut self) {
        let _ = self.scopes.pop();
        let _ = self.defer_reads.pop();
        let _ = self.defer_moves.pop();
    }

    fn bind_var(
        &mut self,
        name: String,
        ty: Option<Type>,
        param_mode: Option<ParamMode>,
        origin: Option<LocalRefOrigin>,
        escape_region: Option<RegionTag>,
        zero_on_free_tainted: bool,
    ) {
        if name == "_" {
            return;
        }
        let scope_depth = self.scopes.len().saturating_sub(1);
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name,
                OwnVar {
                    ty,
                    is_inout_param: param_mode == Some(ParamMode::Inout),
                    is_let_param: param_mode == Some(ParamMode::Let),
                    is_match_payload: false,
                    state: MoveState::Live,
                    local_ref_origin: origin,
                    declared_loop_depth: self.loop_depth,
                    declared_scope_depth: scope_depth,
                    escape_region,
                    zero_on_free_tainted,
                    sources: Sources::default(),
                },
            );
        }
    }

    fn lookup_var(&self, name: &str) -> Option<&OwnVar> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v);
            }
        }
        None
    }

    fn lookup_var_mut(&mut self, name: &str) -> Option<&mut OwnVar> {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(v) = scope.get_mut(name) {
                return Some(v);
            }
        }
        None
    }

    fn check_func(&mut self, func: &FuncDecl) {
        self.scopes.clear();
        self.defer_reads.clear();
        self.defer_moves.clear();
        self.loop_depth = 0;
        self.loop_frames.clear();
        self.region_stack.clear();
        self.match_sources.clear();
        self.params.clear();
        self.ensures.clear();
        if self.is_dev {
            let ensures = func
                .contracts
                .iter()
                .filter(|c| c.kind == ContractKind::Ensures);
            self.ensures.extend(ensures.map(|c| c.expr.clone()));
        }
        self.push_scope();

        let sig = self.functions.get(&func.name).cloned();
        for (i, p) in func.params.iter().enumerate() {
            let param_ty = sig.as_ref().and_then(|s| s.params.get(i).cloned());
            // พารามิเตอร์ชี้หน่วยความจำของผู้เรียก ซึ่งอยู่นานกว่าทุกอย่างในฟังก์ชันนี้
            let memory = self.shares_ref_memory(param_ty.as_ref());
            let sources = Sources::root(&p.name, param_ty.clone(), memory, 0);
            self.params.insert(
                p.name.clone(),
                ParamInfo {
                    mode: p.mode,
                    span: p.span.clone(),
                },
            );
            self.bind_var(p.name.clone(), param_ty, Some(p.mode), None, None, false);
            self.set_sources(&p.name, sources);
        }

        let terminated = self.check_block(&func.body, false);
        if !terminated {
            self.check_defer_reads_down_to(0);
        }
        self.pop_scope();
    }

    /// คืน `true` หาก block นี้จบด้วยการควบคุมการไหลเสมอ (`return` / `break` / `continue`)
    fn check_block(&mut self, block: &Block, create_scope: bool) -> bool {
        if create_scope {
            self.push_scope();
        }
        let mut terminated = false;
        for stmt in &block.stmts {
            if terminated {
                break;
            }
            if self.check_stmt(stmt) {
                terminated = true;
            }
        }
        if create_scope {
            if !terminated {
                let top_idx = self.defer_reads.len().saturating_sub(1);
                self.check_defer_reads_down_to(top_idx);
                self.apply_defer_moves_down_to(top_idx);
            }
            self.pop_scope();
        }
        terminated
    }

    fn check_stmt(&mut self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::ShortVarDecl { name, value, .. } => {
                self.check_expr(value);
                let ty = self.infer_expr_type(value);
                let origin = self.expr_local_ref_origin(value);
                let region = self.expr_escape_region(value);
                let tainted = self.expr_zero_on_free_tainted(value);
                self.consume_into_binding(name, value);
                let sources = self.expr_sources(value);
                self.bind_var(name.clone(), ty, None, origin, region, tainted);
                self.set_sources(name, sources);
                false
            }
            Stmt::VarDecl {
                name,
                ty: ty_expr,
                value,
                ..
            } => {
                let (origin, region, tainted) = if let Some(val) = value {
                    self.check_expr(val);
                    (
                        self.expr_local_ref_origin(val),
                        self.expr_escape_region(val),
                        self.expr_zero_on_free_tainted(val),
                    )
                } else {
                    (None, None, false)
                };
                let var_ty = ty_expr
                    .as_ref()
                    .and_then(|t| self.resolve_type_readonly(t))
                    .or_else(|| value.as_ref().and_then(|v| self.infer_expr_type(v)));
                if let Some(val) = value {
                    self.consume_into_binding(name, val);
                }
                let sources = value
                    .as_ref()
                    .map_or_else(Sources::default, |v| self.expr_sources(v));
                self.bind_var(name.clone(), var_ty, None, origin, region, tainted);
                self.set_sources(name, sources);
                false
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => {
                if matches!(&target.kind, ExprKind::Ident(n) if n == "_") {
                    self.check_expr(value);
                    self.consume_into_binding("_", value);
                    return false;
                }
                self.check_match_source_unchanged(target, span);
                if let ExprKind::Ident(name) = &target.kind {
                    // ตรวจ RHS ก่อนเสมอเพื่อให้ `x = use(x)` หลัง `move` ยังถูกจับ E0208
                    self.check_expr(value);
                    let origin = self.expr_local_ref_origin(value);
                    let region = self.expr_escape_region(value);
                    let tainted = self.expr_zero_on_free_tainted(value);
                    let target_depth = self.lookup_var(name).map(|v| v.declared_scope_depth);
                    if let (Some(reg), Some(td)) = (region, target_depth)
                        && td < reg.scope_depth
                    {
                        self.emit_with_edit(
                            "E0209",
                            "arena_escape",
                            span.clone(),
                            format!(
                                "value allocated in `@arena` (region #{}) cannot be assigned to outer variable `{name}`",
                                reg.id
                            ),
                            format!(
                                "ห้ามกำหนดค่าที่จองใน `@arena` (region #{}) ให้กับตัวแปร `{name}` ที่อยู่ขอบเขตชั้นนอก",
                                reg.id
                            ),
                            SuggestedEdit {
                                span: span.clone(),
                                replacement: format!("/* move @arena outside `{name}` */"),
                                description:
                                    "ย้าย `@arena` ออกไปยังขอบเขตชั้นนอก หรือคัดลอกเป็นค่า Copy scalar แทน"
                                        .to_string(),
                            },
                        );
                    }
                    let own_reach = target_depth.map_or(REACH_NONE, |d| d + 1);
                    let value_sources = self.expr_sources(value);
                    self.check_local_ref_escape_to_var(name, own_reach, origin, span);
                    // `x = x` เป็น no-op ใน `vex-ir` จึงไม่ถือว่าโอนความเป็นเจ้าของ
                    if !matches!(&value.kind, ExprKind::Ident(src) if src == name) {
                        self.consume_owned(value);
                    }
                    if let Some(var) = self.lookup_var_mut(name) {
                        var.state = MoveState::Live;
                        var.local_ref_origin = origin;
                        var.escape_region = region;
                        var.zero_on_free_tainted = tainted;
                    }
                    self.set_sources(name, value_sources);
                    return false;
                }
                // การกำหนดค่าให้ฟิลด์หรือผ่าน pointer ต้องมี place ต้นทางที่ยัง Live
                self.check_place_read(target);
                self.check_expr(value);
                let value_origin = self.expr_local_ref_origin(value);
                let value_region = self.expr_escape_region(value);
                let value_tainted = self.expr_zero_on_free_tainted(value);
                if matches!(target.kind, ExprKind::Index { .. }) && self.expr_owns_container(value)
                {
                    self.emit_owned_element_forbidden(value);
                } else {
                    self.consume_owned(value);
                }
                let root = Self::extract_place_path(target).map(|p| p.root);
                let label = root.clone().unwrap_or_else(|| Self::expr_snippet(target));
                // ตัดสินจากหน่วยความจำที่เขียนถึงจริง ไม่ใช่จากตัวแปรที่ใช้เขียน (`BUG-028`)
                let target_reach = self.write_reach(target);
                let value_sources = self.expr_sources(value);
                let memory = self
                    .target_memory(target)
                    .map(|base| self.raw_sources(base).memory(false));
                if let Some(memory) = &memory {
                    self.check_param_store(memory, &value_sources, span);
                }
                self.store_sources(
                    root.as_deref(),
                    memory.as_ref(),
                    &value_sources,
                    value_region,
                    value_tainted,
                );
                self.check_local_ref_escape_to_var(&label, target_reach, value_origin, span);
                let escapes = value_region.is_some_and(|reg| target_reach <= reg.scope_depth);
                if escapes {
                    let is_alias = value_region.is_some_and(|reg| {
                        self.lookup_var(&label)
                            .is_none_or(|v| v.declared_scope_depth >= reg.scope_depth)
                    });
                    let (en, th) = if is_alias {
                        (
                            format!(
                                "value allocated in `@arena` cannot be stored through `{label}`, which points to memory that outlives the arena"
                            ),
                            format!(
                                "ห้ามเก็บค่าที่จองใน `@arena` ผ่าน `{label}` เพราะ `{label}` ชี้หน่วยความจำที่อยู่นานกว่า arena นั้น"
                            ),
                        )
                    } else {
                        (
                            format!(
                                "value allocated in `@arena` cannot escape through outer target `{label}`"
                            ),
                            format!("ห้ามส่งค่าที่จองใน `@arena` ออกไปยังขอบเขตชั้นนอกผ่าน `{label}`"),
                        )
                    };
                    self.emit_with_edit(
                        "E0209",
                        "arena_escape",
                        span.clone(),
                        en,
                        th,
                        SuggestedEdit {
                            span: span.clone(),
                            replacement: format!("/* move @arena outside `{label}` */"),
                            description:
                                "ย้าย `@arena` ออกไปยังขอบเขตชั้นนอก หรือคัดลอกเป็นค่า Copy scalar แทน"
                                    .to_string(),
                        },
                    );
                }
                if let Some(root) = root {
                    if let Some(var) = self.lookup_var_mut(&root) {
                        if !escapes {
                            var.escape_region =
                                Self::deeper_region(var.escape_region, value_region);
                        }
                        var.local_ref_origin =
                            Self::combine_local_ref_origin(var.local_ref_origin, value_origin);
                    }
                    if value_tainted {
                        self.taint_stored_memory(&root);
                    }
                }
                if matches!(target.kind, ExprKind::Field { .. })
                    && value_origin == Some(LocalRefOrigin::InoutParam)
                {
                    self.emit_with_edit(
                        "E0209",
                        "ref_escape",
                        span.clone(),
                        "cannot store a reference derived from an `inout` parameter inside a struct field",
                        "ห้ามเก็บการอ้างอิงที่มาจากพารามิเตอร์ `inout` ลงในฟิลด์ของ struct",
                        SuggestedEdit {
                            span: value.span.clone(),
                            replacement: "/* copy value instead of storing &inout */".to_string(),
                            description: "คัดลอกค่าแทนการเก็บ pointer ของพารามิเตอร์ `inout` ลง struct"
                                .to_string(),
                        },
                    );
                }
                false
            }
            Stmt::If(if_stmt) => self.check_if(if_stmt),
            Stmt::Match(m) => self.check_match(m),
            Stmt::For(for_stmt) => {
                self.check_for(for_stmt);
                false
            }
            Stmt::Return { value, .. } => {
                if let Some(expr) = value {
                    self.check_expr(expr);
                    if let Some(origin) = self.expr_local_ref_origin(expr) {
                        let (en, th, desc) = match origin {
                            LocalRefOrigin::LocalStack(_) => (
                                "cannot return a reference to a local variable (second-class reference escapes scope)",
                                "ห้าม `return` การอ้างอิงไปยังตัวแปรท้องถิ่น (Second-Class Reference หลุดออกนอกขอบเขต)",
                                "คืนค่าด้วย copy/move แทนการคืน `&local`",
                            ),
                            LocalRefOrigin::InoutParam => (
                                "cannot return a reference derived from an `inout` parameter",
                                "ห้าม `return` การอ้างอิงที่มาจากพารามิเตอร์ `inout`",
                                "คืนค่าด้วย copy/move แทนการคืน `&inout`",
                            ),
                        };
                        self.emit_with_edit(
                            "E0209",
                            "ref_escape",
                            expr.span.clone(),
                            en,
                            th,
                            SuggestedEdit {
                                span: expr.span.clone(),
                                replacement: Self::strip_addr_of_snippet(expr),
                                description: desc.to_string(),
                            },
                        );
                    } else if self.expr_escape_region(expr).is_some() {
                        self.emit_with_edit(
                            "E0209",
                            "arena_escape",
                            expr.span.clone(),
                            "cannot return a value allocated inside `@arena` (region escape)",
                            "ห้าม `return` ค่าที่จองหน่วยความจำภายใน `@arena` ออกนอกบล็อก (region escape)",
                            SuggestedEdit {
                                span: expr.span.clone(),
                                replacement: "/* return copy scalar or lift @arena */".to_string(),
                                description:
                                    "ย้าย `@arena` ออกไปยัง scope ชั้นนอก หรือคัดลอกเป็นค่า Copy scalar ก่อน `return`"
                                        .to_string(),
                            },
                        );
                    }
                }
                if let Some(expr) = value {
                    self.consume_owned(expr);
                }
                self.check_defer_reads_down_to(0);
                true
            }
            Stmt::Break { .. } => {
                self.apply_loop_defer_moves();
                if let Some(frame) = self.loop_frames.last_mut() {
                    let snap = self.scopes.clone();
                    frame.break_snapshots.push(snap);
                }
                true
            }
            Stmt::Continue { .. } => {
                self.apply_loop_defer_moves();
                if let Some(frame) = self.loop_frames.last_mut() {
                    let snap = self.scopes.clone();
                    frame.continue_snapshots.push(snap);
                }
                true
            }
            Stmt::Unsafe { body, .. } => self.check_block(body, true),
            Stmt::ContractCheck { cond, .. } => {
                self.check_contract(cond);
                false
            }
            Stmt::Arena {
                size,
                zero_on_free,
                body,
                ..
            } => {
                self.check_expr(size);
                let id = self.next_region_id;
                self.next_region_id += 1;
                let tag = RegionTag {
                    id,
                    scope_depth: self.scopes.len(),
                    zero_on_free: *zero_on_free,
                };
                self.region_stack.push(tag);
                let term = self.check_block(body, true);
                let _ = self.region_stack.pop();
                term
            }
            Stmt::Defer { body, .. } => {
                // `BUG-006`: รัน Stage-2 ครบทุกกฎ (region escape, `INH-002` taint, exclusivity, live-ness)
                // ภายใต้ `region_stack` ปัจจุบัน (ตรงตาม §5.1) โดย snapshot/restore เฉพาะ `MoveState`
                // เพื่อไม่ให้ `move` ใน `defer` ทำให้ตัวแปรตายก่อนคำสั่งถัดไปใน body ทำงาน
                let saved_states: Vec<Vec<(String, MoveState)>> = self
                    .scopes
                    .iter()
                    .map(|sc| {
                        sc.iter()
                            .map(|(k, v)| (k.clone(), v.state.clone()))
                            .collect()
                    })
                    .collect();
                match body {
                    DeferBody::Block(block) => {
                        let _ = self.check_block(block, true);
                    }
                    DeferBody::Expr(expr) => {
                        self.check_expr(expr);
                    }
                }
                // `defer` ที่ลงทะเบียนก่อนหน้าจะรันทีหลัง (LIFO) จึงห้ามแตะตัวแปรที่ `defer` นี้โอนออกไปแล้ว
                self.check_defer_reads_down_to(0);
                let mut moves = Vec::new();
                for (sc, saved) in self.scopes.iter_mut().zip(saved_states) {
                    for (name, state) in saved {
                        if let Some(var) = sc.get_mut(&name) {
                            if state == MoveState::Live
                                && let Some(span) = var.state.move_span()
                            {
                                moves.push((name, span.clone()));
                            }
                            var.state = state;
                        }
                    }
                }
                if let Some(top) = self.defer_moves.last_mut() {
                    top.extend(moves);
                }
                let mut reads = Vec::new();
                match body {
                    DeferBody::Block(block) => Self::collect_block_reads(block, &mut reads),
                    DeferBody::Expr(expr) => Self::collect_expr_reads(expr, &mut reads),
                }
                if let Some(top) = self.defer_reads.last_mut() {
                    top.extend(reads);
                }
                false
            }
            Stmt::Expr { expr, .. } => {
                self.check_expr(expr);
                self.consume_into_binding("_", expr);
                false
            }
        }
    }

    fn type_owns_container(&self, ty: &Type) -> bool {
        ty.owns_container(&self.structs, &self.enums)
    }

    fn expr_owns_container(&self, expr: &Expr) -> bool {
        self.infer_expr_type(expr)
            .is_some_and(|t| self.type_owns_container(&t))
    }

    /// โอนความเป็นเจ้าของของ `value` ให้ตัวแปรใหม่; การทิ้งลง `_` ไม่โอนค่าที่ยังมีเจ้าของเดิมอยู่
    fn consume_into_binding(&mut self, name: &str, value: &Expr) {
        if name != "_" || !is_place_expr(value) {
            self.consume_owned(value);
        }
    }

    /// บันทึกการโอนความเป็นเจ้าของ container ออกจากทุกตัวแปรที่ `expr` นำค่าไป (`D-025`)
    ///
    /// ต้องสอดคล้องกับ `mark_moved` ใน `vex-ir` ซึ่งปลดการ free ของตัวแปรต้นทางชุดเดียวกัน
    fn consume_owned(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let Some(var) = self.lookup_var(name) else {
                    return;
                };
                if !var.ty.as_ref().is_some_and(|t| self.type_owns_container(t)) {
                    return;
                }
                if var.is_inout_param || var.is_let_param {
                    self.emit_move_out_of_borrowed_param(name, var.is_inout_param, &expr.span);
                    return;
                }
                if var.is_match_payload {
                    self.emit_move_out_of_match_payload(name, &expr.span);
                    return;
                }
                self.check_match_source_unchanged(expr, &expr.span);
                // จับการโอนตัวแปรเดียวกันซ้ำในนิพจน์เดียว เช่น `Pair { a: v, b: v }`
                self.check_var_live(name, &expr.span);
                if let Some(var) = self.lookup_var_mut(name) {
                    var.state = MoveState::Moved(expr.span.clone());
                }
            }
            ExprKind::Field { .. }
            | ExprKind::Index { .. }
            | ExprKind::Unary {
                op: UnaryOp::Deref, ..
            } => {
                if !self.expr_owns_container(expr) {
                    return;
                }
                if let Some(root) = self.match_payload_root(expr) {
                    self.emit_move_out_of_match_payload(&root, &expr.span);
                    return;
                }
                self.check_match_source_unchanged(expr, &expr.span);
                let Some(root) = self.movable_field_root(expr).map(str::to_string) else {
                    self.emit_partial_move(expr);
                    return;
                };
                // ย้ายออกหนึ่งฟิลด์แล้วห้ามใช้ทั้งตัวแปร; ฟิลด์ที่เหลือยังถูกคืนตอนออก scope
                self.check_var_live(&root, &expr.span);
                if let Some(var) = self.lookup_var_mut(&root) {
                    var.state = MoveState::Moved(expr.span.clone());
                }
            }
            ExprKind::Dbg { expr: inner } => self.consume_owned(inner),
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Ident(n) if matches!(n.as_str(), "Ok" | "Err")) => {
                for arg in args {
                    self.consume_owned(&arg.expr);
                }
            }
            ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
                for f in fields {
                    self.consume_owned(&f.value);
                }
            }
            ExprKind::EnumVariant { args, .. } => {
                for arg in args {
                    self.consume_owned(arg);
                }
            }
            _ => {}
        }
    }

    fn emit_move_out_of_borrowed_param(&mut self, name: &str, is_inout: bool, span: &Span) {
        let (kind, mode) = if is_inout {
            ("cannot_move_inout_param", "inout")
        } else {
            ("cannot_move_let_param", "let")
        };
        self.emit_with_edit(
            "E0204",
            kind,
            span.clone(),
            format!(
                "cannot move owned container out of `{mode}` parameter `{name}` (caller retains ownership)"
            ),
            format!(
                "ห้ามโอน container ออกจากพารามิเตอร์ `{mode}` (`{name}`) เนื่องจากผู้เรียกยังคงเป็นเจ้าของ"
            ),
            SuggestedEdit {
                span: span.clone(),
                replacement: name.to_string(),
                description: format!("เปลี่ยนหัวฟังก์ชันของพารามิเตอร์ `{name}` เป็น `move {name} ...`"),
            },
        );
    }

    /// คืนชื่อตัวแปรราก เมื่อ `expr` อ่านผ่านชื่อที่ `match` แกะออกมาและตัวแปรนั้นถือ container อยู่
    fn match_payload_root(&self, expr: &Expr) -> Option<String> {
        let root = Self::extract_place_path(expr)?.root;
        self.lookup_var(&root)
            .is_some_and(|v| {
                v.is_match_payload && v.ty.as_ref().is_none_or(|t| self.type_owns_container(t))
            })
            .then_some(root)
    }

    fn emit_move_out_of_match_payload(&mut self, name: &str, span: &Span) {
        self.emit_with_edit(
            "E0204",
            "cannot_move_match_payload",
            span.clone(),
            format!(
                "cannot move an owned container out of `{name}`: the matched value still owns it"
            ),
            format!("ห้ามย้าย container ออกจาก `{name}` เพราะค่าที่ `match` อยู่ยังเป็นเจ้าของ"),
            SuggestedEdit {
                span: span.clone(),
                replacement: name.to_string(),
                description: format!("อ่าน `{name}` ภายในแขนนี้ หรือใช้ `?` เพื่อย้ายค่าออกจาก `Result`"),
            },
        );
    }

    /// ห้ามแก้หรือย้ายตัวแปรต้นทางระหว่างที่แขนของ `match` ยังอ่าน container ข้างในอยู่ (`D-028` ข้อ 6)
    fn check_match_source_unchanged(&mut self, place: &Expr, span: &Span) {
        let Some(path) = Self::extract_place_path(place) else {
            return;
        };
        let Some(depth) = self.lookup_var(&path.root).map(|v| v.declared_scope_depth) else {
            return;
        };
        if !self
            .match_sources
            .iter()
            .any(|s| s.scope_depth == depth && s.path.overlaps(&path))
        {
            return;
        }
        let name = path.display();
        self.emit_with_edit(
            "E0204",
            "match_source_in_use",
            span.clone(),
            format!(
                "cannot change or move `{name}` while `match` is reading the container inside it"
            ),
            format!("ห้ามแก้หรือย้าย `{name}` ระหว่างที่ `match` ยังอ่าน container ข้างในอยู่"),
            SuggestedEdit {
                span: span.clone(),
                replacement: name.clone(),
                description: format!("ย้ายการแก้ไข `{name}` ไปไว้หลังจบ `match`"),
            },
        );
    }

    /// คืนตัวแปรรากเมื่อย้าย container ออกจากฟิลด์ `a.b.c` ได้อย่างปลอดภัย (`D-026`)
    ///
    /// รากต้องเป็นตัวแปรที่ฟังก์ชันนี้เป็นเจ้าของ และฟิลด์ต้องแทนสถานะ "ย้ายออกแล้ว" ด้วย null ได้ทั้งหมด
    fn movable_field_root<'e>(&self, expr: &'e Expr) -> Option<&'e str> {
        fn root(expr: &Expr) -> Option<&str> {
            match &expr.kind {
                ExprKind::Ident(name) => Some(name),
                ExprKind::Field { base, .. } => root(base),
                _ => None,
            }
        }
        if !matches!(expr.kind, ExprKind::Field { .. }) {
            return None;
        }
        let name = root(expr)?;
        let var = self.lookup_var(name)?;
        let ty = self.infer_expr_type(expr)?;
        (!var.is_inout_param && !var.is_let_param && self.is_nullable_owned(&ty)).then_some(name)
    }

    fn is_nullable_owned(&self, ty: &Type) -> bool {
        match ty {
            Type::Vec(_) | Type::Map { .. } | Type::SlotMap(_) => true,
            Type::Struct(name) => self.structs.get(name).is_some_and(|info| {
                info.fields
                    .iter()
                    .all(|f| !self.type_owns_container(&f.ty) || self.is_nullable_owned(&f.ty))
            }),
            _ => false,
        }
    }

    /// ค่าชั่วคราวที่ใช้แบบยืม (receiver/อาร์กิวเมนต์ `let`) ถูกคืนเมื่อจบ statement จึงโอนตัวแปรที่ห่ออยู่ไปด้วย
    fn consume_temporary(&mut self, expr: &Expr) {
        if !is_place_expr(expr) && self.expr_owns_container(expr) {
            self.consume_owned(expr);
        }
    }

    fn emit_partial_move(&mut self, expr: &Expr) {
        self.emit_with_edit(
            "E0204",
            "partial_move_forbidden",
            expr.span.clone(),
            "partial or indirect `move` is not allowed; move the whole variable instead",
            "ห้าม `move` เฉพาะบางฟิลด์/สมาชิก slice หรือผ่าน pointer ต้อง `move` ทั้งตัวแปร",
            SuggestedEdit {
                span: expr.span.clone(),
                replacement: Self::expr_snippet(expr),
                description: "ย้ายค่าทั้งตัวแปร หรือใช้งานฟิลด์ผ่านตัวแปรเดิมโดยไม่โอนออก".to_string(),
            },
        );
    }

    /// ปฏิเสธการเก็บค่าที่เป็นเจ้าของ container ลงใน container/slice (`D-025`, `KL-006`)
    ///
    /// `get` คัดลอกสมาชิกออกมาแบบ bitwise จึงทำให้มีเจ้าของซ้ำสองราย และ runtime ไม่ free สมาชิกซ้อน
    fn emit_owned_element_forbidden(&mut self, value: &Expr) {
        self.emit_with_edit(
            "E0204",
            "owned_container_element",
            value.span.clone(),
            "cannot store a value that owns a `Vec`/`Map`/`SlotMap` inside another container or slice",
            "ห้ามเก็บค่าที่เป็นเจ้าของ `Vec`/`Map`/`SlotMap` ลงใน container หรือ slice อื่น",
            SuggestedEdit {
                span: value.span.clone(),
                replacement: Self::expr_snippet(value),
                description: "รวมสมาชิกไว้ใน `Vec` แบนตัวเดียว แล้วเก็บ struct `{ start, len }` แทนการซ้อน container".to_string(),
            },
        );
    }

    /// ทำเครื่องหมาย `Moved` ให้ตัวแปรที่ `defer` ของ scope ตั้งแต่ `start_idx` โอนออกไปแล้ว
    fn apply_defer_moves_down_to(&mut self, start_idx: usize) {
        let moves: Vec<(String, Span)> = self
            .defer_moves
            .iter()
            .skip(start_idx)
            .flat_map(|v| v.iter().cloned())
            .collect();
        for (name, span) in moves {
            if let Some(var) = self.lookup_var_mut(&name) {
                var.state = MoveState::Moved(span);
            }
        }
    }

    fn apply_loop_defer_moves(&mut self) {
        if let Some(depth) = self.loop_frames.last().map(|f| f.scope_depth) {
            self.apply_defer_moves_down_to(depth);
        }
    }

    /// ตรวจเงื่อนไข contract โดยเห็นเฉพาะพารามิเตอร์ (คู่กับ `lower_contract`)
    fn check_contract(&mut self, cond: &Expr) {
        let mut inner_scopes = self.scopes.split_off(1.min(self.scopes.len()));
        let ensures = std::mem::take(&mut self.ensures);
        self.check_expr(cond);
        self.ensures = ensures;
        self.scopes.append(&mut inner_scopes);
    }

    fn check_if(&mut self, if_stmt: &IfStmt) -> bool {
        self.check_expr(&if_stmt.cond);
        let before = self.scopes.clone();

        let then_term = self.check_block(&if_stmt.then_block, true);
        let then_after = self.scopes.clone();

        self.scopes = before;
        let else_term = match &if_stmt.else_branch {
            Some(ElseBranch::If(nested)) => self.check_if(nested),
            Some(ElseBranch::Block(block)) => self.check_block(block, true),
            None => false,
        };
        let else_after = self.scopes.clone();

        match (then_term, else_term) {
            (true, true) => {
                self.scopes = then_after;
                true
            }
            (true, false) => {
                // แขนง then จบการไหลแล้ว (เช่น return) จึงคงสถานะของแขนง else ต่อได้
                self.scopes = else_after;
                false
            }
            (false, true) => {
                self.scopes = then_after;
                false
            }
            (false, false) => {
                self.scopes = Self::join_snapshots(&[then_after, else_after]);
                false
            }
        }
    }

    fn check_match(&mut self, m: &MatchStmt) -> bool {
        let value = &m.scrutinee;
        self.check_expr(value);
        let ty = self.infer_expr_type(value);
        let origin = self.expr_local_ref_origin(value);
        let region = self.expr_escape_region(value);
        let tainted = self.expr_zero_on_free_tainted(value);
        let sources = self.expr_sources(value);
        // ข้อความใน `Err` ใช้กฎเดียวกับ `?` (`D-036`)
        let (err_origin, err_region) = self.error_payload_refs(value);
        let is_result = matches!(ty, Some(Type::Result { .. }));
        let owns = ty.as_ref().is_none_or(|t| self.type_owns_container(t));
        // ค่าชั่วคราวถูกคืนเมื่อจบ `match` จึงโอนตัวแปรที่ห่ออยู่ไปด้วย (คู่กับ `lower_match`)
        self.consume_temporary(value);
        let sources_before = self.match_sources.len();
        if owns && is_place_expr(value) {
            let mut place = value;
            while let ExprKind::Dbg { expr: inner } = &place.kind {
                place = inner;
            }
            let source = Self::extract_place_path(place).and_then(|path| {
                let scope_depth = self.lookup_var(&path.root)?.declared_scope_depth;
                Some(MatchSource { path, scope_depth })
            });
            match source {
                Some(s) => self.match_sources.push(s),
                // หาตัวแปรต้นทางไม่ได้ จึงคุ้มครอง container ข้างในไม่ได้ (`P1`)
                None => self.emit_partial_move(value),
            }
        }

        let before = self.scopes.clone();
        let mut open_ends = Vec::new();
        for arm in &m.arms {
            self.scopes.clone_from(&before);
            self.push_scope();
            let (origin, region) = if is_result && arm.variant == "Err" {
                (err_origin, err_region)
            } else {
                (origin, region)
            };
            for (i, (name, _)) in arm.bindings.iter().enumerate() {
                let field_ty = self.variant_field_type(ty.as_ref(), &arm.variant, i);
                let holds_ref = field_ty
                    .as_ref()
                    .is_none_or(|t| t.can_hold_region_ref(&self.structs));
                self.bind_var(
                    name.clone(),
                    field_ty,
                    None,
                    origin.filter(|_| holds_ref),
                    region.filter(|_| holds_ref),
                    tainted,
                );
                if holds_ref {
                    let payload = sources.clone().field(
                        &format!("{}.{i}", arm.variant),
                        ty.as_ref(),
                        self.lookup_var(name).and_then(|v| v.ty.as_ref()),
                    );
                    self.set_sources(name, payload);
                }
                if let Some(var) = self.scopes.last_mut().and_then(|s| s.get_mut(name)) {
                    var.is_match_payload = true;
                }
            }
            let terminated = self.check_block(&arm.body, false);
            if !terminated {
                let top_idx = self.defer_reads.len().saturating_sub(1);
                self.check_defer_reads_down_to(top_idx);
                self.apply_defer_moves_down_to(top_idx);
            }
            self.pop_scope();
            if !terminated {
                open_ends.push(self.scopes.clone());
            }
        }
        if let Some(block) = &m.else_block {
            self.scopes.clone_from(&before);
            if !self.check_block(block, true) {
                open_ends.push(self.scopes.clone());
            }
        }
        self.match_sources.truncate(sources_before);
        if open_ends.is_empty() {
            return true;
        }
        self.scopes = Self::join_snapshots(&open_ends);
        false
    }

    /// ชนิดของ field ลำดับ `idx` ใน variant ที่ `match` แกะออกมา
    fn variant_field_type(&self, ty: Option<&Type>, variant: &str, idx: usize) -> Option<Type> {
        match ty? {
            Type::Result { ok, .. } if variant == "Ok" => Some((**ok).clone()),
            Type::Result { err, .. } if variant == "Err" => Some((**err).clone()),
            Type::Enum(name) => self
                .enums
                .get(name)?
                .variants
                .iter()
                .find(|v| v.name == variant)?
                .fields
                .get(idx)
                .cloned(),
            _ => None,
        }
    }

    fn check_for(&mut self, for_stmt: &ForStmt) {
        match for_stmt {
            ForStmt::Infinite { body, span } => {
                self.check_for_parts(None, None, None, body, span, false);
            }
            ForStmt::While { cond, body, span } => {
                self.check_for_parts(None, Some(cond), None, body, span, true);
            }
            ForStmt::Classic {
                init,
                cond,
                post,
                body,
                span,
            } => {
                self.push_scope();
                if let Some(init_stmt) = init {
                    let _ = self.check_stmt(init_stmt);
                }
                self.check_for_parts(
                    None,
                    cond.as_ref(),
                    post.as_deref(),
                    body,
                    span,
                    cond.is_some(),
                );
                self.pop_scope();
            }
        }
    }

    fn check_for_parts(
        &mut self,
        _unused_init: Option<&Stmt>,
        cond: Option<&Expr>,
        post: Option<&Stmt>,
        body: &Block,
        loop_span: &Span,
        cond_can_skip_body: bool,
    ) {
        if let Some(c) = cond {
            self.check_expr(c);
        }
        let pre_entry = self.scopes.clone();
        // ข้อมูลที่เปลี่ยนท้ายรอบมีผลกับต้นรอบถัดไป จึงตรวจ body ซ้ำจนไม่มีอะไรเปลี่ยน (`BUG-028`)
        // ข้อมูลขยับได้ทางเดียวและมีจำนวนขั้นจำกัด จึงจบเสมอ และลูปทั่วไปตรวจรอบเดียว
        let diagnostics_before = self.diagnostics.len();
        let region_before = self.next_region_id;
        let mut entry = pre_entry.clone();
        let (mut exit_snaps, back_edge_snap) = loop {
            let (exits, back_edge) = self.check_loop_body(cond, post, body, loop_span);
            let changed = back_edge
                .as_ref()
                .is_some_and(|be| Self::absorb_flow_facts(&mut entry, be));
            if !changed {
                break (exits, back_edge);
            }
            self.diagnostics.truncate(diagnostics_before);
            self.next_region_id = region_before;
            self.scopes.clone_from(&entry);
        };

        if cond_can_skip_body {
            exit_snaps.push(pre_entry);
            if let Some(be) = back_edge_snap {
                exit_snaps.push(be);
            }
        }
        if !exit_snaps.is_empty() {
            self.scopes = Self::join_snapshots(&exit_snaps);
        }
    }

    /// ตรวจ body ของลูปหนึ่งรอบ คืนสถานะที่จุด `break` และสถานะท้ายรอบ
    fn check_loop_body(
        &mut self,
        cond: Option<&Expr>,
        post: Option<&Stmt>,
        body: &Block,
        loop_span: &Span,
    ) -> (Vec<ScopeSnapshot>, Option<ScopeSnapshot>) {
        let pre_live_outer = self.collect_live_outer_vars(loop_span);

        self.loop_depth += 1;
        self.loop_frames.push(LoopFrame {
            scope_depth: self.scopes.len(),
            pre_live_outer,
            continue_snapshots: Vec::new(),
            break_snapshots: Vec::new(),
        });

        let body_term = self.check_block(body, true);
        let body_after = self.scopes.clone();

        let Some(mut frame) = self.loop_frames.pop() else {
            self.loop_depth -= 1;
            return (Vec::new(), None);
        };
        if !body_term {
            frame.continue_snapshots.push(body_after);
        }

        // ตรวจ back-edge (ทั้งจาก fallthrough และจาก `continue` หลังผ่าน `post`)
        let mut back_edge_snap: Option<ScopeSnapshot> = None;
        if !frame.continue_snapshots.is_empty() {
            let joined_cont = Self::join_snapshots(&frame.continue_snapshots);
            self.scopes = joined_cont;
            if let Some(post_stmt) = post {
                let _ = self.check_stmt(post_stmt);
            }
            if let Some(c) = cond {
                self.check_expr(c);
            }
            self.check_loop_back_edge(&frame.pre_live_outer);
            back_edge_snap = Some(self.scopes.clone());
        }
        self.loop_depth -= 1;
        (frame.break_snapshots, back_edge_snap)
    }

    /// รวมข้อมูลอายุและ taint จากท้ายรอบเข้ากับต้นรอบ คืน `true` เมื่อต้นรอบเปลี่ยน (ไม่แตะสถานะ `move`)
    fn absorb_flow_facts(entry: &mut ScopeSnapshot, back_edge: &ScopeSnapshot) -> bool {
        let mut changed = false;
        for (scope, later) in entry.iter_mut().zip(back_edge) {
            for (name, var) in scope.iter_mut() {
                let Some(new) = later.get(name) else {
                    continue;
                };
                let depth = |r: Option<RegionTag>| r.map(|r| r.scope_depth);
                let region = Self::deeper_region(var.escape_region, new.escape_region);
                let origin =
                    Self::combine_local_ref_origin(var.local_ref_origin, new.local_ref_origin);
                changed |= var.sources.absorb(&new.sources);
                if depth(region) != depth(var.escape_region)
                    || origin != var.local_ref_origin
                    || new.zero_on_free_tainted && !var.zero_on_free_tainted
                {
                    changed = true;
                    var.escape_region = region;
                    var.local_ref_origin = origin;
                    var.zero_on_free_tainted |= new.zero_on_free_tainted;
                }
            }
        }
        changed
    }

    fn collect_live_outer_vars(&self, span: &Span) -> Vec<(String, Span)> {
        let mut out = Vec::new();
        for scope in &self.scopes {
            for (name, var) in scope {
                if var.declared_loop_depth <= self.loop_depth && var.state == MoveState::Live {
                    out.push((name.clone(), span.clone()));
                }
            }
        }
        out
    }

    fn check_loop_back_edge(&mut self, pre_live_outer: &[(String, Span)]) {
        for (name, loop_span) in pre_live_outer {
            let moved_span = self
                .lookup_var(name)
                .and_then(|v| v.state.move_span().cloned());
            if let Some(m_span) = moved_span {
                self.emit_with_edit(
                    "E0208",
                    "use_after_move",
                    m_span.clone(),
                    format!("variable `{name}` moved inside `for` loop without being re-initialized on every iteration"),
                    format!("ตัวแปร `{name}` ถูก `move` ภายในลูป `for` โดยไม่ได้กำหนดค่าใหม่ให้ครบทุกรอบ"),
                    SuggestedEdit {
                        span: m_span,
                        replacement: name.clone(),
                        description: format!(
                            "นำ `move` ออกจาก `{name}` ในลูป หรือกำหนดค่า `{name} = ...` ใหม่ก่อนจบแต่ละรอบ (ลูปเริ่มที่บรรทัด {})",
                            loop_span.line
                        ),
                    },
                );
            }
        }
    }

    fn join_snapshots(snaps: &[ScopeSnapshot]) -> ScopeSnapshot {
        let Some(first) = snaps.first() else {
            return Vec::new();
        };
        let mut out = first.clone();
        for snap in snaps.iter().skip(1) {
            for (out_scope, in_scope) in out.iter_mut().zip(snap.iter()) {
                for (name, out_var) in out_scope.iter_mut() {
                    if let Some(in_var) = in_scope.get(name) {
                        out_var.state = MoveState::join(&out_var.state, &in_var.state);
                        if out_var.local_ref_origin.is_none() {
                            out_var.local_ref_origin = in_var.local_ref_origin;
                        }
                        out_var.escape_region =
                            Self::deeper_region(out_var.escape_region, in_var.escape_region);
                        out_var.zero_on_free_tainted |= in_var.zero_on_free_tainted;
                        out_var.sources.absorb(&in_var.sources);
                    }
                }
            }
        }
        out
    }

    fn check_defer_reads_down_to(&mut self, start_idx: usize) {
        let snapshot: Vec<(String, Span)> = self
            .defer_reads
            .iter()
            .skip(start_idx)
            .flat_map(|v| v.iter().cloned())
            .collect();
        for (name, use_span) in snapshot {
            self.check_var_live(&name, &use_span);
        }
    }

    fn check_var_live(&mut self, name: &str, use_span: &Span) {
        let Some(var) = self.lookup_var(name) else {
            return;
        };
        if let Some(move_span) = var.state.move_span().cloned() {
            let state_label = match var.state {
                MoveState::Moved(_) => "moved",
                MoveState::MaybeMoved(_) => "maybe moved",
                MoveState::Live => return,
            };
            self.emit_with_edit(
                "E0208",
                "use_after_move",
                use_span.clone(),
                format!(
                    "use of {state_label} variable `{name}` (moved at {}:{}:{})",
                    move_span.file, move_span.line, move_span.col
                ),
                format!(
                    "ใช้งานตัวแปร `{name}` หลังจากถูก `move` แล้ว (สถานะ: {state_label} ที่ {}:{}:{})",
                    move_span.file, move_span.line, move_span.col
                ),
                SuggestedEdit {
                    span: move_span,
                    replacement: name.to_string(),
                    description: format!(
                        "นำ `move` ออกจากจุดส่ง `{name}` หรือย้ายการใช้งานมาไว้ก่อนจุด `move`"
                    ),
                },
            );
        }
    }

    fn check_place_read(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Ident(name) => self.check_var_live(name, &expr.span),
            ExprKind::Field { base, .. } => self.check_place_read(base),
            ExprKind::Unary { operand, .. } => self.check_expr(operand),
            _ => self.check_expr(expr),
        }
    }

    fn check_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::IntLit(_)
            | ExprKind::UnitLit { .. }
            | ExprKind::FloatLit(_)
            | ExprKind::StrLit(_)
            | ExprKind::BoolLit(_) => {}
            ExprKind::Ident(name) => self.check_var_live(name, &expr.span),
            ExprKind::Unary { operand, .. } => self.check_expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.check_expr(lhs);
                self.check_expr(rhs);
            }
            ExprKind::Call { callee, args } => self.check_call(callee, args),
            ExprKind::Dbg { expr: inner } => {
                self.check_expr(inner);
                if self.expr_zero_on_free_tainted(inner) {
                    self.diagnostics.push(Diagnostic {
                        code: "E0221",
                        kind: "dbg_on_zero_on_free",
                        severity: Severity::Error,
                        span: Some(expr.span.clone()),
                        message_en: "`dbg(...)` is forbidden on data from `@arena(..., zero_on_free)` (INH-002)".to_string(),
                        message_th: "ห้ามใช้ `dbg(...)` กับข้อมูลจาก `@arena(..., zero_on_free)` เพื่อป้องกันข้อมูลลับรั่วไหล (INH-002)".to_string(),
                        suggested_edits: Vec::new(),
                    });
                }
            }
            ExprKind::Field { base, .. } => {
                self.check_expr(base);
                self.consume_temporary(base);
            }
            ExprKind::Try { expr: inner } => {
                self.check_expr(inner);
                // `?` ย้าย payload ออกจาก `Result` ทั้งสองแขนง จึงใช้ `Result` ตัวเดิมซ้ำไม่ได้
                if self.expr_owns_container(inner) {
                    self.consume_owned(inner);
                }
                for cond in self.ensures.clone() {
                    self.check_contract(&cond);
                }
                self.check_try_error_escape(inner);
                // จุด `?` อาจ early-return จึงต้องตรวจตัวแปรใน `defer` ณ จุดนี้ด้วย
                self.check_defer_reads_down_to(0);
            }
            ExprKind::Index { base, index } => {
                self.check_expr(base);
                self.check_expr(index);
            }
            ExprKind::Slice { base, start, end } => {
                self.check_expr(base);
                for bound in [start, end].into_iter().flatten() {
                    self.check_expr(bound);
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for f in fields {
                    self.check_expr(&f.value);
                    if self.expr_local_ref_origin(&f.value) == Some(LocalRefOrigin::InoutParam) {
                        self.emit_with_edit(
                            "E0209",
                            "ref_escape",
                            f.value.span.clone(),
                            format!(
                                "cannot store a reference derived from an `inout` parameter in struct field `{}`",
                                f.name
                            ),
                            format!(
                                "ห้ามเก็บการอ้างอิงที่มาจากพารามิเตอร์ `inout` ลงในฟิลด์ `{}` ของ struct",
                                f.name
                            ),
                            SuggestedEdit {
                                span: f.value.span.clone(),
                                replacement: "/* copy value instead of storing &inout */"
                                    .to_string(),
                                description:
                                    "คัดลอกค่าแทนการเก็บ pointer ของพารามิเตอร์ `inout` ลง struct"
                                        .to_string(),
                            },
                        );
                    }
                }
            }
            ExprKind::GenericStructLit { fields, .. } => {
                for f in fields {
                    self.check_expr(&f.value);
                }
            }
            ExprKind::EnumVariant { args, .. } => {
                for a in args {
                    self.check_expr(a);
                }
            }
            ExprKind::PointerCast { expr: inner, .. } => self.check_expr(inner),
            ExprKind::UnsafeBlock(block) => {
                self.push_scope();
                let mut terminated = false;
                for (idx, stmt) in block.stmts.iter().enumerate() {
                    if terminated {
                        break;
                    }
                    if idx + 1 == block.stmts.len()
                        && let Stmt::Expr { expr: tail, .. } = stmt
                    {
                        // ค่าท้ายบล็อกถูกย้ายออกเป็นผลลัพธ์ของบล็อก
                        self.check_expr(tail);
                        self.consume_owned(tail);
                    } else {
                        terminated = self.check_stmt(stmt);
                    }
                }
                if !terminated {
                    let top_idx = self.defer_reads.len().saturating_sub(1);
                    self.check_defer_reads_down_to(top_idx);
                    self.apply_defer_moves_down_to(top_idx);
                }
                self.pop_scope();
            }
        }
    }

    fn check_call(&mut self, callee: &Expr, args: &[CallArg]) {
        if let ExprKind::Field { base, name } = &callee.kind {
            if self.std_module_alias(base).is_some() {
                for arg in args {
                    self.check_expr(&arg.expr);
                }
                return;
            }
            self.check_expr(base);
            self.consume_temporary(base);
            let mut deepest_arg_region = None;
            let mut any_arg_zero_tainted = false;
            let mut any_arg_local_origin = None;
            for arg in args {
                if arg.mode != ParamMode::Let {
                    let mode_word = Self::mode_name(arg.mode);
                    self.emit_with_edit(
                        "E0204",
                        "param_mode_mismatch",
                        arg.span.clone(),
                        format!(
                            "method `{name}` does not accept `{mode_word}` arguments (expected `let`)"
                        ),
                        format!("เมธอด `{name}` ไม่รับอาร์กิวเมนต์แบบ `{mode_word}` (คาดว่า `let`)"),
                        SuggestedEdit {
                            span: arg.span.clone(),
                            replacement: Self::expr_snippet(&arg.expr),
                            description: format!("นำคำว่า `{mode_word}` ออกจากจุดเรียก `{name}(...)`"),
                        },
                    );
                }
                self.check_expr(&arg.expr);
                deepest_arg_region =
                    Self::deeper_region(deepest_arg_region, self.expr_escape_region(&arg.expr));
                any_arg_zero_tainted |= self.expr_zero_on_free_tainted(&arg.expr);
                any_arg_local_origin = Self::combine_local_ref_origin(
                    any_arg_local_origin,
                    self.expr_local_ref_origin(&arg.expr),
                );
            }
            if name == "must" && self.infer_expr_type(base) == Some(Type::TestingT) {
                for arg in args {
                    if self.expr_owns_container(&arg.expr) {
                        self.consume_owned(&arg.expr);
                    }
                }
            }
            if matches!(name.as_str(), "Insert" | "push" | "insert") {
                let elem_owns = match self.infer_expr_type(base) {
                    Some(Type::SlotMap(elem) | Type::Vec(elem)) => self.type_owns_container(&elem),
                    Some(Type::Map { key, val }) => {
                        self.type_owns_container(&key) || self.type_owns_container(&val)
                    }
                    _ => false,
                };
                if let Some(last) = args.last()
                    && (elem_owns || args.iter().any(|a| self.expr_owns_container(&a.expr)))
                {
                    self.emit_owned_element_forbidden(&last.expr);
                }
            }
            // Local O(n) Type-Directed (`D-016`): SlotMap.Insert / Vec.push / Map.insert ห้ามเก็บค่าจาก @arena ชั้นในลง container ชั้นนอก
            if matches!(name.as_str(), "Insert" | "push" | "insert")
                && let Some(root) = Self::extract_place_path(base).map(|p| p.root)
            {
                let target_reach = self.write_reach(base);
                self.check_local_ref_escape_to_var(
                    &root,
                    target_reach,
                    any_arg_local_origin,
                    &callee.span,
                );
                if let Some(reg) = deepest_arg_region {
                    if target_reach <= reg.scope_depth {
                        self.emit_with_edit(
                            "E0209",
                            "arena_escape",
                            callee.span.clone(),
                            format!(
                                "value allocated in `@arena` (region #{}) cannot be inserted into outer container `{root}`",
                                reg.id
                            ),
                            format!(
                                "ห้ามแทรกค่าที่จองใน `@arena` (region #{}) ลงใน container `{root}` ที่อยู่ขอบเขตชั้นนอก",
                                reg.id
                            ),
                            SuggestedEdit {
                                span: callee.span.clone(),
                                replacement: format!("/* move @arena outside `{root}` */"),
                                description:
                                    "ย้าย `@arena` ออกไปยังขอบเขตชั้นนอก หรือคัดลอกเป็นค่า Copy scalar ก่อนเรียก `Insert`"
                                        .to_string(),
                            },
                        );
                    } else if let Some(var) = self.lookup_var_mut(&root) {
                        var.escape_region = Self::deeper_region(var.escape_region, Some(reg));
                    }
                }
                if let Some(var) = self.lookup_var_mut(&root) {
                    var.local_ref_origin =
                        Self::combine_local_ref_origin(var.local_ref_origin, any_arg_local_origin);
                }
                if any_arg_zero_tainted {
                    self.taint_stored_memory(&root);
                }
                let values = self.args_sources(args);
                let memory = self
                    .target_memory(base)
                    .map(|b| self.raw_sources(b).memory(false));
                if let Some(memory) = &memory {
                    self.check_param_store(memory, &values, &callee.span);
                }
                self.store_sources(
                    Some(&root),
                    memory.as_ref(),
                    &values.nested(1),
                    deepest_arg_region,
                    any_arg_zero_tainted,
                );
            }
            return;
        }

        let ExprKind::Ident(name) = &callee.kind else {
            self.check_expr(callee);
            for arg in args {
                self.check_expr(&arg.expr);
            }
            return;
        };

        // built-in `Ok`/`Err`, primitive cast และ `extern "C"` รับเฉพาะ `let`
        let sig_opt = self.functions.get(name).cloned();
        let is_let_only = matches!(
            name.as_str(),
            "Ok" | "Err" | "arena_alloc" | "arena_str" | "slotmap_new" | "vec_new" | "map_new"
        ) || Type::from_primitive_name(name).is_some()
            || sig_opt.as_ref().is_some_and(|s| s.is_extern);

        if is_let_only {
            for arg in args {
                if arg.mode != ParamMode::Let {
                    let mode_word = Self::mode_name(arg.mode);
                    self.emit_with_edit(
                        "E0204",
                        "param_mode_mismatch",
                        arg.span.clone(),
                        format!(
                            "`{name}` does not accept `{mode_word}` arguments (expected `let`)"
                        ),
                        format!("`{name}` ไม่รับอาร์กิวเมนต์แบบ `{mode_word}` (คาดว่า `let`)"),
                        SuggestedEdit {
                            span: arg.span.clone(),
                            replacement: Self::expr_snippet(&arg.expr),
                            description: format!("นำคำว่า `{mode_word}` ออกจากจุดเรียก `{name}(...)`"),
                        },
                    );
                }
                self.check_expr(&arg.expr);
            }
            if sig_opt.is_some_and(|s| s.is_extern) {
                for arg in args {
                    self.consume_temporary(&arg.expr);
                }
            }
            return;
        }

        let Some(sig) = sig_opt else {
            for arg in args {
                self.check_expr(&arg.expr);
            }
            return;
        };

        // 1) ตรวจความตรงกันของโหมดระหว่างหัวฟังก์ชันกับจุดเรียก
        for (idx, arg) in args.iter().enumerate() {
            let expected = sig.param_modes.get(idx).copied().unwrap_or(ParamMode::Let);
            if arg.mode != expected {
                let exp_word = Self::mode_name(expected);
                let act_word = Self::mode_name(arg.mode);
                let snippet = Self::expr_snippet(&arg.expr);
                let replacement = match expected {
                    ParamMode::Let => snippet,
                    ParamMode::Inout => format!("inout {snippet}"),
                    ParamMode::Move => format!("move {snippet}"),
                };
                self.emit_with_edit(
                    "E0204",
                    "param_mode_mismatch",
                    arg.span.clone(),
                    format!(
                        "argument {} to `{name}` requires `{exp_word}`, found `{act_word}`",
                        idx + 1
                    ),
                    format!(
                        "อาร์กิวเมนต์ที่ {} ของ `{name}` ต้องระบุโหมด `{exp_word}` แต่พบ `{act_word}`",
                        idx + 1
                    ),
                    SuggestedEdit {
                        span: arg.span.clone(),
                        replacement,
                        description: format!("เปลี่ยนโหมดอาร์กิวเมนต์ที่ {} ให้เป็น `{exp_word}`", idx + 1),
                    },
                );
            }

            if arg.mode != ParamMode::Let {
                self.check_match_source_unchanged(&arg.expr, &arg.span);
            }
            if arg.mode == ParamMode::Move {
                if let ExprKind::Ident(var_name) = &arg.expr.kind {
                    if self.lookup_var(var_name).is_some_and(|v| v.is_inout_param) {
                        self.emit_with_edit(
                            "E0204",
                            "cannot_move_inout_param",
                            arg.span.clone(),
                            format!("cannot `move` out of `inout` parameter `{var_name}`"),
                            format!("ห้าม `move` พารามิเตอร์ `inout` (`{var_name}`) ออกนอกฟังก์ชัน"),
                            SuggestedEdit {
                                span: arg.span.clone(),
                                replacement: var_name.clone(),
                                description: format!(
                                    "ส่ง `{var_name}` แบบ `let` หรือ `inout` แทน `move`"
                                ),
                            },
                        );
                    } else if self.lookup_var(var_name).is_some_and(|v| {
                        v.is_let_param && v.ty.as_ref().is_none_or(|t| !t.is_copy(&self.structs))
                    }) {
                        // D-017: พารามิเตอร์ `let` เป็น immutable view ของผู้เรียก ห้ามโอนความเป็นเจ้าของชนิด non-Copy
                        self.emit_with_edit(
                            "E0204",
                            "cannot_move_let_param",
                            arg.span.clone(),
                            format!(
                                "cannot `move` non-Copy `let` parameter `{var_name}` (caller retains ownership)"
                            ),
                            format!(
                                "ห้าม `move` พารามิเตอร์ `let` ชนิด non-Copy (`{var_name}`) เนื่องจากผู้เรียกยังคงเป็นเจ้าของ"
                            ),
                            SuggestedEdit {
                                span: arg.span.clone(),
                                replacement: var_name.clone(),
                                description: format!(
                                    "เปลี่ยนหัวฟังก์ชันของพารามิเตอร์ `{var_name}` เป็น `move {var_name} ...` หรือส่งแบบ `let`"
                                ),
                            },
                        );
                    } else if self.match_payload_root(&arg.expr).is_some() {
                        self.emit_move_out_of_match_payload(var_name, &arg.span);
                    }
                } else if matches!(
                    arg.expr.kind,
                    ExprKind::Field { .. }
                        | ExprKind::Index { .. }
                        | ExprKind::Slice { .. }
                        | ExprKind::Unary {
                            op: UnaryOp::Deref,
                            ..
                        }
                ) && !(self.expr_owns_container(&arg.expr)
                    && self.movable_field_root(&arg.expr).is_some())
                {
                    let snippet = Self::expr_snippet(&arg.expr);
                    self.emit_with_edit(
                        "E0204",
                        "partial_move_forbidden",
                        arg.span.clone(),
                        "partial or indirect `move` is not allowed; move the whole variable instead",
                        "ห้าม `move` เฉพาะบางฟิลด์/สมาชิก slice หรือผ่าน pointer ต้อง `move` ทั้งตัวแปร",
                        SuggestedEdit {
                            span: arg.span.clone(),
                            replacement: snippet,
                            description: "ย้ายค่าทั้งตัวแปรหรือคัดลอกค่าแทน partial/indirect `move`"
                                .to_string(),
                        },
                    );
                }
            }
        }

        // 2) ตรวจความมีชีวิต (Live) ของอาร์กิวเมนต์ก่อนบันทึกการ move
        let mut deepest_arg_region = None;
        let mut any_arg_zero_tainted = false;
        let mut any_arg_local_origin = None;
        for arg in args {
            self.check_expr(&arg.expr);
            deepest_arg_region =
                Self::deeper_region(deepest_arg_region, self.expr_escape_region(&arg.expr));
            any_arg_zero_tainted |= self.expr_zero_on_free_tainted(&arg.expr);
            any_arg_local_origin = Self::combine_local_ref_origin(
                any_arg_local_origin,
                self.expr_local_ref_origin(&arg.expr),
            );
        }

        let args_sources = self.args_sources(args);

        // 2.5) Local O(n) Type-Directed (`D-016`): ป้องกัน region escape / ref escape และส่งต่อ taint ผ่านพารามิเตอร์ `inout`
        for (idx, arg) in args.iter().enumerate() {
            if arg.mode != ParamMode::Inout {
                continue;
            }
            let Some(root) = Self::extract_place_path(&arg.expr).map(|p| p.root) else {
                continue;
            };
            if sig
                .params
                .get(idx)
                .is_some_and(|t| t.can_hold_region_ref(&self.structs))
            {
                // ฟังก์ชันอาจเขียนทับตัวแปรเองหรือเขียนผ่านมันไปยังหน่วยความจำที่มันชี้
                let target_reach = if self.shares_ref_memory(sig.params.get(idx)) {
                    let memory = self.expr_sources(&arg.expr).memory(true);
                    self.write_reach(&arg.expr)
                        .min(memory.reach().unwrap_or(REACH_NONE))
                } else {
                    self.write_reach(&arg.expr)
                };
                self.check_local_ref_escape_to_var(
                    &root,
                    target_reach,
                    any_arg_local_origin,
                    &arg.span,
                );
                if matches!(arg.expr.kind, ExprKind::Field { .. })
                    && any_arg_local_origin == Some(LocalRefOrigin::InoutParam)
                {
                    self.emit_with_edit(
                        "E0209",
                        "ref_escape",
                        arg.span.clone(),
                        format!(
                            "reference derived from an `inout` parameter may escape through struct field `{root}` in call to `{name}`"
                        ),
                        format!(
                            "การอ้างอิงที่มาจากพารามิเตอร์ `inout` อาจหลุดออกนอกขอบเขตผ่านฟิลด์ของ `{root}` ในการเรียก `{name}`"
                        ),
                        SuggestedEdit {
                            span: arg.span.clone(),
                            replacement: "/* copy value instead of storing &inout */".to_string(),
                            description: "คัดลอกค่าแทนการเก็บ pointer ของพารามิเตอร์ `inout` ลง struct"
                                .to_string(),
                        },
                    );
                } else if let Some(var) = self.lookup_var_mut(&root) {
                    var.local_ref_origin =
                        Self::combine_local_ref_origin(var.local_ref_origin, any_arg_local_origin);
                }
                if let Some(reg) = deepest_arg_region {
                    if target_reach <= reg.scope_depth {
                        self.emit_with_edit(
                            "E0209",
                            "arena_escape",
                            arg.span.clone(),
                            format!(
                                "value allocated in `@arena` (region #{}) may escape through outer `inout` argument `{root}` in call to `{name}`",
                                reg.id
                            ),
                            format!(
                                "ค่าที่จองใน `@arena` (region #{}) อาจหลุดออกนอกขอบเขตผ่านอาร์กิวเมนต์ `inout` `{root}` ในการเรียก `{name}`",
                                reg.id
                            ),
                            SuggestedEdit {
                                span: arg.span.clone(),
                                replacement: format!("/* move @arena outside `{root}` */"),
                                description:
                                    "ย้าย `@arena` ออกไปยังขอบเขตชั้นนอก หรือหลีกเลี่ยงการส่งค่าจาก arena คู่กับ `inout` ชั้นนอก"
                                        .to_string(),
                            },
                        );
                    } else if let Some(var) = self.lookup_var_mut(&root) {
                        var.escape_region = Self::deeper_region(var.escape_region, Some(reg));
                    }
                }
            }
            if any_arg_zero_tainted {
                self.taint_stored_memory(&root);
            }
            if sig
                .params
                .get(idx)
                .is_some_and(|t| t.can_hold_region_ref(&self.structs))
            {
                // ฟังก์ชันอาจเก็บอาร์กิวเมนต์ใดก็ได้ลงในตัวแปรหรือในหน่วยความจำที่มันชี้
                let plain = self.is_plain_memory(sig.params.get(idx));
                let memory = self.expr_sources(&arg.expr).memory(!plain);
                self.check_param_store(&memory, &args_sources, &arg.span);
                // หยิบสิ่งที่อยู่ลึกในอาร์กิวเมนต์อื่นขึ้นมาเก็บก็ได้
                let picked = self.returned_sources(args);
                let mut stored = picked.clone();
                stored.absorb(&picked.clone().nested(1));
                if !plain {
                    stored.absorb(&picked.clone().nested(2));
                }
                self.store_sources(
                    Some(&root),
                    Some(&memory),
                    &picked,
                    deepest_arg_region,
                    any_arg_zero_tainted,
                );
                self.store_sources(Some(&root), None, &stored, None, false);
            }
        }

        // 3) ตรวจ O(n) Intra-Function Law of Exclusivity ข้ามทุกอาร์กิวเมนต์ในจุดเรียกเดียว
        let mut accesses = Vec::new();
        for (idx, arg) in args.iter().enumerate() {
            match arg.mode {
                ParamMode::Inout => {
                    if let Some(path) = Self::extract_place_path(&arg.expr) {
                        accesses.push(ArgAccess {
                            arg_idx: idx,
                            mode: arg.mode,
                            path,
                            span: arg.span.clone(),
                        });
                    } else {
                        // Fail-closed (`P1`, `D-016`): `inout` ที่ระบุตัวแปรรากไม่ได้ต้องปฏิเสธ
                        self.emit_with_edit(
                            "E0204",
                            "unverifiable_inout_place",
                            arg.span.clone(),
                            format!(
                                "cannot verify exclusivity of `inout` argument {} to `{name}`",
                                idx + 1
                            ),
                            format!(
                                "ไม่สามารถตรวจกฎ Exclusivity ของอาร์กิวเมนต์ `inout` ที่ {} ในการเรียก `{name}` ได้",
                                idx + 1
                            ),
                            SuggestedEdit {
                                span: arg.span.clone(),
                                replacement: "inout var_name".to_string(),
                                description:
                                    "ส่งตัวแปร ฟิลด์ สมาชิก slice หรือ `*ptr` ที่ระบุตัวแปรรากได้ชัดเจน"
                                        .to_string(),
                            },
                        );
                    }
                }
                ParamMode::Move => {
                    if let Some(path) = Self::extract_place_path(&arg.expr) {
                        accesses.push(ArgAccess {
                            arg_idx: idx,
                            mode: arg.mode,
                            path,
                            span: arg.span.clone(),
                        });
                    }
                }
                ParamMode::Let => {
                    Self::collect_access_paths(&arg.expr, idx, ParamMode::Let, &mut accesses);
                }
            }
        }

        for i in 0..accesses.len() {
            for j in (i + 1)..accesses.len() {
                let a = &accesses[i];
                let b = &accesses[j];
                if a.arg_idx == b.arg_idx {
                    continue;
                }
                if a.mode == ParamMode::Let && b.mode == ParamMode::Let {
                    continue;
                }
                if a.path.overlaps(&b.path) {
                    let a_desc = a.path.display();
                    let b_desc = b.path.display();
                    self.emit_with_edit(
                        "E0204",
                        "exclusivity_violation",
                        b.span.clone(),
                        format!(
                            "exclusivity violation in call to `{name}`: `{}` ({a_desc}) overlaps with `{}` ({b_desc})",
                            Self::mode_name(a.mode),
                            Self::mode_name(b.mode),
                        ),
                        format!(
                            "ละเมิดกฎ Exclusivity ในการเรียก `{name}`: `{}` ({a_desc}) ซ้อนทับกับ `{}` ({b_desc})",
                            Self::mode_name(a.mode),
                            Self::mode_name(b.mode),
                        ),
                        SuggestedEdit {
                            span: b.span.clone(),
                            replacement: format!("tmp_{}", b.path.root),
                            description: format!(
                                "แยกค่า `{b_desc}` เก็บในตัวแปรชั่วคราวก่อนเรียก `{name}` หรือส่งฟิลด์ที่แยกจากกัน"
                            ),
                        },
                    );
                }
            }
        }

        // 4) บันทึกสถานะ `Moved` สำหรับอาร์กิวเมนต์ที่ส่งด้วย `move`
        for arg in args {
            if arg.mode == ParamMode::Move
                && let ExprKind::Ident(var_name) = &arg.expr.kind
                && let Some(var) = self.lookup_var_mut(var_name)
                && !var.is_inout_param
                && !var.is_let_param
            {
                var.state = MoveState::Moved(arg.span.clone());
            } else if arg.mode == ParamMode::Move && !is_place_expr(&arg.expr) {
                // เช่น `f(move Ok(v))` โอน `v` ไปพร้อมค่าที่ห่ออยู่
                self.consume_owned(&arg.expr);
            } else if arg.mode == ParamMode::Move && self.movable_field_root(&arg.expr).is_some() {
                self.consume_owned(&arg.expr);
            } else if arg.mode == ParamMode::Let {
                self.consume_temporary(&arg.expr);
            }
        }
    }

    /// คืนชื่อโมดูล std เมื่อ `base` เป็น alias ของโมดูล ไม่ใช่ตัวแปรที่ชื่อซ้ำกัน
    fn std_module_alias<'e>(&self, base: &'e Expr) -> Option<&'e str> {
        match &base.kind {
            ExprKind::Ident(alias)
                if self.lookup_var(alias).is_none()
                    && matches!(
                        alias.as_str(),
                        "text" | "io" | "collections" | "os" | "net" | "clock"
                    ) =>
            {
                Some(alias)
            }
            _ => None,
        }
    }

    /// ชนิดคืนค่าของฟังก์ชัน std (`collections.*_new` ขึ้นกับบริบทจึงไม่ทราบจากตรงนี้)
    fn std_call_type(module: &str, func: &str) -> Option<Type> {
        let str_result = |ok: Type| Type::Result {
            ok: Box::new(ok),
            err: Box::new(Type::Str),
        };
        match (module, func) {
            ("text", "nfc") => Some(Type::Str),
            ("text", "from_utf8") => Some(str_result(Type::Str)),
            ("text", "is_valid_utf8") => Some(Type::Bool),
            ("text", _) => Some(Type::Usize),
            ("io", "read_line") | ("os", "getenv") => Some(str_result(Type::Str)),
            ("io", _) | ("os", "exit") => Some(Type::Void),
            ("os", "args") => Some(Type::Slice(Box::new(Type::Str))),
            ("clock", "now_ms") => Some(Type::U64),
            ("net", "tcp_connect") => Some(str_result(Type::I32)),
            _ => None,
        }
    }

    fn extract_place_path(expr: &Expr) -> Option<AccessPath> {
        match &expr.kind {
            ExprKind::Ident(name) => Some(AccessPath {
                root: name.clone(),
                fields: Vec::new(),
            }),
            ExprKind::Field { base, name } => {
                let mut path = Self::extract_place_path(base)?;
                path.fields.push(name.clone());
                Some(path)
            }
            // แบบ conservative (`D-016`): แมพ `s[i]` และ `*p` กลับไปยังตัวแปรรากเพื่อกัน alias ซ้อนทับ
            // ช่วงที่ตัดมาชี้หน่วยความจำเดิม จึงนับเป็นการเข้าถึงตัวแปรรากเช่นกัน (`D-032`)
            ExprKind::Index { base, .. } | ExprKind::Slice { base, .. } => {
                Self::extract_place_path(base)
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => Self::extract_place_path(operand),
            _ => None,
        }
    }

    fn collect_access_paths(
        expr: &Expr,
        arg_idx: usize,
        mode: ParamMode,
        out: &mut Vec<ArgAccess>,
    ) {
        if let Some(path) = Self::extract_place_path(expr) {
            out.push(ArgAccess {
                arg_idx,
                mode,
                path,
                span: expr.span.clone(),
            });
            return;
        }
        match &expr.kind {
            ExprKind::Unary { operand, .. } => {
                Self::collect_access_paths(operand, arg_idx, mode, out);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                Self::collect_access_paths(lhs, arg_idx, mode, out);
                Self::collect_access_paths(rhs, arg_idx, mode, out);
            }
            ExprKind::Call { args, .. } => {
                for a in args {
                    Self::collect_access_paths(&a.expr, arg_idx, mode, out);
                }
            }
            ExprKind::Dbg { expr: inner } | ExprKind::Try { expr: inner } => {
                Self::collect_access_paths(inner, arg_idx, mode, out);
            }
            ExprKind::Slice { base, start, end } => {
                Self::collect_access_paths(base, arg_idx, mode, out);
                for bound in [start, end].into_iter().flatten() {
                    Self::collect_access_paths(bound, arg_idx, mode, out);
                }
            }
            ExprKind::Index { base, index } => {
                Self::collect_access_paths(base, arg_idx, mode, out);
                Self::collect_access_paths(index, arg_idx, mode, out);
            }
            ExprKind::Field { base, .. } => {
                Self::collect_access_paths(base, arg_idx, mode, out);
            }
            ExprKind::StructLit { fields, .. } => {
                for f in fields {
                    Self::collect_access_paths(&f.value, arg_idx, mode, out);
                }
            }
            ExprKind::GenericStructLit { fields, .. } => {
                for f in fields {
                    Self::collect_access_paths(&f.value, arg_idx, mode, out);
                }
            }
            ExprKind::EnumVariant { args, .. } => {
                for a in args {
                    Self::collect_access_paths(a, arg_idx, mode, out);
                }
            }
            ExprKind::PointerCast { expr: inner, .. } => {
                Self::collect_access_paths(inner, arg_idx, mode, out);
            }
            ExprKind::IntLit(_)
            | ExprKind::UnitLit { .. }
            | ExprKind::FloatLit(_)
            | ExprKind::StrLit(_)
            | ExprKind::BoolLit(_)
            | ExprKind::Ident(_)
            | ExprKind::UnsafeBlock(_) => {}
        }
    }

    fn collect_block_reads(block: &Block, out: &mut Vec<(String, Span)>) {
        for stmt in &block.stmts {
            Self::collect_stmt_reads(stmt, out);
        }
    }

    fn collect_if_reads(if_stmt: &IfStmt, out: &mut Vec<(String, Span)>) {
        Self::collect_expr_reads(&if_stmt.cond, out);
        Self::collect_block_reads(&if_stmt.then_block, out);
        match &if_stmt.else_branch {
            Some(ElseBranch::If(nested)) => Self::collect_if_reads(nested, out),
            Some(ElseBranch::Block(b)) => Self::collect_block_reads(b, out),
            None => {}
        }
    }

    /// ไม่ใช้ `_ =>` เพื่อให้คำสั่งชนิดใหม่ต้องถูกพิจารณาที่นี่เสมอ (`BUG-024`)
    fn collect_stmt_reads(stmt: &Stmt, out: &mut Vec<(String, Span)>) {
        match stmt {
            Stmt::ShortVarDecl { value, .. } => Self::collect_expr_reads(value, out),
            Stmt::VarDecl { value, .. } | Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    Self::collect_expr_reads(v, out);
                }
            }
            Stmt::Assign { target, value, .. } => {
                Self::collect_expr_reads(target, out);
                Self::collect_expr_reads(value, out);
            }
            Stmt::If(if_stmt) => Self::collect_if_reads(if_stmt, out),
            Stmt::Match(m) => {
                Self::collect_expr_reads(&m.scrutinee, out);
                for arm in &m.arms {
                    let mut reads = Vec::new();
                    Self::collect_block_reads(&arm.body, &mut reads);
                    // ชื่อที่แขนนี้รับค่าเองไม่ใช่ตัวแปรภายนอก
                    reads.retain(|(n, _)| arm.bindings.iter().all(|(b, _)| b != n));
                    out.append(&mut reads);
                }
                if let Some(b) = &m.else_block {
                    Self::collect_block_reads(b, out);
                }
            }
            Stmt::For(for_stmt) => match for_stmt {
                ForStmt::Infinite { body, .. } => Self::collect_block_reads(body, out),
                ForStmt::While { cond, body, .. } => {
                    Self::collect_expr_reads(cond, out);
                    Self::collect_block_reads(body, out);
                }
                ForStmt::Classic {
                    init,
                    cond,
                    post,
                    body,
                    ..
                } => {
                    for s in [init, post].into_iter().flatten() {
                        Self::collect_stmt_reads(s, out);
                    }
                    if let Some(c) = cond {
                        Self::collect_expr_reads(c, out);
                    }
                    Self::collect_block_reads(body, out);
                }
            },
            Stmt::Unsafe { body, .. } => Self::collect_block_reads(body, out),
            Stmt::Arena { size, body, .. } => {
                Self::collect_expr_reads(size, out);
                Self::collect_block_reads(body, out);
            }
            Stmt::Defer { body, .. } => match body {
                DeferBody::Block(b) => Self::collect_block_reads(b, out),
                DeferBody::Expr(e) => Self::collect_expr_reads(e, out),
            },
            Stmt::ContractCheck { cond, .. } => Self::collect_expr_reads(cond, out),
            Stmt::Expr { expr, .. } => Self::collect_expr_reads(expr, out),
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn collect_expr_reads(expr: &Expr, out: &mut Vec<(String, Span)>) {
        match &expr.kind {
            ExprKind::Ident(name) => out.push((name.clone(), expr.span.clone())),
            ExprKind::Unary { operand, .. } => Self::collect_expr_reads(operand, out),
            ExprKind::Binary { lhs, rhs, .. } => {
                Self::collect_expr_reads(lhs, out);
                Self::collect_expr_reads(rhs, out);
            }
            ExprKind::Call { callee, args } => {
                // receiver ของเมธอด (`v.len()`) ถือเป็นการอ่านตัวแปรเช่นกัน
                if let ExprKind::Field { base, .. } = &callee.kind {
                    Self::collect_expr_reads(base, out);
                }
                for a in args {
                    Self::collect_expr_reads(&a.expr, out);
                }
            }
            ExprKind::Dbg { expr: inner } | ExprKind::Try { expr: inner } => {
                Self::collect_expr_reads(inner, out);
            }
            ExprKind::Field { base, .. } => Self::collect_expr_reads(base, out),
            ExprKind::Slice { base, start, end } => {
                Self::collect_expr_reads(base, out);
                for bound in [start, end].into_iter().flatten() {
                    Self::collect_expr_reads(bound, out);
                }
            }
            ExprKind::Index { base, index } => {
                Self::collect_expr_reads(base, out);
                Self::collect_expr_reads(index, out);
            }
            ExprKind::StructLit { fields, .. } => {
                for f in fields {
                    Self::collect_expr_reads(&f.value, out);
                }
            }
            ExprKind::GenericStructLit { fields, .. } => {
                for f in fields {
                    Self::collect_expr_reads(&f.value, out);
                }
            }
            ExprKind::EnumVariant { args, .. } => {
                for a in args {
                    Self::collect_expr_reads(a, out);
                }
            }
            ExprKind::PointerCast { expr: inner, .. } => {
                Self::collect_expr_reads(inner, out);
            }
            ExprKind::UnsafeBlock(block) => Self::collect_block_reads(block, out),
            ExprKind::IntLit(_)
            | ExprKind::UnitLit { .. }
            | ExprKind::FloatLit(_)
            | ExprKind::StrLit(_)
            | ExprKind::BoolLit(_) => {}
        }
    }

    fn deeper_region(a: Option<RegionTag>, b: Option<RegionTag>) -> Option<RegionTag> {
        match (a, b) {
            (Some(ra), Some(rb)) => {
                if rb.scope_depth >= ra.scope_depth {
                    Some(rb)
                } else {
                    Some(ra)
                }
            }
            (Some(ra), None) => Some(ra),
            (None, Some(rb)) => Some(rb),
            (None, None) => None,
        }
    }

    fn combine_local_ref_origin(
        a: Option<LocalRefOrigin>,
        b: Option<LocalRefOrigin>,
    ) -> Option<LocalRefOrigin> {
        match (a, b) {
            (Some(LocalRefOrigin::InoutParam), _) | (_, Some(LocalRefOrigin::InoutParam)) => {
                Some(LocalRefOrigin::InoutParam)
            }
            (Some(LocalRefOrigin::LocalStack(da)), Some(LocalRefOrigin::LocalStack(db))) => {
                Some(LocalRefOrigin::LocalStack(da.max(db)))
            }
            (Some(x), None) | (None, Some(x)) => Some(x),
            (None, None) => None,
        }
    }

    fn resolve_type_readonly(&self, ty_expr: &TypeExpr) -> Option<Type> {
        match &ty_expr.kind {
            TypeKind::Named(name) => {
                if name == "testing.T" {
                    Some(Type::TestingT)
                } else if let Some(prim) = Type::from_primitive_name(name) {
                    Some(prim)
                } else if self.structs.contains_key(name) {
                    Some(Type::Struct(name.clone()))
                } else if self.enums.contains_key(name) {
                    Some(Type::Enum(name.clone()))
                } else {
                    None
                }
            }
            TypeKind::ConstPtr(inner) => self
                .resolve_type_readonly(inner)
                .map(|t| Type::ConstPtr(Box::new(t))),
            TypeKind::MutPtr(inner) => self
                .resolve_type_readonly(inner)
                .map(|t| Type::MutPtr(Box::new(t))),
            TypeKind::Slice(elem) => self
                .resolve_type_readonly(elem)
                .map(|t| Type::Slice(Box::new(t))),
            TypeKind::Result { ok, err } => Some(Type::Result {
                ok: Box::new(self.resolve_type_readonly(ok)?),
                err: Box::new(self.resolve_type_readonly(err)?),
            }),
            TypeKind::SlotMap(elem) => self
                .resolve_type_readonly(elem)
                .map(|t| Type::SlotMap(Box::new(t))),
            TypeKind::Handle(elem) => self
                .resolve_type_readonly(elem)
                .map(|t| Type::Handle(Box::new(t))),
            TypeKind::UserGeneric { name, args } => {
                if name == "Vec" && args.len() == 1 {
                    return self
                        .resolve_type_readonly(&args[0])
                        .map(|t| Type::Vec(Box::new(t)));
                }
                if name == "Map" && args.len() == 2 {
                    let k = self.resolve_type_readonly(&args[0])?;
                    let v = self.resolve_type_readonly(&args[1])?;
                    return Some(Type::Map {
                        key: Box::new(k),
                        val: Box::new(v),
                    });
                }
                let mut resolved = Vec::with_capacity(args.len());
                for a in args {
                    resolved.push(self.resolve_type_readonly(a)?);
                }
                let joined = resolved
                    .iter()
                    .map(Type::display_name)
                    .collect::<Vec<_>>()
                    .join(",");
                let mangled = format!("{name}${joined}");
                if self.structs.contains_key(&mangled) {
                    Some(Type::Struct(mangled))
                } else if self.enums.contains_key(&mangled) {
                    Some(Type::Enum(mangled))
                } else {
                    None
                }
            }
        }
    }

    fn infer_expr_type(&self, expr: &Expr) -> Option<Type> {
        match &expr.kind {
            ExprKind::IntLit(_) | ExprKind::UnitLit { .. } => Some(Type::I64),
            ExprKind::FloatLit(_) => Some(Type::F64),
            ExprKind::StrLit(_) => Some(Type::Str),
            ExprKind::BoolLit(_) => Some(Type::Bool),
            ExprKind::Ident(name) => self.lookup_var(name).and_then(|v| v.ty.clone()),
            ExprKind::StructLit { name, fields } => {
                if self.structs.contains_key(name) {
                    Some(Type::Struct(name.clone()))
                } else {
                    // generic struct literal before rewrite (during ownership? shouldn't happen)
                    let _ = fields;
                    Some(Type::Struct(name.clone()))
                }
            }
            ExprKind::GenericStructLit {
                name, type_args, ..
            } => {
                let mut parts = Vec::new();
                for a in type_args {
                    parts.push(self.resolve_type_readonly(a)?.display_name());
                }
                Some(Type::Struct(format!("{name}${}", parts.join(","))))
            }
            ExprKind::EnumVariant { enum_name, .. } => Some(Type::Enum(enum_name.clone())),
            ExprKind::PointerCast { target, .. } => self.resolve_type_readonly(target),
            ExprKind::Unary { op, operand } => match op {
                UnaryOp::AddrOf => self
                    .infer_expr_type(operand)
                    .map(|t| Type::ConstPtr(Box::new(t))),
                UnaryOp::Deref => match self.infer_expr_type(operand)? {
                    Type::ConstPtr(inner) | Type::MutPtr(inner) => Some(*inner),
                    _ => None,
                },
                UnaryOp::Neg | UnaryOp::Not => self.infer_expr_type(operand),
            },
            ExprKind::Binary { op, lhs, .. } => match op {
                BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge
                | BinaryOp::And
                | BinaryOp::Or => Some(Type::Bool),
                _ => self.infer_expr_type(lhs),
            },
            ExprKind::Field { base, name } => match self.infer_expr_type(base)? {
                Type::Struct(sname) => self
                    .structs
                    .get(&sname)?
                    .fields
                    .iter()
                    .find(|f| f.name == *name)
                    .map(|f| f.ty.clone()),
                Type::Str => match name.as_str() {
                    "ptr" => Some(Type::ConstPtr(Box::new(Type::U8))),
                    "len" => Some(Type::Usize),
                    _ => None,
                },
                Type::Slice(elem) => match name.as_str() {
                    "ptr" => Some(Type::ConstPtr(elem)),
                    "len" => Some(Type::Usize),
                    _ => None,
                },
                Type::Handle(_) => match name.as_str() {
                    "index" | "generation" => Some(Type::U32),
                    _ => None,
                },
                Type::Result { .. } => match name.as_str() {
                    "is_ok" | "is_err" => Some(Type::Bool),
                    _ => None,
                },
                Type::Enum(_) => match name.as_str() {
                    "tag" => Some(Type::U32),
                    _ => None,
                },
                _ => None,
            },
            ExprKind::Slice { base, .. } => match self.infer_expr_type(base)? {
                ty @ (Type::Slice(_) | Type::Str) => Some(ty),
                _ => None,
            },
            ExprKind::Index { base, .. } => match self.infer_expr_type(base)? {
                Type::Slice(elem) => Some(*elem),
                Type::Str => Some(Type::U8),
                _ => None,
            },
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Field { base, name } if self.std_module_alias(base).is_some() => self
                    .std_module_alias(base)
                    .and_then(|module| Self::std_call_type(module, name)),
                ExprKind::Field { base, name } => match self.infer_expr_type(base)? {
                    Type::SlotMap(elem) => match name.as_str() {
                        "Insert" => Some(Type::Handle(elem)),
                        "Remove" => Some(Type::Bool),
                        "Get" => Some(Type::Result {
                            ok: elem,
                            err: Box::new(Type::Str),
                        }),
                        "Len" => Some(Type::Usize),
                        _ => None,
                    },
                    Type::Vec(elem) => match name.as_str() {
                        "push" => Some(Type::Void),
                        "len" => Some(Type::Usize),
                        "get" => Some(Type::Result {
                            ok: elem,
                            err: Box::new(Type::Str),
                        }),
                        _ => None,
                    },
                    Type::Map { val, .. } => match name.as_str() {
                        "insert" => Some(Type::Void),
                        "len" => Some(Type::Usize),
                        "get" => Some(Type::Result {
                            ok: val,
                            err: Box::new(Type::Str),
                        }),
                        _ => None,
                    },
                    Type::TestingT => {
                        if name == "must" {
                            args.first()
                                .and_then(|a| match self.infer_expr_type(&a.expr) {
                                    Some(Type::Result { ok, .. }) => Some(*ok),
                                    _ => None,
                                })
                        } else {
                            Some(Type::Void)
                        }
                    }
                    _ => None,
                },
                ExprKind::Ident(name) => {
                    if name == "arena_str" {
                        Some(Type::Str)
                    } else if name == "Ok" {
                        let ok = args
                            .first()
                            .and_then(|a| self.infer_expr_type(&a.expr))
                            .unwrap_or(Type::Void);
                        Some(Type::Result {
                            ok: Box::new(ok),
                            err: Box::new(Type::Void),
                        })
                    } else if name == "Err" {
                        let err = args
                            .first()
                            .and_then(|a| self.infer_expr_type(&a.expr))
                            .unwrap_or(Type::Void);
                        Some(Type::Result {
                            ok: Box::new(Type::Void),
                            err: Box::new(err),
                        })
                    } else if let Some(prim) = Type::from_primitive_name(name) {
                        Some(prim)
                    } else {
                        self.functions.get(name).map(|sig| sig.ret.clone())
                    }
                }
                _ => None,
            },
            ExprKind::Dbg { expr: inner } => self.infer_expr_type(inner),
            ExprKind::Try { expr: inner } => match self.infer_expr_type(inner)? {
                Type::Result { ok, .. } => Some(*ok),
                _ => None,
            },
            ExprKind::UnsafeBlock(block) => {
                if let Some(Stmt::Expr { expr: tail, .. }) = block.stmts.last() {
                    // ตัวแปรภายในบล็อกออกจาก scope ไปแล้ว จึงอนุมานจากจุดประกาศในบล็อก
                    if let ExprKind::Ident(tail_name) = &tail.kind {
                        for stmt in block.stmts.iter().rev() {
                            match stmt {
                                Stmt::ShortVarDecl { name, value, .. } if name == tail_name => {
                                    return self.infer_expr_type(value);
                                }
                                Stmt::VarDecl {
                                    name, ty, value, ..
                                } if name == tail_name => {
                                    return ty
                                        .as_ref()
                                        .and_then(|t| self.resolve_type_readonly(t))
                                        .or_else(|| {
                                            value.as_ref().and_then(|v| self.infer_expr_type(v))
                                        });
                                }
                                _ => {}
                            }
                        }
                    }
                    self.infer_expr_type(tail)
                } else {
                    Some(Type::Void)
                }
            }
        }
    }

    /// คืน `true` หากชนิดของนิพจน์สามารถเก็บการอ้างอิงได้ (fail-closed เมื่อไม่ทราบชนิด)
    fn expr_can_hold_region_ref(&self, expr: &Expr) -> bool {
        self.infer_expr_type(expr)
            .is_none_or(|t| t.can_hold_region_ref(&self.structs))
    }

    /// ตรวจห้ามนำ `&local` เก็บลงพารามิเตอร์ `inout` หรือตัวแปรที่ประกาศอยู่นอกขอบเขต (`E0209`)
    fn check_local_ref_escape_to_var(
        &mut self,
        root: &str,
        target_reach: Reach,
        origin: Option<LocalRefOrigin>,
        span: &Span,
    ) {
        let Some(LocalRefOrigin::LocalStack(local_depth)) = origin else {
            return;
        };
        let is_inout_param = self.lookup_var(root).is_some_and(|v| v.is_inout_param);
        if is_inout_param || target_reach <= local_depth {
            self.emit_with_edit(
                "E0209",
                "ref_escape",
                span.clone(),
                format!(
                    "cannot store a reference to a local variable into `{root}` (second-class reference escapes scope)"
                ),
                format!(
                    "ห้ามเก็บการอ้างอิงไปยังตัวแปรท้องถิ่นลงใน `{root}` (Second-Class Reference หลุดออกนอกขอบเขต)"
                ),
                SuggestedEdit {
                    span: span.clone(),
                    replacement: format!("/* copy value instead of storing &local in `{root}` */"),
                    description: "คัดลอกค่าหรือย้ายการประกาศตัวแปรออกไปยังขอบเขตชั้นนอก".to_string(),
                },
            );
        }
    }

    /// ค่าชนิดนี้ชี้หน่วยความจำที่สมาชิกตรงตาม `pointee` หรือไม่
    fn type_shares_memory(&self, ty: &Type, fuel: u8, pointee: &dyn Fn(&Type) -> bool) -> bool {
        // ชนิดที่ซ้อนลึกผิดปกติถือว่าชี้ได้ (`P1`)
        let Some(fuel) = fuel.checked_sub(1) else {
            return true;
        };
        let inner = |t: &Type| self.type_shares_memory(t, fuel, pointee);
        match ty {
            Type::Slice(elem) | Type::ConstPtr(elem) | Type::MutPtr(elem) => pointee(elem),
            Type::Vec(elem) | Type::SlotMap(elem) => inner(elem),
            Type::Map { key, val } => inner(key) || inner(val),
            Type::Result { ok, err } => inner(ok) || inner(err),
            Type::Struct(name) => self
                .structs
                .get(name)
                .is_none_or(|s| s.fields.iter().any(|f| inner(&f.ty))),
            Type::Enum(name) => self
                .enums
                .get(name)
                .is_none_or(|e| e.variants.iter().any(|v| v.fields.iter().any(inner))),
            _ => false,
        }
    }

    /// ชี้หน่วยความจำที่เก็บค่าซึ่งมีอายุได้ เช่น `[]str` แต่ไม่ใช่ `[]i64` (ไม่รู้ชนิดถือว่าใช่)
    fn shares_ref_memory(&self, ty: Option<&Type>) -> bool {
        ty.is_none_or(|ty| {
            self.type_shares_memory(ty, 32, &|t| t.can_hold_region_ref(&self.structs))
        })
    }

    /// อายุของหน่วยความจำที่ `target = value` เขียนลงไปจริง
    fn write_reach(&self, target: &Expr) -> Reach {
        let own = |s: &Self| {
            Self::extract_place_path(target)
                .and_then(|p| s.lookup_var(&p.root).map(|v| v.declared_scope_depth + 1))
        };
        match self.target_memory(target) {
            // ไม่พบที่มาเลย เช่น pointer จาก C: ใช้อายุของตัวแปรที่ถือมันไว้
            Some(base) => self
                .raw_sources(base)
                .memory(false)
                .reach()
                .or_else(|| own(self))
                .unwrap_or(0),
            // ค่าชั่วคราวของ `inout x[a:b]` อยู่แค่ระหว่างการเรียก
            None if matches!(target.kind, ExprKind::Slice { .. }) => REACH_NONE,
            None => own(self).unwrap_or(0),
        }
    }

    /// ชี้หน่วยความจำที่เก็บค่ามีอายุได้เพียงชั้นเดียว เช่น `[]str` แต่ไม่ใช่ `[][]str` หรือ struct
    fn is_plain_memory(&self, ty: Option<&Type>) -> bool {
        match ty {
            Some(Type::Str) => true,
            Some(Type::Slice(elem) | Type::ConstPtr(elem) | Type::MutPtr(elem)) => {
                matches!(**elem, Type::Str) || !elem.can_hold_region_ref(&self.structs)
            }
            _ => false,
        }
    }

    /// ที่มาของค่า `expr` ว่างเมื่อค่านั้นไม่มีอายุ เช่น ตัวเลขหรือข้อความคงที่
    fn expr_sources(&self, expr: &Expr) -> Sources {
        let ty = self.infer_expr_type(expr);
        if ty
            .as_ref()
            .is_some_and(|t| !t.can_hold_region_ref(&self.structs))
        {
            return Sources::default();
        }
        let sources = self.raw_sources(expr);
        if self.shares_ref_memory(ty.as_ref()) {
            sources
        } else {
            sources.not_memory()
        }
    }

    fn args_sources(&self, args: &[CallArg]) -> Sources {
        self.union_sources(args.iter().map(|a| &a.expr))
    }

    fn union_sources<'e>(&self, exprs: impl Iterator<Item = &'e Expr>) -> Sources {
        let mut out = Sources::default();
        for expr in exprs {
            out.absorb(&self.expr_sources(expr));
        }
        out
    }

    fn raw_sources(&self, expr: &Expr) -> Sources {
        match &expr.kind {
            ExprKind::Ident(name) => self
                .lookup_var(name)
                .map_or_else(Sources::unknown, |v| v.sources.clone()),
            ExprKind::Field { base, name } => {
                let from = self.infer_expr_type(base);
                let to = self.infer_expr_type(expr);
                let sources = self.raw_sources(base);
                match &from {
                    Some(Type::ConstPtr(inner) | Type::MutPtr(inner)) => sources
                        .element(from.as_ref(), Some(inner))
                        .field(name, Some(inner), to.as_ref()),
                    _ => sources.field(name, from.as_ref(), to.as_ref()),
                }
            }
            ExprKind::Index { base, .. } => self.element_sources(base, expr),
            ExprKind::Slice { base, .. } => self.raw_sources(base),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => self.element_sources(operand, expr),
            // `&b[0]` ชี้หน่วยความจำก้อนเดียวกับ `b` ส่วน `&x` ชี้ตัวแปร `x` เอง
            ExprKind::Unary {
                op: UnaryOp::AddrOf,
                operand,
            } => match self.target_memory(operand) {
                Some(base) => self.raw_sources(base),
                None => {
                    let mut out = self.raw_sources(operand).nested(1);
                    if let Some((name, var)) = Self::extract_place_path(operand)
                        .and_then(|p| self.lookup_var(&p.root).map(|v| (p.root, v)))
                    {
                        let ty = self.infer_expr_type(expr);
                        let depth = var.declared_scope_depth;
                        out.absorb(&Sources::address_of(&name, depth, ty));
                    }
                    out
                }
            },
            ExprKind::Try { expr: inner } => {
                let from = self.infer_expr_type(inner);
                let to = self.infer_expr_type(expr);
                self.raw_sources(inner)
                    .field("Ok.0", from.as_ref(), to.as_ref())
            }
            ExprKind::Dbg { expr: inner } => self.raw_sources(inner),
            ExprKind::PointerCast { expr: inner, .. } => self.raw_sources(inner).untyped(),
            ExprKind::Call { callee, args } => self.call_sources(expr, callee, args),
            ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
                self.union_sources(fields.iter().map(|f| &f.value))
            }
            ExprKind::EnumVariant { args, .. } => self.union_sources(args.iter()),
            ExprKind::UnsafeBlock(block) => match block.stmts.last() {
                Some(Stmt::Expr { expr: tail, .. }) => self.raw_sources(tail),
                _ => Sources::default(),
            },
            _ => Sources::default(),
        }
    }

    fn call_sources(&self, call: &Expr, callee: &Expr, args: &[CallArg]) -> Sources {
        match &callee.kind {
            ExprKind::Ident(name) if name == "arena_alloc" => {
                let reach = self
                    .region_stack
                    .last()
                    .map_or(self.scopes.len(), |r| r.scope_depth + 1);
                Sources::root(&format!("#{}", call.span.byte_start), None, true, reach)
            }
            // คัดลอกลง arena ของฟังก์ชันนี้ ซึ่งกฎ region คุมอยู่แล้ว
            ExprKind::Ident(name) if name == "arena_str" => Sources::default(),
            ExprKind::Ident(name) if matches!(name.as_str(), "Ok" | "Err") => {
                self.args_sources(args)
            }
            ExprKind::Field { base, name } => match self.std_module_alias(base) {
                Some("os") if name == "args" => {
                    Sources::root(OS_ARGS, self.infer_expr_type(call), true, 0)
                }
                Some("text") if name == "from_utf8" => Sources::default(),
                Some(_) => self.returned_sources(args),
                None if name == "must" => self.args_sources(args),
                None => self.element_sources(base, call),
            },
            _ => self.returned_sources(args),
        }
    }

    /// ที่มาของ `result` ซึ่งอ่านออกมาจากหน่วยความจำหรือ container ของ `base`
    fn element_sources(&self, base: &Expr, result: &Expr) -> Sources {
        let from = self.infer_expr_type(base);
        let to = self.infer_expr_type(result);
        self.raw_sources(base).element(from.as_ref(), to.as_ref())
    }

    fn returned_sources(&self, args: &[CallArg]) -> Sources {
        let mut out = Sources::default();
        for arg in args {
            let plain = self.is_plain_memory(self.infer_expr_type(&arg.expr).as_ref());
            out.absorb(&self.expr_sources(&arg.expr).returned(plain));
        }
        out
    }

    fn is_pointer_expr(&self, expr: &Expr) -> bool {
        matches!(
            self.infer_expr_type(expr),
            Some(Type::ConstPtr(_) | Type::MutPtr(_))
        )
    }

    /// นิพจน์ที่ชี้หน่วยความจำซึ่ง `target` อยู่ (`b` ของ `b[0].s`); `None` เมื่ออยู่ในตัวแปรเอง
    fn target_memory<'e>(&self, target: &'e Expr) -> Option<&'e Expr> {
        match &target.kind {
            ExprKind::Field { base, .. } if !self.is_pointer_expr(base) => self.target_memory(base),
            ExprKind::Field { base, .. }
            | ExprKind::Index { base, .. }
            | ExprKind::Unary {
                op: UnaryOp::Deref,
                operand: base,
            } => Some(base),
            _ => None,
        }
    }

    fn set_sources(&mut self, name: &str, sources: Sources) {
        let ty = self.lookup_var(name).and_then(|v| v.ty.clone());
        let sources = sources.typed(ty.as_ref());
        let sources = if self.shares_ref_memory(ty.as_ref()) {
            sources
        } else {
            sources.not_memory()
        };
        if let Some(var) = self.lookup_var_mut(name) {
            var.sources = sources;
        }
    }

    /// บันทึกว่า `values` ถูกเก็บแล้ว ทุกตัวแปรที่มองเห็น `memory` เดียวกันอ่านเจอได้
    fn store_sources(
        &mut self,
        root: Option<&str>,
        memory: Option<&Sources>,
        values: &Sources,
        region: Option<RegionTag>,
        tainted: bool,
    ) {
        let Some(memory) = memory else {
            if let Some(var) = root.and_then(|r| self.lookup_var_mut(r)) {
                var.sources.absorb(values);
            }
            return;
        };
        for var in self.scopes.iter_mut().flat_map(BTreeMap::values_mut) {
            let seen = var.sources.after_store(memory, values);
            var.sources.absorb(&seen);
        }
        // `p := &x` แล้ว `*p = v` เปลี่ยนค่าของ `x` เอง
        for (depth, name) in memory.iter().filter_map(|m| m.variable()) {
            if let Some(var) = self.scopes.get_mut(depth).and_then(|s| s.get_mut(name)) {
                var.sources.absorb(values);
                var.escape_region = Self::deeper_region(var.escape_region, region);
                var.zero_on_free_tainted |= tainted;
            }
        }
    }

    /// `D-033`: เก็บค่าจากพารามิเตอร์อื่นลงในหน่วยความจำของพารามิเตอร์ที่ไม่ใช่ `inout` ไม่ได้
    /// เพราะหัวฟังก์ชันไม่ได้บอกผู้เรียกว่าอายุของสองค่านี้เกี่ยวข้องกัน
    fn check_param_store(&mut self, memory: &Sources, values: &Sources, span: &Span) {
        let conflict = memory.iter().find_map(|m| {
            let param = self.params.get(&m.root);
            let closed = match param {
                Some(p) => p.mode != ParamMode::Inout,
                None => matches!(m.root.as_str(), OS_ARGS | UNKNOWN),
            };
            let value = values
                .iter()
                .find(|v| self.params.contains_key(&v.root) && !m.already_holds(v))?;
            closed.then(|| (m.root.clone(), value.root.clone(), param.cloned()))
        });
        let Some((target, value, param)) = conflict else {
            return;
        };
        let Some(param) = param else {
            self.emit_with_edit(
                "E0209",
                "param_store_escape",
                span.clone(),
                format!("cannot store a value from parameter `{value}` in `{target}`, which may live for the whole program"),
                format!("ห้ามเก็บค่าจากพารามิเตอร์ `{value}` ลงใน `{target}` ซึ่งอาจอยู่ตลอดโปรแกรม"),
                SuggestedEdit {
                    span: span.clone(),
                    replacement: "/* store in your own slice */".to_string(),
                    description: "เก็บลงใน slice ที่จองเองแทน".to_string(),
                },
            );
            return;
        };
        let (from_en, from_th) = if value == target {
            (
                format!("another part of `{value}`"),
                format!("ส่วนอื่นของ `{value}`"),
            )
        } else {
            (
                format!("parameter `{value}`"),
                format!("พารามิเตอร์ `{value}`"),
            )
        };
        // จุดแทรก `inout` อยู่หน้าชื่อพารามิเตอร์ในหัวฟังก์ชัน
        let mut insert_at = param.span;
        insert_at.byte_end = insert_at.byte_start;
        let replacement = if param.mode == ParamMode::Move {
            "/* inout */ "
        } else {
            "inout "
        };
        self.emit_with_edit(
            "E0209",
            "param_store_escape",
            span.clone(),
            format!(
                "storing a value from {from_en} in the memory of `{target}` requires `inout {target}`, so callers can check that it lives long enough"
            ),
            format!(
                "การเก็บค่าจาก{from_th} ลงในหน่วยความจำของ `{target}` ต้องประกาศ `inout {target}` เพื่อให้ผู้เรียกตรวจได้ว่าค่าอยู่นานพอ"
            ),
            SuggestedEdit {
                span: insert_at,
                replacement: replacement.to_string(),
                description: format!(
                    "ประกาศ `inout {target}` ในหัวฟังก์ชัน และส่ง `inout` ที่จุดเรียก"
                ),
            },
        );
    }

    /// ข้อมูลลับถูกเก็บผ่าน `root` จึงอาจอ่านได้จากทุกตัวแปรที่ชี้หน่วยความจำเดียวกัน (`INH-002`)
    fn taint_stored_memory(&mut self, root: &str) {
        let Some(var) = self.lookup_var_mut(root) else {
            return;
        };
        let was_tainted = std::mem::replace(&mut var.zero_on_free_tainted, true);
        let ty = var.ty.clone();
        let points = |v: &Self, ty: Option<&Type>| {
            ty.is_none_or(|ty| v.type_shares_memory(ty, 32, &|_| true))
        };
        // ชื่ออื่นของหน่วยความจำที่ติด taint อยู่แล้วติดไปตั้งแต่ตอนตั้งชื่อหรือตอนเขียนครั้งแรก
        if !was_tainted && points(self, ty.as_ref()) {
            self.update_vars(points, |var| var.zero_on_free_tainted = true);
        }
    }

    fn update_vars(
        &mut self,
        select: impl Fn(&Self, Option<&Type>) -> bool,
        update: impl Fn(&mut OwnVar),
    ) {
        let mut scopes = std::mem::take(&mut self.scopes);
        for var in scopes.iter_mut().flat_map(BTreeMap::values_mut) {
            if select(self, var.ty.as_ref()) {
                update(var);
            }
        }
        self.scopes = scopes;
    }

    /// ชนิดทุกตัวที่ชี้หน่วยความจำได้และอ่านถึงได้จาก `ty`; คืน `false` เมื่อไม่รู้จักชนิด
    fn collect_ref_types(&self, ty: &Type, seen: &mut BTreeSet<Type>) -> bool {
        if !ty.can_hold_region_ref(&self.structs) || !seen.insert(ty.clone()) {
            return true;
        }
        match ty {
            Type::Slice(t)
            | Type::ConstPtr(t)
            | Type::MutPtr(t)
            | Type::Vec(t)
            | Type::SlotMap(t) => self.collect_ref_types(t, seen),
            Type::Map { key: a, val: b } | Type::Result { ok: a, err: b } => {
                self.collect_ref_types(a, seen) && self.collect_ref_types(b, seen)
            }
            Type::Struct(name) => self
                .structs
                .get(name)
                .is_some_and(|s| s.fields.iter().all(|f| self.collect_ref_types(&f.ty, seen))),
            Type::Enum(name) => self.enums.get(name).is_some_and(|e| {
                e.variants
                    .iter()
                    .flat_map(|v| &v.fields)
                    .all(|f| self.collect_ref_types(f, seen))
            }),
            _ => true,
        }
    }

    /// ค่าชนิด `into` ที่ `sig` คืน อาจชี้หน่วยความจำของ `arg` หรือไม่ (`D-036`)
    ///
    /// Vex แปลง `[]u8` เป็น `str` โดยไม่คัดลอกไม่ได้ ผลลัพธ์จึงชี้ของอาร์กิวเมนต์ได้เฉพาะเมื่อมีชนิดร่วมกัน
    /// ส่วน pointer, `extern` และชนิดที่ไม่รู้จักถือว่าชี้ได้เสมอ (`P1`)
    fn arg_may_reach(&self, sig: &FuncSig, arg: &Expr, into: &Type) -> bool {
        let Some(arg_ty) = self.infer_expr_type(arg) else {
            return true;
        };
        if sig.is_extern {
            return true;
        }
        let (mut from, mut to) = (BTreeSet::new(), BTreeSet::new());
        if !self.collect_ref_types(&arg_ty, &mut from) || !self.collect_ref_types(into, &mut to) {
            return true;
        }
        let is_pointer = |t: &Type| matches!(t, Type::ConstPtr(_) | Type::MutPtr(_));
        from.iter().chain(&to).any(is_pointer) || !from.is_disjoint(&to)
    }

    /// สิ่งที่ `Err` ของ `result` อาจชี้ถึง ใช้ทั้งกับ `?` และแขนง `Err` ของ `match` (`BUG-030`, `D-036`)
    fn error_payload_refs(&self, result: &Expr) -> (Option<LocalRefOrigin>, Option<RegionTag>) {
        let err_ty = match self.infer_expr_type(result) {
            Some(Type::Result { err, .. }) => Some(*err),
            _ => None,
        };
        if err_ty
            .as_ref()
            .is_some_and(|t| !t.can_hold_region_ref(&self.structs))
        {
            return (None, None);
        }
        match &result.kind {
            ExprKind::Dbg { expr: inner } => return self.error_payload_refs(inner),
            ExprKind::Call { callee, args } => match &callee.kind {
                // ข้อความผิดพลาดของ std และ `Get`/`get` เป็นข้อความคงที่ มีแต่ `Ok` ที่อาจอยู่ใน arena
                ExprKind::Field { base, name }
                    if self.std_module_alias(base).is_some()
                        || matches!(name.as_str(), "Get" | "get") =>
                {
                    return (None, None);
                }
                ExprKind::Ident(name) => {
                    if let (Some(sig), Some(err_ty)) = (self.functions.get(name), &err_ty) {
                        let mut found = (None, None);
                        for arg in args {
                            if self.arg_may_reach(sig, &arg.expr, err_ty) {
                                found = (
                                    Self::combine_local_ref_origin(
                                        found.0,
                                        self.expr_local_ref_origin(&arg.expr),
                                    ),
                                    Self::deeper_region(
                                        found.1,
                                        self.expr_escape_region(&arg.expr),
                                    ),
                                );
                            }
                        }
                        return found;
                    }
                }
                _ => {}
            },
            _ => {}
        }
        (
            self.expr_local_ref_origin(result),
            self.expr_escape_region(result),
        )
    }

    /// `?` คืน `Err` ออกจากฟังก์ชันทันที จึงต้องผ่านกฎเดียวกับ `return` (`BUG-030`)
    fn check_try_error_escape(&mut self, result: &Expr) {
        let (kind, en, th) = match self.error_payload_refs(result) {
            (Some(_), _) => (
                "ref_escape",
                "`?` may return an error that refers to a local variable or an `inout` parameter; use `match` and return an error that does not",
                "`?` อาจคืน error ที่อ้างถึงตัวแปรท้องถิ่นหรือพารามิเตอร์ `inout` ให้ใช้ `match` แล้วคืน error ที่ไม่อ้างถึงแทน",
            ),
            (None, Some(_)) => (
                "arena_escape",
                "`?` may return an error whose text lives in this `@arena`; use `match` and return a literal, or move the `@arena` to the caller",
                "`?` อาจคืน error ที่ข้อความอยู่ใน `@arena` นี้ ให้ใช้ `match` แล้วคืนข้อความคงที่ หรือย้าย `@arena` ไปไว้ที่ผู้เรียก",
            ),
            (None, None) => return,
        };
        self.diagnostics.push(Diagnostic {
            code: "E0209",
            kind,
            severity: Severity::Error,
            span: Some(result.span.clone()),
            message_en: en.to_string(),
            message_th: th.to_string(),
            suggested_edits: Vec::new(),
        });
    }

    /// ตรวจว่านิพจน์ผูกอยู่กับ `@arena` ใด (ใช้จับ Region Escape `E0209`, `D-016`)
    fn expr_escape_region(&self, expr: &Expr) -> Option<RegionTag> {
        match &expr.kind {
            ExprKind::Call { callee, args } => {
                if let ExprKind::Field { base, name } = &callee.kind {
                    if let Some(module) = self.std_module_alias(base) {
                        return match (module, name.as_str()) {
                            ("collections", "vec_new" | "map_new") | ("text", "from_utf8") => {
                                self.region_stack.last().copied()
                            }
                            // `nfc` คืน `str` จึงสืบทอด region ของอาร์กิวเมนต์ตาม `D-016`
                            ("text", "nfc") => args.iter().fold(None, |deepest, a| {
                                Self::deeper_region(deepest, self.expr_escape_region(&a.expr))
                            }),
                            _ => None,
                        };
                    }
                    if name == "must" && self.infer_expr_type(base) == Some(Type::TestingT) {
                        if !self.expr_can_hold_region_ref(expr) {
                            return None;
                        }
                        return args.first().and_then(|a| self.expr_escape_region(&a.expr));
                    }
                    if matches!(name.as_str(), "Get" | "get") {
                        if matches!(
                            self.infer_expr_type(base),
                            Some(Type::SlotMap(elem)) | Some(Type::Vec(elem)) if !elem.can_hold_region_ref(&self.structs)
                        ) {
                            return None;
                        }
                        if matches!(
                            self.infer_expr_type(base),
                            Some(Type::Map { val, .. }) if !val.can_hold_region_ref(&self.structs)
                        ) {
                            return None;
                        }
                        return self.expr_escape_region(base);
                    }
                    return None;
                }
                if let ExprKind::Ident(name) = &callee.kind {
                    if matches!(
                        name.as_str(),
                        "arena_alloc" | "arena_str" | "slotmap_new" | "vec_new" | "map_new"
                    ) {
                        return self.region_stack.last().copied();
                    }
                    if matches!(name.as_str(), "Ok" | "Err") {
                        return args.first().and_then(|a| self.expr_escape_region(&a.expr));
                    }
                    if let Some(sig) = self.functions.get(name)
                        && sig.ret.can_hold_region_ref(&self.structs)
                    {
                        let mut deepest = None;
                        for arg in args {
                            if self.arg_may_reach(sig, &arg.expr, &sig.ret) {
                                deepest = Self::deeper_region(
                                    deepest,
                                    self.expr_escape_region(&arg.expr),
                                );
                            }
                        }
                        return deepest;
                    }
                }
                None
            }
            ExprKind::Ident(name) => self.lookup_var(name).and_then(|v| v.escape_region),
            ExprKind::Unary {
                op: UnaryOp::AddrOf,
                operand,
            } => self.addr_of_escape_region(operand),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                if !self.expr_can_hold_region_ref(expr) {
                    None
                } else {
                    self.expr_escape_region(operand)
                }
            }
            ExprKind::Field { base, name } => {
                // metadata แบบ Copy scalar คืนออกนอก @arena ได้ตาม 02-safety.md §4.5
                if matches!(
                    name.as_str(),
                    "len" | "is_ok" | "is_err" | "index" | "generation"
                ) || !self.expr_can_hold_region_ref(expr)
                {
                    None
                } else {
                    self.expr_escape_region(base)
                }
            }
            ExprKind::Slice { base, .. } => self.expr_escape_region(base),
            ExprKind::Index { base, .. } => {
                if !self.expr_can_hold_region_ref(expr) {
                    None
                } else {
                    self.expr_escape_region(base)
                }
            }
            ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
                let mut deepest = None;
                for f in fields {
                    deepest = Self::deeper_region(deepest, self.expr_escape_region(&f.value));
                }
                deepest
            }
            ExprKind::EnumVariant { args, .. } => {
                let mut deepest = None;
                for arg in args {
                    deepest = Self::deeper_region(deepest, self.expr_escape_region(arg));
                }
                deepest
            }
            ExprKind::PointerCast { expr: inner, .. } => {
                if !self.expr_can_hold_region_ref(expr) {
                    None
                } else {
                    self.expr_escape_region(inner)
                }
            }
            ExprKind::Dbg { expr: inner } => self.expr_escape_region(inner),
            ExprKind::Try { expr: inner } => {
                if !self.expr_can_hold_region_ref(expr) {
                    None
                } else {
                    self.expr_escape_region(inner)
                }
            }
            ExprKind::UnsafeBlock(block) => {
                if let Some(Stmt::Expr { expr: tail, .. }) = block.stmts.last() {
                    self.expr_escape_region(tail)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// ตรวจว่านิพจน์แตะต้องข้อมูลจาก `@arena(..., zero_on_free)` หรือไม่ (`INH-002` / `E0221`, `D-016`)
    fn expr_zero_on_free_tainted(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::Call { callee, args } => {
                if let ExprKind::Field { base, name } = &callee.kind {
                    if self.std_module_alias(base) == Some("collections")
                        && matches!(name.as_str(), "vec_new" | "map_new")
                    {
                        return self.region_stack.last().is_some_and(|r| r.zero_on_free);
                    }
                    if self.std_module_alias(base) == Some("text")
                        && name == "from_utf8"
                        && self.region_stack.last().is_some_and(|r| r.zero_on_free)
                    {
                        return true;
                    }
                    return self.expr_zero_on_free_tainted(base)
                        || args.iter().any(|a| self.expr_zero_on_free_tainted(&a.expr));
                }
                if let ExprKind::Ident(name) = &callee.kind
                    && matches!(
                        name.as_str(),
                        "arena_alloc" | "arena_str" | "slotmap_new" | "vec_new" | "map_new"
                    )
                    && self.region_stack.last().is_some_and(|r| r.zero_on_free)
                {
                    return true;
                }
                // `arena_str(secret)` ลง arena ธรรมดายังเป็นข้อมูลลับชุดเดิม (`BUG-026`)
                args.iter().any(|a| self.expr_zero_on_free_tainted(&a.expr))
            }
            ExprKind::Ident(name) => self
                .lookup_var(name)
                .is_some_and(|v| v.zero_on_free_tainted),
            ExprKind::Field { base, name } => {
                // metadata ล้วน (เช่น `secret.len`) ไม่เปิดเผย payload จึงไม่ติด taint (`vex explain E0221`)
                if matches!(
                    name.as_str(),
                    "len" | "is_ok" | "is_err" | "index" | "generation"
                ) {
                    false
                } else {
                    self.expr_zero_on_free_tainted(base)
                }
            }
            ExprKind::Slice { base, start, end } => {
                self.expr_zero_on_free_tainted(base)
                    || [start, end]
                        .into_iter()
                        .flatten()
                        .any(|bound| self.expr_zero_on_free_tainted(bound))
            }
            ExprKind::Index { base, index } => {
                self.expr_zero_on_free_tainted(base) || self.expr_zero_on_free_tainted(index)
            }
            ExprKind::Unary { operand, .. } => self.expr_zero_on_free_tainted(operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr_zero_on_free_tainted(lhs) || self.expr_zero_on_free_tainted(rhs)
            }
            ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
                fields
                    .iter()
                    .any(|f| self.expr_zero_on_free_tainted(&f.value))
            }
            ExprKind::EnumVariant { args, .. } => {
                args.iter().any(|a| self.expr_zero_on_free_tainted(a))
            }
            ExprKind::PointerCast { expr: inner, .. } => self.expr_zero_on_free_tainted(inner),
            ExprKind::Dbg { expr: inner } | ExprKind::Try { expr: inner } => {
                self.expr_zero_on_free_tainted(inner)
            }
            ExprKind::UnsafeBlock(block) => {
                if let Some(Stmt::Expr { expr: tail, .. }) = block.stmts.last() {
                    self.expr_zero_on_free_tainted(tail)
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// ตรวจว่านิพจน์สร้างหรือส่งต่อ pointer ที่อ้างถึง local stack หรือ `inout` param หรือไม่ (`D-016`)
    fn expr_local_ref_origin(&self, expr: &Expr) -> Option<LocalRefOrigin> {
        match &expr.kind {
            ExprKind::Unary {
                op: UnaryOp::AddrOf,
                operand,
            } => self.addr_of_origin(operand),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                if !self.expr_can_hold_region_ref(expr) {
                    None
                } else {
                    self.expr_local_ref_origin(operand)
                }
            }
            ExprKind::Ident(name) => self.lookup_var(name).and_then(|v| v.local_ref_origin),
            ExprKind::Field { base, name } => {
                if matches!(
                    name.as_str(),
                    "len" | "is_ok" | "is_err" | "index" | "generation"
                ) || !self.expr_can_hold_region_ref(expr)
                {
                    None
                } else {
                    self.expr_local_ref_origin(base)
                }
            }
            ExprKind::Slice { base, .. } => self.expr_local_ref_origin(base),
            ExprKind::Index { base, .. } => {
                if !self.expr_can_hold_region_ref(expr) {
                    None
                } else {
                    self.expr_local_ref_origin(base)
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Field { base, name } = &callee.kind {
                    if name == "must" && self.infer_expr_type(base) == Some(Type::TestingT) {
                        if !self.expr_can_hold_region_ref(expr) {
                            return None;
                        }
                        return args
                            .first()
                            .and_then(|a| self.expr_local_ref_origin(&a.expr));
                    }
                    if matches!(name.as_str(), "Get" | "get") {
                        if matches!(
                            self.infer_expr_type(base),
                            Some(Type::SlotMap(elem)) | Some(Type::Vec(elem)) if !elem.can_hold_region_ref(&self.structs)
                        ) {
                            return None;
                        }
                        if matches!(
                            self.infer_expr_type(base),
                            Some(Type::Map { val, .. }) if !val.can_hold_region_ref(&self.structs)
                        ) {
                            return None;
                        }
                        return self.expr_local_ref_origin(base);
                    }
                    return None;
                }
                if let ExprKind::Ident(name) = &callee.kind {
                    if matches!(name.as_str(), "Ok" | "Err")
                        || Type::from_primitive_name(name).is_some()
                    {
                        return args
                            .first()
                            .and_then(|a| self.expr_local_ref_origin(&a.expr));
                    }
                    if let Some(sig) = self.functions.get(name)
                        && sig.ret.can_hold_region_ref(&self.structs)
                    {
                        let mut found = None;
                        for arg in args {
                            if self.arg_may_reach(sig, &arg.expr, &sig.ret) {
                                found = Self::combine_local_ref_origin(
                                    found,
                                    self.expr_local_ref_origin(&arg.expr),
                                );
                            }
                        }
                        return found;
                    }
                }
                None
            }
            ExprKind::Dbg { expr: inner } => self.expr_local_ref_origin(inner),
            ExprKind::Try { expr: inner } => {
                if !self.expr_can_hold_region_ref(expr) {
                    None
                } else {
                    self.expr_local_ref_origin(inner)
                }
            }
            ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
                let mut found = None;
                for f in fields {
                    found =
                        Self::combine_local_ref_origin(found, self.expr_local_ref_origin(&f.value));
                }
                found
            }
            ExprKind::EnumVariant { args, .. } => {
                let mut found = None;
                for arg in args {
                    found = Self::combine_local_ref_origin(found, self.expr_local_ref_origin(arg));
                }
                found
            }
            ExprKind::PointerCast { expr: inner, .. } => self.expr_local_ref_origin(inner),
            ExprKind::UnsafeBlock(block) => {
                if let Some(Stmt::Expr { expr: tail, .. }) = block.stmts.last() {
                    self.expr_local_ref_origin(tail)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// คำนวณ region ของ pointer ที่ได้จาก `&place` แม้ชนิดปลายทางของ place จะเป็น Copy scalar
    /// เช่น `&buf[0]` หรือ `&(*p).x` (`BUG-008` / `D-054`)
    fn addr_of_escape_region(&self, operand: &Expr) -> Option<RegionTag> {
        match &operand.kind {
            ExprKind::Index { base, .. } | ExprKind::Field { base, .. } => {
                self.addr_of_escape_region(base)
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand: inner,
            } => self.addr_of_escape_region(inner),
            _ => self.expr_escape_region(operand),
        }
    }

    fn addr_of_origin(&self, operand: &Expr) -> Option<LocalRefOrigin> {
        let cur_depth = self.scopes.len().saturating_sub(1);
        match &operand.kind {
            ExprKind::Ident(name) => match self.lookup_var(name) {
                Some(v) if v.is_inout_param => Some(LocalRefOrigin::InoutParam),
                Some(v) => Some(LocalRefOrigin::LocalStack(v.declared_scope_depth)),
                None => Some(LocalRefOrigin::LocalStack(cur_depth)),
            },
            ExprKind::Field { base, .. } => self.addr_of_origin(base),
            // การ `&(*p)` บน raw pointer จากภายนอกไม่ได้อ้างถึง stack slot ของฟังก์ชันนี้
            ExprKind::Unary {
                op: UnaryOp::Deref, ..
            } => None,
            // สมาชิก slice อยู่ใน buffer ที่คุมด้วย `escape_region` ไม่ใช่ stack frame ของตัวแปรนี้
            ExprKind::Index { .. } => None,
            _ => Some(LocalRefOrigin::LocalStack(cur_depth)),
        }
    }

    const fn mode_name(mode: ParamMode) -> &'static str {
        match mode {
            ParamMode::Let => "let",
            ParamMode::Inout => "inout",
            ParamMode::Move => "move",
        }
    }

    fn expr_snippet(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Ident(name) => name.clone(),
            ExprKind::Field { base, name } => format!("{}.{name}", Self::expr_snippet(base)),
            _ => "expr".to_string(),
        }
    }

    fn strip_addr_of_snippet(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Unary {
                op: UnaryOp::AddrOf,
                operand,
            } => Self::expr_snippet(operand),
            _ => Self::expr_snippet(expr),
        }
    }
}
