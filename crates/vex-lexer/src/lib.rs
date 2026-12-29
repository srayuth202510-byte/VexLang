#![forbid(unsafe_code)]
//! Tokenizer ของภาษา Vex (Phase 1 skeleton)
//!
//! เตรียมรองรับ UTF-8, UAX #31 Thai/Unicode identifiers (พร้อม NFC normalization),
//! unit literals (เช่น `64KB`, `4KB`) และ `@arena`

use vex_diag::{Diagnostic, Severity, Span};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    Ident(String),
    IntLit(String),
    StrLit(String),
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

/// แปลงซอร์สโค้ด UTF-8 เป็นรายการ token (โครงเริ่มต้นแบบ fail-closed)
pub fn tokenize(file: &str, src: &str) -> Result<Vec<Token>, Box<Diagnostic>> {
    if src.trim().is_empty() {
        return Ok(vec![Token {
            kind: TokenKind::Eof,
            span: Span::point(file, 1, 1, src.len()),
        }]);
    }

    Err(Box::new(Diagnostic {
        code: "E0100",
        kind: "lexer_unimplemented",
        severity: Severity::Error,
        span: Span {
            file: file.to_string(),
            line: 1,
            col: 1,
            byte_start: 0,
            byte_end: src.len(),
        },
        message_en: "lexer tokenization is not implemented yet (Phase 1 skeleton)".to_string(),
        message_th: "ตัวตัดคำ (lexer) ยังไม่ได้พัฒนาในโครงเริ่มต้น Phase 1".to_string(),
        suggested_edits: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_returns_eof() {
        let tokens = tokenize("empty.vex", "   \n").unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].kind, TokenKind::Eof);
    }

    #[test]
    fn non_empty_input_fails_closed() {
        let err = tokenize("billing.vex", "package billing").unwrap_err();
        assert_eq!(err.code, "E0100");
        assert_eq!(err.severity, Severity::Error);
    }
}
