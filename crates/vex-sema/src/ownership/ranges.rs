//! พิสูจน์ว่าสองช่วงของ slice ตัวเดียวกันไม่ทับกัน (`D-047`)
//!
//! `usize` วนกลับได้โดยไม่แจ้งใน `--release` ที่นี่จึงคิดเลขแบบ mod 2^64 ตามที่เครื่องทำจริง
//! และเชื่อว่า `x <= y` เฉพาะเมื่อโปรแกรมตรวจให้แล้ว: ช่วงผิดหยุดโปรแกรมทุก build (`D-032`)
//! หรือเงื่อนไขของลูปเป็นจริงก่อนเข้า body พิสูจน์ไม่ได้ถือว่าทับกัน (`P1`)

use std::collections::BTreeMap;
use std::rc::Rc;

use vex_parser::{
    BinaryOp, Block, CallArg, DeferBody, ElseBranch, Expr, ExprKind, ForStmt, IfStmt, ParamMode,
    Stmt, UnaryOp,
};

use super::{ArgAccess, LoopFrame, OwnershipVerifier};
use crate::types::Type;

/// ความยาวของ slice น้อยกว่านี้เสมอ เพราะเกินพื้นที่ที่ CPU อ้างถึงได้
const SMALL: u64 = 1 << 62;

/// จำข้อเท็จจริงล่าสุดเท่านี้ ฟังก์ชันยาวจึงไม่ทำให้ตรวจช้า
const MAX_FACTS: usize = 64;

/// ผลรวม `ค่าคงที่ + สัมประสิทธิ์ * ชิ้น` แบบ mod 2^64
///
/// ชิ้นคือข้อความ เช่น `$12;` (ตัวแปรลำดับ 12), `len $3;` หรือ `(.. Div ..)`; ข้อความเดียวกันคือค่าเดียวกัน
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Term {
    parts: BTreeMap<String, u64>,
    constant: u64,
}

impl Term {
    fn number(n: u64) -> Self {
        Self {
            parts: BTreeMap::new(),
            constant: n,
        }
    }

    fn part(text: String) -> Self {
        Self {
            parts: BTreeMap::from([(text, 1)]),
            constant: 0,
        }
    }

    pub(super) fn symbol(id: usize) -> Self {
        Self::part(format!("${id};"))
    }

    fn plus(&self, other: &Self, times: u64) -> Self {
        let mut out = self.clone();
        out.constant = out
            .constant
            .wrapping_add(other.constant.wrapping_mul(times));
        for (text, n) in &other.parts {
            let at = out.parts.entry(text.clone()).or_default();
            *at = at.wrapping_add(n.wrapping_mul(times));
        }
        out.parts.retain(|_, n| *n != 0);
        out
    }

    fn minus(&self, other: &Self) -> Self {
        self.plus(other, u64::MAX)
    }

    fn as_number(&self) -> Option<u64> {
        self.parts.is_empty().then_some(self.constant)
    }

    /// ข้อความที่เหมือนกันก็ต่อเมื่อเป็นสูตรเดียวกัน
    fn has_len(&self) -> bool {
        self.parts.keys().any(|part| part.contains("len "))
    }

    fn text(&self) -> String {
        let mut out = self.constant.to_string();
        for (text, n) in &self.parts {
            out += &format!("+{n}*{text}");
        }
        out
    }

    fn map_text(&self, f: &dyn Fn(&str) -> String) -> Self {
        let mut out = Self::number(self.constant);
        for (text, n) in &self.parts {
            out = out.plus(&Self::part(f(text)), *n);
        }
        out
    }
}

/// `.0 <= .1`
type Fact = (Term, Term);

/// ช่วง `[start, end)` ของ slice ที่ `base` ชี้
#[derive(Debug, Clone)]
pub(super) struct Range {
    /// ตัวแปรหรือฟิลด์ที่ตัดมา ระบุด้วยลำดับของตัวแปร ไม่ใช่แค่ชื่อ
    base: String,
    /// ชื่อตัวแปรราก เมื่อตัวแปรนั้นได้ค่าใหม่ได้
    mutable_base: Option<String>,
    /// ตำแหน่งในไฟล์ของนิพจน์ที่ตัดช่วง
    at: usize,
    start: Term,
    end: Term,
    /// สิ่งที่รู้ ณ จุดที่ตัดช่วง
    facts: Rc<Vec<Fact>>,
    text: String,
    /// ตัวแปรในขอบที่เปลี่ยนค่าได้ จึงใช้พิสูจน์ไม่ได้
    unclear: Option<String>,
}

