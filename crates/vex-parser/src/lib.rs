#![forbid(unsafe_code)]
//! Parser แบบ Go-style `LL(1)`/`LL(2)` + Pratt expression parser พร้อม Type-State (`P8`)
//!
//! `vex-parser` สร้างได้เฉพาะ `Ast<Unchecked>` เท่านั้น ฟิลด์ภายในทั้งหมดเป็น private
//! การแปลงเป็น `TypedAst` ทำได้ทางเดียวผ่าน `vex-sema::check`

mod ast;

pub use ast::{
    BinaryOp, Block, CallArg, ContractClause, ContractKind, DeferBody, ElseBranch, EnumDecl,
    EnumVariantDecl, Expr, ExprKind, ExternBlock, ExternFn, FieldDecl, FieldInit, ForStmt,
    FuncDecl, GenericParam, IfStmt, ImportDecl, MatchArm, MatchStmt, Param, ParamMode, Stmt,
    StructDecl, TopDecl, TypeExpr, TypeKind, UnaryOp,
};

use std::marker::PhantomData;
use vex_diag::{Diagnostic, Severity, Span, SuggestedEdit};
use vex_lexer::{Token, TokenKind};

/// สถานะของ AST ที่ยังไม่ผ่านการตรวจ type และ ownership
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unchecked;

/// โครงสร้าง AST ระดับไฟล์ที่ฟิลด์ภายในเป็น private เพื่อกันการแก้ไขหลังตรวจเสร็จ (`P8`)
///
/// ```compile_fail
/// use vex_diag::Span;
/// use vex_parser::Ast;
///
/// let mut ast = Ast::new_unchecked("billing", Span::point("billing.vex", 1, 1, 0));
/// ast.package = "forged".to_string();
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ast<State> {
    package: String,
    package_span: Span,
    imports: Vec<ImportDecl>,
    decls: Vec<TopDecl>,
    span: Span,
    _state: PhantomData<State>,
}

impl<State> Ast<State> {
    /// คืนชื่อ package ที่ไฟล์ประกาศไว้
    #[must_use]
    pub fn package(&self) -> &str {
        &self.package
    }

    /// คืนตำแหน่งของชื่อ package ในซอร์สโค้ด
    #[must_use]
    pub fn package_span(&self) -> &Span {
        &self.package_span
    }

    /// คืนรายการ import ทั้งหมดในไฟล์ (`D-018`)
    #[must_use]
    pub fn imports(&self) -> &[ImportDecl] {
        &self.imports
    }

    /// คืนรายการประกาศระดับบนสุดทั้งหมดในไฟล์
    #[must_use]
    pub fn decls(&self) -> &[TopDecl] {
        &self.decls
    }

    /// คืนช่วง `Span` ที่ครอบทั้งไฟล์
    #[must_use]
    pub fn span(&self) -> &Span {
        &self.span
    }
}

impl Ast<Unchecked> {
    /// สร้าง `Ast<Unchecked>` สำหรับทดสอบ unit test ของ crate ปลายทาง
    #[must_use]
    pub fn new_unchecked(package: impl Into<String>, span: Span) -> Self {
        Self {
            package: package.into(),
            package_span: span.clone(),
            imports: Vec::new(),
            decls: Vec::new(),
            span,
            _state: PhantomData,
        }
    }

    /// สร้าง `Ast<Unchecked>` ใหม่จากส่วนประกอบ (ใช้โดย `vex-sema` หลัง monomorphization)
    #[must_use]
    pub fn from_parts_unchecked(
        package: String,
        package_span: Span,
        imports: Vec<ImportDecl>,
        decls: Vec<TopDecl>,
        span: Span,
    ) -> Self {
        Self {
            package,
            package_span,
            imports,
            decls,
            span,
            _state: PhantomData,
        }
    }
}

/// รวมช่วง `Span` ตั้งแต่ต้นโหนด `start` จนถึงท้ายโหนด `end`
fn merge_span(start: &Span, end: &Span) -> Span {
    Span {
        file: start.file.clone(),
        line: start.line,
        col: start.col,
        byte_start: start.byte_start,
        byte_end: end.byte_end,
    }
}

/// สร้าง `Box<Diagnostic>` สำหรับข้อผิดพลาดในขั้นตอน parsing
fn parse_error(
    code: &'static str,
    kind: &'static str,
    span: Span,
    message_en: impl Into<String>,
    message_th: impl Into<String>,
) -> Box<Diagnostic> {
    Box::new(Diagnostic {
        code,
        kind,
        severity: Severity::Error,
        span: Some(span),
        message_en: message_en.into(),
        message_th: message_th.into(),
        suggested_edits: Vec::new(),
    })
}

/// ตรวจด้วย lexer/parser จริงว่า `use <path>` อ่านกลับได้ path เดิม
fn is_use_path(path: &str) -> bool {
    let file = "use-path";
    vex_lexer::tokenize(file, &format!("package p\nuse {path}\n"))
        .and_then(|tokens| parse(file, &tokens))
        .is_ok_and(|ast| {
            ast.decls.is_empty() && matches!(ast.imports.as_slice(), [only] if only.path == path)
        })
}

/// แปลง token stream เป็น `Ast<Unchecked>` (fail-closed เมื่อ stream ว่าง, ไม่มี `Eof`, หรือ syntax ผิด)
pub fn parse(file: &str, tokens: &[Token]) -> Result<Ast<Unchecked>, Box<Diagnostic>> {
    let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
        return Err(parse_error(
            "E0150",
            "parser_invalid_stream",
            Span::point(file, 1, 1, 0),
            "token stream must end with EOF",
            "ลำดับ token ต้องลงท้ายด้วย EOF",
        ));
    };

    if last.kind != TokenKind::Eof {
        return Err(parse_error(
            "E0150",
            "parser_invalid_stream",
            last.span.clone(),
            "token stream must end with EOF",
            "ลำดับ token ต้องลงท้ายด้วย EOF",
        ));
    }

    let file_span = merge_span(&first.span, &last.span);
    let mut parser = Parser {
        file,
        tokens,
        pos: 0,
        depth: 0,
        height: 0,
    };
    parser.parse_file(file_span)
}

/// สถานะภายในของ Recursive Descent + Pratt parser
struct Parser<'a> {
    file: &'a str,
    tokens: &'a [Token],
    pos: usize,
    /// จำนวนชั้นที่กำลังอ่านค้างอยู่
    depth: usize,
    /// ความสูงของต้นไม้ที่อ่านเสร็จแล้วภายในชั้นปัจจุบัน
    height: usize,
}

/// จำนวนชั้นสูงสุดที่ซ้อนกันได้ เช่น วงเล็บ block และชนิด
///
/// ทุกขั้นของ compiler เดินต้นไม้แบบเรียกตัวเอง โค้ดที่ลึกกว่านี้จึงต้องได้ error แทน stack overflow (`BUG-051`)
/// และการตรวจ loop ที่ซ้อนกันใช้หน่วยความจำเพิ่มเร็วกว่าจำนวนชั้นมาก
const MAX_NESTING: usize = 256;

/// ความสูงสูงสุดของ AST รวมสายที่ต่อกันโดยไม่ได้ซ้อน เช่น `a + b + c` และ `else if`
const MAX_HEIGHT: usize = 1000;

/// ขนาด stack ที่ผู้เรียกต้องมีเพื่อเดิน AST สูง [`MAX_HEIGHT`] ซึ่ง dev build ของ compiler ใช้ราว 22 KB ต่อชั้น
pub const STACK_SIZE: usize = 128 << 20;

