#![forbid(unsafe_code)]
//! Parser แบบ Go-style `LL(1)`/`LL(2)` + Type-State ของ AST (`P8`)
//!
//! `vex-parser` สร้างได้เฉพาะ `Ast<Unchecked>` เท่านั้น ฟิลด์ภายในทั้งหมดเป็น private
//! การแปลงเป็น `TypedAst` ทำได้ทางเดียวผ่าน `vex-sema::check`

use std::marker::PhantomData;
use vex_diag::{Diagnostic, Severity, Span};
use vex_lexer::{Token, TokenKind};

/// สถานะของ AST ที่ยังไม่ผ่านการตรวจ type และ ownership
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unchecked;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ast<State> {
    package: String,
    span: Span,
    _state: PhantomData<State>,
}

impl<State> Ast<State> {
    #[must_use]
    pub fn package(&self) -> &str {
        &self.package
    }

    #[must_use]
    pub fn span(&self) -> &Span {
        &self.span
    }
}

impl Ast<Unchecked> {
    /// สร้าง `Ast<Unchecked>` สำหรับทดสอบ/โครงเริ่มต้น Phase 1
    #[must_use]
    pub fn new_unchecked(package: impl Into<String>, span: Span) -> Self {
        Self {
            package: package.into(),
            span,
            _state: PhantomData,
        }
    }
}

/// แปลง token stream เป็น `Ast<Unchecked>` (fail-closed เมื่อ stream ว่างหรือไม่มี `Eof`)
pub fn parse(file: &str, tokens: &[Token]) -> Result<Ast<Unchecked>, Box<Diagnostic>> {
    let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
        return Err(Box::new(Diagnostic {
            code: "E0150",
            kind: "parser_invalid_stream",
            severity: Severity::Error,
            span: Some(Span::point(file, 1, 1, 0)),
            message_en: "token stream must end with EOF".to_string(),
            message_th: "ลำดับ token ต้องลงท้ายด้วย EOF".to_string(),
            suggested_edits: Vec::new(),
        }));
    };

    if last.kind != TokenKind::Eof {
        return Err(Box::new(Diagnostic {
            code: "E0150",
            kind: "parser_invalid_stream",
            severity: Severity::Error,
            span: Some(last.span.clone()),
            message_en: "token stream must end with EOF".to_string(),
            message_th: "ลำดับ token ต้องลงท้ายด้วย EOF".to_string(),
            suggested_edits: Vec::new(),
        }));
    }

    Ok(Ast {
        package: String::new(),
        span: Span {
            file: first.span.file.clone(),
            line: first.span.line,
            col: first.span.col,
            byte_start: first.span.byte_start,
            byte_end: last.span.byte_end,
        },
        _state: PhantomData,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_token_slice_fails_closed() {
        let err = parse("main.vex", &[]).unwrap_err();
        assert_eq!(err.code, "E0150");
        assert_eq!(err.span, Some(Span::point("main.vex", 1, 1, 0)));
    }

    #[test]
    fn eof_only_stream_preserves_real_span() {
        let tokens = vec![Token {
            kind: TokenKind::Eof,
            span: Span::point("main.vex", 2, 1, 4),
        }];
        let ast = parse("main.vex", &tokens).unwrap();
        assert_eq!(ast.package(), "");
        assert_eq!(ast.span(), &Span::point("main.vex", 2, 1, 4));
    }
}
