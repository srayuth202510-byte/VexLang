//! โครงสร้าง AST สำหรับภาษา Vex Phase 1 (`docs/spec/01-mvp.md` §3)
//!
//! ทุกโหนดเก็บ `Span` จริงจากซอร์สโค้ดเพื่อให้ `vex-sema` และ `vex-diag`
//! ชี้ตำแหน่ง `file:line:col (bytes start..end)` ได้อย่างแม่นยำ (`P4`)

use vex_diag::Span;
use vex_lexer::SizeUnit;

/// รายการประกาศระดับบนสุดภายในหนึ่งไฟล์ (Top-level declaration)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopDecl {
    /// การประกาศฟังก์ชัน (`pub? func ...`)
    Func(FuncDecl),
    /// การประกาศ struct (`pub? type Name struct { ... }`)
    Struct(StructDecl),
    /// การประกาศ tagged union (`pub? type Name enum { ... }`) — Phase 3 (`D-018`)
    Enum(EnumDecl),
    /// บล็อกประกาศฟังก์ชันภายนอก (`extern "C" { ... }`)
    Extern(ExternBlock),
}

/// พารามิเตอร์ชนิด generic (`[T, U]`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericParam {
    pub name: String,
    pub span: Span,
}

/// ประเภทของสัญญา dev contract (`D-015`, `D-018`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractKind {
    Requires,
    Ensures,
}

/// ข้อความสัญญาของฟังก์ชัน (`requires expr` / `ensures expr`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractClause {
    pub kind: ContractKind,
    pub expr: Expr,
    pub span: Span,
}

/// คำสั่งใช้โมดูลระดับไฟล์ (`use path/name`, `D-027`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportDecl {
    pub path: String,
    pub span: Span,
}

/// การประกาศ tagged union (`pub? type Name enum { Variant(T1, T2) ... }`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDecl {
    pub is_pub: bool,
    pub name: String,
    pub name_span: Span,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<EnumVariantDecl>,
    pub span: Span,
}

/// หนึ่ง variant ของ enum พร้อมรายการชนิดฟิลด์แบบ tuple
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumVariantDecl {
    pub name: String,
    pub name_span: Span,
    pub fields: Vec<TypeExpr>,
    pub span: Span,
}

/// การประกาศฟังก์ชัน
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncDecl {
    pub is_pub: bool,
    pub name: String,
    pub name_span: Span,
    pub generics: Vec<GenericParam>,
    pub params: Vec<Param>,
    pub return_type: Option<TypeExpr>,
    pub contracts: Vec<ContractClause>,
    pub body: Block,
    pub span: Span,
}

/// โหมดการรับและส่งพารามิเตอร์ตามสัญญา Local Ownership (`docs/spec/02-safety.md` §4.2)
///
/// - `Let`: ยืมอ่านอย่างเดียว (ค่าเริ่มต้น)
/// - `Inout`: ยืมแก้ไขได้แบบ exclusive (ต้องเขียน `inout` ทั้งหัวฟังก์ชันและจุดเรียก)
/// - `Move`: โอนความเป็นเจ้าของเข้าฟังก์ชัน (ต้องเขียน `move` ทั้งหัวฟังก์ชันและจุดเรียก)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamMode {
    Let,
    Inout,
    Move,
}

/// พารามิเตอร์ของฟังก์ชัน (`[inout | move] name Type`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub mode: ParamMode,
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

/// อาร์กิวเมนต์ที่จุดเรียกฟังก์ชัน (`[inout | move] expr`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallArg {
    pub mode: ParamMode,
    pub expr: Expr,
    pub span: Span,
}

/// การประกาศชนิด `struct`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDecl {
    pub is_pub: bool,
    pub name: String,
    pub name_span: Span,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<FieldDecl>,
    pub span: Span,
}

/// ฟิลด์ภายใน `struct` (`pub? name Type`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDecl {
    pub is_pub: bool,
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

/// บล็อก `extern "<abi>" { ... }`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternBlock {
    pub abi: String,
    pub abi_span: Span,
    pub fns: Vec<ExternFn>,
    pub span: Span,
}

