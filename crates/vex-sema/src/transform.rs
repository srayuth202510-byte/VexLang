//! AST transformations ของ Phase 3: generic substitution, call/literal rewrite และ contract injection

use std::collections::BTreeMap;
use vex_diag::Span;
use vex_parser::{
    Block, CallArg, ContractKind, DeferBody, ElseBranch, Expr, ExprKind, FieldInit, ForStmt,
    FuncDecl, IfStmt, MatchArm, MatchStmt, Param, Stmt, TypeExpr, TypeKind,
};

/// เปรียบเทียบ span แบบเต็ม (ใช้เป็น key สำหรับ rewrite table)
pub(crate) fn same_span(a: &Span, b: &Span) -> bool {
    a.file == b.file
        && a.line == b.line
        && a.col == b.col
        && a.byte_start == b.byte_start
        && a.byte_end == b.byte_end
}

/// แทนที่ TypeExpr ของ type parameter ด้วย concrete TypeExpr
pub(crate) fn substitute_type_expr(ty: &TypeExpr, subst: &BTreeMap<String, TypeExpr>) -> TypeExpr {
    match &ty.kind {
        TypeKind::Named(name) => {
            if let Some(rep) = subst.get(name) {
                TypeExpr {
                    kind: rep.kind.clone(),
                    span: ty.span.clone(),
                }
            } else {
                ty.clone()
            }
        }
        TypeKind::ConstPtr(inner) => TypeExpr {
            kind: TypeKind::ConstPtr(Box::new(substitute_type_expr(inner, subst))),
            span: ty.span.clone(),
        },
        TypeKind::MutPtr(inner) => TypeExpr {
            kind: TypeKind::MutPtr(Box::new(substitute_type_expr(inner, subst))),
            span: ty.span.clone(),
        },
        TypeKind::Slice(elem) => TypeExpr {
            kind: TypeKind::Slice(Box::new(substitute_type_expr(elem, subst))),
            span: ty.span.clone(),
        },
        TypeKind::Result { ok, err } => TypeExpr {
            kind: TypeKind::Result {
                ok: Box::new(substitute_type_expr(ok, subst)),
                err: Box::new(substitute_type_expr(err, subst)),
            },
            span: ty.span.clone(),
        },
        TypeKind::SlotMap(elem) => TypeExpr {
            kind: TypeKind::SlotMap(Box::new(substitute_type_expr(elem, subst))),
            span: ty.span.clone(),
        },
        TypeKind::Handle(elem) => TypeExpr {
            kind: TypeKind::Handle(Box::new(substitute_type_expr(elem, subst))),
            span: ty.span.clone(),
        },
        TypeKind::UserGeneric { name, args } => TypeExpr {
            kind: TypeKind::UserGeneric {
                name: name.clone(),
                args: args
                    .iter()
                    .map(|a| substitute_type_expr(a, subst))
                    .collect(),
            },
            span: ty.span.clone(),
        },
    }
}

