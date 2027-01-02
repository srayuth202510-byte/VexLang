#![forbid(unsafe_code)]
//! Type Checker + กฎความปลอดภัยตัวเลข, immutability, `unsafe`/`extern "C"` และ `dbg(...)`
//!
//! [`TypedAst`] เป็นชนิดที่สร้างได้ทางเดียวผ่าน [`check`] หรือ [`check_with_options`] เท่านั้น (`P8`)

mod modules;
mod ownership;
mod provenance;
mod std_errors;
mod transform;
mod types;

pub use modules::{
    BUILTIN_STD_MODULES, FloatOp, ModuleUnit, is_builtin_std_module, merge_modules,
    merge_modules_with_embedded,
};
pub use types::{
    BuildProfile, CheckOptions, CheckedProgram, EnumInfo, EnumVariantInfo, FieldInfo, FuncSig,
    StructInfo, Type, is_place_expr,
};

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use vex_diag::{Diagnostic, Severity, Span, SuggestedEdit};
use vex_parser::{
    Ast, BinaryOp, Block, CallArg, DeferBody, ElseBranch, EnumDecl, Expr, ExprKind, ExternBlock,
    ForStmt, FuncDecl, IfStmt, MatchStmt, ParamMode, Stmt, StructDecl, TopDecl, TypeExpr, TypeKind,
    UnaryOp, Unchecked,
};

/// ชื่อ alias ที่ชัดเจนสำหรับ AST ซึ่งผ่านทั้ง Type-Check และ Ownership/Exclusivity (`D-013`)
pub type OwnedAst = TypedAst;

/// สถานะกลางแบบ private ระหว่าง Stage 1 (Type Check) และ Stage 2 (Ownership & Exclusivity)
///
/// ไม่มีโค้ดภายนอก `vex-sema` สร้างหรือข้ามไปยัง `TypedAst` ได้ (`P8`)
pub(crate) struct TypeCheckedAst {
    pub(crate) ast: Ast<Unchecked>,
    pub(crate) program: CheckedProgram,
    pub(crate) std_errors: std_errors::StdErrors,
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
    /// ชื่อ package ของโมดูลที่ผ่านการตรวจแล้ว
    #[must_use]
    pub fn package(&self) -> &str {
        self.ast.package()
    }

    /// ตำแหน่ง `Span` ของการประกาศ `package`
    #[must_use]
    pub fn span(&self) -> &Span {
        self.ast.span()
    }

    /// คืน reference ไปยัง AST ที่ผ่านการ rewrite/inject contract แล้ว
    #[must_use]
    pub fn ast(&self) -> &Ast<Unchecked> {
        &self.ast
    }

    /// ตารางนิยาม `struct` ทั้งหมดหลัง monomorphization
    #[must_use]
    pub fn structs(&self) -> &BTreeMap<String, StructInfo> {
        self.program.structs()
    }

    /// ตารางนิยาม `enum` ทั้งหมดหลัง monomorphization
    #[must_use]
    pub fn enums(&self) -> &BTreeMap<String, EnumInfo> {
        self.program.enums()
    }

    /// ตาราง signature ฟังก์ชันทั้งหมดในโปรแกรม (รวม `extern "C"` และ specialization)
    #[must_use]
    pub fn functions(&self) -> &BTreeMap<String, FuncSig> {
        self.program.functions()
    }

    /// โปรไฟล์การคอมไพล์ (`Dev` หรือ `Release`)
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

    let package = ast.package().to_string();
    let package_span = ast.package_span().clone();
    let imports = ast.imports().to_vec();
    let file_span = ast.span().clone();

    let allowed_caps_before = options.allowed_capabilities.clone();
    let profile_before = options.profile;
    let mut checker = Checker::new(options);
    checker.check_imports(&imports);
    checker.pass1_collect_decls(ast.decls());
    checker.check_recursive_types();
    checker.check_slice_uses();
    let concrete_decls = checker.pass2_check_bodies(ast.decls());

