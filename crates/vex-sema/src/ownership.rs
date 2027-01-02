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

use crate::provenance::{OS_ARGS, REACH_NONE, Reach, Source, Sources, UNKNOWN};
use crate::types::{FuncSig, StructInfo, Type, is_place_expr};
use crate::{BuildProfile, TypeCheckedAst, TypedAst};
use scope::Scope;

mod races;
mod ranges;
mod scope;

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

    /// คืนตำแหน่ง `Span` ที่ตัวแปรถูก `move` (ถ้าอยู่ในสถานะ `Moved` หรือ `MaybeMoved`)
    fn move_span(&self) -> Option<&Span> {
        match self {
            Self::Live => None,
            Self::Moved(s) | Self::MaybeMoved(s) => Some(s),
        }
    }
}

/// `@arena` ที่กำลังเปิดอยู่
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RegionTag {
    id: u32,
    scope_depth: usize,
    zero_on_free: bool,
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
    declared_loop_depth: usize,
    declared_scope_depth: usize,
    zero_on_free_tainted: bool,
    /// ที่มาและอายุของค่า และของสิ่งที่อ่านได้ผ่านค่านี้ แยกทีละชั้น (`BUG-028`, `BUG-029`, `D-033`)
    sources: Sources,
    /// ข้อมูล provenance และ taint ของผลลัพธ์เมื่อเรียก `t.join()` บน `Task[T]` (`D-041`)
    task_join_sources: Option<Sources>,
    task_join_tainted: bool,
    /// ลำดับการประกาศ ใช้แยกตัวแปรชื่อซ้ำและตัวแปรเดิมของคนละรอบ
    id: usize,
    /// ประกาศด้วย `:=` หรือเป็นพารามิเตอร์ `let` จึงมีค่าเดียวตลอด
    is_fixed: bool,
    /// ค่าของ `usize` ที่เปลี่ยนไม่ได้ เท่าที่รู้ (`D-047`)
    term: Option<ranges::Term>,
    /// ช่วงที่ `l := a[x:y]` ตัดมา
    view: Option<ranges::Range>,
}

/// เฟรมติดตามการเข้าถึงข้าม `spawn` ภายในบล็อก `@scope` (`05-concurrency.md` §3)
#[derive(Debug, Clone)]
struct ScopeExclusivity {
    scope_id: u32,
    scope_depth: usize,
    loop_depth_at_entry: usize,
    spawn_reads: Vec<ScopeAccess>,
    spawn_writes: Vec<ScopeAccess>,
    /// การเขียนของตัวแม่ที่อาจเกิดหลัง `spawn` ซึ่งอยู่ถัดไปในโค้ด (`BUG-036`)
    parent_writes: Vec<ParentWrite>,
}

/// การเข้าถึงตัวแปรหนึ่งครั้งภายใน `@scope`
#[derive(Debug, Clone)]
struct ScopeAccess {
    path: AccessPath,
    span: Span,
    /// ความลึกของ scope ที่ประกาศตัวแปรราก ใช้แยกตัวแปรชื่อซ้ำ
    depth: usize,
    /// จำนวนลูปที่ครอบการประกาศ ลูปเหล่านั้นสร้างตัวแปรใหม่ทุกรอบ
    loops: usize,
    /// ช่วงของ slice ที่เข้าถึง ถ้าไม่ใช่ทั้งตัวแปร (`D-047`)
    range: Option<ranges::Range>,
    /// task ได้สำเนาของตัวแปรไปแล้ว ใช้ร่วมกันแค่หน่วยความจำที่ตัวแปรชี้ (`D-048`)
    is_copied: bool,
}

/// การเขียนที่จะเกิดซ้ำในรอบถัดไปของลูป หรือเกิดตอนจบบล็อกผ่าน `defer`
#[derive(Debug, Clone)]
struct ParentWrite {
    access: ScopeAccess,
    /// ลูปนอกสุดภายใน `@scope` ที่ครอบการเขียนนี้และไม่ได้สร้างตัวแปรใหม่ทุกรอบ
    outer_loop: Option<Span>,
    /// จำนวน scope ขณะลงทะเบียน `defer` ของบล็อกข้างใน `@scope`
    defer_block: Option<usize>,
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

    /// จัดรูปแบบเส้นทางเป็นสตริง เช่น `p.a.b` สำหรับใช้ในข้อความ diagnostic
    fn display(&self) -> String {
        if self.fields.is_empty() {
            self.root.clone()
        } else {
            format!("{}.{}", self.root, self.fields.join("."))
        }
    }
}

impl ScopeAccess {
    /// ซ้อนทับกันและเป็นตัวแปรเดียวกัน ไม่ใช่แค่ชื่อซ้ำ
    fn overlaps(&self, other: &Self) -> bool {
        self.depth == other.depth && self.path.overlaps(&other.path)
    }

    /// ส่วนท้ายของข้อความเมื่อทั้งคู่เป็นช่วงแต่พิสูจน์ไม่ได้ว่าแยกกัน
    fn why_overlapping(&self, other: &Self) -> (String, String) {
        ranges::Range::note(other.range.as_ref(), self.range.as_ref()).unwrap_or_default()
    }
}

/// ข้อมูลการเข้าถึงในหนึ่งอาร์กิวเมนต์ของจุดเรียกฟังก์ชัน
#[derive(Debug, Clone)]
struct ArgAccess<'e> {
    arg_idx: usize,
    expr: &'e Expr,
    mode: ParamMode,
    path: AccessPath,
    span: Span,
    /// อ่านแค่ความยาวของ slice หรือ `str` ซึ่งถูกคัดลอกก่อนเรียก จึง alias กับ `inout` ไม่ได้ (`D-043`)
    is_len: bool,
    /// `v` ใน `v.pop()`: ผลถูกคัดลอกแล้ว ชนได้เฉพาะกับ `inout v` ในการเรียกเดียวกัน (`D-044`)
    is_popped: bool,
}

/// `inner` อยู่ในช่วงของ `outer` ทั้งหมด
fn is_within(inner: &Span, outer: &Span) -> bool {
    inner.file == outer.file
        && inner.byte_start >= outer.byte_start
        && inner.byte_end <= outer.byte_end
}

/// ตัวแปรต้นทางที่ `match` กำลังแกะ container ออกมาอ่านอยู่ (ห้ามแก้หรือย้ายจนกว่าจะจบ `match`)
#[derive(Debug, Clone)]
struct MatchSource {
    path: AccessPath,
    scope_depth: usize,
}

impl OwnVar {
    /// รวมที่มาของผลลัพธ์ `join` จากอีกเส้นทางหนึ่ง; เส้นทางที่ไม่รู้ที่มาทำให้ผลรวมไม่รู้ด้วย
    fn absorb_task_meta(&mut self, other: &Self) -> bool {
        let mut changed = other.task_join_tainted && !self.task_join_tainted;
        self.task_join_tainted |= other.task_join_tainted;
        match (&mut self.task_join_sources, &other.task_join_sources) {
            (Some(mine), Some(new)) => changed |= mine.absorb(new),
            (mine @ Some(_), None) => {
                *mine = None;
                changed = true;
            }
            (None, _) => {}
        }
        changed
    }
}

/// ภาพจำลองสถานะ ownership ของทุก lexical scope ใช้สำหรับเปรียบเทียบและ join ข้ามกิ่ง
type ScopeSnapshot = Vec<Scope>;

/// เฟรมติดตามสถานะ `continue` และ `break` ของลูป `for` ที่ครอบอยู่
#[derive(Debug, Clone)]
struct LoopFrame {
    /// ลำดับ scope แรกของ body ลูป (ใช้รันผลของ `defer` ตอน `break`/`continue`)
    scope_depth: usize,
    /// สถานะของตัวแปรตอนเริ่มเข้าลูป
    before: ScopeSnapshot,
    continue_snapshots: Vec<ScopeSnapshot>,
    break_snapshots: Vec<ScopeSnapshot>,
    span: (usize, usize),
    /// ตัวแปรลำดับนี้ขึ้นไปประกาศใน body จึงเป็นคนละตัวทุกรอบ
    first_binding: usize,
    induction: Option<ranges::Induction>,
}

/// ตัวตรวจ ownership และ exclusivity ระดับทั้งโมดูล (Stage 2 ของ `vex-sema`)
pub(crate) fn verify_ownership(mut checked: TypeCheckedAst) -> Result<TypedAst, Vec<Diagnostic>> {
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
        next_scope_id: 0,
        scope_frames: Vec::new(),
        in_spawn_args: false,
        is_spawned_call: false,
        loop_spans: Vec::new(),
        defer_block: None,
        suppress_scope_read: false,
        block_values: BTreeMap::new(),
        match_sources: Vec::new(),
        held_places: Vec::new(),
        held_conflicts: Vec::new(),
        assigned_owners: Vec::new(),
        params: BTreeMap::new(),
        is_dev: checked.program.profile() == BuildProfile::Dev,
        ensures: Vec::new(),
        diagnostics: Vec::new(),
        races: races::Races::default(),
        ranges: ranges::Ranges::default(),
        other_paths: Vec::new(),
    };

    let funcs: Vec<&FuncDecl> = checked
        .ast
        .decls()
        .iter()
        .filter_map(|decl| match decl {
            TopDecl::Func(func) => Some(func),
            _ => None,
        })
        .collect();
    let mut diagnostics = Vec::new();
    for (func, found) in funcs.iter().zip(verifier.check_all(&funcs)) {
        let reported = diagnostics.len();
        diagnostics.extend(found);
        checked.std_errors.enter(func);
        checked.std_errors.leave(&mut diagnostics, reported);
    }
    checked.std_errors.report(&mut diagnostics);

    if diagnostics.is_empty() {
        Ok(TypedAst {
            ast: checked.ast,
            program: checked.program,
        })
    } else {
        crate::dedupe_diagnostics(&mut diagnostics);
        Err(diagnostics)
    }
}

/// ตัวตรวจ ownership, Law of Exclusivity, อายุ `@arena`/`&local` และ taint `zero_on_free`
pub(crate) struct OwnershipVerifier {
    functions: BTreeMap<String, FuncSig>,
    structs: BTreeMap<String, StructInfo>,
    enums: BTreeMap<String, crate::EnumInfo>,
    scopes: ScopeSnapshot,
    /// สถานะของเส้นทางอื่นที่จะมารวมกับเส้นทางที่กำลังตรวจ (`BUG-040`)
    other_paths: Vec<ScopeSnapshot>,
    /// รายการตัวแปรที่ถูกอ่านภายใน `defer` แยกตาม lexical scope
    defer_reads: Vec<Vec<(String, Span)>>,
    /// ตัวแปรที่ `defer` จะโอนความเป็นเจ้าของออกไปตอนจบ scope (มีผลหลัง scope นั้นจบ)
    defer_moves: Vec<Vec<(String, Span)>>,
    loop_depth: usize,
    loop_frames: Vec<LoopFrame>,
    next_region_id: u32,
    region_stack: Vec<RegionTag>,
    next_scope_id: u32,
    scope_frames: Vec<ScopeExclusivity>,
    in_spawn_args: bool,
    /// การเรียกถัดไปคือตัวที่ `spawn` เอง ไม่ใช่การเรียกในอาร์กิวเมนต์ซึ่งตัวแม่เป็นผู้ทำ
    is_spawned_call: bool,
    /// ลูปที่ครอบอยู่ จากนอกเข้าใน (ยาวเท่า `loop_depth`)
    loop_spans: Vec<Span>,
    /// จำนวน scope ขณะลงทะเบียน `defer` ที่กำลังตรวจ
    defer_block: Option<usize>,
    suppress_scope_read: bool,
    /// ที่มาและ taint ของค่าท้าย `unsafe { }` ที่จบไปแล้ว ตามตำแหน่งของบล็อก (`BUG-031`)
    block_values: BTreeMap<(usize, usize), (Sources, bool)>,
    match_sources: Vec<MatchSource>,
    /// container ที่ส่วนหน้าของนิพจน์ (receiver, อาร์กิวเมนต์, ฟิลด์ของ literal) ถือไว้ระหว่างคำนวณส่วนหลัง (`BUG-071`)
    held_places: Vec<(MatchSource, Span)>,
    /// คู่ `(ที่ถือ, ที่ย้ายหรือแทนที่)` ซึ่งรายงานแล้ว การชนเดียวกันจึงไม่ถูกรายงานซ้ำจากการตรวจอื่น
    held_conflicts: Vec<(Span, Span)>,
    /// ตัวแปรหรือ struct ที่ `=` จะเขียนฟิลด์ของมันหลังคำนวณค่าเสร็จ จึงห้ามย้ายระหว่างนั้น (`BUG-072`)
    assigned_owners: Vec<MatchSource>,
    params: BTreeMap<String, ParamInfo>,
    is_dev: bool,
    /// เงื่อนไข `ensures` ของฟังก์ชันปัจจุบัน ซึ่ง `?` ต้องตรวจด้วย (ว่างเสมอใน `--release`)
    ensures: Vec<Expr>,
    diagnostics: Vec<Diagnostic>,
    races: races::Races,
    ranges: ranges::Ranges,
}

impl OwnershipVerifier {
    /// บันทึก diagnostic ระดับ Error พร้อมข้อเสนอแก้ไขอัตโนมัติ (`suggested_edits`)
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

    /// เปิด lexical scope ใหม่พร้อมรายการ `defer_reads` และ `defer_moves`
    fn push_scope(&mut self) {
        self.scopes.push(Scope::default());
        self.defer_reads.push(Vec::new());
        self.defer_moves.push(Vec::new());
    }

    /// ปิด lexical scope ปัจจุบันพร้อมล้างข้อมูล `defer` ของ scope นั้น
    fn pop_scope(&mut self) {
        let closed = self.scopes.len();
        for frame in &mut self.scope_frames {
            // ตัวแปรของ scope นี้หมดไปแล้ว ชื่อเดียวกันที่ประกาศใหม่ไม่เกี่ยวกัน
            frame.spawn_reads.retain(|a| a.depth + 1 < closed);
            frame.spawn_writes.retain(|a| a.depth + 1 < closed);
            frame.parent_writes.retain_mut(|w| {
                if w.defer_block == Some(closed) {
                    w.defer_block = None;
                }
                w.access.depth + 1 < closed && (w.outer_loop.is_some() || w.defer_block.is_some())
            });
        }
        self.release_sent(closed);
        let _ = self.scopes.pop();
        let _ = self.defer_reads.pop();
        let _ = self.defer_moves.pop();
        self.forget_unreachable(closed);
        self.forget_facts(closed);
    }

