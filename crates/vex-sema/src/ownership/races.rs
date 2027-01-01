//! ตรวจ data race จากหน่วยความจำที่เข้าถึงจริง ไม่ใช่จากชื่อตัวแปร (`D-045`)
//!
//! กฎชื่อใน `ownership.rs` (`BUG-036`) รายงานกรณีที่ชื่อซ้อนทับกันไปแล้ว ที่นี่จึงรายงานเฉพาะ
//! สิ่งที่กฎนั้นมองไม่เห็น: ชื่ออื่นของข้อมูลเดิม และฟังก์ชันที่แก้ slice โดยไม่ประกาศ `inout`
//!
//! ข้อมูลที่ส่งเข้า `Channel` ถือว่าผู้รับกำลังเขียนอยู่ จึงใช้ผ่านชื่ออื่นต่อไม่ได้ (`D-046`)
//!
//! แต่ละฟังก์ชันสรุปเป็น [`Effects`] แล้วตรวจผู้เรียกซ้ำจนสรุปไม่เปลี่ยน ทำเฉพาะโปรแกรมที่มี `spawn`

use std::collections::{BTreeMap, BTreeSet};

use vex_diag::{Diagnostic, Span, SuggestedEdit};
use vex_parser::{CallArg, Expr, ExprKind, FuncDecl, ParamMode, UnaryOp};

use super::ranges::Range;
use super::{ArgAccess, LoopFrame, MoveState, OwnershipVerifier, ScopeAccess};
use crate::provenance::{OS_ARGS, Sources, Step, UNKNOWN};
use crate::types::{FuncSig, Type};

/// ชั้นที่ลึกกว่านี้ในพารามิเตอร์รวมเป็นก้อนเดียว เพื่อให้สรุปของฟังก์ชันเรียกตัวเองจบ
const MAX_PATH: usize = 3;

/// หน่วยความจำก้อนหนึ่งที่ฟังก์ชันนี้เข้าถึง
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Cell {
    /// รากแบบเดียวกับ `Source::root`
    root: String,
    path: Vec<Step>,
    /// ที่เก็บของตัวแปรเอง ไม่ใช่หน่วยความจำที่ค่าของมันชี้
    slot: bool,
    /// รวมทุกอย่างที่อ่านต่อได้จากตรงนี้
    deep: bool,
}

/// หน่วยความจำที่เข้าถึงผ่านพารามิเตอร์ลำดับ `param`
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ParamCell {
    param: usize,
    path: Vec<Step>,
    slot: bool,
    deep: bool,
}

/// สิ่งที่ผู้เรียกต้องรู้เกี่ยวกับฟังก์ชันหนึ่ง
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Effects {
    writes: BTreeSet<ParamCell>,
    /// พารามิเตอร์ `inout` ที่อาจถูกเปลี่ยนให้ชี้หน่วยความจำก้อนอื่น
    rebinds: BTreeSet<usize>,
    /// คู่ที่ต้องไม่ใช่หน่วยความจำก้อนเดียวกัน เพราะฟังก์ชันใช้พร้อมกันคนละ task
    distinct: BTreeSet<(ParamCell, ParamCell)>,
    /// สิ่งที่ส่งเข้า `Channel` ซึ่งผู้รับอาจใช้อยู่แม้ฟังก์ชันนี้จบแล้ว
    sends: BTreeSet<ParamCell>,
}

/// ข้อมูลที่ส่งเข้า `Channel` แล้ว
#[derive(Debug, Clone)]
struct Sent {
    /// คืนให้ใช้ได้เมื่อ scope ลำดับนี้จบ; `0` = ไม่คืนจนจบฟังก์ชัน
    until: usize,
    /// ชื่อและ scope ของ `ch`
    channel: Option<(String, usize)>,
}

/// การเข้าถึงภายใน `@scope` หนึ่งบล็อก หรือทั้งฟังก์ชัน (ตัวแรกเสมอ)
#[derive(Debug, Clone, Default)]
pub(super) struct Frame {
    scope_depth: usize,
    loop_depth_at_entry: usize,
    touches: Vec<Touch>,
}

/// การเข้าถึงหนึ่งครั้ง
#[derive(Debug, Clone)]
pub(super) struct Touch {
    cells: Vec<Cell>,
    write: bool,
    span: Span,
    text: String,
    /// ฟังก์ชันที่เป็นผู้เขียน
    by: Option<String>,
    /// ตัวแปรที่กฎชื่อเห็น และกฎชื่อนับเป็นการเขียนหรือไม่
    names: Vec<ScopeAccess>,
    name_write: bool,
    /// เข้าถึงแค่ช่วงนี้ของ slice (`D-047`)
    range: Option<Range>,
    is_task: bool,
    sent: Option<Sent>,
    /// `move` ตัวแปรที่ประกาศในลูปชั้นนี้ การใช้ชื่อเดิมต่อเป็น `E0208` อยู่แล้ว
    moved: Option<usize>,
    /// ลำดับการเกิดในโค้ด
    seq: usize,
    /// อยู่ใน `defer` ของบล็อกข้างใน `@scope` ซึ่งยังไม่จบ
    defer_block: Option<usize>,
}