impl<'a> Parser<'a> {
    /// อ่านหนึ่งชั้นของต้นไม้ด้วย `read`
    fn nested<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, Box<Diagnostic>>,
    ) -> Result<T, Box<Diagnostic>> {
        self.depth += 1;
        self.check_limit(self.depth, MAX_NESTING)?;
        let siblings = std::mem::take(&mut self.height);
        let node = read(self)?;
        self.grow()?;
        self.height = self.height.max(siblings);
        self.depth -= 1;
        Ok(node)
    }

    /// ครอบสิ่งที่อ่านแล้วด้วยอีกชั้น เช่น `a + b` ใน `a + b + c` ซึ่งลึกขึ้นโดยไม่ได้เรียกซ้อน
    fn grow(&mut self) -> Result<(), Box<Diagnostic>> {
        self.height += 1;
        self.check_limit(self.height, MAX_HEIGHT)
    }

    fn check_limit(&self, depth: usize, limit: usize) -> Result<(), Box<Diagnostic>> {
        if depth <= limit {
            return Ok(());
        }
        Err(parse_error(
            "E0151",
            "nesting_too_deep",
            self.current().span.clone(),
            format!(
                "code is nested more than {limit} levels deep; split it into variables or functions"
            ),
            format!("โค้ดซ้อนลึกเกิน {limit} ชั้น ให้แยกเป็นตัวแปรหรือฟังก์ชัน"),
        ))
    }

    /// คืน token ปัจจุบัน (หากเกินขอบจะคืน token สุดท้ายที่เป็น `Eof`)
    fn current(&self) -> &'a Token {
        self.tokens
            .get(self.pos)
            .or_else(|| self.tokens.last())
            .unwrap_or_else(|| unreachable_eof(self.tokens))
    }

    /// คืน token ถัดไป 1 ตัวสำหรับตัดสินใจแบบ `LL(2)`
    fn peek_second(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos + 1)
    }

    /// เลื่อนไป token ถัดไปแล้วคืนตัวที่เพิ่งอ่านผ่าน
    fn bump(&mut self) -> &'a Token {
        let tok = self.current();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    /// ตรวจว่า token ปัจจุบันตรงกับ `kind` หรือไม่ (โดยไม่เลื่อนตำแหน่ง)
    fn check(&self, kind: &TokenKind) -> bool {
        &self.current().kind == kind
    }

    /// ข้าม `Semi` ที่ซ้ำกัน (เช่น บรรทัดว่างหรือ `;` เกิน)
    fn skip_semis(&mut self) {
        while self.check(&TokenKind::Semi) {
            let _ = self.bump();
        }
    }

    /// บังคับอ่านตัวคั่นจบคำสั่ง (`;` จาก ASI/เขียนเอง หรือก่อน `}` / `Eof`)
    fn expect_term(&mut self) -> Result<(), Box<Diagnostic>> {
        if self.check(&TokenKind::Semi) {
            self.skip_semis();
            return Ok(());
        }
        if self.check(&TokenKind::RBrace) || self.check(&TokenKind::Eof) {
            return Ok(());
        }
        let span = self.current().span.clone();
        Err(parse_error(
            "E0151",
            "syntax_error",
            span,
            "expected newline or `;` after statement",
            "คาดว่าจะพบการขึ้นบรรทัดใหม่หรือ `;` หลังคำสั่ง",
        ))
    }

    /// บังคับให้ token ปัจจุบันเป็น `expected` มิฉะนั้นคืน `E0151`
    fn expect(&mut self, expected: &TokenKind, label: &str) -> Result<&'a Token, Box<Diagnostic>> {
        if self.check(expected) {
            Ok(self.bump())
        } else {
            let span = self.current().span.clone();
            Err(parse_error(
                "E0151",
                "syntax_error",
                span,
                format!("expected {label}"),
                format!("คาดว่าจะพบ {label}"),
            ))
        }
    }

    /// บังคับอ่าน `TokenKind::Ident` แล้วคืน `(ชื่อ, span)`
    fn expect_ident(&mut self, label: &str) -> Result<(String, Span), Box<Diagnostic>> {
        let tok = self.current();
        if let TokenKind::Ident(name) = &tok.kind {
            let out = (name.clone(), tok.span.clone());
            let _ = self.bump();
            Ok(out)
        } else {
            let span = tok.span.clone();
            Err(parse_error(
                "E0151",
                "syntax_error",
                span,
                format!("expected {label}"),
                format!("คาดว่าจะพบ {label}"),
            ))
        }
    }

    /// อ่านโครงสร้างทั้งไฟล์: `package <IDENT>` ตามด้วย `TopDecl*` จนถึง `EOF`
    fn parse_file(&mut self, file_span: Span) -> Result<Ast<Unchecked>, Box<Diagnostic>> {
        self.skip_semis();

        if !self.check(&TokenKind::KwPackage) {
            let span = self.current().span.clone();
            return Err(parse_error(
                "E0151",
                "missing_package_decl",
                span,
                "source file must start with `package <name>`",
                "ไฟล์ซอร์สโค้ดต้องเริ่มต้นด้วย `package <ชื่อ>`",
            ));
        }
        let _ = self.bump(); // 'package'
        let (package, package_span) = self.expect_ident("package name")?;
        self.expect_term()?;

        let mut imports = Vec::new();
        loop {
            if self.check(&TokenKind::KwImport) {
                return Err(self.legacy_import_error());
            }
            if !self.check(&TokenKind::KwUse) {
                break;
            }
            imports.push(self.parse_use()?);
        }

        let mut decls = Vec::new();
        while !self.check(&TokenKind::Eof) {
            self.skip_semis();
            if self.check(&TokenKind::Eof) {
                break;
            }
            decls.push(self.parse_top_decl()?);
        }

        let _ = self.file;
        Ok(Ast {
            package,
            package_span,
            imports,
            decls,
            span: file_span,
            _state: PhantomData,
        })
    }

    /// อ่าน `use IDENT ('/' IDENT)*` (`D-027`) · ทุกส่วนต้องติดกัน จึงแยกจากการหารได้ชัดเจน
    fn parse_use(&mut self) -> Result<ImportDecl, Box<Diagnostic>> {
        let kw = self.bump();
        let (mut path, mut end) = self.expect_ident("module name after `use`")?;
        while self.check(&TokenKind::Slash) {
            let slash = self.bump();
            let (name, span) = self.expect_ident("module name after `/`")?;
            if end.byte_end != slash.span.byte_start || slash.span.byte_end != span.byte_start {
                return Err(parse_error(
                    "E0151",
                    "syntax_error",
                    slash.span.clone(),
                    "module path must not contain spaces",
                    "ห้ามเว้นวรรคใน path ของโมดูล",
                ));
            }
            path.push('/');
            path.push_str(&name);
            end = span;
        }
        self.expect_term()?;
        Ok(ImportDecl {
            path,
            span: merge_span(&kw.span, &end),
        })
    }

    /// `import "path"` ถูกแทนด้วย `use path` (`D-027`) · เสนอการแก้เมื่อ path เขียนแบบใหม่ได้จริง
    fn legacy_import_error(&mut self) -> Box<Diagnostic> {
        let kw = self.bump();
        let tok = self.current();
        let mut diag = parse_error(
            "E0151",
            "legacy_import",
            kw.span.clone(),
            "`import \"path\"` was replaced by `use path` (without quotes)",
            "`import \"path\"` เปลี่ยนเป็น `use path` แล้ว (ไม่มีเครื่องหมายคำพูด)",
        );
        if let TokenKind::StrLit(raw) = &tok.kind {
            let path = raw.strip_suffix(".vex").unwrap_or(raw);
            let span = merge_span(&kw.span, &tok.span);
            if is_use_path(path) {
                diag.suggested_edits.push(SuggestedEdit {
                    span: span.clone(),
                    replacement: format!("use {path}"),
                    description: "replace `import` with `use`".to_string(),
                });
            }
            diag.span = Some(span);
        }
        diag
    }

    /// อ่านประกาศระดับบนสุด: `pub? func`, `pub? type ... struct`, หรือ `extern "..." { ... }`
    fn parse_top_decl(&mut self) -> Result<TopDecl, Box<Diagnostic>> {
        let pub_span = if self.check(&TokenKind::KwPub) {
            Some(self.bump().span.clone())
        } else {
            None
        };

        match &self.current().kind {
            TokenKind::KwFunc => Ok(TopDecl::Func(self.parse_func_decl(pub_span)?)),
            TokenKind::KwType => self.parse_type_decl(pub_span),
            TokenKind::KwExtern => {
                if let Some(span) = pub_span {
                    return Err(parse_error(
                        "E0151",
                        "syntax_error",
                        span,
                        "`pub` is not allowed before `extern` block",
                        "ไม่อนุญาตให้ใส่ `pub` หน้าบล็อก `extern`",
                    ));
                }
                Ok(TopDecl::Extern(self.parse_extern_block()?))
            }
            _ => {
                let span = self.current().span.clone();
                Err(parse_error(
                    "E0151",
                    "syntax_error",
                    span,
                    "expected `func`, `type`, or `extern` declaration",
                    "คาดว่าจะพบการประกาศ `func`, `type` หรือ `extern`",
                ))
            }
        }
    }

    /// อ่าน generic parameter list `[T, U]` หลังชื่อ declaration (Phase 3)
    fn parse_generic_params(&mut self) -> Result<Vec<GenericParam>, Box<Diagnostic>> {
        if !self.check(&TokenKind::LBracket) {
            return Ok(Vec::new());
        }
        let _ = self.bump();
        let mut params = Vec::new();
        while !self.check(&TokenKind::RBracket) {
            let (name, span) = self.expect_ident("generic type parameter")?;
            params.push(GenericParam { name, span });
            if self.check(&TokenKind::Comma) {
                let _ = self.bump();
            } else {
                break;
            }
        }
        let _ = self.expect(&TokenKind::RBracket, "`]` in generic parameter list")?;
        Ok(params)
    }

    /// ตรวจล่วงหน้าว่าประกาศ `type ...` เป็น `enum` หรือไม่
    fn enum_decl_ahead(&self) -> bool {
        let mut i = self.pos + 1;
        if !matches!(
            self.tokens.get(i).map(|t| &t.kind),
            Some(TokenKind::Ident(_))
        ) {
            return false;
        }
        i += 1;
        if matches!(
            self.tokens.get(i).map(|t| &t.kind),
            Some(TokenKind::LBracket)
        ) {
            let mut depth = 1i32;
            i += 1;
            while i < self.tokens.len() && depth > 0 {
                match self.tokens[i].kind {
                    TokenKind::LBracket => depth += 1,
                    TokenKind::RBracket => depth -= 1,
                    TokenKind::Eof => return false,
                    _ => {}
                }
                i += 1;
            }
        }
        matches!(self.tokens.get(i).map(|t| &t.kind), Some(TokenKind::KwEnum))
    }

    /// อ่าน variety หลัง `type Name[...]`: `struct` หรือ `enum`
    fn parse_type_decl(&mut self, pub_span: Option<Span>) -> Result<TopDecl, Box<Diagnostic>> {
        if self.enum_decl_ahead() {
            return Ok(TopDecl::Enum(self.parse_enum_decl(pub_span)?));
        }
        Ok(TopDecl::Struct(self.parse_struct_decl(pub_span)?))
    }

    /// อ่าน `type Name[T] enum { Variant(T1, T2) ... }`
    fn parse_enum_decl(&mut self, pub_span: Option<Span>) -> Result<EnumDecl, Box<Diagnostic>> {
        let kw_tok = self.expect(&TokenKind::KwType, "`type`")?;
        let start_span = pub_span.as_ref().unwrap_or(&kw_tok.span).clone();
        let (name, name_span) = self.expect_ident("enum name")?;
        let generics = self.parse_generic_params()?;
        let _ = self.expect(&TokenKind::KwEnum, "`enum`")?;
        let _ = self.expect(&TokenKind::LBrace, "`{`")?;
        let mut variants = Vec::new();
        while !self.check(&TokenKind::RBrace) {
            self.skip_semis();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            let (vname, vspan) = self.expect_ident("enum variant name")?;
            let mut fields = Vec::new();
            let mut end_span = vspan.clone();
            if self.check(&TokenKind::LParen) {
                let _ = self.bump();
                while !self.check(&TokenKind::RParen) {
                    let ty = self.parse_type_expr()?;
                    fields.push(ty);
                    if self.check(&TokenKind::Comma) {
                        let _ = self.bump();
                    } else {
                        break;
                    }
                }
                let close = self.expect(&TokenKind::RParen, "`)` after enum variant fields")?;
                end_span = close.span.clone();
            }
            if end_span == vspan {
                end_span = vspan.clone();
            }
            self.expect_term()?;
            variants.push(EnumVariantDecl {
                name: vname,
                name_span: vspan.clone(),
                fields,
                span: merge_span(&vspan, &end_span),
            });
        }
        let end_tok = self.expect(&TokenKind::RBrace, "`}`")?;
        self.expect_term()?;
        Ok(EnumDecl {
            is_pub: pub_span.is_some(),
            name,
            name_span,
            generics,
            variants,
            span: merge_span(&start_span, &end_tok.span),
        })
    }

    /// อ่านการประกาศฟังก์ชัน: `func name[T](params) [RetType] [contracts] { ... }`
    fn parse_func_decl(&mut self, pub_span: Option<Span>) -> Result<FuncDecl, Box<Diagnostic>> {
        let kw_tok = self.expect(&TokenKind::KwFunc, "`func`")?;
        let start_span = pub_span.as_ref().unwrap_or(&kw_tok.span).clone();
        let (name, name_span) = self.expect_ident("function name")?;
        let generics = self.parse_generic_params()?;
        let (params, _) = self.parse_param_list(false)?;
        let return_type = if self.check(&TokenKind::LBrace)
            || matches!(&self.current().kind, TokenKind::Ident(s) if s == "requires" || s == "ensures")
        {
            None
        } else {
            Some(self.parse_type_expr()?)
        };
        // ASI อาจใส่ `;` ปิดบรรทัดหัวฟังก์ชันก่อน `requires`/`ensures`/`{`
        self.skip_semis();
        let mut contracts = Vec::new();
        while let TokenKind::Ident(kw) = &self.current().kind {
            let kind = match kw.as_str() {
                "requires" => ContractKind::Requires,
                "ensures" => ContractKind::Ensures,
                _ => break,
            };
            let kw_tok = self.bump();
            let expr = self.parse_expr(false)?;
            let span = merge_span(&kw_tok.span, &expr.span);
            contracts.push(ContractClause { kind, expr, span });
            if self.check(&TokenKind::Semi) {
                self.skip_semis();
            } else if !self.check(&TokenKind::LBrace)
                && !matches!(&self.current().kind, TokenKind::Ident(s) if s == "requires" || s == "ensures")
            {
                self.expect_term()?;
            }
            self.skip_semis();
        }
        let body = self.parse_block()?;
        self.expect_term()?;
        let span = merge_span(&start_span, &body.span);
        Ok(FuncDecl {
            is_pub: pub_span.is_some(),
            name,
            name_span,
            generics,
            params,
            return_type,
            contracts,
            body,
            span,
        })
    }

    /// อ่านรายการพารามิเตอร์ `([inout|move] p1 T1, ...)` (เปิด `allow_variadic` เฉพาะใน `extern`)
    fn parse_param_list(
        &mut self,
        allow_variadic: bool,
    ) -> Result<(Vec<Param>, bool), Box<Diagnostic>> {
        let _ = self.expect(&TokenKind::LParen, "`(`")?;
        let mut params = Vec::new();
        let mut is_variadic = false;

        while !self.check(&TokenKind::RParen) {
            if allow_variadic && self.check(&TokenKind::Ellipsis) {
                let _ = self.bump();
                is_variadic = true;
                // ยอมรับ comma ท้ายสุดได้ แต่ไม่อนุญาตพารามิเตอร์เพิ่มหลัง `...`
                if self.check(&TokenKind::Comma) {
                    let _ = self.bump();
                }
                break;
            }
            let (mode, mode_span) = if self.check(&TokenKind::KwInout) {
                let tok = self.bump();
                (ParamMode::Inout, Some(tok.span.clone()))
            } else if self.check(&TokenKind::KwMove) {
                let tok = self.bump();
                (ParamMode::Move, Some(tok.span.clone()))
            } else {
                (ParamMode::Let, None)
            };
            if allow_variadic && mode != ParamMode::Let {
                let span = mode_span.unwrap_or_else(|| self.current().span.clone());
                return Err(parse_error(
                    "E0151",
                    "invalid_extern_param_mode",
                    span,
                    "`extern` function parameters cannot use `inout` or `move`",
                    "พารามิเตอร์ของฟังก์ชัน `extern` ห้ามระบุ `inout` หรือ `move`",
                ));
            }
            let (name, name_span) = self.expect_ident("parameter name")?;
            let ty = self.parse_type_expr()?;
            let start_span = mode_span.as_ref().unwrap_or(&name_span);
            let span = merge_span(start_span, &ty.span);
            params.push(Param {
                mode,
                name,
                ty,
                span,
            });

            if self.check(&TokenKind::Comma) {
                let _ = self.bump();
            } else {
                break;
            }
        }

        let _ = self.expect(&TokenKind::RParen, "`)`")?;
        Ok((params, is_variadic))
    }

    /// อ่านการประกาศ `type Name struct { ... }`
    fn parse_struct_decl(&mut self, pub_span: Option<Span>) -> Result<StructDecl, Box<Diagnostic>> {
        let kw_tok = self.expect(&TokenKind::KwType, "`type`")?;
        let start_span = pub_span.as_ref().unwrap_or(&kw_tok.span).clone();
        let (name, name_span) = self.expect_ident("struct name")?;
        let generics = self.parse_generic_params()?;
        let _ = self.expect(&TokenKind::KwStruct, "`struct`")?;
        let _ = self.expect(&TokenKind::LBrace, "`{`")?;

        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) {
            self.skip_semis();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            let field_pub = if self.check(&TokenKind::KwPub) {
                Some(self.bump().span.clone())
            } else {
                None
            };
            let (fname, fspan) = self.expect_ident("struct field name")?;
            let fty = self.parse_type_expr()?;
            self.expect_term()?;
            let f_start = field_pub.as_ref().unwrap_or(&fspan);
            let span = merge_span(f_start, &fty.span);
            fields.push(FieldDecl {
                is_pub: field_pub.is_some(),
                name: fname,
                ty: fty,
                span,
            });
        }

        let end_tok = self.expect(&TokenKind::RBrace, "`}`")?;
        self.expect_term()?;
        let span = merge_span(&start_span, &end_tok.span);
        Ok(StructDecl {
            is_pub: pub_span.is_some(),
            name,
            name_span,
            generics,
            fields,
            span,
        })
    }

    /// อ่านบล็อก `extern "C" { func ... }`
    fn parse_extern_block(&mut self) -> Result<ExternBlock, Box<Diagnostic>> {
        let start_tok = self.expect(&TokenKind::KwExtern, "`extern`")?;
        let abi_tok = self.current();
        let (abi, abi_span) = if let TokenKind::StrLit(s) = &abi_tok.kind {
            let out = (s.clone(), abi_tok.span.clone());
            let _ = self.bump();
            out
        } else {
            return Err(parse_error(
                "E0151",
                "syntax_error",
                abi_tok.span.clone(),
                "expected ABI string literal after `extern` (e.g. `\"C\"`)",
                "คาดว่าจะพบสตริงระบุ ABI หลัง `extern` (เช่น `\"C\"`)",
            ));
        };

        let _ = self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fns = Vec::new();
        while !self.check(&TokenKind::RBrace) {
            self.skip_semis();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            let fn_start = self.expect(&TokenKind::KwFunc, "`func`")?;
            let (name, name_span) = self.expect_ident("extern function name")?;
            let (params, is_variadic) = self.parse_param_list(true)?;
            let return_type = if self.check(&TokenKind::Semi)
                || self.check(&TokenKind::RBrace)
                || self.check(&TokenKind::Eof)
            {
                None
            } else {
                Some(self.parse_type_expr()?)
            };
            let end_span = return_type
                .as_ref()
                .map(|t| t.span.clone())
                .unwrap_or_else(|| name_span.clone());
            self.expect_term()?;
            fns.push(ExternFn {
                name,
                name_span,
                params,
                is_variadic,
                return_type,
                span: merge_span(&fn_start.span, &end_span),
            });
        }

        let end_tok = self.expect(&TokenKind::RBrace, "`}`")?;
        self.expect_term()?;
        Ok(ExternBlock {
            abi,
            abi_span,
            fns,
            span: merge_span(&start_tok.span, &end_tok.span),
        })
    }

    fn parse_type_expr(&mut self) -> Result<TypeExpr, Box<Diagnostic>> {
        self.nested(Self::parse_type_expr_level)
    }

    /// อ่านชนิดข้อมูล: `*const T`, `*mut T`, `[]T`, `Result[T, E]`, `SlotMap[T]`, `Handle[T]`, หรือชื่อชนิด
    fn parse_type_expr_level(&mut self) -> Result<TypeExpr, Box<Diagnostic>> {
        if self.check(&TokenKind::Star) {
            let star_tok = self.bump();
            let qual_tok = self.current();
            let is_const = match &qual_tok.kind {
                TokenKind::Ident(s) if s == "const" => true,
                TokenKind::Ident(s) if s == "mut" => false,
                _ => {
                    return Err(parse_error(
                        "E0151",
                        "syntax_error",
                        qual_tok.span.clone(),
                        "expected `const` or `mut` after `*` in pointer type",
                        "คาดว่าจะพบ `const` หรือ `mut` หลัง `*` ในชนิดตัวชี้",
                    ));
                }
            };
            let _ = self.bump();
            let inner = self.parse_type_expr()?;
            let span = merge_span(&star_tok.span, &inner.span);
            let kind = if is_const {
                TypeKind::ConstPtr(Box::new(inner))
            } else {
                TypeKind::MutPtr(Box::new(inner))
            };
            return Ok(TypeExpr { kind, span });
        }

        if self.check(&TokenKind::LBracket) {
            let open = self.bump();
            let _ = self.expect(&TokenKind::RBracket, "`]` in slice type `[]T`")?;
            let elem = self.parse_type_expr()?;
            let span = merge_span(&open.span, &elem.span);
            return Ok(TypeExpr {
                kind: TypeKind::Slice(Box::new(elem)),
                span,
            });
        }

        let (mut name, mut name_span) = self.expect_ident("type name")?;
        if self.check(&TokenKind::Dot) {
            let _ = self.bump();
            let (member, member_span) = self.expect_ident("qualified type name")?;
            if name == "testing" && member != "T" {
                return Err(parse_error(
                    "E0151",
                    "unknown_type",
                    member_span,
                    format!("unknown type `testing.{member}` (expected `testing.T`)"),
                    format!("ไม่รู้จักชนิด `testing.{member}` (คาดว่า `testing.T`)"),
                ));
            }
            name = format!("{name}.{member}");
            name_span = merge_span(&name_span, &member_span);
        }
        if self.check(&TokenKind::LBracket) {
            match name.as_str() {
                "Result" => {
                    let _ = self.bump();
                    let ok = self.parse_type_expr()?;
                    let _ = self.expect(&TokenKind::Comma, "`,` in `Result[T, E]`")?;
                    let err = self.parse_type_expr()?;
                    let close = self.expect(&TokenKind::RBracket, "`]` in `Result[T, E]`")?;
                    return Ok(TypeExpr {
                        kind: TypeKind::Result {
                            ok: Box::new(ok),
                            err: Box::new(err),
                        },
                        span: merge_span(&name_span, &close.span),
                    });
                }
                "SlotMap" => {
                    let _ = self.bump();
                    let elem = self.parse_type_expr()?;
                    let close = self.expect(&TokenKind::RBracket, "`]` in `SlotMap[T]`")?;
                    return Ok(TypeExpr {
                        kind: TypeKind::SlotMap(Box::new(elem)),
                        span: merge_span(&name_span, &close.span),
                    });
                }
                "Handle" => {
                    let _ = self.bump();
                    let elem = self.parse_type_expr()?;
                    let close = self.expect(&TokenKind::RBracket, "`]` in `Handle[T]`")?;
                    return Ok(TypeExpr {
                        kind: TypeKind::Handle(Box::new(elem)),
                        span: merge_span(&name_span, &close.span),
                    });
                }
                "Task" => {
                    let _ = self.bump();
                    let elem = self.parse_type_expr()?;
                    let close = self.expect(&TokenKind::RBracket, "`]` in `Task[T]`")?;
                    return Ok(TypeExpr {
                        kind: TypeKind::Task(Box::new(elem)),
                        span: merge_span(&name_span, &close.span),
                    });
                }
                "Channel" => {
                    let _ = self.bump();
                    let elem = self.parse_type_expr()?;
                    let close = self.expect(&TokenKind::RBracket, "`]` in `Channel[T]`")?;
                    return Ok(TypeExpr {
                        kind: TypeKind::Channel(Box::new(elem)),
                        span: merge_span(&name_span, &close.span),
                    });
                }
                _ => {
                    let _ = self.bump();
                    let mut args = Vec::new();
                    while !self.check(&TokenKind::RBracket) {
                        args.push(self.parse_type_expr()?);
                        if self.check(&TokenKind::Comma) {
                            let _ = self.bump();
                        } else {
                            break;
                        }
                    }
                    let close = self.expect(&TokenKind::RBracket, "`]` in generic type")?;
                    if args.is_empty() {
                        return Err(parse_error(
                            "E0212",
                            "empty_generic_type",
                            merge_span(&name_span, &close.span),
                            format!("generic type `{name}[]` requires at least one type argument"),
                            format!("ชนิด generic `{name}[]` ต้องมี type argument อย่างน้อยหนึ่งตัว"),
                        ));
                    }
                    return Ok(TypeExpr {
                        kind: TypeKind::UserGeneric { name, args },
                        span: merge_span(&name_span, &close.span),
                    });
                }
            }
        }
        if name == "CancelToken" {
            return Ok(TypeExpr {
                kind: TypeKind::CancelToken,
                span: name_span,
            });
        }
        Ok(TypeExpr {
            kind: TypeKind::Named(name),
            span: name_span,
        })
    }

    fn parse_block(&mut self) -> Result<Block, Box<Diagnostic>> {
        self.nested(Self::parse_block_level)
    }

    /// อ่านบล็อกคำสั่ง `{ stmt* }`
    fn parse_block_level(&mut self) -> Result<Block, Box<Diagnostic>> {
        let open = self.expect(&TokenKind::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            self.skip_semis();
            if self.check(&TokenKind::RBrace) || self.check(&TokenKind::Eof) {
                break;
            }
            stmts.push(self.parse_stmt()?);
        }
        let close = self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Block {
            stmts,
            span: merge_span(&open.span, &close.span),
        })
    }

    /// อ่านคำสั่งหนึ่งคำสั่งโดยใช้ `LL(1)`/`LL(2)` แยก `:=` / `=` / `ExprStmt`
    fn parse_stmt(&mut self) -> Result<Stmt, Box<Diagnostic>> {
        match &self.current().kind {
            TokenKind::KwVar => {
                let stmt = self.parse_var_decl(true)?;
                self.expect_term()?;
                Ok(stmt)
            }
            TokenKind::KwIf => self.parse_if_stmt(true),
            TokenKind::KwMatch => self.parse_match_stmt(),
            TokenKind::KwFor => self.parse_for_stmt(),
            TokenKind::KwReturn => {
                let kw = self.bump();
                let value = if self.check(&TokenKind::Semi)
                    || self.check(&TokenKind::RBrace)
                    || self.check(&TokenKind::Eof)
                {
                    None
                } else {
                    Some(self.parse_expr(true)?)
                };
                let span = value
                    .as_ref()
                    .map(|v| merge_span(&kw.span, &v.span))
                    .unwrap_or_else(|| kw.span.clone());
                self.expect_term()?;
                Ok(Stmt::Return { value, span })
            }
            TokenKind::KwBreak => {
                let kw = self.bump();
                self.expect_term()?;
                Ok(Stmt::Break {
                    span: kw.span.clone(),
                })
            }
            TokenKind::KwContinue => {
                let kw = self.bump();
                self.expect_term()?;
                Ok(Stmt::Continue {
                    span: kw.span.clone(),
                })
            }
            TokenKind::KwUnsafe => {
                let kw = self.bump();
                let body = self.parse_block()?;
                self.expect_term()?;
                let span = merge_span(&kw.span, &body.span);
                Ok(Stmt::Unsafe { body, span })
            }
            TokenKind::At => self.parse_arena_stmt(),
            TokenKind::KwDefer => {
                let kw = self.bump();
                let (body, end_span) = if self.check(&TokenKind::LBrace) {
                    let block = self.parse_block()?;
                    let end = block.span.clone();
                    (DeferBody::Block(block), end)
                } else {
                    let expr = self.parse_expr(true)?;
                    let end = expr.span.clone();
                    (DeferBody::Expr(expr), end)
                };
                self.expect_term()?;
                Ok(Stmt::Defer {
                    body,
                    span: merge_span(&kw.span, &end_span),
                })
            }
            TokenKind::Ident(_)
                if self
                    .peek_second()
                    .is_some_and(|t| t.kind == TokenKind::ColonEq) =>
            {
                let stmt = self.parse_short_var_decl(true)?;
                self.expect_term()?;
                Ok(stmt)
            }
            _ => {
                let expr = self.parse_expr(true)?;
                let stmt = self.parse_assign_tail(expr, true)?;
                self.expect_term()?;
                Ok(stmt)
            }
        }
    }

    /// อ่าน `x := expr` (`allow_struct_lit` เป็น `false` เมื่ออยู่ใน header ของ `for`)
    fn parse_short_var_decl(&mut self, allow_struct_lit: bool) -> Result<Stmt, Box<Diagnostic>> {
        let (name, name_span) = self.expect_ident("variable name")?;
        let _ = self.expect(&TokenKind::ColonEq, "`:=`")?;
        let value = self.parse_expr(allow_struct_lit)?;
        let span = merge_span(&name_span, &value.span);
        Ok(Stmt::ShortVarDecl { name, value, span })
    }

    /// อ่าน `var x [Type] [= expr]`
    fn parse_var_decl(&mut self, allow_struct_lit: bool) -> Result<Stmt, Box<Diagnostic>> {
        let kw = self.expect(&TokenKind::KwVar, "`var`")?;
        let (name, name_span) = self.expect_ident("variable name")?;

        let (ty, value) = if self.check(&TokenKind::Eq) {
            let _ = self.bump();
            (None, Some(self.parse_expr(allow_struct_lit)?))
        } else if matches!(
            self.current().kind,
            TokenKind::Star | TokenKind::LBracket | TokenKind::Ident(_)
        ) {
            let ty = self.parse_type_expr()?;
            let value = if self.check(&TokenKind::Eq) {
                let _ = self.bump();
                Some(self.parse_expr(allow_struct_lit)?)
            } else {
                None
            };
            (Some(ty), value)
        } else {
            return Err(parse_error(
                "E0151",
                "syntax_error",
                self.current().span.clone(),
                "expected type or `=` in `var` declaration",
                "คาดว่าจะพบชนิดข้อมูลหรือ `=` ในการประกาศ `var`",
            ));
        };

        let end_span = value
            .as_ref()
            .map(|v| &v.span)
            .or_else(|| ty.as_ref().map(|t| &t.span))
            .unwrap_or(&name_span);
        let span = merge_span(&kw.span, end_span);
        Ok(Stmt::VarDecl {
            name,
            ty,
            value,
            span,
        })
    }

    /// อ่านบล็อก `@arena(size[, zero_on_free]) { ... }` หรือ `@scope[(tok)] { ... }`
    fn parse_arena_stmt(&mut self) -> Result<Stmt, Box<Diagnostic>> {
        let at_tok = self.expect(&TokenKind::At, "`@`")?;
        let (attr, attr_span) = self.expect_ident("attribute name after `@`")?;
        if attr == "scope" {
            let token = if self.check(&TokenKind::LParen) {
                let _ = self.bump();
                let (tok_name, _) = self.expect_ident("cancel token name inside `@scope(...)`")?;
                let _ = self.expect(&TokenKind::RParen, "`)` after `@scope(token)`")?;
                Some(tok_name)
            } else {
                None
            };
            let body = self.parse_block()?;
            self.expect_term()?;
            let span = merge_span(&at_tok.span, &body.span);
            return Ok(Stmt::Scope { token, body, span });
        }
        if attr != "arena" {
            return Err(parse_error(
                "E0151",
                "unknown_attribute",
                attr_span,
                format!("unknown attribute `@{attr}` (expected `@arena` or `@scope`)"),
                format!("ไม่รู้จัก attribute `@{attr}` (รองรับเฉพาะ `@arena` หรือ `@scope`)"),
            ));
        }
        let _ = self.expect(&TokenKind::LParen, "`(` after `@arena`")?;
        let size = self.parse_expr(true)?;
        let zero_on_free = if self.check(&TokenKind::Comma) {
            let _ = self.bump();
            let (flag, flag_span) = self.expect_ident("arena option after `,`")?;
            if flag != "zero_on_free" {
                return Err(parse_error(
                    "E0151",
                    "invalid_arena_option",
                    flag_span,
                    format!("unknown `@arena` option `{flag}` (expected `zero_on_free`)"),
                    format!("ไม่รู้จักตัวเลือก `{flag}` ของ `@arena` (รองรับเฉพาะ `zero_on_free`)"),
                ));
            }
            true
        } else {
            false
        };
        let _ = self.expect(&TokenKind::RParen, "`)` after `@arena(...)`")?;
        let body = self.parse_block()?;
        self.expect_term()?;
        let span = merge_span(&at_tok.span, &body.span);
        Ok(Stmt::Arena {
            size,
            zero_on_free,
            body,
            span,
        })
    }

    /// อ่าน `= y` หรือ `op= y` ต่อจาก `expr`; ถ้าไม่มีทั้งคู่คือคำสั่งที่เป็นนิพจน์
    fn parse_assign_tail(
        &mut self,
        expr: Expr,
        allow_struct_lit: bool,
    ) -> Result<Stmt, Box<Diagnostic>> {
        let op = match &self.current().kind {
            TokenKind::Eq => None,
            TokenKind::OpEq(op) => Self::infix_op(op).map(|(op, _, _)| op),
            _ => {
                let span = expr.span.clone();
                return Ok(Stmt::Expr { expr, span });
            }
        };
        let _ = self.bump();
        let rhs = self.parse_expr(allow_struct_lit)?;
        let Some(op) = op else {
            return Self::build_assign(expr, rhs, false);
        };
        if matches!(&expr.kind, ExprKind::Ident(n) if n == "_") {
            return Err(parse_error(
                "E0151",
                "invalid_assign_target",
                expr.span.clone(),
                "`_` has no value to update; use `_ = expr` to discard a value",
                "`_` ไม่มีค่าเดิมให้คำนวณต่อ ถ้าต้องการทิ้งค่าให้ใช้ `_ = expr`",
            ));
        }
        let value = Expr {
            span: merge_span(&expr.span, &rhs.span),
            kind: ExprKind::Binary {
                op,
                lhs: Box::new(expr.clone()),
                rhs: Box::new(rhs),
            },
        };
        Self::build_assign(expr, value, true)
    }

    /// ตรวจว่าฝั่งซ้ายของ `=` เป็น `PlaceExpr` ที่แก้ไขได้จริง (`x`, `a.b`, `*p`, `s[i]`)
    fn build_assign(target: Expr, value: Expr, compound: bool) -> Result<Stmt, Box<Diagnostic>> {
        let is_place = matches!(
            target.kind,
            ExprKind::Ident(_)
                | ExprKind::Field { .. }
                | ExprKind::Index { .. }
                | ExprKind::Unary {
                    op: UnaryOp::Deref,
                    ..
                }
        );
        if !is_place {
            return Err(parse_error(
                "E0151",
                "invalid_assign_target",
                target.span.clone(),
                "invalid assignment target on left side of `=`",
                "เป้าหมายทางซ้ายของเครื่องหมาย `=` ไม่สามารถกำหนดค่าได้",
            ));
        }
        let span = merge_span(&target.span, &value.span);
        Ok(Stmt::Assign {
            target,
            value,
            compound,
            span,
        })
    }

    /// อ่านคำสั่ง `if cond { ... } [else if ... | else { ... }]` (ปิด `StructLit` เปลือยในเงื่อนไข)
    fn parse_if_stmt(&mut self, require_term: bool) -> Result<Stmt, Box<Diagnostic>> {
        let if_node = self.parse_if_node()?;
        if require_term {
            self.expect_term()?;
        }
        Ok(Stmt::If(if_node))
    }

    /// อ่าน `if ... { ... } [else if ... | else { ... }]` โดยเก็บทุกแขนก่อนแล้วประกอบจากท้ายมาต้น
    fn parse_if_node(&mut self) -> Result<IfStmt, Box<Diagnostic>> {
        let mut arms = Vec::new();
        let mut last = self.parse_if_arm()?;
        let mut else_branch = None;
        while self.check(&TokenKind::KwElse) {
            let _ = self.bump();
            if !self.check(&TokenKind::KwIf) {
                else_branch = Some(ElseBranch::Block(self.parse_block()?));
                break;
            }
            arms.push(std::mem::replace(&mut last, self.parse_if_arm()?));
        }
        let mut node = Self::if_node(last, else_branch);
        while let Some(arm) = arms.pop() {
            self.grow()?;
            node = Self::if_node(arm, Some(ElseBranch::If(Box::new(node))));
        }
        Ok(node)
    }

    /// อ่าน `if cond { ... }` หนึ่งแขน
    fn parse_if_arm(&mut self) -> Result<(Span, Expr, Block), Box<Diagnostic>> {
        let kw = self.expect(&TokenKind::KwIf, "`if`")?.span.clone();
        Ok((kw, self.parse_expr(false)?, self.parse_block()?))
    }

    fn if_node(arm: (Span, Expr, Block), else_branch: Option<ElseBranch>) -> IfStmt {
        let (kw, cond, then_block) = arm;
        let end = match &else_branch {
            Some(ElseBranch::If(nested)) => &nested.span,
            Some(ElseBranch::Block(block)) => &block.span,
            None => &then_block.span,
        };
        IfStmt {
            span: merge_span(&kw, end),
            cond,
            then_block,
            else_branch,
        }
    }

    /// อ่าน `match value { Variant(a, _) { ... } ... [else { ... }] }` (`D-028`)
    fn parse_match_stmt(&mut self) -> Result<Stmt, Box<Diagnostic>> {
        let kw = self.expect(&TokenKind::KwMatch, "`match`")?;
        let scrutinee = self.parse_expr(false)?;
        let _ = self.expect(&TokenKind::LBrace, "`{` after `match` value")?;
        let mut arms = Vec::new();
        let mut else_block = None;
        self.skip_semis();
        while !self.check(&TokenKind::RBrace) && !self.check(&TokenKind::Eof) {
            if else_block.is_some() {
                return Err(parse_error(
                    "E0151",
                    "match_else_not_last",
                    self.current().span.clone(),
                    "`else` must be the last arm of `match`",
                    "`else` ต้องเป็นแขนสุดท้ายของ `match`",
                ));
            }
            if self.check(&TokenKind::KwElse) {
                let _ = self.bump();
                else_block = Some(self.parse_block()?);
            } else {
                arms.push(self.parse_match_arm()?);
            }
            self.skip_semis();
        }
        let close = self.expect(&TokenKind::RBrace, "`}`")?;
        self.expect_term()?;
        Ok(Stmt::Match(MatchStmt {
            scrutinee,
            arms,
            else_block,
            span: merge_span(&kw.span, &close.span),
        }))
    }

    /// อ่านแขนของ `match` หนึ่งแขนในรูป `Variant[(a, b)] { ... }`
    fn parse_match_arm(&mut self) -> Result<MatchArm, Box<Diagnostic>> {
        let (variant, variant_span) = self.expect_ident("variant name or `else` in `match`")?;
        if self.check(&TokenKind::Dot) {
            return Err(parse_error(
                "E0151",
                "qualified_match_variant",
                variant_span,
                "write only the variant name in a `match` arm, without the type name",
                "แขนของ `match` เขียนเฉพาะชื่อ variant ไม่ต้องมีชื่อชนิดนำหน้า",
            ));
        }
        let mut bindings = Vec::new();
        if self.check(&TokenKind::LParen) {
            let _ = self.bump();
            loop {
                bindings.push(self.expect_ident("name or `_` for each variant field")?);
                if !self.check(&TokenKind::Comma) {
                    break;
                }
                let _ = self.bump();
            }
            let _ = self.expect(&TokenKind::RParen, "`)` after variant fields")?;
        }
        let body = self.parse_block()?;
        Ok(MatchArm {
            variant,
            variant_span,
            bindings,
            body,
        })
    }

    /// อ่าน `for` ทั้ง 3 รูปแบบแบบผ่านครั้งเดียว (`for {}`, `for cond {}`, `for init; cond; post {}`)
    fn parse_for_stmt(&mut self) -> Result<Stmt, Box<Diagnostic>> {
        let kw = self.expect(&TokenKind::KwFor, "`for`")?;

        // รูปแบบที่ 1: `for { ... }`
        if self.check(&TokenKind::LBrace) {
            let body = self.parse_block()?;
            self.expect_term()?;
            let span = merge_span(&kw.span, &body.span);
            return Ok(Stmt::For(ForStmt::Infinite { body, span }));
        }

        // รูปแบบที่ 3a: `for ; cond; post { ... }`
        let init = if self.check(&TokenKind::Semi) {
            None
        } else if self.check(&TokenKind::KwVar) {
            Some(self.parse_var_decl(false)?)
        } else if matches!(self.current().kind, TokenKind::Ident(_))
            && self
                .peek_second()
                .is_some_and(|t| t.kind == TokenKind::ColonEq)
        {
            Some(self.parse_short_var_decl(false)?)
        } else {
            let expr = self.parse_expr(false)?;
            match self.parse_assign_tail(expr, false)? {
                // รูปแบบที่ 2: `for cond { ... }`
                Stmt::Expr { expr: cond, .. } if !self.check(&TokenKind::Semi) => {
                    let body = self.parse_block()?;
                    self.expect_term()?;
                    let span = merge_span(&kw.span, &body.span);
                    return Ok(Stmt::For(ForStmt::While { cond, body, span }));
                }
                stmt => Some(stmt),
            }
        };

        // รูปแบบที่ 3b: `for init; cond?; post? { ... }`
        let _ = self.expect(&TokenKind::Semi, "`;` in `for` header")?;
        let cond = if self.check(&TokenKind::Semi) {
            None
        } else {
            Some(self.parse_expr(false)?)
        };
        let _ = self.expect(&TokenKind::Semi, "`;` in `for` header")?;
        let post = if self.check(&TokenKind::LBrace) {
            None
        } else {
            let expr = self.parse_expr(false)?;
            Some(Box::new(self.parse_assign_tail(expr, false)?))
        };
        let body = self.parse_block()?;
        self.expect_term()?;
        let span = merge_span(&kw.span, &body.span);
        Ok(Stmt::For(ForStmt::Classic {
            init: init.map(Box::new),
            cond,
            post,
            body,
            span,
        }))
    }

    /// จุดเข้าหลักของ Pratt Expression Parser
    fn parse_expr(&mut self, allow_struct_lit: bool) -> Result<Expr, Box<Diagnostic>> {
        self.parse_expr_bp(0, allow_struct_lit)
    }

    /// คำนวณ binding power `(l_bp, r_bp)` ของ binary operator ตามตาราง §3.3
    fn infix_op(kind: &TokenKind) -> Option<(BinaryOp, u8, u8)> {
        match kind {
            TokenKind::PipePipe => Some((BinaryOp::Or, 1, 2)),
            TokenKind::AmpAmp => Some((BinaryOp::And, 3, 4)),
            TokenKind::EqEq => Some((BinaryOp::Eq, 5, 6)),
            TokenKind::BangEq => Some((BinaryOp::Ne, 5, 6)),
            TokenKind::Lt => Some((BinaryOp::Lt, 5, 6)),
            TokenKind::LtEq => Some((BinaryOp::Le, 5, 6)),
            TokenKind::Gt => Some((BinaryOp::Gt, 5, 6)),
            TokenKind::GtEq => Some((BinaryOp::Ge, 5, 6)),
            TokenKind::Plus => Some((BinaryOp::Add, 7, 8)),
            TokenKind::Minus => Some((BinaryOp::Sub, 7, 8)),
            TokenKind::PlusPercent => Some((BinaryOp::AddWrap, 7, 8)),
            TokenKind::MinusPercent => Some((BinaryOp::SubWrap, 7, 8)),
            TokenKind::Pipe => Some((BinaryOp::BitOr, 7, 8)),
            TokenKind::Caret => Some((BinaryOp::BitXor, 7, 8)),
            TokenKind::Star => Some((BinaryOp::Mul, 9, 10)),
            TokenKind::Slash => Some((BinaryOp::Div, 9, 10)),
            TokenKind::Percent => Some((BinaryOp::Rem, 9, 10)),
            TokenKind::StarPercent => Some((BinaryOp::MulWrap, 9, 10)),
            TokenKind::Shl => Some((BinaryOp::Shl, 9, 10)),
            TokenKind::Shr => Some((BinaryOp::Shr, 9, 10)),
            TokenKind::Amp => Some((BinaryOp::BitAnd, 9, 10)),
            _ => None,
        }
    }

    fn parse_expr_bp(
        &mut self,
        min_bp: u8,
        allow_struct_lit: bool,
    ) -> Result<Expr, Box<Diagnostic>> {
        self.nested(|p| p.parse_expr_bp_level(min_bp, allow_struct_lit))
    }

    /// แปลงนิพจน์แบบ Pratt binding-power
    fn parse_expr_bp_level(
        &mut self,
        min_bp: u8,
        allow_struct_lit: bool,
    ) -> Result<Expr, Box<Diagnostic>> {
        let mut lhs = self.parse_prefix_expr(allow_struct_lit)?;

        while let Some((op, l_bp, r_bp)) = Self::infix_op(&self.current().kind) {
            if l_bp < min_bp {
                break;
            }
            let _ = self.bump();
            let rhs = self.parse_expr_bp(r_bp, allow_struct_lit)?;
            self.grow()?;
            let span = merge_span(&lhs.span, &rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
                span,
            };

            // บังคับ comparison ให้เป็น non-associative (ห้ามเขียน `a < b < c` โดยไม่ใส่วงเล็บ)
            if op.is_comparison()
                && Self::infix_op(&self.current().kind)
                    .is_some_and(|(next, _, _)| next.is_comparison())
            {
                return Err(parse_error(
                    "E0151",
                    "chained_comparison",
                    self.current().span.clone(),
                    "comparison operators cannot be chained without parentheses",
                    "ไม่อนุญาตให้ต่อตัวดำเนินการเปรียบเทียบติดกันโดยไม่ใส่วงเล็บ",
                ));
            }
        }

        Ok(lhs)
    }

    /// อ่าน prefix unary หรือ primary + postfix
    fn parse_prefix_expr(&mut self, allow_struct_lit: bool) -> Result<Expr, Box<Diagnostic>> {
        if self.check(&TokenKind::KwSpawn) {
            let kw = self.bump();
            let primary = self.parse_primary_expr(allow_struct_lit)?;
            let inner = self.parse_postfix_chain(primary)?;
            let span = merge_span(&kw.span, &inner.span);
            return Ok(Expr {
                kind: ExprKind::Spawn {
                    expr: Box::new(inner),
                },
                span,
            });
        }
        let unary_op = match self.current().kind {
            TokenKind::Minus => Some(UnaryOp::Neg),
            TokenKind::Bang => Some(UnaryOp::Not),
            TokenKind::Tilde => Some(UnaryOp::BitNot),
            TokenKind::Star => Some(UnaryOp::Deref),
            TokenKind::Amp => Some(UnaryOp::AddrOf),
            _ => None,
        };
        if let Some(op) = unary_op {
            let op_tok = self.bump();
            // prefix มี precedence ระดับ 11 (สูงกว่า * / และต่ำกว่า postfix)
            let operand = self.parse_expr_bp(11, allow_struct_lit)?;
            let span = merge_span(&op_tok.span, &operand.span);
            return Ok(Expr {
                kind: ExprKind::Unary {
                    op,
                    operand: Box::new(operand),
                },
                span,
            });
        }

        let mut expr = self.parse_primary_expr(allow_struct_lit)?;
        expr = self.parse_postfix_chain(expr)?;
        Ok(expr)
    }

    /// อ่าน primary expression (literals, identifier, `dbg(...)`, `unsafe { ... }`, `(expr)`)
    fn parse_primary_expr(&mut self, allow_struct_lit: bool) -> Result<Expr, Box<Diagnostic>> {
        let tok = self.current();
        match &tok.kind {
            TokenKind::IntLit(v) => {
                let expr = Expr {
                    kind: ExprKind::IntLit(*v),
                    span: tok.span.clone(),
                };
                let _ = self.bump();
                Ok(expr)
            }
            TokenKind::ByteLit(b) => {
                let expr = Expr {
                    kind: ExprKind::ByteLit(*b),
                    span: tok.span.clone(),
                };
                let _ = self.bump();
                Ok(expr)
            }
            TokenKind::UnitLit { value, unit } => {
                let expr = Expr {
                    kind: ExprKind::UnitLit {
                        value: *value,
                        unit: *unit,
                    },
                    span: tok.span.clone(),
                };
                let _ = self.bump();
                Ok(expr)
            }
            TokenKind::FloatLit(s) => {
                let expr = Expr {
                    kind: ExprKind::FloatLit(s.clone()),
                    span: tok.span.clone(),
                };
                let _ = self.bump();
                Ok(expr)
            }
            TokenKind::StrLit(s) => {
                let expr = Expr {
                    kind: ExprKind::StrLit(s.clone()),
                    span: tok.span.clone(),
                };
                let _ = self.bump();
                Ok(expr)
            }
            TokenKind::KwTrue => {
                let expr = Expr {
                    kind: ExprKind::BoolLit(true),
                    span: tok.span.clone(),
                };
                let _ = self.bump();
                Ok(expr)
            }
            TokenKind::KwFalse => {
                let expr = Expr {
                    kind: ExprKind::BoolLit(false),
                    span: tok.span.clone(),
                };
                let _ = self.bump();
                Ok(expr)
            }
            TokenKind::Ident(name) => {
                let name = name.clone();
                let start_span = tok.span.clone();
                let _ = self.bump();
                if allow_struct_lit
                    && self.check(&TokenKind::Dot)
                    && let Some(Token {
                        kind: TokenKind::Ident(member),
                        ..
                    }) = self.tokens.get(self.pos + 1)
                {
                    let member = member.clone();
                    match self.tokens.get(self.pos + 2).map(|t| &t.kind) {
                        Some(TokenKind::LBrace) => {
                            let _ = self.bump(); // '.'
                            let _ = self.bump(); // member
                            return self.parse_struct_lit(format!("{name}.{member}"), start_span);
                        }
                        Some(TokenKind::LBracket)
                            if self.generic_struct_lit_ahead_at(self.pos + 2) =>
                        {
                            let _ = self.bump(); // '.'
                            let _ = self.bump(); // member
                            return self
                                .parse_generic_struct_lit(format!("{name}.{member}"), start_span);
                        }
                        _ => {}
                    }
                }
                if allow_struct_lit && self.check(&TokenKind::LBrace) {
                    return self.parse_struct_lit(name, start_span);
                }
                if allow_struct_lit
                    && self.check(&TokenKind::LBracket)
                    && self.generic_struct_lit_ahead()
                {
                    return self.parse_generic_struct_lit(name, start_span);
                }
                Ok(Expr {
                    kind: ExprKind::Ident(name),
                    span: start_span,
                })
            }
            TokenKind::KwDbg => self.parse_dbg_expr(),
            TokenKind::KwUnsafe => {
                let kw = self.bump();
                let body = self.parse_block()?;
                let span = merge_span(&kw.span, &body.span);
                Ok(Expr {
                    kind: ExprKind::UnsafeBlock(body),
                    span,
                })
            }
            TokenKind::LParen => {
                // ตรวจจับ pointer cast `(*const T)(expr)` / `(*mut T)(expr)` (`D-024`)
                if self.pointer_cast_ahead() {
                    let open = self.bump();
                    let target = self.parse_type_expr()?;
                    let _ = self.expect(&TokenKind::RParen, "`)` after pointer cast type")?;
                    let _ = self.expect(&TokenKind::LParen, "`(` before cast operand")?;
                    let inner = self.parse_expr(true)?;
                    let close = self.expect(&TokenKind::RParen, "`)` after cast operand")?;
                    return Ok(Expr {
                        kind: ExprKind::PointerCast {
                            target,
                            expr: Box::new(inner),
                        },
                        span: merge_span(&open.span, &close.span),
                    });
                }
                let _ = self.bump();
                // ภายในวงเล็บเปิดให้ใช้ StructLit ได้เสมอ แม้จะอยู่กลาง header ของ `if`/`for`
                let inner = self.parse_expr(true)?;
                let _ = self.expect(&TokenKind::RParen, "`)`")?;
                Ok(inner)
            }
            TokenKind::KwMatch => Err(parse_error(
                "E0151",
                "match_as_value",
                tok.span.clone(),
                "`match` is a statement and cannot be used as a value",
                "`match` เป็นคำสั่ง ใช้เป็นค่าไม่ได้",
            )),
            _ => Err(parse_error(
                "E0151",
                "syntax_error",
                tok.span.clone(),
                "expected expression",
                "คาดว่าจะพบนิพจน์ (expression)",
            )),
        }
    }

    /// อ่าน built-in `dbg(expr)` โดยบังคับให้มีอาร์กิวเมนต์ 1 ตัวพอดี
    fn parse_dbg_expr(&mut self) -> Result<Expr, Box<Diagnostic>> {
        let kw = self.expect(&TokenKind::KwDbg, "`dbg`")?;
        let _ = self.expect(&TokenKind::LParen, "`(` after `dbg`")?;
        if self.check(&TokenKind::RParen) {
            return Err(parse_error(
                "E0151",
                "invalid_dbg_arity",
                self.current().span.clone(),
                "`dbg` requires exactly 1 argument",
                "`dbg` ต้องรับอาร์กิวเมนต์ 1 ตัวพอดี",
            ));
        }
        let inner = self.parse_expr(true)?;
        if self.check(&TokenKind::Comma) {
            return Err(parse_error(
                "E0151",
                "invalid_dbg_arity",
                self.current().span.clone(),
                "`dbg` accepts only 1 argument",
                "`dbg` รับอาร์กิวเมนต์ได้เพียง 1 ตัวเท่านั้น",
            ));
        }
        let close = self.expect(&TokenKind::RParen, "`)`")?;
        Ok(Expr {
            kind: ExprKind::Dbg {
                expr: Box::new(inner),
            },
            span: merge_span(&kw.span, &close.span),
        })
    }

    /// ตรวจว่า `(` ปัจจุบันเริ่มต้น pointer cast `(*const|mut ...)` หรือไม่
    fn pointer_cast_ahead(&self) -> bool {
        matches!(
            self.tokens.get(self.pos + 1).map(|t| &t.kind),
            Some(TokenKind::Star)
        ) && matches!(self.tokens.get(self.pos + 2).map(|t| &t.kind), Some(TokenKind::Ident(s)) if s == "const" || s == "mut")
    }

    /// ตรวจว่า `Name[...]` ที่ตามด้วย `{` เป็น generic struct literal
    fn generic_struct_lit_ahead(&self) -> bool {
        self.generic_struct_lit_ahead_at(self.pos)
    }

    /// ตรวจว่า `[...]` ที่ตำแหน่ง `start_pos` ปิดด้วย `]` แล้วตามด้วย `{` หรือไม่
    fn generic_struct_lit_ahead_at(&self, start_pos: usize) -> bool {
        let mut depth = 0i32;
        let mut i = start_pos;
        while i < self.tokens.len() {
            match &self.tokens[i].kind {
                TokenKind::LBracket => depth += 1,
                TokenKind::RBracket => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(
                            self.tokens.get(i + 1).map(|t| &t.kind),
                            Some(TokenKind::LBrace)
                        );
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }
        false
    }

    /// อ่าน `Type[Args...] { field: value, ... }`
    fn parse_generic_struct_lit(
        &mut self,
        name: String,
        start_span: Span,
    ) -> Result<Expr, Box<Diagnostic>> {
        let _ = self.expect(&TokenKind::LBracket, "`[`")?;
        let mut type_args = Vec::new();
        while !self.check(&TokenKind::RBracket) {
            type_args.push(self.parse_type_expr()?);
            if self.check(&TokenKind::Comma) {
                let _ = self.bump();
            } else {
                break;
            }
        }
        let _ = self.expect(&TokenKind::RBracket, "`]` in generic struct literal")?;
        let _ = self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) {
            self.skip_semis();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            let (fname, fspan) = self.expect_ident("field name in struct literal")?;
            let _ = self.expect(&TokenKind::Colon, "`:`")?;
            let fval = self.parse_expr(true)?;
            let span = merge_span(&fspan, &fval.span);
            fields.push(FieldInit {
                name: fname,
                value: fval,
                span,
            });
            if self.check(&TokenKind::Comma) {
                let _ = self.bump();
            } else {
                break;
            }
        }
        let close = self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Expr {
            kind: ExprKind::GenericStructLit {
                name,
                type_args,
                fields,
            },
            span: merge_span(&start_span, &close.span),
        })
    }

    /// อ่าน struct literal: `Type { field: expr, ... }`
    fn parse_struct_lit(
        &mut self,
        name: String,
        start_span: Span,
    ) -> Result<Expr, Box<Diagnostic>> {
        let _ = self.expect(&TokenKind::LBrace, "`{`")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) {
            self.skip_semis();
            if self.check(&TokenKind::RBrace) {
                break;
            }
            let (fname, fspan) = self.expect_ident("field name in struct literal")?;
            let _ = self.expect(&TokenKind::Colon, "`:`")?;
            let fval = self.parse_expr(true)?;
            let span = merge_span(&fspan, &fval.span);
            fields.push(FieldInit {
                name: fname,
                value: fval,
                span,
            });
            if self.check(&TokenKind::Comma) {
                let _ = self.bump();
            } else {
                break;
            }
        }
        let close = self.expect(&TokenKind::RBrace, "`}`")?;
        Ok(Expr {
            kind: ExprKind::StructLit { name, fields },
            span: merge_span(&start_span, &close.span),
        })
    }

    /// อ่าน postfix ต่อเนื่อง: `.field` และ `(args...)`
    fn parse_postfix_chain(&mut self, mut expr: Expr) -> Result<Expr, Box<Diagnostic>> {
        loop {
            match self.current().kind {
                TokenKind::Dot => {
                    let _ = self.bump();
                    let (name, name_span) = self.expect_ident("field name after `.`")?;
                    let span = merge_span(&expr.span, &name_span);
                    expr = Expr {
                        kind: ExprKind::Field {
                            base: Box::new(expr),
                            name,
                        },
                        span,
                    };
                }
                TokenKind::LParen => {
                    let _ = self.bump();
                    let mut args = Vec::new();
                    while !self.check(&TokenKind::RParen) {
                        let (mode, mode_span) = if self.check(&TokenKind::KwInout) {
                            let tok = self.bump();
                            (ParamMode::Inout, Some(tok.span.clone()))
                        } else if self.check(&TokenKind::KwMove) {
                            let tok = self.bump();
                            (ParamMode::Move, Some(tok.span.clone()))
                        } else {
                            (ParamMode::Let, None)
                        };
                        let arg_expr = self.parse_expr(true)?;
                        let arg_span = match &mode_span {
                            Some(ms) => merge_span(ms, &arg_expr.span),
                            None => arg_expr.span.clone(),
                        };
                        args.push(CallArg {
                            mode,
                            expr: arg_expr,
                            span: arg_span,
                        });
                        if self.check(&TokenKind::Comma) {
                            let _ = self.bump();
                        } else {
                            break;
                        }
                    }
                    let close = self.expect(&TokenKind::RParen, "`)`")?;
                    let span = merge_span(&expr.span, &close.span);
                    expr = Expr {
                        kind: ExprKind::Call {
                            callee: Box::new(expr),
                            args,
                        },
                        span,
                    };
                }
                TokenKind::Question => {
                    let q = self.bump();
                    let span = merge_span(&expr.span, &q.span);
                    expr = Expr {
                        kind: ExprKind::Try {
                            expr: Box::new(expr),
                        },
                        span,
                    };
                }
                TokenKind::LBracket => {
                    let _ = self.bump();
                    let base_span = expr.span.clone();
                    let base = Box::new(expr);
                    let start = if self.current().kind == TokenKind::Colon {
                        None
                    } else {
                        Some(Box::new(self.parse_expr(true)?))
                    };
                    let kind = match start {
                        Some(index) if self.current().kind != TokenKind::Colon => {
                            ExprKind::Index { base, index }
                        }
                        start => {
                            let _ = self.expect(&TokenKind::Colon, "`:`")?;
                            let end = if self.current().kind == TokenKind::RBracket {
                                None
                            } else {
                                Some(Box::new(self.parse_expr(true)?))
                            };
                            ExprKind::Slice { base, start, end }
                        }
                    };
                    let close = self.expect(&TokenKind::RBracket, "`]`")?;
                    let span = merge_span(&base_span, &close.span);
                    expr = Expr { kind, span };
                }
                _ => break,
            }
            self.grow()?;
        }
        Ok(expr)
    }
}