/// `for var i usize = ..; ..; i += step`
#[derive(Debug, Clone)]
pub(super) struct Induction {
    id: usize,
    step: Term,
    /// ทุกรอบตัด `[i:i+step]` จึงรู้ว่า `i + step` ไม่วนกลับและรอบถัดไปเริ่มที่นั่น
    pub(super) steady: bool,
}

/// สถานะที่ใช้คิดช่วงของฟังก์ชันปัจจุบัน
#[derive(Debug, Default)]
pub(super) struct Ranges {
    /// พร้อมจำนวน scope ขณะที่รู้ ซึ่งใช้ได้จนกว่า scope นั้นจบ
    facts: Vec<(usize, Fact)>,
    /// กำลังตรวจนิพจน์ที่อาจไม่ถูกทำจริง
    pub(super) unsure: bool,
    /// ช่วงของนิพจน์ที่ครอบชื่อซึ่งกำลังตรวจอยู่
    pub(super) view: Option<Range>,
    pub(super) next_binding: usize,
    pub(super) scope_spans: Vec<(usize, usize)>,
    /// จุดที่ตัวแปรอาจได้ค่าใหม่; `None` = มีคนถือที่อยู่ จึงเปลี่ยนได้ทุกเมื่อ
    rebinds: Vec<(String, Option<usize>)>,
    /// อาร์กิวเมนต์ของการเรียกที่กำลังเทียบ ตัวแปรที่ไม่ได้ค่าใหม่ในนี้มีค่าเดียว (`D-051`)
    call: Option<(usize, usize)>,
}

/// พิสูจน์จากข้อเท็จจริงชุดหนึ่ง
struct Prover<'f>(Vec<&'f Fact>);

impl Prover<'_> {
    /// ค่าจริงน้อยกว่า `SMALL` จึงบวกค่าคงที่เล็กๆ แล้วไม่วนกลับ
    fn is_small(&self, term: &Term) -> bool {
        let mut seen: Vec<&Term> = Vec::new();
        let mut next = vec![term];
        while let Some(t) = next.pop() {
            if seen.contains(&t) {
                continue;
            }
            seen.push(t);
            let is_len = t.constant == 0
                && t.parts.len() == 1
                && t.parts
                    .iter()
                    .all(|(text, n)| *n == 1 && text.starts_with("len "));
            if is_len || t.as_number().is_some_and(|n| n < SMALL) {
                return true;
            }
            next.extend(self.0.iter().filter(|f| f.0 == *t).map(|f| &f.1));
        }
        false
    }

    /// `a <= b` เพราะต่างกันเป็นค่าคงที่
    fn step(&self, a: &Term, b: &Term) -> bool {
        a.as_number() == Some(0)
            || match b.minus(a).as_number() {
                Some(0) => true,
                Some(gap) => gap < SMALL && self.is_small(a),
                None => false,
            }
    }

    fn at_most(&self, a: &Term, b: &Term) -> bool {
        let mut seen: Vec<&Term> = Vec::new();
        let mut next = vec![a];
        while let Some(t) = next.pop() {
            if seen.contains(&t) {
                continue;
            }
            seen.push(t);
            if self.step(t, b) {
                return true;
            }
            next.extend(self.0.iter().filter(|f| self.step(t, &f.0)).map(|f| &f.1));
        }
        false
    }

    fn apart(&self, a: &Range, b: &Range) -> bool {
        self.at_most(&a.end, &b.start) || self.at_most(&b.end, &a.start)
    }
}

impl Range {
    /// มุมมองของรอบถัดๆ ไป: ทุกอย่างที่เปลี่ยนระหว่างรอบได้เป็นคนละค่ากับรอบก่อน
    fn next_round(&self, changes: &dyn Fn(usize) -> bool) -> Self {
        let rename = |text: &str| {
            let mut out = String::with_capacity(text.len());
            for piece in text.split_inclusive(';') {
                let id = piece
                    .rsplit_once('$')
                    .and_then(|(_, n)| n.strip_suffix(';'))
                    .and_then(|n| n.parse().ok());
                if id.is_some_and(changes) {
                    out.push_str(&piece[..piece.len() - 1]);
                    out.push_str("';");
                } else {
                    out.push_str(piece);
                }
            }
            out
        };
        let mut out = self.clone();
        out.base = rename(&self.base);
        out.start = self.start.map_text(&rename);
        out.end = self.end.map_text(&rename);
        out.facts = Rc::new(
            self.facts
                .iter()
                .map(|(a, b)| (a.map_text(&rename), b.map_text(&rename)))
                .collect(),
        );
        out
    }
}