/// สถานะของการตรวจ data race ทั้งโปรแกรม
#[derive(Debug, Default)]
pub(super) struct Races {
    /// รอบแรกปิดไว้ โปรแกรมที่ไม่มี `spawn` จึงไม่เสียเวลาและได้ผลเหมือนเดิม
    enabled: bool,
    /// ฟังก์ชันนี้ส่งสองช่วงในการเรียกเดียว จึงต้องตรวจซ้ำพร้อมคิดช่วง (`D-051`)
    pub(super) wants_ranges: bool,
    tracks_ranges: bool,
    pub(super) saw_spawn: bool,
    effects: BTreeMap<String, Effects>,
    callers: BTreeMap<String, BTreeSet<String>>,
    current_name: String,
    current: Effects,
    param_names: Vec<String>,
    frames: Vec<Frame>,
    /// การเข้าถึงที่รายงานไปแล้ว และจุดที่กฎชื่อรายงานไปแล้ว
    reported: BTreeSet<usize>,
    name_errors: BTreeSet<usize>,
    /// ลำดับของการเข้าถึงล่าสุด; `0` คือยังไม่ได้จดไว้
    last_seq: usize,
    /// เป้าหมายของ `=` ที่กำลังตรวจ ซึ่งนับเป็นการเขียนแทนการอ่าน
    pub(super) assign_target: Option<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Overlap {
    No,
    Yes,
    /// ขึ้นกับว่าผู้เรียกส่งหน่วยความจำก้อนเดียวกันมาหรือไม่
    IfAliased,
}

impl Cell {
    fn is_param(&self) -> bool {
        !self.root.starts_with(['#', '&', '@']) && self.root != OS_ARGS && self.root != UNKNOWN
    }

    fn overlap(&self, other: &Self) -> Overlap {
        let same_root = self.root == other.root;
        if self.slot || other.slot {
            return match (self.slot && other.slot, same_root) {
                // ตัวแปรเดียวกันเป็นหน้าที่ของกฎชื่อ
                (true, true) => Overlap::No,
                // `p := &x` แล้วเขียน `*p` ขณะที่ task ถือ `inout x`
                (false, true) if !self.is_param() => Overlap::Yes,
                (false, true) => Overlap::No,
                (_, false) if self.is_param() && other.is_param() => Overlap::IfAliased,
                (_, false) => Overlap::No,
            };
        }
        if self.root == UNKNOWN || other.root == UNKNOWN {
            return Overlap::Yes;
        }
        if !same_root {
            return match (self.is_param(), other.is_param()) {
                (true, true) => Overlap::IfAliased,
                // ผู้เรียกอาจส่ง `os.args()` มาเอง
                (true, false) if other.root == OS_ARGS => Overlap::Yes,
                (false, true) if self.root == OS_ARGS => Overlap::Yes,
                _ => Overlap::No,
            };
        }
        if !self.is_param() {
            return Overlap::Yes;
        }
        let (short, long) = if self.path.len() <= other.path.len() {
            (self, other)
        } else {
            (other, self)
        };
        if !long.path.starts_with(&short.path) {
            // `p.xs` กับ `p.ys` เป็นก้อนเดียวกันได้ถ้าผู้เรียกสร้าง `p` แบบนั้น
            return Overlap::IfAliased;
        }
        if short.path.len() == long.path.len() || short.deep {
            Overlap::Yes
        } else {
            Overlap::No
        }
    }
}

impl Touch {
    /// กฎชื่อตรวจคู่นี้ไปแล้ว (`self` มาทีหลัง)
    fn covered_by_names(&self, other: &Self) -> bool {
        // หลัง `move` กฎชื่อไม่จำอะไรไว้ ตัวแปรเดิมอาจได้ค่าใหม่ที่ชี้ข้อมูลเดิม
        other.moved.is_none()
            && (self.name_write || other.name_write)
            && self
                .names
                .iter()
                .any(|a| other.names.iter().any(|b| a.overlaps(b)))
    }
}

impl Races {
    pub(super) fn start_function(&mut self) {
        self.frames = vec![Frame::default()];
        self.reported.clear();
        self.name_errors.clear();
    }

    /// คิดช่วงของ slice อยู่ ทั้งเพื่อเทียบข้าม task และในการเรียกเดียว
    pub(super) fn tracks_ranges(&self) -> bool {
        self.enabled || self.tracks_ranges
    }

    pub(super) fn note_name_error(&mut self, span: &Span) {
        let _ = self.name_errors.insert(span.byte_start);
    }

    pub(super) fn open_frame(&mut self, scope_depth: usize, loop_depth_at_entry: usize) {
        self.frames.push(Frame {
            scope_depth,
            loop_depth_at_entry,
            touches: Vec::new(),
        });
    }

    pub(super) fn close_frame(&mut self) {
        let _ = self.frames.pop();
    }

    pub(super) fn save_frames(&self) -> Vec<Frame> {
        self.frames.clone()
    }

    pub(super) fn restore_frames(&mut self, saved: &[Frame]) {
        self.frames = saved.to_vec();
    }
}

impl OwnershipVerifier {
    /// ตรวจทุกฟังก์ชัน คืน diagnostics ตามลำดับในไฟล์
    pub(super) fn check_all(&mut self, funcs: &[&FuncDecl]) -> Vec<Vec<Diagnostic>> {
        let mut found = Vec::with_capacity(funcs.len());
        let mut first_region = Vec::with_capacity(funcs.len());
        for func in funcs {
            first_region.push(self.next_region_id);
            self.races.current_name.clone_from(&func.name);
            self.check_func(func);
            if std::mem::take(&mut self.races.wants_ranges) {
                self.next_region_id = first_region.last().copied().unwrap_or_default();
                self.diagnostics.clear();
                self.races.tracks_ranges = true;
                self.check_func(func);
                self.races.tracks_ranges = false;
            }
            found.push(std::mem::take(&mut self.diagnostics));
        }
        if self.races.saw_spawn {
            self.races.enabled = true;
            let order = self.callees_first(funcs);
            let mut pending = vec![true; funcs.len()];
            // เริ่มจากตัวแรกเสมอ กลุ่มที่เรียกกันเองจึงนิ่งก่อนถึงผู้เรียก
            while let Some(i) = order.iter().copied().find(|i| pending[*i]) {
                let func = funcs[i];
                pending[i] = false;
                self.next_region_id = first_region[i];
                self.races.current_name.clone_from(&func.name);
                self.races.current = Effects::default();
                self.races.param_names = func.params.iter().map(|p| p.name.clone()).collect();
                self.check_func(func);
                found[i] = std::mem::take(&mut self.diagnostics);
                let effects = std::mem::take(&mut self.races.current);
                // ยังไม่มีสรุปเท่ากับสรุปว่าง ผู้เรียกจึงไม่ต้องตรวจใหม่
                let old = self.races.effects.get(&func.name);
                let changed = old.unwrap_or(&Effects::default()) != &effects;
                let _ = self.races.effects.insert(func.name.clone(), effects);
                if changed && let Some(callers) = self.races.callers.get(&func.name) {
                    for (j, f) in funcs.iter().enumerate() {
                        pending[j] |= callers.contains(&f.name);
                    }
                }
            }
        }
        found
    }