fn substitute_expr(expr: &Expr, subst: &BTreeMap<String, TypeExpr>) -> Expr {
    let kind = match &expr.kind {
        ExprKind::Ident(_)
        | ExprKind::IntLit(_)
        | ExprKind::UnitLit { .. }
        | ExprKind::FloatLit(_)
        | ExprKind::StrLit(_)
        | ExprKind::BoolLit(_) => expr.kind.clone(),
        ExprKind::Unary { op, operand } => ExprKind::Unary {
            op: *op,
            operand: Box::new(substitute_expr(operand, subst)),
        },
        ExprKind::Binary { op, lhs, rhs } => ExprKind::Binary {
            op: *op,
            lhs: Box::new(substitute_expr(lhs, subst)),
            rhs: Box::new(substitute_expr(rhs, subst)),
        },
        ExprKind::Call { callee, args } => ExprKind::Call {
            callee: Box::new(substitute_expr(callee, subst)),
            args: args
                .iter()
                .map(|a| CallArg {
                    mode: a.mode,
                    expr: substitute_expr(&a.expr, subst),
                    span: a.span.clone(),
                })
                .collect(),
        },
        ExprKind::Dbg { expr: inner } => ExprKind::Dbg {
            expr: Box::new(substitute_expr(inner, subst)),
        },
        ExprKind::Field { base, name } => ExprKind::Field {
            base: Box::new(substitute_expr(base, subst)),
            name: name.clone(),
        },
        ExprKind::Try { expr: inner } => ExprKind::Try {
            expr: Box::new(substitute_expr(inner, subst)),
        },
        ExprKind::Index { base, index } => ExprKind::Index {
            base: Box::new(substitute_expr(base, subst)),
            index: Box::new(substitute_expr(index, subst)),
        },
        ExprKind::StructLit { name, fields } => ExprKind::StructLit {
            name: name.clone(),
            fields: fields
                .iter()
                .map(|f| FieldInit {
                    name: f.name.clone(),
                    value: substitute_expr(&f.value, subst),
                    span: f.span.clone(),
                })
                .collect(),
        },
        ExprKind::UnsafeBlock(block) => ExprKind::UnsafeBlock(substitute_block(block, subst)),
        ExprKind::GenericStructLit {
            name,
            type_args,
            fields,
        } => ExprKind::GenericStructLit {
            name: name.clone(),
            type_args: type_args
                .iter()
                .map(|t| substitute_type_expr(t, subst))
                .collect(),
            fields: fields
                .iter()
                .map(|f| FieldInit {
                    name: f.name.clone(),
                    value: substitute_expr(&f.value, subst),
                    span: f.span.clone(),
                })
                .collect(),
        },
        ExprKind::EnumVariant {
            enum_name,
            variant,
            args,
        } => ExprKind::EnumVariant {
            enum_name: enum_name.clone(),
            variant: variant.clone(),
            args: args.iter().map(|a| substitute_expr(a, subst)).collect(),
        },
        ExprKind::PointerCast {
            target,
            expr: inner,
        } => ExprKind::PointerCast {
            target: substitute_type_expr(target, subst),
            expr: Box::new(substitute_expr(inner, subst)),
        },
    };
    Expr {
        kind,
        span: expr.span.clone(),
    }
}

fn substitute_block(block: &Block, subst: &BTreeMap<String, TypeExpr>) -> Block {
    Block {
        stmts: block
            .stmts
            .iter()
            .map(|s| substitute_stmt(s, subst))
            .collect(),
        span: block.span.clone(),
    }
}

fn substitute_stmt(stmt: &Stmt, subst: &BTreeMap<String, TypeExpr>) -> Stmt {
    match stmt {
        Stmt::ShortVarDecl { name, value, span } => Stmt::ShortVarDecl {
            name: name.clone(),
            value: substitute_expr(value, subst),
            span: span.clone(),
        },
        Stmt::VarDecl {
            name,
            ty,
            value,
            span,
        } => Stmt::VarDecl {
            name: name.clone(),
            ty: ty.as_ref().map(|t| substitute_type_expr(t, subst)),
            value: value.as_ref().map(|v| substitute_expr(v, subst)),
            span: span.clone(),
        },
        Stmt::Assign {
            target,
            value,
            span,
        } => Stmt::Assign {
            target: substitute_expr(target, subst),
            value: substitute_expr(value, subst),
            span: span.clone(),
        },
        Stmt::If(if_stmt) => Stmt::If(substitute_if(if_stmt, subst)),
        Stmt::Match(m) => Stmt::Match(map_match_blocks(
            MatchStmt {
                scrutinee: substitute_expr(&m.scrutinee, subst),
                ..m.clone()
            },
            |b| substitute_block(&b, subst),
        )),
        Stmt::For(for_stmt) => Stmt::For(match for_stmt {
            ForStmt::Infinite { body, span } => ForStmt::Infinite {
                body: substitute_block(body, subst),
                span: span.clone(),
            },
            ForStmt::While { cond, body, span } => ForStmt::While {
                cond: substitute_expr(cond, subst),
                body: substitute_block(body, subst),
                span: span.clone(),
            },
            ForStmt::Classic {
                init,
                cond,
                post,
                body,
                span,
            } => ForStmt::Classic {
                init: init.as_ref().map(|s| Box::new(substitute_stmt(s, subst))),
                cond: cond.as_ref().map(|c| substitute_expr(c, subst)),
                post: post.as_ref().map(|s| Box::new(substitute_stmt(s, subst))),
                body: substitute_block(body, subst),
                span: span.clone(),
            },
        }),
        Stmt::Return { value, span } => Stmt::Return {
            value: value.as_ref().map(|v| substitute_expr(v, subst)),
            span: span.clone(),
        },
        Stmt::Break { span } => Stmt::Break { span: span.clone() },
        Stmt::Continue { span } => Stmt::Continue { span: span.clone() },
        Stmt::Unsafe { body, span } => Stmt::Unsafe {
            body: substitute_block(body, subst),
            span: span.clone(),
        },
        Stmt::Arena {
            size,
            zero_on_free,
            body,
            span,
        } => Stmt::Arena {
            size: substitute_expr(size, subst),
            zero_on_free: *zero_on_free,
            body: substitute_block(body, subst),
            span: span.clone(),
        },
        Stmt::Defer { body, span } => Stmt::Defer {
            body: match body {
                DeferBody::Block(b) => DeferBody::Block(substitute_block(b, subst)),
                DeferBody::Expr(e) => DeferBody::Expr(substitute_expr(e, subst)),
            },
            span: span.clone(),
        },
        Stmt::ContractCheck { kind, cond, span } => Stmt::ContractCheck {
            kind: *kind,
            cond: substitute_expr(cond, subst),
            span: span.clone(),
        },
        Stmt::Expr { expr, span } => Stmt::Expr {
            expr: substitute_expr(expr, subst),
            span: span.clone(),
        },
    }
}