/// เก็บทุกจุดที่ตัวแปรอาจได้ค่าใหม่
struct Rebinds(Vec<(String, Option<usize>)>);

impl Rebinds {
    fn place(&mut self, expr: &Expr, at: Option<usize>) {
        let mut root = expr;
        while let ExprKind::Field { base, .. } = &root.kind {
            root = base;
        }
        if let ExprKind::Ident(name) = &root.kind {
            self.0.push((name.clone(), at));
        }
    }

    fn block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
    }

    fn if_stmt(&mut self, s: &IfStmt) {
        self.expr(&s.cond);
        self.block(&s.then_block);
        match &s.else_branch {
            Some(ElseBranch::If(nested)) => self.if_stmt(nested),
            Some(ElseBranch::Block(b)) => self.block(b),
            None => {}
        }
    }

    /// ไม่ใช้ `_ =>` เพื่อให้คำสั่งชนิดใหม่ต้องถูกพิจารณาที่นี่เสมอ
    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::ShortVarDecl { value, .. } => self.expr(value),
            Stmt::VarDecl { value, .. } | Stmt::Return { value, .. } => {
                value.iter().for_each(|v| self.expr(v));
            }
            Stmt::Assign { target, value, .. } => {
                self.place(target, Some(target.span.byte_start));
                self.expr(target);
                self.expr(value);
            }
            Stmt::If(s) => self.if_stmt(s),
            Stmt::Match(m) => {
                self.expr(&m.scrutinee);
                m.arms.iter().for_each(|a| self.block(&a.body));
                m.else_block.iter().for_each(|b| self.block(b));
            }
            Stmt::For(ForStmt::Infinite { body, .. })
            | Stmt::Unsafe { body, .. }
            | Stmt::Scope { body, .. } => self.block(body),
            Stmt::For(ForStmt::While { cond, body, .. }) => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For(ForStmt::Classic {
                init,
                cond,
                post,
                body,
                ..
            }) => {
                init.iter().chain(post).for_each(|s| self.stmt(s));
                cond.iter().for_each(|c| self.expr(c));
                self.block(body);
            }
            Stmt::Arena { size, body, .. } => {
                self.expr(size);
                self.block(body);
            }
            Stmt::Defer { body, .. } => match body {
                DeferBody::Block(b) => self.block(b),
                DeferBody::Expr(e) => self.expr(e),
            },
            Stmt::ContractCheck { cond, .. } => self.expr(cond),
            Stmt::Expr { expr, .. } => self.expr(expr),
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Unary { op, operand } => {
                if *op == UnaryOp::AddrOf {
                    self.place(operand, None);
                }
                self.expr(operand);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for arg in args {
                    if arg.mode == ParamMode::Inout {
                        self.place(&arg.expr, Some(arg.expr.span.byte_start));
                    }
                    self.expr(&arg.expr);
                }
            }
            ExprKind::Dbg { expr }
            | ExprKind::Try { expr }
            | ExprKind::Spawn { expr }
            | ExprKind::PointerCast { expr, .. }
            | ExprKind::Field { base: expr, .. } => self.expr(expr),
            ExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            ExprKind::Slice { base, start, end } => {
                self.expr(base);
                start.iter().chain(end).for_each(|b| self.expr(b));
            }
            ExprKind::StructLit { fields, .. } | ExprKind::GenericStructLit { fields, .. } => {
                fields.iter().for_each(|f| self.expr(&f.value));
            }
            ExprKind::EnumVariant { args, .. } => args.iter().for_each(|a| self.expr(a)),
            ExprKind::UnsafeBlock(block) => self.block(block),
            ExprKind::Ident(_)
            | ExprKind::IntLit(_)
            | ExprKind::UnitLit { .. }
            | ExprKind::FloatLit(_)
            | ExprKind::StrLit(_)
            | ExprKind::ByteLit(_)
            | ExprKind::BoolLit(_) => {}
        }
    }
}