    /// ลำดับที่ฟังก์ชันซึ่งถูกเรียกมาก่อนผู้เรียก (ยกเว้นกลุ่มที่เรียกกันเอง)
    fn callees_first(&self, funcs: &[&FuncDecl]) -> Vec<usize> {
        let index: BTreeMap<&str, usize> = funcs
            .iter()
            .enumerate()
            .map(|(i, f)| (f.name.as_str(), i))
            .collect();
        let mut callees = vec![Vec::new(); funcs.len()];
        for (callee, callers) in &self.races.callers {
            let Some(&to) = index.get(callee.as_str()) else {
                continue;
            };
            for from in callers.iter().filter_map(|c| index.get(c.as_str())) {
                callees[*from].push(to);
            }
        }
        let mut order = Vec::with_capacity(funcs.len());
        let mut seen = vec![false; funcs.len()];
        for root in 0..funcs.len() {
            // `(ฟังก์ชัน, จำนวนตัวที่มันเรียกซึ่งเดินไปแล้ว)`
            let mut stack = vec![(root, 0)];
            while let Some((f, next)) = stack.pop() {
                if next == 0 && std::mem::replace(&mut seen[f], true) {
                    continue;
                }
                match callees[f].get(next) {
                    Some(&callee) => {
                        stack.push((f, next + 1));
                        stack.push((callee, 0));
                    }
                    None => order.push(f),
                }
            }
        }
        order
    }

    /// หน่วยความจำที่ `sources` ชี้; `deep` รวมทุกอย่างที่อ่านต่อได้
    fn cells(sources: &Sources, deep: bool) -> Vec<Cell> {
        let mut out = BTreeSet::new();
        for s in sources.iter() {
            // ข้อความแก้ไม่ได้ จึงใช้ร่วมกันได้เสมอ
            let is_text = s.root == "#" || s.ty() == Some(&Type::Str);
            let is_handle = s.root.starts_with("#scope_")
                || matches!(s.ty(), Some(Type::Channel(_) | Type::Task(_)));
            if is_text || is_handle || s.is_absent() || !(deep || s.is_direct()) {
                continue;
            }
            let mut cell = Cell {
                root: s.root.clone(),
                path: s.path().to_vec(),
                slot: false,
                deep,
            };
            // อาจเป็นส่วนใดก็ได้ของพารามิเตอร์
            if s.is_vague() {
                cell.path.clear();
                cell.deep = true;
            }
            if cell.path.len() > MAX_PATH {
                cell.path.truncate(MAX_PATH);
                cell.deep = true;
            }
            // ที่เหลือแยกจากกันด้วยรากอย่างเดียว
            if !cell.is_param() {
                cell.path.clear();
            }
            let _ = out.insert(cell);
        }
        out.into_iter().collect()
    }

    /// ทุกอย่างที่อ่านได้ผ่านค่าของ `expr`
    fn value_cells(&self, expr: &Expr) -> Vec<Cell> {
        if self.is_unshared(self.infer_expr_type(expr).as_ref()) {
            return Vec::new();
        }
        Self::cells(&self.raw_sources(expr), true)
    }

    /// ค่าชนิดนี้ไม่ชี้หน่วยความจำที่แก้ผ่านชื่ออื่นได้ (ไม่รู้ชนิดถือว่าชี้)
    fn is_unshared(&self, ty: Option<&Type>) -> bool {
        ty.is_some_and(|t| {
            matches!(t, Type::Channel(_)) || !self.type_shares_memory(t, 32, &|_| true)
        })
    }

    pub(super) fn expr_shares_memory(&self, expr: &Expr) -> bool {
        !self.is_unshared(self.infer_expr_type(expr).as_ref())
    }

    /// ที่ซึ่ง `place = v` เขียนลงไป
    fn place_cells(&self, place: &Expr) -> Vec<Cell> {
        if let Some(base) = self.target_memory(place) {
            return Self::cells(&self.raw_sources(base), false);
        }
        // ช่วงของ slice เป็นค่าชั่วคราว (`D-034`)
        if matches!(place.kind, ExprKind::Slice { .. }) {
            return Vec::new();
        }
        let Some(path) = Self::extract_place_path(place) else {
            return Vec::new();
        };
        let Some(var) = self.lookup_var(&path.root) else {
            return Vec::new();
        };
        let root = if var.is_inout_param {
            path.root
        } else {
            format!("&{}:{}", var.declared_scope_depth, path.root)
        };
        vec![Cell {
            root,
            path: Vec::new(),
            slot: true,
            deep: false,
        }]
    }

    fn param_cell(&self, cell: &Cell) -> Option<ParamCell> {
        let param = self
            .races
            .param_names
            .iter()
            .position(|n| *n == cell.root)?;
        Some(ParamCell {
            param,
            path: cell.path.clone(),
            slot: cell.slot,
            deep: cell.deep,
        })
    }

