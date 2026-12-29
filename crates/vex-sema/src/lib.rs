#![forbid(unsafe_code)]
//! Type Checker + กฎความปลอดภัยตัวเลข, immutability, `unsafe`/`extern "C"` และ `dbg(...)`
//!
//! [`TypedAst`] เป็นชนิดที่สร้างได้ทางเดียวผ่าน [`check`] หรือ [`check_with_options`] เท่านั้น (`P8`)

mod ownership;
mod types;

pub use types::{BuildProfile, CheckOptions, CheckedProgram, FieldInfo, FuncSig, StructInfo, Type};

use std::collections::{BTreeMap, BTreeSet};
use vex_diag::{Diagnostic, Severity, Span, SuggestedEdit};
use vex_parser::{
    Ast, BinaryOp, Block, CallArg, DeferBody, ElseBranch, Expr, ExprKind, ExternBlock, ForStmt,
    FuncDecl, IfStmt, ParamMode, Stmt, StructDecl, TopDecl, TypeExpr, TypeKind, UnaryOp, Unchecked,
};

/// ชื่อ alias ที่ชัดเจนสำหรับ AST ซึ่งผ่านทั้ง Type-Check และ Ownership/Exclusivity (`D-013`)
pub type OwnedAst = TypedAst;

/// สถานะกลางแบบ private ระหว่าง Stage 1 (Type Check) และ Stage 2 (Ownership & Exclusivity)
///
/// ไม่มีโค้ดภายนอก `vex-sema` สร้างหรือข้ามไปยัง `TypedAst` ได้ (`P8`)
pub(crate) struct TypeCheckedAst {
    pub(crate) ast: Ast<Unchecked>,
    pub(crate) program: CheckedProgram,
}

/// AST ที่ผ่านการตรวจจาก `vex-sema` แล้วเท่านั้น
///
/// ฟิลด์ภายในเป็น private เพื่อป้องกันไม่ให้ crate อื่นสร้างหรือแก้ไขหลังตรวจเสร็จ (`P8`)
///
/// ```compile_fail
/// use vex_diag::Span;
/// use vex_parser::Ast;
/// use vex_sema::TypedAst;
///
/// let _forged = TypedAst {
///     ast: Ast::new_unchecked("billing", Span::point("billing.vex", 1, 1, 0)),
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedAst {
    ast: Ast<Unchecked>,
    program: CheckedProgram,
}

impl TypedAst {
    #[must_use]
    pub fn package(&self) -> &str {
        self.ast.package()
    }

    #[must_use]
    pub fn span(&self) -> &Span {
        self.ast.span()
    }

    #[must_use]
    pub fn ast(&self) -> &Ast<Unchecked> {
        &self.ast
    }

    #[must_use]
    pub fn structs(&self) -> &BTreeMap<String, StructInfo> {
        self.program.structs()
    }

    #[must_use]
    pub fn functions(&self) -> &BTreeMap<String, FuncSig> {
        self.program.functions()
    }

    #[must_use]
    pub const fn profile(&self) -> BuildProfile {
        self.program.profile()
    }
}

/// ตรวจสอบ AST ด้วยโปรไฟล์ `Dev` แล้วเลื่อนสถานะเป็น [`TypedAst`] เมื่อผ่านทุกกฎ (fail-closed ตาม P1)
pub fn check(ast: Ast<Unchecked>) -> Result<TypedAst, Vec<Diagnostic>> {
    check_with_options(ast, CheckOptions::dev())
}

/// ตรวจสอบ AST ตามตัวเลือก `options` (Stage 1: Type Check → Stage 2: Ownership & Exclusivity)
pub fn check_with_options(
    ast: Ast<Unchecked>,
    options: CheckOptions,
) -> Result<TypedAst, Vec<Diagnostic>> {
    let typechecked = typecheck(ast, options)?;
    ownership::verify_ownership(typechecked)
}

/// ลบ diagnostic ที่ซ้ำกันทุกฟิลด์หลัก (คงลำดับเดิม) เพื่อป้องกันรายงานซ้ำจากการไล่ตรวจหลายเส้นทาง
pub(crate) fn dedupe_diagnostics(diags: &mut Vec<Diagnostic>) {
    let mut seen = Vec::with_capacity(diags.len());
    diags.retain(|d| {
        let key = (
            d.code,
            d.kind,
            d.severity,
            d.span.clone(),
            d.message_en.clone(),
        );
        if seen.contains(&key) {
            false
        } else {
            seen.push(key);
            true
        }
    });
}

/// Stage 1 (private): ตรวจชนิดข้อมูล, immutability, `unsafe`, `defer`, `Result`/`?` และ `dbg(...)`
fn typecheck(
    ast: Ast<Unchecked>,
    options: CheckOptions,
) -> Result<TypeCheckedAst, Vec<Diagnostic>> {
    if ast.package().trim().is_empty() {
        return Err(vec![Diagnostic {
            code: "E0200",
            kind: "missing_package_name",
            severity: Severity::Error,
            span: Some(ast.package_span().clone()),
            message_en: "source file must declare a non-empty package name".to_string(),
            message_th: "ไฟล์ซอร์สโค้ดต้องประกาศชื่อ package ที่ไม่ว่าง".to_string(),
            suggested_edits: Vec::new(),
        }]);
    }

    let mut checker = Checker::new(options);
    checker.pass1_collect_decls(ast.decls());
    checker.check_recursive_structs();
    checker.pass2_check_bodies(ast.decls());

    if checker.diagnostics.is_empty() {
        let program = CheckedProgram::new(checker.structs, checker.functions, options.profile);
        Ok(TypeCheckedAst { ast, program })
    } else {
        dedupe_diagnostics(&mut checker.diagnostics);
        Err(checker.diagnostics)
    }
}

/// ข้อมูลตัวแปรใน lexical scope ปัจจุบัน
#[derive(Debug, Clone)]
struct VarBinding {
    ty: Type,
    mutable: bool,
    /// เก็บตำแหน่งประกาศ `:=` เพื่อแนบ `suggested_edits` เปลี่ยนเป็น `var` เมื่อเกิด `E0205`
    short_decl_span: Option<Span>,
    /// ระบุว่าเป็นพารามิเตอร์ของฟังก์ชัน (ใช้ปรับข้อความ `E0205` ไม่ให้อ้าง `:=` และแนะนำ `inout`)
    is_param: bool,
    param_span: Option<Span>,
}

/// สถานะภายในของตัวตรวจ semantic แบบ 2-pass
struct Checker {
    options: CheckOptions,
    structs: BTreeMap<String, StructInfo>,
    functions: BTreeMap<String, FuncSig>,
    scopes: Vec<BTreeMap<String, VarBinding>>,
    loop_depth: usize,
    defer_depth: usize,
    unsafe_depth: usize,
    arena_depth: usize,
    current_ret: Type,
    diagnostics: Vec<Diagnostic>,
}

impl Checker {
    fn new(options: CheckOptions) -> Self {
        Self {
            options,
            structs: BTreeMap::new(),
            functions: BTreeMap::new(),
            scopes: Vec::new(),
            loop_depth: 0,
            defer_depth: 0,
            unsafe_depth: 0,
            arena_depth: 0,
            current_ret: Type::Void,
            diagnostics: Vec::new(),
        }
    }

    fn emit(
        &mut self,
        code: &'static str,
        kind: &'static str,
        span: Span,
        message_en: impl Into<String>,
        message_th: impl Into<String>,
    ) {
        self.diagnostics.push(Diagnostic {
            code,
            kind,
            severity: Severity::Error,
            span: Some(span),
            message_en: message_en.into(),
            message_th: message_th.into(),
            suggested_edits: Vec::new(),
        });
    }

    fn emit_invalid_defer_control_flow(&mut self, span: Span, kw: &str) {
        let edit = SuggestedEdit {
            span: span.clone(),
            replacement: String::new(),
            description: format!("ย้ายคำสั่ง `{kw}` ออกไปนอกบล็อก `defer {{ ... }}`"),
        };
        self.emit_with_edits(
            "E0213",
            "invalid_defer_control_flow",
            span,
            format!("`{kw}` cannot escape a `defer` block"),
            format!("ห้ามใช้ `{kw}` ข้ามออกจากบล็อก `defer`"),
            vec![edit],
        );
    }

    fn emit_unsafe_required(
        &mut self,
        span: Span,
        snippet: String,
        message_en: impl Into<String>,
        message_th: impl Into<String>,
    ) {
        let edit = SuggestedEdit {
            span: span.clone(),
            replacement: format!("unsafe {{ {snippet} }}"),
            description: "ครอบคำสั่งนี้ด้วยบล็อก `unsafe { ... }`".to_string(),
        };
        self.emit_with_edits(
            "E0210",
            "unsafe_required",
            span,
            message_en,
            message_th,
            vec![edit],
        );
    }

    fn root_ident_name(expr: &Expr) -> Option<&str> {
        match &expr.kind {
            ExprKind::Ident(name) => Some(name.as_str()),
            ExprKind::Field { base, .. } => Self::root_ident_name(base),
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => Self::root_ident_name(operand),
            _ => None,
        }
    }

    fn deref_snippet(operand: &Expr) -> String {
        match &operand.kind {
            ExprKind::Ident(name) => format!("*{name}"),
            _ => "*...".to_string(),
        }
    }

    fn emit_with_edits(
        &mut self,
        code: &'static str,
        kind: &'static str,
        span: Span,
        message_en: impl Into<String>,
        message_th: impl Into<String>,
        suggested_edits: Vec<SuggestedEdit>,
    ) {
        self.diagnostics.push(Diagnostic {
            code,
            kind,
            severity: Severity::Error,
            span: Some(span),
            message_en: message_en.into(),
            message_th: message_th.into(),
            suggested_edits,
        });
    }

    /// Pass 1: เก็บชื่อ `struct`, resolve ฟิลด์ และเก็บ signature ของ `func` / `extern "C"`
    fn pass1_collect_decls(&mut self, decls: &[TopDecl]) {
        // รอบแรกเก็บเฉพาะชื่อ struct ก่อนเพื่อให้ฟิลด์อ้างถึง struct ที่ประกาศทีหลังได้
        for decl in decls {
            if let TopDecl::Struct(st) = decl {
                if Type::from_primitive_name(&st.name).is_some() {
                    self.emit(
                        "E0201",
                        "shadow_primitive_type",
                        st.name_span.clone(),
                        format!("struct name `{}` cannot shadow a primitive type", st.name),
                        format!("ชื่อ struct `{}` ซ้ำกับชนิดพื้นฐานของภาษาไม่ได้", st.name),
                    );
                    continue;
                }
                if self.structs.contains_key(&st.name) {
                    self.emit(
                        "E0201",
                        "duplicate_struct",
                        st.name_span.clone(),
                        format!("duplicate struct declaration `{}`", st.name),
                        format!("พบการประกาศ struct `{}` ซ้ำ", st.name),
                    );
                    continue;
                }
                self.structs.insert(
                    st.name.clone(),
                    StructInfo {
                        name: st.name.clone(),
                        is_pub: st.is_pub,
                        fields: Vec::new(),
                        span: st.span.clone(),
                    },
                );
            }
        }

        // รอบสอง resolve ฟิลด์ของ struct และ signature ของฟังก์ชัน
        for decl in decls {
            match decl {
                TopDecl::Struct(st) => self.resolve_struct_fields(st),
                TopDecl::Func(func) => self.register_func_sig(func),
                TopDecl::Extern(ext) => self.register_extern_block(ext),
            }
        }
    }

    fn resolve_struct_fields(&mut self, st: &StructDecl) {
        let mut seen = BTreeSet::new();
        let mut fields = Vec::new();
        for field in &st.fields {
            if !seen.insert(field.name.clone()) {
                self.emit(
                    "E0201",
                    "duplicate_field",
                    field.span.clone(),
                    format!("duplicate field `{}` in struct `{}`", field.name, st.name),
                    format!("พบฟิลด์ `{}` ซ้ำใน struct `{}`", field.name, st.name),
                );
                continue;
            }
            if let Some(ty) = self.resolve_type_expr(&field.ty) {
                if ty == Type::Void {
                    self.emit(
                        "E0202",
                        "invalid_field_type",
                        field.ty.span.clone(),
                        "struct field cannot have type `void`",
                        "ฟิลด์ของ struct ใช้ชนิด `void` ไม่ได้",
                    );
                } else {
                    fields.push(FieldInfo {
                        name: field.name.clone(),
                        ty,
                        is_pub: field.is_pub,
                        span: field.ty.span.clone(),
                    });
                }
            }
        }
        if let Some(info) = self.structs.get_mut(&st.name) {
            info.fields = fields;
        }
    }