impl OwnershipVerifier {
    pub(super) fn start_ranges(&mut self, body: &Block) {
        let next_binding = self.ranges.next_binding;
        let mut rebinds = Rebinds(Vec::new());
        if self.races.tracks_ranges() {
            rebinds.block(body);
        }
        self.ranges = Ranges {
            next_binding,
            rebinds: rebinds.0,
            ..Ranges::default()
        };
    }

    pub(super) fn forget_facts(&mut self, closed: usize) {
        self.ranges.facts.retain(|(depth, _)| *depth < closed);
    }

    /// ตรวจนิพจน์ที่อาจไม่ถูกทำจริง สิ่งที่รู้จากในนั้นจึงใช้ต่อไม่ได้
    pub(super) fn unsurely(&mut self, f: impl FnOnce(&mut Self)) {
        let outer = std::mem::replace(&mut self.ranges.unsure, true);
        f(self);
        self.ranges.unsure = outer;
    }

    /// ตัวแปร `name` อาจได้ค่าใหม่ในช่วง `[from, to)` ของไฟล์
    fn may_rebind_within(&self, name: &str, (from, to): (usize, usize)) -> bool {
        self.ranges
            .rebinds
            .iter()
            .any(|(n, at)| n == name && at.is_none_or(|at| from <= at && at < to))
    }

    fn has_address_taken(&self, name: &str) -> bool {
        self.ranges
            .rebinds
            .iter()
            .any(|(n, at)| n == name && at.is_none())
    }

    /// `name` มีค่าเดียวตลอดการคำนวณอาร์กิวเมนต์ของการเรียกที่กำลังเทียบ
    fn is_steady_in_call(&self, name: &str) -> bool {
        self.ranges
            .call
            .is_some_and(|call| !self.may_rebind_within(name, call))
    }