    /// แปลงหน่วยความจำในสรุปของ `sig` เป็นหน่วยความจำของผู้เรียก
    fn arg_cells(&self, sig: &FuncSig, args: &[CallArg], cell: &ParamCell) -> Vec<Cell> {
        let Some(arg) = args.get(cell.param) else {
            return Vec::new();
        };
        if cell.slot {
            return self.place_cells(&arg.expr);
        }
        let mut sources = self.raw_sources(&arg.expr);
        let mut deep = cell.deep;
        let mut ty = sig.params.get(cell.param).cloned();
        for step in &cell.path {
            let next = match (step, &ty) {
                // สิ่งที่รับมาจาก `Channel` ผู้ส่งโอนให้แล้ว
                (_, Some(Type::Channel(_))) => return Vec::new(),
                (
                    Step::Elem,
                    Some(
                        Type::Slice(t)
                        | Type::ConstPtr(t)
                        | Type::MutPtr(t)
                        | Type::Vec(t)
                        | Type::SlotMap(t),
                    ),
                ) => Some((**t).clone()),
                (Step::Field(name), Some(Type::Struct(s))) => self
                    .structs
                    .get(s)
                    .and_then(|i| i.fields.iter().find(|f| f.name == *name))
                    .map(|f| f.ty.clone()),
                _ => None,
            };
            // เดินต่อไม่ได้ ให้ถือว่าเป็นทุกอย่างที่อ่านได้จากตรงนี้
            if next.is_none() {
                deep = true;
                break;
            }
            sources = match step {
                Step::Elem => sources.element(ty.as_ref(), next.as_ref()),
                Step::Field(name) => sources.field(name, ty.as_ref(), next.as_ref()),
            };
            ty = next;
        }
        if self.is_unshared(ty.as_ref()) {
            return Vec::new();
        }
        Self::cells(&sources, deep)
    }

    /// คู่ใดซ้อนกันแน่ๆ หรือไม่; คู่ที่ขึ้นกับผู้เรียกจดไว้ในสรุปของฟังก์ชันนี้
    fn cells_overlap(&mut self, a: &[Cell], b: &[Cell]) -> bool {
        let mut hit = false;
        for x in a {
            for y in b {
                match x.overlap(y) {
                    Overlap::No => {}
                    Overlap::Yes => hit = true,
                    Overlap::IfAliased => {
                        if let (Some(p), Some(q)) = (self.param_cell(x), self.param_cell(y)) {
                            let pair = if p <= q { (p, q) } else { (q, p) };
                            let _ = self.races.current.distinct.insert(pair);
                        }
                    }
                }
            }
        }
        hit
    }

    /// ข้อความสั้นของตำแหน่งในโค้ดสำหรับ diagnostic
    fn describe(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Field { base, name } => format!("{}.{name}", Self::describe(base)),
            ExprKind::Index { base, index } => {
                let at = match &index.kind {
                    ExprKind::IntLit(n) => n.to_string(),
                    ExprKind::Ident(n) => n.clone(),
                    _ => "..".to_string(),
                };
                format!("{}[{at}]", Self::describe(base))
            }
            ExprKind::Slice { base, .. } => format!("{}[..:..]", Self::describe(base)),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => format!("*{}", Self::describe(operand)),
            ExprKind::Unary {
                op: UnaryOp::AddrOf,
                operand,
            } => format!("&{}", Self::describe(operand)),
            ExprKind::Try { expr } => format!("{}?", Self::describe(expr)),
            ExprKind::Call { callee, .. } => format!("{}(..)", Self::describe(callee)),
            ExprKind::StructLit { name, .. } => format!("{name} {{ .. }}"),
            _ => Self::expr_snippet(expr),
        }
    }

    fn touch(&self, mut cells: Vec<Cell>, write: bool, expr: &Expr, span: &Span) -> Touch {
        // ใช้ตัวแปรที่ `move` ไปแล้วรายงานเป็น `E0208` อยู่แล้ว
        if Self::extract_place_path(expr)
            .and_then(|p| self.lookup_var(&p.root))
            .is_some_and(|v| v.state != MoveState::Live)
        {
            cells.clear();
        }
        Touch {
            cells,
            write,
            span: span.clone(),
            text: Self::describe(expr),
            by: None,
            names: Self::extract_place_path(expr)
                .map(|p| self.scope_access(&p, span))
                .into_iter()
                .collect(),
            name_write: write,
            range: self.place_range(expr),
            is_task: false,
            sent: None,
            moved: None,
            seq: 0,
            defer_block: None,
        }
    }

    /// ตรวจ `touch` กับสิ่งที่ทำงานพร้อมกัน แล้วจำไว้ตรวจกับสิ่งที่มาทีหลัง
    /// คืน `true` เมื่อรายงาน race แล้ว; `quiet` ตรวจแต่ไม่รายงาน เพราะจุดเดียวกันรายงานไปแล้ว
    fn add_touch(&mut self, mut touch: Touch, quiet: bool) -> bool {
        if touch.write {
            let written: Vec<ParamCell> = touch
                .cells
                .iter()
                .filter_map(|c| self.param_cell(c))
                .collect();
            self.races.current.writes.extend(written);
        }
        if touch.cells.is_empty() {
            return quiet;
        }
        let mut frames = std::mem::take(&mut self.races.frames);
        let last = frames.len() - 1;
        let seq = self.races.last_seq + 1;
        let mut reported = quiet;
        for (i, frame) in frames.iter().enumerate().rev() {
            for old in &frame.touches {
                // `defer` ของบล็อกข้างในทำงานก่อนรอ task หรือก่อนได้ข้อมูลที่ส่งไปคืน
                let concurrent = old.is_task
                    || match &touch.sent {
                        Some(sent) => i == 0 && old.defer_block.is_some_and(|d| d > sent.until),
                        None => touch.is_task && i == last && old.defer_block.is_some(),
                    };
                if !concurrent || !(touch.write || old.write) {
                    continue;
                }
                if !self.ranges_apart(touch.range.as_ref(), old.range.as_ref())
                    && self.touches_conflict(&touch, old)
                {
                    if !reported {
                        self.report_race(&touch, old);
                        reported = true;
                    }
                    self.races.reported.extend([old.seq, seq]);
                }
            }
        }
        self.races.last_seq = seq;
        touch.seq = seq;
        for (i, frame) in frames.iter_mut().enumerate() {
            let mut kept = touch.clone();
            if touch.sent.is_some() {
                // ผู้รับอาจอยู่ใน `@scope` ชั้นใดก็ได้
                if i > 0 {
                    break;
                }
            } else {
                // `@scope` ชั้นนอกเห็น task นี้เป็นส่วนหนึ่งของตัวแม่
                kept.is_task &= i == last;
            }
            kept.defer_block = self.defer_block.filter(|d| *d > frame.scope_depth);
            let repeats = self.loop_depth > frame.loop_depth_at_entry;
            if kept.is_task || repeats || kept.defer_block.is_some() {
                frame.touches.push(kept);
            }
        }
        self.races.frames = frames;
        reported
    }