/// การประกาศฟังก์ชันภายในบล็อก `extern`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternFn {
    pub name: String,
    pub name_span: Span,
    pub params: Vec<Param>,
    /// `true` เมื่อลงท้ายด้วย `...` (เช่น `printf`)
    pub is_variadic: bool,
    pub return_type: Option<TypeExpr>,
    pub span: Span,
}

/// นิพจน์ชนิดข้อมูล (Type expression)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

/// รูปแบบชนิดข้อมูลที่รองรับใน Phase 1–2 (`docs/spec/02-safety.md` §2.2)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeKind {
    /// ชนิดพื้นฐานหรือชื่อ `struct`
    Named(String),
    /// ตัวชี้แบบอ่านได้อย่างเดียว (`*const T`)
    ConstPtr(Box<TypeExpr>),
    /// ตัวชี้แบบแก้ไขได้ (`*mut T`)
    MutPtr(Box<TypeExpr>),
    /// slice view (`[]T`) ที่จองจาก `@arena`
    Slice(Box<TypeExpr>),
    /// ชนิดผลลัพธ์ built-in (`Result[T, E]`)
    Result {
        ok: Box<TypeExpr>,
        err: Box<TypeExpr>,
    },
    /// ชนิด generational map built-in (`SlotMap[T]`)
    SlotMap(Box<TypeExpr>),
    /// ชนิด handle คู่กับ `SlotMap[T]` (`Handle[T]`)
    Handle(Box<TypeExpr>),
    /// ชนิด owned task handle คู่กับ `@scope` / `spawn` (`Task[T]`, `D-041`)
    Task(Box<TypeExpr>),
    /// ชนิด Copy token สำหรับ cooperative cancellation (`CancelToken`, `D-041`)
    CancelToken,
    /// ชนิด bounded interior-synchronized channel (`Channel[T]`, `D-041`)
    Channel(Box<TypeExpr>),
    /// generic ที่ผู้ใช้ประกาศ (`Box[T]`) — Phase 3 (`D-018`)
    UserGeneric { name: String, args: Vec<TypeExpr> },
}

/// บล็อกของคำสั่ง `{ stmt* }`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

/// คำสั่ง (Statement) ในภาษา Vex Phase 1
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    /// การประกาศตัวแปรแบบ immutable (`x := expr`)
    ShortVarDecl {
        name: String,
        value: Expr,
        span: Span,
    },
    /// การประกาศตัวแปรแบบ mutable (`var x [T] [= expr]`)
    VarDecl {
        name: String,
        ty: Option<TypeExpr>,
        value: Option<Expr>,
        span: Span,
    },
    /// การกำหนดค่าใหม่ให้ตำแหน่งที่แก้ไขได้ (`place = expr`)
    ///
    /// `compound` คือ `place op= y`: `value` เป็น `Binary` ที่ `lhs` คือสำเนาของ `target`
    /// ทุกการตรวจจึงเหมือน `place = place op y` แต่ `vex-ir` หาตำแหน่งครั้งเดียว (`D-038`)
    Assign {
        target: Expr,
        value: Expr,
        compound: bool,
        span: Span,
    },
    /// คำสั่งเงื่อนไข `if` / `else if` / `else`
    If(IfStmt),
    /// คำสั่งแยกกรณีของ `enum`/`Result` (`D-028`)
    Match(MatchStmt),
    /// คำสั่งวนลูป `for` (3 รูปแบบตาม Go)
    For(ForStmt),
    /// การคืนค่าจากฟังก์ชัน (`return [expr]`)
    Return { value: Option<Expr>, span: Span },
    /// ออกจากลูป `for` ชั้นในสุด
    Break { span: Span },
    /// ข้ามไปรอบถัดไปของลูป `for` ชั้นในสุด
    Continue { span: Span },
    /// ขอบเขต `unsafe { ... }` ในรูปคำสั่ง
    Unsafe { body: Block, span: Span },
    /// บล็อกจัดสรรหน่วยความจำแบบ lexical (`@arena(size[, zero_on_free]) { ... }`)
    Arena {
        size: Expr,
        zero_on_free: bool,
        body: Block,
        span: Span,
    },
    /// บล็อกทำงานขนานแบบ lexical scoped OS threads (`@scope[(tok)] { ... }`, `D-041`)
    Scope {
        token: Option<String>,
        body: Block,
        span: Span,
    },
    /// คำสั่ง `defer` สำหรับรัน cleanup แบบ LIFO ตอนออกจาก scope (`D-013`)
    Defer { body: DeferBody, span: Span },
    /// จุดตรวจ dev contract ที่ sema ฝังเข้าไป (`D-018`)
    ContractCheck {
        kind: ContractKind,
        cond: Expr,
        span: Span,
    },
    /// นิพจน์ที่ใช้เป็นคำสั่ง
    Expr { expr: Expr, span: Span },
}

