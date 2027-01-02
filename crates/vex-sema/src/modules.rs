//! การรวมหลายโมดูล (Multi-Module Merger) และการบังคับ visibility `pub` (`D-018`)
//!
//! โมดูลนี้ทำงานแบบ pure (ไม่อ่านไฟล์ระบบ) เพื่อให้ `vex-sema` ทดสอบได้อิสระจาก I/O
//! ส่วนการโหลดไฟล์จากดิสก์และตรวจวงจร import (`E0230`) อยู่ใน `vex-cli`

use std::collections::{BTreeMap, BTreeSet};
use vex_diag::{Diagnostic, Severity, Span};
use vex_parser::{
    Ast, Block, CallArg, ContractClause, DeferBody, ElseBranch, EnumDecl, EnumVariantDecl, Expr,
    ExprKind, ExternBlock, ExternFn, FieldDecl, FieldInit, ForStmt, FuncDecl, IfStmt, MatchArm,
    MatchStmt, Param, ParamMode, Stmt, StructDecl, TopDecl, TypeExpr, TypeKind,
};

/// รายชื่อ built-in standard library modules ที่รู้จักใน Phase 3 (`D-022`)
pub const BUILTIN_STD_MODULES: &[&str] = &[
    "std/io",
    "std/collections",
    "std/os",
    "std/testing",
    "std/text",
    "std/net",
    "std/clock",
    "std/fs",
    "std/process",
    "std/fmt",
];

/// ตรวจว่า import path เป็น built-in `std/*` module ที่รองรับหรือไม่
#[must_use]
pub fn is_builtin_std_module(path: &str) -> bool {
    BUILTIN_STD_MODULES.contains(&path)
}

/// โหมดของพารามิเตอร์ใน `std/*` ที่ไม่ได้เขียนด้วย Vex; slice ว่างแปลว่าเป็น `let` ทุกตัว
#[must_use]
pub fn std_param_modes(module: &str, func: &str) -> &'static [ParamMode] {
    match (module, func) {
        ("fs", "read_file" | "read_dir") => &[ParamMode::Let, ParamMode::Inout],
        ("fs", "read_to_vec") => &[ParamMode::Let, ParamMode::Inout, ParamMode::Let],
        ("process", "capture") => &[
            ParamMode::Let,
            ParamMode::Inout,
            ParamMode::Inout,
            ParamMode::Let,
        ],
        ("process", "capture_in") => &[
            ParamMode::Let,
            ParamMode::Let,
            ParamMode::Inout,
            ParamMode::Inout,
            ParamMode::Let,
        ],
        ("fmt", "fixed" | "int" | "uint" | "hex") => {
            &[ParamMode::Inout, ParamMode::Let, ParamMode::Let]
        }
        _ => &[],
    }
}

/// การคำนวณหรืออ่าน bit ของ `f64` ที่เป็นคำสั่งของ CPU ซึ่ง `std/math` เรียกเป็น `f64_sqrt`, `f64_floor` ฯลฯ (`D-055`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatOp {
    Sqrt,
    Floor,
    Ceil,
    Trunc,
    /// bit ของ `f64` เป็น `u64` โดยไม่แปลงค่า
    ToBits,
    /// `f64` จาก bit ใน `u64`
    FromBits,
}

impl FloatOp {
    /// ชื่อที่ใช้หลังรวมโมดูล; มี `$` ซึ่งโค้ดผู้ใช้เขียนไม่ได้
    const fn internal_name(self) -> &'static str {
        match self {
            Self::Sqrt => "$sqrt",
            Self::Floor => "$floor",
            Self::Ceil => "$ceil",
            Self::Trunc => "$trunc",
            Self::ToBits => "$to_bits",
            Self::FromBits => "$from_bits",
        }
    }

    fn from_std_name(name: &str) -> Option<Self> {
        match name {
            "f64_sqrt" => Some(Self::Sqrt),
            "f64_floor" => Some(Self::Floor),
            "f64_ceil" => Some(Self::Ceil),
            "f64_trunc" => Some(Self::Trunc),
            "f64_to_bits" => Some(Self::ToBits),
            "f64_from_bits" => Some(Self::FromBits),
            _ => None,
        }
    }

    #[must_use]
    pub fn from_internal_name(name: &str) -> Option<Self> {
        [
            Self::Sqrt,
            Self::Floor,
            Self::Ceil,
            Self::Trunc,
            Self::ToBits,
            Self::FromBits,
        ]
        .into_iter()
        .find(|op| op.internal_name() == name)
    }

    #[must_use]
    pub const fn operand_type(self) -> crate::Type {
        match self {
            Self::FromBits => crate::Type::U64,
            _ => crate::Type::F64,
        }
    }

    #[must_use]
    pub const fn result_type(self) -> crate::Type {
        match self {
            Self::ToBits => crate::Type::U64,
            _ => crate::Type::F64,
        }
    }
}

/// หนึ่งโมดูลที่พร้อมนำมารวมเข้าโปรแกรมเดียว
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleUnit {
    /// `0` คือโมดูลหลัก (root), `1..` คือโมดูลที่ถูก import ตามลำดับ deterministic
    pub id: usize,
    pub ast: Ast<vex_parser::Unchecked>,
    /// แผนที่ qualifier ในไฟล์นี้ (เช่น `"math"`) ไปยัง `ModuleUnit.id` ของโมดูลเป้าหมาย
    pub import_targets: BTreeMap<String, usize>,
}

/// สร้าง prefix สำหรับ symbol ภายในโมดูล (`""` สำหรับ root, `"mod<id>$"` สำหรับโมดูลอื่น)
#[must_use]
pub(crate) fn mod_prefix(id: usize) -> String {
    if id == 0 {
        String::new()
    } else {
        format!("mod{id}$")
    }
}

/// ดึง prefix โมดูลจากชื่อ symbol (`"mod1$Box$i64"` -> `Some("mod1$")`, `"main"` -> `None`)
#[must_use]
pub(crate) fn module_prefix(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("mod")?;
    let dollar_idx = rest.find('$')?;
    let digits = &rest[..dollar_idx];
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        Some(&name[..3 + dollar_idx + 1])
    } else {
        None
    }
}

/// ดัชนี symbol ที่ประกาศในหนึ่งโมดูล (`ชื่อ -> is_pub`) และรายการ `extern "C"`
#[derive(Default)]
struct ModuleIndex {
    funcs: BTreeMap<String, bool>,
    structs: BTreeMap<String, bool>,
    enums: BTreeMap<String, bool>,
    externs: BTreeSet<String>,
}