    /// ผูกตัวแปรใหม่ลง scope ปัจจุบันด้วยสถานะ `MoveState::Live`
    fn bind_var(
        &mut self,
        name: String,
        ty: Option<Type>,
        param_mode: Option<ParamMode>,
        zero_on_free_tainted: bool,
    ) {
        if name == "_" {
            return;
        }
        let scope_depth = self.scopes.len().saturating_sub(1);
        let id = self.ranges.next_binding;
        self.ranges.next_binding += 1;
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name,
                OwnVar {
                    ty,
                    is_inout_param: param_mode == Some(ParamMode::Inout),
                    is_let_param: param_mode == Some(ParamMode::Let),
                    is_match_payload: false,
                    state: MoveState::Live,
                    declared_loop_depth: self.loop_depth,
                    declared_scope_depth: scope_depth,
                    zero_on_free_tainted,
                    sources: Sources::default(),
                    task_join_sources: None,
                    task_join_tainted: false,
                    id,
                    is_fixed: param_mode == Some(ParamMode::Let),
                    term: None,
                    view: None,
                },
            );
        }
    }

    /// ค้นหาข้อมูล `OwnVar` จาก scope ชั้นในสุดไล่ออกด้านนอก
    fn lookup_var(&self, name: &str) -> Option<&OwnVar> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v);
            }
        }
        None
    }

    /// ค้นหา `OwnVar` แบบ mutable จาก scope ชั้นในสุดไล่ออกด้านนอก
    fn lookup_var_mut(&mut self, name: &str) -> Option<&mut OwnVar> {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(v) = scope.get_mut(name) {
                return Some(v);
            }
        }
        None
    }

    /// รีเซ็ตสถานะแล้วตรวจ ownership/exclusivity/region/taint ของฟังก์ชันหนึ่งตัว
    fn check_func(&mut self, func: &FuncDecl) {
        self.scopes.clear();
        self.defer_reads.clear();
        self.defer_moves.clear();
        self.loop_depth = 0;
        self.loop_spans.clear();
        self.loop_frames.clear();
        self.region_stack.clear();
        self.block_values.clear();
        self.match_sources.clear();
        self.held_places.clear();
        self.assigned_owners.clear();
        self.params.clear();
        self.ensures.clear();
        self.races.start_function();
        self.start_ranges(&func.body);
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
            self.bind_var(p.name.clone(), param_ty, Some(p.mode), false);
            self.set_sources(&p.name, sources);
        }

        let terminated = self.check_block(&func.body, false);
        if !terminated {
            self.check_defer_reads_down_to(0);
        }
        self.pop_scope();
    }

    /// คืน `true` หาก block นี้จบด้วยการควบคุมการไหลเสมอ (`return` / `break` / `continue`
    /// หรือลูปที่ไม่มีทางออก)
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

    /// ตรวจคำสั่งหนึ่งคำสั่งและคืน `true` หากจบการไหล (เช่น `return`/`break`/`continue`)
    fn check_stmt(&mut self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::ShortVarDecl { name, value, .. } => {
                self.check_expr(value);
                let ty = self.infer_expr_type(value);
                let tainted = self.expr_zero_on_free_tainted(value);
                let task_meta = self.expr_task_meta(value);
                self.consume_into_binding(name, value);
                let sources = self.expr_sources(value);
                let term = self.fixed_term(ty.as_ref(), value);
                // ช่วงของช่วงไม่จำ
                let view = matches!(value.kind, ExprKind::Slice { .. })
                    .then(|| self.place_range(value))
                    .flatten();
                self.bind_var(name.clone(), ty, None, tainted);
                if let Some(var) = self.scopes.last_mut().and_then(|s| s.get_mut(name)) {
                    var.is_fixed = true;
                    var.term = term;
                    var.view = view;
                }
                let escaped =
                    self.check_ref_store(name, sources.escaping(self.scopes.len()), &value.span);
                self.diagnostics.extend(escaped);
                self.set_sources(name, sources);
                self.set_task_meta(name, task_meta);
                false
            }
            Stmt::VarDecl {
                name,
                ty: ty_expr,
                value,
                ..
            } => {
                let tainted = value.as_ref().is_some_and(|val| {
                    self.check_expr(val);
                    self.expr_zero_on_free_tainted(val)
                });
                let task_meta = value.as_ref().and_then(|val| self.expr_task_meta(val));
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
                self.bind_var(name.clone(), var_ty, None, tainted);
                if let Some(val) = value {
                    let escaped =
                        self.check_ref_store(name, sources.escaping(self.scopes.len()), &val.span);
                    self.diagnostics.extend(escaped);
                }
                self.set_sources(name, sources);
                self.set_task_meta(name, task_meta);
                false
            }
            Stmt::Assign {
                target,
                value,
                compound,
                span,
            } => {
                if matches!(&target.kind, ExprKind::Ident(n) if n == "_") {
                    self.check_expr(value);
                    self.consume_into_binding("_", value);
                    return false;
                }
                self.check_place_unchanged(target, span, false);
                if let ExprKind::Ident(name) = &target.kind {
                    // ตรวจ RHS ก่อนเสมอเพื่อให้ `x = use(x)` หลัง `move` ยังถูกจับ E0208
                    self.check_expr(value);
                    self.check_assign_race(target, span);
                    self.touch_assign(target, value, span);
                    let tainted = self.expr_zero_on_free_tainted(value);
                    let task_meta = self.expr_task_meta(value);
                    let value_sources = self.expr_sources(value);
                    let own_reach = self.var_reach(name).unwrap_or(REACH_NONE);
                    if let Some(region) = self.escaping_region(&value_sources, own_reach) {
                        self.emit_with_edit(
                            "E0209",
                            "arena_escape",
                            span.clone(),
                            format!(
                                "value allocated in `@arena`{region} cannot be assigned to outer variable `{name}`"
                            ),
                            format!(
                                "ห้ามกำหนดค่าที่จองใน `@arena`{region} ให้กับตัวแปร `{name}` ที่อยู่ขอบเขตชั้นนอก"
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
                    let escaped =
                        self.check_ref_store(name, value_sources.escaping(own_reach), span);
                    self.diagnostics.extend(escaped);
                    // `x = x` เป็น no-op ใน `vex-ir` จึงไม่ถือว่าโอนความเป็นเจ้าของ
                    if !matches!(&value.kind, ExprKind::Ident(src) if src == name) {
                        self.consume_owned(value);
                    }
                    if let Some(var) = self.lookup_var_mut(name) {
                        var.state = MoveState::Live;
                        var.zero_on_free_tainted = tainted;
                    }
                    self.set_sources(name, value_sources);
                    self.set_task_meta(name, task_meta);
                    return false;
                }
                // การกำหนดค่าให้ฟิลด์หรือผ่าน pointer ต้องมี place ต้นทางที่ยัง Live
                let outer_target = self
                    .races
                    .assign_target
                    .replace((target.span.byte_start, target.span.byte_end));
                self.check_place_read(target);
                self.races.assign_target = outer_target;
                let owners = self.assigned_owners.len();
                self.assigned_owners.extend(self.owner_of_field(target));
                match &value.kind {
                    // ตำแหน่งของ `op=` ถูกหาครั้งเดียวและตรวจไปแล้วข้างบน (`D-038`)
                    ExprKind::Binary { rhs, .. } if *compound => self.check_expr(rhs),
                    _ => self.check_expr(value),
                }
                let value_tainted = self.expr_zero_on_free_tainted(value);
                if matches!(target.kind, ExprKind::Index { .. }) && self.expr_owns_container(value)
                {
                    self.emit_owned_element_forbidden(value);
                } else if matches!(target.kind, ExprKind::Index { .. })
                    && self
                        .infer_expr_type(value)
                        .is_some_and(|t| t.contains_task(&self.structs, &self.enums))
                {
                    self.diagnostics.push(Diagnostic {
                        code: "E0204",
                        kind: "task_in_container_forbidden",
                        severity: Severity::Error,
                        span: Some(value.span.clone()),
                        message_en: "cannot store `Task[T]` inside a slice".to_string(),
                        message_th: "ห้ามเก็บ `Task[T]` ไว้ใน slice".to_string(),
                        suggested_edits: Vec::new(),
                    });
                } else {
                    self.consume_owned(value);
                }
                self.assigned_owners.truncate(owners);
                self.check_assign_race(target, span);
                self.touch_assign(target, value, span);
                let root = Self::extract_place_path(target).map(|p| p.root);
                let label = root.clone().unwrap_or_else(|| Self::expr_snippet(target));
                // ตัดสินจากหน่วยความจำที่เขียนถึงจริง ไม่ใช่จากตัวแปรที่ใช้เขียน (`BUG-028`)
                let target_reach = self.write_reach(target);
                let target_ty = self.infer_expr_type(target);
                let value_sources = self.expr_sources(value).typed(target_ty.as_ref());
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
                    value_tainted,
                );
                let escaped =
                    self.check_ref_store(&label, value_sources.escaping(target_reach), span);
                self.diagnostics.extend(escaped);
                if self.escaping_region(&value_sources, target_reach).is_some() {
                    // ตัวแปรที่ใช้เขียนอยู่ชั้นใน แต่หน่วยความจำที่มันชี้อยู่นานกว่า
                    let is_alias = self.lookup_var(&label).is_none_or(|v| {
                        value_sources
                            .escaping(target_reach)
                            .any(|s| s.reach <= v.declared_scope_depth + 1)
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
                    if value_tainted {
                        self.taint_stored_memory(&root);
                    }
                }
                if matches!(target.kind, ExprKind::Field { .. })
                    && self.refers_to_inout_param(&value_sources)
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
                for_stmt.never_exits()
            }
            Stmt::Return { value, .. } => {
                if let Some(expr) = value {
                    self.check_expr(expr);
                    let sources = self.expr_sources(expr);
                    if sources.escaping(0).any(|s| s.variable().is_some()) {
                        let (en, th, desc) = match self.refers_to_inout_param(&sources) {
                            false => (
                                "cannot return a reference to a local variable (second-class reference escapes scope)",
                                "ห้าม `return` การอ้างอิงไปยังตัวแปรท้องถิ่น (Second-Class Reference หลุดออกนอกขอบเขต)",
                                "คืนค่าด้วย copy/move แทนการคืน `&local`",
                            ),
                            true => (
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
                    } else if self.escaping_region(&sources, 0).is_some() {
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
                self.leave_loop_scopes();
                if let Some(frame) = self.loop_frames.last_mut() {
                    let snap = self.scopes.clone();
                    frame.break_snapshots.push(snap);
                }
                true
            }
            Stmt::Continue { .. } => {
                self.leave_loop_scopes();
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
            Stmt::Scope { token, body, span } => {
                let scope_id = self.next_scope_id;
                self.next_scope_id += 1;
                self.push_scope();
                let scope_depth = self.scopes.len();
                if let Some(tok_name) = token {
                    self.bind_var(tok_name.clone(), Some(Type::CancelToken), None, false);
                    let tok_src = Sources::root(
                        &format!("#scope_{scope_id}"),
                        Some(Type::CancelToken),
                        false,
                        scope_depth,
                    );
                    self.set_sources(tok_name, tok_src);
                }
                self.scope_frames.push(ScopeExclusivity {
                    scope_id,
                    scope_depth,
                    loop_depth_at_entry: self.loop_depth,
                    spawn_reads: Vec::new(),
                    spawn_writes: Vec::new(),
                    parent_writes: Vec::new(),
                });
                self.races.open_frame(scope_depth, self.loop_depth);
                self.ranges
                    .scope_spans
                    .push((span.byte_start, span.byte_end));
                let term = self.check_block(body, false);
                let _ = self.ranges.scope_spans.pop();
                let _ = self.scope_frames.pop();
                self.races.close_frame();
                if !term {
                    let top_idx = self.defer_reads.len().saturating_sub(1);
                    self.check_defer_reads_down_to(top_idx);
                    self.apply_defer_moves_down_to(top_idx);
                }
                self.pop_scope();
                term
            }
            Stmt::Defer { body, .. } => {
                // `BUG-006`: รัน Stage-2 ครบทุกกฎ (region escape, `INH-002` taint, exclusivity, live-ness)
                // ภายใต้ `region_stack` ปัจจุบัน (ตรงตาม §5.1) โดย snapshot/restore เฉพาะ `MoveState`
                // เพื่อไม่ให้ `move` ใน `defer` ทำให้ตัวแปรตายก่อนคำสั่งถัดไปใน body ทำงาน
                let saved = self.scopes.clone();
                let outer_defer = self.defer_block.replace(self.scopes.len());
                match body {
                    DeferBody::Block(block) => {
                        let _ = self.check_block(block, true);
                    }
                    DeferBody::Expr(expr) => {
                        self.check_expr(expr);
                    }
                }
                self.defer_block = outer_defer;
                // `defer` ที่ลงทะเบียนก่อนหน้าจะรันทีหลัง (LIFO) จึงห้ามแตะตัวแปรที่ `defer` นี้โอนออกไปแล้ว
                self.check_defer_reads_down_to(0);
                let mut moves = Vec::new();
                for (scope, saved) in self.scopes.iter_mut().zip(&saved) {
                    for (name, old) in saved.iter() {
                        if scope.get(name).is_none_or(|var| var.state == old.state) {
                            continue;
                        }
                        if let Some(var) = scope.get_mut(name) {
                            if old.state == MoveState::Live
                                && let Some(span) = var.state.move_span()
                            {
                                moves.push((name.to_string(), span.clone()));
                            }
                            var.state = old.state.clone();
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

    /// ตรวจว่าชนิดเป็นหรือมี owned container ซ้อนอยู่ภายใน
    fn type_owns_container(&self, ty: &Type) -> bool {
        ty.owns_container(&self.structs, &self.enums)
    }

    /// ตรวจว่า expression มีชนิดที่ถือ owned container อยู่หรือไม่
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

    fn expr_holds_task(&self, expr: &Expr) -> bool {
        self.infer_expr_type(expr)
            .is_some_and(|t| t.contains_task(&self.structs, &self.enums))
    }

    /// ตรวจว่าชนิดเป็นหรือมี owned container หรือ `Task[T]` ซ้อนอยู่ภายใน (ห้ามใช้ซ้ำหลังโอน)
    fn type_is_owned_or_task(&self, ty: &Type) -> bool {
        ty.owns_container(&self.structs, &self.enums)
            || ty.contains_task(&self.structs, &self.enums)
    }

    /// บันทึกการโอนความเป็นเจ้าของ container หรือ `Task[T]` ออกจากทุกตัวแปรที่ `expr` นำค่าไป (`D-025`, `D-041`)
    ///
    /// ต้องสอดคล้องกับ `mark_moved` ใน `vex-ir` ซึ่งปลดการ free ของตัวแปรต้นทางชุดเดียวกัน
    fn consume_owned(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let Some(var) = self.lookup_var(name) else {
                    return;
                };
                if !var
                    .ty
                    .as_ref()
                    .is_some_and(|t| self.type_is_owned_or_task(t))
                {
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
                self.check_place_unchanged(expr, &expr.span, true);
                self.check_place_race(expr);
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
                if !self
                    .infer_expr_type(expr)
                    .is_some_and(|t| self.type_is_owned_or_task(&t))
                {
                    return;
                }
                if let Some(root) = self.match_payload_root(expr) {
                    self.emit_move_out_of_match_payload(&root, &expr.span);
                    return;
                }
                self.check_place_unchanged(expr, &expr.span, true);
                let Some(root) = self.movable_field_root(expr).map(str::to_string) else {
                    self.emit_partial_move(expr);
                    return;
                };
                self.check_place_race(expr);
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

    /// รายงาน `E0204` เมื่อพยายามโอน container ออกจากพารามิเตอร์ `let` หรือ `inout`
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
                v.is_match_payload && v.ty.as_ref().is_none_or(|t| self.type_is_owned_or_task(t))
            })
            .then_some(root)
    }

    /// รายงาน `E0204` เมื่อพยายามย้าย container ออกจากชื่อที่ `match` แกะออกมา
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

    /// บันทึก metadata ของ `Task[T]` (`join_sources`, `join_tainted`) ลง `OwnVar`
    fn set_task_meta(&mut self, name: &str, meta: Option<(Option<Sources>, bool)>) {
        if let Some(var) = self.lookup_var_mut(name) {
            match meta {
                Some((sources, tainted)) => {
                    var.task_join_sources = sources;
                    var.task_join_tainted = tainted;
                }
                None => {
                    var.task_join_sources = None;
                    var.task_join_tainted = false;
                }
            }
        }
    }

    /// ดึง `(join_sources, join_tainted)` จากนิพจน์ชนิด `Task[T]` (`spawn ...` หรือตัวแปร `t`)
    fn expr_task_meta(&self, expr: &Expr) -> Option<(Option<Sources>, bool)> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let var = self.lookup_var(name)?;
                if matches!(var.ty, Some(Type::Task(_))) || var.task_join_sources.is_some() {
                    Some((var.task_join_sources.clone(), var.task_join_tainted))
                } else {
                    None
                }
            }
            ExprKind::Spawn { expr: inner } => {
                let ExprKind::Call { callee, args } = &inner.kind else {
                    return Some((Some(Sources::unknown()), true));
                };
                let join_sources = self.call_sources(inner, callee, args);
                let join_tainted = args.iter().any(|a| self.expr_zero_on_free_tainted(&a.expr));
                Some((Some(join_sources), join_tainted))
            }
            ExprKind::Dbg { expr: inner } => self.expr_task_meta(inner),
            _ => None,
        }
    }

    /// ตรวจการเข้าถึงตัวแปรในโค้ดตัวแม่เทียบกับ `spawn` ที่ยังทำงานอยู่ใน `@scope` (`05-concurrency.md` §3)
    fn check_scope_parent_access(&mut self, path: &AccessPath, is_write: bool, span: &Span) {
        self.check_parent_access(path, is_write, false, span);
    }

    /// `is_slot` คือให้ค่าใหม่แก่ตัวแปรเอง จึงไม่กระทบ task ที่ได้สำเนาไปแล้ว (`D-048`)
    fn check_parent_access(
        &mut self,
        path: &AccessPath,
        is_write: bool,
        is_slot: bool,
        span: &Span,
    ) {
        if self.scope_frames.is_empty() {
            return;
        }
        let mut conflicts: Vec<(String, String, Span)> = Vec::new();
        let access = self.scope_access(path, span);
        for frame in self.scope_frames.iter().rev() {
            for other in &frame.spawn_writes {
                let (wp, ws) = (&other.path, &other.span);

                if self.collides(&access, other) {
                    let (why_en, why_th) = access.why_overlapping(other);
                    let kind_en = if is_write { "mutate" } else { "read" };
                    let kind_th = if is_write {
                        "แก้ไข"
                    } else {
                        "อ่าน"
                    };
                    conflicts.push((
                        format!(
                            "cannot {kind_en} `{}` while a spawned task holds `inout {}` in this `@scope`{why_en}",
                            path.display(),
                            wp.display()
                        ),
                        format!(
                            "ห้าม{kind_th} `{}` ขณะที่มี task จาก `spawn` ถือ `inout {}` อยู่ภายใน `@scope` นี้{why_th}",
                            path.display(),
                            wp.display()
                        ),
                        ws.clone(),
                    ));
                }
            }
            if is_write {
                for other in frame
                    .spawn_reads
                    .iter()
                    .filter(|r| !(is_slot && r.is_copied))
                {
                    let (rp, rs) = (&other.path, &other.span);
                    if self.collides(&access, other) {
                        let (why_en, why_th) = access.why_overlapping(other);
                        conflicts.push((
                            format!(
                                "cannot mutate `{}` while a spawned task borrows `{}` in this `@scope`{why_en}",
                                path.display(),
                                rp.display()
                            ),
                            format!(
                                "ห้ามแก้ไข `{}` ขณะที่มี task จาก `spawn` ยืมอ่าน `{}` อยู่ภายใน `@scope` นี้{why_th}",
                                path.display(),
                                rp.display()
                            ),
                            rs.clone(),
                        ));
                    }
                }
            }
        }
        for (en, th, conflict_span) in conflicts {
            self.races.note_name_error(span);
            self.emit_with_edit(
                "E0204",
                "data_race_exclusivity_violation",
                span.clone(),
                en,
                th,
                SuggestedEdit {
                    span: conflict_span,
                    replacement: String::new(),
                    description: "แยกข้อมูลที่แก้ไขออกจากตัวแปรที่ `spawn` ใช้งาน หรือดำเนินการหลังจบ `@scope`"
                        .to_string(),
                },
            );
        }
    }

    /// ระบุตัวแปรรากของ `path` ให้แยกจากตัวแปรชื่อเดียวกันใน scope อื่นได้
    fn scope_access(&self, path: &AccessPath, span: &Span) -> ScopeAccess {
        ScopeAccess {
            path: path.clone(),
            span: span.clone(),
            depth: self
                .lookup_var(&path.root)
                .map_or(0, |v| v.declared_scope_depth),
            loops: self
                .lookup_var(&path.root)
                .map_or(0, |v| v.declared_loop_depth),
            range: self.ranges.view.clone(),
            is_copied: false,
        }
    }

    /// การเข้าถึง `path` ผ่านนิพจน์ `expr` ซึ่งอาจเป็นแค่ช่วงหนึ่งของ slice
    fn ranged_access(&self, path: &AccessPath, expr: &Expr, span: &Span) -> ScopeAccess {
        ScopeAccess {
            range: self.place_range(expr),
            ..self.scope_access(path, span)
        }
    }

    /// ซ้อนทับกันโดยพิสูจน์ไม่ได้ว่าเป็นคนละช่วง
    fn collides(&self, a: &ScopeAccess, b: &ScopeAccess) -> bool {
        a.overlaps(b) && !self.ranges_apart(a.range.as_ref(), b.range.as_ref())
    }

    /// `task` ชนกับ `later` ซึ่งเกิดในรอบถัดไปของลูปลำดับ `at`
    fn collides_next_round(&self, task: &ScopeAccess, later: &ScopeAccess, at: usize) -> bool {
        let innermost = self
            .loop_frames
            .last()
            .filter(|_| at + 1 == self.loop_frames.len());
        later.overlaps(task)
            && !innermost
                .is_some_and(|f| self.rounds_apart(task.range.as_ref(), later.range.as_ref(), f))
    }

    /// ตัวแม่เขียนหรือย้าย `path`: ตรวจกับ task ที่เริ่มแล้ว และจำไว้ตรวจกับ `spawn` ที่อยู่ก่อนการเขียนนี้
    /// ตามลำดับการทำงานจริง คือรอบถัดไปของลูป หรือ `defer` ของบล็อกข้างใน (`BUG-036`)
    fn check_parent_write(&mut self, path: &AccessPath, span: &Span) {
        self.check_scope_parent_access(path, true, span);
        let access = self.scope_access(path, span);
        self.record_parent_write(&access, self.scope_frames.len());
    }

    /// จำการเขียนไว้ใน `@scope` ชั้นนอกสุด `frames` ชั้น
    fn record_parent_write(&mut self, access: &ScopeAccess, frames: usize) {
        for frame in self.scope_frames.iter_mut().take(frames) {
            let outer_loop = self
                .loop_spans
                .get(frame.loop_depth_at_entry.max(access.loops))
                .cloned();
            // `defer` ของ `@scope` เองทำงานหลังรอทุก task แล้ว
            let defer_block = self.defer_block.filter(|d| *d > frame.scope_depth);
            if outer_loop.is_some() || defer_block.is_some() {
                frame.parent_writes.push(ParentWrite {
                    access: access.clone(),
                    outer_loop,
                    defer_block,
                });
            }
        }
    }

    /// ย้ายหรือแก้ของที่ `place` เป็นเจ้าของ
    fn check_place_race(&mut self, place: &Expr) {
        if let Some(path) = Self::extract_place_path(place) {
            self.check_parent_write(&path, &place.span);
        }
    }

    /// ตรวจการกำหนดค่าให้ `target`
    fn check_assign_race(&mut self, target: &Expr, span: &Span) {
        /// เขียนลงในตัวแปรเองเท่านั้น ไม่ผ่าน slice หรือ pointer
        fn is_own_slot(expr: &Expr) -> bool {
            match &expr.kind {
                ExprKind::Ident(_) => true,
                ExprKind::Field { base, .. } => is_own_slot(base),
                _ => false,
            }
        }
        let Some(path) = Self::extract_place_path(target) else {
            return;
        };
        let range = self.place_range(target);
        let outer = std::mem::replace(&mut self.ranges.view, range);
        // task ได้สำเนาของตัวแปรไปแล้ว การเขียนก่อน `spawn` จึงกระทบเฉพาะของที่ใช้ร่วมกัน
        let copied = is_own_slot(target)
            && self
                .infer_expr_type(target)
                .is_some_and(|t| !self.type_owns_container(&t));
        if copied {
            self.check_parent_access(&path, true, true, span);
        } else {
            self.check_parent_write(&path, span);
        }
        self.ranges.view = outer;
    }

    /// `spawn` อ่านหรือแก้ `access` ทั้งที่ตัวแม่จะเขียนมันอีกก่อนรอ task
    fn later_parent_write(&self, access: &ScopeAccess) -> bool {
        // task จบก่อนออกจาก `@scope` ที่ครอบมัน จึงไม่ชนกับรอบถัดไปของลูปข้างนอก
        self.scope_frames.last().is_some_and(|frame| {
            let at = frame.loop_depth_at_entry.max(access.loops);
            let current = self.loop_spans.get(at);
            frame.parent_writes.iter().any(|w| {
                w.defer_block.is_some() && self.collides(&w.access, access)
                    || current.is_some()
                        && w.outer_loop.as_ref() == current
                        && self.collides_next_round(access, &w.access, at)
            })
        })
    }

    /// `defer` ของบล็อกข้างใน `@scope` ใช้ `access` ซึ่ง `spawn` กำลังจะแก้
    fn later_defer_read(&self, access: &ScopeAccess) -> bool {
        let Some(frame) = self.scope_frames.last() else {
            return false;
        };
        self.defer_reads
            .iter()
            .skip(frame.scope_depth)
            .flatten()
            .any(|(name, _)| *name == access.path.root)
    }

    /// task ยืมของที่จะถูกคืนก่อน `@scope` รอ task หรือไม่
    fn check_spawn_outlives(&mut self, arg: &CallArg) {
        let Some(join_depth) = self.scope_frames.last().map(|f| f.scope_depth) else {
            return;
        };
        let owner_dies = arg.mode != ParamMode::Move
            && self
                .infer_expr_type(&arg.expr)
                .is_none_or(|t| self.type_owns_container(&t))
            && Self::extract_place_path(&arg.expr)
                .and_then(|p| self.var_reach(&p.root))
                .is_some_and(|reach| reach > join_depth);
        let region = self.escaping_region(&self.expr_sources(&arg.expr), join_depth);
        if !owner_dies && region.is_none() {
            return;
        }
        let name = Self::expr_snippet(&arg.expr);
        self.emit_with_edit(
            "E0209",
            "spawn_borrow_escape",
            arg.span.clone(),
            format!("`{name}` is freed before `@scope` waits for the task that borrows it"),
            format!("`{name}` ถูกคืนก่อนที่ `@scope` จะรอ task ที่ยืมมันอยู่"),
            SuggestedEdit {
                span: arg.span.clone(),
                replacement: format!("move {name}"),
                description:
                    "ให้ task รับแบบ `move`, ประกาศค่านี้ในชั้นนอกสุดของ `@scope` หรือครอบ `spawn` ด้วย `@scope` ข้างใน"
                        .to_string(),
            },
        );
    }

    /// ตรวจ `spawn f(args...)` ใน Stage 2: รันกฎ call ปกติ + กฎ data-race ข้าม `spawn` ใน `@scope`
    fn check_spawn_ownership(&mut self, inner: &Expr, span: &Span) {
        self.races.saw_spawn = true;
        let prev = self.in_spawn_args;
        self.in_spawn_args = true;
        self.is_spawned_call = true;
        self.check_expr(inner);
        self.is_spawned_call = false;
        self.in_spawn_args = prev;

        let ExprKind::Call { args, .. } = &inner.kind else {
            return;
        };
        if self.scope_frames.is_empty() {
            return;
        }
        let mut new_reads: Vec<ScopeAccess> = Vec::new();
        let mut new_writes: Vec<ScopeAccess> = Vec::new();
        let mut errors: Vec<(String, String, Span, String)> = Vec::new();

        let top_loop_depth = self
            .scope_frames
            .last()
            .map_or(0, |f| f.loop_depth_at_entry);

        for (idx, arg) in args.iter().enumerate() {
            self.check_spawn_outlives(arg);
            match arg.mode {
                ParamMode::Inout => {
                    let range = self.place_range(&arg.expr);
                    let every_round = self.loop_depth == top_loop_depth + 1
                        && self
                            .loop_frames
                            .last()
                            .is_some_and(|f| self.rounds_apart(range.as_ref(), range.as_ref(), f));
                    if self.loop_depth > top_loop_depth && !every_round {
                        let (why_en, why_th) =
                            ranges::Range::note(range.as_ref(), range.as_ref()).unwrap_or_default();
                        errors.push((
                            format!("cannot pass `inout` argument to `spawn` inside a loop within `@scope` (concurrent iterations would race){why_en}"),
                            format!("ห้ามส่งอาร์กิวเมนต์ `inout` เข้า `spawn` ภายในลูปใต้ `@scope` (แต่ละรอบจะเกิด data race){why_th}"),
                            arg.span.clone(),
                            "ย้ายการแก้ไขเข้า `spawn` แบบ `move` หรือแบ่งข้อมูลก่อนวนลูป".to_string(),
                        ));
                    }
                    let Some(path) = Self::extract_place_path(&arg.expr) else {
                        continue;
                    };
                    let access = self.ranged_access(&path, &arg.expr, &arg.span);
                    if self.later_parent_write(&access) || self.later_defer_read(&access) {
                        errors.push(Self::later_use_error(&access));
                    }
                    for frame in self.scope_frames.iter().rev() {
                        for other in &frame.spawn_writes {
                            let wp = &other.path;
                            if self.collides(&access, other) {
                                let (why_en, why_th) = access.why_overlapping(other);
                                errors.push((
                                    format!(
                                        "data race: `inout {}` conflicts with another spawned task's `inout {}`{why_en}",
                                        path.display(),
                                        wp.display()
                                    ),
                                    format!(
                                        "เกิด data race: `inout {}` ซ้อนทับกับ `inout {}` ของ task อื่นใน `@scope`{why_th}",
                                        path.display(),
                                        wp.display()
                                    ),
                                    arg.span.clone(),
                                    "ส่งคนละตัวแปรหรือคนละฟิลด์ที่ไม่ซ้อนทับกัน".to_string(),
                                ));
                            }
                        }
                        for other in &frame.spawn_reads {
                            let rp = &other.path;
                            if self.collides(&access, other) {
                                let (why_en, why_th) = access.why_overlapping(other);
                                errors.push((
                                    format!(
                                        "data race: `inout {}` conflicts with another spawned task reading `{}`{why_en}",
                                        path.display(),
                                        rp.display()
                                    ),
                                    format!(
                                        "เกิด data race: `inout {}` ซ้อนทับกับ task อื่นที่อ่าน `{}` ใน `@scope`{why_th}",
                                        path.display(),
                                        rp.display()
                                    ),
                                    arg.span.clone(),
                                    "อย่าอ่านและแก้ไขข้อมูลเดียวกันข้าม `spawn` ภายใน `@scope` เดียวกัน".to_string(),
                                ));
                            }
                        }
                    }
                    // `@scope` ชั้นนอกเห็นการเขียนของ task นี้เป็นส่วนหนึ่งของตัวแม่
                    self.record_parent_write(&access, self.scope_frames.len() - 1);
                    new_writes.push(access);
                }
                ParamMode::Let => {
                    let mut arg_paths = Vec::new();
                    self.collect_access_paths(&arg.expr, idx, ParamMode::Let, &mut arg_paths);
                    let ty = self.infer_expr_type(&arg.expr);
                    // ค่าล้วนถูกคัดลอกเข้า task ไปแล้ว จึงเป็นแค่การอ่านของตัวแม่ ณ จุดนี้ (`D-048`)
                    let shares = ty.as_ref().is_none_or(|t| {
                        self.type_is_owned_or_task(t) || self.type_shares_memory(t, 32, &|_| true)
                    });
                    let is_copied = ty.is_some_and(|t| !self.type_is_owned_or_task(&t));
                    for acc in arg_paths.into_iter().filter(|a| !a.is_popped) {
                        let whole = acc.span.byte_start == arg.expr.span.byte_start
                            && acc.span.byte_end == arg.expr.span.byte_end;
                        let access = if whole {
                            self.ranged_access(&acc.path, &arg.expr, &acc.span)
                        } else {
                            self.scope_access(&acc.path, &acc.span)
                        };
                        if shares && self.later_parent_write(&access) {
                            errors.push(Self::later_use_error(&access));
                        }
                        for frame in self.scope_frames.iter().rev() {
                            for other in &frame.spawn_writes {
                                let wp = &other.path;
                                if self.collides(&access, other) {
                                    let (why_en, why_th) = access.why_overlapping(other);
                                    errors.push((
                                        format!(
                                            "data race: reading `{}` conflicts with another spawned task's `inout {}`{why_en}",
                                            acc.path.display(),
                                            wp.display()
                                        ),
                                        format!(
                                            "เกิด data race: การอ่าน `{}` ซ้อนทับกับ `inout {}` ของ task อื่นใน `@scope`{why_th}",
                                            acc.path.display(),
                                            wp.display()
                                        ),
                                        acc.span.clone(),
                                        "อย่าอ่านและแก้ไขข้อมูลเดียวกันข้าม `spawn` ภายใน `@scope` เดียวกัน".to_string(),
                                    ));
                                }
                            }
                        }
                        if shares {
                            new_reads.push(ScopeAccess {
                                is_copied,
                                ..access
                            });
                        }
                    }
                }
                ParamMode::Move => {
                    if let Some(path) = Self::extract_place_path(&arg.expr) {
                        let access = self.ranged_access(&path, &arg.expr, &arg.span);
                        for frame in self.scope_frames.iter().rev() {
                            for used in frame.spawn_writes.iter().chain(&frame.spawn_reads) {
                                let other = &used.path;
                                if self.collides(&access, used) {
                                    let (why_en, why_th) = access.why_overlapping(used);
                                    errors.push((
                                        format!(
                                            "data race: `move {}` conflicts with another spawned task using `{}`{why_en}",
                                            path.display(),
                                            other.display()
                                        ),
                                        format!(
                                            "เกิด data race: `move {}` ซ้อนทับกับ task อื่นที่ใช้ `{}` ใน `@scope`{why_th}",
                                            path.display(),
                                            other.display()
                                        ),
                                        arg.span.clone(),
                                        "อย่าโอนตัวแปรที่ task อื่นยังยืมใช้อยู่ใน `@scope` เดียวกัน".to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        for (en, th, err_span, desc) in errors {
            self.races.note_name_error(&err_span);
            self.emit_with_edit(
                "E0204",
                "data_race_exclusivity_violation",
                err_span.clone(),
                en,
                th,
                SuggestedEdit {
                    span: err_span,
                    replacement: String::new(),
                    description: desc,
                },
            );
        }
        if let Some(frame) = self.scope_frames.last_mut() {
            frame.spawn_reads.extend(new_reads);
            frame.spawn_writes.extend(new_writes);
        }
        let _ = span;
    }

    /// ข้อความของ `spawn` ที่ยืมสิ่งซึ่งตัวแม่จะใช้อีกก่อนรอ task
    fn later_use_error(access: &ScopeAccess) -> (String, String, Span, String) {
        let name = access.path.display();
        (
            format!(
                "data race: `{name}` is used again by a later loop iteration or `defer` while this task may still be running"
            ),
            format!(
                "เกิด data race: `{name}` ถูกใช้อีกในรอบถัดไปของลูปหรือใน `defer` ขณะที่ task นี้อาจยังทำงานอยู่"
            ),
            access.span.clone(),
            "ครอบการแก้ไขและ `spawn` ด้วย `@scope` ข้างใน เพื่อรอ task ก่อนแก้อีกครั้ง".to_string(),
        )
    }

    /// เจ้าของของฟิลด์ `target` เมื่อฟิลด์นั้นถือ container ซึ่ง `=` ต้องคืนค่าเดิมก่อนเขียน
    fn owner_of_field(&self, target: &Expr) -> Option<MatchSource> {
        let ExprKind::Field { base, .. } = &target.kind else {
            return None;
        };
        if !self.expr_owns_container(target) {
            return None;
        }
        let path = Self::extract_place_path(base)?;
        let scope_depth = self.lookup_var(&path.root)?.declared_scope_depth;
        Some(MatchSource { path, scope_depth })
    }

    /// จำว่า container ใน `expr` ถูกถือไว้แล้ว ส่วนหลังของนิพจน์เดียวกันจึงห้ามย้ายหรือแทนที่ (`BUG-071`)
    ///
    /// ผู้เรียกต้องตัด `held_places` กลับเท่าเดิมเมื่อจบนิพจน์ แก้ด้วย `push`/`pop` ยังได้เพราะหัวของ container ไม่ย้าย
    fn hold_containers(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Dbg { expr: inner } => self.hold_containers(inner),
            ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Ident(n) if matches!(n.as_str(), "Ok" | "Err")) => {
                for arg in args {
                    self.hold_containers(&arg.expr);
                }
            }
            ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
                for f in fields {
                    self.hold_containers(&f.value);
                }
            }
            ExprKind::EnumVariant { args, .. } => {
                for arg in args {
                    self.hold_containers(arg);
                }
            }
            _ => {
                let Some(path) = Self::extract_place_path(expr) else {
                    return;
                };
                let Some(var) = self.lookup_var(&path.root) else {
                    return;
                };
                // ย้ายไปก่อนแล้ว `E0208` ของการใช้นี้บอกปัญหาครบ
                if var.state != MoveState::Live {
                    return;
                }
                let scope_depth = var.declared_scope_depth;
                if self
                    .infer_expr_type(expr)
                    .is_some_and(|t| self.type_is_owned_or_task(&t))
                {
                    let held = MatchSource { path, scope_depth };
                    self.held_places.push((held, expr.span.clone()));
                }
            }
        }
    }

    /// ห้ามแก้หรือย้าย container ที่แขนของ `match` (`D-028` ข้อ 6) หรือส่วนหน้าของนิพจน์เดียวกัน (`BUG-071`) ยังใช้อยู่
    fn check_place_unchanged(&mut self, place: &Expr, span: &Span, moves: bool) {
        let Some(path) = Self::extract_place_path(place) else {
            return;
        };
        let Some(depth) = self.lookup_var(&path.root).map(|v| v.declared_scope_depth) else {
            return;
        };
        let is_same = |s: &MatchSource| s.scope_depth == depth && s.path.overlaps(&path);
        let name = path.display();
        if moves
            && let Some(owner) = self.assigned_owners.iter().find(|s| {
                // ย้ายเฉพาะฟิลด์ เช่น `s.v = f(move s.v)` ยังเหลือ `s` ให้เขียน
                is_same(s) && path.fields.len() <= s.path.fields.len()
            })
        {
            let owner = owner.path.display();
            self.emit_with_edit(
                "E0208",
                "use_after_move",
                span.clone(),
                format!("cannot move `{name}` here: this assignment stores into a field of `{owner}` afterwards"),
                format!("ห้ามย้าย `{name}` ตรงนี้ เพราะคำสั่งนี้จะเขียนลงฟิลด์ของ `{owner}` หลังคำนวณค่าเสร็จ"),
                SuggestedEdit {
                    span: span.clone(),
                    replacement: name.clone(),
                    description: format!("เก็บผลลัพธ์ในตัวแปรใหม่ แล้วสร้าง `{owner}` ใหม่ทั้งตัว"),
                },
            );
            return;
        }
        // แก้ตัวเลขหรือข้อความข้าง container ไม่ทำให้ container ถูกคืน
        let held = self.held_places.iter().filter(|(s, _)| is_same(s));
        let conflicts: Vec<_> = held.map(|(_, at)| (at.clone(), span.clone())).collect();
        if !conflicts.is_empty()
            && self
                .infer_expr_type(place)
                .is_none_or(|t| t.reaches_container(&self.structs, &self.enums))
        {
            self.emit_with_edit(
                "E0204",
                "exclusivity_violation",
                span.clone(),
                format!(
                    "cannot move or replace `{name}` here: an earlier part of this expression still uses its container"
                ),
                format!("ห้ามย้ายหรือแทนที่ `{name}` ตรงนี้ เพราะส่วนหน้าของนิพจน์เดียวกันยังใช้ container ของมันอยู่"),
                SuggestedEdit {
                    span: span.clone(),
                    replacement: format!("tmp_{}", path.root),
                    description: format!("คำนวณส่วนที่ย้ายหรือแก้ `{name}` เก็บในตัวแปรก่อนนิพจน์นี้"),
                },
            );
            self.held_conflicts.extend(conflicts);
            return;
        }
        if !self.match_sources.iter().any(is_same) {
            return;
        }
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
        /// ไล่หาตัวแปรรากจากสาย `a.b.c`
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

    /// ตรวจว่าฟิลด์ที่ถือ container แทนสถานะ "ย้ายออกแล้ว" ด้วยค่า null ได้ทุกตัว
    fn is_nullable_owned(&self, ty: &Type) -> bool {
        match ty {
            Type::Vec(_) | Type::Map { .. } | Type::SlotMap(_) | Type::Channel(_) => true,
            // `@scope` เป็นผู้คืนงานเอง การย้าย `Task` จึงไม่ต้องล้างฟิลด์เดิม
            Type::Task(_) => true,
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

    /// รายงาน `E0204` สำหรับการ `move` เฉพาะบางฟิลด์ สมาชิก หรือผ่าน pointer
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

    /// ออกจากทุก scope ของลูปด้วย `break`/`continue`: `defer` ข้างในรันตอนนี้ จึงตรวจสิ่งที่อ่านและนำผลการ `move` มาใช้
    fn leave_loop_scopes(&mut self) {
        if let Some(depth) = self.loop_frames.last().map(|f| f.scope_depth) {
            self.check_defer_reads_down_to(depth);
            self.apply_defer_moves_down_to(depth);
        }
    }

    /// ตรวจเงื่อนไข contract โดยเห็นเฉพาะพารามิเตอร์ (คู่กับ `lower_contract`)
    fn check_contract(&mut self, cond: &Expr) {
        let inner_scopes = self.scopes.split_off(1.min(self.scopes.len()));
        let ensures = std::mem::take(&mut self.ensures);
        // `--release` ไม่ตรวจเงื่อนไขนี้
        let known = self.other_paths.len();
        self.other_paths.push(inner_scopes);
        self.unsurely(|s| s.check_expr(cond));
        self.ensures = ensures;
        for mut inner in self.other_paths.drain(known..) {
            self.scopes.append(&mut inner);
        }
    }

    /// ตรวจทุกแขนงของ `if`/`else if`/`else` แล้ว join สถานะ `MoveState`/taint/`sources`
    fn check_if(&mut self, if_stmt: &IfStmt) -> bool {
        self.check_expr(&if_stmt.cond);
        self.check_if_arms(if_stmt)
    }

    fn check_if_arms(&mut self, if_stmt: &IfStmt) -> bool {
        let known = self.other_paths.len();
        self.other_paths.push(self.scopes.clone());

        let then_term = self.check_block(&if_stmt.then_block, true);
        let then_after = self.scopes.clone();

        if let Some(before) = self.other_paths.pop() {
            self.scopes = before;
        }
        if !then_term {
            self.other_paths.push(then_after.clone());
        }
        let else_term = match &if_stmt.else_branch {
            Some(ElseBranch::If(nested)) => {
                self.unsurely(|s| s.check_expr(&nested.cond));
                self.check_if_arms(nested)
            }
            Some(ElseBranch::Block(block)) => self.check_block(block, true),
            None => false,
        };
        let else_after = self.scopes.clone();
        self.other_paths.truncate(known);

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

    /// ตรวจคำสั่ง `match` พร้อมคุ้มครองค่าต้นทางและสืบทอด region/taint เข้าตัวแปรในแต่ละแขน (`D-028`)
    fn check_match(&mut self, m: &MatchStmt) -> bool {
        let value = &m.scrutinee;
        self.check_expr(value);
        let ty = self.infer_expr_type(value);
        let tainted = self.expr_zero_on_free_tainted(value);
        let sources = self.expr_sources(value);
        // ข้อความใน `Err` ใช้กฎเดียวกับ `?` (`D-036`)
        let error_sources =
            matches!(ty, Some(Type::Result { .. })).then(|| self.error_sources(value));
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
        let known = self.other_paths.len();
        self.other_paths.push(before.clone());
        for arm in &m.arms {
            self.scopes.clone_from(&before);
            self.push_scope();
            for (i, (name, _)) in arm.bindings.iter().enumerate() {
                let field_ty = self.variant_field_type(ty.as_ref(), &arm.variant, i);
                let holds_ref = field_ty
                    .as_ref()
                    .is_none_or(|t| t.can_hold_region_ref(&self.structs));
                self.bind_var(name.clone(), field_ty, None, tainted);
                if holds_ref {
                    let payload = match &error_sources {
                        Some(errors) if arm.variant == "Err" => errors.clone(),
                        _ => sources.clone().field(
                            &format!("{}.{i}", arm.variant),
                            ty.as_ref(),
                            self.lookup_var(name).and_then(|v| v.ty.as_ref()),
                        ),
                    };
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
                self.other_paths.push(self.scopes.clone());
            }
        }
        if let Some(block) = &m.else_block {
            self.scopes.clone_from(&before);
            if !self.check_block(block, true) {
                self.other_paths.push(self.scopes.clone());
            }
        }
        self.match_sources.truncate(sources_before);
        // ตัวแรกคือสถานะก่อน `match`
        let open_ends = self.other_paths.split_off(known + 1);
        self.other_paths.truncate(known);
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

    /// ตรวจลูป `for` ทั้ง 3 รูปแบบโดยส่งต่อไปยัง `check_for_parts`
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

    /// ตรวจลูปแบบ fixpoint จนกว่าข้อมูลอายุและ taint จากท้ายรอบจะไม่เปลี่ยนต้นรอบอีก (`BUG-028`)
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
        let scope_frames_before = self.scope_frames.clone();
        let race_frames_before = self.races.save_frames();
        let mut entry = pre_entry.clone();
        let known = self.other_paths.len();
        if cond_can_skip_body {
            self.other_paths.push(pre_entry.clone());
        }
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
            self.scope_frames.clone_from(&scope_frames_before);
            self.races.restore_frames(&race_frames_before);
            self.scopes.clone_from(&entry);
        };

        self.other_paths.truncate(known);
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
        let induction = self.find_induction(cond, post, body);

        self.loop_depth += 1;
        self.loop_spans.push(loop_span.clone());
        self.loop_frames.push(LoopFrame {
            scope_depth: self.scopes.len(),
            before: self.scopes.clone(),
            continue_snapshots: Vec::new(),
            break_snapshots: Vec::new(),
            span: (loop_span.byte_start, loop_span.byte_end),
            first_binding: self.ranges.next_binding,
            induction,
        });
        if let Some(c) = cond {
            self.learn_from_condition(c);
        }

        let first_touch = self.next_touch();
        let body_term = self.check_block(body, true);
        let body_after = self.scopes.clone();

        let Some(mut frame) = self.loop_frames.pop() else {
            self.loop_depth -= 1;
            let _ = self.loop_spans.pop();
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
            let known = self.other_paths.len();
            self.other_paths.extend_from_slice(&frame.break_snapshots);
            if let Some(post_stmt) = post {
                self.unsurely(|s| {
                    let _ = s.check_stmt(post_stmt);
                });
            }
            if let Some(c) = cond {
                self.check_expr(c);
            }
            self.other_paths.truncate(known);
            self.check_loop_back_edge(&frame.before, loop_span);
            self.check_next_iteration(first_touch, &frame);
            back_edge_snap = Some(self.scopes.clone());
        }
        self.loop_depth -= 1;
        let _ = self.loop_spans.pop();
        (frame.break_snapshots, back_edge_snap)
    }

    /// รวมข้อมูลอายุและ taint จากท้ายรอบเข้ากับต้นรอบ คืน `true` เมื่อต้นรอบเปลี่ยน (ไม่แตะสถานะ `move`)
    fn absorb_flow_facts(entry: &mut ScopeSnapshot, back_edge: &ScopeSnapshot) -> bool {
        let mut changed = false;
        for (scope, later) in entry.iter_mut().zip(back_edge) {
            scope.merge_changed(later, |var, new| {
                changed |= var.sources.absorb(&new.sources);
                changed |= var.absorb_task_meta(new);
                if new.zero_on_free_tainted && !var.zero_on_free_tainted {
                    changed = true;
                    var.zero_on_free_tainted = true;
                }
            });
        }
        changed
    }

    /// ยิง `E0208` หากตัวแปรนอกลูปถูก `move` ในลูปโดยไม่ได้กำหนดค่าใหม่ให้ครบทุกรอบ
    fn check_loop_back_edge(&mut self, before: &ScopeSnapshot, loop_span: &Span) {
        let mut moved: BTreeMap<String, Span> = BTreeMap::new();
        for (name, var) in self.scopes.iter().flat_map(Scope::iter) {
            if var.state != MoveState::Live
                && let Some(span) = self.lookup_var(name).and_then(|v| v.state.move_span())
            {
                moved.insert(name.to_string(), span.clone());
            }
        }
        for scope in before {
            for (name, m_span) in &moved {
                // `loop_depth` นับลูปนี้แล้ว จึงน้อยกว่าเมื่อประกาศไว้นอกลูป
                let was_live = scope.get(name).is_some_and(|var| {
                    var.declared_loop_depth < self.loop_depth && var.state == MoveState::Live
                });
                if !was_live {
                    continue;
                }
                self.emit_with_edit(
                    "E0208",
                    "use_after_move",
                    m_span.clone(),
                    format!("variable `{name}` moved inside `for` loop without being re-initialized on every iteration"),
                    format!("ตัวแปร `{name}` ถูก `move` ภายในลูป `for` โดยไม่ได้กำหนดค่าใหม่ให้ครบทุกรอบ"),
                    SuggestedEdit {
                        span: m_span.clone(),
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

    /// รวมสถานะ ownership ข้ามหลายเส้นทางแบบ conservative (`MoveState::join`, OR taint, union `sources`)
    fn join_snapshots(snaps: &[ScopeSnapshot]) -> ScopeSnapshot {
        let Some(first) = snaps.first() else {
            return Vec::new();
        };
        let mut out = first.clone();
        for snap in snaps.iter().skip(1) {
            for (out_scope, in_scope) in out.iter_mut().zip(snap.iter()) {
                out_scope.merge_changed(in_scope, |out_var, in_var| {
                    out_var.state = MoveState::join(&out_var.state, &in_var.state);
                    out_var.zero_on_free_tainted |= in_var.zero_on_free_tainted;
                    out_var.sources.absorb(&in_var.sources);
                    out_var.absorb_task_meta(in_var);
                });
            }
        }
        out
    }

    /// ตรวจว่าทุกตัวแปรที่ `defer` อ่านยัง `Live` อยู่เมื่อออกจาก scope ตั้งแต่ระดับ `start_idx`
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

    /// ตรวจว่าตัวแปร `name` ยังอยู่ในสถานะ `Live` และยิง `E0208` หากถูก `move` ไปแล้ว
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
            if self.conflict_reported(use_span, &move_span) {
                return;
            }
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

    /// ตรวจความมีชีวิตของตำแหน่งที่ถูกอ่านค่า (`x`, `x.f`, `*p`)
    fn check_place_read(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Ident(name) => self.check_var_live(name, &expr.span),
            ExprKind::Field { base, .. } => self.check_place_read(base),
            ExprKind::Unary { operand, .. } => self.check_expr(operand),
            _ => self.check_expr(expr),
        }
    }

    /// ตรวจ `base` ของ `base[..]` โดยถือว่าอ่านเฉพาะช่วงที่ `expr` เข้าถึง (`D-047`)
    fn check_ranged_base(&mut self, expr: &Expr, base: &Expr) {
        let range = self.place_range(expr);
        let outer = std::mem::replace(&mut self.ranges.view, range);
        self.check_expr(base);
        self.ranges.view = outer;
    }

    /// เดินตรวจ ownership, taint และ escape ภายใน expression
    fn check_expr(&mut self, expr: &Expr) {
        self.touch_read(expr);
        match &expr.kind {
            ExprKind::IntLit(_)
            | ExprKind::UnitLit { .. }
            | ExprKind::FloatLit(_)
            | ExprKind::StrLit(_)
            | ExprKind::ByteLit(_)
            | ExprKind::BoolLit(_) => {}
            ExprKind::Ident(name) => {
                self.check_var_live(name, &expr.span);
                if !self.in_spawn_args && !self.suppress_scope_read {
                    self.check_scope_parent_access(
                        &AccessPath {
                            root: name.clone(),
                            fields: Vec::new(),
                        },
                        false,
                        &expr.span,
                    );
                }
            }
            ExprKind::Unary { operand, .. } => self.check_expr(operand),
            ExprKind::Binary { op, lhs, rhs } => {
                self.check_expr(lhs);
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    self.unsurely(|s| s.check_expr(rhs));
                } else {
                    self.check_expr(rhs);
                }
            }
            ExprKind::Call { callee, args } => self.check_call(callee, args),
            ExprKind::Spawn { expr: inner } => self.check_spawn_ownership(inner, &expr.span),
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
                let prev = self.suppress_scope_read;
                let full_path = if !self.in_spawn_args && !prev {
                    Self::extract_place_path(expr)
                } else {
                    None
                };
                if full_path.is_some() {
                    self.suppress_scope_read = true;
                }
                self.check_expr(base);
                self.suppress_scope_read = prev;
                if let Some(ref path) = full_path {
                    self.check_scope_parent_access(path, false, &expr.span);
                }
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
                self.check_ranged_base(expr, base);
                self.check_expr(index);
                self.learn_from_range(expr);
            }
            ExprKind::Slice { base, start, end } => {
                self.check_ranged_base(expr, base);
                for bound in [start, end].into_iter().flatten() {
                    self.check_expr(bound);
                }
                self.learn_from_range(expr);
            }
            ExprKind::StructLit { fields, .. } => {
                let held = self.held_places.len();
                for f in fields {
                    self.check_expr(&f.value);
                    self.hold_containers(&f.value);
                    if self.refers_to_inout_param(&self.expr_sources(&f.value)) {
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
                self.held_places.truncate(held);
            }
            ExprKind::GenericStructLit { fields, .. } => {
                let held = self.held_places.len();
                for f in fields {
                    self.check_expr(&f.value);
                    self.hold_containers(&f.value);
                }
                self.held_places.truncate(held);
            }
            ExprKind::EnumVariant { args, .. } => {
                let held = self.held_places.len();
                for a in args {
                    self.check_expr(a);
                    self.hold_containers(a);
                }
                self.held_places.truncate(held);
            }
            ExprKind::PointerCast { expr: inner, .. } => self.check_expr(inner),
            ExprKind::UnsafeBlock(block) => {
                let block_key = (expr.span.byte_start, expr.span.byte_end);
                let _ = self
                    .block_values
                    .insert(block_key, (Sources::default(), false));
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
                        let value = (
                            self.expr_sources(tail),
                            self.expr_zero_on_free_tainted(tail),
                        );
                        let _ = self.block_values.insert(block_key, value);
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

    /// ตรวจจุดเรียกฟังก์ชัน/เมธอด: โหมดพารามิเตอร์, region/ref escape, taint, `inout` store และ Exclusivity O(n)
    fn check_call(&mut self, callee: &Expr, args: &[CallArg]) {
        let is_spawned = std::mem::take(&mut self.is_spawned_call);
        if let ExprKind::Field { base, name } = &callee.kind {
            if self.std_module_alias(base).is_some() {
                let held = self.held_places.len();
                for arg in args {
                    self.check_expr(&arg.expr);
                    self.hold_containers(&arg.expr);
                }
                self.held_places.truncate(held);
                for arg in args {
                    self.consume_temporary(&arg.expr);
                }
                self.touch_opaque_args(args, None);
                // std ไม่เก็บอาร์กิวเมนต์อื่นไว้ในพารามิเตอร์ `inout`
                // จึงไม่ต้องตรวจว่ามีอะไรหลุดออกทางนี้แบบฟังก์ชันของผู้ใช้
                if args.iter().any(|a| a.mode == ParamMode::Inout)
                    && let ExprKind::Ident(module) = &base.kind
                {
                    self.check_call_exclusivity(&format!("{module}.{name}"), args, is_spawned);
                }
                // แต่ `read_dir` ใส่ชื่อที่จองใน `@arena` ชั้นในสุด เหมือน `names.push(arena_str(..))` (`D-059`)
                if self.std_module_alias(base) == Some("fs")
                    && name == "read_dir"
                    && let Some(names) = args.get(1).map(|a| &a.expr)
                    && let Some(root) = Self::extract_place_path(names).map(|p| p.root)
                {
                    self.note_rebind(names);
                    let text = self.allocation(callee, Some(Type::Str));
                    let tainted = self.region_stack.last().is_some_and(|r| r.zero_on_free);
                    self.store_in_container(names, &root, &text, tainted, &callee.span);
                }
                // `argv` และ `dir` ปรากฏใน `ps` / `/proc/<pid>/cmdline` จึงห้ามส่งข้อมูลลับ (`INH-002`, `D-060`)
                if self.std_module_alias(base) == Some("process") {
                    let sensitive = match name.as_str() {
                        "run_in" | "capture_in" => 2,
                        _ => 1,
                    };
                    for arg in args.iter().take(sensitive) {
                        if self.expr_zero_on_free_tainted(&arg.expr) {
                            self.diagnostics.push(Diagnostic {
                                code: "E0221",
                                kind: "process_on_zero_on_free",
                                severity: Severity::Error,
                                span: Some(arg.expr.span.clone()),
                                message_en: format!("`process.{name}` forbids arguments or working directory derived from `@arena(..., zero_on_free)` (INH-002)"),
                                message_th: format!("ห้ามส่งอาร์กิวเมนต์หรือโฟลเดอร์ทำงานจาก `@arena(..., zero_on_free)` เข้า `process.{name}` เพื่อป้องกันข้อมูลลับรั่วไหล (INH-002)"),
                                suggested_edits: Vec::new(),
                            });
                        }
                    }
                }
                // `fmt.fixed/int/uint/hex` ต่อข้อมูลลง `out`: ถ้าตัวเลขหรือความกว้างติด taint ให้ `out` ติดด้วย (`D-062`)
                if self.std_module_alias(base) == Some("fmt")
                    && matches!(name.as_str(), "fixed" | "int" | "uint" | "hex")
                    && args
                        .iter()
                        .skip(1)
                        .any(|a| self.expr_zero_on_free_tainted(&a.expr))
                    && let Some(out) = args.first().map(|a| &a.expr)
                    && let Some(root) = Self::extract_place_path(out).map(|p| p.root)
                {
                    self.taint_stored_memory(&root);
                }
                return;
            }
            let written = matches!(
                name.as_str(),
                "Insert" | "Remove" | "push" | "pop" | "insert" | "append_str"
            )
            .then(|| Self::extract_place_path(base))
            .flatten();
            // นับเป็นการเขียนอย่างเดียว จะได้ไม่รายงานซ้ำว่าอ่านด้วย
            let prev = self.suppress_scope_read;
            self.suppress_scope_read |= written.is_some();
            self.check_expr(base);
            self.suppress_scope_read = prev;
            if let Some(path) = written {
                self.check_parent_write(&path, &base.span);
                self.touch_place(base, &base.span);
                if args.iter().any(|a| self.expr_shares_memory(&a.expr)) {
                    self.note_rebind(base);
                }
            }
            self.consume_temporary(base);
            let is_chan_send =
                name == "send" && matches!(self.infer_expr_type(base), Some(Type::Channel(_)));
            let mut any_arg_zero_tainted = false;
            let held = self.held_places.len();
            self.hold_containers(base);
            if is_chan_send {
                for arg in args {
                    if arg.mode != ParamMode::Move {
                        let mode_word = Self::mode_name(arg.mode);
                        let snippet = Self::expr_snippet(&arg.expr);
                        self.emit_with_edit(
                            "E0204",
                            "param_mode_mismatch",
                            arg.span.clone(),
                            format!("`Channel.send` requires `move` argument, found `{mode_word}`"),
                            format!(
                                "`Channel.send` ต้องระบุโหมด `move` แต่อาร์กิวเมนต์เป็น `{mode_word}`"
                            ),
                            SuggestedEdit {
                                span: arg.span.clone(),
                                replacement: format!("move {snippet}"),
                                description: "เปลี่ยนโหมดอาร์กิวเมนต์ของ `Channel.send` เป็น `move`"
                                    .to_string(),
                            },
                        );
                    }
                    self.check_place_unchanged(&arg.expr, &arg.span, arg.mode == ParamMode::Move);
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
                                        "ส่งค่าสำเนาแทนการ `move` พารามิเตอร์ `inout` (`{var_name}`)"
                                    ),
                                },
                            );
                        } else if self.lookup_var(var_name).is_some_and(|v| {
                            v.is_let_param
                                && v.ty.as_ref().is_none_or(|t| !t.is_copy(&self.structs))
                        }) {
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
                                        "เปลี่ยนหัวฟังก์ชันของพารามิเตอร์ `{var_name}` เป็น `move {var_name} ...`"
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
                                description:
                                    "ย้ายค่าทั้งตัวแปรหรือคัดลอกค่าแทน partial/indirect `move`"
                                        .to_string(),
                            },
                        );
                    }
                    self.check_expr(&arg.expr);
                    any_arg_zero_tainted |= self.expr_zero_on_free_tainted(&arg.expr);
                    if !self.in_spawn_args
                        && let Some(path) = Self::extract_place_path(&arg.expr)
                    {
                        self.check_scope_parent_access(&path, true, &arg.span);
                    }
                    self.touch_send(base, arg);
                }
                self.held_places.truncate(held);
                let mut emitted_task_escape = false;
                let chan_has_task = match self.infer_expr_type(base) {
                    Some(Type::Channel(elem)) => elem.contains_task(&self.structs, &self.enums),
                    _ => false,
                };
                if let Some(arg) = args.first()
                    && (chan_has_task
                        || self
                            .infer_expr_type(&arg.expr)
                            .is_some_and(|t| t.contains_task(&self.structs, &self.enums)))
                {
                    emitted_task_escape = true;
                    self.emit_with_edit(
                        "E0209",
                        "task_escape_channel",
                        callee.span.clone(),
                        "cannot send `Task[T]` through a `Channel`",
                        "ห้ามส่ง `Task[T]` ผ่าน `Channel`",
                        SuggestedEdit {
                            span: arg.span.clone(),
                            replacement: format!("{}.join()", Self::expr_snippet(&arg.expr)),
                            description: "เรียก `.join()` ก่อนส่งผลลัพธ์ผ่าน `Channel`".to_string(),
                        },
                    );
                }
                if let Some(root) = Self::extract_place_path(base).map(|p| p.root) {
                    let target_reach = self
                        .raw_sources(base)
                        .reach()
                        .map_or_else(|| self.write_reach(base), |r| r.min(self.write_reach(base)));
                    let values = self.args_sources(args);
                    if !emitted_task_escape {
                        let escaped = self.check_ref_store(
                            &root,
                            values.escaping(target_reach),
                            &callee.span,
                        );
                        self.diagnostics.extend(escaped);
                        if let Some(region) = self.escaping_region(&values, target_reach) {
                            self.emit_with_edit(
                                "E0209",
                                "arena_escape",
                                callee.span.clone(),
                                format!(
                                    "value allocated in `@arena`{region} cannot be sent through outer `Channel` `{root}`"
                                ),
                                format!(
                                    "ห้ามส่งค่าที่จองใน `@arena`{region} ผ่าน `Channel` `{root}` ที่อยู่ขอบเขตชั้นนอก"
                                ),
                                SuggestedEdit {
                                    span: callee.span.clone(),
                                    replacement: format!("/* move @arena outside `{root}` */"),
                                    description:
                                        "ย้าย `@arena` ออกไปยังขอบเขตชั้นนอก หรือคัดลอกเป็นค่า Copy scalar ก่อนส่ง"
                                            .to_string(),
                                },
                            );
                        }
                    }
                    if any_arg_zero_tainted {
                        self.taint_stored_memory(&root);
                    }
                    let memory = match self.target_memory(base) {
                        Some(b) => Some(self.raw_sources(b).memory(false)),
                        None if matches!(base.kind, ExprKind::Ident(_)) => {
                            Some(self.raw_sources(base).memory(false))
                        }
                        None => None,
                    };
                    self.store_sources(
                        Some(&root),
                        memory.as_ref(),
                        &values.nested(1),
                        any_arg_zero_tainted,
                    );
                }
                for arg in args {
                    if let ExprKind::Ident(var_name) = &arg.expr.kind
                        && let Some(var) = self.lookup_var_mut(var_name)
                        && !var.is_inout_param
                        && !var.is_let_param
                    {
                        var.state = MoveState::Moved(arg.span.clone());
                    } else if !is_place_expr(&arg.expr)
                        || self.movable_field_root(&arg.expr).is_some()
                    {
                        self.consume_owned(&arg.expr);
                    }
                }
                return;
            }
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
                self.hold_containers(&arg.expr);
                any_arg_zero_tainted |= self.expr_zero_on_free_tainted(&arg.expr);
            }
            self.held_places.truncate(held);
            if name == "join" && matches!(self.infer_expr_type(base), Some(Type::Task(_))) {
                self.consume_owned(base);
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
            // คัดลอกแต่ไบต์ ไม่เก็บ `str` จึงไม่มีอะไรหลุดจาก `@arena` แต่ข้อมูลลับยังเป็นความลับ (`D-057`)
            if name == "append_str"
                && any_arg_zero_tainted
                && let Some(path) = Self::extract_place_path(base)
            {
                self.taint_stored_memory(&path.root);
            }
            // Local O(n) Type-Directed (`D-016`): SlotMap.Insert / Vec.push / Map.insert ห้ามเก็บค่าจาก @arena ชั้นในลง container ชั้นนอก
            if matches!(name.as_str(), "Insert" | "push" | "insert")
                && let Some(root) = Self::extract_place_path(base).map(|p| p.root)
            {
                let values = self.args_sources(args);
                self.store_in_container(base, &root, &values, any_arg_zero_tainted, &callee.span);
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
            "Ok" | "Err"
                | "arena_alloc"
                | "arena_str"
                | "slotmap_new"
                | "vec_new"
                | "map_new"
                | "chan_new"
        ) || Type::from_primitive_name(name).is_some()
            || crate::FloatOp::from_internal_name(name).is_some()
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
            if sig_opt.as_ref().is_some_and(|s| s.is_extern) {
                self.touch_opaque_args(args, sig_opt.as_ref().map(|s| s.params.as_slice()));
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
                self.check_place_unchanged(&arg.expr, &arg.span, arg.mode == ParamMode::Move);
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
        let mut any_arg_zero_tainted = false;
        let held = self.held_places.len();
        for arg in args {
            self.check_expr(&arg.expr);
            self.hold_containers(&arg.expr);
            any_arg_zero_tainted |= self.expr_zero_on_free_tainted(&arg.expr);
        }
        self.held_places.truncate(held);

        self.touch_call(name, &sig, args, is_spawned);

        // 2.5) Local O(n) Type-Directed (`D-016`): ป้องกัน region escape / ref escape และส่งต่อ taint ผ่านพารามิเตอร์ `inout` หรือ `Channel[T]`
        for (idx, arg) in args.iter().enumerate() {
            let param_ty = sig.params.get(idx);
            let is_inout = arg.mode == ParamMode::Inout;
            let has_chan = param_ty.is_some_and(|t| self.type_contains_channel(t));
            if !is_inout && !has_chan {
                continue;
            }
            let Some(root) = Self::extract_place_path(&arg.expr).map(|p| p.root) else {
                continue;
            };
            // เก็บได้เฉพาะสิ่งที่ชนิดของปลายทางรับได้ เช่น `Vec[u8]` เก็บ `str` ไม่ได้ (`KL-008`)
            let mut types = BTreeSet::new();
            let known = param_ty.is_some_and(|t| self.collect_ref_types(t, &mut types));
            let into = (known && !sig.is_extern).then_some(&types);
            let storable = args
                .iter()
                .map(|a| &a.expr)
                .filter(|e| self.shared_types(e, into).1);
            let values = self.union_sources(storable);
            if is_inout && param_ty.is_some_and(|t| t.can_hold_region_ref(&self.structs)) {
                // ฟังก์ชันอาจเขียนทับตัวแปรเองหรือเขียนผ่านมันไปยังหน่วยความจำที่มันชี้
                let target_reach = if self.shares_ref_memory(param_ty) {
                    let memory = self.expr_sources(&arg.expr).memory(true);
                    self.write_reach(&arg.expr)
                        .min(memory.reach().unwrap_or(REACH_NONE))
                } else {
                    self.write_reach(&arg.expr)
                };
                let escaped = self.check_ref_store(&root, values.escaping(target_reach), &arg.span);
                self.diagnostics.extend(escaped);
                if matches!(arg.expr.kind, ExprKind::Field { .. })
                    && self.refers_to_inout_param(&values)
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
                }
                if let Some(region) = self.escaping_region(&values, target_reach) {
                    self.emit_with_edit(
                            "E0209",
                            "arena_escape",
                            arg.span.clone(),
                            format!(
                                "value allocated in `@arena`{region} may escape through outer `inout` argument `{root}` in call to `{name}`"
                            ),
                            format!(
                                "ค่าที่จองใน `@arena`{region} อาจหลุดออกนอกขอบเขตผ่านอาร์กิวเมนต์ `inout` `{root}` ในการเรียก `{name}`"
                            ),
                            SuggestedEdit {
                                span: arg.span.clone(),
                                replacement: format!("/* move @arena outside `{root}` */"),
                                description:
                                    "ย้าย `@arena` ออกไปยังขอบเขตชั้นนอก หรือหลีกเลี่ยงการส่งค่าจาก arena คู่กับ `inout` ชั้นนอก"
                                        .to_string(),
                            },
                        );
                }
            } else if has_chan && param_ty.is_some_and(|t| self.type_contains_channel_of_ref(t)) {
                let target_reach = self.raw_sources(&arg.expr).reach().map_or_else(
                    || self.write_reach(&arg.expr),
                    |r| r.min(self.write_reach(&arg.expr)),
                );
                let escaped = self.check_ref_store(&root, values.escaping(target_reach), &arg.span);
                self.diagnostics.extend(escaped);
                if let Some(region) = self.escaping_region(&values, target_reach) {
                    self.emit_with_edit(
                        "E0209",
                        "arena_escape",
                        arg.span.clone(),
                        format!(
                            "value allocated in `@arena`{region} may escape through outer `Channel` argument `{root}` in call to `{name}`"
                        ),
                        format!(
                            "ค่าที่จองใน `@arena`{region} อาจหลุดออกนอกขอบเขตผ่าน `Channel` `{root}` ในการเรียก `{name}`"
                        ),
                        SuggestedEdit {
                            span: arg.span.clone(),
                            replacement: format!("/* move @arena outside `{root}` */"),
                            description:
                                "ย้าย `@arena` ออกไปยังขอบเขตชั้นนอก หรือหลีกเลี่ยงการส่งค่าจาก arena คู่กับ `Channel` ชั้นนอก"
                                    .to_string(),
                        },
                    );
                }
            }
            if any_arg_zero_tainted {
                self.taint_stored_memory(&root);
            }
            if (is_inout && param_ty.is_some_and(|t| t.can_hold_region_ref(&self.structs)))
                || (has_chan && param_ty.is_some_and(|t| self.type_contains_channel_of_ref(t)))
            {
                // ฟังก์ชันอาจเก็บอาร์กิวเมนต์ใดก็ได้ลงในตัวแปรหรือในหน่วยความจำที่มันชี้
                let plain = self.is_single_memory(param_ty);
                let memory = self.expr_sources(&arg.expr).memory(!plain);
                if is_inout {
                    self.check_param_store(&memory, &values, &arg.span);
                }
                // หยิบสิ่งที่อยู่ลึกในอาร์กิวเมนต์อื่นขึ้นมาเก็บก็ได้
                let inside = param_ty.and_then(|t| self.stored_types(t));
                let picked = self.picked_sources(args, inside.as_ref());
                let mut whole = BTreeSet::new();
                let known = param_ty.is_some_and(|t| self.collect_ref_types(t, &mut whole));
                let mut stored = self.picked_sources(args, known.then_some(&whole));
                stored.absorb(&picked.clone().nested(1));
                if !plain {
                    stored.absorb(&picked.clone().nested(2));
                }
                let mut picked = picked;
                if is_inout && !self.may_rebind(name, idx) {
                    picked = picked.absent();
                    stored = stored.absent();
                }
                self.store_sources(Some(&root), Some(&memory), &picked, any_arg_zero_tainted);
                let place = self
                    .target_memory(&arg.expr)
                    .map(|base| self.raw_sources(base).memory(false));
                self.store_sources(Some(&root), place.as_ref(), &stored, false);
            }
        }

        // 3)
        self.check_call_exclusivity(name, args, is_spawned);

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

    /// ตรวจ O(n) Intra-Function Law of Exclusivity ข้ามทุกอาร์กิวเมนต์ในจุดเรียกเดียว และกับ task ที่ยังทำงานอยู่
    fn check_call_exclusivity(&mut self, name: &str, args: &[CallArg], is_spawned: bool) {
        let mut accesses = Vec::new();
        for (idx, arg) in args.iter().enumerate() {
            match arg.mode {
                ParamMode::Inout => {
                    if let Some(path) = Self::extract_place_path(&arg.expr) {
                        accesses.push(ArgAccess {
                            arg_idx: idx,
                            expr: &arg.expr,
                            mode: arg.mode,
                            path,
                            span: arg.span.clone(),
                            is_len: false,
                            is_popped: false,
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
                            expr: &arg.expr,
                            mode: arg.mode,
                            path,
                            span: arg.span.clone(),
                            is_len: false,
                            is_popped: false,
                        });
                    }
                }
                ParamMode::Let => {
                    self.collect_access_paths(&arg.expr, idx, ParamMode::Let, &mut accesses);
                }
            }
        }

        // อาร์กิวเมนต์ของ `spawn` เองตรวจใน `check_spawn_ownership`
        if !is_spawned {
            for acc in &accesses {
                if acc.mode != ParamMode::Let {
                    self.check_parent_write(&acc.path, &acc.span);
                } else if !self.in_spawn_args && !acc.is_popped {
                    self.check_scope_parent_access(&acc.path, false, &acc.span);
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
                // `f(inout a, a.len)`: ใน `spawn` ยังห้าม เพราะกฎข้าม task ดูทั้ง `@scope` (`D-043`)
                let has_inout = a.mode == ParamMode::Inout || b.mode == ParamMode::Inout;
                if has_inout && (a.is_len || b.is_len) && !self.in_spawn_args {
                    continue;
                }
                if a.path.overlaps(&b.path) {
                    if self.reported_inside(a.expr)
                        || self.reported_inside(b.expr)
                        || self.conflict_reported(&a.expr.span, &b.expr.span)
                    {
                        continue;
                    }
                    // สองช่วงของ slice เดียวกันที่พิสูจน์ได้ว่าไม่ทับกัน (`D-051`)
                    let (why_en, why_th) = match self.compare_in_call(a, b, args) {
                        Ok(()) => continue,
                        Err(why) => why.unwrap_or_default(),
                    };
                    let a_desc = a.path.display();
                    let b_desc = b.path.display();
                    self.emit_with_edit(
                        "E0204",
                        "exclusivity_violation",
                        b.span.clone(),
                        format!(
                            "exclusivity violation in call to `{name}`: `{}` ({a_desc}) overlaps with `{}` ({b_desc}){why_en}",
                            Self::mode_name(a.mode),
                            Self::mode_name(b.mode),
                        ),
                        format!(
                            "ละเมิดกฎ Exclusivity ในการเรียก `{name}`: `{}` ({a_desc}) ซ้อนทับกับ `{}` ({b_desc}){why_th}",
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
    }

    /// `hold_containers` รายงานการชนที่จุดซึ่งละเอียดกว่าใน `expr` ไปแล้วหรือไม่
    fn reported_inside(&self, expr: &Expr) -> bool {
        self.diagnostics.iter().any(|d| {
            d.kind == "exclusivity_violation"
                && d.span.as_ref().is_some_and(|s| is_within(s, &expr.span))
        })
    }

    /// รายงานไปแล้วว่า `changed` ย้ายหรือแทนที่ container ที่ `held` ถืออยู่
    fn conflict_reported(&self, held: &Span, changed: &Span) -> bool {
        self.held_conflicts
            .iter()
            .any(|(h, c)| is_within(held, h) && is_within(changed, c))
    }

    /// คืนชื่อโมดูล std เมื่อ `base` เป็น alias ของโมดูล ไม่ใช่ตัวแปรที่ชื่อซ้ำกัน
    fn std_module_alias<'e>(&self, base: &'e Expr) -> Option<&'e str> {
        match &base.kind {
            ExprKind::Ident(alias)
                if self.lookup_var(alias).is_none()
                    && matches!(
                        alias.as_str(),
                        "text"
                            | "io"
                            | "collections"
                            | "os"
                            | "net"
                            | "clock"
                            | "fs"
                            | "process"
                            | "fmt"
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
            ("fs", "exists" | "is_dir" | "create_dir" | "remove_file" | "remove_dir") => {
                Some(str_result(Type::Bool))
            }
            ("fs", "rename") => Some(str_result(Type::Void)),
            ("fs", "read_file" | "read_dir" | "read_to_vec" | "write_file" | "append_file") => {
                Some(str_result(Type::Usize))
            }
            ("process", "run" | "run_in" | "capture" | "capture_in") => Some(str_result(Type::I32)),
            ("fmt", "fixed" | "int" | "uint" | "hex") => Some(Type::Void),
            ("fmt", "fixed_str" | "int_str" | "uint_str" | "hex_str") => Some(Type::Str),
            _ => None,
        }
    }

    /// แปลงตำแหน่งที่เข้าถึง (`x`, `x.f`, `s[i]`, `s[a:b]`, `*p`) เป็น `AccessPath` สำหรับตรวจ Exclusivity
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

    /// `expr` คือ `.len` ของ slice หรือ `str` ไม่ใช่ฟิลด์ชื่อ `len` ของ `struct`; ไม่ทราบชนิดถือว่าไม่ใช่ (`P1`)
    fn is_view_len(&self, expr: &Expr) -> bool {
        matches!(&expr.kind, ExprKind::Field { base, name } if name == "len"
            && matches!(self.infer_expr_type(base), Some(Type::Slice(_) | Type::Str)))
    }

    /// เก็บการเข้าถึงใน `[...]` ของตำแหน่ง `expr` ซึ่ง `extract_place_path` ข้ามไป
    fn collect_index_paths<'e>(
        &self,
        expr: &'e Expr,
        arg_idx: usize,
        mode: ParamMode,
        out: &mut Vec<ArgAccess<'e>>,
    ) {
        match &expr.kind {
            ExprKind::Field { base, .. } | ExprKind::Unary { operand: base, .. } => {
                self.collect_index_paths(base, arg_idx, mode, out);
            }
            ExprKind::Index { base, index } => {
                self.collect_index_paths(base, arg_idx, mode, out);
                self.collect_access_paths(index, arg_idx, mode, out);
            }
            ExprKind::Slice { base, start, end } => {
                self.collect_index_paths(base, arg_idx, mode, out);
                for bound in [start, end].into_iter().flatten() {
                    self.collect_access_paths(bound, arg_idx, mode, out);
                }
            }
            _ => {}
        }
    }

    /// เก็บทุก `AccessPath` ที่ถูกเข้าถึงภายใน expression ของอาร์กิวเมนต์
    fn collect_access_paths<'e>(
        &self,
        expr: &'e Expr,
        arg_idx: usize,
        mode: ParamMode,
        out: &mut Vec<ArgAccess<'e>>,
    ) {
        if let Some(path) = Self::extract_place_path(expr) {
            let is_len = self.is_view_len(expr);
            out.push(ArgAccess {
                arg_idx,
                expr,
                mode,
                path,
                span: expr.span.clone(),
                is_len,
                is_popped: false,
            });
            if is_len {
                self.collect_index_paths(expr, arg_idx, mode, out);
            }
            return;
        }
        match &expr.kind {
            ExprKind::Unary { operand, .. } => {
                self.collect_access_paths(operand, arg_idx, mode, out);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.collect_access_paths(lhs, arg_idx, mode, out);
                self.collect_access_paths(rhs, arg_idx, mode, out);
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Field { base, name } = &callee.kind
                    && name == "pop"
                    && let Some(path) = Self::extract_place_path(base)
                {
                    out.push(ArgAccess {
                        arg_idx,
                        expr,
                        mode,
                        path,
                        span: expr.span.clone(),
                        is_len: false,
                        is_popped: true,
                    });
                }
                for a in args {
                    self.collect_access_paths(&a.expr, arg_idx, mode, out);
                }
            }
            ExprKind::Dbg { expr: inner }
            | ExprKind::Try { expr: inner }
            | ExprKind::Spawn { expr: inner } => {
                self.collect_access_paths(inner, arg_idx, mode, out);
            }
            ExprKind::Slice { base, start, end } => {
                self.collect_access_paths(base, arg_idx, mode, out);
                for bound in [start, end].into_iter().flatten() {
                    self.collect_access_paths(bound, arg_idx, mode, out);
                }
            }
            ExprKind::Index { base, index } => {
                self.collect_access_paths(base, arg_idx, mode, out);
                self.collect_access_paths(index, arg_idx, mode, out);
            }
            ExprKind::Field { base, .. } => {
                self.collect_access_paths(base, arg_idx, mode, out);
            }
            ExprKind::StructLit { fields, .. } => {
                for f in fields {
                    self.collect_access_paths(&f.value, arg_idx, mode, out);
                }
            }
            ExprKind::GenericStructLit { fields, .. } => {
                for f in fields {
                    self.collect_access_paths(&f.value, arg_idx, mode, out);
                }
            }
            ExprKind::EnumVariant { args, .. } => {
                for a in args {
                    self.collect_access_paths(a, arg_idx, mode, out);
                }
            }
            ExprKind::PointerCast { expr: inner, .. } => {
                self.collect_access_paths(inner, arg_idx, mode, out);
            }
            ExprKind::IntLit(_)
            | ExprKind::UnitLit { .. }
            | ExprKind::FloatLit(_)
            | ExprKind::StrLit(_)
            | ExprKind::ByteLit(_)
            | ExprKind::BoolLit(_)
            | ExprKind::Ident(_)
            | ExprKind::UnsafeBlock(_) => {}
        }
    }

    /// เก็บรายชื่อตัวแปรทั้งหมดที่ถูกอ่านในบล็อก (ใช้ตรวจการอ่านภายใน `defer`)
    fn collect_block_reads(block: &Block, out: &mut Vec<(String, Span)>) {
        for stmt in &block.stmts {
            Self::collect_stmt_reads(stmt, out);
        }
    }

    /// เก็บรายชื่อตัวแปรที่ถูกอ่านในเงื่อนไขและทุกแขนงของ `if`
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
            Stmt::Scope { body, .. } => Self::collect_block_reads(body, out),
            Stmt::Defer { body, .. } => match body {
                DeferBody::Block(b) => Self::collect_block_reads(b, out),
                DeferBody::Expr(e) => Self::collect_expr_reads(e, out),
            },
            Stmt::ContractCheck { cond, .. } => Self::collect_expr_reads(cond, out),
            Stmt::Expr { expr, .. } => Self::collect_expr_reads(expr, out),
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    /// เก็บรายชื่อตัวแปรที่ถูกอ่านภายใน expression (รวม receiver ของเมธอด)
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
            ExprKind::Dbg { expr: inner }
            | ExprKind::Try { expr: inner }
            | ExprKind::Spawn { expr: inner } => {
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
            | ExprKind::ByteLit(_)
            | ExprKind::BoolLit(_) => {}
        }
    }

    /// แปลง `TypeExpr` เป็น `Type` แบบอ่านอย่างเดียวโดยไม่แก้ตารางชนิด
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
            TypeKind::Task(elem) => self
                .resolve_type_readonly(elem)
                .map(|t| Type::Task(Box::new(t))),
            TypeKind::CancelToken => Some(Type::CancelToken),
            TypeKind::Channel(elem) => self
                .resolve_type_readonly(elem)
                .map(|t| Type::Channel(Box::new(t))),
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

    /// อนุมานชนิดของ expression แบบอ่านอย่างเดียวเพื่อใช้ใน Stage 2 ownership/provenance
    fn infer_expr_type(&self, expr: &Expr) -> Option<Type> {
        match &expr.kind {
            ExprKind::IntLit(_) | ExprKind::UnitLit { .. } => Some(Type::I64),
            ExprKind::FloatLit(_) => Some(Type::F64),
            ExprKind::StrLit(_) => Some(Type::Str),
            ExprKind::ByteLit(_) => Some(Type::U8),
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
                UnaryOp::Neg | UnaryOp::Not | UnaryOp::BitNot => self.infer_expr_type(operand),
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
                        "push" | "append_str" => Some(Type::Void),
                        "len" => Some(Type::Usize),
                        "get" | "pop" => Some(Type::Result {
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
                    Type::Task(inner) => match name.as_str() {
                        "join" => Some(*inner),
                        _ => None,
                    },
                    Type::CancelToken => match name.as_str() {
                        "is_cancelled" => Some(Type::Bool),
                        "cancel" => Some(Type::Void),
                        _ => None,
                    },
                    Type::Channel(elem) => match name.as_str() {
                        "send" => Some(Type::Result {
                            ok: Box::new(Type::Void),
                            err: Box::new(Type::Str),
                        }),
                        "recv" => Some(Type::Result {
                            ok: elem,
                            err: Box::new(Type::Str),
                        }),
                        "close" => Some(Type::Void),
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
                    } else if let Some(op) = crate::FloatOp::from_internal_name(name) {
                        Some(op.result_type())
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
            ExprKind::Spawn { expr: inner } => {
                self.infer_expr_type(inner).map(|t| Type::Task(Box::new(t)))
            }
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

    /// อายุของตัวแปรเอง; พารามิเตอร์ `inout` เป็นตัวแปรของผู้เรียก
    fn var_reach(&self, name: &str) -> Option<Reach> {
        self.lookup_var(name).map(|v| {
            if v.is_inout_param {
                0
            } else {
                v.declared_scope_depth + 1
            }
        })
    }

    /// ชื่อ `@arena` ที่ `values` จะหลุดออกไปเมื่อไปอยู่ในที่ที่อยู่นานเท่า `target`
    fn escaping_region(&self, values: &Sources, target: Reach) -> Option<String> {
        let reach = values
            .escaping(target)
            .filter(|s| s.variable().is_none())
            .map(|s| s.reach)
            .max()?;
        let region = self
            .region_stack
            .iter()
            .find(|r| r.scope_depth + 1 == reach);
        Some(region.map_or_else(String::new, |r| format!(" (region #{})", r.id)))
    }

    /// ค่านี้มี `&p` ของพารามิเตอร์ `inout` อยู่หรือไม่
    fn refers_to_inout_param(&self, values: &Sources) -> bool {
        values
            .iter()
            .filter_map(|s| s.variable())
            .any(|(depth, name)| {
                depth == 0
                    && self
                        .params
                        .get(name)
                        .is_some_and(|p| p.mode == ParamMode::Inout)
            })
    }

    /// ห้ามเก็บ `&local` ไว้ในที่ที่อยู่นานกว่าตัวแปรนั้น (`E0209`)
    fn check_ref_store<'s>(
        &self,
        root: &str,
        mut escaping: impl Iterator<Item = &'s Source>,
        span: &Span,
    ) -> Option<Diagnostic> {
        escaping.find(|s| s.variable().is_some())?;
        Some(Diagnostic {
            code: "E0209",
            kind: "ref_escape",
            severity: Severity::Error,
            span: Some(span.clone()),
            message_en: format!(
                "cannot store a reference to a local variable into `{root}` (second-class reference escapes scope)"
            ),
            message_th: format!(
                "ห้ามเก็บการอ้างอิงไปยังตัวแปรท้องถิ่นลงใน `{root}` (Second-Class Reference หลุดออกนอกขอบเขต)"
            ),
            suggested_edits: vec![SuggestedEdit {
                span: span.clone(),
                replacement: format!("/* copy value instead of storing &local in `{root}` */"),
                description: "คัดลอกค่าหรือย้ายการประกาศตัวแปรออกไปยังขอบเขตชั้นนอก".to_string(),
            }],
        })
    }

    /// ตรวจว่าชนิดนี้มี `Channel[T]` โดยตรงหรือซ้อนอยู่ภายใน (`D-041`)
    fn type_contains_channel(&self, ty: &Type) -> bool {
        fn inner(this: &OwnershipVerifier, ty: &Type, visited: &mut BTreeSet<String>) -> bool {
            match ty {
                Type::Channel(_) => true,
                Type::Slice(t) | Type::Vec(t) | Type::SlotMap(t) | Type::Task(t) => {
                    inner(this, t, visited)
                }
                Type::Map { key, val } => inner(this, key, visited) || inner(this, val, visited),
                Type::Result { ok, err } => inner(this, ok, visited) || inner(this, err, visited),
                Type::Struct(name) => {
                    visited.insert(name.clone())
                        && this
                            .structs
                            .get(name)
                            .is_some_and(|s| s.fields.iter().any(|f| inner(this, &f.ty, visited)))
                }
                Type::Enum(name) => {
                    visited.insert(name.clone())
                        && this.enums.get(name).is_some_and(|e| {
                            e.variants
                                .iter()
                                .flat_map(|v| &v.fields)
                                .any(|f| inner(this, f, visited))
                        })
                }
                _ => false,
            }
        }
        inner(self, ty, &mut BTreeSet::new())
    }

    /// ตรวจว่าชนิดนี้มี `Channel[T]` ที่ `T` ถือการอ้างอิงที่ผูกกับ `@arena` ได้
    fn type_contains_channel_of_ref(&self, ty: &Type) -> bool {
        fn inner(this: &OwnershipVerifier, ty: &Type, visited: &mut BTreeSet<String>) -> bool {
            match ty {
                Type::Channel(elem) => {
                    elem.can_hold_region_ref(&this.structs) || inner(this, elem, visited)
                }
                Type::Slice(t) | Type::Vec(t) | Type::SlotMap(t) | Type::Task(t) => {
                    inner(this, t, visited)
                }
                Type::Map { key, val } => inner(this, key, visited) || inner(this, val, visited),
                Type::Result { ok, err } => inner(this, ok, visited) || inner(this, err, visited),
                Type::Struct(name) => {
                    visited.insert(name.clone())
                        && this
                            .structs
                            .get(name)
                            .is_some_and(|s| s.fields.iter().any(|f| inner(this, &f.ty, visited)))
                }
                Type::Enum(name) => {
                    visited.insert(name.clone())
                        && this.enums.get(name).is_some_and(|e| {
                            e.variants
                                .iter()
                                .flat_map(|v| &v.fields)
                                .any(|f| inner(this, f, visited))
                        })
                }
                _ => false,
            }
        }
        inner(self, ty, &mut BTreeSet::new())
    }

    /// ค่าชนิดนี้ชี้หน่วยความจำที่สมาชิกตรงตาม `pointee` หรือไม่
    fn type_shares_memory(&self, ty: &Type, fuel: u8, pointee: &dyn Fn(&Type) -> bool) -> bool {
        // ชนิดที่ซ้อนลึกผิดปกติถือว่าชี้ได้ (`P1`)
        let Some(fuel) = fuel.checked_sub(1) else {
            return true;
        };
        let inner = |t: &Type| self.type_shares_memory(t, fuel, pointee);
        match ty {
            Type::Slice(elem) | Type::ConstPtr(elem) | Type::MutPtr(elem) | Type::Channel(elem) => {
                pointee(elem)
            }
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
        let own = |s: &Self| Self::extract_place_path(target).and_then(|p| s.var_reach(&p.root));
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

    /// ฟังก์ชันย้ายค่าที่มีอายุข้ามช่องได้แค่ในหน่วยความจำก้อนเดียว เช่น `[][]u8` แต่ไม่ใช่ `[][]str`
    fn is_single_memory(&self, ty: Option<&Type>) -> bool {
        self.is_plain_memory(ty)
            || ty.is_some_and(|t| {
                matches!(t, Type::Slice(elem) if !self.shares_ref_memory(Some(elem)))
                    // raw pointer ข้างในแปลงเป็นชนิดใดก็ได้ (`P1`)
                    && self.stored_types(t).is_some()
            })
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
        let mut sources = self.raw_sources(expr);
        let mut types = BTreeSet::new();
        if sources.has_allocated()
            && ty
                .as_ref()
                .is_some_and(|t| self.collect_ref_types(t, &mut types))
            && !types.iter().any(Type::is_pointer)
        {
            sources = sources.holding(|t| !t.is_memory_handle() || types.contains(t));
        }
        if self.shares_ref_memory(ty.as_ref()) {
            sources
        } else {
            sources.not_memory()
        }
    }

    /// รวมเซตที่มา (`Sources`) ของอาร์กิวเมนต์ทั้งหมดในจุดเรียก
    fn args_sources(&self, args: &[CallArg]) -> Sources {
        self.union_sources(args.iter().map(|a| &a.expr))
    }

    /// รวมเซตที่มา (`Sources`) ของรายการ expression
    fn union_sources<'e>(&self, exprs: impl Iterator<Item = &'e Expr>) -> Sources {
        let mut out = Sources::default();
        for expr in exprs {
            out.absorb(&self.expr_sources(expr));
        }
        out
    }

    /// คำนวณที่มา (`Sources`) ดิบของ expression ก่อนกรองด้วยคุณสมบัติ `shares_ref_memory`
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
                    let ty = self.infer_expr_type(expr);
                    let place = Self::extract_place_path(operand)
                        .and_then(|p| self.lookup_var(&p.root).map(|v| (p.root, v)));
                    // ค่าชั่วคราวเช่น `&f()` อยู่แค่ในบล็อกปัจจุบัน
                    let (name, depth) = place.map_or_else(
                        || (String::new(), self.scopes.len().saturating_sub(1)),
                        |(name, var)| (name, var.declared_scope_depth),
                    );
                    out.absorb(&Sources::address_of(&name, depth, ty));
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
            ExprKind::Spawn { .. } => self.scope_frames.last().map_or_else(Sources::unknown, |f| {
                Sources::root(
                    &format!("#scope_{}", f.scope_id),
                    self.infer_expr_type(expr),
                    false,
                    f.scope_depth,
                )
            }),
            ExprKind::PointerCast { expr: inner, .. } => self.raw_sources(inner).untyped(),
            ExprKind::Call { callee, args } => {
                if let ExprKind::Field { base, name } = &callee.kind
                    && name == "join"
                    && matches!(self.infer_expr_type(base), Some(Type::Task(_)))
                {
                    // ไม่รู้ว่างานใดก็ถือว่าผลลัพธ์อยู่ได้เท่า `Task` เอง ซึ่งไม่นานกว่าสิ่งที่งานยืมไป
                    return self
                        .expr_task_meta(base)
                        .and_then(|(s, _)| s)
                        .unwrap_or_else(|| self.raw_sources(base));
                }
                self.call_sources(expr, callee, args)
            }
            ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
                let info = match self.infer_expr_type(expr) {
                    Some(Type::Struct(name)) => self.structs.get(&name),
                    _ => None,
                };
                let mut out = Sources::default();
                for f in fields {
                    // `arena_alloc` ได้ชนิดจากฟิลด์ที่รับมัน
                    let decl = info.and_then(|i| i.fields.iter().find(|d| d.name == f.name));
                    let value = self.expr_sources(&f.value).typed(decl.map(|d| &d.ty));
                    out.absorb(&value.in_field(&f.name));
                }
                out
            }
            ExprKind::EnumVariant { args, .. } => self.union_sources(args.iter()),
            // ตัวแปรในบล็อกหายไปแล้ว จึงใช้ค่าที่จดไว้ตอนบล็อกจบ
            ExprKind::UnsafeBlock(_) => self
                .block_values
                .get(&(expr.span.byte_start, expr.span.byte_end))
                .map_or_else(Sources::unknown, |(sources, _)| sources.clone()),
            _ => Sources::default(),
        }
    }

    /// ใส่ `values` ลงใน container ที่ `base` ซึ่งมีตัวแปรต้นทางคือ `root`: ตรวจอายุ แล้วจำไว้ว่าอ่านเจอได้จากที่ใด
    fn store_in_container(
        &mut self,
        base: &Expr,
        root: &str,
        values: &Sources,
        tainted: bool,
        span: &Span,
    ) {
        let target_reach = self.write_reach(base);
        let escaped = self.check_ref_store(root, values.escaping(target_reach), span);
        self.diagnostics.extend(escaped);
        if let Some(region) = self.escaping_region(values, target_reach) {
            self.emit_with_edit(
                            "E0209",
                            "arena_escape",
                            span.clone(),
                            format!(
                                "value allocated in `@arena`{region} cannot be inserted into outer container `{root}`"
                            ),
                            format!(
                                "ห้ามแทรกค่าที่จองใน `@arena`{region} ลงใน container `{root}` ที่อยู่ขอบเขตชั้นนอก"
                            ),
                            SuggestedEdit {
                                span: span.clone(),
                                replacement: format!("/* move @arena outside `{root}` */"),
                                description:
                                    "ย้าย `@arena` ออกไปยังขอบเขตชั้นนอก หรือคัดลอกเป็นค่า Copy scalar ก่อนเรียก `Insert`"
                                        .to_string(),
                            },
                        );
        }
        if tainted {
            self.taint_stored_memory(root);
        }
        let memory = self
            .target_memory(base)
            .map(|b| self.raw_sources(b).memory(false));
        if let Some(memory) = &memory {
            self.check_param_store(memory, values, span);
        }
        self.store_sources(
            Some(root),
            memory.as_ref(),
            &values.clone().nested(1),
            tainted,
        );
    }

    /// คำนวณที่มา (`Sources`) ของผลลัพธ์จากจุดเรียก built-in, std และฟังก์ชันผู้ใช้
    fn call_sources(&self, call: &Expr, callee: &Expr, args: &[CallArg]) -> Sources {
        match &callee.kind {
            ExprKind::Ident(name) => match name.as_str() {
                "arena_alloc" | "slotmap_new" | "vec_new" | "map_new" | "chan_new" => {
                    self.allocation(call, None)
                }
                "arena_str" => self.allocation(call, Some(Type::Str)),
                "Ok" | "Err" => self.args_sources(args),
                _ => match self.functions.get(name) {
                    Some(sig) => self.returned_sources(sig, args, &sig.ret),
                    None => self.args_sources(args),
                },
            },
            ExprKind::Field { base, name } => match (self.std_module_alias(base), name.as_str()) {
                (Some("os"), "args") => Sources::root(OS_ARGS, self.infer_expr_type(call), true, 0),
                (Some("text"), "from_utf8") => self.allocation(call, Some(Type::Str)),
                (Some("fmt"), "fixed_str" | "int_str" | "uint_str" | "hex_str") => {
                    self.allocation(call, Some(Type::Str))
                }
                // อาจคืนข้อความเดิมโดยไม่คัดลอก
                (Some("text"), "nfc") => self.args_sources(args),
                (Some("collections"), "vec_new" | "map_new") => self.allocation(call, None),
                // ข้อความที่ std คืนอยู่ตลอดโปรแกรม
                (Some(_), _) => Sources::default(),
                (None, "must") => self.args_sources(args),
                (None, "recv") if matches!(self.infer_expr_type(base), Some(Type::Channel(_))) => {
                    self.element_sources(base, call)
                        .received(call.span.byte_start, self.infer_expr_type(call))
                }
                (None, _) => self.element_sources(base, call),
            },
            _ => Sources::unknown(),
        }
    }

    /// หน่วยความจำก้อนใหม่ใน `@arena` ที่ครอบอยู่; container นอก `@arena` เป็นของตัวแปรที่ถือมัน
    fn allocation(&self, call: &Expr, ty: Option<Type>) -> Sources {
        self.region_stack
            .last()
            .map_or_else(Sources::default, |region| {
                let memory = ty != Some(Type::Str);
                // เก็บอะไรลงใน `str` ไม่ได้ จึงแยกแค่อายุก็พอ ไม่ต้องจำว่ามาจากบรรทัดใด
                let name = if memory {
                    format!("#{}", call.span.byte_start)
                } else {
                    "#".to_string()
                };
                Sources::root(&name, ty, memory, region.scope_depth + 1)
            })
    }

    /// ที่มาของ `result` ซึ่งอ่านออกมาจากหน่วยความจำหรือ container ของ `base`
    fn element_sources(&self, base: &Expr, result: &Expr) -> Sources {
        let from = self.infer_expr_type(base);
        let to = self.infer_expr_type(result);
        self.raw_sources(base).element(from.as_ref(), to.as_ref())
    }

    /// สิ่งที่ผลลัพธ์ชนิด `into` ของ `sig` อาจชี้ถึง (`D-036`)
    fn returned_sources(&self, sig: &FuncSig, args: &[CallArg], into: &Type) -> Sources {
        let mut types = BTreeSet::new();
        let known = self.collect_ref_types(into, &mut types) && !sig.is_extern;
        let mut out = self.picked_sources(args, known.then_some(&types));
        if into.contains_task(&self.structs, &self.enums) {
            // อาจคืน `Task` ตัวเดิม ซึ่งอยู่ได้ไม่เกิน `@scope` ของมัน
            for arg in args.iter().filter(|a| self.expr_holds_task(&a.expr)) {
                out.absorb(&self.raw_sources(&arg.expr));
            }
        }
        out
    }

    /// ที่ซึ่งรับได้เฉพาะชนิด `into` (`None` = ไม่รู้) เก็บของจาก `arg` ได้หรือไม่
    ///
    /// Vex แปลง `[]u8` เป็น `str` โดยไม่คัดลอกไม่ได้ จึงตัดสิ่งที่ชนิดไม่ตรงออกได้
    /// ยกเว้นเมื่อมี raw pointer ซึ่งแปลงเป็นชนิดใดก็ได้ (`P1`): ค่าแรกที่คืนจึงเป็น `None`
    fn shared_types<'t>(
        &self,
        arg: &Expr,
        into: Option<&'t BTreeSet<Type>>,
    ) -> (Option<&'t BTreeSet<Type>>, bool) {
        let mut from = BTreeSet::new();
        let known = self
            .infer_expr_type(arg)
            .is_some_and(|t| self.collect_ref_types(&t, &mut from));
        let into =
            into.filter(|into| known && !from.iter().chain(into.iter()).any(Type::is_pointer));
        (into, into.is_none_or(|into| !from.is_disjoint(into)))
    }

    /// สิ่งที่ฟังก์ชันอาจหยิบจากอาร์กิวเมนต์ไปไว้ในที่ซึ่งรับได้เฉพาะชนิด `into` (`None` = ไม่รู้)
    fn picked_sources(&self, args: &[CallArg], into: Option<&BTreeSet<Type>>) -> Sources {
        let mut out = Sources::default();
        for arg in args {
            let ty = self.infer_expr_type(&arg.expr);
            let plain = self.is_plain_memory(ty.as_ref());
            let (into, storable) = self.shared_types(&arg.expr, into);
            if !storable {
                continue;
            }
            // ฟังก์ชันอาจ `join` แล้วคืนผลลัพธ์ ซึ่งมีอายุตามสิ่งที่งานยืมไป ไม่ใช่ตามตัว `Task`
            if self.expr_holds_task(&arg.expr) {
                let joined = self.expr_task_meta(&arg.expr).and_then(|(s, _)| s);
                out.absorb(&joined.unwrap_or_else(|| self.raw_sources(&arg.expr)));
                continue;
            }
            // struct ที่ประกาศพร้อมการจองข้างในใช้ชนิดของ struct จึงตัดทิ้งจากชนิดไม่ได้
            let fits = |t: &Type| !t.is_memory_handle() || into.is_none_or(|into| into.contains(t));
            // ชนิดที่ซ้อนตัวเองได้ เช่น `[]S` ของ `S { kids []S }` อาจไปอยู่ลึกกี่ชั้นก็ได้
            let exact = |t: &Type| {
                into.is_some()
                    && t.is_memory_handle()
                    && self
                        .stored_types(t)
                        .is_some_and(|inside| !inside.contains(t))
            };
            out.absorb(
                &self
                    .expr_sources(&arg.expr)
                    .returned(plain, into.is_some(), fits, exact),
            );
        }
        out
    }

    /// ชนิดที่เก็บอยู่ในหน่วยความจำซึ่ง `ty` ชี้ เช่น `str` ของ `[]str`; `None` เมื่อไม่รู้จักชนิด
    fn stored_types(&self, ty: &Type) -> Option<BTreeSet<Type>> {
        let mut handles = BTreeSet::new();
        let mut stored = BTreeSet::new();
        let known = self.collect_ref_types(ty, &mut handles)
            && !handles.iter().any(Type::is_pointer)
            && handles.iter().all(|h| match h {
                Type::Slice(t) | Type::Vec(t) | Type::SlotMap(t) | Type::Channel(t) => {
                    self.collect_ref_types(t, &mut stored)
                }
                Type::Map { key, val } => {
                    self.collect_ref_types(key, &mut stored)
                        && self.collect_ref_types(val, &mut stored)
                }
                _ => true,
            });
        known.then_some(stored)
    }

    /// ตรวจว่า expression มีชนิดเป็น raw pointer (`*const T` หรือ `*mut T`)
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

    /// กำหนดเซตที่มา (`Sources`) ให้ตัวแปร `name` หลังเติมชนิดและกรองสถานะหน่วยความจำ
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
        tainted: bool,
    ) {
        let values = &values.clone().unplaced();
        let Some(memory) = memory.filter(|m| m.iter().next().is_some()) else {
            // เขียนลงตัวแปรเอง หรือผ่านค่าที่ไม่รู้ว่าชี้ที่ใด เช่น pointer จาก C
            let levels = usize::from(memory.is_some());
            if let Some(var) = root.and_then(|r| self.lookup_var_mut(r)) {
                var.sources.absorb(&values.clone().nested(levels));
            }
            return;
        };
        let mut stored: BTreeMap<usize, Sources> = BTreeMap::new();
        for scope in &mut self.scopes {
            scope.update_where(
                |var| !var.sources.levels_to(memory).is_empty(),
                |var| {
                    for levels in var.sources.levels_to(memory) {
                        let seen = stored
                            .entry(levels)
                            .or_insert_with(|| values.clone().nested(levels));
                        var.sources.absorb(seen);
                    }
                },
            );
        }
        // `p := &x` แล้ว `*p = v` เปลี่ยนค่าของ `x` เอง
        for (depth, name) in memory.iter().filter_map(|m| m.variable()) {
            if let Some(var) = self.scopes.get_mut(depth).and_then(|s| s.get_mut(name)) {
                var.sources.absorb(values);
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

    /// อัปเดตทุกตัวแปรที่ตรงเงื่อนไข `select` ในทุก scope ด้วยฟังก์ชัน `update`
    fn update_vars(
        &mut self,
        select: impl Fn(&Self, Option<&Type>) -> bool,
        update: impl Fn(&mut OwnVar),
    ) {
        let mut scopes = std::mem::take(&mut self.scopes);
        for scope in &mut scopes {
            scope.update_where(|var| select(self, var.ty.as_ref()), &update);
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
            | Type::SlotMap(t)
            | Type::Channel(t)
            | Type::Task(t) => self.collect_ref_types(t, seen),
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

    /// ที่มาของข้อความใน `Err` ของ `result` ใช้ทั้งกับ `?` และแขนง `Err` ของ `match` (`BUG-030`, `D-036`)
    fn error_sources(&self, result: &Expr) -> Sources {
        let result_ty = self.infer_expr_type(result);
        let err_ty = match &result_ty {
            Some(Type::Result { err, .. }) => Some(&**err),
            _ => None,
        };
        if err_ty.is_some_and(|t| !t.can_hold_region_ref(&self.structs)) {
            return Sources::default();
        }
        match &result.kind {
            ExprKind::Dbg { expr: inner } => return self.error_sources(inner),
            ExprKind::Call { callee, args } => match &callee.kind {
                // ข้อความผิดพลาดของ std, `Get`/`get`/`pop` และ `Channel.send`/`recv` เป็นข้อความคงที่ มีแต่ `Ok` ที่อาจอยู่ใน arena
                ExprKind::Field { base, name }
                    if self.std_module_alias(base).is_some()
                        || matches!(name.as_str(), "Get" | "get" | "pop")
                        || (matches!(name.as_str(), "send" | "recv")
                            && matches!(self.infer_expr_type(base), Some(Type::Channel(_)))) =>
                {
                    return Sources::default();
                }
                ExprKind::Ident(name) => {
                    if let (Some(sig), Some(err_ty)) = (self.functions.get(name), err_ty) {
                        return self.returned_sources(sig, args, err_ty);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        self.expr_sources(result)
            .field("Err.0", result_ty.as_ref(), err_ty)
    }

    /// `?` คืน `Err` ออกจากฟังก์ชันทันที จึงต้องผ่านกฎเดียวกับ `return` (`BUG-030`)
    fn check_try_error_escape(&mut self, result: &Expr) {
        let errors = self.error_sources(result);
        let refers_to_local = errors.escaping(0).any(|s| s.variable().is_some());
        let (kind, en, th) = match (refers_to_local, self.escaping_region(&errors, 0)) {
            (true, _) => (
                "ref_escape",
                "`?` may return an error that refers to a local variable or an `inout` parameter; use `match` and return an error that does not",
                "`?` อาจคืน error ที่อ้างถึงตัวแปรท้องถิ่นหรือพารามิเตอร์ `inout` ให้ใช้ `match` แล้วคืน error ที่ไม่อ้างถึงแทน",
            ),
            (false, Some(_)) => (
                "arena_escape",
                "`?` may return an error whose text lives in this `@arena`; use `match` and return a literal, or move the `@arena` to the caller",
                "`?` อาจคืน error ที่ข้อความอยู่ใน `@arena` นี้ ให้ใช้ `match` แล้วคืนข้อความคงที่ หรือย้าย `@arena` ไปไว้ที่ผู้เรียก",
            ),
            (false, None) => return,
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
                    // ผลเป็นจำนวนไบต์, `bool` หรือข้อความคงที่ ไม่มีเนื้อหาของไฟล์
                    if self.std_module_alias(base) == Some("fs") {
                        return false;
                    }
                    if ((self.std_module_alias(base) == Some("text") && name == "from_utf8")
                        || (self.std_module_alias(base) == Some("fmt")
                            && matches!(
                                name.as_str(),
                                "fixed_str" | "int_str" | "uint_str" | "hex_str"
                            )))
                        && self.region_stack.last().is_some_and(|r| r.zero_on_free)
                    {
                        return true;
                    }
                    if name == "join" && matches!(self.infer_expr_type(base), Some(Type::Task(_))) {
                        return self.expr_zero_on_free_tainted(base)
                            || self.expr_task_meta(base).is_some_and(|(_, t)| t);
                    }
                    return self.expr_zero_on_free_tainted(base)
                        || args.iter().any(|a| self.expr_zero_on_free_tainted(&a.expr));
                }
                if let ExprKind::Ident(name) = &callee.kind
                    && matches!(
                        name.as_str(),
                        "arena_alloc"
                            | "arena_str"
                            | "slotmap_new"
                            | "vec_new"
                            | "map_new"
                            | "chan_new"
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
            ExprKind::Spawn { expr: inner } => self.expr_zero_on_free_tainted(inner),
            ExprKind::UnsafeBlock(_) => self
                .block_values
                .get(&(expr.span.byte_start, expr.span.byte_end))
                .is_none_or(|(_, tainted)| *tainted),
            _ => false,
        }
    }

    /// คืนชื่อโหมดพารามิเตอร์เป็นสตริงตัวพิมพ์เล็กสำหรับข้อความ diagnostic
    pub(crate) const fn mode_name(mode: ParamMode) -> &'static str {
        match mode {
            ParamMode::Let => "let",
            ParamMode::Inout => "inout",
            ParamMode::Move => "move",
        }
    }

    /// สร้างข้อความย่อของ expression (`x` หรือ `x.f`) สำหรับใส่ใน `suggested_edits`
    pub(crate) fn expr_snippet(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Ident(name) => name.clone(),
            ExprKind::Field { base, name } => format!("{}.{name}", Self::expr_snippet(base)),
            _ => "expr".to_string(),
        }
    }

    /// ตัดเครื่องหมาย `&` ด้านหน้าออกจากข้อความย่อเพื่อใช้ในข้อเสนอแก้ไข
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