/// รูปแบบเนื้อหาของคำสั่ง `defer` (`defer { ... }` หรือ `defer expr`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeferBody {
    Block(Block),
    Expr(Expr),
}

/// โครงสร้างคำสั่ง `if`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfStmt {
    pub cond: Expr,
    pub then_block: Block,
    pub else_branch: Option<ElseBranch>,
    pub span: Span,
}

/// แขนง `else` ของคำสั่ง `if`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElseBranch {
    /// `else if ...`
    If(Box<IfStmt>),
    /// `else { ... }`
    Block(Block),
}

/// โครงสร้างคำสั่ง `match` (`D-028`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchStmt {
    pub scrutinee: Expr,
    pub arms: Vec<MatchArm>,
    /// แขน `else` ที่รับ variant ที่เหลือ (อยู่ท้ายสุดเสมอ)
    pub else_block: Option<Block>,
    pub span: Span,
}

/// แขนหนึ่งแขนของ `match`: `Variant(a, _) { ... }`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchArm {
    pub variant: String,
    pub variant_span: Span,
    /// ชื่อที่รับค่าแต่ละ field ตามลำดับ (`_` คือข้าม)
    pub bindings: Vec<(String, Span)>,
    pub body: Block,
}

/// รูปแบบของคำสั่งวนลูป `for` ทั้ง 3 แบบ
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForStmt {
    /// ลูปไม่มีเงื่อนไข: `for { ... }`
    Infinite { body: Block, span: Span },
    /// ลูปแบบ while: `for cond { ... }`
    While { cond: Expr, body: Block, span: Span },
    /// ลูป 3 ส่วน: `for init; cond; post { ... }`
    Classic {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        post: Option<Box<Stmt>>,
        body: Block,
        span: Span,
    },
}

impl ForStmt {
    /// ตำแหน่งของลูปทั้งก้อน
    #[must_use]
    pub const fn span(&self) -> &Span {
        match self {
            Self::Infinite { span, .. } | Self::While { span, .. } | Self::Classic { span, .. } => {
                span
            }
        }
    }

    /// ลูปไม่มีเงื่อนไขและไม่มี `break` ของตัวเอง โค้ดหลังลูปจึงไม่มีวันทำงาน (`D-049`)
    ///
    /// ดูจากรูปของโค้ดเท่านั้น: `for true` และ `break` ที่ไม่มีวันถึงยังถือว่าลูปจบได้
    #[must_use]
    pub fn never_exits(&self) -> bool {
        match self {
            Self::Infinite { body, .. }
            | Self::Classic {
                cond: None, body, ..
            } => !body.has_break(),
            Self::While { .. } | Self::Classic { cond: Some(_), .. } => false,
        }
    }
}

impl Block {
    /// มี `break` ที่ออกจากลูปซึ่งครอบบล็อกนี้หรือไม่ ไม่นับ `break` ของลูปที่ซ้อนข้างใน
    fn has_break(&self) -> bool {
        self.stmts.iter().any(Stmt::has_break)
    }
}

impl Stmt {
    /// เขียนครบทุกแบบ เพื่อให้คำสั่งใหม่ที่มีบล็อกข้างในต้องมาตัดสินที่นี่
    fn has_break(&self) -> bool {
        match self {
            Self::Break { .. } => true,
            Self::If(stmt) => stmt.has_break(),
            Self::Match(stmt) => {
                stmt.arms.iter().any(|arm| arm.body.has_break())
                    || stmt.else_block.as_ref().is_some_and(Block::has_break)
            }
            Self::Unsafe { body, .. }
            | Self::Arena { body, .. }
            | Self::Scope { body, .. }
            | Self::Defer {
                body: DeferBody::Block(body),
                ..
            } => body.has_break(),
            Self::For(_)
            | Self::Defer {
                body: DeferBody::Expr(_),
                ..
            }
            | Self::ShortVarDecl { .. }
            | Self::VarDecl { .. }
            | Self::Assign { .. }
            | Self::Return { .. }
            | Self::Continue { .. }
            | Self::ContractCheck { .. }
            | Self::Expr { .. } => false,
        }
    }
}