/// ตัวรวมหลายโมดูลเข้าด้วยกันพร้อมเติม prefix แยก namespace และบังคับ module-local scoping (`BUG-013`)
struct Merger<'a> {
    indices: BTreeMap<usize, ModuleIndex>,
    /// `id` ของโมดูล `std` ที่ฝังมากับ compiler จึงเรียก [`FloatOp`] ได้ (`D-055`)
    embedded: &'a BTreeSet<usize>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Merger<'a> {
    /// สร้างดัชนี symbol จากทุก `ModuleUnit` ก่อนเริ่ม rewrite ชื่ออ้างอิง
    fn new(units: &[ModuleUnit], embedded: &'a BTreeSet<usize>) -> Self {
        let mut indices = BTreeMap::new();
        for unit in units {
            let mut idx = ModuleIndex::default();
            for decl in unit.ast.decls() {
                match decl {
                    TopDecl::Func(f) => {
                        idx.funcs.entry(f.name.clone()).or_insert(f.is_pub);
                    }
                    TopDecl::Struct(s) => {
                        idx.structs.entry(s.name.clone()).or_insert(s.is_pub);
                    }
                    TopDecl::Enum(e) => {
                        idx.enums.entry(e.name.clone()).or_insert(e.is_pub);
                    }
                    TopDecl::Extern(ext) => {
                        for f in &ext.fns {
                            idx.externs.insert(f.name.clone());
                        }
                    }
                }
            }
            indices.insert(unit.id, idx);
        }
        Self {
            indices,
            embedded,
            diagnostics: Vec::new(),
        }
    }

    /// ตรวจว่าเป็นชื่อชนิด primitive หรือ built-in generic ที่ไม่ต้องเติม prefix โมดูล
    fn is_builtin_type_name(name: &str) -> bool {
        crate::Type::from_primitive_name(name).is_some()
            || matches!(
                name,
                "Vec"
                    | "Map"
                    | "Result"
                    | "SlotMap"
                    | "Handle"
                    | "Channel"
                    | "Task"
                    | "CancelToken"
            )
    }

    /// ตรวจว่าเป็นฟังก์ชัน/constructor พื้นฐานที่คอมไพเลอร์รู้จักโดยไม่ต้องเติม prefix
    fn is_builtin_callable(name: &str) -> bool {
        crate::Type::from_primitive_name(name).is_some()
            || matches!(
                name,
                "Ok" | "Err"
                    | "arena_alloc"
                    | "arena_str"
                    | "slotmap_new"
                    | "vec_new"
                    | "map_new"
                    | "chan_new"
            )
    }

    /// ตรวจว่า `name` เป็นชื่อ alias ของโมดูล `std/*` ที่โมดูลนี้ `use` จริง
    fn is_imported_std_alias(unit: &ModuleUnit, name: &str) -> bool {
        matches!(
            name,
            "text" | "io" | "collections" | "os" | "net" | "clock" | "fs" | "process" | "fmt"
        ) && unit
            .ast
            .imports()
            .iter()
            .any(|i| i.path == format!("std/{name}"))
    }

    /// บันทึกข้อผิดพลาดระหว่างการรวมโมดูล (`E0201`)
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

    /// ตรวจว่า `name` ถูกบัง (shadow) โดยตัวแปรท้องถิ่นหรือพารามิเตอร์หรือไม่
    fn is_shadowed(locals: &[BTreeSet<String>], name: &str) -> bool {
        locals.iter().rev().any(|scope| scope.contains(name))
    }

    /// rewrite ชื่อชนิดทั้งหมดภายใน `TypeExpr` ให้ตรงกับโมดูลต้นทาง
    fn rewrite_type(
        &mut self,
        unit: &ModuleUnit,
        ty: &TypeExpr,
        generic_params: &BTreeSet<String>,
    ) -> TypeExpr {
        let kind = match &ty.kind {
            TypeKind::Named(name) => {
                let rewritten = self.resolve_type_name(unit, name, &ty.span, generic_params);
                TypeKind::Named(rewritten)
            }
            TypeKind::UserGeneric { name, args } => {
                let new_args = args
                    .iter()
                    .map(|a| self.rewrite_type(unit, a, generic_params))
                    .collect();
                let rewritten = self.resolve_type_name(unit, name, &ty.span, generic_params);
                TypeKind::UserGeneric {
                    name: rewritten,
                    args: new_args,
                }
            }
            TypeKind::ConstPtr(inner) => {
                TypeKind::ConstPtr(Box::new(self.rewrite_type(unit, inner, generic_params)))
            }
            TypeKind::MutPtr(inner) => {
                TypeKind::MutPtr(Box::new(self.rewrite_type(unit, inner, generic_params)))
            }
            TypeKind::Slice(elem) => {
                TypeKind::Slice(Box::new(self.rewrite_type(unit, elem, generic_params)))
            }
            TypeKind::Result { ok, err } => TypeKind::Result {
                ok: Box::new(self.rewrite_type(unit, ok, generic_params)),
                err: Box::new(self.rewrite_type(unit, err, generic_params)),
            },
            TypeKind::SlotMap(elem) => {
                TypeKind::SlotMap(Box::new(self.rewrite_type(unit, elem, generic_params)))
            }
            TypeKind::Handle(elem) => {
                TypeKind::Handle(Box::new(self.rewrite_type(unit, elem, generic_params)))
            }
            TypeKind::Task(elem) => {
                TypeKind::Task(Box::new(self.rewrite_type(unit, elem, generic_params)))
            }
            TypeKind::CancelToken => TypeKind::CancelToken,
            TypeKind::Channel(elem) => {
                TypeKind::Channel(Box::new(self.rewrite_type(unit, elem, generic_params)))
            }
        };
        TypeExpr {
            kind,
            span: ty.span.clone(),
        }
    }

    /// แปลงชื่อชนิดเป็นชื่อที่มี prefix ของโมดูลเจ้าของ พร้อมตรวจ `pub` และกันโมดูลลูกแอบใช้ symbol ของ root
    fn resolve_type_name(
        &mut self,
        unit: &ModuleUnit,
        name: &str,
        span: &Span,
        generic_params: &BTreeSet<String>,
    ) -> String {
        if name == "testing.T" {
            return name.to_string();
        }
        if let Some((alias, member)) = name.split_once('.') {
            if let Some(&target_id) = unit.import_targets.get(alias) {
                let target_idx = self.indices.get(&target_id);
                let vis = target_idx.and_then(|idx| {
                    idx.structs
                        .get(member)
                        .or_else(|| idx.enums.get(member))
                        .copied()
                });
                match vis {
                    Some(true) => return format!("{}{member}", mod_prefix(target_id)),
                    Some(false) => {
                        self.emit(
                            "E0201",
                            "private_symbol",
                            span.clone(),
                            format!(
                                "type `{alias}.{member}` is private (mark with `pub` to export)"
                            ),
                            format!(
                                "ชนิด `{alias}.{member}` เป็น private (ใส่ `pub` เพื่อส่งออกนอกโมดูล)"
                            ),
                        );
                        return name.to_string();
                    }
                    None => {
                        self.emit(
                            "E0201",
                            "unknown_type",
                            span.clone(),
                            format!("module `{alias}` has no type `{member}`"),
                            format!("โมดูล `{alias}` ไม่มีชนิด `{member}`"),
                        );
                        return name.to_string();
                    }
                }
            }
            self.emit(
                "E0201",
                "unknown_type",
                span.clone(),
                format!("unknown type `{name}`"),
                format!("ไม่รู้จักชนิด `{name}`"),
            );
            return name.to_string();
        }

        if unit.id > 0 {
            if generic_params.contains(name) || Self::is_builtin_type_name(name) {
                return name.to_string();
            }
            if let Some(own) = self.indices.get(&unit.id)
                && (own.structs.contains_key(name) || own.enums.contains_key(name))
            {
                return format!("{}{name}", mod_prefix(unit.id));
            }
            self.emit(
                "E0201",
                "unknown_type",
                span.clone(),
                format!("type `{name}` is not defined in this module"),
                format!("ไม่พบชนิด `{name}` ในโมดูลนี้"),
            );
        }
        name.to_string()
    }

    /// แปลงชื่อ struct ใน struct literal พร้อมตรวจ visibility และ scoping ของโมดูล
    fn resolve_struct_lit_name(&mut self, unit: &ModuleUnit, name: &str, span: &Span) -> String {
        if let Some((alias, member)) = name.split_once('.') {
            if let Some(&target_id) = unit.import_targets.get(alias) {
                let vis = self
                    .indices
                    .get(&target_id)
                    .and_then(|idx| idx.structs.get(member).copied());
                match vis {
                    Some(true) => return format!("{}{member}", mod_prefix(target_id)),
                    Some(false) => {
                        self.emit(
                            "E0201",
                            "private_symbol",
                            span.clone(),
                            format!(
                                "struct `{alias}.{member}` is private (mark with `pub` to export)"
                            ),
                            format!(
                                "struct `{alias}.{member}` เป็น private (ใส่ `pub` เพื่อส่งออกนอกโมดูล)"
                            ),
                        );
                        return name.to_string();
                    }
                    None => {
                        self.emit(
                            "E0201",
                            "unknown_type",
                            span.clone(),
                            format!("module `{alias}` has no struct `{member}`"),
                            format!("โมดูล `{alias}` ไม่มี struct `{member}`"),
                        );
                        return name.to_string();
                    }
                }
            }
            self.emit(
                "E0201",
                "unknown_type",
                span.clone(),
                format!("unknown struct `{name}`"),
                format!("ไม่พบ struct `{name}`"),
            );
            return name.to_string();
        }

        if unit.id > 0 {
            if let Some(own) = self.indices.get(&unit.id)
                && own.structs.contains_key(name)
            {
                return format!("{}{name}", mod_prefix(unit.id));
            }
            self.emit(
                "E0201",
                "unknown_type",
                span.clone(),
                format!("struct `{name}` is not defined in this module"),
                format!("ไม่พบ struct `{name}` ในโมดูลนี้"),
            );
        }
        name.to_string()
    }

    /// ค้นหาและตรวจสิทธิ์ `pub` ของ `enum` จากโมดูลที่ import ด้วย `alias`
    fn resolve_imported_enum(
        &mut self,
        unit: &ModuleUnit,
        alias: &str,
        enum_name: &str,
        span: &Span,
    ) -> Option<String> {
        let &target_id = unit.import_targets.get(alias)?;
        let vis = self
            .indices
            .get(&target_id)
            .and_then(|idx| idx.enums.get(enum_name).copied());
        match vis {
            Some(true) => Some(format!("{}{enum_name}", mod_prefix(target_id))),
            Some(false) => {
                self.emit(
                    "E0201",
                    "private_symbol",
                    span.clone(),
                    format!("enum `{alias}.{enum_name}` is private (mark with `pub` to export)"),
                    format!("enum `{alias}.{enum_name}` เป็น private (ใส่ `pub` เพื่อส่งออกนอกโมดูล)"),
                );
                None
            }
            None => {
                self.emit(
                    "E0201",
                    "unknown_type",
                    span.clone(),
                    format!("module `{alias}` has no enum `{enum_name}`"),
                    format!("โมดูล `{alias}` ไม่มี enum `{enum_name}`"),
                );
                None
            }
        }
    }

    /// เติม prefix ให้การประกาศ top-level และ rewrite body ของฟังก์ชันในโมดูล
    fn rewrite_decl(&mut self, unit: &ModuleUnit, decl: &TopDecl) -> TopDecl {
        let prefix = mod_prefix(unit.id);
        match decl {
            TopDecl::Struct(st) => {
                let gparams: BTreeSet<String> =
                    st.generics.iter().map(|g| g.name.clone()).collect();
                let fields = st
                    .fields
                    .iter()
                    .map(|f| FieldDecl {
                        is_pub: f.is_pub,
                        name: f.name.clone(),
                        ty: self.rewrite_type(unit, &f.ty, &gparams),
                        span: f.span.clone(),
                    })
                    .collect();
                TopDecl::Struct(StructDecl {
                    is_pub: st.is_pub,
                    name: format!("{prefix}{}", st.name),
                    name_span: st.name_span.clone(),
                    generics: st.generics.clone(),
                    fields,
                    span: st.span.clone(),
                })
            }
            TopDecl::Enum(en) => {
                let gparams: BTreeSet<String> =
                    en.generics.iter().map(|g| g.name.clone()).collect();
                let variants = en
                    .variants
                    .iter()
                    .map(|v| EnumVariantDecl {
                        name: v.name.clone(),
                        name_span: v.name_span.clone(),
                        fields: v
                            .fields
                            .iter()
                            .map(|ty| self.rewrite_type(unit, ty, &gparams))
                            .collect(),
                        span: v.span.clone(),
                    })
                    .collect();
                TopDecl::Enum(EnumDecl {
                    is_pub: en.is_pub,
                    name: format!("{prefix}{}", en.name),
                    name_span: en.name_span.clone(),
                    generics: en.generics.clone(),
                    variants,
                    span: en.span.clone(),
                })
            }
            TopDecl::Func(func) => {
                let gparams: BTreeSet<String> =
                    func.generics.iter().map(|g| g.name.clone()).collect();
                let mut locals = vec![BTreeSet::new()];
                let params: Vec<Param> = func
                    .params
                    .iter()
                    .map(|p| {
                        locals[0].insert(p.name.clone());
                        Param {
                            mode: p.mode,
                            name: p.name.clone(),
                            ty: self.rewrite_type(unit, &p.ty, &gparams),
                            span: p.span.clone(),
                        }
                    })
                    .collect();
                let return_type = func
                    .return_type
                    .as_ref()
                    .map(|rt| self.rewrite_type(unit, rt, &gparams));
                let contracts = func
                    .contracts
                    .iter()
                    .map(|c| ContractClause {
                        kind: c.kind,
                        expr: self.rewrite_expr(unit, &c.expr, &gparams, &locals),
                        span: c.span.clone(),
                    })
                    .collect();
                let body = self.rewrite_block(unit, &func.body, &gparams, &mut locals);
                TopDecl::Func(FuncDecl {
                    is_pub: func.is_pub,
                    name: format!("{prefix}{}", func.name),
                    name_span: func.name_span.clone(),
                    generics: func.generics.clone(),
                    params,
                    return_type,
                    contracts,
                    body,
                    span: func.span.clone(),
                })
            }
            TopDecl::Extern(ext) => {
                let empty = BTreeSet::new();
                let fns = ext
                    .fns
                    .iter()
                    .map(|f| ExternFn {
                        name: f.name.clone(),
                        name_span: f.name_span.clone(),
                        params: f
                            .params
                            .iter()
                            .map(|p| Param {
                                mode: p.mode,
                                name: p.name.clone(),
                                ty: self.rewrite_type(unit, &p.ty, &empty),
                                span: p.span.clone(),
                            })
                            .collect(),
                        is_variadic: f.is_variadic,
                        return_type: f
                            .return_type
                            .as_ref()
                            .map(|rt| self.rewrite_type(unit, rt, &empty)),
                        span: f.span.clone(),
                    })
                    .collect();
                TopDecl::Extern(ExternBlock {
                    abi: ext.abi.clone(),
                    abi_span: ext.abi_span.clone(),
                    fns,
                    span: ext.span.clone(),
                })
            }
        }
    }

    /// rewrite ทุกคำสั่งในบล็อกพร้อมสร้าง scope ใหม่ของ `locals` เพื่อติดตาม shadowing
    fn rewrite_block(
        &mut self,
        unit: &ModuleUnit,
        block: &Block,
        generic_params: &BTreeSet<String>,
        locals: &mut Vec<BTreeSet<String>>,
    ) -> Block {
        locals.push(BTreeSet::new());
        let stmts = block
            .stmts
            .iter()
            .map(|s| self.rewrite_stmt(unit, s, generic_params, locals))
            .collect();
        let _ = locals.pop();
        Block {
            stmts,
            span: block.span.clone(),
        }
    }

    /// rewrite คำสั่งหนึ่งคำสั่งและบันทึกชื่อตัวแปรใหม่ลง `locals`
    fn rewrite_stmt(
        &mut self,
        unit: &ModuleUnit,
        stmt: &Stmt,
        generic_params: &BTreeSet<String>,
        locals: &mut Vec<BTreeSet<String>>,
    ) -> Stmt {
        match stmt {
            Stmt::ShortVarDecl { name, value, span } => {
                let new_val = self.rewrite_expr(unit, value, generic_params, locals);
                if let Some(scope) = locals.last_mut() {
                    scope.insert(name.clone());
                }
                Stmt::ShortVarDecl {
                    name: name.clone(),
                    value: new_val,
                    span: span.clone(),
                }
            }
            Stmt::VarDecl {
                name,
                ty,
                value,
                span,
            } => {
                let new_ty = ty
                    .as_ref()
                    .map(|t| self.rewrite_type(unit, t, generic_params));
                let new_val = value
                    .as_ref()
                    .map(|v| self.rewrite_expr(unit, v, generic_params, locals));
                if let Some(scope) = locals.last_mut() {
                    scope.insert(name.clone());
                }
                Stmt::VarDecl {
                    name: name.clone(),
                    ty: new_ty,
                    value: new_val,
                    span: span.clone(),
                }
            }
            Stmt::Assign {
                target,
                value,
                compound,
                span,
            } => Stmt::Assign {
                target: self.rewrite_expr(unit, target, generic_params, locals),
                value: self.rewrite_expr(unit, value, generic_params, locals),
                compound: *compound,
                span: span.clone(),
            },
            Stmt::If(if_stmt) => Stmt::If(self.rewrite_if(unit, if_stmt, generic_params, locals)),
            Stmt::Match(m) => Stmt::Match(MatchStmt {
                scrutinee: self.rewrite_expr(unit, &m.scrutinee, generic_params, locals),
                arms: m
                    .arms
                    .iter()
                    .map(|arm| {
                        locals.push(arm.bindings.iter().map(|(n, _)| n.clone()).collect());
                        let body = self.rewrite_block(unit, &arm.body, generic_params, locals);
                        let _ = locals.pop();
                        MatchArm {
                            body,
                            ..arm.clone()
                        }
                    })
                    .collect(),
                else_block: m
                    .else_block
                    .as_ref()
                    .map(|b| self.rewrite_block(unit, b, generic_params, locals)),
                span: m.span.clone(),
            }),
            Stmt::For(for_stmt) => match for_stmt {
                ForStmt::Infinite { body, span } => Stmt::For(ForStmt::Infinite {
                    body: self.rewrite_block(unit, body, generic_params, locals),
                    span: span.clone(),
                }),
                ForStmt::While { cond, body, span } => Stmt::For(ForStmt::While {
                    cond: self.rewrite_expr(unit, cond, generic_params, locals),
                    body: self.rewrite_block(unit, body, generic_params, locals),
                    span: span.clone(),
                }),
                ForStmt::Classic {
                    init,
                    cond,
                    post,
                    body,
                    span,
                } => {
                    locals.push(BTreeSet::new());
                    let new_init = init
                        .as_ref()
                        .map(|s| Box::new(self.rewrite_stmt(unit, s, generic_params, locals)));
                    let new_cond = cond
                        .as_ref()
                        .map(|e| self.rewrite_expr(unit, e, generic_params, locals));
                    let new_post = post
                        .as_ref()
                        .map(|s| Box::new(self.rewrite_stmt(unit, s, generic_params, locals)));
                    let new_body = self.rewrite_block(unit, body, generic_params, locals);
                    let _ = locals.pop();
                    Stmt::For(ForStmt::Classic {
                        init: new_init,
                        cond: new_cond,
                        post: new_post,
                        body: new_body,
                        span: span.clone(),
                    })
                }
            },
            Stmt::Return { value, span } => Stmt::Return {
                value: value
                    .as_ref()
                    .map(|v| self.rewrite_expr(unit, v, generic_params, locals)),
                span: span.clone(),
            },
            Stmt::Break { .. } | Stmt::Continue { .. } => stmt.clone(),
            Stmt::Unsafe { body, span } => Stmt::Unsafe {
                body: self.rewrite_block(unit, body, generic_params, locals),
                span: span.clone(),
            },
            Stmt::Arena {
                size,
                zero_on_free,
                body,
                span,
            } => Stmt::Arena {
                size: self.rewrite_expr(unit, size, generic_params, locals),
                zero_on_free: *zero_on_free,
                body: self.rewrite_block(unit, body, generic_params, locals),
                span: span.clone(),
            },
            Stmt::Scope { token, body, span } => {
                let mut scope_set = BTreeSet::new();
                if let Some(tok_name) = token {
                    scope_set.insert(tok_name.clone());
                }
                locals.push(scope_set);
                let new_body = self.rewrite_block(unit, body, generic_params, locals);
                let _ = locals.pop();
                Stmt::Scope {
                    token: token.clone(),
                    body: new_body,
                    span: span.clone(),
                }
            }
            Stmt::Defer { body, span } => {
                let new_body = match body {
                    DeferBody::Block(block) => {
                        DeferBody::Block(self.rewrite_block(unit, block, generic_params, locals))
                    }
                    DeferBody::Expr(expr) => {
                        DeferBody::Expr(self.rewrite_expr(unit, expr, generic_params, locals))
                    }
                };
                Stmt::Defer {
                    body: new_body,
                    span: span.clone(),
                }
            }
            Stmt::ContractCheck { kind, cond, span } => Stmt::ContractCheck {
                kind: *kind,
                cond: self.rewrite_expr(unit, cond, generic_params, locals),
                span: span.clone(),
            },
            Stmt::Expr { expr, span } => Stmt::Expr {
                expr: self.rewrite_expr(unit, expr, generic_params, locals),
                span: span.clone(),
            },
        }
    }

    /// rewrite เงื่อนไขและทุกแขนงของ `if`/`else if`/`else`
    fn rewrite_if(
        &mut self,
        unit: &ModuleUnit,
        if_stmt: &IfStmt,
        generic_params: &BTreeSet<String>,
        locals: &mut Vec<BTreeSet<String>>,
    ) -> IfStmt {
        let cond = self.rewrite_expr(unit, &if_stmt.cond, generic_params, locals);
        let then_block = self.rewrite_block(unit, &if_stmt.then_block, generic_params, locals);
        let else_branch = if_stmt.else_branch.as_ref().map(|eb| match eb {
            ElseBranch::If(nested) => ElseBranch::If(Box::new(self.rewrite_if(
                unit,
                nested,
                generic_params,
                locals,
            ))),
            ElseBranch::Block(block) => {
                ElseBranch::Block(self.rewrite_block(unit, block, generic_params, locals))
            }
        });
        IfStmt {
            cond,
            then_block,
            else_branch,
            span: if_stmt.span.clone(),
        }
    }

    /// rewrite การอ้างชื่อชนิด ฟังก์ชัน enum และ struct ภายใน expression
    fn rewrite_expr(
        &mut self,
        unit: &ModuleUnit,
        expr: &Expr,
        generic_params: &BTreeSet<String>,
        locals: &[BTreeSet<String>],
    ) -> Expr {
        let kind = match &expr.kind {
            ExprKind::IntLit(_)
            | ExprKind::UnitLit { .. }
            | ExprKind::FloatLit(_)
            | ExprKind::StrLit(_)
            | ExprKind::ByteLit(_)
            | ExprKind::BoolLit(_)
            | ExprKind::Ident(_) => expr.kind.clone(),
            ExprKind::Unary { op, operand } => ExprKind::Unary {
                op: *op,
                operand: Box::new(self.rewrite_expr(unit, operand, generic_params, locals)),
            },
            ExprKind::Binary { op, lhs, rhs } => ExprKind::Binary {
                op: *op,
                lhs: Box::new(self.rewrite_expr(unit, lhs, generic_params, locals)),
                rhs: Box::new(self.rewrite_expr(unit, rhs, generic_params, locals)),
            },
            ExprKind::Call { callee, args } => {
                let new_args: Vec<CallArg> = args
                    .iter()
                    .map(|a| CallArg {
                        mode: a.mode,
                        expr: self.rewrite_expr(unit, &a.expr, generic_params, locals),
                        span: a.span.clone(),
                    })
                    .collect();
                let new_callee = self.rewrite_call_callee(unit, callee, generic_params, locals);
                ExprKind::Call {
                    callee: Box::new(new_callee),
                    args: new_args,
                }
            }
            ExprKind::Dbg { expr: inner } => ExprKind::Dbg {
                expr: Box::new(self.rewrite_expr(unit, inner, generic_params, locals)),
            },
            ExprKind::Spawn { expr: inner } => ExprKind::Spawn {
                expr: Box::new(self.rewrite_expr(unit, inner, generic_params, locals)),
            },
            ExprKind::Field { base, name } => {
                // Unit enum variant จากโมดูลที่ import: `alias.Enum.Variant`
                if let ExprKind::Field {
                    base: inner_base,
                    name: enum_name,
                } = &base.kind
                    && let ExprKind::Ident(alias) = &inner_base.kind
                    && !Self::is_shadowed(locals, alias)
                    && unit.import_targets.contains_key(alias)
                {
                    if let Some(mangled) =
                        self.resolve_imported_enum(unit, alias, enum_name, &base.span)
                    {
                        return Expr {
                            kind: ExprKind::Field {
                                base: Box::new(Expr {
                                    kind: ExprKind::Ident(mangled),
                                    span: base.span.clone(),
                                }),
                                name: name.clone(),
                            },
                            span: expr.span.clone(),
                        };
                    }
                    return expr.clone();
                }

                // ห้ามอ้าง module alias เหมือน struct field: `alias.private_sym`
                if let ExprKind::Ident(alias) = &base.kind
                    && !Self::is_shadowed(locals, alias)
                    && let Some(&target_id) = unit.import_targets.get(alias)
                {
                    let idx = self.indices.get(&target_id);
                    let is_private = idx.is_some_and(|i| {
                        i.funcs.get(name) == Some(&false)
                            || i.structs.get(name) == Some(&false)
                            || i.enums.get(name) == Some(&false)
                    });
                    if is_private {
                        self.emit(
                            "E0201",
                            "private_symbol",
                            expr.span.clone(),
                            format!(
                                "symbol `{alias}.{name}` is private (mark with `pub` to export)"
                            ),
                            format!(
                                "symbol `{alias}.{name}` เป็น private (ใส่ `pub` เพื่อส่งออกนอกโมดูล)"
                            ),
                        );
                    } else {
                        self.emit(
                            "E0201",
                            "invalid_module_reference",
                            expr.span.clone(),
                            format!("invalid module reference `{alias}.{name}`"),
                            format!("การอ้างถึงสมาชิกโมดูล `{alias}.{name}` ไม่ถูกต้อง"),
                        );
                    }
                    return expr.clone();
                }

                // Unit enum variant ภายในโมดูลตัวเอง (`id > 0`) — และบล็อกการอ้างอิง enum ของ root
                if unit.id > 0
                    && let ExprKind::Ident(base_name) = &base.kind
                    && !Self::is_shadowed(locals, base_name)
                    && !unit.import_targets.contains_key(base_name)
                    && !Self::is_imported_std_alias(unit, base_name)
                {
                    if self
                        .indices
                        .get(&unit.id)
                        .is_some_and(|i| i.enums.contains_key(base_name))
                    {
                        return Expr {
                            kind: ExprKind::Field {
                                base: Box::new(Expr {
                                    kind: ExprKind::Ident(format!(
                                        "{}{base_name}",
                                        mod_prefix(unit.id)
                                    )),
                                    span: base.span.clone(),
                                }),
                                name: name.clone(),
                            },
                            span: expr.span.clone(),
                        };
                    }
                    self.emit(
                        "E0201",
                        "unknown_symbol",
                        base.span.clone(),
                        format!("unknown symbol `{base_name}` in this module"),
                        format!("ไม่พบ `{base_name}` ในโมดูลนี้"),
                    );
                    return expr.clone();
                }

                ExprKind::Field {
                    base: Box::new(self.rewrite_expr(unit, base, generic_params, locals)),
                    name: name.clone(),
                }
            }
            ExprKind::Try { expr: inner } => ExprKind::Try {
                expr: Box::new(self.rewrite_expr(unit, inner, generic_params, locals)),
            },
            ExprKind::Slice { base, start, end } => ExprKind::Slice {
                base: Box::new(self.rewrite_expr(unit, base, generic_params, locals)),
                start: start
                    .as_deref()
                    .map(|e| Box::new(self.rewrite_expr(unit, e, generic_params, locals))),
                end: end
                    .as_deref()
                    .map(|e| Box::new(self.rewrite_expr(unit, e, generic_params, locals))),
            },
            ExprKind::Index { base, index } => ExprKind::Index {
                base: Box::new(self.rewrite_expr(unit, base, generic_params, locals)),
                index: Box::new(self.rewrite_expr(unit, index, generic_params, locals)),
            },
            ExprKind::StructLit { name, fields } => {
                let new_fields = fields
                    .iter()
                    .map(|f| FieldInit {
                        name: f.name.clone(),
                        value: self.rewrite_expr(unit, &f.value, generic_params, locals),
                        span: f.span.clone(),
                    })
                    .collect();
                ExprKind::StructLit {
                    name: self.resolve_struct_lit_name(unit, name, &expr.span),
                    fields: new_fields,
                }
            }
            ExprKind::GenericStructLit {
                name,
                type_args,
                fields,
            } => {
                let new_args = type_args
                    .iter()
                    .map(|t| self.rewrite_type(unit, t, generic_params))
                    .collect();
                let new_fields = fields
                    .iter()
                    .map(|f| FieldInit {
                        name: f.name.clone(),
                        value: self.rewrite_expr(unit, &f.value, generic_params, locals),
                        span: f.span.clone(),
                    })
                    .collect();
                ExprKind::GenericStructLit {
                    name: self.resolve_struct_lit_name(unit, name, &expr.span),
                    type_args: new_args,
                    fields: new_fields,
                }
            }
            ExprKind::UnsafeBlock(block) => {
                let mut locals_vec = locals.to_vec();
                ExprKind::UnsafeBlock(self.rewrite_block(
                    unit,
                    block,
                    generic_params,
                    &mut locals_vec,
                ))
            }
            ExprKind::EnumVariant {
                enum_name,
                variant,
                args,
            } => {
                let new_name = if unit.id > 0 {
                    if self
                        .indices
                        .get(&unit.id)
                        .is_some_and(|i| i.enums.contains_key(enum_name))
                    {
                        format!("{}{enum_name}", mod_prefix(unit.id))
                    } else {
                        self.emit(
                            "E0201",
                            "unknown_type",
                            expr.span.clone(),
                            format!("enum `{enum_name}` is not defined in this module"),
                            format!("ไม่พบ enum `{enum_name}` ในโมดูลนี้"),
                        );
                        enum_name.clone()
                    }
                } else {
                    enum_name.clone()
                };
                ExprKind::EnumVariant {
                    enum_name: new_name,
                    variant: variant.clone(),
                    args: args
                        .iter()
                        .map(|a| self.rewrite_expr(unit, a, generic_params, locals))
                        .collect(),
                }
            }
            ExprKind::PointerCast {
                target,
                expr: inner,
            } => ExprKind::PointerCast {
                target: self.rewrite_type(unit, target, generic_params),
                expr: Box::new(self.rewrite_expr(unit, inner, generic_params, locals)),
            },
        };
        Expr {
            kind,
            span: expr.span.clone(),
        }
    }

    /// rewrite นิพจน์ผู้ถูกเรียกในคำสั่ง call (รองรับ `alias.fn`, `alias.Enum.Variant` และฟังก์ชันในโมดูลตัวเอง)
    fn rewrite_call_callee(
        &mut self,
        unit: &ModuleUnit,
        callee: &Expr,
        generic_params: &BTreeSet<String>,
        locals: &[BTreeSet<String>],
    ) -> Expr {
        // 1. การเรียกฟังก์ชันจากโมดูลที่ import: `alias.fn_name(...)`
        if let ExprKind::Field { base, name } = &callee.kind
            && let ExprKind::Ident(alias) = &base.kind
            && !Self::is_shadowed(locals, alias)
            && let Some(&target_id) = unit.import_targets.get(alias)
        {
            let vis = self
                .indices
                .get(&target_id)
                .and_then(|idx| idx.funcs.get(name).copied());
            match vis {
                Some(true) => {
                    return Expr {
                        kind: ExprKind::Ident(format!("{}{name}", mod_prefix(target_id))),
                        span: callee.span.clone(),
                    };
                }
                Some(false) => {
                    self.emit(
                        "E0201",
                        "private_symbol",
                        callee.span.clone(),
                        format!("function `{alias}.{name}` is private (mark with `pub` to export)"),
                        format!("ฟังก์ชัน `{alias}.{name}` เป็น private (ใส่ `pub` เพื่อส่งออกนอกโมดูล)"),
                    );
                    return callee.clone();
                }
                None => {
                    self.emit(
                        "E0201",
                        "unknown_function",
                        callee.span.clone(),
                        format!("module `{alias}` has no function `{name}`"),
                        format!("โมดูล `{alias}` ไม่มีฟังก์ชัน `{name}`"),
                    );
                    return callee.clone();
                }
            }
        }

        // 2. การสร้าง enum variant จากโมดูลที่ import: `alias.Enum.Variant(...)`
        if let ExprKind::Field {
            base: enum_expr,
            name: variant,
        } = &callee.kind
            && let ExprKind::Field {
                base: alias_expr,
                name: enum_name,
            } = &enum_expr.kind
            && let ExprKind::Ident(alias) = &alias_expr.kind
            && !Self::is_shadowed(locals, alias)
            && unit.import_targets.contains_key(alias)
        {
            if let Some(mangled) =
                self.resolve_imported_enum(unit, alias, enum_name, &enum_expr.span)
            {
                return Expr {
                    kind: ExprKind::Field {
                        base: Box::new(Expr {
                            kind: ExprKind::Ident(mangled),
                            span: enum_expr.span.clone(),
                        }),
                        name: variant.clone(),
                    },
                    span: callee.span.clone(),
                };
            }
            return callee.clone();
        }

        // 3. การเรียกฟังก์ชันภายในโมดูลตัวเอง (`id > 0`) — และบล็อกการเรียก symbol ของ root
        if unit.id > 0
            && let ExprKind::Ident(fn_name) = &callee.kind
            && !Self::is_shadowed(locals, fn_name)
        {
            if self
                .indices
                .get(&unit.id)
                .is_some_and(|idx| idx.funcs.contains_key(fn_name))
            {
                return Expr {
                    kind: ExprKind::Ident(format!("{}{fn_name}", mod_prefix(unit.id))),
                    span: callee.span.clone(),
                };
            }
            if self
                .indices
                .get(&unit.id)
                .is_some_and(|idx| idx.externs.contains(fn_name))
                || Self::is_builtin_callable(fn_name)
            {
                return callee.clone();
            }
            if self.embedded.contains(&unit.id)
                && let Some(op) = FloatOp::from_std_name(fn_name)
            {
                return Expr {
                    kind: ExprKind::Ident(op.internal_name().to_string()),
                    span: callee.span.clone(),
                };
            }
            self.emit(
                "E0201",
                "unknown_function",
                callee.span.clone(),
                format!("function `{fn_name}` is not defined in this module"),
                format!("ไม่พบฟังก์ชัน `{fn_name}` ในโมดูลนี้"),
            );
            return callee.clone();
        }

        // 4. การสร้าง enum variant ภายในโมดูลตัวเอง (`id > 0`) — และบล็อก `root_enum.Variant(...)`
        if unit.id > 0
            && let ExprKind::Field {
                base,
                name: variant,
            } = &callee.kind
            && let ExprKind::Ident(base_name) = &base.kind
            && !Self::is_shadowed(locals, base_name)
            && !Self::is_imported_std_alias(unit, base_name)
            && !unit.import_targets.contains_key(base_name)
        {
            if self
                .indices
                .get(&unit.id)
                .is_some_and(|idx| idx.enums.contains_key(base_name))
            {
                return Expr {
                    kind: ExprKind::Field {
                        base: Box::new(Expr {
                            kind: ExprKind::Ident(format!("{}{base_name}", mod_prefix(unit.id))),
                            span: base.span.clone(),
                        }),
                        name: variant.clone(),
                    },
                    span: callee.span.clone(),
                };
            }
            self.emit(
                "E0201",
                "unknown_symbol",
                base.span.clone(),
                format!("unknown symbol `{base_name}` in this module"),
                format!("ไม่พบ `{base_name}` ในโมดูลนี้"),
            );
            return callee.clone();
        }

        self.rewrite_expr(unit, callee, generic_params, locals)
    }
}