    fn touches_conflict(&mut self, a: &Touch, b: &Touch) -> bool {
        (a.write || b.write) && !a.covered_by_names(b) && self.cells_overlap(&a.cells, &b.cells)
    }

    fn report_race(&mut self, new: &Touch, old: &Touch) {
        // ชี้ที่คำสั่งของตัวแม่ก่อนเสมอ แม้ task จะอยู่ถัดไปในโค้ด
        let (new, old) = if new.is_task && !old.is_task {
            (old, new)
        } else {
            (new, old)
        };
        let (a, b) = (&new.text, &old.text);
        let (mut en, mut th) = if new.seq == old.seq {
            (
                format!(
                    "data race: every loop iteration spawns a task that writes the memory of `{a}`"
                ),
                format!("เกิด data race: ทุกรอบของลูป `spawn` task ที่เขียนหน่วยความจำของ `{a}`"),
            )
        } else if old.sent.is_some() {
            (
                format!(
                    "data race: `{a}` may share memory with `{b}`, which was sent to a `Channel` and may be in use by its receiver"
                ),
                format!(
                    "เกิด data race: `{a}` อาจใช้หน่วยความจำเดียวกับ `{b}` ซึ่งส่งเข้า `Channel` ไปแล้ว ผู้รับอาจกำลังใช้อยู่"
                ),
            )
        } else if a == b {
            (
                format!(
                    "data race: `{a}` is accessed here while a spawned task in this `@scope` may still be using it"
                ),
                format!("เกิด data race: ใช้ `{a}` ตรงนี้ขณะที่ task ใน `@scope` นี้อาจยังใช้อยู่"),
            )
        } else {
            (
                format!(
                    "data race: `{a}` may share memory with `{b}`, which a spawned task in this `@scope` may still be using"
                ),
                format!(
                    "เกิด data race: `{a}` อาจใช้หน่วยความจำเดียวกับ `{b}` ซึ่ง task ใน `@scope` นี้อาจยังใช้อยู่"
                ),
            )
        };
        let mut writers: Vec<(&String, &String)> = Vec::new();
        for t in [new, old] {
            if let Some(by) = &t.by
                && !writers.contains(&(by, &t.text))
            {
                writers.push((by, &t.text));
            }
        }
        for (by, text) in writers {
            en += &format!(" (`{by}` writes to `{text}`)");
            th += &format!(" (`{by}` แก้ `{text}`)");
        }
        if let Some((why_en, why_th)) = Range::note(old.range.as_ref(), new.range.as_ref()) {
            en += &why_en;
            th += &why_th;
        }
        self.emit_race(&new.span, en, th);
    }

    fn emit_race(&mut self, span: &Span, en: String, th: String) {
        self.emit_with_edit(
            "E0204",
            "data_race_exclusivity_violation",
            span.clone(),
            en,
            th,
            SuggestedEdit {
                span: span.clone(),
                replacement: String::new(),
                description: "ให้แต่ละ task ใช้ slice ที่จองแยกกัน หรือทำหลังจบ `@scope`".to_string(),
            },
        );
    }

    /// อ่านหน่วยความจำด้วย `b[i]`, `*p` หรือ `p.x` หรืออ่านพารามิเตอร์ `inout`
    pub(super) fn touch_read(&mut self, expr: &Expr) {
        if !self.races.enabled {
            return;
        }
        if self.races.assign_target == Some((expr.span.byte_start, expr.span.byte_end)) {
            return;
        }
        let reads = match &expr.kind {
            ExprKind::Index { .. }
            | ExprKind::Unary {
                op: UnaryOp::Deref, ..
            } => true,
            ExprKind::Field { base, .. } => self.is_pointer_expr(base),
            ExprKind::Ident(name) => self.lookup_var(name).is_some_and(|v| v.is_inout_param),
            _ => false,
        };
        if reads {
            let cells = self.place_cells(expr);
            let touch = self.touch(cells, false, expr, &expr.span);
            let _ = self.add_touch(touch, false);
        }
    }

    /// `target = value`
    pub(super) fn touch_assign(&mut self, target: &Expr, value: &Expr, span: &Span) {
        if !self.races.enabled {
            return;
        }
        self.touch_place(target, span);
        if self.expr_shares_memory(value) {
            self.note_rebind(target);
        }
    }

    /// แก้ `place` เอง เช่น `v.push(x)`
    pub(super) fn touch_place(&mut self, place: &Expr, span: &Span) {
        if self.races.enabled {
            let cells = self.place_cells(place);
            let touch = self.touch(cells, true, place, span);
            let _ = self.add_touch(touch, false);
        }
    }

    /// `place` ได้ค่าที่ชี้หน่วยความจำก้อนอื่น
    pub(super) fn note_rebind(&mut self, place: &Expr) {
        if !self.races.enabled {
            return;
        }
        for cell in self.place_cells(place) {
            if let Some(p) = self.param_cell(&cell) {
                let _ = self.races.current.rebinds.insert(p.param);
            }
        }
    }