impl IfStmt {
    fn has_break(&self) -> bool {
        self.then_block.has_break()
            || match &self.else_branch {
                Some(ElseBranch::If(stmt)) => stmt.has_break(),
                Some(ElseBranch::Block(block)) => block.has_break(),
                None => false,
            }
    }
}

/// นิพจน์ (Expression) พร้อมตำแหน่งจริงในไฟล์ซอร์ส
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

/// รายการชนิดของนิพจน์ใน Phase 1
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprKind {
    IntLit(u64),
    UnitLit {
        value: u64,
        unit: SizeUnit,
    },
    FloatLit(String),
    StrLit(String),
    /// ไบต์เดียวชนิด `u8` (`D-038`)
    ByteLit(u8),
    BoolLit(bool),
    Ident(String),
    /// นิพจน์ unary (`-x`, `!x`, `*p`, `&x`)
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    /// นิพจน์ binary (Pratt precedence)
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// การเรียกฟังก์ชันหรือ explicit cast (`f(a, inout b, move c)` หรือ `u64(x)`)
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    /// built-in `dbg(expr)` สำหรับ dev build (บล็อกใน `--release`)
    Dbg {
        expr: Box<Expr>,
    },
    /// แตก task ขนานภายใน `@scope` (`spawn f(args...)`, `D-041`)
    Spawn {
        expr: Box<Expr>,
    },
    /// การเข้าถึงฟิลด์ (`u.คะแนน`)
    Field {
        base: Box<Expr>,
        name: String,
    },
    /// การส่งต่อข้อผิดพลาดแบบ postfix (`expr?`)
    Try {
        expr: Box<Expr>,
    },
    /// การเข้าถึงสมาชิก slice (`s[i]`)
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    /// ตัดช่วง `base[start:end]` โดยไม่คัดลอก (`D-032`); ขอบที่เว้นไว้คือหัวหรือท้ายของค่าเดิม
    Slice {
        base: Box<Expr>,
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
    },
    /// Struct literal (`ผู้ใช้ { ชื่อ: "สมชาย", คะแนน: 10 }`)
    StructLit {
        name: String,
        fields: Vec<FieldInit>,
    },
    /// ขอบเขต `unsafe { ... }` ในรูปนิพจน์
    UnsafeBlock(Block),
    /// Generic struct literal (`Box[i64] { val: 1 }`)
    GenericStructLit {
        name: String,
        type_args: Vec<TypeExpr>,
        fields: Vec<FieldInit>,
    },
    /// Enum variant ที่ sema resolve แล้ว (`Shape.Circle(7)`) — Phase 3
    EnumVariant {
        enum_name: String,
        variant: String,
        args: Vec<Expr>,
    },
    /// Explicit pointer cast (`(*const T)(expr)`) — `D-024`
    PointerCast {
        target: TypeExpr,
        expr: Box<Expr>,
    },
}

/// การกำหนดค่าฟิลด์ภายใน struct literal (`name: expr`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldInit {
    pub name: String,
    pub value: Expr,
    pub span: Span,
}

/// ตัวดำเนินการแบบ unary
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
    /// `~x` กลับบิตของจำนวนเต็ม (`D-042`)
    BitNot,
    Deref,
    AddrOf,
}

/// ตัวดำเนินการแบบ binary
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    /// บวกแบบ wrap ชัดเจน (`+%`)
    AddWrap,
    /// ลบแบบ wrap ชัดเจน (`-%`)
    SubWrap,
    BitOr,
    BitXor,
    Mul,
    Div,
    Rem,
    /// คูณแบบ wrap ชัดเจน (`*%`)
    MulWrap,
    Shl,
    Shr,
    BitAnd,
}

impl BinaryOp {
    /// ตรวจว่าเป็นตัวดำเนินการเปรียบเทียบ (บังคับ non-associative เพื่อกัน `a < b < c`)
    #[must_use]
    pub const fn is_comparison(self) -> bool {
        matches!(
            self,
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge
        )
    }
}