/// เปรียบเทียบโครงสร้าง `TypeKind` เพื่อตรวจว่า `extern "C"` ซ้ำข้ามโมดูลมี signature ตรงกัน
fn type_kind_eq(a: &TypeKind, b: &TypeKind) -> bool {
    match (a, b) {
        (TypeKind::Named(x), TypeKind::Named(y)) => x == y,
        (TypeKind::ConstPtr(x), TypeKind::ConstPtr(y))
        | (TypeKind::MutPtr(x), TypeKind::MutPtr(y))
        | (TypeKind::Slice(x), TypeKind::Slice(y))
        | (TypeKind::SlotMap(x), TypeKind::SlotMap(y))
        | (TypeKind::Handle(x), TypeKind::Handle(y))
        | (TypeKind::Task(x), TypeKind::Task(y))
        | (TypeKind::Channel(x), TypeKind::Channel(y)) => type_kind_eq(&x.kind, &y.kind),
        (TypeKind::CancelToken, TypeKind::CancelToken) => true,
        (TypeKind::Result { ok: ok1, err: err1 }, TypeKind::Result { ok: ok2, err: err2 }) => {
            type_kind_eq(&ok1.kind, &ok2.kind) && type_kind_eq(&err1.kind, &err2.kind)
        }
        (
            TypeKind::UserGeneric { name: n1, args: a1 },
            TypeKind::UserGeneric { name: n2, args: a2 },
        ) => {
            n1 == n2
                && a1.len() == a2.len()
                && a1
                    .iter()
                    .zip(a2.iter())
                    .all(|(x, y)| type_kind_eq(&x.kind, &y.kind))
        }
        _ => false,
    }
}