/// กันการเข้าถึง token ที่ไม่มีอยู่จริง (ผ่านการตรวจใน `parse()` แล้วว่า `tokens` ไม่ว่างและจบด้วย `Eof`)
#[cold]
fn unreachable_eof(tokens: &[Token]) -> &Token {
    match tokens.last() {
        Some(tok) => tok,
        None => panic!("vex-parser invariant violated: empty token slice"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vex_lexer::tokenize;

    fn parse_src(src: &str) -> Result<Ast<Unchecked>, Box<Diagnostic>> {
        let tokens = tokenize("test.vex", src)?;
        parse("test.vex", &tokens)
    }

    #[test]
    fn empty_and_non_eof_token_slice_fail_closed() {
        let err = parse("main.vex", &[]).unwrap_err();
        assert_eq!(err.code, "E0150");
        assert_eq!(err.span, Some(Span::point("main.vex", 1, 1, 0)));

        let bad = vec![Token {
            kind: TokenKind::KwPackage,
            span: Span::point("main.vex", 1, 1, 0),
        }];
        assert_eq!(parse("main.vex", &bad).unwrap_err().code, "E0150");
    }

    #[test]
    fn missing_package_decl_fails_closed() {
        assert_eq!(parse_src("").unwrap_err().code, "E0151");
        assert_eq!(parse_src("func main() {}").unwrap_err().code, "E0151");
    }

    #[test]
    fn minimal_package_decl_parses_cleanly() {
        let ast = parse_src("package billing\n").unwrap();
        assert_eq!(ast.package(), "billing");
        assert!(ast.decls().is_empty());
        assert_eq!(
            ast.package_span(),
            &Span {
                file: "test.vex".to_string(),
                line: 1,
                col: 9,
                byte_start: 8,
                byte_end: 15,
            }
        );
    }

    #[test]
    fn parses_struct_with_thai_fields_and_pointer_types() {
        let src = r#"package demo
pub type ผู้ใช้ struct {
    pub ชื่อ str
    คะแนน u64
    raw *const u8
    mut_ptr *mut i32
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Struct(st) = &ast.decls()[0] else {
            panic!("expected struct decl");
        };
        assert!(st.is_pub);
        assert_eq!(st.name, "ผู้ใช้");
        assert_eq!(st.fields.len(), 4);
        assert!(st.fields[0].is_pub);
        let TypeKind::ConstPtr(inner) = &st.fields[2].ty.kind else {
            panic!("expected *const pointer");
        };
        assert_eq!(inner.kind, TypeKind::Named("u8".to_string()));
        let TypeKind::MutPtr(inner_mut) = &st.fields[3].ty.kind else {
            panic!("expected *mut pointer");
        };
        assert_eq!(inner_mut.kind, TypeKind::Named("i32".to_string()));
    }

    #[test]
    fn parses_extern_block_with_variadic_fn() {
        let src = r#"package ffi
extern "C" {
    func puts(s *const u8) i32
    func printf(fmt *const u8, ...) i32
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Extern(ext) = &ast.decls()[0] else {
            panic!("expected extern block");
        };
        assert_eq!(ext.abi, "C");
        assert_eq!(ext.fns.len(), 2);
        assert!(!ext.fns[0].is_variadic);
        assert!(ext.fns[1].is_variadic);
    }

    #[test]
    fn parses_vars_assigns_and_rejects_invalid_target() {
        let src = r#"package main
func main() {
    a := 1
    var b u64 = 2
    var c = 3
    var d i32
    b = 4
    u.คะแนน = 5
    *p = 6
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!("expected func");
        };
        assert_eq!(f.body.stmts.len(), 7);
        assert!(matches!(f.body.stmts[0], Stmt::ShortVarDecl { .. }));
        assert!(matches!(f.body.stmts[1], Stmt::VarDecl { .. }));
        assert!(matches!(f.body.stmts[4], Stmt::Assign { .. }));
        assert!(matches!(f.body.stmts[5], Stmt::Assign { .. }));
        assert!(matches!(f.body.stmts[6], Stmt::Assign { .. }));

        let err = parse_src("package main\nfunc main() { 1 + 2 = 3 }\n").unwrap_err();
        assert_eq!(err.code, "E0151");
        assert_eq!(err.kind, "invalid_assign_target");
    }

    #[test]
    fn parses_if_else_and_all_three_for_forms() {
        let src = r#"package main
func main() {
    if a == 1 {
        return 1
    } else if a == 2 {
        return 2
    } else {
        return
    }
    for {
        break
    }
    for x < 10 {
        continue
    }
    for i := 0; i < 10; i = i + 1 {
        x = x + i
    }
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!("expected func");
        };
        assert!(matches!(f.body.stmts[0], Stmt::If(_)));
        assert!(matches!(
            f.body.stmts[1],
            Stmt::For(ForStmt::Infinite { .. })
        ));
        assert!(matches!(f.body.stmts[2], Stmt::For(ForStmt::While { .. })));
        assert!(matches!(
            f.body.stmts[3],
            Stmt::For(ForStmt::Classic { .. })
        ));
    }

    #[test]
    fn pratt_precedence_and_non_associative_comparisons() {
        let src =
            "package main\nfunc main() { x := 1 + 2 * 3\ny := a +% b *% c\nz := !a && b || c }\n";
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!("expected func");
        };
        // 1 + (2 * 3)
        let Stmt::ShortVarDecl { value, .. } = &f.body.stmts[0] else {
            panic!("expected short var");
        };
        assert!(matches!(
            value.kind,
            ExprKind::Binary {
                op: BinaryOp::Add,
                ..
            }
        ));
        // a +% (b *% c)
        let Stmt::ShortVarDecl { value, .. } = &f.body.stmts[1] else {
            panic!("expected short var");
        };
        assert!(matches!(
            value.kind,
            ExprKind::Binary {
                op: BinaryOp::AddWrap,
                ..
            }
        ));
        // ((!a) && b) || c
        let Stmt::ShortVarDecl { value, .. } = &f.body.stmts[2] else {
            panic!("expected short var");
        };
        assert!(matches!(
            value.kind,
            ExprKind::Binary {
                op: BinaryOp::Or,
                ..
            }
        ));

        let err = parse_src("package main\nfunc main() { x := a < b < c }\n").unwrap_err();
        assert_eq!(err.code, "E0151");
        assert_eq!(err.kind, "chained_comparison");
    }

    #[test]
    fn struct_literal_and_header_disambiguation() {
        let src = r#"package main
func main() {
    u := ผู้ใช้ { ชื่อ: "สมชาย", คะแนน: 10 }
    if x {
        return u
    }
    if (ผู้ใช้ { ชื่อ: "ก", คะแนน: 1 }) == u {
        return u
    }
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!("expected func");
        };
        let Stmt::ShortVarDecl { value, .. } = &f.body.stmts[0] else {
            panic!("expected struct lit");
        };
        assert!(matches!(value.kind, ExprKind::StructLit { .. }));
        assert!(matches!(f.body.stmts[1], Stmt::If(_)));
        assert!(matches!(f.body.stmts[2], Stmt::If(_)));
    }

    #[test]
    fn dbg_arity_and_unsafe_expr() {
        let src = r#"package main
func main() {
    a := dbg(1 + 2)
    b := unsafe { puts("สวัสดี") }
    unsafe {
        puts("hi")
    }
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!("expected func");
        };
        let Stmt::ShortVarDecl { value, .. } = &f.body.stmts[0] else {
            panic!("expected dbg");
        };
        assert!(matches!(value.kind, ExprKind::Dbg { .. }));
        let Stmt::ShortVarDecl { value, .. } = &f.body.stmts[1] else {
            panic!("expected unsafe expr");
        };
        assert!(matches!(value.kind, ExprKind::UnsafeBlock(_)));
        assert!(matches!(f.body.stmts[2], Stmt::Unsafe { .. }));

        assert_eq!(
            parse_src("package main\nfunc main() { dbg() }\n")
                .unwrap_err()
                .kind,
            "invalid_dbg_arity"
        );
        assert_eq!(
            parse_src("package main\nfunc main() { dbg(1, 2) }\n")
                .unwrap_err()
                .kind,
            "invalid_dbg_arity"
        );
    }

    #[test]
    fn parses_full_phase1_program_with_thai_identifiers() {
        let src = r#"package main

extern "C" {
    func puts(s *const u8) i32
}

pub type ผู้ใช้ struct {
    pub ชื่อ str
    คะแนน u64
}

pub func เพิ่มคะแนน(u ผู้ใช้, delta u64) u64 {
    รวม := dbg(u.คะแนน +% delta)
    if รวม > 100 {
        return 100
    }
    return รวม
}

pub func main() {
    u := ผู้ใช้ { ชื่อ: "สมชาย", คะแนน: 10 }
    var i u64 = 0
    for i < 3 {
        i = i + 1
    }
    unsafe {
        puts("สวัสดี")
    }
    _ = เพิ่มคะแนน(u, i)
}
"#;
        let ast = parse_src(src).unwrap();
        assert_eq!(ast.package(), "main");
        assert_eq!(ast.decls().len(), 4);
    }

    #[test]
    fn parses_phase2_builtin_types_defer_try_and_index() {
        let src = r#"package main

func work(xs []u8, m SlotMap[u64], h Handle[u64]) Result[u64, str] {
    defer {
        _ = m
        _ = h
    }
    defer { _ = xs[0] }
    val := helper()?
    return Ok(val)
}
"#;
        let ast = parse_src(src).unwrap();
        assert_eq!(ast.decls().len(), 1);
    }

    #[test]
    fn rejects_user_defined_generics_with_e0212() {
        // Phase 3 (`D-018`) รองรับ generic แบบ declaration; แต่ generic ที่ใช้ความขัดกันหรือขาด type argument ยัง fail-closed
        assert!(parse_src("package main\ntype Box[T] struct { val T }\n").is_ok());
        assert!(parse_src("package main\nfunc id[T](x T) T { return x }\n").is_ok());
        assert!(parse_src("package main\nfunc f(x Custom[i32]) {}\n").is_ok());
        assert_eq!(
            parse_src("package main\nfunc f(x Custom[]) {}\n")
                .unwrap_err()
                .code,
            "E0212"
        );
    }

    #[test]
    fn parses_user_defined_generics_enums_imports_and_contracts() {
        let src = r#"package main
use std/text
type Box[T] struct { val T }
type Shape enum {
    Unit
    Circle(i64)
    Rect(i64, i64)
}
func id[T](x T) T requires true ensures true { return x }
"#;
        let ast = parse_src(src).unwrap();
        assert_eq!(ast.imports().len(), 1);
        assert_eq!(ast.imports()[0].path, "std/text");
        assert!(matches!(ast.decls()[0], TopDecl::Struct(_)));
        assert!(matches!(ast.decls()[1], TopDecl::Enum(_)));
        let TopDecl::Func(f) = &ast.decls()[2] else {
            panic!("expected func");
        };
        assert_eq!(f.generics.len(), 1);
        assert_eq!(f.contracts.len(), 2);
        let _ = parse_src("package main\nfunc f(x Custom[i32]) {}\n").unwrap();
        assert_eq!(
            parse_src("package main\nfunc f(x Custom[]) {}\n")
                .unwrap_err()
                .code,
            "E0212"
        );
    }

    #[test]
    fn parses_pointer_cast_and_generic_struct_literal() {
        let src = r#"package main
func f(p *mut i32) i32 {
    q := (*const i32)(p)
    return *q
}
func g() i64 {
    b := Box[i64] { val: 1 }
    return b.val
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!()
        };
        let Stmt::ShortVarDecl { value, .. } = &f.body.stmts[0] else {
            panic!()
        };
        assert!(matches!(value.kind, ExprKind::PointerCast { .. }));
        let TopDecl::Func(g) = &ast.decls()[1] else {
            panic!()
        };
        let Stmt::ShortVarDecl { value, .. } = &g.body.stmts[0] else {
            panic!()
        };
        assert!(matches!(value.kind, ExprKind::GenericStructLit { .. }));
    }

    #[test]
    fn parses_qualified_types_and_struct_literals() {
        let src = r#"package main
func f(p foo.Point, b foo.Box[i64]) i32 {
    x := foo.Point { x: 1 }
    y := foo.Box[i64] { val: 2 }
    if foo.flag {
        return 0
    }
    return 1
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!("expected func");
        };
        assert_eq!(
            f.params[0].ty.kind,
            TypeKind::Named("foo.Point".to_string())
        );
        assert!(matches!(
            &f.params[1].ty.kind,
            TypeKind::UserGeneric { name, args } if name == "foo.Box" && args.len() == 1
        ));
        let Stmt::ShortVarDecl { value: x_val, .. } = &f.body.stmts[0] else {
            panic!("expected short var x");
        };
        assert!(matches!(&x_val.kind, ExprKind::StructLit { name, .. } if name == "foo.Point"));
        let Stmt::ShortVarDecl { value: y_val, .. } = &f.body.stmts[1] else {
            panic!("expected short var y");
        };
        assert!(matches!(
            &y_val.kind,
            ExprKind::GenericStructLit { name, type_args, .. } if name == "foo.Box" && type_args.len() == 1
        ));
        let Stmt::If(if_stmt) = &f.body.stmts[2] else {
            panic!("expected if stmt");
        };
        assert!(matches!(&if_stmt.cond.kind, ExprKind::Field { name, .. } if name == "flag"));
    }

    #[test]
    fn parses_inout_and_move_params_and_call_args() {
        let src = r#"package main
type Point struct { x i64; y i64 }
func swap(inout a i64, inout b i64) {}
func take(move p Point) {}
func main() {
    var p = Point { x: 1, y: 2 }
    swap(inout p.x, inout p.y)
    take(move p)
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(swap) = &ast.decls()[1] else {
            panic!("expected swap func");
        };
        assert_eq!(swap.params[0].mode, ParamMode::Inout);
        assert_eq!(swap.params[1].mode, ParamMode::Inout);

        let TopDecl::Func(take) = &ast.decls()[2] else {
            panic!("expected take func");
        };
        assert_eq!(take.params[0].mode, ParamMode::Move);

        let TopDecl::Func(main_fn) = &ast.decls()[3] else {
            panic!("expected main func");
        };
        let Stmt::Expr {
            expr: swap_call, ..
        } = &main_fn.body.stmts[1]
        else {
            panic!("expected swap call");
        };
        let ExprKind::Call { args, .. } = &swap_call.kind else {
            panic!("expected call expr");
        };
        assert_eq!(args[0].mode, ParamMode::Inout);
        assert_eq!(args[1].mode, ParamMode::Inout);

        let Stmt::Expr {
            expr: take_call, ..
        } = &main_fn.body.stmts[2]
        else {
            panic!("expected take call");
        };
        let ExprKind::Call { args, .. } = &take_call.kind else {
            panic!("expected call expr");
        };
        assert_eq!(args[0].mode, ParamMode::Move);

        // ห้ามใช้ inout / move ใน extern "C"
        assert_eq!(
            parse_src("package main\nextern \"C\" { func f(inout x i32) }\n")
                .unwrap_err()
                .kind,
            "invalid_extern_param_mode"
        );
        assert_eq!(
            parse_src("package main\nextern \"C\" { func f(move x i32) }\n")
                .unwrap_err()
                .kind,
            "invalid_extern_param_mode"
        );
    }

    #[test]
    fn parses_arena_blocks_and_slice_element_assign() {
        let src = r#"package main
func main() {
    @arena(4KB) {
        var buf []i64 = arena_alloc(4)
        buf[0] = 42
    }
    @arena(64B, zero_on_free) {
        s := arena_str("secret")
        _ = s
    }
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!("expected func");
        };
        let Stmt::Arena { zero_on_free, .. } = &f.body.stmts[0] else {
            panic!("expected first arena stmt");
        };
        assert!(!zero_on_free);
        let Stmt::Arena { zero_on_free, .. } = &f.body.stmts[1] else {
            panic!("expected second arena stmt");
        };
        assert!(*zero_on_free);

        assert_eq!(
            parse_src("package main\nfunc main() { @foo(1) {} }\n")
                .unwrap_err()
                .kind,
            "unknown_attribute"
        );
        assert_eq!(
            parse_src("package main\nfunc main() { @arena(64B, bogus) {} }\n")
                .unwrap_err()
                .kind,
            "invalid_arena_option"
        );
    }

    #[test]
    fn parses_slotmap_method_calls_and_handle_fields() {
        let src = r#"package main
func main() Result[i64, str] {
    var m SlotMap[i64] = slotmap_new(8)
    h := m.Insert(42)
    idx := h.index
    gen := h.generation
    v := m.Get(h)?
    _ = m.Remove(h)
    _ = m.Len()
    return Ok(v + i64(idx) + i64(gen))
}
"#;
        let ast = parse_src(src).unwrap();
        let TopDecl::Func(f) = &ast.decls()[0] else {
            panic!("expected func");
        };
        let Stmt::ShortVarDecl { value, .. } = &f.body.stmts[1] else {
            panic!("expected Insert call binding");
        };
        let ExprKind::Call { callee, args } = &value.kind else {
            panic!("expected call expr");
        };
        assert!(matches!(callee.kind, ExprKind::Field { .. }));
        assert_eq!(args.len(), 1);
    }

    #[test]
    fn use_paths_are_contiguous_identifiers() {
        let ast = parse_src("package main\nuse std/io // note\nuse ภาษี/อัตรา; use calc\n").unwrap();
        let paths: Vec<&str> = ast.imports().iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, ["std/io", "ภาษี/อัตรา", "calc"]);
        assert_eq!(ast.imports()[0].span.byte_start, 13);
        assert_eq!(ast.imports()[0].span.byte_end, 23);

        for bad in [
            "use",
            "use \"std/io\"",
            "use /etc/x",
            "use ../x",
            "use ./x",
            "use a/../b",
            "use a/.hidden/b",
            "use a//b/",
            "use a/",
            "use a / b",
            "use a/ b",
            "use a /b",
            "use a/*c*//b",
            "use a.vex",
            "use a-b",
            "use a/move",
            "use a b",
        ] {
            let res = parse_src(&format!("package main\n{bad}\nfunc f() {{}}\n"));
            if bad == "use a//b/" {
                // `//` เริ่มคอมเมนต์ จึงเหลือแค่ `use a`
                assert_eq!(res.unwrap().imports()[0].path, "a");
            } else {
                assert_eq!(res.unwrap_err().code, "E0151", "{bad}");
            }
        }
    }

    #[test]
    fn legacy_import_is_rejected_with_a_working_edit() {
        for (path, edit) in [
            ("std/io", Some("use std/io")),
            ("lib/math.vex", Some("use lib/math")),
            ("../x", None),
            ("a-b", None),
            ("a // b", None),
            ("a\\nuse b", None),
            ("", None),
        ] {
            let src = format!("package main\nimport \"{path}\"\n");
            let err = parse_src(&src).unwrap_err();
            assert_eq!((err.code, err.kind), ("E0151", "legacy_import"), "{path}");
            assert_eq!(
                err.suggested_edits.first().map(|e| e.replacement.as_str()),
                edit,
                "{path}"
            );
            if let Some(e) = err.suggested_edits.first() {
                let mut fixed = src.clone();
                fixed.replace_range(e.span.byte_start..e.span.byte_end, &e.replacement);
                assert_eq!(parse_src(&fixed).unwrap().imports().len(), 1, "{fixed}");
            }
        }
    }

    #[test]
    fn parses_scope_spawn_task_and_cancel_token() {
        let src = r#"package main
use std/collections
func work(tok CancelToken, ch Channel[i64], a i64, inout b i64) Result[i64, str] {
    if tok.is_cancelled() {
        tok.cancel()
        return Err("cancelled")
    }
    ch.send(move a)?
    ch.close()
    _ = ch.recv()
    return Ok(b)
}
func main() i32 {
    var out i64 = 0
    var ch Channel[i64] = chan_new(8)
    var cv Channel[Vec[i64]] = chan_new(4)
    _ = cv
    @scope {
        t := spawn work(out, inout out)
        var t2 Task[i64] = t
        _ = t2.join()
    }
    @scope(tok) {
        t := spawn work(tok, ch, 1, inout out)
        _ = t.join()
    }
    return 0
}
"#;
        let ast = parse_src(src).unwrap();
        assert_eq!(ast.decls().len(), 2);

        let bad_tok = parse_src("package main\nfunc main() { @scope(123) {} }\n").unwrap_err();
        assert_eq!(bad_tok.code, "E0151");
    }
}