/// แปลงบล็อกของทุกแขนใน `match` รวม `else` (จุดเดียวที่ทุก pass ใช้ จึงไม่มีแขนใดถูกข้าม)
fn map_match_blocks(m: MatchStmt, f: impl Fn(Block) -> Block) -> MatchStmt {
    MatchStmt {
        scrutinee: m.scrutinee,
        arms: m
            .arms
            .into_iter()
            .map(|arm| MatchArm {
                body: f(arm.body),
                ..arm
            })
            .collect(),
        else_block: m.else_block.map(f),
        span: m.span,
    }
}

fn substitute_if(if_stmt: &IfStmt, subst: &BTreeMap<String, TypeExpr>) -> IfStmt {
    IfStmt {
        cond: substitute_expr(&if_stmt.cond, subst),
        then_block: substitute_block(&if_stmt.then_block, subst),
        else_branch: if_stmt.else_branch.as_ref().map(|b| match b {
            ElseBranch::If(nested) => ElseBranch::If(Box::new(substitute_if(nested, subst))),
            ElseBranch::Block(block) => ElseBranch::Block(substitute_block(block, subst)),
        }),
        span: if_stmt.span.clone(),
    }
}

/// สร้าง specialization ของ generic function พร้อมเปลี่ยนชื่อและแทน TypeExpr ทั้งหมด
pub(crate) fn specialize_func(
    func: &FuncDecl,
    new_name: &str,
    subst: &BTreeMap<String, TypeExpr>,
) -> FuncDecl {
    FuncDecl {
        is_pub: func.is_pub,
        name: new_name.to_string(),
        name_span: func.name_span.clone(),
        generics: Vec::new(),
        params: func
            .params
            .iter()
            .map(|p| Param {
                mode: p.mode,
                name: p.name.clone(),
                ty: substitute_type_expr(&p.ty, subst),
                span: p.span.clone(),
            })
            .collect(),
        return_type: func
            .return_type
            .as_ref()
            .map(|t| substitute_type_expr(t, subst)),
        contracts: func
            .contracts
            .iter()
            .map(|c| vex_parser::ContractClause {
                kind: c.kind,
                expr: substitute_expr(&c.expr, subst),
                span: c.span.clone(),
            })
            .collect(),
        body: substitute_block(&func.body, subst),
        span: func.span.clone(),
    }
}

/// ตาราง rewrite ของ call/generic literal; ใช้คู่กับ span ของ expression
pub(crate) struct Rewrites {
    pub(crate) calls: Vec<(Span, String)>,
    pub(crate) literals: Vec<(Span, String)>,
    /// unit enum variant `Shape.Unit` -> `EnumVariant`
    pub(crate) enum_units: Vec<(Span, String, String)>,
    /// tuple enum variant call `Shape.Circle(7)` -> `EnumVariant`
    pub(crate) enum_calls: Vec<(Span, String, String)>,
}