/// ตรวจว่าประกาศ `extern "C"` สองรายการมีชื่อ พารามิเตอร์ variadic และชนิดคืนค่าตรงกันทุกประการ
fn extern_sig_eq(a: &ExternFn, b: &ExternFn) -> bool {
    a.name == b.name
        && a.is_variadic == b.is_variadic
        && a.params.len() == b.params.len()
        && a.params
            .iter()
            .zip(b.params.iter())
            .all(|(p1, p2)| p1.mode == p2.mode && type_kind_eq(&p1.ty.kind, &p2.ty.kind))
        && match (&a.return_type, &b.return_type) {
            (None, None) => true,
            (Some(r1), Some(r2)) => type_kind_eq(&r1.kind, &r2.kind),
            _ => false,
        }
}

/// รวม `ModuleUnit` ทั้งหมดให้เป็น `Ast<Unchecked>` เดียวพร้อมบังคับ `pub` ข้ามโมดูล (`D-018`)
pub fn merge_modules(units: &[ModuleUnit]) -> Result<Ast<vex_parser::Unchecked>, Vec<Diagnostic>> {
    merge_modules_with_embedded(units, &BTreeSet::new())
}

/// เหมือน [`merge_modules`] โดยโมดูลที่ `id` อยู่ใน `embedded` เรียก [`FloatOp`] ได้ (`D-055`)
pub fn merge_modules_with_embedded(
    units: &[ModuleUnit],
    embedded: &BTreeSet<usize>,
) -> Result<Ast<vex_parser::Unchecked>, Vec<Diagnostic>> {
    let Some(root) = units.iter().find(|u| u.id == 0).or_else(|| units.first()) else {
        return Err(vec![Diagnostic {
            code: "E0200",
            kind: "empty_module_set",
            severity: Severity::Error,
            span: None,
            message_en: "no source modules provided to merge".to_string(),
            message_th: "ไม่พบโมดูลซอร์สโค้ดสำหรับรวมโปรแกรม".to_string(),
            suggested_edits: Vec::new(),
        }]);
    };

    let mut merger = Merger::new(units, embedded);
    let mut merged_imports = Vec::new();
    let mut merged_decls = Vec::new();
    let mut seen_externs: BTreeMap<String, ExternFn> = BTreeMap::new();

    for unit in units {
        merged_imports.extend(unit.ast.imports().iter().cloned());
        for decl in unit.ast.decls() {
            let rewritten = merger.rewrite_decl(unit, decl);
            match rewritten {
                TopDecl::Extern(ext) => {
                    let mut kept = Vec::new();
                    for f in ext.fns {
                        if let Some(prev) = seen_externs.get(&f.name) {
                            if extern_sig_eq(prev, &f) {
                                continue;
                            }
                        } else {
                            seen_externs.insert(f.name.clone(), f.clone());
                        }
                        kept.push(f);
                    }
                    if !kept.is_empty() {
                        merged_decls.push(TopDecl::Extern(ExternBlock {
                            abi: ext.abi,
                            abi_span: ext.abi_span,
                            fns: kept,
                            span: ext.span,
                        }));
                    }
                }
                other => merged_decls.push(other),
            }
        }
    }

    if !merger.diagnostics.is_empty() {
        crate::dedupe_diagnostics(&mut merger.diagnostics);
        return Err(merger.diagnostics);
    }

    Ok(Ast::from_parts_unchecked(
        root.ast.package().to_string(),
        root.ast.package_span().clone(),
        merged_imports,
        merged_decls,
        root.ast.span().clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vex_lexer::tokenize;
    use vex_parser::parse;

    fn parse_unit(id: usize, file: &str, src: &str, imports: &[(&str, usize)]) -> ModuleUnit {
        let tokens = tokenize(file, src).unwrap();
        let ast = parse(file, &tokens).unwrap();
        let import_targets = imports
            .iter()
            .map(|(k, v)| ((*k).to_string(), *v))
            .collect();
        ModuleUnit {
            id,
            ast,
            import_targets,
        }
    }

    #[test]
    fn merges_pub_funcs_structs_generics_and_enums_across_modules() {
        let math = parse_unit(
            1,
            "math.vex",
            r#"package math
pub type Point struct {
    pub x i64
    pub y i64
}
pub type Box[T] struct {
    pub val T
}
pub type Shape enum {
    Unit
    Circle(i64)
}
func helper(v i64) i64 { return v + 1 }
pub func add_pt(p Point) i64 { return helper(p.x + p.y) }
pub func id[T](v T) T { return v }
"#,
            &[],
        );
        let main = parse_unit(
            0,
            "main.vex",
            r#"package main
use math
func helper() i64 { return 99 }
pub func main() i32 {
    p := math.Point { x: 1, y: 2 }
    b := math.Box[i64] { val: math.id(42) }
    s := math.Shape.Circle(7)
    u := math.Shape.Unit
    if math.add_pt(p) == 4 && b.val == 42 && s.tag == 1 && u.tag == 0 && helper() == 99 {
        return 0
    }
    return 1
}
"#,
            &[("math", 1)],
        );
        let merged = merge_modules(&[main, math]).unwrap();
        let _typed = crate::check(merged).unwrap();
    }

    #[test]
    fn rejects_private_func_type_enum_and_field() {
        let lib = parse_unit(
            1,
            "lib.vex",
            r#"package lib
type Hidden struct { pub x i64 }
type Secret enum { A }
pub type Account struct {
    pub id i64
    secret i64
}
func internal() i64 { return 1 }
"#,
            &[],
        );

        let call_priv = parse_unit(
            0,
            "main.vex",
            "package main\nuse lib\nfunc main() i32 { return i32(lib.internal()) }\n",
            &[("lib", 1)],
        );
        let errs = merge_modules(&[call_priv, lib.clone()]).unwrap_err();
        assert_eq!(errs[0].code, "E0201");
        assert_eq!(errs[0].kind, "private_symbol");

        let type_priv = parse_unit(
            0,
            "main.vex",
            "package main\nuse lib\nfunc f(h lib.Hidden) i64 { return h.x }\n",
            &[("lib", 1)],
        );
        let errs = merge_modules(&[type_priv, lib.clone()]).unwrap_err();
        assert_eq!(errs[0].code, "E0201");
        assert_eq!(errs[0].kind, "private_symbol");

        let enum_priv = parse_unit(
            0,
            "main.vex",
            "package main\nuse lib\nfunc main() i32 { s := lib.Secret.A; return i32(s.tag) }\n",
            &[("lib", 1)],
        );
        let errs = merge_modules(&[enum_priv, lib.clone()]).unwrap_err();
        assert_eq!(errs[0].code, "E0201");
        assert_eq!(errs[0].kind, "private_symbol");

        let field_priv = parse_unit(
            0,
            "main.vex",
            "package main\nuse lib\nfunc f(a lib.Account) i64 { return a.secret }\n",
            &[("lib", 1)],
        );
        let merged = merge_modules(&[field_priv, lib]).unwrap();
        let errs = crate::check(merged).unwrap_err();
        assert_eq!(errs[0].code, "E0201");
        assert_eq!(errs[0].kind, "private_field");
    }

    #[test]
    fn diamond_import_shares_same_concrete_type() {
        let common = parse_unit(
            3,
            "common.vex",
            "package common\npub type Item struct { pub v i64 }\n",
            &[],
        );
        let a = parse_unit(
            1,
            "a.vex",
            "package a\nuse common\npub func make(v i64) common.Item { return common.Item { v: v } }\n",
            &[("common", 3)],
        );
        let b = parse_unit(
            2,
            "b.vex",
            "package b\nuse common\npub func read(it common.Item) i64 { return it.v }\n",
            &[("common", 3)],
        );
        let root = parse_unit(
            0,
            "main.vex",
            "package main\nuse a\nuse b\npub func main() i32 { return i32(b.read(a.make(0))) }\n",
            &[("a", 1), ("b", 2)],
        );
        let merged = merge_modules(&[root, a, b, common]).unwrap();
        let _typed = crate::check(merged).unwrap();
    }

    #[test]
    fn transitive_std_os_import_requires_capability() {
        let helper = parse_unit(
            1,
            "helper.vex",
            "package helper\nuse std/os\npub func ping() i32 { return 0 }\n",
            &[],
        );
        let root = parse_unit(
            0,
            "main.vex",
            "package main\nuse helper\npub func main() i32 { return helper.ping() }\n",
            &[("helper", 1)],
        );
        let merged = merge_modules(&[root, helper]).unwrap();
        let opts = crate::CheckOptions::dev().with_capabilities(BTreeSet::new());
        let errs = crate::check_with_options(merged, opts).unwrap_err();
        assert_eq!(errs[0].code, "E0242");
    }
}