    fn register_func_sig(&mut self, func: &FuncDecl) {
        if self.functions.contains_key(&func.name) {
            self.emit(
                "E0201",
                "duplicate_function",
                func.name_span.clone(),
                format!("duplicate function declaration `{}`", func.name),
                format!("พบการประกาศฟังก์ชัน `{}` ซ้ำ", func.name),
            );
            return;
        }
        let mut params = Vec::new();
        let mut param_modes = Vec::new();
        let mut seen_params = BTreeSet::new();
        for p in &func.params {
            if !seen_params.insert(p.name.clone()) {
                self.emit(
                    "E0201",
                    "duplicate_parameter",
                    p.span.clone(),
                    format!(
                        "duplicate parameter `{}` in function `{}`",
                        p.name, func.name
                    ),
                    format!("พบพารามิเตอร์ `{}` ซ้ำในฟังก์ชัน `{}`", p.name, func.name),
                );
                continue;
            }
            if let Some(ty) = self.resolve_type_expr(&p.ty) {
                if ty == Type::Void {
                    self.emit(
                        "E0202",
                        "invalid_param_type",
                        p.ty.span.clone(),
                        "function parameter cannot have type `void`",
                        "พารามิเตอร์ของฟังก์ชันใช้ชนิด `void` ไม่ได้",
                    );
                } else {
                    params.push(ty);
                    param_modes.push(p.mode);
                }
            }
        }
        let ret = match &func.return_type {
            Some(rt) => self.resolve_type_expr(rt).unwrap_or(Type::Void),
            None => Type::Void,
        };
        self.functions.insert(
            func.name.clone(),
            FuncSig {
                name: func.name.clone(),
                params,
                param_modes,
                ret,
                is_extern: false,
                is_variadic: false,
                span: func.span.clone(),
            },
        );
    }

    fn register_extern_block(&mut self, ext: &ExternBlock) {
        if ext.abi != "C" {
            self.emit(
                "E0211",
                "unsupported_extern_abi",
                ext.abi_span.clone(),
                format!(
                    "unsupported extern ABI `\"{}\"` (only `\"C\"` is supported)",
                    ext.abi
                ),
                format!("ไม่รองรับ extern ABI `\"{}\"` (รองรับเฉพาะ `\"C\"`)", ext.abi),
            );
            return;
        }
        for efn in &ext.fns {
            if self.functions.contains_key(&efn.name) {
                self.emit(
                    "E0201",
                    "duplicate_function",
                    efn.name_span.clone(),
                    format!("duplicate function declaration `{}`", efn.name),
                    format!("พบการประกาศฟังก์ชัน `{}` ซ้ำ", efn.name),
                );
                continue;
            }
            let mut params = Vec::new();
            for p in &efn.params {
                if let Some(ty) = self.resolve_type_expr(&p.ty) {
                    params.push(ty);
                }
            }
            let ret = match &efn.return_type {
                Some(rt) => self.resolve_type_expr(rt).unwrap_or(Type::Void),
                None => Type::Void,
            };
            let param_modes = vec![ParamMode::Let; params.len()];
            self.functions.insert(
                efn.name.clone(),
                FuncSig {
                    name: efn.name.clone(),
                    params,
                    param_modes,
                    ret,
                    is_extern: true,
                    is_variadic: efn.is_variadic,
                    span: efn.span.clone(),
                },
            );
        }
    }

    fn resolve_type_expr(&mut self, ty_expr: &TypeExpr) -> Option<Type> {
        match &ty_expr.kind {
            TypeKind::Named(name) => {
                if name == "testing.T" {
                    Some(Type::TestingT)
                } else if let Some(prim) = Type::from_primitive_name(name) {
                    Some(prim)
                } else if self.structs.contains_key(name) {
                    Some(Type::Struct(name.clone()))
                } else {
                    self.emit(
                        "E0201",
                        "unknown_type",
                        ty_expr.span.clone(),
                        format!("unknown type `{name}`"),
                        format!("ไม่รู้จักชนิดข้อมูล `{name}`"),
                    );
                    None
                }
            }
            TypeKind::ConstPtr(inner) => self
                .resolve_type_expr(inner)
                .map(|t| Type::ConstPtr(Box::new(t))),
            TypeKind::MutPtr(inner) => self
                .resolve_type_expr(inner)
                .map(|t| Type::MutPtr(Box::new(t))),
            TypeKind::Slice(elem) => self
                .resolve_type_expr(elem)
                .map(|t| Type::Slice(Box::new(t))),
            TypeKind::Result { ok, err } => {
                let ok_ty = self.resolve_type_expr(ok)?;
                let err_ty = self.resolve_type_expr(err)?;
                if err_ty == Type::Void {
                    self.emit(
                        "E0202",
                        "invalid_result_error_type",
                        err.span.clone(),
                        "`Result[T, E]` error type `E` cannot be `void`",
                        "ชนิดข้อผิดพลาด `E` ใน `Result[T, E]` เป็น `void` ไม่ได้",
                    );
                }
                Some(Type::Result {
                    ok: Box::new(ok_ty),
                    err: Box::new(err_ty),
                })
            }
            TypeKind::SlotMap(elem) => self
                .resolve_type_expr(elem)
                .map(|t| Type::SlotMap(Box::new(t))),
            TypeKind::Handle(elem) => self
                .resolve_type_expr(elem)
                .map(|t| Type::Handle(Box::new(t))),
        }
    }

    /// ตรวจจับวงจร value recursion ของ struct (เช่น `type A struct { a A }`) โดยไม่รวม pointer
    fn check_recursive_structs(&mut self) {
        let names: Vec<String> = self.structs.keys().cloned().collect();
        let mut color: BTreeMap<String, u8> = BTreeMap::new(); // 0=ยังไม่เยี่ยม, 1=กำลังเยี่ยม, 2=เสร็จ
        for name in names {
            if color.get(&name).copied().unwrap_or(0) == 0 {
                self.dfs_struct_cycle(&name, &mut color);
            }
        }
    }

    fn dfs_struct_cycle(&mut self, name: &str, color: &mut BTreeMap<String, u8>) {
        color.insert(name.to_string(), 1);
        let deps: Vec<(String, Span)> = self
            .structs
            .get(name)
            .map(|info| {
                let mut out = Vec::new();
                for field in &info.fields {
                    Self::collect_value_struct_deps(&field.ty, &field.span, &mut out);
                }
                out
            })
            .unwrap_or_default();

        for (target, span) in deps {
            match color.get(&target).copied().unwrap_or(0) {
                1 => {
                    self.emit(
                        "E0202",
                        "recursive_struct",
                        span,
                        format!(
                            "recursive struct `{name}` has infinite size (use pointer indirection)"
                        ),
                        format!("struct `{name}` อ้างถึงตัวเองโดยตรงทำให้ขนาดไม่สิ้นสุด (ใช้ pointer แทน)"),
                    );
                }
                0 => self.dfs_struct_cycle(&target, color),
                _ => {}
            }
        }
        color.insert(name.to_string(), 2);
    }

    fn collect_value_struct_deps(ty: &Type, span: &Span, out: &mut Vec<(String, Span)>) {
        match ty {
            Type::Struct(target) => out.push((target.clone(), span.clone())),
            Type::Result { ok, err } => {
                Self::collect_value_struct_deps(ok, span, out);
                Self::collect_value_struct_deps(err, span, out);
            }
            _ => {}
        }
    }

    /// Pass 2: ตรวจเนื้อหาของทุกฟังก์ชันในไฟล์
    fn pass2_check_bodies(&mut self, decls: &[TopDecl]) {
        for decl in decls {
            if let TopDecl::Func(func) = decl {
                self.check_func_body(func);
            }
        }
    }

    fn check_func_body(&mut self, func: &FuncDecl) {
        let Some(sig) = self.functions.get(&func.name).cloned() else {
            return;
        };
        self.scopes.clear();
        self.push_scope();
        self.loop_depth = 0;
        self.defer_depth = 0;
        self.unsafe_depth = 0;
        self.arena_depth = 0;
        self.current_ret = sig.ret.clone();

        for (param_ast, param_ty) in func.params.iter().zip(sig.params.iter()) {
            // พารามิเตอร์ `inout` แก้ไขค่าได้ภายในฟังก์ชัน ส่วน `let` / `move` เป็น immutable โดยค่าเริ่มต้น
            let is_mutable = param_ast.mode == ParamMode::Inout;
            self.bind_param(
                param_ast.name.clone(),
                param_ty.clone(),
                is_mutable,
                param_ast.span.clone(),
            );
        }

        let returns = self.check_block(&func.body, false);
        if self.current_ret != Type::Void && !returns {
            self.emit(
                "E0203",
                "missing_return",
                func.name_span.clone(),
                format!(
                    "function `{}` must return `{}` on all control-flow paths",
                    func.name,
                    self.current_ret.display_name()
                ),
                format!(
                    "ฟังก์ชัน `{}` ต้องคืนค่าชนิด `{}` ครบทุกเส้นทาง",
                    func.name,
                    self.current_ret.display_name()
                ),
            );
        }
        self.pop_scope();
    }

    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    fn pop_scope(&mut self) {
        let _ = self.scopes.pop();
    }

    fn bind_var(&mut self, name: String, ty: Type, mutable: bool) {
        self.bind_var_with_span(name, ty, mutable, None);
    }