    /// `name` อาจเก็บอาร์กิวเมนต์อื่นไว้ในพารามิเตอร์ `inout` ลำดับ `param` หรือไม่
    pub(super) fn may_rebind(&self, name: &str, param: usize) -> bool {
        !self.races.enabled
            || self
                .races
                .effects
                .get(name)
                .is_some_and(|e| e.rebinds.contains(&param))
    }

    /// อาร์กิวเมนต์ที่ส่งให้ฟังก์ชัน std หรือ C ซึ่งไม่มีสรุป; `params` คือชนิดที่ C ประกาศรับ
    pub(super) fn touch_opaque_args(&mut self, args: &[CallArg], params: Option<&[Type]>) {
        if !self.races.enabled {
            return;
        }
        for (i, arg) in args.iter().enumerate() {
            let cells = self.value_cells(&arg.expr);
            let found = self.infer_expr_type(&arg.expr);
            // ชนิดของ `&x` ที่อนุมานที่นี่เป็น `*const` เสมอ จึงยึดชนิดที่ C ประกาศก่อน
            // ส่วน `...` ไม่ประกาศชนิด ตัวชี้ที่ไม่ใช่ `s.ptr` จึงถือว่า C อาจเขียน
            let write = match params.map(|p| p.get(i)) {
                Some(Some(ty)) => matches!(ty, Type::MutPtr(_)),
                Some(None) => {
                    matches!(found, Some(Type::MutPtr(_) | Type::ConstPtr(_)))
                        && !matches!(&arg.expr.kind, ExprKind::Field { name, .. } if name == "ptr")
                }
                None => matches!(found, Some(Type::MutPtr(_))),
            };
            let is_inout = arg.mode == ParamMode::Inout;
            let mut touch = self.touch(cells, write || is_inout, &arg.expr, &arg.span);
            touch.name_write = is_inout;
            let _ = self.add_touch(touch, false);
        }
    }

    /// การเรียกฟังก์ชันของผู้ใช้ เรียกก่อนบันทึกว่าอาร์กิวเมนต์ใดถูกเก็บไว้ในอาร์กิวเมนต์ใด
    pub(super) fn touch_call(
        &mut self,
        name: &str,
        sig: &FuncSig,
        args: &[CallArg],
        is_task: bool,
    ) {
        let caller = &self.races.current_name;
        let callers = self.races.callers.entry(name.to_string()).or_default();
        if !callers.contains(caller) {
            let _ = callers.insert(caller.clone());
        }
        if !self.races.enabled {
            return;
        }
        let effects = self.races.effects.get(name).cloned().unwrap_or_default();
        self.check_distinct(name, sig, args, &effects);

        let mut touches = Vec::new();
        let mut sends = Vec::new();
        for (i, arg) in args.iter().enumerate() {
            let mut accesses: Vec<ArgAccess> = Vec::new();
            self.collect_access_paths(&arg.expr, i, arg.mode, &mut accesses);
            let mut read = self.touch(self.value_cells(&arg.expr), false, &arg.expr, &arg.span);
            read.names = accesses
                .iter()
                .map(|a| self.scope_access(&a.path, &a.span))
                .collect();
            read.name_write = arg.mode != ParamMode::Let;
            read.moved = self.moved_loops(arg);
            read.is_task = is_task;
            let mut write = read.clone();
            write.write = true;
            write.by = Some(name.to_string());
            write.cells = effects
                .writes
                .iter()
                .filter(|w| w.param == i)
                .flat_map(|w| self.arg_cells(sig, args, w))
                .collect();
            let sent: Vec<Cell> = effects
                .sends
                .iter()
                .filter(|s| s.param == i)
                .flat_map(|s| self.arg_cells(sig, args, s))
                .collect();
            if !sent.is_empty() {
                let mut touch = write.clone();
                touch.cells = sent;
                touch.is_task = true;
                touch.sent = Some(self.sent_through(args));
                sends.push((touch, i));
            }
            touches.push([write, read]);
            if effects.rebinds.contains(&i) {
                self.note_rebind(&arg.expr);
            }
        }
        // อาร์กิวเมนต์ของการเรียกเดียวกันไม่ทำงานพร้อมกัน จึงเทียบกับของเดิมก่อนแล้วค่อยจำ
        let known = self.next_touch();
        let mut reported = vec![false; args.len()];
        for (i, [write, read]) in touches.into_iter().enumerate() {
            let wrote = self.add_call_touch(write, known, false);
            reported[i] = self.add_call_touch(read, known, wrote);
        }
        for (touch, i) in sends {
            self.add_sent(touch, &args[i], known, reported[i]);
        }
    }

    /// เพิ่ม `touch` โดยไม่เทียบกับอาร์กิวเมนต์อื่นของการเรียกเดียวกัน (ลำดับตั้งแต่ `known`)
    fn add_call_touch(&mut self, touch: Touch, known: usize, quiet: bool) -> bool {
        let mut siblings = Vec::new();
        for frame in &mut self.races.frames {
            let at = frame.touches.partition_point(|t| t.seq < known);
            siblings.push(frame.touches.split_off(at));
        }
        let reported = self.add_touch(touch, quiet);
        for (frame, mut own) in self.races.frames.iter_mut().zip(siblings) {
            let at = frame.touches.partition_point(|t| t.seq < known);
            own.append(&mut frame.touches.split_off(at));
            frame.touches.append(&mut own);
        }
        reported
    }

    fn moved_loops(&self, arg: &CallArg) -> Option<usize> {
        let ExprKind::Ident(name) = &arg.expr.kind else {
            return None;
        };
        let var = self
            .lookup_var(name)
            .filter(|_| arg.mode == ParamMode::Move)?;
        Some(var.declared_loop_depth)
    }