impl Rewrites {
    pub(crate) fn new() -> Self {
        Self {
            calls: Vec::new(),
            literals: Vec::new(),
            enum_units: Vec::new(),
            enum_calls: Vec::new(),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.calls.clear();
        self.literals.clear();
        self.enum_units.clear();
        self.enum_calls.clear();
    }
}

fn rewrite_expr(expr: Expr, rw: &Rewrites) -> Expr {
    if let ExprKind::GenericStructLit {
        fields,
        type_args: _,
        name: _,
    } = &expr.kind
    {
        if let Some((_, mangled)) = rw.literals.iter().find(|(s, _)| same_span(s, &expr.span)) {
            let fields = fields
                .iter()
                .map(|f| FieldInit {
                    name: f.name.clone(),
                    value: rewrite_expr(f.value.clone(), rw),
                    span: f.span.clone(),
                })
                .collect();
            return Expr {
                kind: ExprKind::StructLit {
                    name: mangled.clone(),
                    fields,
                },
                span: expr.span,
            };
        }
    }
    let kind = match expr.kind {
        ExprKind::Call { callee, args } => {
            if let Some((_, enum_name, variant)) = rw
                .enum_calls
                .iter()
                .find(|(s, _, _)| same_span(s, &expr.span))
            {
                ExprKind::EnumVariant {
                    enum_name: enum_name.clone(),
                    variant: variant.clone(),
                    args: args.into_iter().map(|a| rewrite_expr(a.expr, rw)).collect(),
                }
            } else {
                let callee = if let Some((_, mangled)) =
                    rw.calls.iter().find(|(s, _)| same_span(s, &expr.span))
                {
                    Box::new(Expr {
                        kind: ExprKind::Ident(mangled.clone()),
                        span: callee.span.clone(),
                    })
                } else {
                    Box::new(rewrite_expr(*callee, rw))
                };
                ExprKind::Call {
                    callee,
                    args: args
                        .into_iter()
                        .map(|a| CallArg {
                            mode: a.mode,
                            expr: rewrite_expr(a.expr, rw),
                            span: a.span,
                        })
                        .collect(),
                }
            }
        }
        ExprKind::Unary { op, operand } => ExprKind::Unary {
            op,
            operand: Box::new(rewrite_expr(*operand, rw)),
        },
        ExprKind::Binary { op, lhs, rhs } => ExprKind::Binary {
            op,
            lhs: Box::new(rewrite_expr(*lhs, rw)),
            rhs: Box::new(rewrite_expr(*rhs, rw)),
        },
        ExprKind::Dbg { expr: inner } => ExprKind::Dbg {
            expr: Box::new(rewrite_expr(*inner, rw)),
        },
        ExprKind::Field { base, name } => {
            if let Some((_, enum_name, variant)) = rw
                .enum_units
                .iter()
                .find(|(s, _, _)| same_span(s, &expr.span))
            {
                ExprKind::EnumVariant {
                    enum_name: enum_name.clone(),
                    variant: variant.clone(),
                    args: Vec::new(),
                }
            } else {
                ExprKind::Field {
                    base: Box::new(rewrite_expr(*base, rw)),
                    name,
                }
            }
        }
        ExprKind::Try { expr: inner } => ExprKind::Try {
            expr: Box::new(rewrite_expr(*inner, rw)),
        },
        ExprKind::Index { base, index } => ExprKind::Index {
            base: Box::new(rewrite_expr(*base, rw)),
            index: Box::new(rewrite_expr(*index, rw)),
        },
        ExprKind::StructLit { name, fields } => ExprKind::StructLit {
            name,
            fields: fields
                .into_iter()
                .map(|f| FieldInit {
                    name: f.name,
                    value: rewrite_expr(f.value, rw),
                    span: f.span,
                })
                .collect(),
        },
        ExprKind::UnsafeBlock(b) => ExprKind::UnsafeBlock(rewrite_block(b, rw)),
        ExprKind::GenericStructLit {
            name,
            type_args,
            fields,
        } => ExprKind::GenericStructLit {
            name,
            type_args,
            fields: fields
                .into_iter()
                .map(|f| FieldInit {
                    name: f.name,
                    value: rewrite_expr(f.value, rw),
                    span: f.span,
                })
                .collect(),
        },
        ExprKind::EnumVariant {
            enum_name,
            variant,
            args,
        } => ExprKind::EnumVariant {
            enum_name,
            variant,
            args: args.into_iter().map(|a| rewrite_expr(a, rw)).collect(),
        },
        ExprKind::PointerCast {
            target,
            expr: inner,
        } => ExprKind::PointerCast {
            target,
            expr: Box::new(rewrite_expr(*inner, rw)),
        },
        other => other,
    };
    Expr {
        kind,
        span: expr.span,
    }
}

fn rewrite_block(block: Block, rw: &Rewrites) -> Block {
    Block {
        stmts: block
            .stmts
            .into_iter()
            .map(|s| rewrite_stmt(s, rw))
            .collect(),
        span: block.span,
    }
}

fn rewrite_stmt(stmt: Stmt, rw: &Rewrites) -> Stmt {
    match stmt {
        Stmt::ShortVarDecl { name, value, span } => Stmt::ShortVarDecl {
            name,
            value: rewrite_expr(value, rw),
            span,
        },
        Stmt::VarDecl {
            name,
            ty,
            value,
            span,
        } => Stmt::VarDecl {
            name,
            ty,
            value: value.map(|v| rewrite_expr(v, rw)),
            span,
        },
        Stmt::Assign {
            target,
            value,
            span,
        } => Stmt::Assign {
            target: rewrite_expr(target, rw),
            value: rewrite_expr(value, rw),
            span,
        },
        Stmt::If(if_stmt) => Stmt::If(rewrite_if(if_stmt, rw)),
        Stmt::Match(mut m) => {
            m.scrutinee = rewrite_expr(m.scrutinee, rw);
            Stmt::Match(map_match_blocks(m, |b| rewrite_block(b, rw)))
        }
        Stmt::For(for_stmt) => Stmt::For(match for_stmt {
            ForStmt::Infinite { body, span } => ForStmt::Infinite {
                body: rewrite_block(body, rw),
                span,
            },
            ForStmt::While { cond, body, span } => ForStmt::While {
                cond: rewrite_expr(cond, rw),
                body: rewrite_block(body, rw),
                span,
            },
            ForStmt::Classic {
                init,
                cond,
                post,
                body,
                span,
            } => ForStmt::Classic {
                init: init.map(|s| Box::new(rewrite_stmt(*s, rw))),
                cond: cond.map(|c| rewrite_expr(c, rw)),
                post: post.map(|s| Box::new(rewrite_stmt(*s, rw))),
                body: rewrite_block(body, rw),
                span,
            },
        }),
        Stmt::Return { value, span } => Stmt::Return {
            value: value.map(|v| rewrite_expr(v, rw)),
            span,
        },
        Stmt::Unsafe { body, span } => Stmt::Unsafe {
            body: rewrite_block(body, rw),
            span,
        },
        Stmt::Arena {
            size,
            zero_on_free,
            body,
            span,
        } => Stmt::Arena {
            size: rewrite_expr(size, rw),
            zero_on_free,
            body: rewrite_block(body, rw),
            span,
        },
        Stmt::Defer { body, span } => Stmt::Defer {
            body: match body {
                DeferBody::Block(b) => DeferBody::Block(rewrite_block(b, rw)),
                DeferBody::Expr(e) => DeferBody::Expr(rewrite_expr(e, rw)),
            },
            span,
        },
        Stmt::ContractCheck { kind, cond, span } => Stmt::ContractCheck {
            kind,
            cond: rewrite_expr(cond, rw),
            span,
        },
        Stmt::Expr { expr, span } => Stmt::Expr {
            expr: rewrite_expr(expr, rw),
            span,
        },
        other => other,
    }
}

fn rewrite_if(if_stmt: IfStmt, rw: &Rewrites) -> IfStmt {
    IfStmt {
        cond: rewrite_expr(if_stmt.cond, rw),
        then_block: rewrite_block(if_stmt.then_block, rw),
        else_branch: if_stmt.else_branch.map(|b| match b {
            ElseBranch::If(nested) => ElseBranch::If(Box::new(rewrite_if(*nested, rw))),
            ElseBranch::Block(block) => ElseBranch::Block(rewrite_block(block, rw)),
        }),
        span: if_stmt.span,
    }
}

/// เขียน rewrite กลับเข้า FuncDecl หลัง typecheck แต่ละ specialization
pub(crate) fn apply_rewrites(mut func: FuncDecl, rw: &Rewrites) -> FuncDecl {
    func.contracts = func
        .contracts
        .into_iter()
        .map(|c| vex_parser::ContractClause {
            kind: c.kind,
            expr: rewrite_expr(c.expr, rw),
            span: c.span,
        })
        .collect();
    func.body = rewrite_block(func.body, rw);
    func
}

/// ฝัง runtime contract assertions (`D-018`): `requires` ที่ต้นฟังก์ชัน และ `ensures` ก่อน `return` ทุกจุด
pub(crate) fn inject_contracts(func: &FuncDecl) -> FuncDecl {
    if func.contracts.is_empty() {
        return func.clone();
    }
    let requires: Vec<(ContractKind, Expr, Span)> = func
        .contracts
        .iter()
        .filter(|c| c.kind == ContractKind::Requires)
        .map(|c| (c.kind, c.expr.clone(), c.span.clone()))
        .collect();
    let ensures: Vec<(ContractKind, Expr, Span)> = func
        .contracts
        .iter()
        .filter(|c| c.kind == ContractKind::Ensures)
        .map(|c| (c.kind, c.expr.clone(), c.span.clone()))
        .collect();
    let mut body = func.body.clone();
    for (kind, cond, span) in &requires {
        body.stmts.insert(
            0,
            Stmt::ContractCheck {
                kind: *kind,
                cond: cond.clone(),
                span: span.clone(),
            },
        );
    }
    body = inject_ensures_block(body, &ensures);
    let mut out = func.clone();
    out.body = body;
    out
}

fn inject_ensures_block(mut block: Block, ensures: &[(ContractKind, Expr, Span)]) -> Block {
    let mut stmts = Vec::with_capacity(block.stmts.len());
    for stmt in block.stmts {
        match stmt {
            Stmt::Return { value, span } => {
                for (kind, cond, cspan) in ensures {
                    stmts.push(Stmt::ContractCheck {
                        kind: *kind,
                        cond: cond.clone(),
                        span: cspan.clone(),
                    });
                }
                stmts.push(Stmt::Return { value, span });
            }
            Stmt::If(if_stmt) => {
                stmts.push(Stmt::If(IfStmt {
                    cond: if_stmt.cond,
                    then_block: inject_ensures_block(if_stmt.then_block, ensures),
                    else_branch: if_stmt.else_branch.map(|b| match b {
                        ElseBranch::If(n) => ElseBranch::If(Box::new(IfStmt {
                            cond: n.cond,
                            then_block: inject_ensures_block(n.then_block, ensures),
                            else_branch: n.else_branch.map(|eb| match eb {
                                ElseBranch::If(nn) => ElseBranch::If(Box::new(IfStmt {
                                    cond: nn.cond,
                                    then_block: inject_ensures_block(nn.then_block, ensures),
                                    else_branch: nn.else_branch,
                                    span: nn.span,
                                })),
                                ElseBranch::Block(b) => {
                                    ElseBranch::Block(inject_ensures_block(b, ensures))
                                }
                            }),
                            span: n.span,
                        })),
                        ElseBranch::Block(b) => ElseBranch::Block(inject_ensures_block(b, ensures)),
                    }),
                    span: if_stmt.span,
                }));
            }
            Stmt::Match(m) => stmts.push(Stmt::Match(map_match_blocks(m, |b| {
                inject_ensures_block(b, ensures)
            }))),
            Stmt::For(for_stmt) => {
                let transformed = match for_stmt {
                    ForStmt::Infinite { body, span } => ForStmt::Infinite {
                        body: inject_ensures_block(body, ensures),
                        span,
                    },
                    ForStmt::While { cond, body, span } => ForStmt::While {
                        cond,
                        body: inject_ensures_block(body, ensures),
                        span,
                    },
                    ForStmt::Classic {
                        init,
                        cond,
                        post,
                        body,
                        span,
                    } => ForStmt::Classic {
                        init,
                        cond,
                        post,
                        body: inject_ensures_block(body, ensures),
                        span,
                    },
                };
                stmts.push(Stmt::For(transformed));
            }
            Stmt::Unsafe { body, span } => stmts.push(Stmt::Unsafe {
                body: inject_ensures_block(body, ensures),
                span,
            }),
            Stmt::Arena {
                size,
                zero_on_free,
                body,
                span,
            } => stmts.push(Stmt::Arena {
                size,
                zero_on_free,
                body: inject_ensures_block(body, ensures),
                span,
            }),
            Stmt::Defer { body, span } => stmts.push(Stmt::Defer {
                body: match body {
                    DeferBody::Block(b) => DeferBody::Block(inject_ensures_block(b, ensures)),
                    DeferBody::Expr(e) => DeferBody::Expr(e),
                },
                span,
            }),
            other => stmts.push(other),
        }
    }
    block.stmts = stmts;
    block
}