    if checker.diagnostics.is_empty() {
        let concrete_ast =
            Ast::from_parts_unchecked(package, package_span, imports, concrete_decls, file_span);
        let program = CheckedProgram::new(
            checker.structs,
            checker.enums,
            checker.functions,
            profile_before,
            allowed_caps_before,
        );
        Ok(TypeCheckedAst {
            ast: concrete_ast,
            program,
            std_errors: checker.std_errors,
        })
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

/// ชนิด slice หนึ่งตำแหน่งที่รอตรวจว่าสมาชิกเป็นเจ้าของ container หรือไม่ (`D-058`)
struct SliceUse {
    elem: Type,
    span: Span,
    /// มาจากการแทนชนิดใน generic ไม่ใช่ชนิดที่ผู้ใช้เขียนตรงๆ
    from_generic: bool,
}

/// สถานะภายในของตัวตรวจ semantic แบบ 2-pass
struct Checker {
    options: CheckOptions,
    structs: BTreeMap<String, StructInfo>,
    enums: BTreeMap<String, EnumInfo>,
    functions: BTreeMap<String, FuncSig>,
    generic_structs: BTreeMap<String, StructDecl>,
    generic_enums: BTreeMap<String, EnumDecl>,
    generic_funcs: BTreeMap<String, FuncDecl>,
    /// เก็บ concrete type arguments ของ generic type ที่ instantiate แล้ว (สำหรับ structural unification)
    generic_type_args: BTreeMap<String, Vec<Type>>,
    /// specialization ที่รอตรวจ body (deterministic queue)
    pending_funcs: BTreeMap<String, FuncDecl>,
    pending_order: VecDeque<String>,
    std_errors: std_errors::StdErrors,
    /// กัน instantiation recursion ไม่สิ้นสุด
    instantiating_types: BTreeSet<String>,
    /// จำนวนชนิดหรือฟังก์ชันที่สร้างจาก generic แต่ละตัว
    generic_instances: BTreeMap<String, usize>,
    /// rewrite ของ specialization ที่กำลังตรวจอยู่
    rewrites: transform::Rewrites,
    scopes: Vec<BTreeMap<String, VarBinding>>,
    loop_depth: usize,
    defer_depth: usize,
    unsafe_depth: usize,
    arena_depth: usize,
    scope_depth: usize,
    current_ret: Type,
    current_fn_name: String,
    /// จำนวน `return` และ `?` ที่ตรวจผ่านมาแล้ว ใช้ดูว่าในลูปมีจุดคืนค่าหรือไม่ (`D-050`)
    exits_seen: usize,
    /// ลูปที่ปิดเส้นทางแต่ไม่มีจุดคืนค่า และยังไม่มี `return` อื่นมารับแทน (`D-050`)
    stuck_loops: Vec<Span>,
    /// ตรวจทันทีไม่ได้เพราะฟิลด์ของชนิดที่ประกาศทีหลังยังไม่รู้
    slice_uses: Vec<SliceUse>,
    /// ชนิดสมาชิกที่รายงานแล้ว ใช้กันการรายงานซ้ำจาก generic
    reported_elems: BTreeSet<String>,
    /// ตำแหน่งที่รายงานแทนตำแหน่งใน template ระหว่างแทนชนิดของ generic
    generic_site: Option<Span>,
    /// กำลังตรวจ body ของ specialization
    in_specialization: bool,
    imported_std: BTreeSet<String>,
    diagnostics: Vec<Diagnostic>,
}

impl Checker {
    /// สร้างตัวตรวจชนิดเริ่มต้นตามตัวเลือก `options`
    fn new(options: CheckOptions) -> Self {
        Self {
            options,
            structs: BTreeMap::new(),
            enums: BTreeMap::new(),
            functions: BTreeMap::new(),
            generic_structs: BTreeMap::new(),
            generic_enums: BTreeMap::new(),
            generic_funcs: BTreeMap::new(),
            generic_type_args: BTreeMap::new(),
            pending_funcs: BTreeMap::new(),
            pending_order: VecDeque::new(),
            std_errors: std_errors::StdErrors::default(),
            instantiating_types: BTreeSet::new(),
            generic_instances: BTreeMap::new(),
            rewrites: transform::Rewrites::new(),
            scopes: Vec::new(),
            loop_depth: 0,
            defer_depth: 0,
            unsafe_depth: 0,
            arena_depth: 0,
            scope_depth: 0,
            current_ret: Type::Void,
            current_fn_name: String::new(),
            exits_seen: 0,
            stuck_loops: Vec::new(),
            slice_uses: Vec::new(),
            reported_elems: BTreeSet::new(),
            generic_site: None,
            in_specialization: false,
            imported_std: BTreeSet::new(),
            diagnostics: Vec::new(),
        }
    }

    /// ตรวจ capability สำหรับ `use std/...` แบบ fail-closed (`D-019`, `D-022`)
    fn check_imports(&mut self, imports: &[vex_parser::ImportDecl]) {
        for imp in imports {
            if let Some(std_name) = imp.path.strip_prefix("std/") {
                self.imported_std.insert(std_name.to_string());
            }
            match imp.path.as_str() {
                "std/os" => self.require_capability(
                    "os",
                    &imp.span,
                    "importing `std/os`",
                    "การนำเข้า `std/os`",
                ),
                "std/net" => self.require_capability(
                    "net",
                    &imp.span,
                    "importing `std/net`",
                    "การนำเข้า `std/net`",
                ),
                "std/clock" => self.require_capability(
                    "clock",
                    &imp.span,
                    "importing `std/clock`",
                    "การนำเข้า `std/clock`",
                ),
                "std/fs" => self.require_capability(
                    "fs",
                    &imp.span,
                    "importing `std/fs`",
                    "การนำเข้า `std/fs`",
                ),
                "std/process" => {
                    if self.options.allowed_capabilities.is_some() {
                        self.require_capability(
                            "process",
                            &imp.span,
                            "importing `std/process`",
                            "การนำเข้า `std/process`",
                        );
                    } else if !self.options.allow_process_without_manifest {
                        let edit = SuggestedEdit {
                            span: imp.span.clone(),
                            replacement:
                                "/* run with --allow-process or add \"process\" to capabilities in vex.toml */"
                                    .to_string(),
                            description:
                                "รันด้วย `--allow-process` หรือเพิ่ม capability `process` ใน `vex.toml`"
                                    .to_string(),
                        };
                        self.emit_with_edits(
                            "E0242",
                            "capability_denied",
                            imp.span.clone(),
                            "capability `process` is required for importing `std/process` (pass `--allow-process` in single-file mode or add \"process\" to vex.toml capabilities)",
                            "ต้องมี capability `process` สำหรับการนำเข้า `std/process` (ระบุ `--allow-process` ในโหมดไฟล์เดี่ยว หรือเพิ่ม \"process\" ใน vex.toml)",
                            vec![edit],
                        );
                    }
                }
                _ => {}
            }
        }
    }

    /// ตรวจสิทธิ์การเข้าถึงฟิลด์ `struct` ข้ามโมดูล (`D-018`)
    fn check_field_visibility(
        &mut self,
        struct_name: &str,
        field: &FieldInfo,
        span: &Span,
    ) -> bool {
        if !field.is_pub
            && modules::module_prefix(&self.current_fn_name) != modules::module_prefix(struct_name)
        {
            self.emit(
                "E0201",
                "private_field",
                span.clone(),
                format!(
                    "field `{}` of struct `{struct_name}` is private (mark with `pub` to access from another module)",
                    field.name
                ),
                format!(
                    "ฟิลด์ `{}` ของ struct `{struct_name}` เป็น private (ใส่ `pub` เพื่อเข้าถึงจากโมดูลอื่น)",
                    field.name
                ),
            );
            return false;
        }
        true
    }

    /// บันทึก diagnostic ระดับ Error ที่ไม่มีข้อเสนอแก้ไขอัตโนมัติ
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

    /// ยิง `E0213` เมื่อใช้ `return`/`break`/`continue`/`?` ข้ามออกจากบล็อก `defer`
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

    /// ยิง `E0210` พร้อมข้อเสนอครอบด้วย `unsafe { ... }` เมื่อใช้การกระทำที่ต้องอยู่ใน `unsafe`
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

    /// คืนชื่อตัวแปรรากจากสาย `a.b` หรือ `*p` เพื่อตรวจความเป็นเจ้าของและความสามารถในการแก้ไข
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

    /// สร้างข้อความย่อ `*name` สำหรับใส่ในข้อเสนอแก้ไขของ `E0210`
    fn deref_snippet(operand: &Expr) -> String {
        match &operand.kind {
            ExprKind::Ident(name) => format!("*{name}"),
            _ => "*...".to_string(),
        }
    }

    /// บันทึก diagnostic ระดับ Error พร้อมรายการ `suggested_edits`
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

    /// ตรวจ capability ของ project mode (`D-019`) แบบ fail-closed (`E0242`)
    fn require_capability(&mut self, cap: &str, span: &Span, what_en: &str, what_th: &str) {
        let Some(allowed) = &self.options.allowed_capabilities else {
            return;
        };
        if allowed.contains(cap) {
            return;
        }
        let edit = SuggestedEdit {
            span: span.clone(),
            replacement: format!("/* add \"{cap}\" to capabilities in vex.toml */"),
            description: format!("เพิ่ม capability `{cap}` ใน `vex.toml`"),
        };
        self.emit_with_edits(
            "E0242",
            "capability_denied",
            span.clone(),
            format!("capability `{cap}` is required for {what_en} (add to vex.toml capabilities)"),
            format!("ต้องมี capability `{cap}` สำหรับ{what_th} (เพิ่มใน vex.toml)"),
            vec![edit],
        );
    }

    /// ตรวจชื่อ generic parameter ซ้ำและชนิดใน template โดยไม่ instantiate
    fn validate_generic_type_expr(&mut self, ty: &TypeExpr, params: &BTreeSet<String>) {
        match &ty.kind {
            TypeKind::Named(name) => {
                if params.contains(name)
                    || name == "testing.T"
                    || Type::from_primitive_name(name).is_some()
                    || self.structs.contains_key(name)
                    || self.enums.contains_key(name)
                    || self.generic_structs.contains_key(name)
                    || self.generic_enums.contains_key(name)
                {
                    return;
                }
                self.emit(
                    "E0201",
                    "unknown_type",
                    ty.span.clone(),
                    format!("unknown type `{name}`"),
                    format!("ไม่รู้จักชนิดข้อมูล `{name}`"),
                );
            }
            TypeKind::ConstPtr(inner)
            | TypeKind::MutPtr(inner)
            | TypeKind::Slice(inner)
            | TypeKind::SlotMap(inner)
            | TypeKind::Handle(inner)
            | TypeKind::Task(inner)
            | TypeKind::Channel(inner) => self.validate_generic_type_expr(inner, params),
            TypeKind::CancelToken => {}
            TypeKind::Result { ok, err } => {
                self.validate_generic_type_expr(ok, params);
                self.validate_generic_type_expr(err, params);
                if matches!(&err.kind, TypeKind::Named(n) if n == "void") {
                    self.emit(
                        "E0202",
                        "invalid_result_error_type",
                        err.span.clone(),
                        "`Result[T, E]` error type `E` cannot be `void`",
                        "ชนิดข้อผิดพลาด `E` ใน `Result[T, E]` เป็น `void` ไม่ได้",
                    );
                }
            }
            TypeKind::UserGeneric { name, args } => {
                for a in args {
                    self.validate_generic_type_expr(a, params);
                }
                if name == "Vec"
                    && !self.generic_structs.contains_key(name)
                    && !self.generic_enums.contains_key(name)
                {
                    if args.len() != 1 {
                        self.emit(
                            "E0202",
                            "generic_arity_mismatch",
                            ty.span.clone(),
                            format!("`Vec[T]` expects 1 type argument, found {}", args.len()),
                            format!("`Vec[T]` ต้องการ type argument 1 ตัว แต่พบ {}", args.len()),
                        );
                    }
                    return;
                }
                if name == "Map"
                    && !self.generic_structs.contains_key(name)
                    && !self.generic_enums.contains_key(name)
                {
                    if args.len() != 2 {
                        self.emit(
                            "E0202",
                            "generic_arity_mismatch",
                            ty.span.clone(),
                            format!("`Map[K, V]` expects 2 type arguments, found {}", args.len()),
                            format!("`Map[K, V]` ต้องการ type argument 2 ตัว แต่พบ {}", args.len()),
                        );
                    }
                    return;
                }
                let expected = self
                    .generic_structs
                    .get(name)
                    .map(|d| d.generics.len())
                    .or_else(|| self.generic_enums.get(name).map(|d| d.generics.len()));
                match expected {
                    Some(n) if n != args.len() => {
                        self.emit(
                            "E0212",
                            "generic_arity_mismatch",
                            ty.span.clone(),
                            format!(
                                "generic type `{name}` expects {n} type argument(s), found {}",
                                args.len()
                            ),
                            format!(
                                "ชนิด generic `{name}` ต้องการ type argument {n} ตัว แต่พบ {}",
                                args.len()
                            ),
                        );
                    }
                    Some(_) => {}
                    None => self.emit(
                        "E0201",
                        "unknown_type",
                        ty.span.clone(),
                        format!("unknown generic type `{name}`"),
                        format!("ไม่รู้จักชนิด generic `{name}`"),
                    ),
                }
            }
        }
    }

    /// ตรวจว่าชื่อ type parameter ใน `[T, U]` ไม่ซ้ำกันและคืนเซตชื่อ
    fn validate_generic_params(
        &mut self,
        generics: &[vex_parser::GenericParam],
    ) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for g in generics {
            if !out.insert(g.name.clone()) {
                self.emit(
                    "E0201",
                    "duplicate_generic_param",
                    g.span.clone(),
                    format!("duplicate generic type parameter `{}`", g.name),
                    format!("พบ generic type parameter `{}` ซ้ำ", g.name),
                );
            }
        }
        out
    }

    /// Pass 1: เก็บชื่อ type (struct/enum/generic template), resolve ฟิลด์/variant และ signature
    fn pass1_collect_decls(&mut self, decls: &[TopDecl]) {
        // รอบที่ 1: เก็บชื่อทั้งหมดก่อนเพื่อให้อ้างถึงกันได้ทั้งไฟล์ (รวม generic templates)
        for decl in decls {
            match decl {
                TopDecl::Struct(st) if st.generics.is_empty() => {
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
                    if self.name_exists(&st.name) {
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
                TopDecl::Struct(st) => {
                    if self.name_exists(&st.name) {
                        self.emit(
                            "E0201",
                            "duplicate_struct",
                            st.name_span.clone(),
                            format!("duplicate generic struct declaration `{}`", st.name),
                            format!("พบการประกาศ generic struct `{}` ซ้ำ", st.name),
                        );
                    } else {
                        self.generic_structs.insert(st.name.clone(), st.clone());
                    }
                }
                TopDecl::Enum(en) if en.generics.is_empty() => {
                    if self.name_exists(&en.name) {
                        self.emit(
                            "E0201",
                            "duplicate_enum",
                            en.name_span.clone(),
                            format!("duplicate enum declaration `{}`", en.name),
                            format!("พบการประกาศ enum `{}` ซ้ำ", en.name),
                        );
                        continue;
                    }
                    self.enums.insert(
                        en.name.clone(),
                        EnumInfo {
                            name: en.name.clone(),
                            is_pub: en.is_pub,
                            variants: Vec::new(),
                            span: en.span.clone(),
                        },
                    );
                }
                TopDecl::Enum(en) => {
                    if self.name_exists(&en.name) {
                        self.emit(
                            "E0201",
                            "duplicate_enum",
                            en.name_span.clone(),
                            format!("duplicate generic enum declaration `{}`", en.name),
                            format!("พบการประกาศ generic enum `{}` ซ้ำ", en.name),
                        );
                    } else {
                        self.generic_enums.insert(en.name.clone(), en.clone());
                    }
                }
                _ => {}
            }
        }

        // รอบที่ 2: resolve field/variant และ signature
        for decl in decls {
            match decl {
                TopDecl::Struct(st) if st.generics.is_empty() => self.resolve_struct_fields(st),
                TopDecl::Struct(st) => {
                    let params = self.validate_generic_params(&st.generics);
                    let mut seen = BTreeSet::new();
                    for field in &st.fields {
                        if !seen.insert(field.name.clone()) {
                            self.emit(
                                "E0201",
                                "duplicate_field",
                                field.span.clone(),
                                format!("duplicate field `{}` in struct `{}`", field.name, st.name),
                                format!("พบฟิลด์ `{}` ซ้ำใน struct `{}`", field.name, st.name),
                            );
                        }
                        self.validate_generic_type_expr(&field.ty, &params);
                    }
                }
                TopDecl::Enum(en) if en.generics.is_empty() => self.resolve_enum_variants(en),
                TopDecl::Enum(en) => {
                    let params = self.validate_generic_params(&en.generics);
                    let mut seen = BTreeSet::new();
                    for v in &en.variants {
                        if !seen.insert(v.name.clone()) {
                            self.emit(
                                "E0201",
                                "duplicate_variant",
                                v.name_span.clone(),
                                format!("duplicate variant `{}` in enum `{}`", v.name, en.name),
                                format!("พบ variant `{}` ซ้ำใน enum `{}`", v.name, en.name),
                            );
                        }
                        for fty in &v.fields {
                            if matches!(&fty.kind, TypeKind::Named(n) if n == "void") {
                                self.emit(
                                    "E0202",
                                    "invalid_variant_field_type",
                                    fty.span.clone(),
                                    "enum variant field cannot have type `void`",
                                    "ฟิลด์ของ enum variant ใช้ชนิด `void` ไม่ได้",
                                );
                            }
                            self.validate_generic_type_expr(fty, &params);
                        }
                    }
                }
                TopDecl::Func(func) => self.register_func_sig(func),
                TopDecl::Extern(ext) => self.register_extern_block(ext),
            }
        }
    }

    /// ตรวจว่าชื่อชนิดนี้ถูกประกาศไว้แล้วใน `struct`/`enum` (ทั้งแบบปกติและ generic)
    fn name_exists(&self, name: &str) -> bool {
        self.structs.contains_key(name)
            || self.enums.contains_key(name)
            || self.generic_structs.contains_key(name)
            || self.generic_enums.contains_key(name)
    }

    /// แปลงชนิดฟิลด์ของทุก variant ใน `enum` และกันชื่อ variant ซ้ำหรือชนิด `void`
    fn resolve_enum_variants(&mut self, en: &EnumDecl) {
        let mut seen = BTreeSet::new();
        let mut variants = Vec::new();
        for v in &en.variants {
            if !seen.insert(v.name.clone()) {
                self.emit(
                    "E0201",
                    "duplicate_variant",
                    v.name_span.clone(),
                    format!("duplicate variant `{}` in enum `{}`", v.name, en.name),
                    format!("พบ variant `{}` ซ้ำใน enum `{}`", v.name, en.name),
                );
                continue;
            }
            let mut fields = Vec::new();
            for fty in &v.fields {
                if let Some(t) = self.resolve_type_expr(fty) {
                    if t == Type::Void {
                        self.emit(
                            "E0202",
                            "invalid_variant_field_type",
                            fty.span.clone(),
                            "enum variant field cannot have type `void`",
                            "ฟิลด์ของ enum variant ใช้ชนิด `void` ไม่ได้",
                        );
                    } else {
                        fields.push(t);
                    }
                }
            }
            variants.push(EnumVariantInfo {
                name: v.name.clone(),
                fields,
                span: v.span.clone(),
            });
        }
        if let Some(info) = self.enums.get_mut(&en.name) {
            info.variants = variants;
        }
    }
    /// แปลงชนิดฟิลด์ทั้งหมดใน `struct` และกันชื่อฟิลด์ซ้ำหรือชนิด `void`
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

    /// ลงทะเบียน signature ของฟังก์ชัน (แยกเก็บ template หากเป็น generic function)
    fn register_func_sig(&mut self, func: &FuncDecl) {
        if !func.generics.is_empty() {
            if self.functions.contains_key(&func.name)
                || self.generic_funcs.contains_key(&func.name)
            {
                self.emit(
                    "E0201",
                    "duplicate_function",
                    func.name_span.clone(),
                    format!("duplicate function declaration `{}`", func.name),
                    format!("พบการประกาศฟังก์ชัน `{}` ซ้ำ", func.name),
                );
            } else {
                let params = self.validate_generic_params(&func.generics);
                for p in &func.params {
                    self.validate_generic_type_expr(&p.ty, &params);
                }
                if let Some(rt) = &func.return_type {
                    self.validate_generic_type_expr(rt, &params);
                }
                self.generic_funcs.insert(func.name.clone(), func.clone());
            }
            return;
        }
        if self.functions.contains_key(&func.name) || self.generic_funcs.contains_key(&func.name) {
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

    /// ตรวจ capability `ffi` และ ABI `"C"` แล้วลงทะเบียนฟังก์ชันในบล็อก `extern`
    fn register_extern_block(&mut self, ext: &ExternBlock) {
        self.require_capability(
            "ffi",
            &ext.span,
            "`extern \"C\"` declarations",
            "การประกาศ `extern \"C\"`",
        );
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

    /// แปลงชนิดที่มาจาก template โดยให้กฎของ slice ชี้ที่ `site` ซึ่งเป็นจุดที่ผู้ใช้ระบุชนิดจริง
    fn resolve_from_template(&mut self, ty: &TypeExpr, site: &Span) -> Option<Type> {
        let outer = self.generic_site.clone();
        // ซ้อนกันหลายชั้นให้ชี้ชั้นนอกสุด ชั้นในอยู่ใน template เหมือนกัน
        self.generic_site.get_or_insert_with(|| site.clone());
        let found = self.resolve_type_expr(ty);
        self.generic_site = outer;
        found
    }

    /// รายงานชนิด slice ที่สมาชิกเป็นเจ้าของ container (`D-058`)
    fn check_slice_uses(&mut self) {
        let (generic, written): (Vec<_>, Vec<_>) = std::mem::take(&mut self.slice_uses)
            .into_iter()
            .partition(|u| u.from_generic);
        for SliceUse {
            elem,
            span,
            from_generic,
        } in written.into_iter().chain(generic)
        {
            let Some(owned) = elem.owned_container(&self.structs, &self.enums) else {
                continue;
            };
            let name = elem.display_name();
            // ค่าชนิดนี้มาจากชนิดที่เขียนไว้ที่อื่น ซึ่งรายงานไปแล้ว
            if !self.reported_elems.insert(name.clone()) && from_generic {
                continue;
            }
            let (owns_en, owns_th) = if owned == elem {
                ("memory".to_string(), "หน่วยความจำซึ่ง".to_string())
            } else {
                let owned = owned.display_name();
                (format!("a `{owned}`"), format!(" `{owned}` ซึ่ง"))
            };
            // ตำแหน่งของ generic อาจเป็นการเรียก ซึ่งแทนด้วยชื่อชนิดไม่ได้
            let edit = (!from_generic).then(|| SuggestedEdit {
                span: span.clone(),
                replacement: "[]Row /* Row is a struct { start, len } */".to_string(),
                description:
                    "รวมข้อมูลไว้ใน `Vec` ตัวเดียว แล้วให้ slice เก็บ struct `{ start, len }` ที่บอกช่วงของแต่ละแถว"
                        .to_string(),
            });
            self.emit_with_edits(
                "E0204",
                "owned_container_element",
                span,
                format!("`[]{name}` is not allowed because `{name}` owns {owns_en}; `@arena` would never free it, so keep all data in one `Vec` and let the slice hold `{{ start, len }}` structs"),
                format!("ใช้ `[]{name}` ไม่ได้ เพราะ `{name}` เป็นเจ้าของ{owns_th} `@arena` ไม่คืนให้ ให้รวมข้อมูลไว้ใน `Vec` ตัวเดียว แล้วให้ slice เก็บ struct `{{ start, len }}`"),
                edit.into_iter().collect(),
            );
        }
    }

    /// แปลง `TypeExpr` เป็น `Type` พร้อม instantiate `Vec`/`Map` และ user generics เมื่อจำเป็น
    fn resolve_type_expr(&mut self, ty_expr: &TypeExpr) -> Option<Type> {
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
            TypeKind::Slice(elem) => {
                let elem = self.resolve_type_expr(elem)?;
                let site = self.generic_site.clone();
                self.slice_uses.push(SliceUse {
                    elem: elem.clone(),
                    from_generic: site.is_some() || self.in_specialization,
                    span: site.unwrap_or_else(|| ty_expr.span.clone()),
                });
                Some(Type::Slice(Box::new(elem)))
            }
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
            TypeKind::Task(elem) => self
                .resolve_type_expr(elem)
                .map(|t| Type::Task(Box::new(t))),
            TypeKind::CancelToken => Some(Type::CancelToken),
            TypeKind::Channel(elem) => self
                .resolve_type_expr(elem)
                .map(|t| Type::Channel(Box::new(t))),
            TypeKind::UserGeneric { name, args } => {
                if name == "Vec"
                    && !self.generic_structs.contains_key(name)
                    && !self.generic_enums.contains_key(name)
                {
                    if args.len() != 1 {
                        self.emit(
                            "E0202",
                            "generic_arity_mismatch",
                            ty_expr.span.clone(),
                            format!("`Vec[T]` expects 1 type argument, found {}", args.len()),
                            format!("`Vec[T]` ต้องการ type argument 1 ตัว แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let elem = self.resolve_type_expr(&args[0])?;
                    return Some(Type::Vec(Box::new(elem)));
                }
                if name == "Map"
                    && !self.generic_structs.contains_key(name)
                    && !self.generic_enums.contains_key(name)
                {
                    if args.len() != 2 {
                        self.emit(
                            "E0202",
                            "generic_arity_mismatch",
                            ty_expr.span.clone(),
                            format!("`Map[K, V]` expects 2 type arguments, found {}", args.len()),
                            format!("`Map[K, V]` ต้องการ type argument 2 ตัว แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let key = self.resolve_type_expr(&args[0])?;
                    let val = self.resolve_type_expr(&args[1])?;
                    if !(key == Type::Str || key.is_int() || key == Type::Bool) {
                        self.emit(
                            "E0202",
                            "invalid_map_key_type",
                            args[0].span.clone(),
                            format!(
                                "`Map` key type must be `str`, integer, or `bool`, found `{}`",
                                key.display_name()
                            ),
                            format!(
                                "ชนิด key ของ `Map` ต้องเป็น `str`, จำนวนเต็ม หรือ `bool` (พบ `{}`)",
                                key.display_name()
                            ),
                        );
                        return None;
                    }
                    return Some(Type::Map {
                        key: Box::new(key),
                        val: Box::new(val),
                    });
                }
                let mut arg_types = Vec::with_capacity(args.len());
                for a in args {
                    arg_types.push(self.resolve_type_expr(a)?);
                }
                let args_exprs: Vec<TypeExpr> = arg_types
                    .iter()
                    .map(|t| Self::type_to_type_expr(t, ty_expr.span.clone()))
                    .collect();
                self.instantiate_generic_type(name, &arg_types, &args_exprs, &ty_expr.span)
            }
        }
    }

    /// แปลง `Type` กลับเป็น `TypeExpr` สำหรับสร้าง specialization (ใช้ span ต้นทาง)
    fn type_to_type_expr(ty: &Type, span: Span) -> TypeExpr {
        let kind = match ty {
            Type::I8 => TypeKind::Named("i8".to_string()),
            Type::I16 => TypeKind::Named("i16".to_string()),
            Type::I32 => TypeKind::Named("i32".to_string()),
            Type::I64 => TypeKind::Named("i64".to_string()),
            Type::Isize => TypeKind::Named("isize".to_string()),
            Type::U8 => TypeKind::Named("u8".to_string()),
            Type::U16 => TypeKind::Named("u16".to_string()),
            Type::U32 => TypeKind::Named("u32".to_string()),
            Type::U64 => TypeKind::Named("u64".to_string()),
            Type::Usize => TypeKind::Named("usize".to_string()),
            Type::F32 => TypeKind::Named("f32".to_string()),
            Type::F64 => TypeKind::Named("f64".to_string()),
            Type::Bool => TypeKind::Named("bool".to_string()),
            Type::Str => TypeKind::Named("str".to_string()),
            Type::Void => TypeKind::Named("void".to_string()),
            Type::TestingT => TypeKind::Named("testing.T".to_string()),
            Type::Struct(name) | Type::Enum(name) => TypeKind::Named(name.clone()),
            Type::ConstPtr(inner) => {
                TypeKind::ConstPtr(Box::new(Self::type_to_type_expr(inner, span.clone())))
            }
            Type::MutPtr(inner) => {
                TypeKind::MutPtr(Box::new(Self::type_to_type_expr(inner, span.clone())))
            }
            Type::Slice(elem) => {
                TypeKind::Slice(Box::new(Self::type_to_type_expr(elem, span.clone())))
            }
            Type::Result { ok, err } => TypeKind::Result {
                ok: Box::new(Self::type_to_type_expr(ok, span.clone())),
                err: Box::new(Self::type_to_type_expr(err, span.clone())),
            },
            Type::SlotMap(elem) => {
                TypeKind::SlotMap(Box::new(Self::type_to_type_expr(elem, span.clone())))
            }
            Type::Handle(elem) => {
                TypeKind::Handle(Box::new(Self::type_to_type_expr(elem, span.clone())))
            }
            Type::Task(elem) => {
                TypeKind::Task(Box::new(Self::type_to_type_expr(elem, span.clone())))
            }
            Type::CancelToken => TypeKind::CancelToken,
            Type::Channel(elem) => {
                TypeKind::Channel(Box::new(Self::type_to_type_expr(elem, span.clone())))
            }
            Type::Vec(elem) => TypeKind::UserGeneric {
                name: "Vec".to_string(),
                args: vec![Self::type_to_type_expr(elem, span.clone())],
            },
            Type::Map { key, val } => TypeKind::UserGeneric {
                name: "Map".to_string(),
                args: vec![
                    Self::type_to_type_expr(key, span.clone()),
                    Self::type_to_type_expr(val, span.clone()),
                ],
            },
        };
        TypeExpr { kind, span }
    }

    /// สร้างชื่อภายในแบบ deterministic สำหรับ specialization ของ generic type (`Name$arg1,arg2`)
    fn mangle_generic_name(name: &str, args: &[Type]) -> String {
        let joined = args
            .iter()
            .map(Type::display_name)
            .collect::<Vec<_>>()
            .join(",");
        format!("{name}${joined}")
    }

    /// รายงานเมื่อ generic สร้างชนิดใหม่จากตัวเองไม่รู้จบ (`BUG-052`, `BUG-061`)
    ///
    /// ความลึกนับจากชื่อภายใน เพราะชื่อยาวขึ้นทุกครั้งที่ซ้อน ส่วนจำนวนจับกรณีที่แตกหลายกิ่ง
    /// ซึ่งจำนวนชนิดโตทวีคูณก่อนจะลึกถึงเพดาน
    fn is_endless_generic(&mut self, name: &str, mangled: &str, span: &Span) -> bool {
        const MAX_PARTS: usize = 100;
        const MAX_INSTANCES: usize = 2000;
        let parts = mangled.chars().filter(|c| matches!(c, '$' | '[' | '*'));
        let count = self.generic_instances.entry(name.to_string()).or_default();
        if *count > MAX_INSTANCES {
            // รายงานไปแล้ว หยุดกิ่งที่เหลือโดยไม่รายงานซ้ำ
            return true;
        }
        *count += 1;
        if parts.count() <= MAX_PARTS && *count <= MAX_INSTANCES {
            return false;
        }
        *count = MAX_INSTANCES + 1;
        self.emit(
            "E0202",
            "recursive_generic_instantiation",
            span.clone(),
            format!("generic `{name}` keeps creating new types from itself without end"),
            format!("generic `{name}` สร้างชนิดใหม่จากตัวเองไม่รู้จบ"),
        );
        true
    }

    /// สร้าง concrete `struct`/`enum` จาก template ของ generic type พร้อมกัน recursion ไม่สิ้นสุด
    fn instantiate_generic_type(
        &mut self,
        name: &str,
        arg_types: &[Type],
        arg_exprs: &[TypeExpr],
        span: &Span,
    ) -> Option<Type> {
        let is_struct = self.generic_structs.contains_key(name);
        let is_enum = self.generic_enums.contains_key(name);
        if !is_struct && !is_enum {
            self.emit(
                "E0201",
                "unknown_type",
                span.clone(),
                format!("unknown generic type `{name}`"),
                format!("ไม่รู้จักชนิด generic `{name}`"),
            );
            return None;
        }
        let params_len = if is_struct {
            self.generic_structs
                .get(name)
                .map_or(0, |d| d.generics.len())
        } else {
            self.generic_enums.get(name).map_or(0, |d| d.generics.len())
        };
        if params_len != arg_types.len() {
            self.emit(
                "E0212",
                "generic_arity_mismatch",
                span.clone(),
                format!(
                    "generic type `{name}` expects {params_len} type argument(s), found {}",
                    arg_types.len()
                ),
                format!(
                    "ชนิด generic `{name}` ต้องการ type argument {params_len} ตัว แต่พบ {}",
                    arg_types.len()
                ),
            );
            return None;
        }
        let mangled = Self::mangle_generic_name(name, arg_types);
        if self.structs.contains_key(&mangled) {
            return Some(Type::Struct(mangled));
        }
        if self.enums.contains_key(&mangled) {
            return Some(Type::Enum(mangled));
        }
        if self.is_endless_generic(name, &mangled, span) {
            return None;
        }
        if !self.instantiating_types.insert(mangled.clone()) {
            self.emit(
                "E0202",
                "recursive_generic_instantiation",
                span.clone(),
                format!("recursive generic instantiation of `{name}` is not allowed"),
                format!("ไม่อนุญาตให้ instantiate ชนิด generic `{name}` ซ้ำแบบวนไม่สิ้นสุด"),
            );
            return None;
        }
        let before = self.diagnostics.len();
        let result = if let Some(template) = self.generic_structs.get(name).cloned() {
            let subst: BTreeMap<String, TypeExpr> = template
                .generics
                .iter()
                .zip(arg_exprs.iter())
                .map(|(p, a)| (p.name.clone(), a.clone()))
                .collect();
            let mut fields = Vec::new();
            for f in &template.fields {
                let sub = transform::substitute_type_expr(&f.ty, &subst);
                if let Some(t) = self.resolve_from_template(&sub, span) {
                    fields.push(FieldInfo {
                        name: f.name.clone(),
                        ty: t,
                        is_pub: f.is_pub,
                        span: f.span.clone(),
                    });
                }
            }
            self.structs.insert(
                mangled.clone(),
                StructInfo {
                    name: mangled.clone(),
                    is_pub: template.is_pub,
                    fields,
                    span: template.span.clone(),
                },
            );
            Some(Type::Struct(mangled.clone()))
        } else {
            let template = self.generic_enums.get(name).cloned()?;
            let subst: BTreeMap<String, TypeExpr> = template
                .generics
                .iter()
                .zip(arg_exprs.iter())
                .map(|(p, a)| (p.name.clone(), a.clone()))
                .collect();
            let mut variants = Vec::new();
            for v in &template.variants {
                let mut fields = Vec::new();
                for f in &v.fields {
                    let sub = transform::substitute_type_expr(f, &subst);
                    if let Some(t) = self.resolve_from_template(&sub, span) {
                        fields.push(t);
                    }
                }
                variants.push(EnumVariantInfo {
                    name: v.name.clone(),
                    fields,
                    span: v.span.clone(),
                });
            }
            self.enums.insert(
                mangled.clone(),
                EnumInfo {
                    name: mangled.clone(),
                    is_pub: template.is_pub,
                    variants,
                    span: template.span.clone(),
                },
            );
            Some(Type::Enum(mangled.clone()))
        };
        let _ = self.instantiating_types.remove(&mangled);
        if self.diagnostics.len() > before {
            return None;
        }
        if result.is_some() {
            self.generic_type_args
                .insert(mangled.clone(), arg_types.to_vec());
        }
        result
    }

    /// ตรวจจับวงจร value recursion ของ struct และ enum (เช่น `type A struct { a A }`) โดยไม่รวม pointer
    fn check_recursive_types(&mut self) {
        let names: Vec<String> = self
            .structs
            .keys()
            .chain(self.enums.keys())
            .cloned()
            .collect();
        let mut color: BTreeMap<String, u8> = BTreeMap::new(); // 0=ยังไม่เยี่ยม, 1=กำลังเยี่ยม, 2=เสร็จ
        for name in names {
            if color.get(&name).copied().unwrap_or(0) == 0 {
                self.dfs_value_cycle(&name, &mut color);
            }
        }
    }

    /// เดินกราฟ DFS เพื่อตรวจจับ struct หรือ enum ที่อ้างถึงตัวเองแบบ value (ขนาดไม่สิ้นสุด)
    fn dfs_value_cycle(&mut self, name: &str, color: &mut BTreeMap<String, u8>) {
        color.insert(name.to_string(), 1);
        let mut deps = Vec::new();
        if let Some(info) = self.structs.get(name) {
            for field in &info.fields {
                Self::collect_value_deps(&field.ty, &field.span, &mut deps);
            }
        }
        let is_enum = self.enums.contains_key(name);
        if let Some(info) = self.enums.get(name) {
            for variant in &info.variants {
                for ty in &variant.fields {
                    Self::collect_value_deps(ty, &variant.span, &mut deps);
                }
            }
        }
        let (kind, word) = if is_enum {
            ("recursive_enum", "enum")
        } else {
            ("recursive_struct", "struct")
        };

        for (target, span) in deps {
            match color.get(&target).copied().unwrap_or(0) {
                1 => {
                    self.emit(
                        "E0202",
                        kind,
                        span,
                        format!(
                            "recursive {word} `{name}` has infinite size (use pointer indirection)"
                        ),
                        format!("{word} `{name}` อ้างถึงตัวเองโดยตรงทำให้ขนาดไม่สิ้นสุด (ใช้ pointer แทน)"),
                    );
                }
                0 => self.dfs_value_cycle(&target, color),
                _ => {}
            }
        }
        color.insert(name.to_string(), 2);
    }

    /// เก็บชื่อ `struct`/`enum` ที่ถูกฝังเป็นค่าโดยตรงภายในชนิด `ty` (ไม่รวม pointer)
    fn collect_value_deps(ty: &Type, span: &Span, out: &mut Vec<(String, Span)>) {
        match ty {
            Type::Struct(target) | Type::Enum(target) => {
                out.push((target.clone(), span.clone()));
            }
            Type::Result { ok, err } => {
                Self::collect_value_deps(ok, span, out);
                Self::collect_value_deps(err, span, out);
            }
            _ => {}
        }
    }

    /// Pass 2: ตรวจเนื้อหา concrete functions + specialization ของ generic functions
    fn pass2_check_bodies(&mut self, decls: &[TopDecl]) -> Vec<TopDecl> {
        let mut out = Vec::new();
        for decl in decls {
            match decl {
                TopDecl::Func(func) if !func.generics.is_empty() => {}
                TopDecl::Func(func) => {
                    self.rewrites.clear();
                    self.check_func_body(func);
                    self.check_slice_uses();
                    let rewritten = transform::apply_rewrites(func.clone(), &self.rewrites);
                    let final_func = if self.options.profile == BuildProfile::Dev {
                        transform::inject_contracts(&rewritten)
                    } else {
                        rewritten
                    };
                    out.push(TopDecl::Func(final_func));
                }
                TopDecl::Struct(st) if !st.generics.is_empty() => {}
                TopDecl::Enum(en) if !en.generics.is_empty() => {}
                other => out.push(other.clone()),
            }
        }
        while let Some(name) = self.pending_order.pop_front() {
            if let Some(func) = self.pending_funcs.remove(&name) {
                self.rewrites.clear();
                let reported = self.diagnostics.len();
                self.std_errors.enter(&func);
                self.in_specialization = true;
                self.check_func_body(&func);
                self.in_specialization = false;
                self.check_slice_uses();
                self.std_errors.leave(&mut self.diagnostics, reported);
                let rewritten = transform::apply_rewrites(func, &self.rewrites);
                let final_func = if self.options.profile == BuildProfile::Dev {
                    transform::inject_contracts(&rewritten)
                } else {
                    rewritten
                };
                out.push(TopDecl::Func(final_func));
            }
        }
        self.std_errors.report(&mut self.diagnostics);
        out
    }

    /// ตรวจชนิดของพารามิเตอร์ contracts และ body ของฟังก์ชันหนึ่งตัวรวมถึง definite return (`E0203`)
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
        self.stuck_loops.clear();
        self.current_ret = sig.ret.clone();
        self.current_fn_name = func.name.clone();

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
        for clause in &func.contracts {
            if let Some(ty) = self.check_expr(&clause.expr, Some(&Type::Bool))
                && ty != Type::Bool
            {
                self.emit_type_mismatch(&clause.expr, &Type::Bool, &ty);
            }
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
        } else if self.current_ret != Type::Void {
            let ret = self.current_ret.display_name();
            for span in std::mem::take(&mut self.stuck_loops) {
                self.emit(
                    "E0203",
                    "missing_return",
                    span,
                    format!(
                        "this loop never ends and never returns `{ret}`: add a `return` inside it, add a `break` and `return` after it, or remove the return type of `{}`",
                        func.name
                    ),
                    format!(
                        "ลูปนี้ไม่มีทางออกและไม่คืนค่าชนิด `{ret}`: เพิ่ม `return` ในลูป เพิ่ม `break` แล้ว `return` หลังลูป หรือเอาชนิดที่คืนออกจาก `{}`",
                        func.name
                    ),
                );
            }
        }
        self.pop_scope();
    }

    /// เปิด lexical scope ใหม่ของตัวแปรท้องถิ่น
    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    /// ปิด lexical scope ปัจจุบัน
    fn pop_scope(&mut self) {
        let _ = self.scopes.pop();
    }

    /// ผูกตัวแปรใหม่ลง scope ปัจจุบันโดยไม่ระบุ span ของ `:=`
    fn bind_var(&mut self, name: String, ty: Type, mutable: bool) {
        self.bind_var_with_span(name, ty, mutable, None);
    }

    /// ผูกพารามิเตอร์ฟังก์ชันลง scope แรกพร้อมตำแหน่งประกาศสำหรับข้อเสนอแก้ไข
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

    /// ผูกตัวแปรใหม่พร้อมบันทึกตำแหน่ง `:=` สำหรับแนะนำเปลี่ยนเป็น `var` เมื่อแก้ค่า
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

    /// ค้นหาข้อมูลตัวแปรจาก scope ชั้นในสุดไล่ออกด้านนอก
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
        let mut returns_value = false;
        let first_stuck = self.stuck_loops.len();
        for stmt in &block.stmts {
            let known = self.stuck_loops.len();
            let ends = self.check_stmt(stmt);
            if ends && self.stuck_loops.len() == known {
                returns_value = true;
            }
            // เก็บเฉพาะลูปที่เป็นตัวปิดเส้นทางตัวแรก เส้นทางที่ไปต่อได้ให้คำสั่งถัดไปรับผิดชอบ
            if !ends || definite_return {
                self.stuck_loops.truncate(known);
            }
            definite_return |= ends;
        }
        if returns_value {
            self.stuck_loops.truncate(first_stuck);
        }
        if create_scope {
            self.pop_scope();
        }
        definite_return
    }

    /// ตรวจคำสั่งหนึ่งคำสั่งและคืน `true` เมื่อเส้นทางนี้ `return` แน่นอน หรือไม่มีวันไปต่อ (`D-049`)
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
            Stmt::Assign {
                target,
                value,
                compound,
                ..
            } => {
                let before = self.diagnostics.len();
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
                if *compound {
                    // `op=` ตรวจ `target` ทั้งในฐานะที่เขียนและค่าที่อ่าน จึงรายงานปัญหาเดียวกันครั้งเดียว
                    let mut seen = BTreeSet::new();
                    let added = self.diagnostics.split_off(before);
                    self.diagnostics.extend(added.into_iter().filter(|d| {
                        let at = d.span.as_ref().map(|s| (s.byte_start, s.byte_end));
                        seen.insert((d.code, at))
                    }));
                }
                false
            }
            Stmt::If(if_stmt) => self.check_if_stmt(if_stmt),
            Stmt::Match(m) => self.check_match_stmt(m),
            Stmt::For(for_stmt) => {
                let exits = self.exits_seen;
                let known = self.stuck_loops.len();
                self.check_for_stmt(for_stmt);
                self.stuck_loops.truncate(known);
                let never_exits = for_stmt.never_exits();
                if never_exits && self.exits_seen == exits {
                    self.stuck_loops.push(for_stmt.span().clone());
                }
                never_exits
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
                self.exits_seen += 1;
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
            Stmt::Unsafe { body, span } => {
                self.require_capability(
                    "unsafe",
                    span,
                    "`unsafe { ... }` blocks",
                    "บล็อก `unsafe { ... }`",
                );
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
            Stmt::Scope { token, body, span } => {
                let mut scope_map = BTreeMap::new();
                if let Some(tok_name) = token {
                    scope_map.insert(
                        tok_name.clone(),
                        VarBinding {
                            ty: Type::CancelToken,
                            mutable: false,
                            short_decl_span: Some(span.clone()),
                            is_param: false,
                            param_span: None,
                        },
                    );
                }
                self.scopes.push(scope_map);
                self.scope_depth += 1;
                let returns = self.check_block(body, false);
                self.scope_depth -= 1;
                let _ = self.scopes.pop();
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
            Stmt::ContractCheck { cond, span, .. } => {
                if let Some(ty) = self.check_expr(cond, Some(&Type::Bool))
                    && ty != Type::Bool
                {
                    self.emit(
                        "E0214",
                        "invalid_contract_type",
                        span.clone(),
                        format!(
                            "contract condition must be `bool`, found `{}`",
                            ty.display_name()
                        ),
                        format!("เงื่อนไข contract ต้องเป็น `bool` แต่พบ `{}`", ty.display_name()),
                    );
                }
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
                        let Some(field_info) = self
                            .structs
                            .get(&sname)
                            .and_then(|info| info.fields.iter().find(|f| f.name == *name))
                            .cloned()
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
                        if !self.check_field_visibility(&sname, &field_info, &expr.span) {
                            return None;
                        }
                        (field_info.ty, base_mut)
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

    /// อาร์กิวเมนต์ `inout` คือ place ที่แก้ได้ หรือช่วงของ `[]T` ที่แก้ได้ ซึ่งส่งผ่านตัวแปรชั่วคราว (`D-034`)
    fn check_inout_arg(&mut self, expr: &Expr) -> Option<Type> {
        let ExprKind::Slice { base, .. } = &expr.kind else {
            return self.check_assign_target(expr);
        };
        let base_ty = self.check_inout_arg(base)?;
        if base_ty == Type::Str {
            self.emit(
                "E0205",
                "assign_to_immutable",
                expr.span.clone(),
                "cannot pass a range of `str` as `inout`: text is read-only",
                "ส่งช่วงของ `str` เป็น `inout` ไม่ได้ เพราะข้อความแก้ไขไม่ได้",
            );
            return None;
        }
        self.check_expr(expr, None)
    }

    /// ตรวจความสามารถในการแก้ไขและคืนชนิดของเป้าหมายฝั่งซ้ายของ `=` / `op=`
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
                    } else if root_binding
                        .as_ref()
                        .is_some_and(|(_, b)| b.short_decl_span.is_none())
                    {
                        (
                            format!(
                                "cannot assign to `{name}`: names bound by `match` are immutable"
                            ),
                            format!("กำหนดค่าใหม่ให้ `{name}` ไม่ได้ เพราะชื่อที่ `match` แกะออกมาแก้ค่าไม่ได้"),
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
                Some((root, _)) => vec![SuggestedEdit {
                    span: target.span.clone(),
                    replacement: format!("var {root}_new = {root}"),
                    description: format!("คัดลอก `{root}` ลงตัวแปร `var` ใหม่ก่อนแก้ไขค่า"),
                }],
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

    /// ตรวจเงื่อนไขและทุกแขนงของ `if`/`else if`/`else` คืน `true` เมื่อทุกแขนง `return`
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

    /// ตรวจ `match` (`D-028`): ชนิดของค่า, ชื่อ variant, จำนวนชื่อที่รับค่า และความครบของทุกกรณี (`E0215`)
    fn check_match_stmt(&mut self, m: &MatchStmt) -> bool {
        let variants = match self.check_expr(&m.scrutinee, None) {
            Some(Type::Result { ok, err }) => {
                let payload = |ty: Type| match ty {
                    Type::Void => Vec::new(),
                    other => vec![other],
                };
                Some(vec![
                    ("Ok".to_string(), payload(*ok)),
                    ("Err".to_string(), payload(*err)),
                ])
            }
            Some(Type::Enum(name)) => self.enums.get(&name).map(|info| {
                info.variants
                    .iter()
                    .map(|v| (v.name.clone(), v.fields.clone()))
                    .collect()
            }),
            Some(other) => {
                self.emit(
                    "E0202",
                    "match_type_mismatch",
                    m.scrutinee.span.clone(),
                    format!(
                        "`match` needs an `enum` or `Result` value, found `{}`",
                        other.display_name()
                    ),
                    format!(
                        "`match` ใช้ได้กับค่าชนิด `enum` หรือ `Result` เท่านั้น แต่พบ `{}`",
                        other.display_name()
                    ),
                );
                None
            }
            None => None,
        };
        // นิพจน์ที่ผิดต้องมี diagnostic แล้ว แต่ยืนยันซ้ำเพื่อไม่ให้ `match` ที่ไม่ได้ตรวจหลุดไป (`P1`)
        let Some(variants) = variants else {
            if self.diagnostics.is_empty() {
                self.emit(
                    "E0202",
                    "match_type_mismatch",
                    m.scrutinee.span.clone(),
                    "cannot determine the type of this `match` value",
                    "ระบุชนิดของค่าที่ `match` ไม่ได้",
                );
            }
            return false;
        };

        let mut seen = BTreeSet::new();
        let mut all_return = true;
        for arm in &m.arms {
            let fields = variants.iter().find(|(n, _)| *n == arm.variant);
            if fields.is_none() {
                let known = Self::quoted_list(variants.iter().map(|(n, _)| n.as_str()));
                self.emit(
                    "E0201",
                    "unknown_variant",
                    arm.variant_span.clone(),
                    format!("no variant `{}` here (expected {known})", arm.variant),
                    format!("ไม่มี variant `{}` (มีเฉพาะ {known})", arm.variant),
                );
            } else if !seen.insert(arm.variant.as_str()) {
                self.emit(
                    "E0215",
                    "duplicate_match_arm",
                    arm.variant_span.clone(),
                    format!("variant `{}` is already handled above", arm.variant),
                    format!("variant `{}` มีแขนรับไปแล้วก่อนหน้านี้", arm.variant),
                );
            }
            if let Some((_, fields)) = fields
                && fields.len() != arm.bindings.len()
            {
                self.emit(
                    "E0202",
                    "wrong_arity",
                    arm.variant_span.clone(),
                    format!(
                        "variant `{}` has {} field(s), but {} name(s) are bound (use `_` to skip a field)",
                        arm.variant,
                        fields.len(),
                        arm.bindings.len()
                    ),
                    format!(
                        "variant `{}` มี {} field แต่เขียนชื่อรับไว้ {} ชื่อ (ใช้ `_` ข้าม field ได้)",
                        arm.variant,
                        fields.len(),
                        arm.bindings.len()
                    ),
                );
            }
            self.push_scope();
            for (i, (name, span)) in arm.bindings.iter().enumerate() {
                if name == "_" {
                    continue;
                }
                if self.scopes.last().is_some_and(|s| s.contains_key(name)) {
                    self.emit(
                        "E0201",
                        "redeclared_variable",
                        span.clone(),
                        format!("name `{name}` is bound twice in this arm"),
                        format!("ชื่อ `{name}` ถูกใช้รับค่าซ้ำในแขนเดียวกัน"),
                    );
                }
                if let Some(ty) = fields.and_then(|(_, f)| f.get(i)) {
                    self.bind_var_with_span(name.clone(), ty.clone(), false, None);
                }
            }
            all_return &= self.check_block(&arm.body, false);
            self.pop_scope();
        }

        let missing: Vec<&str> = variants
            .iter()
            .map(|(n, _)| n.as_str())
            .filter(|n| !seen.contains(n))
            .collect();
        match &m.else_block {
            Some(block) => {
                if missing.is_empty() {
                    self.emit(
                        "E0215",
                        "unreachable_match_else",
                        block.span.clone(),
                        "`else` has nothing left to handle: every variant already has an arm",
                        "`else` ไม่มีอะไรเหลือให้รับ เพราะทุก variant มีแขนของตัวเองแล้ว",
                    );
                }
                all_return &= self.check_block(block, true);
            }
            None if !missing.is_empty() => {
                let list = Self::quoted_list(missing.into_iter());
                self.emit(
                    "E0215",
                    "non_exhaustive_match",
                    m.scrutinee.span.clone(),
                    format!("`match` does not handle {list}; add the missing arm(s) or `else`"),
                    format!("`match` ยังไม่ครบทุกกรณี ขาด {list} ให้เพิ่มแขนที่ขาดหรือ `else`"),
                );
            }
            None => {}
        }
        all_return
    }

    /// จัดรูปแบบรายชื่อชื่อเป็นสตริงคั่นด้วยจุลภาคพร้อม backtick สำหรับข้อความ error
    fn quoted_list<'n>(names: impl Iterator<Item = &'n str>) -> String {
        names
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// ตรวจลูป `for` ทั้ง 3 รูปแบบ พร้อมเพิ่ม/ลด `loop_depth` สำหรับ `break`/`continue`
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

    /// ตรวจว่าเป็น literal ที่ยังไม่มีชนิดตายตัว (จำนวนเต็ม หน่วย หรือทศนิยม)
    fn is_untyped_literal(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::IntLit(_) | ExprKind::UnitLit { .. } | ExprKind::FloatLit(_) => true,
            // `-1 ^ a` และ `~0x0f & a` ให้ชนิดตาม `a` เหมือน `1 ^ a` (`BUG-035`, `D-042`)
            ExprKind::Unary {
                op: UnaryOp::Neg | UnaryOp::BitNot,
                operand,
            } => Self::is_untyped_literal(operand),
            _ => false,
        }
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
            ExprKind::ByteLit(_) => Type::U8,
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
            ExprKind::Spawn { expr: inner } => self.check_spawn(inner, &expr.span)?,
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
            ExprKind::Field { base, name } => {
                // Unit variant ของ generic enum: ต้องอนุมาน concrete enum จากบริบท (`D-018`)
                if let ExprKind::Ident(enum_name) = &base.kind
                    && let Some(template) = self.generic_enums.get(enum_name).cloned()
                {
                    let Some(v) = template.variants.iter().find(|v| v.name == *name) else {
                        self.emit(
                            "E0201",
                            "unknown_variant",
                            expr.span.clone(),
                            format!("enum `{enum_name}` has no variant `{name}`"),
                            format!("enum `{enum_name}` ไม่มี variant `{name}`"),
                        );
                        return None;
                    };
                    if !v.fields.is_empty() {
                        self.emit(
                            "E0202",
                            "enum_variant_needs_args",
                            expr.span.clone(),
                            format!(
                                "enum variant `{enum_name}.{name}` expects {} field value(s); construct it with `{enum_name}.{name}(...)`",
                                v.fields.len()
                            ),
                            format!(
                                "variant `{enum_name}.{name}` ต้องระบุค่า {} ตัวผ่าน `{enum_name}.{name}(...)`",
                                v.fields.len()
                            ),
                        );
                        return None;
                    }
                    let Some(expected_ty) = expected else {
                        self.emit(
                            "E0212",
                            "cannot_infer_type_argument",
                            expr.span.clone(),
                            format!(
                                "cannot infer type arguments for generic enum `{enum_name}`; add a contextual type"
                            ),
                            format!(
                                "ไม่สามารถอนุมาน type argument ของ generic enum `{enum_name}` ได้; ต้องมีชนิดจากบริบท"
                            ),
                        );
                        return None;
                    };
                    let Type::Enum(mangled) = expected_ty else {
                        self.emit_type_mismatch(expr, expected_ty, &Type::Enum(enum_name.clone()));
                        return None;
                    };
                    let is_instance = mangled.strip_prefix(&format!("{enum_name}$")).is_some();
                    if !is_instance || !self.enums.contains_key(mangled) {
                        self.emit(
                            "E0212",
                            "generic_type_mismatch",
                            expr.span.clone(),
                            format!(
                                "expected `{enum_name}[...]` contextual type, found `{}`",
                                expected_ty.display_name()
                            ),
                            format!(
                                "คาดว่าบริบทเป็นชนิด `{enum_name}[...]` แต่พบ `{}`",
                                expected_ty.display_name()
                            ),
                        );
                        return None;
                    }
                    let concrete_ok = self
                        .enums
                        .get(mangled)
                        .is_some_and(|info| info.variants.iter().any(|v| v.name == *name));
                    if !concrete_ok {
                        self.emit(
                            "E0201",
                            "unknown_variant",
                            expr.span.clone(),
                            format!("enum `{mangled}` has no variant `{name}`"),
                            format!("enum `{mangled}` ไม่มี variant `{name}`"),
                        );
                        return None;
                    }
                    self.rewrites.enum_units.push((
                        expr.span.clone(),
                        mangled.clone(),
                        name.clone(),
                    ));
                    return Some(Type::Enum(mangled.clone()));
                }
                if let ExprKind::Ident(enum_name) = &base.kind
                    && let Some(info) = self.enums.get(enum_name).cloned()
                {
                    if name == "tag" {
                        self.emit(
                            "E0202",
                            "enum_tag_needs_value",
                            expr.span.clone(),
                            "`.tag` must be accessed on an enum value, not the type name",
                            "`.tag` ต้องอ่านจากค่าของ enum ไม่ใช่ชื่อชนิด",
                        );
                        return None;
                    }
                    if let Some(v) = info.variants.iter().find(|v| v.name == *name) {
                        if !v.fields.is_empty() {
                            self.emit(
                                "E0202",
                                "enum_variant_needs_args",
                                expr.span.clone(),
                                format!(
                                    "enum variant `{enum_name}.{name}` expects {} field value(s); construct it with `{enum_name}.{name}(...)`",
                                    v.fields.len()
                                ),
                                format!(
                                    "variant `{enum_name}.{name}` ต้องระบุค่า {} ตัวผ่าน `{enum_name}.{name}(...)`",
                                    v.fields.len()
                                ),
                            );
                            return None;
                        }
                        self.rewrites.enum_units.push((
                            expr.span.clone(),
                            enum_name.clone(),
                            name.clone(),
                        ));
                        return Some(Type::Enum(enum_name.clone()));
                    }
                    self.emit(
                        "E0201",
                        "unknown_variant",
                        expr.span.clone(),
                        format!("enum `{enum_name}` has no variant `{name}`"),
                        format!("enum `{enum_name}` ไม่มี variant `{name}`"),
                    );
                    return None;
                }
                self.check_field_type(base, name, &expr.span)?
            }
            ExprKind::Try { expr: inner } => {
                if self.defer_depth > 0 {
                    self.emit_invalid_defer_control_flow(expr.span.clone(), "?");
                    let _ = self.check_expr(inner, None);
                    return None;
                }
                self.exits_seen += 1;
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
            ExprKind::Slice { base, start, end } => {
                let base_ty = self.check_expr(base, None)?;
                for bound in [start, end].into_iter().flatten() {
                    let _ = self.check_expr(bound, Some(&Type::Usize));
                }
                if !matches!(base_ty, Type::Slice(_) | Type::Str) {
                    self.emit(
                        "E0202",
                        "invalid_slice",
                        base.span.clone(),
                        format!(
                            "cannot slice type `{}` (expected slice or `str`)",
                            base_ty.display_name()
                        ),
                        format!(
                            "ไม่สามารถตัดช่วงชนิด `{}` (รองรับเฉพาะ slice และ `str`)",
                            base_ty.display_name()
                        ),
                    );
                    return None;
                }
                base_ty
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
                self.require_capability(
                    "unsafe",
                    &expr.span,
                    "`unsafe { ... }` blocks",
                    "บล็อก `unsafe { ... }`",
                );
                self.unsafe_depth += 1;
                let known = self.stuck_loops.len();
                let ty = self.check_unsafe_expr_block(block, expected);
                // บล็อกนี้เป็นค่าของคำสั่งที่ครอบอยู่ คำสั่งนั้นจึงเป็นผู้ปิดเส้นทาง
                self.stuck_loops.truncate(known);
                self.unsafe_depth -= 1;
                ty?
            }
            ExprKind::GenericStructLit {
                name,
                type_args,
                fields,
            } => {
                let te = TypeExpr {
                    kind: TypeKind::UserGeneric {
                        name: name.clone(),
                        args: type_args.clone(),
                    },
                    span: expr.span.clone(),
                };
                let resolved = self.resolve_type_expr(&te)?;
                let Type::Struct(mangled) = resolved.clone() else {
                    self.emit(
                        "E0202",
                        "generic_literal_not_struct",
                        expr.span.clone(),
                        format!("`{name}[...]` is not a struct type"),
                        format!("`{name}[...]` ไม่ใช่ชนิด struct"),
                    );
                    return None;
                };
                let _ = self.check_struct_lit(&mangled, fields, &expr.span)?;
                self.rewrites
                    .literals
                    .push((expr.span.clone(), mangled.clone()));
                resolved
            }
            ExprKind::EnumVariant {
                enum_name,
                variant,
                args,
            } => {
                let info = self.enums.get(enum_name)?.clone();
                let Some(v) = info.variants.iter().find(|v| v.name == *variant) else {
                    self.emit(
                        "E0201",
                        "unknown_variant",
                        expr.span.clone(),
                        format!("enum `{enum_name}` has no variant `{variant}`"),
                        format!("enum `{enum_name}` ไม่มี variant `{variant}`"),
                    );
                    return None;
                };
                if args.len() != v.fields.len() {
                    self.emit(
                        "E0202",
                        "wrong_arity",
                        expr.span.clone(),
                        format!(
                            "enum variant `{enum_name}.{variant}` expects {} argument(s), found {}",
                            v.fields.len(),
                            args.len()
                        ),
                        format!(
                            "variant `{enum_name}.{variant}` ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                            v.fields.len(),
                            args.len()
                        ),
                    );
                    return None;
                }
                for (a, fty) in args.iter().zip(v.fields.iter()) {
                    let _ = self.check_expr(a, Some(fty));
                }
                Type::Enum(enum_name.clone())
            }
            ExprKind::PointerCast {
                target,
                expr: inner,
            } => {
                if self.unsafe_depth == 0 {
                    self.emit_unsafe_required(
                        expr.span.clone(),
                        "(*const T)(p)".to_string(),
                        "pointer cast requires an `unsafe` block",
                        "การ cast pointer ต้องอยู่ภายในบล็อก `unsafe { ... }`",
                    );
                }
                let target_ty = self.resolve_type_expr(target)?;
                if !matches!(target_ty, Type::ConstPtr(_) | Type::MutPtr(_)) {
                    self.emit(
                        "E0202",
                        "invalid_pointer_cast",
                        expr.span.clone(),
                        format!(
                            "pointer cast target must be a pointer type, found `{}`",
                            target_ty.display_name()
                        ),
                        format!(
                            "ชนิดปลายทางของ pointer cast ต้องเป็น pointer แต่พบ `{}`",
                            target_ty.display_name()
                        ),
                    );
                    return None;
                }
                let src_ty = self.check_expr(inner, None)?;
                let ok = match (&src_ty, &target_ty) {
                    (Type::ConstPtr(a), Type::ConstPtr(b))
                    | (Type::ConstPtr(a), Type::MutPtr(b))
                    | (Type::MutPtr(a), Type::ConstPtr(b))
                    | (Type::MutPtr(a), Type::MutPtr(b)) => a == b,
                    _ => false,
                };
                if !ok {
                    self.emit(
                        "E0202",
                        "invalid_pointer_cast",
                        expr.span.clone(),
                        format!(
                            "cannot cast `{}` to `{}` (pointer pointee must match)",
                            src_ty.display_name(),
                            target_ty.display_name()
                        ),
                        format!(
                            "ไม่สามารถ cast `{}` เป็น `{}` ได้ (ชนิดปลายทางต้องตรงกัน)",
                            src_ty.display_name(),
                            target_ty.display_name()
                        ),
                    );
                    return None;
                }
                target_ty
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

    /// ตรวจบล็อก `unsafe { ... }` แบบคืนค่า (expression block) ภายใต้ `unsafe_depth` ที่เพิ่มแล้ว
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

    /// ตรวจชนิดและสิทธิ์ `unsafe` ของตัวดำเนินการ unary (`-`, `!`, `*`, `&`)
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
            UnaryOp::BitNot => {
                let ty = self.check_expr(operand, expected)?;
                if ty.is_int() {
                    return Some(ty);
                }
                let (hint_en, hint_th) = if ty == Type::Bool {
                    ("; use `!` for `bool`", " ให้ใช้ `!` กับ `bool`")
                } else {
                    ("", "")
                };
                self.emit(
                    "E0202",
                    "invalid_unary_op",
                    span.clone(),
                    format!(
                        "unary `~` requires integer type, found `{}`{hint_en}",
                        ty.display_name()
                    ),
                    format!(
                        "ตัวดำเนินการ `~` ใช้ได้กับจำนวนเต็มเท่านั้น (พบ `{}`){hint_th}",
                        ty.display_name()
                    ),
                );
                None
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

    /// ตรวจชนิดของตัวดำเนินการ binary พร้อมอนุมานชนิด untyped literal และกัน `"a" + "b"`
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
            BinaryOp::Eq | BinaryOp::Ne if lty.supports_equality() => Some(Type::Bool),
            BinaryOp::Eq | BinaryOp::Ne => {
                self.emit(
                    "E0202",
                    "invalid_binary_op",
                    span.clone(),
                    format!(
                        "`==` and `!=` compare numbers, `bool`, `str`, pointers and handles, found `{}`; compare the fields you need",
                        lty.display_name()
                    ),
                    format!(
                        "`==` และ `!=` ใช้กับตัวเลข `bool` `str` pointer และ handle เท่านั้น (พบ `{}`) ให้เทียบทีละฟิลด์ที่ต้องการ",
                        lty.display_name()
                    ),
                );
                None
            }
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
                } else if op == BinaryOp::Add && lty == Type::Str {
                    self.emit(
                        "E0202",
                        "invalid_binary_op",
                        span.clone(),
                        "`str` has no `+`; join text with `arena_str(a, b)` inside `@arena`",
                        "`str` ไม่มี `+` ให้ต่อข้อความด้วย `arena_str(a, b)` ใน `@arena`",
                    );
                    None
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

    /// ตรวจ `spawn f(args...)` ตาม `docs/spec/05-concurrency.md` §2–§3 (`D-041`)
    fn check_spawn(&mut self, inner: &Expr, span: &Span) -> Option<Type> {
        if self.defer_depth > 0 {
            self.emit(
                "E0213",
                "invalid_control_flow_in_defer",
                span.clone(),
                "`spawn` is forbidden inside `defer`",
                "ห้ามใช้ `spawn` ภายในบล็อก `defer`",
            );
            return None;
        }
        if self.scope_depth == 0 {
            self.emit(
                "E0250",
                "spawn_outside_scope",
                span.clone(),
                "`spawn` must be used inside a `@scope { ... }` block",
                "ต้องใช้ `spawn` ภายในบล็อก `@scope { ... }` เท่านั้น",
            );
            return None;
        }
        let ExprKind::Call { callee, args } = &inner.kind else {
            self.emit(
                "E0252",
                "invalid_spawn_target",
                inner.span.clone(),
                "`spawn` requires a direct function call (`spawn f(args...)`)",
                "`spawn` รับเฉพาะการเรียกฟังก์ชันโดยตรง (`spawn f(args...)`)",
            );
            let _ = self.check_expr(inner, None);
            return None;
        };
        let is_user_fn = matches!(
            &callee.kind,
            ExprKind::Ident(name)
                if (self.functions.contains_key(name)
                    && !self.functions.get(name).is_some_and(|s| s.is_extern))
                    || self.generic_funcs.contains_key(name)
        );
        if !is_user_fn {
            self.emit(
                "E0252",
                "invalid_spawn_target",
                callee.span.clone(),
                "`spawn` only accepts a direct call to a user-defined function",
                "`spawn` รองรับเฉพาะการเรียกฟังก์ชันที่ผู้ใช้ประกาศโดยตรงเท่านั้น",
            );
            let _ = self.check_call(callee, args, None, &inner.span);
            return None;
        }
        let ret_ty = self.check_call(callee, args, None, &inner.span)?;
        if self.unsafe_depth == 0 {
            let resolved_fn_name = self
                .rewrites
                .calls
                .iter()
                .rev()
                .find(|(s, _)| s == &inner.span)
                .map(|(_, m)| m.clone())
                .or_else(|| match &callee.kind {
                    ExprKind::Ident(n) => Some(n.clone()),
                    _ => None,
                });
            if let Some(params) =
                resolved_fn_name.and_then(|n| self.functions.get(&n).map(|s| s.params.clone()))
            {
                for (arg, param) in args.iter().zip(params.iter()) {
                    if param.contains_raw_pointer(&self.structs, &self.enums) {
                        self.emit(
                            "E0251",
                            "raw_pointer_crosses_spawn",
                            arg.span.clone(),
                            format!(
                                "cannot pass raw pointer value of type `{}` across `spawn` outside `unsafe`",
                                param.display_name()
                            ),
                            format!(
                                "ห้ามส่งค่าชนิด `{}` ที่มี raw pointer ข้าม `spawn` นอกบล็อก `unsafe`",
                                param.display_name()
                            ),
                        );
                    }
                }
            }
            if ret_ty.contains_raw_pointer(&self.structs, &self.enums) {
                self.emit(
                    "E0251",
                    "raw_pointer_crosses_spawn",
                    span.clone(),
                    format!(
                        "spawned function cannot return raw pointer value of type `{}` outside `unsafe`",
                        ret_ty.display_name()
                    ),
                    format!(
                        "ฟังก์ชันที่แตกด้วย `spawn` ห้ามคืนค่าชนิด `{}` ที่มี raw pointer นอกบล็อก `unsafe`",
                        ret_ty.display_name()
                    ),
                );
            }
        }
        Some(Type::Task(Box::new(ret_ty)))
    }

    /// ตรวจการเรียก built-in (`arena_*`, `slotmap_new`, `Ok`/`Err`), cast, `std/*`, method และฟังก์ชันทั่วไป
    fn check_call(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<Type> {
        // Enum variant construction `Shape.Circle(7)` (`D-018`)
        if let ExprKind::Field { base, name } = &callee.kind
            && let ExprKind::Ident(enum_name) = &base.kind
            && self.generic_enums.contains_key(enum_name)
        {
            let template = self.generic_enums.get(enum_name).cloned()?;
            let Some(tv) = template.variants.iter().find(|v| v.name == *name).cloned() else {
                self.emit(
                    "E0201",
                    "unknown_variant",
                    span.clone(),
                    format!("enum `{enum_name}` has no variant `{name}`"),
                    format!("enum `{enum_name}` ไม่มี variant `{name}`"),
                );
                return None;
            };
            if args.len() != tv.fields.len() {
                self.emit(
                    "E0202",
                    "wrong_arity",
                    span.clone(),
                    format!(
                        "enum variant `{enum_name}.{name}` expects {} argument(s), found {}",
                        tv.fields.len(),
                        args.len()
                    ),
                    format!(
                        "variant `{enum_name}.{name}` ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                        tv.fields.len(),
                        args.len()
                    ),
                );
                return None;
            }
            if let Some(Type::Enum(mangled)) = expected
                && mangled.strip_prefix(&format!("{enum_name}$")).is_some()
                && let Some(info) = self.enums.get(mangled).cloned()
                && let Some(cv) = info.variants.iter().find(|v| v.name == *name).cloned()
            {
                for (arg, expected_ty) in args.iter().zip(cv.fields.iter()) {
                    let _ = self.check_expr(&arg.expr, Some(expected_ty));
                }
                self.rewrites
                    .enum_calls
                    .push((span.clone(), mangled.clone(), name.clone()));
                return Some(Type::Enum(mangled.clone()));
            }
            let param_names: BTreeSet<String> =
                template.generics.iter().map(|g| g.name.clone()).collect();
            let mut subst: BTreeMap<String, TypeExpr> = BTreeMap::new();
            let mut failed = false;
            for (field_ty, arg) in tv.fields.iter().zip(args.iter()) {
                let concrete_field = Self::type_expr_fully_concrete(field_ty, &param_names);
                let mut expected_concrete = None;
                if concrete_field {
                    expected_concrete = self.resolve_from_template(field_ty, span);
                } else {
                    let sub = transform::substitute_type_expr(field_ty, &subst);
                    if Self::is_literal_like(&arg.expr)
                        && Self::type_expr_fully_concrete(&sub, &param_names)
                    {
                        expected_concrete = self.resolve_from_template(&sub, span);
                    }
                }
                let actual = self.check_expr(&arg.expr, expected_concrete.as_ref());
                let Some(actual) = actual else {
                    failed = true;
                    continue;
                };
                match Self::unify_generic_type(
                    &self.generic_type_args,
                    field_ty,
                    &actual,
                    &param_names,
                    &mut subst,
                ) {
                    Ok(()) => {}
                    Err(msg) => {
                        failed = true;
                        self.emit(
                            "E0212",
                            "conflicting_type_arguments",
                            arg.expr.span.clone(),
                            format!(
                                "conflicting type arguments for generic enum `{enum_name}`: {msg}"
                            ),
                            format!("type argument ของ generic enum `{enum_name}` ขัดกัน: {msg}"),
                        );
                    }
                }
            }
            if failed {
                return None;
            }
            let mut arg_types = Vec::with_capacity(template.generics.len());
            let mut arg_exprs = Vec::with_capacity(template.generics.len());
            for g in &template.generics {
                let Some(te) = subst.get(&g.name).cloned() else {
                    self.emit(
                        "E0212",
                        "cannot_infer_type_argument",
                        span.clone(),
                        format!(
                            "cannot infer type argument `{}` for generic enum `{enum_name}`",
                            g.name
                        ),
                        format!(
                            "ไม่สามารถอนุมาน type argument `{}` ของ generic enum `{enum_name}` ได้",
                            g.name
                        ),
                    );
                    return None;
                };
                let ty = self.resolve_from_template(&te, span)?;
                arg_types.push(ty);
                arg_exprs.push(te);
            }
            let Type::Enum(mangled) =
                self.instantiate_generic_type(enum_name, &arg_types, &arg_exprs, span)?
            else {
                return None;
            };
            self.rewrites
                .enum_calls
                .push((span.clone(), mangled.clone(), name.clone()));
            return Some(Type::Enum(mangled));
        }
        if let ExprKind::Field { base, name } = &callee.kind
            && let ExprKind::Ident(enum_name) = &base.kind
            && let Some(info) = self.enums.get(enum_name).cloned()
        {
            let Some(v) = info.variants.iter().find(|v| v.name == *name).cloned() else {
                self.emit(
                    "E0201",
                    "unknown_variant",
                    span.clone(),
                    format!("enum `{enum_name}` has no variant `{name}`"),
                    format!("enum `{enum_name}` ไม่มี variant `{name}`"),
                );
                return None;
            };
            if args.len() != v.fields.len() {
                self.emit(
                    "E0202",
                    "wrong_arity",
                    span.clone(),
                    format!(
                        "enum variant `{enum_name}.{name}` expects {} argument(s), found {}",
                        v.fields.len(),
                        args.len()
                    ),
                    format!(
                        "variant `{enum_name}.{name}` ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                        v.fields.len(),
                        args.len()
                    ),
                );
                return None;
            }
            for (arg, expected_ty) in args.iter().zip(v.fields.iter()) {
                let _ = self.check_expr(&arg.expr, Some(expected_ty));
            }
            self.rewrites
                .enum_calls
                .push((span.clone(), enum_name.clone(), name.clone()));
            return Some(Type::Enum(enum_name.clone()));
        }
        // Stdlib module calls (`text.*`, `io.*`, `collections.*`, `os.*`, `net.*`, `clock.*`, `fs.*`) — `D-022`
        if let ExprKind::Field { base, name } = &callee.kind
            && let ExprKind::Ident(alias) = &base.kind
            && self.lookup_var(alias).is_none()
            && matches!(
                alias.as_str(),
                "text" | "io" | "collections" | "os" | "net" | "clock" | "fs" | "process" | "fmt"
            )
        {
            return self.check_std_call(alias, name, args, expected, span);
        }

        // Method calls บนชนิด built-in `testing.T`, `SlotMap[T]`, `Vec[T]`, `Map[K, V]`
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

        // built-in constructor `vec_new(cap)` / `map_new(cap)` เมื่อ `use std/collections`
        if name == "vec_new" && self.imported_std.contains("collections") {
            return self.check_vec_new(args, expected, span);
        }
        if name == "map_new" && self.imported_std.contains("collections") {
            return self.check_map_new(args, expected, span);
        }

        if let Some(op) = FloatOp::from_internal_name(name) {
            let [arg] = args else {
                return None;
            };
            let _ = self.check_expr(&arg.expr, Some(&op.operand_type()));
            return Some(op.result_type());
        }

        // built-in constructor `chan_new(cap)` สำหรับ bounded `Channel[T]` (`D-041`)
        if name == "chan_new" {
            return self.check_chan_new(args, expected, span);
        }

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
            if args.is_empty() || args.len() > 2 {
                self.emit(
                    "E0202",
                    "wrong_arity",
                    span.clone(),
                    format!(
                        "`slotmap_new(...)` expects 1 or 2 arguments, found {}",
                        args.len()
                    ),
                    format!(
                        "`slotmap_new(...)` ต้องการ 1 หรือ 2 อาร์กิวเมนต์ แต่พบ {}",
                        args.len()
                    ),
                );
                return None;
            }
            let _ = self.check_expr(&args[0].expr, Some(&Type::Usize));
            if let Some(flag) = args.get(1) {
                let is_ident = matches!(&flag.expr.kind, ExprKind::Ident(n) if n == "zero_on_free");
                if !is_ident {
                    self.emit(
                        "E0202",
                        "invalid_slotmap_flag",
                        flag.expr.span.clone(),
                        "second argument of `slotmap_new` must be the identifier `zero_on_free`",
                        "อาร์กิวเมนต์ที่สองของ `slotmap_new` ต้องเป็น identifier `zero_on_free` เท่านั้น",
                    );
                    return None;
                }
            }
            return expected.cloned();
        }

        // built-in intrinsics ของ `@arena`: `arena_alloc(len)` และ `arena_str(a, b, ...)`
        if matches!(name.as_str(), "arena_alloc" | "arena_str") {
            if !self.require_arena(name, span) {
                return None;
            }
            if name == "arena_str" {
                if args.is_empty() {
                    self.emit(
                        "E0202",
                        "wrong_arity",
                        span.clone(),
                        "`arena_str(...)` expects at least 1 argument, found 0",
                        "`arena_str(...)` ต้องการอย่างน้อย 1 อาร์กิวเมนต์ แต่พบ 0",
                    );
                    return None;
                }
                self.check_text_args(args, "`arena_str` joins", "`arena_str` ต่อ");
                return Some(Type::Str);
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

        // Generic function monomorphization (`D-018`): infer type args from arguments
        if self.generic_funcs.contains_key(name) && !self.functions.contains_key(name) {
            return self.check_generic_call(name, args, span);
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
        if sig.is_extern {
            self.require_capability(
                "ffi",
                span,
                &format!("calling extern function `{name}`"),
                &format!("การเรียกฟังก์ชัน extern `{name}`"),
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
                    if let Some(actual_ty) = self.check_inout_arg(&arg.expr)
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

    /// ตรวจว่าทุกค่าแปลงเป็นข้อความได้ ใช้ร่วมกันระหว่าง `io.print*` (`D-029`) และ `arena_str` (`D-032`)
    fn check_text_args(&mut self, args: &[CallArg], what_en: &str, what_th: &str) {
        for arg in args {
            let Some(ty) = self.check_expr(&arg.expr, None) else {
                continue;
            };
            if !(ty.is_numeric() || matches!(ty, Type::Str | Type::Bool)) {
                self.emit(
                    "E0202",
                    "type_mismatch",
                    arg.expr.span.clone(),
                    format!(
                        "{what_en} `str`, numbers and `bool`, found `{}`",
                        ty.display_name()
                    ),
                    format!(
                        "{what_th}ได้เฉพาะ `str`, ตัวเลข และ `bool` แต่พบ `{}`",
                        ty.display_name()
                    ),
                );
            }
        }
    }

    /// อนุมาน type argument ของการเรียก generic function และเข้าคิว monomorphization
    fn check_generic_call(&mut self, name: &str, args: &[CallArg], span: &Span) -> Option<Type> {
        let template = self.generic_funcs.get(name).cloned()?;
        if template.params.len() != args.len() {
            self.emit(
                "E0202",
                "wrong_arity",
                span.clone(),
                format!(
                    "function `{name}` expects {} argument(s), found {}",
                    template.params.len(),
                    args.len()
                ),
                format!(
                    "ฟังก์ชัน `{name}` ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                    template.params.len(),
                    args.len()
                ),
            );
            return None;
        }
        let param_names: BTreeSet<String> =
            template.generics.iter().map(|g| g.name.clone()).collect();
        let mut subst: BTreeMap<String, TypeExpr> = BTreeMap::new();
        let mut failed = false;
        for (p, arg) in template.params.iter().zip(args.iter()) {
            let concrete_param = Self::type_expr_fully_concrete(&p.ty, &param_names);
            let mut expected_concrete = None;
            if concrete_param {
                expected_concrete = self.resolve_from_template(&p.ty, span);
            } else {
                let sub = transform::substitute_type_expr(&p.ty, &subst);
                if Self::is_literal_like(&arg.expr)
                    && Self::type_expr_fully_concrete(&sub, &param_names)
                {
                    expected_concrete = self.resolve_from_template(&sub, span);
                }
            }
            let actual = if p.mode == ParamMode::Inout && arg.mode == ParamMode::Inout {
                self.check_inout_arg(&arg.expr)
            } else if expected_concrete.is_some() {
                self.check_expr(&arg.expr, expected_concrete.as_ref())
            } else {
                self.check_expr(&arg.expr, None)
            };
            let Some(actual) = actual else {
                failed = true;
                continue;
            };
            if let Some(exp) = &expected_concrete
                && p.mode != ParamMode::Inout
                && &actual != exp
            {
                failed = true;
                continue;
            }
            match Self::unify_generic_type(
                &self.generic_type_args,
                &p.ty,
                &actual,
                &param_names,
                &mut subst,
            ) {
                Ok(()) => {}
                Err(msg) => {
                    failed = true;
                    self.emit(
                        "E0212",
                        "conflicting_type_arguments",
                        arg.expr.span.clone(),
                        format!("conflicting type arguments for generic function `{name}`: {msg}"),
                        format!("type argument ของฟังก์ชัน generic `{name}` ขัดกัน: {msg}"),
                    );
                }
            }
        }
        if failed {
            return None;
        }
        let mut arg_type_names = Vec::with_capacity(template.generics.len());
        let mut ordered_exprs = Vec::with_capacity(template.generics.len());
        for g in &template.generics {
            let Some(te) = subst.get(&g.name).cloned() else {
                self.emit(
                    "E0212",
                    "cannot_infer_type_argument",
                    span.clone(),
                    format!(
                        "cannot infer type argument `{}` for generic function `{name}`",
                        g.name
                    ),
                    format!(
                        "ไม่สามารถอนุมาน type argument `{}` ของฟังก์ชัน generic `{name}` ได้",
                        g.name
                    ),
                );
                return None;
            };
            let ty = self.resolve_from_template(&te, span)?;
            arg_type_names.push(ty.display_name());
            ordered_exprs.push(te);
        }
        let mangled = format!("{name}${}", arg_type_names.join(","));
        if !self.functions.contains_key(&mangled) && !self.pending_funcs.contains_key(&mangled) {
            if self.is_endless_generic(name, &mangled, span) {
                return None;
            }
            let spec = transform::specialize_func(&template, &mangled, &subst);
            let mut params = Vec::new();
            let mut param_modes = Vec::new();
            for p in &spec.params {
                if let Some(t) = self.resolve_from_template(&p.ty, span) {
                    params.push(t);
                    param_modes.push(p.mode);
                }
            }
            let ret = spec
                .return_type
                .as_ref()
                .and_then(|rt| self.resolve_from_template(rt, span))
                .unwrap_or(Type::Void);
            self.functions.insert(
                mangled.clone(),
                FuncSig {
                    name: mangled.clone(),
                    params,
                    param_modes,
                    ret,
                    is_extern: false,
                    is_variadic: false,
                    span: spec.span.clone(),
                },
            );
            self.pending_order.push_back(mangled.clone());
            self.pending_funcs.insert(mangled.clone(), spec);
        }
        self.std_errors.record_call(&template, &mangled, span);
        let sig = self.functions.get(&mangled)?.clone();
        self.rewrites.calls.push((span.clone(), mangled));
        Some(sig.ret)
    }

    /// ตรวจว่า `TypeExpr` ไม่มี type parameter ค้างอยู่หลังการแทนที่
    fn type_expr_fully_concrete(ty: &TypeExpr, params: &BTreeSet<String>) -> bool {
        match &ty.kind {
            TypeKind::Named(n) => !params.contains(n),
            TypeKind::ConstPtr(inner) | TypeKind::MutPtr(inner) => {
                Self::type_expr_fully_concrete(inner, params)
            }
            TypeKind::Slice(inner)
            | TypeKind::SlotMap(inner)
            | TypeKind::Handle(inner)
            | TypeKind::Task(inner)
            | TypeKind::Channel(inner) => Self::type_expr_fully_concrete(inner, params),
            TypeKind::CancelToken => true,
            TypeKind::Result { ok, err } => {
                Self::type_expr_fully_concrete(ok, params)
                    && Self::type_expr_fully_concrete(err, params)
            }
            TypeKind::UserGeneric { args, .. } => args
                .iter()
                .all(|a| Self::type_expr_fully_concrete(a, params)),
        }
    }

    /// ตรวจว่า expression เป็น literal หรือ unary negation ของ literal (ใช้ประกอบการ infer generic)
    fn is_literal_like(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::StrLit(_) | ExprKind::BoolLit(_) => true,
            _ => Self::is_untyped_literal(expr),
        }
    }

    /// เปรียบเทียบโครงสร้าง `TypeExpr` สองตัวว่าแทนชนิดเดียวกันหรือไม่
    fn type_expr_equivalent(a: &TypeExpr, b: &TypeExpr) -> bool {
        match (&a.kind, &b.kind) {
            (TypeKind::Named(x), TypeKind::Named(y)) => x == y,
            (TypeKind::ConstPtr(x), TypeKind::ConstPtr(y)) => Self::type_expr_equivalent(x, y),
            (TypeKind::MutPtr(x), TypeKind::MutPtr(y)) => Self::type_expr_equivalent(x, y),
            (TypeKind::Slice(x), TypeKind::Slice(y)) => Self::type_expr_equivalent(x, y),
            (TypeKind::SlotMap(x), TypeKind::SlotMap(y)) => Self::type_expr_equivalent(x, y),
            (TypeKind::Handle(x), TypeKind::Handle(y)) => Self::type_expr_equivalent(x, y),
            (TypeKind::Task(x), TypeKind::Task(y)) => Self::type_expr_equivalent(x, y),
            (TypeKind::CancelToken, TypeKind::CancelToken) => true,
            (TypeKind::Channel(x), TypeKind::Channel(y)) => Self::type_expr_equivalent(x, y),
            (TypeKind::Result { ok: ao, err: ae }, TypeKind::Result { ok: bo, err: be }) => {
                Self::type_expr_equivalent(ao, bo) && Self::type_expr_equivalent(ae, be)
            }
            (
                TypeKind::UserGeneric { name: an, args: aa },
                TypeKind::UserGeneric { name: bn, args: ba },
            ) => {
                an == bn
                    && aa.len() == ba.len()
                    && aa
                        .iter()
                        .zip(ba.iter())
                        .all(|(x, y)| Self::type_expr_equivalent(x, y))
            }
            _ => false,
        }
    }

    /// จัดรูปแบบ `TypeExpr` แบบย่อสำหรับข้อความ diagnostic ของ generic unification
    fn format_type_expr_brief(ty: &TypeExpr) -> String {
        match &ty.kind {
            TypeKind::Named(n) => n.clone(),
            TypeKind::ConstPtr(i) => format!("*const {}", Self::format_type_expr_brief(i)),
            TypeKind::MutPtr(i) => format!("*mut {}", Self::format_type_expr_brief(i)),
            TypeKind::Slice(i) => format!("[]{}", Self::format_type_expr_brief(i)),
            TypeKind::Result { ok, err } => format!(
                "Result[{}, {}]",
                Self::format_type_expr_brief(ok),
                Self::format_type_expr_brief(err)
            ),
            TypeKind::SlotMap(i) => format!("SlotMap[{}]", Self::format_type_expr_brief(i)),
            TypeKind::Handle(i) => format!("Handle[{}]", Self::format_type_expr_brief(i)),
            TypeKind::Task(i) => format!("Task[{}]", Self::format_type_expr_brief(i)),
            TypeKind::CancelToken => "CancelToken".to_string(),
            TypeKind::Channel(i) => format!("Channel[{}]", Self::format_type_expr_brief(i)),
            TypeKind::UserGeneric { name, args } => format!(
                "{}[{}]",
                name,
                args.iter()
                    .map(Self::format_type_expr_brief)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// จับคู่ชนิดพารามิเตอร์ generic (`param_ty`) กับชนิดอาร์กิวเมนต์จริง (`arg_ty`) เพื่อเติม `subst`
    fn unify_generic_type(
        generic_args: &BTreeMap<String, Vec<Type>>,
        template: &TypeExpr,
        actual: &Type,
        params: &BTreeSet<String>,
        subst: &mut BTreeMap<String, TypeExpr>,
    ) -> Result<(), String> {
        match &template.kind {
            TypeKind::Named(n) if params.contains(n) => {
                let te = Self::type_to_type_expr(actual, template.span.clone());
                if let Some(prev) = subst.get(n) {
                    if !Self::type_expr_equivalent(prev, &te) {
                        return Err(format!(
                            "`{n}` inferred as both `{}` and `{}`",
                            Self::format_type_expr_brief(prev),
                            Self::format_type_expr_brief(&te)
                        ));
                    }
                } else {
                    subst.insert(n.clone(), te);
                }
                Ok(())
            }
            TypeKind::Named(expected_name) => {
                let expected_ty = if expected_name == "testing.T" {
                    Some(Type::TestingT)
                } else {
                    Type::from_primitive_name(expected_name)
                };
                let matches = if let Some(exp) = expected_ty {
                    actual == &exp
                } else {
                    matches!(actual, Type::Struct(n) | Type::Enum(n) if n == expected_name)
                };
                if matches {
                    Ok(())
                } else {
                    Err(format!(
                        "expected `{expected_name}`, found `{}`",
                        actual.display_name()
                    ))
                }
            }
            TypeKind::ConstPtr(inner) => match actual {
                Type::ConstPtr(a) | Type::MutPtr(a) => {
                    Self::unify_generic_type(generic_args, inner, a, params, subst)
                }
                _ => Err(format!(
                    "expected a pointer for `{}`, found `{}`",
                    Self::format_type_expr_brief(template),
                    actual.display_name()
                )),
            },
            TypeKind::MutPtr(inner) => match actual {
                Type::MutPtr(a) => Self::unify_generic_type(generic_args, inner, a, params, subst),
                _ => Err(format!(
                    "expected a mutable pointer for `{}`, found `{}`",
                    Self::format_type_expr_brief(template),
                    actual.display_name()
                )),
            },
            TypeKind::Slice(elem) => match actual {
                Type::Slice(a) => Self::unify_generic_type(generic_args, elem, a, params, subst),
                _ => Err(format!(
                    "expected slice `{}`, found `{}`",
                    Self::format_type_expr_brief(template),
                    actual.display_name()
                )),
            },
            TypeKind::Result { ok, err } => match actual {
                Type::Result { ok: aok, err: aerr } => {
                    Self::unify_generic_type(generic_args, ok, aok, params, subst)?;
                    Self::unify_generic_type(generic_args, err, aerr, params, subst)
                }
                _ => Err(format!(
                    "expected `{}`, found `{}`",
                    Self::format_type_expr_brief(template),
                    actual.display_name()
                )),
            },
            TypeKind::SlotMap(elem) => match actual {
                Type::SlotMap(a) => Self::unify_generic_type(generic_args, elem, a, params, subst),
                _ => Err(format!(
                    "expected `{}`, found `{}`",
                    Self::format_type_expr_brief(template),
                    actual.display_name()
                )),
            },
            TypeKind::Handle(elem) => match actual {
                Type::Handle(a) => Self::unify_generic_type(generic_args, elem, a, params, subst),
                _ => Err(format!(
                    "expected `{}`, found `{}`",
                    Self::format_type_expr_brief(template),
                    actual.display_name()
                )),
            },
            TypeKind::Task(elem) => match actual {
                Type::Task(a) => Self::unify_generic_type(generic_args, elem, a, params, subst),
                _ => Err(format!(
                    "expected `{}`, found `{}`",
                    Self::format_type_expr_brief(template),
                    actual.display_name()
                )),
            },
            TypeKind::CancelToken => match actual {
                Type::CancelToken => Ok(()),
                _ => Err(format!(
                    "expected `CancelToken`, found `{}`",
                    actual.display_name()
                )),
            },
            TypeKind::Channel(elem) => match actual {
                Type::Channel(a) => Self::unify_generic_type(generic_args, elem, a, params, subst),
                _ => Err(format!(
                    "expected `{}`, found `{}`",
                    Self::format_type_expr_brief(template),
                    actual.display_name()
                )),
            },
            TypeKind::UserGeneric { name: gname, args } => {
                let actual_name = match actual {
                    Type::Struct(n) | Type::Enum(n) => n.as_str(),
                    _ => {
                        return Err(format!(
                            "expected `{}`, found `{}`",
                            Self::format_type_expr_brief(template),
                            actual.display_name()
                        ));
                    }
                };
                if actual_name.strip_prefix(&format!("{gname}$")).is_none() {
                    return Err(format!(
                        "expected `{gname}[...]`, found `{}`",
                        actual.display_name()
                    ));
                }
                let Some(actual_args) = generic_args.get(actual_name) else {
                    return Err(format!(
                        "missing instantiated type arguments for `{actual_name}`"
                    ));
                };
                if actual_args.len() != args.len() {
                    return Err(format!(
                        "expected {} type argument(s) for `{gname}`, found {}",
                        args.len(),
                        actual_args.len()
                    ));
                }
                for (arg_tmpl, actual_arg) in args.iter().zip(actual_args.iter()) {
                    Self::unify_generic_type(generic_args, arg_tmpl, actual_arg, params, subst)?;
                }
                Ok(())
            }
        }
    }

    /// ตรวจและคืนชนิดของการเข้าถึงฟิลด์ (`s.field`, `.len`, `.ptr`, `.is_ok`, unit enum variant)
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
            Type::Enum(_) => match field_name {
                "tag" => Some(Type::U32),
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_field",
                        span.clone(),
                        format!(
                            "type `{}` has no field `{field_name}` (only `.tag` is available)",
                            base_ty.display_name()
                        ),
                        format!(
                            "ชนิด `{}` ไม่มีฟิลด์ `{field_name}` (รองรับเฉพาะ `.tag`)",
                            base_ty.display_name()
                        ),
                    );
                    None
                }
            },
            Type::Struct(sname) => {
                let field_info = self
                    .structs
                    .get(&sname)
                    .and_then(|info| info.fields.iter().find(|f| f.name == field_name))
                    .cloned();
                let Some(field_info) = field_info else {
                    self.emit(
                        "E0201",
                        "unknown_field",
                        span.clone(),
                        format!("struct `{sname}` has no field `{field_name}`"),
                        format!("struct `{sname}` ไม่มีฟิลด์ `{field_name}`"),
                    );
                    return None;
                };
                if !self.check_field_visibility(&sname, &field_info, span) {
                    return None;
                }
                Some(field_info.ty)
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

    /// ตรวจการเรียก `vec_new(cap)` โดยอาศัยชนิด `expected` เป็น `Vec[T]`
    fn check_vec_new(
        &mut self,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<Type> {
        let Some(Type::Vec(_)) = expected else {
            self.emit(
                "E0202",
                "missing_vec_context",
                span.clone(),
                "`vec_new(...)` requires a known `Vec[T]` type from context",
                "`vec_new(...)` ต้องมีชนิด `Vec[T]` ที่ชัดเจนจากบริบท",
            );
            return None;
        };
        if args.len() != 1 {
            self.emit(
                "E0202",
                "wrong_arity",
                span.clone(),
                format!("`vec_new` expects 1 argument, found {}", args.len()),
                format!("`vec_new` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
            );
            return None;
        }
        let _ = self.check_expr(&args[0].expr, Some(&Type::Usize));
        expected.cloned()
    }

    /// ตรวจการเรียก `map_new(cap)` โดยอาศัยชนิด `expected` เป็น `Map[K, V]`
    fn check_map_new(
        &mut self,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<Type> {
        let Some(Type::Map { .. }) = expected else {
            self.emit(
                "E0202",
                "missing_map_context",
                span.clone(),
                "`map_new(...)` requires a known `Map[K, V]` type from context",
                "`map_new(...)` ต้องมีชนิด `Map[K, V]` ที่ชัดเจนจากบริบท",
            );
            return None;
        };
        if args.len() != 1 {
            self.emit(
                "E0202",
                "wrong_arity",
                span.clone(),
                format!("`map_new` expects 1 argument, found {}", args.len()),
                format!("`map_new` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
            );
            return None;
        }
        let _ = self.check_expr(&args[0].expr, Some(&Type::Usize));
        expected.cloned()
    }

    /// ตรวจการเรียก `chan_new(cap)` โดยอาศัยชนิด `expected` เป็น `Channel[T]` (`D-041`)
    fn check_chan_new(
        &mut self,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<Type> {
        let Some(Type::Channel(_)) = expected else {
            self.emit(
                "E0202",
                "missing_channel_context",
                span.clone(),
                "`chan_new(...)` requires a known `Channel[T]` type from context",
                "`chan_new(...)` ต้องมีชนิด `Channel[T]` ที่ชัดเจนจากบริบท",
            );
            return None;
        };
        if args.len() != 1 {
            self.emit(
                "E0202",
                "wrong_arity",
                span.clone(),
                format!("`chan_new` expects 1 argument, found {}", args.len()),
                format!("`chan_new` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
            );
            return None;
        }
        let _ = self.check_expr(&args[0].expr, Some(&Type::Usize));
        expected.cloned()
    }

    /// ตรวจว่าอยู่ใน `@arena` สำหรับการเรียกที่จองหน่วยความจำจาก arena
    fn require_arena(&mut self, name: &str, span: &Span) -> bool {
        if self.arena_depth == 0 {
            self.emit(
                "E0202",
                "arena_required",
                span.clone(),
                format!("`{name}(...)` can only be called inside an `@arena(...) {{ ... }}` block"),
                format!("เรียก `{name}(...)` ได้เฉพาะภายในบล็อก `@arena(...) {{ ... }}` เท่านั้น"),
            );
            return false;
        }
        true
    }

    /// ตรวจชนิด อาร์กิวเมนต์ ข้อกำหนด `@arena` และ capability ของฟังก์ชันใน `std/*`
    fn check_std_call(
        &mut self,
        module: &str,
        func: &str,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<Type> {
        if !self.imported_std.contains(module) {
            self.emit(
                "E0201",
                "missing_std_import",
                span.clone(),
                format!("module `std/{module}` is not imported (add `use std/{module}`)"),
                format!("ยังไม่ได้นำเข้า `std/{module}` (เพิ่ม `use std/{module}`)"),
            );
            return None;
        }
        let modes = modules::std_param_modes(module, func);
        for (i, arg) in args.iter().enumerate() {
            let want = modes.get(i).copied().unwrap_or(ParamMode::Let);
            if arg.mode == want {
                continue;
            }
            if modes.is_empty() {
                self.emit(
                    "E0204",
                    "param_mode_mismatch",
                    arg.span.clone(),
                    format!("`{module}.{func}` does not accept `inout`/`move` arguments"),
                    format!("`{module}.{func}` ไม่รับอาร์กิวเมนต์แบบ `inout`/`move`"),
                );
                continue;
            }
            let (want, found) = (
                ownership::OwnershipVerifier::mode_name(want),
                ownership::OwnershipVerifier::mode_name(arg.mode),
            );
            let snippet = ownership::OwnershipVerifier::expr_snippet(&arg.expr);
            self.emit_with_edits(
                "E0204",
                "param_mode_mismatch",
                arg.span.clone(),
                format!(
                    "argument {} to `{module}.{func}` requires `{want}`, found `{found}`",
                    i + 1
                ),
                format!(
                    "อาร์กิวเมนต์ที่ {} ของ `{module}.{func}` ต้องระบุโหมด `{want}` แต่พบ `{found}`",
                    i + 1
                ),
                vec![SuggestedEdit {
                    span: arg.span.clone(),
                    replacement: if want == "let" {
                        snippet
                    } else {
                        format!("{want} {snippet}")
                    },
                    description: format!("เปลี่ยนโหมดอาร์กิวเมนต์ที่ {} ให้เป็น `{want}`", i + 1),
                }],
            );
        }
        let check_arity = |this: &mut Self, want: usize| -> bool {
            if args.len() != want {
                this.emit(
                    "E0202",
                    "wrong_arity",
                    span.clone(),
                    format!(
                        "`{module}.{func}` expects {want} argument(s), found {}",
                        args.len()
                    ),
                    format!(
                        "`{module}.{func}` ต้องการ {want} อาร์กิวเมนต์ แต่พบ {}",
                        args.len()
                    ),
                );
                false
            } else {
                true
            }
        };
        let str_err = || Type::Result {
            ok: Box::new(Type::Str),
            err: Box::new(Type::Str),
        };
        match (module, func) {
            ("text", "utf8_byte_len" | "utf8_codepoint_count" | "utf8_grapheme_count") => {
                if !check_arity(self, 1) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                Some(Type::Usize)
            }
            ("text", "grapheme_next") => {
                if !check_arity(self, 2) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                let _ = self.check_expr(&args[1].expr, Some(&Type::Usize));
                Some(Type::Usize)
            }
            ("text", "nfc") => {
                if !check_arity(self, 1) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                Some(Type::Str)
            }
            ("text", "is_valid_utf8") => {
                if !check_arity(self, 1) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                Some(Type::Bool)
            }
            ("text", "from_utf8") => {
                if !self.require_arena("text.from_utf8", span) || !check_arity(self, 3) {
                    return None;
                }
                let bytes = Type::Slice(Box::new(Type::U8));
                let source = &args[0].expr;
                if let Some(found) = self.check_expr(source, None)
                    && found != bytes
                    && found != Type::Vec(Box::new(Type::U8))
                {
                    let found = found.display_name();
                    self.emit(
                        "E0202",
                        "type_mismatch",
                        source.span.clone(),
                        format!("`text.from_utf8` reads `[]u8` or `Vec[u8]`, found `{found}`"),
                        format!("`text.from_utf8` อ่านได้เฉพาะ `[]u8` หรือ `Vec[u8]` แต่พบ `{found}`"),
                    );
                }
                let _ = self.check_expr(&args[1].expr, Some(&Type::Usize));
                let _ = self.check_expr(&args[2].expr, Some(&Type::Usize));
                Some(str_err())
            }
            ("io", "print" | "println" | "eprint") => {
                if args.is_empty() {
                    self.emit(
                        "E0202",
                        "wrong_arity",
                        span.clone(),
                        format!("`io.{func}` expects at least 1 argument, found 0"),
                        format!("`io.{func}` ต้องการอย่างน้อย 1 อาร์กิวเมนต์ แต่พบ 0"),
                    );
                    return None;
                }
                self.check_text_args(
                    args,
                    &format!("`io.{func}` prints"),
                    &format!("`io.{func}` พิมพ์"),
                );
                Some(Type::Void)
            }
            ("io", "read_line") => {
                if !check_arity(self, 0) {
                    return None;
                }
                Some(str_err())
            }
            ("os", "args") => {
                if !check_arity(self, 0) {
                    return None;
                }
                Some(Type::Slice(Box::new(Type::Str)))
            }
            ("os", "getenv") => {
                if !check_arity(self, 1) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                Some(str_err())
            }
            ("os", "exit") => {
                if !check_arity(self, 1) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::I32));
                Some(Type::Void)
            }
            ("clock", "now_ms") => {
                if !check_arity(self, 0) {
                    return None;
                }
                Some(Type::U64)
            }
            ("net", "tcp_connect") => {
                if !check_arity(self, 1) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                Some(Type::Result {
                    ok: Box::new(Type::I32),
                    err: Box::new(Type::Str),
                })
            }
            ("fs", "rename") => {
                if !check_arity(self, 2) {
                    return None;
                }
                for arg in args {
                    let _ = self.check_expr(&arg.expr, Some(&Type::Str));
                }
                Some(Type::Result {
                    ok: Box::new(Type::Void),
                    err: Box::new(Type::Str),
                })
            }
            ("fs", "exists" | "is_dir" | "create_dir" | "remove_file" | "remove_dir") => {
                if !check_arity(self, 1) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                Some(Type::Result {
                    ok: Box::new(Type::Bool),
                    err: Box::new(Type::Str),
                })
            }
            ("fs", "read_file" | "read_dir") => {
                let lists = func == "read_dir";
                if lists && !self.require_arena("fs.read_dir", span) || !check_arity(self, 2) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                let want = if lists {
                    Type::Vec(Box::new(Type::Str))
                } else {
                    Type::Slice(Box::new(Type::U8))
                };
                let buf = &args[1];
                if buf.mode == ParamMode::Inout
                    && let Some(found) = self.check_inout_arg(&buf.expr)
                    && found != want
                {
                    self.emit_type_mismatch(&buf.expr, &want, &found);
                }
                Some(Type::Result {
                    ok: Box::new(Type::Usize),
                    err: Box::new(Type::Str),
                })
            }
            ("fs", "read_to_vec") => {
                if !check_arity(self, 3) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                let want = Type::Vec(Box::new(Type::U8));
                let buf = &args[1];
                if buf.mode == ParamMode::Inout
                    && let Some(found) = self.check_inout_arg(&buf.expr)
                    && found != want
                {
                    self.emit_type_mismatch(&buf.expr, &want, &found);
                }
                let _ = self.check_expr(&args[2].expr, Some(&Type::Usize));
                Some(Type::Result {
                    ok: Box::new(Type::Usize),
                    err: Box::new(Type::Str),
                })
            }
            ("fs", "write_file" | "append_file") => {
                if !check_arity(self, 2) {
                    return None;
                }
                let _ = self.check_expr(&args[0].expr, Some(&Type::Str));
                let data = &args[1].expr;
                let found = self.check_expr(data, None)?;
                if found != Type::Str
                    && found != Type::Slice(Box::new(Type::U8))
                    && found != Type::Vec(Box::new(Type::U8))
                {
                    let found = found.display_name();
                    self.emit(
                        "E0202",
                        "type_mismatch",
                        data.span.clone(),
                        format!("`fs.{func}` writes `Vec[u8]`, `str` or `[]u8`, found `{found}`"),
                        format!(
                            "`fs.{func}` เขียนได้เฉพาะ `Vec[u8]`, `str` หรือ `[]u8` แต่พบ `{found}`"
                        ),
                    );
                    return None;
                }
                Some(Type::Result {
                    ok: Box::new(Type::Usize),
                    err: Box::new(Type::Str),
                })
            }
            ("process", "run" | "run_in" | "capture" | "capture_in") => {
                let with_dir = matches!(func, "run_in" | "capture_in");
                let captures = matches!(func, "capture" | "capture_in");
                let want_arity = usize::from(with_dir) + 1 + if captures { 3 } else { 0 };
                if !check_arity(self, want_arity) {
                    return None;
                }
                let mut idx = 0usize;
                if with_dir {
                    let _ = self.check_expr(&args[idx].expr, Some(&Type::Str));
                    idx += 1;
                }
                let argv = &args[idx].expr;
                if let Some(found) = self.check_expr(argv, None)
                    && found != Type::Slice(Box::new(Type::Str))
                    && found != Type::Vec(Box::new(Type::Str))
                {
                    let found = found.display_name();
                    self.emit(
                        "E0202",
                        "type_mismatch",
                        argv.span.clone(),
                        format!("`process.{func}` expects `[]str` or `Vec[str]` arguments, found `{found}`"),
                        format!("`process.{func}` ต้องรับอาร์กิวเมนต์เป็น `[]str` หรือ `Vec[str]` แต่พบ `{found}`"),
                    );
                    return None;
                }
                idx += 1;
                if captures {
                    let want = Type::Vec(Box::new(Type::U8));
                    for buf in [&args[idx], &args[idx + 1]] {
                        if buf.mode == ParamMode::Inout
                            && let Some(found) = self.check_inout_arg(&buf.expr)
                            && found != want
                        {
                            self.emit_type_mismatch(&buf.expr, &want, &found);
                        }
                    }
                    let _ = self.check_expr(&args[idx + 2].expr, Some(&Type::Usize));
                }
                Some(Type::Result {
                    ok: Box::new(Type::I32),
                    err: Box::new(Type::Str),
                })
            }
            ("collections", "vec_new") => self.check_vec_new(args, expected, span),
            ("collections", "map_new") => self.check_map_new(args, expected, span),
            ("fmt", "fixed" | "int" | "uint" | "hex") => {
                if !check_arity(self, 3) {
                    return None;
                }
                let want_buf = Type::Vec(Box::new(Type::U8));
                let buf = &args[0];
                if buf.mode == ParamMode::Inout
                    && let Some(found) = self.check_inout_arg(&buf.expr)
                    && found != want_buf
                {
                    self.emit_type_mismatch(&buf.expr, &want_buf, &found);
                }
                let num_ty = match func {
                    "fixed" => Type::F64,
                    "int" => Type::I64,
                    _ => Type::U64,
                };
                let _ = self.check_expr(&args[1].expr, Some(&num_ty));
                let _ = self.check_expr(&args[2].expr, Some(&Type::Usize));
                Some(Type::Void)
            }
            ("fmt", "fixed_str" | "int_str" | "uint_str" | "hex_str") => {
                if !self.require_arena(&format!("fmt.{func}"), span) || !check_arity(self, 2) {
                    return None;
                }
                let num_ty = match func {
                    "fixed_str" => Type::F64,
                    "int_str" => Type::I64,
                    _ => Type::U64,
                };
                let _ = self.check_expr(&args[0].expr, Some(&num_ty));
                let _ = self.check_expr(&args[1].expr, Some(&Type::Usize));
                Some(Type::Str)
            }
            _ => {
                self.emit(
                    "E0201",
                    "unknown_function",
                    span.clone(),
                    format!("standard module `std/{module}` has no function `{func}`"),
                    format!("โมดูลมาตรฐาน `std/{module}` ไม่มีฟังก์ชัน `{func}`"),
                );
                None
            }
        }
    }

    /// ตรวจว่าชนิดนี้เปรียบเทียบความเท่ากันใน `t.eq` ได้ (ปฏิเสธ enum ที่มีฟิลด์เทียบไม่ได้ตาม `BUG-007`)
    fn is_eq_comparable_type(&self, ty: &Type, visiting: &mut BTreeSet<String>) -> bool {
        if ty.is_numeric() || matches!(ty, Type::Bool | Type::Str) {
            return true;
        }
        let Type::Enum(name) = ty else {
            return false;
        };
        if !visiting.insert(name.clone()) {
            return false;
        }
        let ok = self.enums.get(name).is_some_and(|info| {
            info.variants.iter().all(|v| {
                v.fields
                    .iter()
                    .all(|ft| self.is_eq_comparable_type(ft, visiting))
            })
        });
        let _ = visiting.remove(name);
        ok
    }

    /// ตรวจ method call ของ `testing.T`, `SlotMap[T]`, `Vec[T]` และ `Map[K, V]`
    fn check_slotmap_method(
        &mut self,
        base: &Expr,
        method: &str,
        args: &[CallArg],
        span: &Span,
    ) -> Option<Type> {
        let is_mut_method = matches!(
            method,
            "Insert"
                | "Remove"
                | "Fail"
                | "Assert"
                | "eq"
                | "must"
                | "push"
                | "insert"
                | "pop"
                | "append_str"
        );
        let base_ty = if is_mut_method {
            self.check_assign_target(base)?
        } else {
            self.check_expr(base, None)?
        };
        if let Type::Task(inner) = base_ty {
            return match method {
                "join" => {
                    if !args.is_empty() {
                        self.emit(
                            "E0203",
                            "wrong_arity",
                            span.clone(),
                            format!("`Task.join` expects 0 arguments, found {}", args.len()),
                            format!("`Task.join` ไม่รับอาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    Some((*inner).clone())
                }
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_method",
                        span.clone(),
                        format!("`Task` has no method `{method}` (expected `join`)"),
                        format!("`Task` ไม่มีเมธอด `{method}` (รองรับเฉพาะ `join`)"),
                    );
                    None
                }
            };
        }
        if base_ty == Type::CancelToken {
            return match method {
                "is_cancelled" => {
                    if !args.is_empty() {
                        self.emit(
                            "E0203",
                            "wrong_arity",
                            span.clone(),
                            format!(
                                "`CancelToken.is_cancelled` expects 0 arguments, found {}",
                                args.len()
                            ),
                            format!(
                                "`CancelToken.is_cancelled` ไม่รับอาร์กิวเมนต์ แต่พบ {}",
                                args.len()
                            ),
                        );
                        return None;
                    }
                    Some(Type::Bool)
                }
                "cancel" => {
                    if !args.is_empty() {
                        self.emit(
                            "E0203",
                            "wrong_arity",
                            span.clone(),
                            format!(
                                "`CancelToken.cancel` expects 0 arguments, found {}",
                                args.len()
                            ),
                            format!("`CancelToken.cancel` ไม่รับอาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    Some(Type::Void)
                }
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_method",
                        span.clone(),
                        format!(
                            "`CancelToken` has no method `{method}` (expected `is_cancelled` or `cancel`)"
                        ),
                        format!(
                            "`CancelToken` ไม่มีเมธอด `{method}` (รองรับเฉพาะ `is_cancelled` หรือ `cancel`)"
                        ),
                    );
                    None
                }
            };
        }
        if let Type::Channel(elem) = base_ty {
            return match method {
                "send" => {
                    if args.len() != 1 {
                        self.emit(
                            "E0203",
                            "wrong_arity",
                            span.clone(),
                            format!("`Channel.send` expects 1 argument, found {}", args.len()),
                            format!("`Channel.send` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let _ = self.check_expr(&args[0].expr, Some(&elem));
                    Some(Type::Result {
                        ok: Box::new(Type::Void),
                        err: Box::new(Type::Str),
                    })
                }
                "recv" => {
                    if !args.is_empty() {
                        self.emit(
                            "E0203",
                            "wrong_arity",
                            span.clone(),
                            format!("`Channel.recv` expects 0 arguments, found {}", args.len()),
                            format!("`Channel.recv` ไม่รับอาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    Some(Type::Result {
                        ok: elem,
                        err: Box::new(Type::Str),
                    })
                }
                "close" => {
                    if !args.is_empty() {
                        self.emit(
                            "E0203",
                            "wrong_arity",
                            span.clone(),
                            format!("`Channel.close` expects 0 arguments, found {}", args.len()),
                            format!("`Channel.close` ไม่รับอาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    Some(Type::Void)
                }
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_method",
                        span.clone(),
                        format!(
                            "`Channel` has no method `{method}` (expected `send`, `recv`, or `close`)"
                        ),
                        format!(
                            "`Channel` ไม่มีเมธอด `{method}` (รองรับเฉพาะ `send`, `recv` หรือ `close`)"
                        ),
                    );
                    None
                }
            };
        }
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
                "eq" => {
                    if args.len() != 2 {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`testing.T.eq` expects 2 arguments, found {}", args.len()),
                            format!("`testing.T.eq` ต้องการ 2 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let lhs_ty = self.check_expr(&args[0].expr, None)?;
                    let rhs_ty = self.check_expr(&args[1].expr, Some(&lhs_ty))?;
                    if lhs_ty != rhs_ty {
                        self.emit_type_mismatch(&args[1].expr, &lhs_ty, &rhs_ty);
                        return None;
                    }
                    if !self.is_eq_comparable_type(&lhs_ty, &mut BTreeSet::new()) {
                        self.emit(
                            "E0202",
                            "invalid_eq_type",
                            span.clone(),
                            format!(
                                "`testing.T.eq` does not support comparing type `{}`",
                                lhs_ty.display_name()
                            ),
                            format!(
                                "`testing.T.eq` ไม่รองรับการเปรียบเทียบชนิด `{}`",
                                lhs_ty.display_name()
                            ),
                        );
                        return None;
                    }
                    Some(Type::Void)
                }
                "must" => {
                    if args.len() != 1 {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`testing.T.must` expects 1 argument, found {}", args.len()),
                            format!("`testing.T.must` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let res_ty = self.check_expr(&args[0].expr, None)?;
                    let Type::Result { ok, .. } = res_ty else {
                        self.emit(
                            "E0202",
                            "type_mismatch",
                            args[0].expr.span.clone(),
                            format!(
                                "`testing.T.must` expects `Result[T, E]`, found `{}`",
                                res_ty.display_name()
                            ),
                            format!(
                                "`testing.T.must` ต้องการ `Result[T, E]` แต่พบ `{}`",
                                res_ty.display_name()
                            ),
                        );
                        return None;
                    };
                    Some(*ok)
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
        if let Type::Vec(elem) = base_ty {
            return match method {
                "push" => {
                    if args.len() != 1 {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`Vec.push` expects 1 argument, found {}", args.len()),
                            format!("`Vec.push` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let _ = self.check_expr(&args[0].expr, Some(&elem));
                    if elem.contains_task(&self.structs, &self.enums) {
                        self.emit(
                            "E0204",
                            "task_in_container_forbidden",
                            args[0].span.clone(),
                            "cannot store `Task[T]` inside `Vec`",
                            "ห้ามเก็บ `Task[T]` ไว้ใน `Vec`",
                        );
                    }
                    Some(Type::Void)
                }
                "append_str" => {
                    if *elem != Type::U8 {
                        let found = elem.display_name();
                        self.emit(
                            "E0202",
                            "type_mismatch",
                            base.span.clone(),
                            format!("`append_str` appends text to `Vec[u8]`, found `Vec[{found}]`"),
                            format!("`append_str` ต่อข้อความได้เฉพาะ `Vec[u8]` แต่พบ `Vec[{found}]`"),
                        );
                        return None;
                    }
                    if args.is_empty() {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            "`Vec.append_str` expects at least 1 argument, found 0",
                            "`Vec.append_str` ต้องการอย่างน้อย 1 อาร์กิวเมนต์ แต่พบ 0",
                        );
                        return None;
                    }
                    self.check_text_args(args, "`Vec.append_str` appends", "`Vec.append_str` ต่อ");
                    Some(Type::Void)
                }
                "len" => {
                    if !args.is_empty() {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`Vec.len` expects 0 arguments, found {}", args.len()),
                            format!("`Vec.len` ไม่รับอาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    Some(Type::Usize)
                }
                "pop" => {
                    if !args.is_empty() {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`Vec.pop` expects 0 arguments, found {}", args.len()),
                            format!("`Vec.pop` ไม่รับอาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    Some(Type::Result {
                        ok: elem,
                        err: Box::new(Type::Str),
                    })
                }
                "get" => {
                    if args.len() != 1 {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`Vec.get` expects 1 argument, found {}", args.len()),
                            format!("`Vec.get` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let _ = self.check_expr(&args[0].expr, Some(&Type::Usize));
                    Some(Type::Result {
                        ok: elem,
                        err: Box::new(Type::Str),
                    })
                }
                _ => {
                    self.emit(
                        "E0201",
                        "unknown_method",
                        span.clone(),
                        format!("`Vec` has no method `{method}`"),
                        format!("`Vec` ไม่มีเมธอด `{method}`"),
                    );
                    None
                }
            };
        }
        if let Type::Map { key, val } = base_ty {
            return match method {
                "insert" => {
                    if args.len() != 2 {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`Map.insert` expects 2 arguments, found {}", args.len()),
                            format!("`Map.insert` ต้องการ 2 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let _ = self.check_expr(&args[0].expr, Some(&key));
                    let _ = self.check_expr(&args[1].expr, Some(&val));
                    if key.contains_task(&self.structs, &self.enums)
                        || val.contains_task(&self.structs, &self.enums)
                    {
                        self.emit(
                            "E0204",
                            "task_in_container_forbidden",
                            args[1].span.clone(),
                            "cannot store `Task[T]` inside `Map`",
                            "ห้ามเก็บ `Task[T]` ไว้ใน `Map`",
                        );
                    }
                    Some(Type::Void)
                }
                "get" => {
                    if args.len() != 1 {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`Map.get` expects 1 argument, found {}", args.len()),
                            format!("`Map.get` ต้องการ 1 อาร์กิวเมนต์ แต่พบ {}", args.len()),
                        );
                        return None;
                    }
                    let _ = self.check_expr(&args[0].expr, Some(&key));
                    Some(Type::Result {
                        ok: val,
                        err: Box::new(Type::Str),
                    })
                }
                "len" => {
                    if !args.is_empty() {
                        self.emit(
                            "E0202",
                            "wrong_arity",
                            span.clone(),
                            format!("`Map.len` expects 0 arguments, found {}", args.len()),
                            format!("`Map.len` ไม่รับอาร์กิวเมนต์ แต่พบ {}", args.len()),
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
                        format!("`Map` has no method `{method}`"),
                        format!("`Map` ไม่มีเมธอด `{method}`"),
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
                if elem.contains_task(&self.structs, &self.enums) {
                    self.emit(
                        "E0204",
                        "task_in_container_forbidden",
                        args[0].span.clone(),
                        "cannot store `Task[T]` inside `SlotMap`",
                        "ห้ามเก็บ `Task[T]` ไว้ใน `SlotMap`",
                    );
                }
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

    /// ตรวจชนิดและความครบถ้วนของฟิลด์ใน struct literal พร้อมสิทธิ์ `pub` ข้ามโมดูล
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
            let _ = self.check_field_visibility(name, field_info, &init.span);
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
        // `s[0]` กับ `s[1]` ไม่ทับกัน (`D-051`)
        assert!(check_src(slice_diff_idx, CheckOptions::dev()).is_ok());
        let slice_unknown_idx = slice_diff_idx
            .replace("bad()", "bad(i usize, j usize)")
            .replace("inout s[0], inout s[1]", "inout s[i], inout s[j]");
        let errs = check_src(&slice_unknown_idx, CheckOptions::dev()).unwrap_err();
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

    #[test]
    fn concurrency_m1_rules_exclusivity_errors_and_taint() {
        // 1) Safe: shared `let` reads + disjoint struct fields `inout a.x` / `inout a.y` + parent read/write of disjoint field
        let safe_src = r#"package main
type Pair struct {
    x i64
    y i64
    z i64
}
func read_val(v i64) i64 { return v + 1 }
func bump(inout v i64) void { v += 1 }
func main() i32 {
    x := 10
    var p Pair = Pair { x: 1, y: 2, z: 3 }
    @scope {
        t1 := spawn read_val(x)
        t2 := spawn read_val(x)
        t3 := spawn bump(inout p.x)
        t4 := spawn bump(inout p.y)
        p.z = p.z + 1
        _ = t1.join()
        _ = t2.join()
        t3.join()
        t4.join()
    }
    return 0
}
"#;
        assert!(check_src(safe_src, CheckOptions::dev()).is_ok());

        // 2) Data-race rejections (`E0204`)
        for (label, src) in [
            (
                "inout+let",
                "package main\nfunc r(v i64) i64 { return v }\nfunc w(inout v i64) { v += 1 }\nfunc main() { var x i64 = 0\n @scope { t1 := spawn w(inout x)\n t2 := spawn r(x)\n _ = t1.join()\n _ = t2.join() } }\n",
            ),
            (
                "inout+inout",
                "package main\nfunc w(inout v i64) { v += 1 }\nfunc main() { var x i64 = 0\n @scope { t1 := spawn w(inout x)\n t2 := spawn w(inout x)\n t1.join()\n t2.join() } }\n",
            ),
            (
                "parent_assign_after_inout",
                "package main\nfunc w(inout v i64) { v += 1 }\nfunc main() { var x i64 = 0\n @scope { t1 := spawn w(inout x)\n x = 5\n t1.join() } }\n",
            ),
            (
                "parent_read_after_inout",
                "package main\nfunc w(inout v i64) { v += 1 }\nfunc main() { var x i64 = 0\n @scope { t1 := spawn w(inout x)\n _ = x\n t1.join() } }\n",
            ),
            (
                "slice_root_overlap",
                "package main\nfunc w(inout s []i64) { s[0] = 1 }\nfunc main() { @arena(1KB) { var data []i64 = arena_alloc(10)\n @scope { t1 := spawn w(inout data[0:5])\n t2 := spawn w(inout data[4:10])\n t1.join()\n t2.join() } } }\n",
            ),
            (
                "inout_in_loop",
                "package main\nfunc w(inout v i64) { v += 1 }\nfunc main() { var x i64 = 0\n @scope { for var i i64 = 0; i < 2; i += 1 { t := spawn w(inout x)\n t.join() } } }\n",
            ),
        ] {
            let errs = check_src(src, CheckOptions::dev()).unwrap_err();
            assert!(
                errs.iter().any(|d| d.code == "E0204"),
                "expected E0204 for {label}, got {errs:?}"
            );
        }

        // task ได้สำเนาของ `x` ไปแล้ว (`D-048`)
        let copied = "package main\nfunc r(v i64) i64 { return v }\nfunc main() { var x i64 = 0\n @scope { t1 := spawn r(x)\n x = 5\n _ = t1.join() } }\n";
        assert!(check_src(copied, CheckOptions::dev()).is_ok());

        // คนละช่วงที่พิสูจน์ได้ใช้พร้อมกันได้ (`D-047`)
        let halves = "package main\nfunc w(inout s []i64) { s[0] = 1 }\nfunc main() { @arena(1KB) { var data []i64 = arena_alloc(10)\n @scope { t1 := spawn w(inout data[0:5])\n t2 := spawn w(inout data[5:10])\n t1.join()\n t2.join() } } }\n";
        assert!(check_src(halves, CheckOptions::dev()).is_ok());

        // 3) Use-after-move / double join / join after Task move (`E0208`)
        for (label, src) in [
            (
                "double_join",
                "package main\nfunc f() i64 { return 1 }\nfunc main() { @scope { t := spawn f()\n _ = t.join()\n _ = t.join() } }\n",
            ),
            (
                "join_after_move",
                "package main\nfunc f() i64 { return 1 }\nfunc main() { @scope { t1 := spawn f()\n t2 := t1\n _ = t1.join()\n _ = t2.join() } }\n",
            ),
            (
                "use_after_spawn_move",
                "package main\nuse std/collections\nfunc take(move v Vec[i64]) usize { return v.len() }\nfunc main() { var v Vec[i64] = vec_new(4)\n @scope { t := spawn take(move v)\n _ = v.len()\n _ = t.join() } }\n",
            ),
        ] {
            let errs = check_src(src, CheckOptions::dev()).unwrap_err();
            assert!(
                errs.iter().any(|d| d.code == "E0208"),
                "expected E0208 for {label}, got {errs:?}"
            );
        }

        // 4) E0250, E0251, E0252, E0213
        let e0250 = check_src(
            "package main\nfunc f() i64 { return 1 }\nfunc main() { t := spawn f()\n _ = t.join() }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(e0250.iter().any(|d| d.code == "E0250"), "{e0250:?}");

        let e0251 = check_src(
            "package main\nfunc f(p *const i64) i64 { return 1 }\nfunc main() { var x i64 = 1\n p := &x\n @scope { t := spawn f(p)\n _ = t.join() } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(e0251.iter().any(|d| d.code == "E0251"), "{e0251:?}");

        let e0252_val = check_src(
            "package main\nfunc main() { x := 1\n @scope { t := spawn x\n _ = t.join() } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(e0252_val.iter().any(|d| d.code == "E0252"), "{e0252_val:?}");

        let e0252_ext = check_src(
            "package main\nextern \"C\" { func puts(s *const u8) i32 }\nfunc main() { unsafe { @scope { t := spawn puts(\"hi\".ptr)\n _ = t.join() } } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(e0252_ext.iter().any(|d| d.code == "E0252"), "{e0252_ext:?}");

        let e0213 = check_src(
            "package main\nfunc f() i64 { return 1 }\nfunc main() { @scope { defer { t := spawn f()\n _ = t.join() } } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(e0213.iter().any(|d| d.code == "E0213"), "{e0213:?}");

        // 5) INH-002 taint propagates through spawn + Task.join (`E0221`)
        let e0221 = check_src(
            "package main\nfunc echo(s str) str { return s }\nfunc main() { @arena(1KB, zero_on_free) { sec := arena_str(\"secret\")\n @scope { t := spawn echo(sec)\n _ = dbg(t.join()) } } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(e0221.iter().any(|d| d.code == "E0221"), "{e0221:?}");
    }

    #[test]
    fn concurrency_m2_cancel_token_channel_and_taint_rules() {
        // 1) Valid CancelToken + bounded Channel[T] usage across spawn on immutable `let` bindings
        let ok = check_src(
            r#"package main
use std/collections
func producer(tok CancelToken, ch Channel[i64], n i64) Result[void, str] {
    defer ch.close()
    var i i64 = 0
    for i < n {
        if tok.is_cancelled() {
            return Err("cancelled")
        }
        val := i
        ch.send(move val)?
        i += 1
    }
    return Ok()
}
func consumer(tok CancelToken, ch Channel[i64]) i64 {
    var acc i64 = 0
    for {
        match ch.recv() {
            Ok(v) { acc += v }
            Err(_) {
                tok.cancel()
                return acc
            }
        }
    }
    return acc
}
func main() {
    var ch Channel[i64] = chan_new(4)
    @scope(tok) {
        p := spawn producer(tok, ch, 10)
        c := spawn consumer(tok, ch)
        _ = p.join()
        _ = c.join()
    }
}
"#,
            CheckOptions::dev(),
        );
        assert!(ok.is_ok(), "{ok:?}");

        // 2) CancelToken arity (`E0203`) and unknown method (`E0201`)
        let tok_arity = check_src(
            "package main\nfunc main() { @scope(tok) { _ = tok.is_cancelled(1) } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(tok_arity.iter().any(|d| d.code == "E0203"), "{tok_arity:?}");
        let tok_cancel_arity = check_src(
            "package main\nfunc main() { @scope(tok) { tok.cancel(1) } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(
            tok_cancel_arity.iter().any(|d| d.code == "E0203"),
            "{tok_cancel_arity:?}"
        );
        let tok_unknown = check_src(
            "package main\nfunc main() { @scope(tok) { tok.stop() } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(
            tok_unknown.iter().any(|d| d.code == "E0201"),
            "{tok_unknown:?}"
        );

        // 3) `chan_new` requires contextual `Channel[T]` (`E0202`)
        let no_ctx = check_src(
            "package main\nfunc main() { ch := chan_new(4)\n _ = ch }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(no_ctx.iter().any(|d| d.code == "E0202"), "{no_ctx:?}");

        // 4) `Channel.send` requires explicit `move` (`E0204` + `suggested_edits`)
        let missing_move = check_src(
            "package main\nfunc main() { var ch Channel[i64] = chan_new(4)\n x := 1\n _ = ch.send(x) }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        let d_move = missing_move
            .iter()
            .find(|d| d.code == "E0204")
            .expect("expected E0204 for missing move in Channel.send");
        assert!(
            !d_move.suggested_edits.is_empty(),
            "missing suggested_edits: {d_move:?}"
        );

        // 5) Use-after-move after `ch.send(move v)` (`E0208`)
        let uam = check_src(
            "package main\nuse std/collections\nfunc main() { var ch Channel[Vec[i64]] = chan_new(4)\n var v Vec[i64] = vec_new(2)\n _ = ch.send(move v)\n _ = v.len() }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(uam.iter().any(|d| d.code == "E0208"), "{uam:?}");

        // 6) `Channel[*mut i64]` crossing `spawn` outside `unsafe` (`E0251`)
        let raw_ptr_chan = check_src(
            "package main\nfunc worker(ch Channel[*mut i64]) { ch.close() }\nfunc main() { var ch Channel[*mut i64] = chan_new(2)\n @scope { t := spawn worker(ch)\n t.join() } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(
            raw_ptr_chan.iter().any(|d| d.code == "E0251"),
            "{raw_ptr_chan:?}"
        );

        // 7) `Channel[T]` forbidden inside `Vec`, `Map`, `SlotMap` (`E0204`)
        for (label, src) in [
            (
                "vec_chan",
                "package main\nuse std/collections\nfunc main() { var v Vec[Channel[i64]] = vec_new(2)\n var ch Channel[i64] = chan_new(2)\n v.push(ch) }\n",
            ),
            (
                "map_chan",
                "package main\nuse std/collections\nfunc main() { var m Map[str, Channel[i64]] = map_new(2)\n var ch Channel[i64] = chan_new(2)\n m.insert(\"a\", ch) }\n",
            ),
            (
                "slotmap_chan",
                "package main\nfunc main() { var m SlotMap[Channel[i64]] = slotmap_new(2)\n var ch Channel[i64] = chan_new(2)\n _ = m.Insert(ch) }\n",
            ),
        ] {
            let errs = check_src(src, CheckOptions::dev()).unwrap_err();
            assert!(
                errs.iter().any(|d| d.code == "E0204"),
                "{label}: expected E0204, got {errs:?}"
            );
        }

        // 8) INH-002 `zero_on_free` taint propagates through `Channel.send`/`recv` directly
        // and through `spawn producer(ch, secret)` (`E0221`)
        let direct_taint = check_src(
            "package main\nfunc main() { var ch Channel[str] = chan_new(2)\n @arena(1KB, zero_on_free) { sec := arena_str(\"secret\")\n _ = ch.send(move sec) }\n match ch.recv() { Ok(v) { _ = dbg(v) } Err(_) {} } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(
            direct_taint.iter().any(|d| d.code == "E0221"),
            "{direct_taint:?}"
        );

        let spawn_taint = check_src(
            "package main\nfunc send_sec(ch Channel[i64], s str) { _ = s\n v := 1\n _ = ch.send(move v) }\nfunc main() { var ch Channel[i64] = chan_new(2)\n @arena(1KB, zero_on_free) { sec := arena_str(\"secret\")\n @scope { t := spawn send_sec(ch, sec)\n t.join() }\n match ch.recv() { Ok(v) { _ = dbg(v) } Err(_) {} } } }\n",
            CheckOptions::dev(),
        )
        .unwrap_err();
        assert!(
            spawn_taint.iter().any(|d| d.code == "E0221"),
            "{spawn_taint:?}"
        );
    }
}