    /// `ch.send(move v)`
    pub(super) fn touch_send(&mut self, channel: &Expr, arg: &CallArg) {
        if !self.races.enabled {
            return;
        }
        let mut touch = self.touch(self.value_cells(&arg.expr), true, &arg.expr, &arg.span);
        touch.moved = self.moved_loops(arg);
        touch.is_task = true;
        touch.sent = Some(self.sent_to(channel));
        let known = self.next_touch();
        self.add_sent(touch, arg, known, false);
    }

    /// ผู้รับจาก `channel` ใช้ข้อมูลได้ถึงเมื่อใด
    fn sent_to(&self, channel: &Expr) -> Sent {
        let forever = Sent {
            until: 0,
            channel: None,
        };
        let ExprKind::Ident(name) = &channel.kind else {
            return forever;
        };
        let Some(var) = self.lookup_var(name) else {
            return forever;
        };
        if self.params.contains_key(name) && var.declared_scope_depth == 0 || var.is_match_payload {
            return forever;
        }
        // task ที่ถือ `ch` จบเมื่อ `@scope` ที่ครอบการประกาศจบ แม้บล็อกของ `ch` จะจบก่อน
        let block = var.declared_scope_depth + 1;
        let joined = self
            .races
            .frames
            .iter()
            .skip(1)
            .map(|f| f.scope_depth)
            .rfind(|d| *d <= block);
        Sent {
            until: joined.unwrap_or(block),
            channel: Some((name.clone(), var.declared_scope_depth)),
        }
    }

    /// ฟังก์ชันที่ถูกเรียกอาจส่งเข้า `Channel` ใดก็ได้ในอาร์กิวเมนต์
    fn sent_through(&self, args: &[CallArg]) -> Sent {
        let mut out: Option<Sent> = None;
        for arg in args {
            let ty = self.infer_expr_type(&arg.expr);
            if ty.as_ref().is_some_and(|t| !self.type_contains_channel(t)) {
                continue;
            }
            let sent = self.sent_to(&arg.expr);
            if out.as_ref().is_none_or(|o| sent.until < o.until) {
                out = Some(sent);
            }
        }
        out.unwrap_or(Sent {
            until: 0,
            channel: None,
        })
    }

    /// จดว่าส่งข้อมูลไปแล้ว และห้ามส่งของที่ผู้เรียกยังถืออยู่
    fn add_sent(&mut self, touch: Touch, arg: &CallArg, known: usize, quiet: bool) {
        let mut borrowed = None;
        for cell in &touch.cells {
            let Some(param) = self.param_cell(cell) else {
                continue;
            };
            let name = &cell.root;
            if self
                .params
                .get(name)
                .is_some_and(|p| p.mode != ParamMode::Move)
            {
                borrowed = Some(name.clone());
            } else {
                let _ = self.races.current.sends.insert(param);
            }
        }
        // `ch.send(move x)` ตรงๆ รายงานตาม `D-017` ไปแล้ว
        let reported = matches!(&arg.expr.kind, ExprKind::Ident(n)
            if self.lookup_var(n).is_some_and(|v| v.is_inout_param
                || v.is_let_param && v.ty.as_ref().is_none_or(|t| !t.is_copy(&self.structs))));
        if let Some(name) = borrowed.filter(|_| !reported)
            && let Some(param) = self.params.get(&name)
        {
            let mut insert_at = param.span.clone();
            insert_at.byte_end = insert_at.byte_start;
            let text = touch.text.clone();
            self.emit_with_edit(
                "E0204",
                "cannot_send_borrowed_param",
                touch.span.clone(),
                format!(
                    "`{text}` points to memory of parameter `{name}`, which the caller still owns; sending it to a `Channel` requires `move {name}`"
                ),
                format!(
                    "`{text}` ชี้ข้อมูลของพารามิเตอร์ `{name}` ซึ่งผู้เรียกยังเป็นเจ้าของ จะส่งเข้า `Channel` ได้ต้องประกาศ `move {name}`"
                ),
                SuggestedEdit {
                    span: insert_at,
                    replacement: "move ".to_string(),
                    description: format!("ประกาศ `move {name}` ในหัวฟังก์ชัน และส่ง `move` ที่จุดเรียก"),
                },
            );
        }
        let _ = self.add_call_touch(touch, known, quiet);
    }

    /// ก่อน scope ลำดับ `closed` จบ: ผู้รับทุกตัวจบแล้วจึงใช้ข้อมูลที่ส่งไปได้อีก
    pub(super) fn release_sent(&mut self, closed: usize) {
        let Some(mut frame) = self.races.frames.first_mut().map(std::mem::take) else {
            return;
        };
        frame.touches.retain_mut(|t| {
            let Some(sent) = &mut t.sent else {
                return true;
            };
            // `ch` ถูกย้ายออกไปแล้ว จึงไม่รู้ว่าผู้รับจบเมื่อใด
            let left = sent.channel.as_ref().is_some_and(|(name, depth)| {
                depth + 1 == closed
                    && self
                        .scopes
                        .get(*depth)
                        .and_then(|s| s.get(name))
                        .is_none_or(|v| v.state != MoveState::Live)
            });
            if left {
                sent.until = 0;
            }
            sent.until != closed
        });
        self.races.frames[0] = frame;
    }

