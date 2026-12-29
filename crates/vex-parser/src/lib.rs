#![forbid(unsafe_code)]
//! Parser แบบ Go-style `LL(1)`/`LL(2)` + Type-State ของ AST (`P8`)
//!
//! `Ast<Unchecked>` ไม่สามารถส่งเข้า IR lowering ได้โดยตรง ต้องผ่าน `vex-sema`
//! เพื่อเปลี่ยนสถานะเป็น `Ast<Typed>` เท่านั้น

use std::marker::PhantomData;
use vex_diag::{Diagnostic, Severity, Span};
use vex_lexer::{Token, TokenKind};

/// สถานะของ AST ที่ยังไม่ผ่านการตรวจ type และ ownership
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unchecked;

/// สถานะของ AST ที่ผ่าน `vex-sema` แล้ว
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Typed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ast<State> {
    pub package: String,
    _state: PhantomData<State>,
}

impl<State> Ast<State> {
    #[must_use]
    pub fn package(&self) -> &str {
        &self.package
    }
}

impl Ast<Unchecked> {
    /// สร้าง `Ast<Unchecked>` สำหรับทดสอบ/โครงเริ่มต้น Phase 1
    #[must_use]
    pub fn new_unchecked(package: impl Into<String>) -> Self {
        Self {
            package: package.into(),
            _state: PhantomData,
        }
    }
}

/// เปลี่ยนสถานะจาก `Ast<Unchecked>` เป็น `Ast<Typed>`
///
/// ฟังก์ชันนี้ตั้งใจให้เรียกจาก `vex-sema` เท่านั้น
#[must_use]
pub fn promote_to_typed(ast: Ast<Unchecked>) -> Ast<Typed> {
    Ast {
        package: ast.package,
        _state: PhantomData,
    }
}

/// แปลง token stream เป็น `Ast<Unchecked>` (fail-closed เมื่อ stream ว่างหรือไม่มี `Eof`)
pub fn parse(file: &str, tokens: &[Token]) -> Result<Ast<Unchecked>, Box<Diagnostic>> {
    match tokens.last() {
        Some(last) if last.kind == TokenKind::Eof => Ok(Ast {
            package: String::new(),
            _state: PhantomData,
        }),
        _ => Err(Box::new(Diagnostic {
            code: "E0150",
            kind: "parser_invalid_stream",
            severity: Severity::Error,
            span: Span::point(file, 1, 1, 0),
            message_en: "token stream must end with EOF".to_string(),
            message_th: "ลำดับ token ต้องลงท้ายด้วย EOF".to_string(),
            suggested_edits: Vec::new(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_token_slice_fails_closed() {
        let err = parse("main.vex", &[]).unwrap_err();
        assert_eq!(err.code, "E0150");
    }

    #[test]
    fn eof_only_stream_parses_unchecked_ast() {
        let tokens = vec![Token {
            kind: TokenKind::Eof,
            span: Span::point("main.vex", 1, 1, 0),
        }];
        let ast = parse("main.vex", &tokens).unwrap();
        assert_eq!(ast.package(), "");
    }
}