    fn bind_param(&mut self, name: String, ty: Type, mutable: bool, param_span: Span) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name,
                VarBinding {
                    ty,
                    mutable,
                    short_decl_span: None,
                    is_param: true,
                    param_span: Some(param_span),
                },
            );
        }
    }

    fn bind_var_with_span(
        &mut self,
        name: String,
        ty: Type,
        mutable: bool,
        short_decl_span: Option<Span>,
    ) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name,
                VarBinding {
                    ty,
                    mutable,
                    short_decl_span,
                    is_param: false,
                    param_span: None,
                },
            );
        }
    }

    fn lookup_var(&self, name: &str) -> Option<&VarBinding> {
        for scope in self.scopes.iter().rev() {
            if let Some(binding) = scope.get(name) {
                return Some(binding);
            }
        }
        None
    }

    /// ตรวจ block และคืน `true` หากมี definite return บนทุกเส้นทางภายใน block นี้
    fn check_block(&mut self, block: &Block, create_scope: bool) -> bool {
        if create_scope {
            self.push_scope();
        }
        let mut definite_return = false;
        for stmt in &block.stmts {
            if self.check_stmt(stmt) {
                definite_return = true;
            }
        }
        if create_scope {
            self.pop_scope();
        }
        definite_return
    }

    fn check_stmt(&mut self, stmt: &Stmt) -> bool {
        match stmt {
            Stmt::ShortVarDecl { name, value, span } => {
                if self
                    .scopes
                    .last()
                    .is_some_and(|scope| scope.contains_key(name))
                {
                    self.emit(
                        "E0201",
                        "redeclared_variable",
                        span.clone(),
                        format!("variable `{name}` is already declared in this scope"),
                        format!("ตัวแปร `{name}` ถูกประกาศไปแล้วในขอบเขตนี้"),
                    );
                }
                if let Some(ty) = self.check_expr(value, None) {
                    if ty == Type::Void {
                        self.emit(
                            "E0202",
                            "void_value",
                            value.span.clone(),
                            "cannot bind a `void` expression to a variable",
                            "ไม่สามารถผูกค่านิพจน์ชนิด `void` ให้กับตัวแปรได้",
                        );
                    } else if name != "_" {
                        self.bind_var_with_span(name.clone(), ty, false, Some(span.clone()));
                    }
                }
                false
            }
            Stmt::VarDecl {
                name,
                ty,
                value,
                span,
            } => {
                if name != "_"
                    && self
                        .scopes
                        .last()
                        .is_some_and(|scope| scope.contains_key(name))
                {
                    self.emit(
                        "E0201",
                        "redeclared_variable",
                        span.clone(),
                        format!("variable `{name}` is already declared in this scope"),
                        format!("ตัวแปร `{name}` ถูกประกาศไปแล้วในขอบเขตนี้"),
                    );
                }
                let declared_ty = ty.as_ref().and_then(|t| self.resolve_type_expr(t));
                let Some(val_expr) = value else {
                    self.emit(
                        "E0206",
                        "uninitialized_variable",
                        span.clone(),
                        format!("variable `{name}` must be initialized at declaration"),
                        format!("ตัวแปร `{name}` ต้องกำหนดค่าเริ่มต้นตอนประกาศ"),
                    );
                    if name != "_"
                        && let Some(dt) = declared_ty
                    {
                        self.bind_var(name.clone(), dt, true);
                    }
                    return false;
                };
                if let Some(dt) = &declared_ty {
                    if *dt == Type::Void {
                        self.emit(
                            "E0202",
                            "void_value",
                            span.clone(),
                            "variable cannot have type `void`",
                            "ตัวแปรใช้ชนิด `void` ไม่ได้",
                        );
                        return false;
                    }
                    let _ = self.check_expr(val_expr, Some(dt));
                    if name != "_" {
                        self.bind_var(name.clone(), dt.clone(), true);
                    }
                } else if let Some(inferred) = self.check_expr(val_expr, None) {
                    if inferred == Type::Void {
                        self.emit(
                            "E0202",
                            "void_value",
                            val_expr.span.clone(),
                            "cannot bind a `void` expression to a variable",
                            "ไม่สามารถผูกค่านิพจน์ชนิด `void` ให้กับตัวแปรได้",
                        );
                    } else if name != "_" {
                        self.bind_var(name.clone(), inferred, true);
                    }
                }
                false
            }
            Stmt::Assign { target, value, .. } => {
                // รองรับการทิ้งค่าด้วย `_ = expr`
                if matches!(&target.kind, ExprKind::Ident(n) if n == "_") {
                    let _ = self.check_expr(value, None);
                    return false;
                }
                if let Some(target_ty) = self.check_assign_target(target) {
                    let _ = self.check_expr(value, Some(&target_ty));
                } else {
                    let _ = self.check_expr(value, None);
                }
                false
            }
            Stmt::If(if_stmt) => self.check_if_stmt(if_stmt),
            Stmt::For(for_stmt) => {
                self.check_for_stmt(for_stmt);
                false
            }
            Stmt::Return { value, span } => {
                if self.defer_depth > 0 {
                    self.emit_invalid_defer_control_flow(span.clone(), "return");
                    if let Some(expr) = value {
                        let expected = self.current_ret.clone();
                        let _ = self.check_expr(expr, Some(&expected));
                    }
                    return false;
                }
                let expected = self.current_ret.clone();
                match (value, expected) {
                    (None, Type::Void) => {}
                    (None, exp) => {
                        self.emit(
                            "E0203",
                            "invalid_return",
                            span.clone(),
                            format!("missing return value of type `{}`", exp.display_name()),
                            format!("ต้องคืนค่าชนิด `{}`", exp.display_name()),
                        );
                    }
                    (Some(expr), Type::Void) => {
                        let _ = self.check_expr(expr, None);
                        self.emit(
                            "E0203",
                            "invalid_return",
                            expr.span.clone(),
                            "void function must not return a value",
                            "ฟังก์ชันชนิด `void` ต้องไม่คืนค่า",
                        );
                    }
                    (Some(expr), exp) => {
                        if let Some(actual) = self.check_expr(expr, Some(&exp))
                            && actual != exp
                        {
                            self.emit_type_mismatch(expr, &exp, &actual);
                        }
                    }
                }
                true
            }
            Stmt::Break { span } => {
                if self.defer_depth > 0 && self.loop_depth == 0 {
                    self.emit_invalid_defer_control_flow(span.clone(), "break");
                } else if self.loop_depth == 0 {
                    self.emit(
                        "E0207",
                        "break_outside_loop",
                        span.clone(),
                        "`break` cannot be used outside a `for` loop",
                        "ใช้ `break` นอกลูป `for` ไม่ได้",
                    );
                }
                false
            }
            Stmt::Continue { span } => {
                if self.defer_depth > 0 && self.loop_depth == 0 {
                    self.emit_invalid_defer_control_flow(span.clone(), "continue");
                } else if self.loop_depth == 0 {
                    self.emit(
                        "E0207",
                        "continue_outside_loop",
                        span.clone(),
                        "`continue` cannot be used outside a `for` loop",
                        "ใช้ `continue` นอกลูป `for` ไม่ได้",
                    );
                }
                false
            }
            Stmt::Unsafe { body, .. } => {
                self.unsafe_depth += 1;
                let returns = self.check_block(body, true);
                self.unsafe_depth -= 1;
                returns
            }
            Stmt::Arena { size, body, .. } => {
                let _ = self.check_expr(size, Some(&Type::Usize));
                self.arena_depth += 1;
                let returns = self.check_block(body, true);
                self.arena_depth -= 1;
                returns
            }
            Stmt::Defer { body, .. } => {
                let prev_loop_depth = self.loop_depth;
                self.loop_depth = 0;
                self.defer_depth += 1;
                match body {
                    DeferBody::Block(block) => {
                        let _ = self.check_block(block, true);
                    }
                    DeferBody::Expr(expr) => {
                        let _ = self.check_expr(expr, None);
                    }
                }
                self.defer_depth -= 1;
                self.loop_depth = prev_loop_depth;
                false
            }
            Stmt::Expr { expr, .. } => {
                let _ = self.check_expr(expr, None);
                false
            }
        }
    }

    /// ตรวจชนิดและความสามารถในการแก้ไข (mutability) ของ place expression เป็นแหล่งความจริงเดียว
    /// ใช้ร่วมกันทั้ง `check_assign_target` และ `UnaryOp::AddrOf` เพื่อกัน const→mut laundering
    fn check_place(&mut self, expr: &Expr) -> Option<(Type, bool)> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let Some(binding) = self.lookup_var(name).cloned() else {
                    self.emit(
                        "E0201",
                        "unknown_identifier",
                        expr.span.clone(),
                        format!("unknown variable `{name}`"),
                        format!("ไม่รู้จักตัวแปร `{name}`"),
                    );
                    return None;
                };
                Some((binding.ty, binding.mutable))
            }
            ExprKind::Field { base, name } => {
                let (base_ty, base_mut) = self.check_place(base)?;
                let (field_ty, field_mut) = match base_ty {
                    Type::Str => match name.as_str() {
                        "ptr" => (Type::ConstPtr(Box::new(Type::U8)), false),
                        "len" => (Type::Usize, false),
                        _ => {
                            self.emit(
                                "E0201",
                                "unknown_field",
                                expr.span.clone(),
                                format!("type `str` has no field `{name}`"),
                                format!("ชนิด `str` ไม่มีฟิลด์ `{name}`"),
                            );
                            return None;
                        }
                    },
                    Type::Struct(sname) => {
                        let Some(ty) = self
                            .structs
                            .get(&sname)
                            .and_then(|info| info.fields.iter().find(|f| f.name == *name))
                            .map(|f| f.ty.clone())
                        else {
                            self.emit(
                                "E0201",
                                "unknown_field",
                                expr.span.clone(),
                                format!("struct `{sname}` has no field `{name}`"),
                                format!("struct `{sname}` ไม่มีฟิลด์ `{name}`"),
                            );
                            return None;
                        };
                        (ty, base_mut)
                    }
                    other => {
                        self.emit(
                            "E0201",
                            "unknown_field",
                            expr.span.clone(),
                            format!("type `{}` has no field `{name}`", other.display_name()),
                            format!("ชนิด `{}` ไม่มีฟิลด์ `{name}`", other.display_name()),
                        );
                        return None;
                    }
                };
                Some((field_ty, field_mut))
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                if self.unsafe_depth == 0 {
                    let snippet = Self::deref_snippet(operand);
                    self.emit_unsafe_required(
                        expr.span.clone(),
                        snippet,
                        "dereferencing a raw pointer requires an `unsafe` block",
                        "การ dereference raw pointer ต้องอยู่ภายในบล็อก `unsafe { ... }`",
                    );
                }
                match self.check_expr(operand, None)? {
                    Type::MutPtr(inner) => Some((*inner, true)),
                    Type::ConstPtr(inner) => Some((*inner, false)),
                    other => {
                        self.emit(
                            "E0202",
                            "invalid_deref",
                            operand.span.clone(),
                            format!(
                                "cannot dereference non-pointer type `{}`",
                                other.display_name()
                            ),
                            format!(
                                "ไม่สามารถ dereference ชนิดที่ไม่ใช่ pointer (`{}`)",
                                other.display_name()
                            ),
                        );
                        None
                    }
                }
            }
            ExprKind::Index { base, index } => {
                let (base_ty, _) = self.check_place(base)?;
                let _ = self.check_expr(index, Some(&Type::Usize));
                match base_ty {
                    Type::Slice(elem) => Some((*elem, true)),
                    other => {
                        self.emit(
                            "E0202",
                            "invalid_index",
                            base.span.clone(),
                            format!("cannot index non-slice type `{}`", other.display_name()),
                            format!("ไม่สามารถ index ชนิดที่ไม่ใช่ slice (`{}`)", other.display_name()),
                        );
                        None
                    }
                }
            }
            _ => {
                let ty = self.check_expr(expr, None)?;
                Some((ty, false))
            }
        }
    }

    fn check_assign_target(&mut self, target: &Expr) -> Option<Type> {
        let is_supported_place = matches!(
            target.kind,
            ExprKind::Ident(_)
                | ExprKind::Field { .. }
                | ExprKind::Index { .. }
                | ExprKind::Unary {
                    op: UnaryOp::Deref,
                    ..
                }
        );
        if !is_supported_place {
            self.emit(
                "E0205",
                "assign_to_immutable",
                target.span.clone(),
                "target is not assignable",
                "เป้าหมายนี้ไม่สามารถกำหนดค่าได้",
            );
            return None;
        }

        let (ty, mutable) = self.check_place(target)?;
        if !mutable {
            let root_binding = Self::root_ident_name(target)
                .and_then(|root| self.lookup_var(root).cloned().map(|b| (root, b)));
            let (en, th) = match &target.kind {
                ExprKind::Ident(name) => {
                    if root_binding.as_ref().is_some_and(|(_, b)| b.is_param) {
                        (
                            format!(
                                "cannot assign to immutable parameter `{name}` (declare as `inout` to mutate)"
                            ),
                            format!(
                                "ไม่สามารถกำหนดค่าใหม่ให้พารามิเตอร์ immutable `{name}` (ประกาศเป็น `inout` หากต้องการแก้ไข)"
                            ),
                        )
                    } else {
                        (
                            format!(
                                "cannot assign to immutable variable `{name}` (declared with `:=`)"
                            ),
                            format!(
                                "ไม่สามารถกำหนดค่าใหม่ให้ตัวแปร immutable `{name}` (ประกาศด้วย `:=`)"
                            ),
                        )
                    }
                }
                ExprKind::Field { name, .. } => (
                    format!(
                        "cannot mutate field `{name}` on an immutable value or `*const` pointer"
                    ),
                    format!("ไม่สามารถแก้ไขฟิลด์ `{name}` บนค่าที่เปลี่ยนแปลงไม่ได้ (immutable หรือ `*const`)"),
                ),
                _ => (
                    "cannot assign through a `*const` pointer".to_string(),
                    "ไม่สามารถกำหนดค่าผ่าน `*const` pointer ได้".to_string(),
                ),
            };
            let edits = match root_binding {
                Some((root, binding))
                    if matches!(&binding.ty, Type::ConstPtr(_)) && binding.is_param =>
                {
                    let inner_name = match &binding.ty {
                        Type::ConstPtr(inner) => inner.display_name(),
                        other => other.display_name(),
                    };
                    let p_span = binding.param_span.unwrap_or_else(|| target.span.clone());
                    vec![SuggestedEdit {
                        span: p_span,
                        replacement: format!("{root} *mut {inner_name}"),
                        description: format!(
                            "เปลี่ยนชนิดพารามิเตอร์ `{root}` จาก `*const` เป็น `*mut` เพื่อให้แก้ไขค่าผ่าน pointer ได้"
                        ),
                    }]
                }
                Some((_, binding)) if matches!(&binding.ty, Type::ConstPtr(_)) => {
                    vec![SuggestedEdit {
                        span: target.span.clone(),
                        replacement: "/* use *mut pointer instead of *const */".to_string(),
                        description:
                            "เปลี่ยนชนิด pointer ต้นทางจาก `*const` เป็น `*mut` หากต้องการแก้ไขค่าผ่าน pointer"
                                .to_string(),
                    }]
                }
                Some((root, binding)) if binding.short_decl_span.is_some() => {
                    let decl_span = binding
                        .short_decl_span
                        .unwrap_or_else(|| target.span.clone());
                    vec![SuggestedEdit {
                        span: decl_span,
                        replacement: format!("var {root} = ..."),
                        description: format!(
                            "เปลี่ยนการประกาศ `{root}` จาก `:=` เป็น `var` เพื่อให้แก้ไขค่าได้"
                        ),
                    }]
                }
                Some((root, binding)) if binding.is_param => {
                    let p_span = binding.param_span.unwrap_or_else(|| target.span.clone());
                    vec![SuggestedEdit {
                        span: p_span,
                        replacement: format!("inout {root} {}", binding.ty.display_name()),
                        description: format!("เปลี่ยนพารามิเตอร์ `{root}` เป็น `inout` เพื่อให้แก้ไขค่าได้"),
                    }]
                }
                _ => vec![SuggestedEdit {
                    span: target.span.clone(),
                    replacement: "/* use *mut pointer instead of *const */".to_string(),
                    description:
                        "เปลี่ยนชนิด pointer ต้นทางจาก `*const` เป็น `*mut` หากต้องการแก้ไขค่าผ่าน pointer"
                            .to_string(),
                }],
            };
            self.emit_with_edits(
                "E0205",
                "assign_to_immutable",
                target.span.clone(),
                en,
                th,
                edits,
            );
            return None;
        }
        Some(ty)
    }

    fn check_if_stmt(&mut self, if_stmt: &IfStmt) -> bool {
        if let Some(cond_ty) = self.check_expr(&if_stmt.cond, Some(&Type::Bool))
            && cond_ty != Type::Bool
        {
            self.emit_type_mismatch(&if_stmt.cond, &Type::Bool, &cond_ty);
        }
        let then_returns = self.check_block(&if_stmt.then_block, true);
        let else_returns = match &if_stmt.else_branch {
            Some(ElseBranch::If(nested)) => self.check_if_stmt(nested),
            Some(ElseBranch::Block(block)) => self.check_block(block, true),
            None => false,
        };
        then_returns && else_returns
    }

    fn check_for_stmt(&mut self, for_stmt: &ForStmt) {
        match for_stmt {
            ForStmt::Infinite { body, .. } => {
                self.loop_depth += 1;
                let _ = self.check_block(body, true);
                self.loop_depth -= 1;
            }
            ForStmt::While { cond, body, .. } => {
                if let Some(cond_ty) = self.check_expr(cond, Some(&Type::Bool))
                    && cond_ty != Type::Bool
                {
                    self.emit_type_mismatch(cond, &Type::Bool, &cond_ty);
                }
                self.loop_depth += 1;
                let _ = self.check_block(body, true);
                self.loop_depth -= 1;
            }
            ForStmt::Classic {
                init,
                cond,
                post,
                body,
                ..
            } => {
                self.push_scope();
                if let Some(init_stmt) = init {
                    let _ = self.check_stmt(init_stmt);
                }
                if let Some(cond_expr) = cond
                    && let Some(cond_ty) = self.check_expr(cond_expr, Some(&Type::Bool))
                    && cond_ty != Type::Bool
                {
                    self.emit_type_mismatch(cond_expr, &Type::Bool, &cond_ty);
                }
                if let Some(post_stmt) = post {
                    let _ = self.check_stmt(post_stmt);
                }
                self.loop_depth += 1;
                // แยก scope ของ body ออกจาก init/post ของ for เพื่อกัน shadow เงียบ
                let _ = self.check_block(body, true);
                self.loop_depth -= 1;
                self.pop_scope();
            }
        }
    }

    fn is_untyped_literal(expr: &Expr) -> bool {
        matches!(
            expr.kind,
            ExprKind::IntLit(_) | ExprKind::UnitLit { .. } | ExprKind::FloatLit(_)
        )
    }

    /// ตรวจชนิดของนิพจน์ พร้อม contextual typing สำหรับ literal และแจ้งเตือนเมื่อมี implicit cast
    fn check_expr(&mut self, expr: &Expr, expected: Option<&Type>) -> Option<Type> {
        let actual = match &expr.kind {
            ExprKind::IntLit(v) => {
                let target = match expected {
                    Some(t) if t.is_int() => t.clone(),
                    _ => Type::I64,
                };
                if !target.fits_u64_literal(*v) {
                    self.emit(
                        "E0202",
                        "literal_out_of_range",
                        expr.span.clone(),
                        format!(
                            "integer literal `{v}` does not fit in `{}`",
                            target.display_name()
                        ),
                        format!("ค่าจำนวนเต็ม `{v}` เกินช่วงของชนิด `{}`", target.display_name()),
                    );
                    return None;
                }
                target
            }
            ExprKind::UnitLit { value, .. } => {
                let target = match expected {
                    Some(t) if t.is_int() => t.clone(),
                    _ => Type::Usize,
                };
                if !target.fits_u64_literal(*value) {
                    self.emit(
                        "E0202",
                        "literal_out_of_range",
                        expr.span.clone(),
                        format!(
                            "unit literal `{value}` does not fit in `{}`",
                            target.display_name()
                        ),
                        format!("ค่าหน่วย `{value}` เกินช่วงของชนิด `{}`", target.display_name()),
                    );
                    return None;
                }
                target
            }
            ExprKind::FloatLit(_) => match expected {
                Some(Type::F32) => Type::F32,
                _ => Type::F64,
            },
            ExprKind::StrLit(_) => Type::Str,
            ExprKind::BoolLit(_) => Type::Bool,
            ExprKind::Ident(name) => {
                let Some(binding) = self.lookup_var(name) else {
                    self.emit(
                        "E0201",
                        "unknown_identifier",
                        expr.span.clone(),
                        format!("unknown identifier `{name}`"),
                        format!("ไม่รู้จักตัวแปรหรือชื่อ `{name}`"),
                    );
                    return None;
                };
                binding.ty.clone()
            }
            ExprKind::Unary { op, operand } => {
                self.check_unary(*op, operand, expected, &expr.span)?
            }
            ExprKind::Binary { op, lhs, rhs } => {
                self.check_binary(*op, lhs, rhs, expected, &expr.span)?
            }
            ExprKind::Call { callee, args } => {
                self.check_call(callee, args, expected, &expr.span)?
            }
            ExprKind::Dbg { expr: inner } => {
                if self.options.profile == BuildProfile::Release {
                    self.emit(
                        "E0220",
                        "dbg_forbidden_in_release",
                        expr.span.clone(),
                        "`dbg(...)` is forbidden in `--release` builds",
                        "ห้ามใช้ `dbg(...)` ในโหมด `--release`",
                    );
                    let _ = self.check_expr(inner, None);
                    return None;
                }
                let ty = self.check_expr(inner, expected)?;
                if ty == Type::Void {
                    self.emit(
                        "E0202",
                        "void_value",
                        inner.span.clone(),
                        "`dbg(...)` cannot wrap a `void` expression",
                        "`dbg(...)` ไม่สามารถครอบนิพจน์ชนิด `void` ได้",
                    );
                    return None;
                }
                ty
            }
            ExprKind::Field { base, name } => self.check_field_type(base, name, &expr.span)?,
            ExprKind::Try { expr: inner } => {
                if self.defer_depth > 0 {
                    self.emit_invalid_defer_control_flow(expr.span.clone(), "?");
                    let _ = self.check_expr(inner, None);
                    return None;
                }
                let inner_ty = self.check_expr(inner, None)?;
                let Type::Result { ok, err } = inner_ty else {
                    self.emit(
                        "E0202",
                        "invalid_try_operand",
                        inner.span.clone(),
                        format!(
                            "`?` can only be applied to `Result[T, E]`, found `{}`",
                            inner_ty.display_name()
                        ),
                        format!(
                            "ตัวดำเนินการ `?` ใช้ได้กับ `Result[T, E]` เท่านั้น (พบ `{}`)",
                            inner_ty.display_name()
                        ),
                    );
                    return None;
                };
                match self.current_ret.clone() {
                    Type::Result { err: ret_err, .. } if *err == *ret_err => *ok,
                    Type::Result { err: ret_err, .. } => {
                        self.emit(
                            "E0202",
                            "type_mismatch",
                            expr.span.clone(),
                            format!(
                                "`?` error type mismatch: function returns `{}`, found `{}`",
                                ret_err.display_name(),
                                err.display_name()
                            ),
                            format!(
                                "ชนิดข้อผิดพลาดของ `?` ไม่ตรงกัน: ฟังก์ชันคืน `{}` แต่พบ `{}`",
                                ret_err.display_name(),
                                err.display_name()
                            ),
                        );
                        return None;
                    }
                    other => {
                        self.emit(
                            "E0202",
                            "invalid_try_context",
                            expr.span.clone(),
                            format!(
                                "`?` requires enclosing function to return `Result[_, {}]`, found `{}`",
                                err.display_name(),
                                other.display_name()
                            ),
                            format!(
                                "การใช้ `?` ต้องอยู่ในฟังก์ชันที่คืน `Result[_, {}]` (พบ `{}`)",
                                err.display_name(),
                                other.display_name()
                            ),
                        );
                        return None;
                    }
                }
            }
            ExprKind::Index { base, index } => {
                let base_ty = self.check_expr(base, None)?;
                let _ = self.check_expr(index, Some(&Type::Usize));
                match base_ty {
                    Type::Slice(elem) => *elem,
                    // อ่านไบต์จาก `str` แบบ read-only ได้ (`s[i]` -> `u8`) แต่แก้ค่าไม่ได้
                    Type::Str => Type::U8,
                    other => {
                        self.emit(
                            "E0202",
                            "invalid_index",
                            base.span.clone(),
                            format!(
                                "cannot index type `{}` (expected slice or `str`)",
                                other.display_name()
                            ),
                            format!(
                                "ไม่สามารถ index ชนิด `{}` (รองรับเฉพาะ slice และ `str`)",
                                other.display_name()
                            ),
                        );
                        return None;
                    }
                }
            }
            ExprKind::StructLit { name, fields } => {
                self.check_struct_lit(name, fields, &expr.span)?
            }
            ExprKind::UnsafeBlock(block) => {
                self.unsafe_depth += 1;
                let ty = self.check_unsafe_expr_block(block, expected);
                self.unsafe_depth -= 1;
                ty?
            }
        };

        if let Some(exp) = expected
            && &actual != exp
        {
            self.emit_type_mismatch(expr, exp, &actual);
            return None;
        }
        Some(actual)
    }

    fn check_unsafe_expr_block(&mut self, block: &Block, expected: Option<&Type>) -> Option<Type> {
        self.push_scope();
        let mut last_ty = Some(Type::Void);
        let last_idx = block.stmts.len().saturating_sub(1);
        for (idx, stmt) in block.stmts.iter().enumerate() {
            if idx == last_idx
                && let Stmt::Expr { expr, .. } = stmt
            {
                // ส่ง expected ต่อให้นิพจน์สุดท้าย และไม่แปลง error เป็น Void เพื่อลด cascading diagnostics
                last_ty = self.check_expr(expr, expected);
            } else {
                let _ = self.check_stmt(stmt);
            }
        }
        self.pop_scope();
        last_ty
    }

    fn check_unary(
        &mut self,
        op: UnaryOp,
        operand: &Expr,
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<Type> {
        match op {
            UnaryOp::Neg => {
                // รองรับ `-128` สำหรับ `i8` โดยตรวจขอบเขตแบบ signed MIN
                if let ExprKind::IntLit(mag) = operand.kind {
                    let target = match expected {
                        Some(t) if t.is_signed_int() => t.clone(),
                        _ => Type::I64,
                    };
                    if !target.fits_neg_u64_literal(mag) {
                        self.emit(
                            "E0202",
                            "literal_out_of_range",
                            span.clone(),
                            format!(
                                "negative literal `-{mag}` does not fit in `{}`",
                                target.display_name()
                            ),
                            format!("ค่าติดลบ `-{mag}` เกินช่วงของชนิด `{}`", target.display_name()),
                        );
                        return None;
                    }
                    return Some(target);
                }
                let ty = self.check_expr(operand, expected)?;
                if ty.is_signed_int() || ty.is_float() {
                    Some(ty)
                } else {
                    self.emit(
                        "E0202",
                        "invalid_unary_op",
                        span.clone(),
                        format!(
                            "unary `-` requires signed integer or float, found `{}`",
                            ty.display_name()
                        ),
                        format!(
                            "ตัวดำเนินการ `-` ใช้ได้กับ signed int หรือ float เท่านั้น (พบ `{}`)",
                            ty.display_name()
                        ),
                    );
                    None
                }
            }
            UnaryOp::Not => {
                let ty = self.check_expr(operand, Some(&Type::Bool))?;
                if ty == Type::Bool {
                    Some(Type::Bool)
                } else {
                    self.emit_type_mismatch(operand, &Type::Bool, &ty);
                    None
                }
            }
            UnaryOp::Deref => {
                if self.unsafe_depth == 0 {
                    let snippet = Self::deref_snippet(operand);
                    self.emit_unsafe_required(
                        span.clone(),
                        snippet,
                        "dereferencing a raw pointer requires an `unsafe` block",
                        "การ dereference raw pointer ต้องอยู่ภายในบล็อก `unsafe { ... }`",
                    );
                }
                match self.check_expr(operand, None)? {
                    Type::ConstPtr(inner) | Type::MutPtr(inner) => Some(*inner),
                    other => {
                        self.emit(
                            "E0202",
                            "invalid_deref",
                            operand.span.clone(),
                            format!(
                                "cannot dereference non-pointer type `{}`",
                                other.display_name()
                            ),
                            format!(
                                "ไม่สามารถ dereference ชนิดที่ไม่ใช่ pointer (`{}`)",
                                other.display_name()
                            ),
                        );
                        None
                    }
                }
            }
            UnaryOp::AddrOf => {
                let (inner, mutable) = self.check_place(operand)?;
                if mutable {
                    Some(Type::MutPtr(Box::new(inner)))
                } else {
                    Some(Type::ConstPtr(Box::new(inner)))
                }
            }
        }
    }

    fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<Type> {
        // สำหรับตัวดำเนินการตรรกะทั้งสองข้างต้องเป็น bool
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let l = self.check_expr(lhs, Some(&Type::Bool));
            let r = self.check_expr(rhs, Some(&Type::Bool));
            return if l == Some(Type::Bool) && r == Some(Type::Bool) {
                Some(Type::Bool)
            } else {
                None
            };
        }

        // แยก operand hint ออกจาก expected ของผลลัพธ์ (เช่น comparison คืน bool แต่ operand เป็นตัวเลข)
        let operand_hint = if op.is_comparison() { None } else { expected };

        // ห้าม implicit numeric conversion: อนุมานชนิดให้ untyped literal จาก sibling ที่มีชนิดชัดเจนเท่านั้น
        let (lty, rty) = if operand_hint.is_none()
            && Self::is_untyped_literal(lhs)
            && !Self::is_untyped_literal(rhs)
        {
            let r = self.check_expr(rhs, None)?;
            let l = self.check_expr(lhs, Some(&r))?;
            (l, r)
        } else {
            let l = self.check_expr(lhs, operand_hint)?;
            let r = self.check_expr(rhs, Some(&l))?;
            (l, r)
        };

        if lty != rty {
            self.emit_type_mismatch(rhs, &lty, &rty);
            return None;
        }

        match op {
            BinaryOp::Eq | BinaryOp::Ne => Some(Type::Bool),
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                if lty.is_numeric() {
                    Some(Type::Bool)
                } else {
                    self.emit(
                        "E0202",
                        "invalid_binary_op",
                        span.clone(),
                        format!(
                            "ordering comparison requires numeric type, found `{}`",
                            lty.display_name()
                        ),
                        format!(
                            "การเปรียบเทียบลำดับต้องใช้ชนิดตัวเลข (พบ `{}`)",
                            lty.display_name()
                        ),
                    );
                    None
                }
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                if lty.is_numeric() {
                    Some(lty)
                } else {
                    self.emit(
                        "E0202",
                        "invalid_binary_op",
                        span.clone(),
                        format!(
                            "arithmetic operator requires numeric type, found `{}`",
                            lty.display_name()
                        ),
                        format!("ตัวดำเนินการคำนวณต้องใช้ชนิดตัวเลข (พบ `{}`)", lty.display_name()),
                    );
                    None
                }
            }
            BinaryOp::Rem
            | BinaryOp::AddWrap
            | BinaryOp::SubWrap
            | BinaryOp::MulWrap
            | BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Shl
            | BinaryOp::Shr => {
                if lty.is_int() {
                    Some(lty)
                } else {
                    self.emit(
                        "E0202",
                        "invalid_binary_op",
                        span.clone(),
                        format!(
                            "operator requires integer type, found `{}`",
                            lty.display_name()
                        ),
                        format!("ตัวดำเนินการนี้ต้องใช้ชนิดจำนวนเต็ม (พบ `{}`)", lty.display_name()),
                    );
                    None
                }
            }
            BinaryOp::And | BinaryOp::Or => Some(Type::Bool),
        }
    }

    fn check_call(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<Type> {
        // Method calls บนชนิด built-in `SlotMap[T]` (`Insert`, `Remove`, `Get`, `Len`)
        if let ExprKind::Field { base, name } = &callee.kind {
            return self.check_slotmap_method(base, name, args, span);
        }

        let ExprKind::Ident(name) = &callee.kind else {
            self.emit(
                "E0201",
                "unsupported_callee",
                callee.span.clone(),
                "callee must be a function name or primitive type conversion",
                "ผู้ถูกเรียกต้องเป็นชื่อฟังก์ชันหรือการแปลงชนิดพื้นฐาน",
            );
            return None;
        };

        // built-in constructor `slotmap_new(cap)` สำหรับ `SlotMap[T]` (ใช้ contextual typing)
        if name == "slotmap_new" {
            let Some(Type::SlotMap(_)) = expected else {
                self.emit(
                    "E0202",
                    "missing_slotmap_context",
                    span.clone(),
                    "`slotmap_new(...)` requires a known `SlotMap[T]` type from context",
                    "`slotmap_new(...)` ต้องมีชนิด `SlotMap[T]` ที่ชัดเจนจากบริบท",
                );
                return None;
            };
            if args.len() != 1 {
                self.emit(
                    "E0202",
                    "wrong_arity",
                    span.clone(),
                    format!(
                        "`slotmap_new(...)` expects 1 argument, found {}",
                        args.len()
                    ),
                    format!("`slotmap_new(...)` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                );
                return None;
            }
            let _ = self.check_expr(&args[0].expr, Some(&Type::Usize));
            return expected.cloned();
        }

        // built-in intrinsics ของ `@arena`: `arena_alloc(len)` และ `arena_str(s)`
        if matches!(name.as_str(), "arena_alloc" | "arena_str") {
            if self.arena_depth == 0 {
                self.emit(
                    "E0202",
                    "arena_required",
                    span.clone(),
                    format!(
                        "`{name}(...)` can only be called inside an `@arena(...) {{ ... }}` block"
                    ),
                    format!("เรียก `{name}(...)` ได้เฉพาะภายในบล็อก `@arena(...) {{ ... }}` เท่านั้น"),
                );
                return None;
            }
            if args.len() != 1 {
                self.emit(
                    "E0202",
                    "wrong_arity",
                    span.clone(),
                    format!("`{name}(...)` expects 1 argument, found {}", args.len()),
                    format!("`{name}(...)` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                );
                return None;
            }
            if name == "arena_alloc" {
                let Some(Type::Slice(_)) = expected else {
                    self.emit(
                        "E0202",
                        "missing_slice_context",
                        span.clone(),
                        "`arena_alloc(...)` requires a known `[]T` slice type from context",
                        "`arena_alloc(...)` ต้องมีชนิด slice `[]T` ที่ชัดเจนจากบริบท",
                    );
                    return None;
                };
                let _ = self.check_expr(&args[0].expr, Some(&Type::Usize));
                return expected.cloned();
            }
            let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
            return Some(Type::Str);
        }

        // built-in constructor `Ok(...)` / `Err(...)` ของ `Result[T, E]` (ใช้ contextual typing)
        if matches!(name.as_str(), "Ok" | "Err") {
            let is_ok = name == "Ok";
            let Some(Type::Result { ok, err }) = expected else {
                self.emit(
                    "E0202",
                    "missing_result_context",
                    span.clone(),
                    format!("`{name}(...)` requires a known `Result[T, E]` type from context"),
                    format!("`{name}(...)` ต้องมีชนิด `Result[T, E]` ที่ชัดเจนจากบริบท"),
                );
                return None;
            };
            let target = if is_ok { ok } else { err };
            if is_ok && **target == Type::Void && args.is_empty() {
                return expected.cloned();
            }
            if args.len() != 1 {
                self.emit(
                    "E0202",
                    "wrong_arity",
                    span.clone(),
                    format!(
                        "`{name}(...)` expects {} argument(s), found {}",
                        if **target == Type::Void { 0 } else { 1 },
                        args.len()
                    ),
                    format!(
                        "`{name}(...)` ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                        if **target == Type::Void { 0 } else { 1 },
                        args.len()
                    ),
                );
                return None;
            }
            let _ = self.check_expr(&args[0].expr, Some(target));
            return expected.cloned();
        }

        // กรณี explicit cast เช่น `u64(x)`
        if let Some(target_ty) = Type::from_primitive_name(name) {
            if args.len() != 1 {
                self.emit(
                    "E0202",
                    "invalid_cast_arity",
                    span.clone(),
                    format!("type conversion `{name}(...)` requires exactly 1 argument"),
                    format!("การแปลงชนิด `{name}(...)` ต้องรับอาร์กิวเมนต์ 1 ตัวพอดี"),
                );
                return None;
            }
            let src_ty = self.check_expr(&args[0].expr, None)?;
            if !Type::can_explicitly_cast(&src_ty, &target_ty) {
                self.emit(
                    "E0202",
                    "invalid_cast",
                    span.clone(),
                    format!(
                        "cannot convert `{}` to `{}`",
                        src_ty.display_name(),
                        target_ty.display_name()
                    ),
                    format!(
                        "ไม่สามารถแปลงชนิด `{}` เป็น `{}` ได้",
                        src_ty.display_name(),
                        target_ty.display_name()
                    ),
                );
                return None;
            }
            return Some(target_ty);
        }

        let Some(sig) = self.functions.get(name).cloned() else {
            self.emit(
                "E0201",
                "unknown_function",
                callee.span.clone(),
                format!("unknown function `{name}`"),
                format!("ไม่รู้จักฟังก์ชัน `{name}`"),
            );
            return None;
        };

        if sig.is_extern && self.unsafe_depth == 0 {
            self.emit_unsafe_required(
                span.clone(),
                format!("{name}(...)"),
                format!("calling extern function `{name}` requires an `unsafe` block"),
                format!("การเรียกฟังก์ชัน extern `{name}` ต้องอยู่ภายในบล็อก `unsafe {{ ... }}`"),
            );
        }

        let arity_ok = if sig.is_variadic {
            args.len() >= sig.params.len()
        } else {
            args.len() == sig.params.len()
        };
        if !arity_ok {
            self.emit(
                "E0202",
                "wrong_arity",
                span.clone(),
                format!(
                    "function `{name}` expects {} argument(s), found {}",
                    sig.params.len(),
                    args.len()
                ),
                format!(
                    "ฟังก์ชัน `{name}` ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                    sig.params.len(),
                    args.len()
                ),
            );
            return None;
        }

        for (idx, arg) in args.iter().enumerate() {
            if let Some(expected_ty) = sig.params.get(idx) {
                let param_mode = sig.param_modes.get(idx).copied().unwrap_or(ParamMode::Let);
                // อาร์กิวเมนต์ `inout` ต้องเป็น mutable place (ป้องกัน *const laundering และการแก้ไข `:=`)
                if !sig.is_extern && arg.mode == ParamMode::Inout && param_mode == ParamMode::Inout
                {
                    if let Some(actual_ty) = self.check_assign_target(&arg.expr)
                        && &actual_ty != expected_ty
                    {
                        self.emit_type_mismatch(&arg.expr, expected_ty, &actual_ty);
                    }
                    continue;
                }
                // อนุญาต string literal -> `*const u8` เมื่อเรียกฟังก์ชัน `extern "C"` (เช่น puts/printf)
                let is_c_str_bridge = sig.is_extern
                    && matches!(arg.expr.kind, ExprKind::StrLit(_))
                    && matches!(expected_ty, Type::ConstPtr(inner) if **inner == Type::U8);
                if !is_c_str_bridge {
                    let _ = self.check_expr(&arg.expr, Some(expected_ty));
                }
            } else {
                let _ = self.check_expr(&arg.expr, None);
            }
        }

        Some(sig.ret)
    }

    fn check_field_type(&mut self, base: &Expr, field_name: &str, span: &Span) -> Option<Type> {
        let base_ty = self.check_expr(base, None)?;
        match base_ty {
            Type::Str => match field_name {
                "ptr" => Some(Type::ConstPtr(Box::new(Type::U8))),
                "len" => Some(Type::Usize),
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_field",
                        span.clone(),
                        format!("type `str` has no field `{field_name}`"),
                        format!("ชนิด `str` ไม่มีฟิลด์ `{field_name}`"),
                    );
                    None
                }
            },
            Type::Slice(elem) => match field_name {
                "ptr" => Some(Type::ConstPtr(elem)),
                "len" => Some(Type::Usize),
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_field",
                        span.clone(),
                        format!("slice type has no field `{field_name}`"),
                        format!("ชนิด slice ไม่มีฟิลด์ `{field_name}`"),
                    );
                    None
                }
            },
            Type::Result { .. } => match field_name {
                "is_ok" | "is_err" => Some(Type::Bool),
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_field",
                        span.clone(),
                        format!("type `Result` has no field `{field_name}`"),
                        format!("ชนิด `Result` ไม่มีฟิลด์ `{field_name}`"),
                    );
                    None
                }
            },
            Type::Handle(_) => match field_name {
                "index" | "generation" => Some(Type::U32),
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_field",
                        span.clone(),
                        format!("type `Handle` has no field `{field_name}`"),
                        format!("ชนิด `Handle` ไม่มีฟิลด์ `{field_name}`"),
                    );
                    None
                }
            },
            Type::Struct(sname) => {
                let field_ty = self
                    .structs
                    .get(&sname)
                    .and_then(|info| info.fields.iter().find(|f| f.name == field_name))
                    .map(|f| f.ty.clone());
                if field_ty.is_none() {
                    self.emit(
                        "E0201",
                        "unknown_field",
                        span.clone(),
                        format!("struct `{sname}` has no field `{field_name}`"),
                        format!("struct `{sname}` ไม่มีฟิลด์ `{field_name}`"),
                    );
                }
                field_ty
            }
            other => {
                self.emit(
                    "E0201",
                    "unknown_field",
                    span.clone(),
                    format!(
                        "type `{}` has no field `{field_name}`",
                        other.display_name()
                    ),
                    format!("ชนิด `{}` ไม่มีฟิลด์ `{field_name}`", other.display_name()),
                );
                None
            }
        }
    }

    fn check_slotmap_method(
        &mut self,
        base: &Expr,
        method: &str,
        args: &[CallArg],
        span: &Span,
    ) -> Option<Type> {
        let is_mut_method = matches!(method, "Insert" | "Remove" | "Fail" | "Assert");
        let base_ty = if is_mut_method {
            self.check_assign_target(base)?
        } else {
            self.check_expr(base, None)?
        };
        if base_ty == Type::TestingT {
            return match method {
                "Fail" => {
                    if args.len() != 1 {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`testing.T.Fail` expects 1 argument, found {}", args.len()),
                            format!("`testing.T.Fail` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                    Some(Type::Void)
                }
                "Assert" => {
                    if args.len() != 2 {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!(
                                "`testing.T.Assert` expects 2 arguments, found {}",
                                args.len()
                            ),
                            format!("`testing.T.Assert` ต้องการ 2 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let _ = self.check_expr(&args[0].expr, Some(&Type::Bool));
                    let _ = self.check_expr(&args[1].expr, Some(&Type::Str));
                    Some(Type::Void)
                }
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_method",
                        span.clone(),
                        format!("`testing.T` has no method `{method}`"),
                        format!("`testing.T` ไม่มีเมธอด `{method}`"),
                    );
                    None
                }
            };
        }
        let Type::SlotMap(elem) = base_ty else {
            self.emit(
                "E0201",
                "unsupported_callee",
                base.span.clone(),
                format!(
                    "type `{}` has no callable method `{method}`",
                    base_ty.display_name()
                ),
                format!("ชนิด `{}` ไม่มีเมธอด `{method}`", base_ty.display_name()),
            );
            return None;
        };

        match method {
            "Insert" => {
                if args.len() != 1 {
                    self.emit(
                        "E0202",
                        "wrong_arity",
                        span.clone(),
                        format!("`SlotMap.Insert` expects 1 argument, found {}", args.len()),
                        format!("`SlotMap.Insert` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                    );
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&elem));
                Some(Type::Handle(elem))
            }
            "Remove" => {
                if args.len() != 1 {
                    self.emit(
                        "E0202",
                        "wrong_arity",
                        span.clone(),
                        format!("`SlotMap.Remove` expects 1 argument, found {}", args.len()),
                        format!("`SlotMap.Remove` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                    );
                    return None;
                }
                let expected_h = Type::Handle(elem);
                let _ = self.check_expr(&args[0].expr, Some(&expected_h));
                Some(Type::Bool)
            }
            "Get" => {
                if args.len() != 1 {
                    self.emit(
                        "E0202",
                        "wrong_arity",
                        span.clone(),
                        format!("`SlotMap.Get` expects 1 argument, found {}", args.len()),
                        format!("`SlotMap.Get` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                    );
                    return None;
                }
                let expected_h = Type::Handle(elem.clone());
                let _ = self.check_expr(&args[0].expr, Some(&expected_h));
                Some(Type::Result {
                    ok: elem,
                    err: Box::new(Type::Str),
                })
            }
            "Len" => {
                if !args.is_empty() {
                    self.emit(
                        "E0202",
                        "wrong_arity",
                        span.clone(),
                        format!("`SlotMap.Len` expects 0 arguments, found {}", args.len()),
                        format!("`SlotMap.Len` ไม่รับอาร์กิวเมนต์ แต่พบ {}", args.len()),
                    );
                    return None;
                }
                Some(Type::Usize)
            }
            _ => {
                self.emit(
                    "E0201",
                    "unknown_method",
                    span.clone(),
                    format!("`SlotMap` has no method `{method}`"),
                    format!("`SlotMap` ไม่มีเมธอด `{method}`"),
                );
                None
            }
        }
    }

    fn check_struct_lit(
        &mut self,
        name: &str,
        inits: &[vex_parser::FieldInit],
        span: &Span,
    ) -> Option<Type> {
        let Some(info) = self.structs.get(name).cloned() else {
            self.emit(
                "E0201",
                "unknown_type",
                span.clone(),
                format!("unknown struct `{name}`"),
                format!("ไม่รู้จัก struct `{name}`"),
            );
            return None;
        };

        let mut seen = BTreeSet::new();
        for init in inits {
            if !seen.insert(init.name.clone()) {
                self.emit(
                    "E0201",
                    "duplicate_field",
                    init.span.clone(),
                    format!("duplicate field `{}` in `{name}` literal", init.name),
                    format!("กำหนดฟิลด์ `{}` ซ้ำใน struct literal `{name}`", init.name),
                );
                continue;
            }
            let Some(field_info) = info.fields.iter().find(|f| f.name == init.name) else {
                self.emit(
                    "E0201",
                    "unknown_field",
                    init.span.clone(),
                    format!("struct `{name}` has no field `{}`", init.name),
                    format!("struct `{name}` ไม่มีฟิลด์ `{}`", init.name),
                );
                let _ = self.check_expr(&init.value, None);
                continue;
            };
            let _ = self.check_expr(&init.value, Some(&field_info.ty));
        }

        for field_info in &info.fields {
            if !seen.contains(&field_info.name) {
                let close_span = Span {
                    file: span.file.clone(),
                    line: span.line,
                    col: span.col,
                    byte_start: span.byte_end.saturating_sub(1),
                    byte_end: span.byte_end,
                };
                let prefix = if inits.is_empty() { " " } else { ", " };
                let edit = SuggestedEdit {
                    span: close_span,
                    replacement: format!(
                        "{prefix}{}: <{}> }}",
                        field_info.name,
                        field_info.ty.display_name()
                    ),
                    description: format!(
                        "เพิ่มฟิลด์ `{}` ชนิด `{}` ใน `{name}`",
                        field_info.name,
                        field_info.ty.display_name()
                    ),
                };
                self.emit_with_edits(
                    "E0206",
                    "missing_field",
                    span.clone(),
                    format!("missing field `{}` in `{name}` literal", field_info.name),
                    format!(
                        "ยังไม่ได้กำหนดค่าฟิลด์ `{}` ใน struct literal `{name}`",
                        field_info.name
                    ),
                    vec![edit],
                );
            }
        }

        Some(Type::Struct(name.to_string()))
    }

    /// รายงาน `E0202` พร้อมแนบ `suggested_edits` เมื่อเป็นกรณี implicit numeric conversion
    fn emit_type_mismatch(&mut self, expr: &Expr, expected: &Type, actual: &Type) {
        let mut edits = Vec::new();
        if expected.is_numeric()
            && actual.is_numeric()
            && Type::can_explicitly_cast(actual, expected)
        {
            let inner = match &expr.kind {
                ExprKind::Ident(name) => name.clone(),
                _ => "...".to_string(),
            };
            let replacement = format!("{}({inner})", expected.display_name());
            edits.push(SuggestedEdit {
                span: expr.span.clone(),
                replacement,
                description: format!(
                    "แปลงชนิดเป็น `{}` อย่างชัดเจน (Vex ไม่อนุญาต implicit conversion)",
                    expected.display_name()
                ),
            });
        }
        self.emit_with_edits(
            "E0202",
            "type_mismatch",
            expr.span.clone(),
            format!(
                "type mismatch: expected `{}`, found `{}`",
                expected.display_name(),
                actual.display_name()
            ),
            format!(
                "ชนิดข้อมูลไม่ตรงกัน: คาดว่าจะได้ `{}` แต่พบ `{}`",
                expected.display_name(),
                actual.display_name()
            ),
            edits,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vex_lexer::tokenize;
    use vex_parser::parse;

    fn check_src(src: &str, options: CheckOptions) -> Result<TypedAst, Vec<Diagnostic>> {
        let tokens = tokenize("test.vex", src).unwrap();
        let ast = parse("test.vex", &tokens).unwrap();
        check_with_options(ast, options)
    }

    fn error_codes(src: &str, options: CheckOptions) -> Vec<&'static str> {
        check_src(src, options)
            .unwrap_err()
            .into_iter()
            .map(|d| d.code)
            .collect()
    }

    #[test]
    fn empty_package_fails_closed_with_real_span() {
        let span = Span::point("billing.vex", 2, 1, 4);
        let ast = Ast::new_unchecked("", span.clone());
        let errs = check(ast).unwrap_err();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].code, "E0200");
        assert_eq!(errs[0].span, Some(span));
    }

    #[test]
    fn named_package_produces_typed_ast() {
        let span = Span::point("billing.vex", 1, 1, 0);
        let ast = Ast::new_unchecked("billing", span.clone());
        let typed = check(ast).unwrap();
        assert_eq!(typed.package(), "billing");
        assert_eq!(typed.span(), &span);
    }

    #[test]
    fn full_phase1_thai_program_passes_sema() {
        let src = r#"package main

extern "C" {
    func puts(s *const u8) i32
}

pub type ผู้ใช้ struct {
    pub ชื่อ str
    คะแนน u64
}

pub func เพิ่มคะแนน(u ผู้ใช้, delta u32) u64 {
    รวม := dbg(u.คะแนน +% u64(delta))
    if รวม > 100 {
        return 100
    } else {
        return รวม
    }
}

pub func main() {
    var u = ผู้ใช้ { ชื่อ: "สมชาย", คะแนน: 10 }
    var i u32 = 0
    for i < 3 {
        i = i + 1
    }
    unsafe {
        puts("สวัสดี")
    }
    _ = เพิ่มคะแนน(u, i)
}
"#;
        let typed = check_src(src, CheckOptions::dev()).unwrap();
        assert_eq!(typed.package(), "main");
        assert!(typed.structs().contains_key("ผู้ใช้"));
        assert!(typed.functions().contains_key("เพิ่มคะแนน"));
        assert!(typed.functions().contains_key("puts"));
    }

    #[test]
    fn implicit_numeric_mismatch_emits_e0202_with_suggested_edit() {
        let src = r#"package main
func add(a u64, b u32) u64 {
    return a + b
}
"#;
        let errs = check_src(src, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0202");
        assert_eq!(errs[0].suggested_edits.len(), 1);
        assert_eq!(errs[0].suggested_edits[0].replacement, "u64(b)");
    }

    #[test]
    fn catches_immutability_and_uninit_and_missing_field() {
        let src_immut = "package main\nfunc main() {\n    x := 1\n    x = 2\n}\n";
        assert_eq!(error_codes(src_immut, CheckOptions::dev()), vec!["E0205"]);

        let src_uninit = "package main\nfunc main() {\n    var x u64\n}\n";
        assert_eq!(error_codes(src_uninit, CheckOptions::dev()), vec!["E0206"]);

        let src_missing_field = r#"package main
type P struct { x i32
y i32 }
func main() {
    p := P { x: 1 }
}
"#;
        assert_eq!(
            error_codes(src_missing_field, CheckOptions::dev()),
            vec!["E0206"]
        );
    }

    #[test]
    fn catches_return_loop_and_recursive_struct_errors() {
        let src_ret = "package main\nfunc f(a bool) i64 {\n    if a { return 1 }\n}\n";
        assert_eq!(error_codes(src_ret, CheckOptions::dev()), vec!["E0203"]);

        let src_break = "package main\nfunc main() {\n    break\n}\n";
        assert_eq!(error_codes(src_break, CheckOptions::dev()), vec!["E0207"]);

        let src_rec = "package main\ntype Node struct {\n    self Node\n}\n";
        assert_eq!(error_codes(src_rec, CheckOptions::dev()), vec!["E0202"]);
    }

    #[test]
    fn enforces_unsafe_extern_abi_and_dbg_release_ban() {
        let src_unsafe = r#"package main
extern "C" {
    func puts(s *const u8) i32
}
func main() {
    puts("hi")
}
"#;
        assert_eq!(error_codes(src_unsafe, CheckOptions::dev()), vec!["E0210"]);

        let src_abi = "package main\nextern \"Rust\" {\n    func foo() i32\n}\n";
        assert_eq!(error_codes(src_abi, CheckOptions::dev()), vec!["E0211"]);

        let src_dbg = "package main\nfunc main() {\n    x := dbg(1 + 2)\n}\n";
        assert!(check_src(src_dbg, CheckOptions::dev()).is_ok());
        assert_eq!(error_codes(src_dbg, CheckOptions::release()), vec!["E0220"]);
    }

    #[test]
    fn literal_range_and_deref_const_ptr_rules() {
        let src_range = "package main\nfunc main() {\n    var x u8 = 300\n}\n";
        assert_eq!(error_codes(src_range, CheckOptions::dev()), vec!["E0202"]);

        let src_const = r#"package main
func write_ptr(p *const i32) {
    unsafe {
        *p = 1
    }
}
"#;
        assert_eq!(error_codes(src_const, CheckOptions::dev()), vec!["E0205"]);
    }

    #[test]
    fn const_ptr_cannot_mutate_field_or_launder_to_mut() {
        let src_field = r#"package main
type P struct { x i32 }
func f(p *const P) {
    unsafe {
        (*p).x = 1
    }
}
"#;
        assert_eq!(error_codes(src_field, CheckOptions::dev()), vec!["E0205"]);

        let src_launder = r#"package main
type P struct { x i32 }
func f(p *const P) {
    unsafe {
        q := &(*p)
        var r *mut P = q
    }
}
"#;
        assert_eq!(error_codes(src_launder, CheckOptions::dev()), vec!["E0202"]);

        let src_mut_ok = r#"package main
type P struct { x i32 }
func f(mp *mut P) {
    unsafe {
        (*mp).x = 1
        q := &(*mp)
        var r *mut P = q
        _ = r
    }
}
"#;
        assert!(check_src(src_mut_ok, CheckOptions::dev()).is_ok());
    }

    #[test]
    fn duplicate_var_in_same_scope_fails_e0201() {
        let src_dup_var = "package main\nfunc main() {\n    var x i32 = 1\n    var x i32 = 2\n}\n";
        assert_eq!(error_codes(src_dup_var, CheckOptions::dev()), vec!["E0201"]);

        let src_short_then_var = "package main\nfunc main() {\n    x := 1\n    var x i32 = 2\n}\n";
        assert_eq!(
            error_codes(src_short_then_var, CheckOptions::dev()),
            vec!["E0201"]
        );
    }

    #[test]
    fn comparison_literal_contextual_typing_is_symmetric() {
        let src_lhs = r#"package main
func cmp(x u64) bool {
    return 1 < x
}
"#;
        assert!(check_src(src_lhs, CheckOptions::dev()).is_ok());

        let src_rhs = r#"package main
func cmp(x u64) bool {
    return x < 1
}
"#;
        assert!(check_src(src_rhs, CheckOptions::dev()).is_ok());

        let src_if = r#"package main
func f(x u64) i32 {
    if 1 < x {
        return 1
    }
    return 0
}
"#;
        assert!(check_src(src_if, CheckOptions::dev()).is_ok());
    }

    #[test]
    fn unsafe_expr_propagates_expected_and_avoids_cascading_void() {
        let src_ok = r#"package main
func main() {
    var x u64 = unsafe { 1 }
    _ = x
}
"#;
        assert!(check_src(src_ok, CheckOptions::dev()).is_ok());

        let src_err = r#"package main
func main() {
    var x u64 = unsafe { nope }
    _ = x
}
"#;
        assert_eq!(error_codes(src_err, CheckOptions::dev()), vec!["E0201"]);
    }

    #[test]
    fn for_classic_body_has_separate_scope() {
        let src = r#"package main
func main() {
    for var i = 0; i < 3; i = i + 1 {
        i := 10
        _ = i
    }
}
"#;
        assert!(check_src(src, CheckOptions::dev()).is_ok());
    }

    #[test]
    fn recursive_struct_span_points_to_field_line() {
        let src = "package main\ntype Node struct {\n    self Node\n}\n";
        let errs = check_src(src, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].code, "E0202");
        assert_eq!(errs[0].span.as_ref().map(|s| s.line), Some(3));
    }

    #[test]
    fn suggested_edits_cover_e0205_e0210_and_missing_struct_field() {
        // E0205: แก้ค่าตัวแปร `:=` และฟิลด์ของ `:=` ต้องแนะนำเปลี่ยนเป็น `var`
        let src_imm = "package main\ntype P struct { x i32 }\nfunc main() {\n    a := 1\n    a = 2\n    p := P { x: 1 }\n    p.x = 2\n}\n";
        let errs = check_src(src_imm, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs.len(), 2);
        assert_eq!(errs[0].code, "E0205");
        assert!(errs[0].suggested_edits[0].replacement.contains("var a"));
        assert_eq!(errs[1].code, "E0205");
        assert!(errs[1].suggested_edits[0].replacement.contains("var p"));

        // E0205 จาก *const pointer ต้องแนะนำเปลี่ยนเป็น `*mut` (ห้ามแนะนำ `var` แบบผิดๆ)
        let src_cptr = "package main\ntype P struct { x i32 }\nfunc f(p *const P) {\n    unsafe { (*p).x = 1 }\n}\n";
        let errs_cptr = check_src(src_cptr, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs_cptr.len(), 1);
        assert_eq!(errs_cptr[0].code, "E0205");
        assert!(!errs_cptr[0].suggested_edits.is_empty());
        assert!(
            errs_cptr[0].suggested_edits[0]
                .replacement
                .contains("*mut P")
        );
        assert!(!errs_cptr[0].suggested_edits[0].replacement.contains("var "));

        // E0210: extern call และ raw pointer deref ต้องแนะนำครอบ `unsafe { ... }`
        let src_unsafe = "package main\nextern \"C\" { func puts(s *const u8) i32 }\nfunc f(p *const i32) i32 {\n    puts(\"hi\")\n    return *p\n}\n";
        let errs_u = check_src(src_unsafe, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs_u.len(), 2);
        assert_eq!(errs_u[0].code, "E0210");
        assert!(
            errs_u[0].suggested_edits[0]
                .replacement
                .contains("unsafe { puts(...) }")
        );
        assert_eq!(errs_u[1].code, "E0210");
        assert!(
            errs_u[1].suggested_edits[0]
                .replacement
                .contains("unsafe { *p }")
        );

        // E0206: missing field ใน struct literal ต้องแนะนำเติมฟิลด์ที่ขาด
        let src_miss = "package main\ntype P struct { x i32\n    y u64 }\nfunc main() {\n    p := P { x: 1 }\n    _ = p\n}\n";
        let errs_m = check_src(src_miss, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs_m.len(), 1);
        assert_eq!(errs_m[0].code, "E0206");
        assert_eq!(errs_m[0].suggested_edits.len(), 1);
        assert!(
            errs_m[0].suggested_edits[0]
                .replacement
                .contains("y: <u64>")
        );
    }

    #[test]
    fn nfc_nfd_duplicate_identifiers_collide_with_e0201() {
        // คู่ไทย: สระอู (ccc 103) + ไม้โท (ccc 107) สลับลำดับกันต้องชนเป็นตัวแปรเดียวกัน
        let thai_src = "package main\nfunc main() {\n    ผ\u{0E39}\u{0E49}ใช้ := 1\n    ผ\u{0E49}\u{0E39}ใช้ := 2\n    _ = ผ\u{0E39}\u{0E49}ใช้\n}\n";
        let errs_th = check_src(thai_src, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs_th.len(), 1);
        assert_eq!(errs_th[0].code, "E0201");
        assert_eq!(errs_th[0].kind, "redeclared_variable");

        // คู่ละติน NFC vs NFD
        let latin_src = "package main\nfunc main() {\n    caf\u{00E9} := 1\n    cafe\u{0301} := 2\n    _ = caf\u{00E9}\n}\n";
        let errs_lat = check_src(latin_src, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs_lat.len(), 1);
        assert_eq!(errs_lat[0].code, "E0201");
        assert_eq!(errs_lat[0].kind, "redeclared_variable");

        // ชื่อฟังก์ชันไทยที่สลับลำดับ combining mark ต้องชนกันเป็น duplicate_function
        let fn_src = "package main\nfunc ผ\u{0E39}\u{0E49}ใช้() {}\nfunc ผ\u{0E49}\u{0E39}ใช้() {}\n";
        let errs_fn = check_src(fn_src, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs_fn.len(), 1);
        assert_eq!(errs_fn[0].code, "E0201");
        assert_eq!(errs_fn[0].kind, "duplicate_function");
    }

    #[test]
    fn phase2_result_try_and_defer_rules() {
        let ok_src = r#"package main
func leaf() Result[i64, str] {
    return Ok(42)
}
func mid() Result[i64, str] {
    defer { _ = 1 }
    v := leaf()?
    return Ok(v)
}
func main() Result[void, str] {
    r := mid()?
    _ = r
    return Ok()
}
"#;
        assert!(check_src(ok_src, CheckOptions::dev()).is_ok());

        let mismatch_err = r#"package main
func leaf() Result[i64, i32] {
    return Err(1)
}
func outer() Result[i64, str] {
    _ = leaf()?
    return Ok(1)
}
"#;
        assert_eq!(
            error_codes(mismatch_err, CheckOptions::dev()),
            vec!["E0202"]
        );

        let bad_defer = r#"package main
func leaf() Result[i64, str] { return Ok(1) }
func f() Result[i64, str] {
    defer { return Ok(0) }
    defer { _ = leaf()? }
    for {
        defer {
            break
            continue
        }
    }
    return Ok(1)
}
"#;
        let errs = check_src(bad_defer, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs.len(), 4);
        for err in &errs {
            assert_eq!(err.code, "E0213");
            assert!(!err.suggested_edits.is_empty());
        }
    }

    #[test]
    fn phase2_m2_exclusivity_disjoint_fields_and_mode_symmetry() {
        let ok_src = r#"package main
type Point struct { x i64; y i64 }
func swap(inout a i64, inout b i64) {
    tmp := a
    a = b
    b = tmp
}
func take(move p Point) i64 {
    return p.x + p.y
}
func main() {
    var p = Point { x: 1, y: 2 }
    swap(inout p.x, inout p.y)
    var q = Point { x: 3, y: 4 }
    _ = take(move q)
    q = Point { x: 5, y: 6 }
    _ = q.x
}
"#;
        assert!(check_src(ok_src, CheckOptions::dev()).is_ok());

        // ซ้อนทับแบบ inout-inout
        let alias = r#"package main
func swap(inout a i64, inout b i64) {}
func main() {
    var x i64 = 1
    swap(inout x, inout x)
}
"#;
        let errs = check_src(alias, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0204");
        assert!(!errs[0].suggested_edits.is_empty());

        // ซ้อนทับแบบ prefix (inout p, let p.x)
        let prefix = r#"package main
type Point struct { x i64; y i64 }
func peek(inout p Point, v i64) {}
func main() {
    var p = Point { x: 1, y: 2 }
    peek(inout p, p.x)
}
"#;
        let errs = check_src(prefix, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0204");
        assert!(!errs[0].suggested_edits.is_empty());

        // ขาด inout ที่จุดเรียก
        let missing_mode = r#"package main
func bump(inout x i64) { x = x + 1 }
func main() {
    var x i64 = 1
    bump(x)
}
"#;
        let errs = check_src(missing_mode, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0204");
        assert!(!errs[0].suggested_edits.is_empty());

        // ส่งตัวแปร immutable `:=` เข้าพารามิเตอร์ `inout` ต้องคืน E0205 พร้อม suggested_edits
        let immut_inout = r#"package main
func bump(inout x i64) { x = x + 1 }
func main() {
    x := 1
    bump(inout x)
}
"#;
        let errs = check_src(immut_inout, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0205");
        assert!(!errs[0].suggested_edits.is_empty());

        // ห้าม *const laundering ผ่าน inout
        let const_inout = r#"package main
type P struct { x i32 }
func bump(inout x i32) { x = x + 1 }
func f(p *const P) {
    unsafe {
        bump(inout (*p).x)
    }
}
"#;
        assert_eq!(error_codes(const_inout, CheckOptions::dev()), vec!["E0205"]);
    }

    #[test]
    fn phase2_m2_move_lattice_loop_and_early_return() {
        // แขนง if ที่ return หลัง move ทำให้หลัง if ตัวแปรยัง Live
        let early_ret_ok = r#"package main
type Point struct { x i64 }
func consume(move p Point) i64 { return p.x }
func f(cond bool) i64 {
    p := Point { x: 10 }
    if cond {
        return consume(move p)
    }
    return p.x
}
"#;
        assert!(check_src(early_ret_ok, CheckOptions::dev()).is_ok());

        // กำหนดค่าใหม่ในลูปหลัง move ผ่านได้
        let loop_reinit_ok = r#"package main
type Point struct { x i64 }
func consume(move p Point) i64 { return p.x }
func f() i64 {
    var p = Point { x: 1 }
    var total i64 = 0
    for var i i64 = 0; i < 3; i = i + 1 {
        total = total + consume(move p)
        p = Point { x: i }
    }
    return total + p.x
}
"#;
        assert!(check_src(loop_reinit_ok, CheckOptions::dev()).is_ok());

        // ใช้หลัง move -> E0208
        let uam = r#"package main
type Point struct { x i64 }
func consume(move p Point) {}
func f() i64 {
    p := Point { x: 1 }
    consume(move p)
    return p.x
}
"#;
        let errs = check_src(uam, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0208");
        assert!(!errs[0].suggested_edits.is_empty());

        // MaybeMoved จากแขนง if เดียว -> E0208
        let maybe = r#"package main
type Point struct { x i64 }
func consume(move p Point) {}
func f(cond bool) i64 {
    p := Point { x: 1 }
    if cond {
        consume(move p)
    }
    return p.x
}
"#;
        let errs = check_src(maybe, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0208");
        assert!(!errs[0].suggested_edits.is_empty());

        // move ตัวแปรนอกลูปใน for -> E0208
        let in_loop = r#"package main
type Point struct { x i64 }
func consume(move p Point) {}
func f() {
    p := Point { x: 1 }
    for var i i64 = 0; i < 2; i = i + 1 {
        consume(move p)
    }
}
"#;
        let errs = check_src(in_loop, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0208");
        assert!(!errs[0].suggested_edits.is_empty());

        // ห้าม move ตัวแปรที่ถูก defer อ่านทีหลัง -> E0208
        let defer_move = r#"package main
type Point struct { x i64 }
func consume(move p Point) {}
func f() {
    p := Point { x: 1 }
    defer { _ = p.x }
    consume(move p)
}
"#;
        let errs = check_src(defer_move, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0208");
        assert!(!errs[0].suggested_edits.is_empty());
    }

    #[test]
    fn phase2_m2_second_class_refs_and_struct_field_escape() {
        let ret_local = r#"package main
func bad() *const i64 {
    x := 1
    return &x
}
"#;
        let errs = check_src(ret_local, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        let ret_inout = r#"package main
func bad(inout x i64) *mut i64 {
    return &x
}
"#;
        let errs = check_src(ret_inout, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        let store_inout = r#"package main
type Holder struct { p *mut i64 }
func bad(inout x i64) {
    h := Holder { p: &x }
    _ = h
}
"#;
        let errs = check_src(store_inout, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());
    }

    #[test]
    fn phase2_m3_arena_escape_and_zero_on_free_dbg_ban() {
        // ใช้งานใน @arena และคืนค่า Copy scalar (len / element) ได้
        let ok_src = r#"package main
func measure() usize {
    @arena(4KB) {
        var buf []i64 = arena_alloc(4)
        buf[0] = 99
        s := arena_str("hello")
        _ = dbg(s)
        return s.len + usize(buf[0])
    }
}
"#;
        assert!(check_src(ok_src, CheckOptions::dev()).is_ok());

        // เรียก arena_alloc / arena_str นอก @arena -> E0202
        let no_arena = r#"package main
func bad() {
    var buf []i64 = arena_alloc(2)
    s := arena_str("x")
    _ = buf
}
"#;
        assert_eq!(
            error_codes(no_arena, CheckOptions::dev()),
            vec!["E0202", "E0202"]
        );

        // return slice / str จาก @arena -> E0209 + suggested_edits
        let esc_ret = r#"package main
func bad() []u8 {
    @arena(1KB) {
        var buf []u8 = arena_alloc(8)
        return buf
    }
}
"#;
        let errs = check_src(esc_ret, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        // return struct ที่บรรจุ arena slice -> E0209
        let esc_struct = r#"package main
type Wrap struct { data []u8 }
func bad() Wrap {
    @arena(1KB) {
        var buf []u8 = arena_alloc(4)
        return Wrap { data: buf }
    }
}
"#;
        let errs = check_src(esc_struct, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        // assign arena slice ให้ตัวแปร var นอก @arena -> E0209 + suggested_edits
        let esc_assign = r#"package main
func bad() {
    var outer = "init"
    @arena(1KB) {
        s := arena_str("temp")
        outer = s
    }
    _ = outer
}
"#;
        let errs = check_src(esc_assign, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        // dbg(...) บนข้อมูลใน @arena(..., zero_on_free) -> E0221 (INH-002)
        let dbg_secret = r#"package main
func bad() {
    @arena(1KB, zero_on_free) {
        secret := arena_str("tok")
        var buf []u8 = arena_alloc(4)
        _ = dbg(secret)
        _ = dbg(buf[0])
    }
}
"#;
        let errs = check_src(dbg_secret, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs.len(), 2);
        assert_eq!(errs[0].code, "E0221");
        assert_eq!(errs[1].code, "E0221");
    }

    #[test]
    fn phase2_m4_slotmap_handle_arena_escape_and_inh002() {
        let ok_src = r#"package main
func main() Result[i64, str] {
    var m SlotMap[i64] = slotmap_new(8)
    h := m.Insert(42)
    idx := h.index
    gen := h.generation
    v := m.Get(h)?
    _ = m.Remove(h)
    return Ok(v + i64(idx) + i64(gen) + i64(m.Len()))
}
"#;
        assert!(check_src(ok_src, CheckOptions::dev()).is_ok());

        // immutable SlotMap ห้าม Insert / Remove -> E0205
        let immut_mut = r#"package main
func f(m SlotMap[i64]) {
    h := m.Insert(1)
    _ = m.Remove(h)
}
"#;
        let errs = check_src(immut_mut, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0205");
        assert_eq!(errs[1].code, "E0205");

        // SlotMap ที่สร้างใน @arena ห้ามหลุดออกนอก @arena -> E0209
        let esc = r#"package main
func bad() SlotMap[i64] {
    @arena(4KB) {
        var m SlotMap[i64] = slotmap_new(4)
        return m
    }
}
"#;
        let errs = check_src(esc, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        // dbg(v) ของค่าที่ดึงจาก SlotMap ใน @arena(..., zero_on_free) -> E0221 (INH-002)
        let dbg_sm = r#"package main
func bad() Result[void, str] {
    @arena(4KB, zero_on_free) {
        var m SlotMap[str] = slotmap_new(4)
        h := m.Insert("secret")
        v := m.Get(h)?
        _ = dbg(v)
        return Ok()
    }
}
"#;
        let errs = check_src(dbg_sm, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0221");
    }

    #[test]
    fn arena_escape_via_call_rejected_but_copy_scalar_allowed() {
        let esc_call = r#"package main
func echo(s []i32) []i32 {
    return s
}
func bad() []i32 {
    @arena(1KB) {
        var s []i32 = arena_alloc(4)
        return echo(s)
    }
}
"#;
        let errs = check_src(esc_call, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        let esc_ok_wrap = r#"package main
func echo(s []i32) []i32 {
    return s
}
func bad() Result[[]i32, str] {
    @arena(1KB) {
        var s []i32 = arena_alloc(4)
        return Ok(echo(s))
    }
}
"#;
        let errs = check_src(esc_ok_wrap, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        // Copy scalar (usize / i64 / bool / Handle) คืนออกนอก @arena ได้ (`D-016` / §4.5)
        let scalar_ok = r#"package main
func measure(s []i32) usize {
    return s.len
}
func good() usize {
    @arena(1KB) {
        var s []i32 = arena_alloc(4)
        return measure(s)
    }
}
"#;
        assert!(check_src(scalar_ok, CheckOptions::dev()).is_ok());
    }

    #[test]
    fn zero_on_free_taint_propagates_through_call_and_inout_but_len_allowed() {
        let dbg_call = r#"package main
func echo_str(s str) str {
    return s
}
func bad() {
    @arena(1KB, zero_on_free) {
        secret := arena_str("tok")
        _ = dbg(echo_str(secret))
    }
}
"#;
        let errs = check_src(dbg_call, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0221");

        let dbg_inout = r#"package main
func stash(inout out str, s str) {
    out = s
}
func bad() {
    @arena(1KB, zero_on_free) {
        secret := arena_str("tok")
        var out str = ""
        stash(inout out, secret)
        _ = dbg(out)
    }
}
"#;
        let errs = check_src(dbg_inout, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0221");

        // metadata `.len` ไม่ติด taint (สอดคล้องกับ `vex explain E0221`)
        let dbg_len_ok = r#"package main
func good() {
    @arena(1KB, zero_on_free) {
        secret := arena_str("tok")
        _ = dbg(secret.len)
    }
}
"#;
        assert!(check_src(dbg_len_ok, CheckOptions::dev()).is_ok());
    }

    #[test]
    fn arena_escape_via_inout_and_slotmap_insert_rejected() {
        let esc_inout = r#"package main
func stash(inout out str, s str) {
    out = s
}
func bad() {
    var escaped str = ""
    @arena(1KB) {
        s := arena_str("temp")
        stash(inout escaped, s)
    }
    _ = escaped
}
"#;
        let errs = check_src(esc_inout, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());

        let esc_slotmap = r#"package main
func bad() {
    var m SlotMap[str] = slotmap_new(4)
    @arena(1KB) {
        s := arena_str("temp")
        _ = m.Insert(s)
    }
}
"#;
        let errs = check_src(esc_slotmap, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
        assert!(!errs[0].suggested_edits.is_empty());
    }

    #[test]
    fn exclusivity_rejects_slice_index_and_deref_aliasing() {
        let slice_same = r#"package main
func swap_i32(inout a i32, inout b i32) {
    tmp := a
    a = b
    b = tmp
}
func bad() {
    @arena(1KB) {
        var s []i32 = arena_alloc(4)
        swap_i32(inout s[0], inout s[0])
    }
}
"#;
        let errs = check_src(slice_same, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0204");
        assert!(!errs[0].suggested_edits.is_empty());

        let slice_diff_idx = r#"package main
func swap_i32(inout a i32, inout b i32) {
    tmp := a
    a = b
    b = tmp
}
func bad() {
    @arena(1KB) {
        var s []i32 = arena_alloc(4)
        swap_i32(inout s[0], inout s[1])
    }
}
"#;
        let errs = check_src(slice_diff_idx, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0204");

        let deref_same = r#"package main
func swap_i32(inout a i32, inout b i32) {
    tmp := a
    a = b
    b = tmp
}
func bad() {
    var x i32 = 1
    p := &x
    unsafe {
        swap_i32(inout *p, inout *p)
    }
}
"#;
        let errs = check_src(deref_same, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0204");
        assert!(!errs[0].suggested_edits.is_empty());

        let disjoint_ok = r#"package main
func swap_i32(inout a i32, inout b i32) {
    tmp := a
    a = b
    b = tmp
}
func good() {
    var other i32 = 2
    @arena(1KB) {
        var s []i32 = arena_alloc(4)
        swap_i32(inout s[0], inout other)
    }
}
"#;
        assert!(check_src(disjoint_ok, CheckOptions::dev()).is_ok());
    }

    #[test]
    fn arena_escape_via_slice_index_str_and_deref_rejected_but_scalar_index_allowed() {
        let index_str = r#"package main
func bad() str {
    @arena(1KB) {
        var s []str = arena_alloc(4)
        s[0] = arena_str("a")
        return s[0]
    }
}
"#;
        let errs = check_src(index_str, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");

        let deref_str = r#"package main
func bad() str {
    @arena(1KB) {
        s := arena_str("a")
        p := &s
        return unsafe { *p }
    }
}
"#;
        let errs = check_src(deref_str, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");

        // Copy scalar index จาก []i32 และ SlotMap[i64].Get คืนออกนอก @arena ได้
        let scalar_slice_ok = r#"package main
func good() i32 {
    @arena(1KB) {
        var s []i32 = arena_alloc(4)
        s[0] = 7
        return s[0]
    }
}
"#;
        assert!(check_src(scalar_slice_ok, CheckOptions::dev()).is_ok());

        let scalar_slotmap_ok = r#"package main
func good() Result[i64, str] {
    @arena(4KB) {
        var m SlotMap[i64] = slotmap_new(4)
        h := m.Insert(7)
        return m.Get(h)
    }
}
"#;
        assert!(check_src(scalar_slotmap_ok, CheckOptions::dev()).is_ok());
    }

    #[test]
    fn local_ref_escape_via_call_field_and_inout_param_rejected() {
        let via_call = r#"package main
func id(p *const i32) *const i32 {
    return p
}
func bad() *const i32 {
    x := i32(1)
    return id(&x)
}
"#;
        let errs = check_src(via_call, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");

        let via_field = r#"package main
type Wrap struct {
    p *const i32
}
func bad() *const i32 {
    x := i32(1)
    w := Wrap { p: &x }
    return w.p
}
"#;
        let errs = check_src(via_field, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");

        let via_inout_assign = r#"package main
func leak(inout out *const i32) {
    x := i32(1)
    out = &x
}
"#;
        let errs = check_src(via_inout_assign, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");

        let via_inout_call = r#"package main
func stash_ptr(inout out *const i32, p *const i32) {
    out = p
}
func leak(inout out *const i32) {
    x := i32(1)
    stash_ptr(inout out, &x)
}
"#;
        let errs = check_src(via_inout_call, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");
    }

    #[test]
    fn defer_enforces_arena_escape_taint_exclusivity_and_dedupes_e0208() {
        let defer_esc_assign = r#"package main
func bad() {
    var escaped str = ""
    @arena(1KB) {
        s := arena_str("tmp")
        defer {
            escaped = s
        }
    }
    _ = escaped
}
"#;
        let errs = check_src(defer_esc_assign, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");

        let defer_esc_inout = r#"package main
func stash(inout out str, s str) {
    out = s
}
func bad() {
    var escaped str = ""
    @arena(1KB) {
        s := arena_str("tmp")
        defer {
            stash(inout escaped, s)
        }
    }
    _ = escaped
}
"#;
        let errs = check_src(defer_esc_inout, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0209");

        let defer_dbg_secret = r#"package main
func bad() {
    @arena(1KB, zero_on_free) {
        s := arena_str("SECRET")
        defer {
            _ = dbg(s)
        }
    }
}
"#;
        let errs = check_src(defer_dbg_secret, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0221");

        let defer_excl = r#"package main
func swap(inout a i32, inout b i32) {
    tmp := a
    a = b
    b = tmp
}
func bad() {
    var x i32 = 1
    defer {
        swap(inout x, inout x)
    }
}
"#;
        let errs = check_src(defer_excl, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0204");

        // defer อ่านตัวแปรที่ถูก move ก่อน return ต้องรายงาน E0208 เพียงครั้งเดียว
        let defer_moved_ret = r#"package main
type Point struct {
    x i64
}
func consume(move p Point) {}
func bad() i64 {
    p := Point { x: 1 }
    defer {
        _ = p.x
    }
    consume(move p)
    return 0
}
"#;
        let errs = check_src(defer_moved_ret, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs.len(), 1, "expected 1 E0208, got {errs:?}");
        assert_eq!(errs[0].code, "E0208");
    }

    #[test]
    fn e0205_param_message_and_const_ptr_suggested_edits() {
        let param_src = r#"package main
func f(inout x i32) {
    x = x + 1
}
func g(b i32) {
    f(inout b)
}
"#;
        let errs = check_src(param_src, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0205");
        assert!(!errs[0].message_en.contains(":="), "{}", errs[0].message_en);
        assert!(
            errs[0].message_en.contains("parameter"),
            "{}",
            errs[0].message_en
        );
        assert!(!errs[0].suggested_edits.is_empty());
        assert_eq!(errs[0].suggested_edits[0].replacement, "inout b i32");

        let const_field_src = r#"package main
type P struct {
    x i32
}
func bad(p *const P) {
    unsafe {
        (*p).x = 1
    }
}
"#;
        let errs = check_src(const_field_src, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0205");
        assert!(!errs[0].suggested_edits.is_empty());
        assert_eq!(errs[0].suggested_edits[0].replacement, "p *mut P");
    }

    #[test]
    fn d017_move_let_param_forbids_noncopy_allows_copy() {
        let noncopy_move = r#"package main
func steal(move s []i32) i32 {
    return s[0]
}
func g(s []i32) i32 {
    return steal(move s)
}
"#;
        let errs = check_src(noncopy_move, CheckOptions::dev()).unwrap_err();
        assert_eq!(errs[0].code, "E0204");
        assert_eq!(errs[0].kind, "cannot_move_let_param");
        assert!(!errs[0].suggested_edits.is_empty());

        let copy_move = r#"package main
type Point struct {
    x i64
}
func consume(move p Point) i64 {
    return p.x
}
func g(p Point) i64 {
    return consume(move p)
}
"#;
        assert!(check_src(copy_move, CheckOptions::dev()).is_ok());
    }
}