    /// ตัวแปรหรือฟิลด์ที่เก็บ slice: `(ชื่อเฉพาะ, ชื่อรากถ้าได้ค่าใหม่ได้)`
    fn slice_holder(&self, expr: &Expr) -> Option<(String, Option<String>)> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let var = self.lookup_var(name)?;
                let mutable = !var.is_fixed || self.has_address_taken(name);
                Some((format!("${};", var.id), mutable.then(|| name.clone())))
            }
            // ฟิลด์ผ่าน pointer เปลี่ยนได้จากชื่ออื่น
            ExprKind::Field { base, name }
                if matches!(self.infer_expr_type(base), Some(Type::Struct(_))) =>
            {
                let (key, root) = self.slice_holder(base)?;
                Some((format!("{key}.{name}"), root))
            }
            _ => None,
        }
    }

    /// `x.len` ที่เขียนซ้ำแล้วได้ค่าเดิม
    fn len_term(&self, base: &Expr) -> Option<Term> {
        let (key, root) = self.slice_holder(base)?;
        root.is_none_or(|r| {
            self.is_steady_in_call(&r) || !self.may_rebind_within(&r, (0, usize::MAX))
        })
        .then(|| Term::part(format!("len {key}")))
    }

    /// ค่าของขอบ; `Err` คือตัวแปรที่เปลี่ยนค่าได้ ถ้ารู้
    fn term(&self, expr: &Expr) -> Result<Term, Option<String>> {
        match &expr.kind {
            ExprKind::IntLit(n) => Ok(Term::number(*n)),
            ExprKind::Ident(name) => {
                let var = self.lookup_var(name).ok_or(None)?;
                if var.ty != Some(Type::Usize) {
                    return Err(None);
                }
                let steps = self
                    .loop_frames
                    .iter()
                    .filter_map(|f| f.induction.as_ref())
                    .any(|i| i.id == var.id);
                if (!steps && !var.is_fixed || self.has_address_taken(name))
                    && !self.is_steady_in_call(name)
                {
                    return Err(Some(name.clone()));
                }
                Ok(var.term.clone().unwrap_or_else(|| Term::symbol(var.id)))
            }
            ExprKind::Field { base, name } if name == "len" => match self.infer_expr_type(base) {
                Some(Type::Slice(_) | Type::Str) => self.len_term(base).ok_or(None),
                _ => Err(None),
            },
            ExprKind::Call { callee, args } => match (&callee.kind, args.as_slice()) {
                (ExprKind::Ident(f), [arg]) if f == "usize" => self.usize_cast(&arg.expr),
                _ => Err(None),
            },
            ExprKind::Binary { op, lhs, rhs } => {
                let (a, b) = (self.term(lhs)?, self.term(rhs)?);
                match op {
                    BinaryOp::Add | BinaryOp::AddWrap => Ok(a.plus(&b, 1)),
                    BinaryOp::Sub | BinaryOp::SubWrap => Ok(a.minus(&b)),
                    BinaryOp::Mul | BinaryOp::MulWrap => Ok(match (a.as_number(), b.as_number()) {
                        (_, Some(n)) => Term::default().plus(&a, n),
                        (Some(n), _) => Term::default().plus(&b, n),
                        _ => {
                            let (a, b) = if a <= b { (a, b) } else { (b, a) };
                            Term::part(format!("({} * {})", a.text(), b.text()))
                        }
                    }),
                    BinaryOp::Div
                    | BinaryOp::Rem
                    | BinaryOp::Shl
                    | BinaryOp::Shr
                    | BinaryOp::BitAnd
                    | BinaryOp::BitOr
                    | BinaryOp::BitXor => {
                        Ok(Term::part(format!("({} {op:?} {})", a.text(), b.text())))
                    }
                    BinaryOp::Or
                    | BinaryOp::And
                    | BinaryOp::Eq
                    | BinaryOp::Ne
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge => Err(None),
                }
            }
            _ => Err(None),
        }
    }

    /// `usize(x)` ของค่าที่เปลี่ยนไม่ได้
    fn usize_cast(&self, inner: &Expr) -> Result<Term, Option<String>> {
        if let ExprKind::Ident(name) = &inner.kind {
            let var = self.lookup_var(name).ok_or(None)?;
            if var.ty != Some(Type::Usize) {
                if (!var.is_fixed || self.has_address_taken(name)) && !self.is_steady_in_call(name)
                {
                    return Err(Some(name.clone()));
                }
                return Ok(Term::part(format!("usize ${};", var.id)));
            }
        }
        // `i64` หารและเลื่อนบิตแบบมีเครื่องหมาย สูตรที่เขียนเหมือนกันจึงได้คนละค่า
        let same = matches!(inner.kind, ExprKind::IntLit(_))
            || self.infer_expr_type(inner) == Some(Type::Usize);
        if same { self.term(inner) } else { Err(None) }
    }

    /// ค่าของตัวแปรที่ประกาศด้วย `:=`
    pub(super) fn fixed_term(&self, ty: Option<&Type>, value: &Expr) -> Option<Term> {
        (self.races.tracks_ranges() && ty == Some(&Type::Usize))
            .then(|| self.term(value).ok())
            .flatten()
    }

    /// ช่วงของ slice ที่ `expr` เข้าถึง: `a[x:y]`, `a[n]`, `a[n].f` หรือชื่อที่จำช่วงไว้
    pub(super) fn place_range(&self, expr: &Expr) -> Option<Range> {
        if !self.races.tracks_ranges() {
            return None;
        }
        let (base, start, end) = match &expr.kind {
            ExprKind::Ident(name) => return self.lookup_var(name)?.view.clone(),
            ExprKind::Field { base, .. } => {
                let mut inner = &**base;
                while let ExprKind::Field { base, .. } = &inner.kind {
                    inner = base;
                }
                let is_member =
                    matches!(inner.kind, ExprKind::Index { .. }) && !self.is_pointer_expr(inner);
                return is_member.then(|| self.place_range(inner)).flatten();
            }
            ExprKind::Slice { base, start, end } => (base, start.as_deref(), end.as_deref()),
            ExprKind::Index { base, index } => (base, Some(&**index), None),
            _ => return None,
        };
        // สมาชิกที่เป็น slice หรือ pointer อาจชี้ก้อนเดียวกันแม้อยู่คนละช่วง
        let Some(Type::Slice(member)) = self.infer_expr_type(base) else {
            return None;
        };
        if self.type_shares_memory(&member, 32, &|_| true) {
            return None;
        }
        let (key, mutable_base) = self.slice_holder(base)?;
        let len = Term::part(format!("len {key}"));
        let mut unclear = None;
        let mut bound = |e: Option<&Expr>, other: Term| match e.map(|e| self.term(e)) {
            None => (other, true),
            Some(Ok(term)) => (term, true),
            Some(Err(name)) => {
                unclear = unclear.take().or(name);
                (other, false)
            }
        };
        let (start, known) = bound(start, Term::default());
        let end = match &expr.kind {
            ExprKind::Index { .. } if known => start.plus(&Term::number(1), 1),
            ExprKind::Index { .. } => len.clone(),
            _ => bound(end, len.clone()).0,
        };
        let in_call = self.ranges.call.is_some();
        // ในการเรียก `b.len` คือค่าตอนนี้ แต่สิ่งที่รู้มาก่อนอาจพูดถึง `b` ตัวเก่า
        let mut facts: Vec<Fact> = (self.ranges.facts.iter().map(|(_, f)| f))
            .filter(|(x, y)| !in_call || !x.has_len() && !y.has_len())
            .cloned()
            .collect();
        facts.push((start.clone(), end.clone()));
        facts.push((end.clone(), len));
        Some(Range {
            base: key,
            mutable_base,
            at: expr.span.byte_start,
            start,
            end,
            facts: Rc::new(facts),
            text: Self::range_text(expr),
            unclear,
        })
    }

    fn range_text(expr: &Expr) -> String {
        fn short(e: &Expr) -> String {
            match &e.kind {
                ExprKind::Ident(n) => n.clone(),
                ExprKind::IntLit(n) => n.to_string(),
                ExprKind::Field { base, name } => format!("{}.{name}", short(base)),
                ExprKind::Binary { op, lhs, rhs } => {
                    let sign = match op {
                        BinaryOp::Add => "+",
                        BinaryOp::Sub => "-",
                        BinaryOp::Mul => "*",
                        BinaryOp::Div => "/",
                        _ => return "..".to_string(),
                    };
                    format!("{}{sign}{}", short(lhs), short(rhs))
                }
                _ => "..".to_string(),
            }
        }
        let edge = |e: &Option<Box<Expr>>| e.as_deref().map(short).unwrap_or_default();
        match &expr.kind {
            ExprKind::Slice { base, start, end } => {
                format!("{}[{}:{}]", short(base), edge(start), edge(end))
            }
            ExprKind::Index { base, index } => format!("{}[{}]", short(base), short(index)),
            _ => short(expr),
        }
    }

    fn learn(&mut self, depth: usize, fact: Fact) {
        let facts = &mut self.ranges.facts;
        if facts.iter().any(|(_, f)| *f == fact) {
            return;
        }
        if facts.len() == MAX_FACTS {
            let _ = facts.remove(0);
        }
        facts.push((depth, fact));
    }

    /// `expr` ตัดช่วงสำเร็จแล้ว จึงรู้ลำดับของขอบตั้งแต่จุดนี้จนจบบล็อก
    pub(super) fn learn_from_range(&mut self, expr: &Expr) {
        if self.ranges.unsure || self.defer_block.is_some() {
            return;
        }
        let Some(range) = self.place_range(expr) else {
            return;
        };
        let depth = self.scopes.len();
        for fact in range.facts.iter().rev().take(2).cloned() {
            self.learn(depth, fact);
        }
        if let Some(frame) = self.loop_frames.last_mut()
            && frame.scope_depth + 1 == depth
            && frame.continue_snapshots.is_empty()
            && let Some(steps) = &mut frame.induction
        {
            let at = Term::symbol(steps.id);
            steps.steady |= range.end == at.plus(&steps.step, 1) && range.start == at;
        }
    }

    /// เงื่อนไขของลูปเป็นจริงตลอด body
    pub(super) fn learn_from_condition(&mut self, cond: &Expr) {
        if !self.races.tracks_ranges() {
            return;
        }
        let ExprKind::Binary { op, lhs, rhs } = &cond.kind else {
            return;
        };
        if *op == BinaryOp::And {
            self.learn_from_condition(lhs);
            self.learn_from_condition(rhs);
            return;
        }
        let (Ok(a), Ok(b)) = (self.term(lhs), self.term(rhs)) else {
            return;
        };
        let one = Term::number(1);
        let fact = match op {
            BinaryOp::Le => (a, b),
            BinaryOp::Ge => (b, a),
            // `a < b` แปลว่า `a + 1` ไม่วนกลับ
            BinaryOp::Lt => (a.plus(&one, 1), b),
            BinaryOp::Gt => (b.plus(&one, 1), a),
            _ => return,
        };
        // ใช้ได้ใน scope ของ body ซึ่งยังไม่เปิด
        self.learn(self.scopes.len() + 1, fact);
    }

    /// `i` ของลูปที่บวกค่าคงที่ทุกรอบและ body ไม่แก้
    pub(super) fn find_induction(
        &self,
        cond: Option<&Expr>,
        post: Option<&Stmt>,
        body: &Block,
    ) -> Option<Induction> {
        if !self.races.tracks_ranges() {
            return None;
        }
        let Some(Stmt::Assign { target, value, .. }) = post else {
            return None;
        };
        let (ExprKind::Ident(name), ExprKind::Binary { op, lhs, rhs }) =
            (&target.kind, &value.kind)
        else {
            return None;
        };
        let adds = matches!(op, BinaryOp::Add | BinaryOp::AddWrap)
            && matches!(&lhs.kind, ExprKind::Ident(n) if n == name);
        let var = self.lookup_var(name)?;
        let changed = [cond.map(|c| &c.span), Some(&body.span)]
            .into_iter()
            .flatten()
            .any(|s| self.may_rebind_within(name, (s.byte_start, s.byte_end)));
        if !adds || changed || var.ty != Some(Type::Usize) {
            return None;
        }
        Some(Induction {
            id: var.id,
            step: self.term(rhs).ok()?,
            steady: false,
        })
    }

    /// ทั้งสองช่วงตัดจาก slice ก้อนเดียวกันแน่ ถ้า `within` ครอบทุกจุดที่เกี่ยวข้อง
    fn same_slice(&self, a: &Range, b: &Range, base: &str, within: Option<(usize, usize)>) -> bool {
        let holds = |(from, to): &(usize, usize)| {
            let inside = |at: usize| *from <= at && at < *to;
            inside(a.at) && inside(b.at) && within.is_none_or(|(s, e)| inside(s) && e <= *to)
        };
        let region = self
            .ranges
            .scope_spans
            .iter()
            .copied()
            .rfind(holds)
            .unwrap_or((0, usize::MAX));
        a.base == base
            && a.mutable_base
                .as_ref()
                .is_none_or(|name| !self.may_rebind_within(name, region))
    }

    /// สองการเข้าถึงในรอบเดียวกันของทุกลูปไม่ทับกัน
    pub(super) fn ranges_apart(&self, a: Option<&Range>, b: Option<&Range>) -> bool {
        let (Some(a), Some(b)) = (a, b) else {
            return false;
        };
        let facts = a.facts.iter().chain(b.facts.iter()).collect();
        self.same_slice(a, b, &b.base, None) && Prover(facts).apart(a, b)
    }

    /// สองอาร์กิวเมนต์ของการเรียกเดียวไม่ทับกัน; `Err` คือเหตุผลที่พิสูจน์ไม่ได้ ถ้ามี (`D-051`)
    pub(super) fn compare_in_call(
        &mut self,
        a: &ArgAccess<'_>,
        b: &ArgAccess<'_>,
        args: &[CallArg],
    ) -> Result<(), Option<(String, String)>> {
        let moves = a.mode == ParamMode::Move || b.mode == ParamMode::Move;
        let (Some(first), Some(last)) = (args.first(), args.last()) else {
            return Err(None);
        };
        if moves {
            return Err(None);
        }
        self.compare_places(a.expr, b.expr, (first.span.byte_start, last.span.byte_end))
    }

    /// สองตำแหน่งที่คำนวณภายในช่วงโค้ด `call` ไม่ทับกัน
    pub(super) fn compare_places(
        &mut self,
        a: &Expr,
        b: &Expr,
        call: (usize, usize),
    ) -> Result<(), Option<(String, String)>> {
        // ชื่อเปล่าส่งตัว slice เองไปด้วย ไม่ใช่แค่สมาชิกในช่วง
        fn is_part(expr: &Expr) -> bool {
            match &expr.kind {
                ExprKind::Slice { .. } | ExprKind::Index { .. } => true,
                ExprKind::Field { base, .. } => is_part(base),
                _ => false,
            }
        }
        if !is_part(a) || !is_part(b) {
            return Err(None);
        }
        if !self.races.tracks_ranges() {
            self.races.wants_ranges = true;
            return Err(None);
        }
        let known = (self.place_range(a), self.place_range(b));
        if self.ranges_apart(known.0.as_ref(), known.1.as_ref()) {
            return Ok(());
        }
        self.ranges.call = Some(call);
        let (x, y) = (self.place_range(a), self.place_range(b));
        self.ranges.call = None;
        let (Some(x), Some(y)) = (x, y) else {
            return Err(None);
        };
        let same = x.base == y.base
            && (x.mutable_base.as_ref()).is_none_or(|name| !self.may_rebind_within(name, call));
        let facts = x.facts.iter().chain(y.facts.iter()).collect();
        if same && Prover(facts).apart(&x, &y) {
            return Ok(());
        }
        Err(Range::note(Some(&x), Some(&y)))
    }

    /// `task` ของรอบหนึ่งไม่ทับกับ `later` ของรอบใดๆ หลังจากนั้นของลูป `frame`
    pub(super) fn rounds_apart(
        &self,
        task: Option<&Range>,
        later: Option<&Range>,
        frame: &LoopFrame,
    ) -> bool {
        let (Some(a), Some(b)) = (task, later) else {
            return false;
        };
        let steps = frame.induction.as_ref();
        let changes = |id: usize| id >= frame.first_binding || steps.is_some_and(|i| i.id == id);
        let b = b.next_round(&changes);
        if !self.same_slice(a, &b, &b.base, Some(frame.span)) {
            return false;
        }
        let advance = steps.filter(|i| i.steady).map(|i| {
            let next = Term::part(format!("${}';", i.id));
            (Term::symbol(i.id).plus(&i.step, 1), next)
        });
        let facts = a.facts.iter().chain(b.facts.iter()).chain(&advance);
        Prover(facts.collect()).apart(a, &b)
    }
}