    /// ฟังก์ชันใช้สองพารามิเตอร์คนละ task จึงส่งหน่วยความจำก้อนเดียวกันมาไม่ได้
    fn check_distinct(&mut self, name: &str, sig: &FuncSig, args: &[CallArg], effects: &Effects) {
        for (p, q) in &effects.distinct {
            let range = |c: &ParamCell| args.get(c.param).and_then(|a| self.place_range(&a.expr));
            if self.ranges_apart(range(p).as_ref(), range(q).as_ref()) {
                continue;
            }
            let a = self.arg_cells(sig, args, p);
            let b = self.arg_cells(sig, args, q);
            if !self.cells_overlap(&a, &b) {
                continue;
            }
            let (Some(x), Some(y)) = (args.get(p.param), args.get(q.param)) else {
                continue;
            };
            // กฎชื่อรายงานการเรียกนี้ไปแล้ว
            let same_name = Self::extract_place_path(&x.expr)
                .zip(Self::extract_place_path(&y.expr))
                .is_some_and(|(a, b)| a.overlaps(&b));
            if p.param != q.param
                && same_name
                && (x.mode != ParamMode::Let || y.mode != ParamMode::Let)
            {
                continue;
            }
            let name_of = |arg: &CallArg, cell: &ParamCell| {
                let mut text = Self::describe(&arg.expr);
                for step in &cell.path {
                    match step {
                        Step::Elem => text.push_str("[..]"),
                        Step::Field(f) => text += &format!(".{f}"),
                    }
                }
                text
            };
            let (tx, ty) = (name_of(x, p), name_of(y, q));
            self.emit_race(
                &y.span,
                format!(
                    "data race: `{name}` uses `{tx}` and `{ty}` in concurrent tasks, but they may point to the same memory"
                ),
                format!(
                    "เกิด data race: `{name}` ใช้ `{tx}` กับ `{ty}` ใน task ที่ทำงานพร้อมกัน แต่ทั้งสองอาจชี้หน่วยความจำเดียวกัน"
                ),
            );
            return;
        }
    }

    /// จบ scope: ลืมการจองที่ไม่มีตัวแปรใดเข้าถึงได้แล้ว รอบถัดไปของลูปจึงได้ก้อนใหม่
    pub(super) fn forget_unreachable(&mut self, closed: usize) {
        if self.races.frames.iter().all(|f| f.touches.is_empty()) {
            return;
        }
        let mut live: BTreeSet<&str> = BTreeSet::new();
        let snapshots = self
            .loop_frames
            .iter()
            .flat_map(|f| f.continue_snapshots.iter().chain(&f.break_snapshots));
        for scopes in snapshots.chain(&self.other_paths).chain([&self.scopes]) {
            // สิ่งที่อยู่ใน `Channel` กลับมาได้ทาง `recv` ซึ่งนับเป็นก้อนใหม่
            let holds = |v: &&super::OwnVar| !matches!(v.ty, Some(Type::Channel(_)));
            let vars = scopes.iter().flat_map(super::Scope::iter);
            for var in vars.map(|(_, var)| var).filter(holds) {
                for s in var.sources.iter().chain(
                    var.task_join_sources
                        .iter()
                        .flat_map(crate::provenance::Sources::iter),
                ) {
                    if s.root.starts_with(['#', '@']) && !s.is_absent() {
                        let _ = live.insert(&s.root);
                    }
                }
            }
        }
        for frame in &mut self.races.frames {
            frame.touches.retain_mut(|t| {
                t.names.retain(|n| n.depth + 1 < closed);
                if t.defer_block == Some(closed) {
                    t.defer_block = None;
                }
                t.cells.retain(|c| {
                    if let Some(var) = c.root.strip_prefix('&') {
                        let depth = var.split_once(':').and_then(|(d, _)| d.parse().ok());
                        return depth.is_none_or(|d: usize| d + 1 < closed);
                    }
                    !c.root.starts_with(['#', '@']) || live.contains(c.root.as_str())
                });
                !t.cells.is_empty()
            });
        }
    }

    pub(super) fn next_touch(&self) -> usize {
        self.races.last_seq + 1
    }

    /// จบหนึ่งรอบของลูปที่เริ่มเมื่อ `start`: task ของรอบนี้ยังทำงานตอนรอบถัดไปทำทุกอย่างซ้ำ
    pub(super) fn check_next_iteration(&mut self, start: usize, round: &LoopFrame) {
        if !self.races.enabled {
            return;
        }
        let mut pairs = Vec::new();
        for frame in &self.races.frames {
            if frame.loop_depth_at_entry >= self.loop_depth {
                continue;
            }
            let body: Vec<&Touch> = frame.touches.iter().filter(|t| t.seq >= start).collect();
            // `move` ตัวแปรนอกลูปทุกรอบเป็น `E0208` อยู่แล้ว
            let again = |t: &&&Touch| t.is_task && t.moved.is_none_or(|l| l >= self.loop_depth);
            for task in body.iter().filter(again) {
                for other in &body {
                    // คู่อื่นตรวจในรอบเดียวกันไปแล้ว ซึ่งพอถ้าไม่ได้ใช้คนละช่วงในแต่ละรอบ
                    let seen = other.seq != task.seq && (other.is_task || other.seq > task.seq);
                    let ranged = task.range.is_some() || other.range.is_some();
                    if (task.write || other.write) && (!seen || ranged) {
                        pairs.push(((*task).clone(), (*other).clone(), seen, ranged));
                    }
                }
            }
        }
        let mut reported: Vec<Span> = Vec::new();
        for (task, other, seen, ranged) in pairs {
            let known = |t: &Touch| self.races.reported.contains(&t.seq);
            if reported.contains(&task.span) || seen && (known(&task) || known(&other)) {
                continue;
            }
            if self.rounds_apart(task.range.as_ref(), other.range.as_ref(), round) {
                continue;
            }
            // กฎชื่ออาจปล่อยคู่นี้เพราะเป็นคนละช่วงในรอบเดียวกัน จึงเชื่อเฉพาะที่รายงานแล้ว
            let named = task.covered_by_names(&other)
                && (!ranged
                    || [&task, &other]
                        .iter()
                        .any(|t| self.races.name_errors.contains(&t.span.byte_start)));
            if !named && self.cells_overlap(&task.cells, &other.cells) {
                self.report_race(&task, &other);
                self.races.reported.extend([task.seq, other.seq]);
                reported.push(task.span);
            }
        }
    }
}
