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

/// คำนวณ `(line, col)` แบบ 1-based ณ ท้ายสตริง UTF-8 โดยนับคอลัมน์ตาม char
fn end_position(src: &str) -> (u32, u32) {
    let mut line: u32 = 1;
    let mut col: u32 = 1;
    for ch in src.chars() {
        if ch == '\n' {
            line = line.saturating_add(1);
            col = 1;
        } else {
            col = col.saturating_add(1);
        }
    }
    (line, col)
}

/// แปลงซอร์สโค้ด UTF-8 เป็นรายการ token (โครงเริ่มต้นแบบ fail-closed)
pub fn tokenize(file: &str, src: &str) -> Result<Vec<Token>, Box<Diagnostic>> {
    if src.trim().is_empty() {
        let (line, col) = end_position(src);
        return Ok(vec![Token {
            kind: TokenKind::Eof,
            span: Span::point(file, line, col, src.len()),
        }]);
    }

    Err(Box::new(Diagnostic {
        code: "E0100",
        kind: "lexer_unimplemented",
        severity: Severity::Error,
        span: Some(Span {
            file: file.to_string(),
            line: 1,
            col: 1,
            byte_start: 0,
            byte_end: src.len(),
        }),
        message_en: "lexer tokenization is not implemented yet (Phase 1 skeleton)".to_string(),
        message_th: "ตัวตัดคำ (lexer) ยังไม่ได้พัฒนาในโครงเริ่มต้น Phase 1".to_string(),
        suggested_edits: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_string_eof_is_line_1_col_1_byte_0() {
        let tokens = tokenize("empty.vex", "").unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].kind, TokenKind::Eof);
        assert_eq!(tokens[0].span, Span::point("empty.vex", 1, 1, 0));
    }

    #[test]
    fn whitespace_with_newline_eof_tracks_line_and_bytes() {
        let tokens = tokenize("empty.vex", "   \n").unwrap();
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].kind, TokenKind::Eof);
        assert_eq!(tokens[0].span, Span::point("empty.vex", 2, 1, 4));
    }

    #[test]
    fn end_position_handles_utf8_thai_chars() {
        let src = "กี้\n  ";
        assert_eq!(end_position(src), (2, 3));
        assert_eq!(src.len(), 12);
    }

    #[test]
    fn non_empty_input_fails_closed() {
        let err = tokenize("billing.vex", "package billing").unwrap_err();
        assert_eq!(err.code, "E0100");
        assert_eq!(err.severity, Severity::Error);
        assert_eq!(
            err.span,
            Some(Span {
                file: "billing.vex".to_string(),
                line: 1,
                col: 1,
                byte_start: 0,
                byte_end: "package billing".len(),
            })
        );
    }
}