impl Range {
    /// บอกว่าทำไมพิสูจน์ไม่ได้ เพื่อให้รู้ว่าต้องเขียนขอบแบบใด
    pub(super) fn note(a: Option<&Self>, b: Option<&Self>) -> Option<(String, String)> {
        let (a, b) = (a?, b?);
        if let Some(name) = a.unclear.as_ref().or(b.unclear.as_ref()) {
            return Some((
                format!(
                    "; the ranges cannot be proven disjoint because `{name}` can change, declare it with `:=`"
                ),
                format!("; พิสูจน์ไม่ได้ว่าช่วงไม่ทับกันเพราะ `{name}` เปลี่ยนค่าได้ ให้ประกาศด้วย `:=`"),
            ));
        }
        let (x, y) = (&a.text, &b.text);
        if a.at == b.at {
            return Some((
                format!(
                    "; `{x}` cannot be proven disjoint between iterations, step the loop by the length of the range"
                ),
                format!("; พิสูจน์ไม่ได้ว่า `{x}` ของแต่ละรอบไม่ทับกัน ลูปต้องก้าวเท่ากับความยาวของช่วง"),
            ));
        }
        if a.base != b.base {
            return Some((
                format!("; cut `{x}` and `{y}` from the same variable so they can be compared"),
                format!("; ต้องตัด `{x}` กับ `{y}` จากตัวแปรเดียวกันจึงจะเทียบช่วงได้"),
            ));
        }
        Some((
            format!("; `{x}` and `{y}` cannot be proven disjoint"),
            format!("; พิสูจน์ไม่ได้ว่า `{x}` กับ `{y}` ไม่ทับกัน"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(id: usize) -> Term {
        Term::symbol(id)
    }

    fn n(value: u64) -> Term {
        Term::number(value)
    }

    #[test]
    fn unchecked_sums_may_wrap() {
        let none = Prover(Vec::new());
        // `$1 + 4` วนกลับได้จนกว่าจะรู้ว่า `$1` เป็นขอบที่ตรวจแล้ว
        assert!(!none.at_most(&sym(1), &sym(1).plus(&n(4), 1)));
        let checked = (sym(1), Term::part("len $9;".to_string()));
        assert!(Prover(vec![&checked]).at_most(&sym(1), &sym(1).plus(&n(4), 1)));
        // `$1 - 4` อาจวนกลับ จึงไม่ถือว่าน้อยกว่า `$1`
        assert!(!Prover(vec![&checked]).at_most(&sym(1).minus(&n(4)), &sym(1)));
        assert!(none.at_most(&n(3), &n(4)) && !none.at_most(&n(5), &n(4)));
    }

    #[test]
    fn facts_chain() {
        let (a, b) = ((sym(1), sym(2)), (sym(2), sym(3)));
        assert!(Prover(vec![&a, &b]).at_most(&sym(1), &sym(3)));
        assert!(!Prover(vec![&a, &b]).at_most(&sym(3), &sym(1)));
        assert!(!Prover(vec![&a]).at_most(&sym(1), &sym(3)));
    }

    #[test]
    fn terms_cancel() {
        let twice = Term::default().plus(&sym(1), 2);
        assert_eq!(twice.minus(&sym(1)), sym(1));
        assert_eq!(twice.minus(&twice), n(0));
    }
}
