#![forbid(unsafe_code)]
//! Tokenizer ของภาษา Vex ตาม `docs/spec/01-mvp.md` §2
//!
//! รองรับ UTF-8 แท้ (`E0101`), `UAX #31` Thai/Unicode identifiers พร้อม NFC normalization,
//! unit literals (`B`, `KB`, `MB`, `GB`), nestable block comments (`/* ... */`),
//! Go-style Automatic Semicolon Insertion (ASI) และ `@` attribute token

mod token;
mod unicode;

pub use token::{SizeUnit, Token, TokenKind};
pub use unicode::{is_ident_continue, is_ident_start, normalize_nfc};

use token::{KeywordLookup, lookup_keyword, triggers_asi};
use vex_diag::{Diagnostic, Severity, Span};

/// คำนวณ `(line, col)` แบบ 1-based ณ ท้ายสตริง UTF-8 โดยนับคอลัมน์ตาม Unicode scalar (`char`)
fn end_position(src: &str) -> (u32, u32) {
    let mut line: u32 = 1;
    let mut col: u32 = 1;
    let mut chars = src.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            line = line.saturating_add(1);
            col = 1;
        } else if ch == '\n' {
            line = line.saturating_add(1);
            col = 1;
        } else {
            col = col.saturating_add(1);
        }
    }
    (line, col)
}

/// สร้าง `Box<Diagnostic>` ระดับ Error สำหรับข้อผิดพลาดในขั้นตอนตัดคำ
fn lex_error(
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

/// ตรวจสอบความถูกต้องของ UTF-8 และตัดคำ (fail-closed ด้วย `E0101` เมื่อ byte ไม่ใช่ UTF-8)
pub fn tokenize_bytes(file: &str, bytes: &[u8]) -> Result<Vec<Token>, Box<Diagnostic>> {
    match std::str::from_utf8(bytes) {
        Ok(src) => tokenize(file, src),
        Err(err) => {
            let valid_up_to = err.valid_up_to();
            let err_len = err.error_len().unwrap_or(1);
            let (line, col) = match std::str::from_utf8(&bytes[..valid_up_to]) {
                Ok(prefix) => end_position(prefix),
                Err(_) => (1, 1),
            };
            Err(lex_error(
                "E0101",
                "invalid_utf8",
                Span {
                    file: file.to_string(),
                    line,
                    col,
                    byte_start: valid_up_to,
                    byte_end: valid_up_to.saturating_add(err_len),
                },
                format!("invalid UTF-8 byte sequence at offset {valid_up_to}"),
                format!("พบลำดับไบต์ UTF-8 ไม่ถูกต้องที่ตำแหน่งไบต์ {valid_up_to}"),
            ))
        }
    }
}

/// แปลงซอร์สโค้ด UTF-8 เป็นรายการ token พร้อม `TokenKind::Eof` ท้ายสุดเสมอ
pub fn tokenize(file: &str, src: &str) -> Result<Vec<Token>, Box<Diagnostic>> {
    Lexer::new(file, src).run()
}

/// สถานะภายในของตัวตัดคำที่เดินทีละ Unicode scalar (`char`) บนซอร์ส UTF-8
struct Lexer<'a> {
    file: &'a str,
    src: &'a str,
    /// ตำแหน่งไบต์ปัจจุบันใน `src`
    pos: usize,
    /// หมายเลขบรรทัดแบบ 1-based
    line: u32,
    /// หมายเลขคอลัมน์แบบ 1-based (นับเป็นจำนวน `char` ไม่ใช่ byte)
    col: u32,
    /// ความลึกของวงเล็บ `(...)` — ตราบใดที่ > 0 จะไม่แทรก ASI `;`
    paren_depth: usize,
    /// ความลึกของก้ามปู `[...]` — ตราบใดที่ > 0 จะไม่แทรก ASI `;`
    bracket_depth: usize,
    /// token ล่าสุดที่ส่งออก เพื่อใช้ตัดสินใจเรื่อง ASI และกัน `Semi` ซ้ำ
    last_token: Option<TokenKind>,
    tokens: Vec<Token>,
}

impl<'a> Lexer<'a> {
    /// สร้างตัวตัดคำเริ่มต้นที่บรรทัด 1 คอลัมน์ 1 และไบต์ที่ 0
    fn new(file: &'a str, src: &'a str) -> Self {
        Self {
            file,
            src,
            pos: 0,
            line: 1,
            col: 1,
            paren_depth: 0,
            bracket_depth: 0,
            last_token: None,
            tokens: Vec::new(),
        }
    }

    /// ดูอักขระตัวปัจจุบันโดยไม่เลื่อนตำแหน่ง
    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    /// ดูอักขระตัวถัดไปอีก 1 ตัวโดยไม่เลื่อนตำแหน่ง (ใช้แยก `:=`, `+%`, `//`, `/*` ฯลฯ)
    fn peek_second(&self) -> Option<char> {
        let mut iter = self.src[self.pos..].chars();
        let _ = iter.next()?;
        iter.next()
    }

    /// อ่านอักขระตัวปัจจุบันและเลื่อนตำแหน่งไปข้างหน้า (รวม `\r\n` เป็น `\n` บรรทัดเดียว)
    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        if ch == '\r' {
            if self.peek() == Some('\n') {
                self.pos += 1;
            }
            self.line = self.line.saturating_add(1);
            self.col = 1;
            return Some('\n');
        }
        if ch == '\n' {
            self.line = self.line.saturating_add(1);
            self.col = 1;
        } else {
            self.col = self.col.saturating_add(1);
        }
        Some(ch)
    }

    /// สร้าง `Span` จากจุดเริ่มต้นที่จำไว้จนถึงตำแหน่งไบต์ปัจจุบัน
    fn span_from(&self, line: u32, col: u32, byte_start: usize) -> Span {
        Span {
            file: self.file.to_string(),
            line,
            col,
            byte_start,
            byte_end: self.pos,
        }
    }

    /// บันทึก token ลงรายการและอัปเดต `last_token` สำหรับกฎ ASI
    fn push_token(&mut self, kind: TokenKind, span: Span) {
        self.last_token = Some(kind.clone());
        self.tokens.push(Token { kind, span });
    }

    /// แทรก `Semi` เสมือนตามกฎ Go-style ASI เมื่ออยู่นอก `()`/`[]` และ token ก่อนหน้าลงท้ายประโยคได้
    fn maybe_emit_asi(&mut self, line: u32, col: u32, byte_start: usize, byte_end: usize) {
        if self.paren_depth == 0
            && self.bracket_depth == 0
            && self.last_token.as_ref().is_some_and(triggers_asi)
        {
            self.push_token(
                TokenKind::Semi,
                Span {
                    file: self.file.to_string(),
                    line,
                    col,
                    byte_start,
                    byte_end,
                },
            );
        }
    }

    /// วนตัด token ทั้งไฟล์จนถึง `EOF`
    fn run(mut self) -> Result<Vec<Token>, Box<Diagnostic>> {
        while let Some(ch) = self.peek() {
            match ch {
                ' ' | '\t' => {
                    let _ = self.bump();
                }
                '\r' | '\n' => {
                    let start_line = self.line;
                    let start_col = self.col;
                    let start_pos = self.pos;
                    let _ = self.bump();
                    self.maybe_emit_asi(start_line, start_col, start_pos, self.pos);
                }
                '/' if self.peek_second() == Some('/') => {
                    self.skip_line_comment();
                }
                '/' if self.peek_second() == Some('*') => {
                    self.skip_block_comment()?;
                }
                '"' => self.lex_string()?,
                '\'' => self.lex_byte()?,
                c if is_ident_start(c) => self.lex_ident_or_keyword()?,
                c if c.is_ascii_digit() => self.lex_number()?,
                _ => self.lex_symbol()?,
            }
        }

        // ถ้าไฟล์ไม่ว่างและจบด้วย token ที่กระตุ้น ASI ให้แทรก Semi ก่อน EOF
        let eof_span = Span::point(self.file, self.line, self.col, self.pos);
        self.maybe_emit_asi(self.line, self.col, self.pos, self.pos);
        self.push_token(TokenKind::Eof, eof_span);
        Ok(self.tokens)
    }

    /// ข้ามคอมเมนต์บรรทัด `//` โดยไม่กิน `\n` เพื่อให้ลูปหลักนำไปพิจารณา ASI ต่อได้
    fn skip_line_comment(&mut self) {
        while let Some(ch) = self.peek() {
            if ch == '\n' || ch == '\r' {
                break;
            }
            let _ = self.bump();
        }
    }

    /// ข้ามคอมเมนต์แบบบล็อก `/* ... */` ที่ซ้อนชั้นได้ (หากคร่อมบรรทัดใหม่จะพิจารณา ASI หลังปิดบล็อก)
    fn skip_block_comment(&mut self) -> Result<(), Box<Diagnostic>> {
        let start_line = self.line;
        let start_col = self.col;
        let start_pos = self.pos;
        let _ = self.bump(); // '/'
        let _ = self.bump(); // '*'
        let open_span = self.span_from(start_line, start_col, start_pos);

        let mut depth: usize = 1;
        let mut saw_newline = false;
        while depth > 0 {
            match self.peek() {
                None => {
                    return Err(lex_error(
                        "E0102",
                        "unclosed_block_comment",
                        open_span,
                        "unclosed block comment `/*`",
                        "คอมเมนต์แบบบล็อก `/*` ยังไม่ได้ปิด",
                    ));
                }
                Some('/') if self.peek_second() == Some('*') => {
                    let _ = self.bump();
                    let _ = self.bump();
                    depth += 1;
                }
                Some('*') if self.peek_second() == Some('/') => {
                    let _ = self.bump();
                    let _ = self.bump();
                    depth -= 1;
                }
                Some('\n') | Some('\r') => {
                    let _ = self.bump();
                    saw_newline = true;
                }
                Some(_) => {
                    let _ = self.bump();
                }
            }
        }

        if saw_newline {
            self.maybe_emit_asi(self.line, self.col, self.pos, self.pos);
        }
        Ok(())
    }

    /// อ่าน identifier แล้ว normalize เป็น NFC ก่อนเทียบคำสงวน (โดยคง byte span ของซอร์สต้นฉบับไว้)
    fn lex_ident_or_keyword(&mut self) -> Result<(), Box<Diagnostic>> {
        let start_line = self.line;
        let start_col = self.col;
        let start_pos = self.pos;

        let _ = self.bump();
        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) {
                let _ = self.bump();
            } else {
                break;
            }
        }

        let raw = &self.src[start_pos..self.pos];
        let normalized = normalize_nfc(raw);
        let span = self.span_from(start_line, start_col, start_pos);

        match lookup_keyword(&normalized) {
            KeywordLookup::Active(kind) => {
                self.push_token(kind, span);
                Ok(())
            }
            KeywordLookup::Reserved(kw) => Err(lex_error(
                "E0106",
                "reserved_keyword",
                span,
                format!("keyword `{kw}` is reserved for a later phase"),
                format!("คำสงวน `{kw}` ยังไม่เปิดใช้ใน Phase 1"),
            )),
            KeywordLookup::Ident => {
                self.push_token(TokenKind::Ident(normalized), span);
                Ok(())
            }
        }
    }

    /// อ่านตัวเลขฐาน 10 / ฐาน 16 (`0x`) / ฐาน 8 (`0o`) / ฐาน 2 (`0b`), float และ unit literal (`B`/`KB`/`MB`/`GB`)
    fn lex_number(&mut self) -> Result<(), Box<Diagnostic>> {
        let start_line = self.line;
        let start_col = self.col;
        let start_pos = self.pos;

        if self.peek() == Some('0') {
            match self.peek_second() {
                Some('x') => {
                    return self.lex_prefixed_int(16, "hex", start_line, start_col, start_pos);
                }
                Some('o') => {
                    return self.lex_prefixed_int(8, "octal", start_line, start_col, start_pos);
                }
                Some('b') => {
                    return self.lex_prefixed_int(2, "binary", start_line, start_col, start_pos);
                }
                _ => {}
            }
        }

        let mut digits = String::new();
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                digits.push(ch);
                let _ = self.bump();
            } else if ch == '_' {
                let _ = self.bump();
            } else {
                break;
            }
        }

        // Float literal เฉพาะเมื่อ '.' ตามด้วยตัวเลขฐานสิบ (ไม่ชนกับ .field หรือ ...)
        if self.peek() == Some('.') && self.peek_second().is_some_and(|c| c.is_ascii_digit()) {
            let mut float_text = digits;
            float_text.push('.');
            let _ = self.bump(); // '.'
            while let Some(ch) = self.peek() {
                if ch.is_ascii_digit() {
                    float_text.push(ch);
                    let _ = self.bump();
                } else if ch == '_' {
                    let _ = self.bump();
                } else {
                    break;
                }
            }
            if self.peek().is_some_and(is_ident_continue) {
                while self.peek().is_some_and(is_ident_continue) {
                    let _ = self.bump();
                }
                let span = self.span_from(start_line, start_col, start_pos);
                let bad = &self.src[start_pos..self.pos];
                return Err(lex_error(
                    "E0104",
                    "invalid_number_literal",
                    span,
                    format!("invalid numeric suffix in literal `{bad}`"),
                    format!("ส่วนต่อท้ายของตัวเลขไม่ถูกต้องใน `{bad}`"),
                ));
            }
            let span = self.span_from(start_line, start_col, start_pos);
            self.push_token(TokenKind::FloatLit(float_text), span);
            return Ok(());
        }

        // `0755` เป็นฐานแปดใน C แต่ไม่ใช่ใน Vex จึงไม่เดาให้ (`D-038`)
        if digits.len() > 1 && digits.starts_with('0') {
            let decimal = match digits.trim_start_matches('0') {
                "" => "0",
                rest => rest,
            };
            let (mut en, mut th) = (format!("`{decimal}`"), format!("`{decimal}`"));
            if decimal != "0" && decimal.chars().all(|c| c.is_digit(8)) {
                en.push_str(&format!(", or `0o{decimal}` for octal"));
                th.push_str(&format!(" หรือ `0o{decimal}` ถ้าหมายถึงเลขฐานแปด"));
            }
            return Err(lex_error(
                "E0104",
                "leading_zero",
                self.span_from(start_line, start_col, start_pos),
                format!("integer literal cannot start with `0`; write {en}"),
                format!("จำนวนเต็มขึ้นต้นด้วย `0` ไม่ได้ ให้เขียน {th}"),
            ));
        }

        let base = digits.parse::<u64>().map_err(|_| {
            lex_error(
                "E0104",
                "integer_overflow",
                self.span_from(start_line, start_col, start_pos),
                format!(
                    "integer literal `{}` exceeds u64 range",
                    &self.src[start_pos..self.pos]
                ),
                format!(
                    "ค่าจำนวนเต็ม `{}` เกินขอบเขตของ u64",
                    &self.src[start_pos..self.pos]
                ),
            )
        })?;

        // ตรวจ unit suffix: KB, MB, GB, B (หรือ suffix ที่ไม่รู้จัก → E0104)
        if self.peek().is_some_and(is_ident_continue) {
            let suffix_start = self.pos;
            while self.peek().is_some_and(is_ident_continue) {
                let _ = self.bump();
            }
            let suffix = &self.src[suffix_start..self.pos];
            let span = self.span_from(start_line, start_col, start_pos);
            let unit = match suffix {
                "B" => SizeUnit::B,
                "KB" => SizeUnit::Kb,
                "MB" => SizeUnit::Mb,
                "GB" => SizeUnit::Gb,
                _ => {
                    return Err(lex_error(
                        "E0104",
                        "invalid_number_literal",
                        span,
                        format!("invalid unit or numeric suffix `{suffix}`"),
                        format!("หน่วยหรือส่วนต่อท้ายตัวเลข `{suffix}` ไม่ถูกต้อง"),
                    ));
                }
            };
            let value = base.checked_mul(unit.multiplier()).ok_or_else(|| {
                lex_error(
                    "E0104",
                    "integer_overflow",
                    span.clone(),
                    format!("unit literal `{base}{}` exceeds u64 range", unit.as_str()),
                    format!("ค่าหน่วย `{base}{}` เกินขอบเขตของ u64", unit.as_str()),
                )
            })?;
            self.push_token(TokenKind::UnitLit { value, unit }, span);
            return Ok(());
        }

        let span = self.span_from(start_line, start_col, start_pos);
        self.push_token(TokenKind::IntLit(base), span);
        Ok(())
    }

    /// อ่านจำนวนเต็มที่มี prefix ฐาน 16, ฐาน 8 หรือฐาน 2 พร้อมเช็ก digit ว่าง, suffix ผิด และ u64 overflow
    fn lex_prefixed_int(
        &mut self,
        radix: u32,
        label: &str,
        start_line: u32,
        start_col: u32,
        start_pos: usize,
    ) -> Result<(), Box<Diagnostic>> {
        let _ = self.bump(); // '0'
        let _ = self.bump(); // 'x' / 'o' / 'b'
        let mut digits = String::new();
        while let Some(ch) = self.peek() {
            if ch == '_' {
                let _ = self.bump();
            } else if ch.is_digit(radix) {
                digits.push(ch);
                let _ = self.bump();
            } else {
                break;
            }
        }

        if self.peek().is_some_and(is_ident_continue) {
            while self.peek().is_some_and(is_ident_continue) {
                let _ = self.bump();
            }
            let span = self.span_from(start_line, start_col, start_pos);
            let raw = &self.src[start_pos..self.pos];
            return Err(lex_error(
                "E0104",
                "invalid_number_literal",
                span,
                format!("invalid {label} literal `{raw}`"),
                format!("ค่าเลขฐาน {label} `{raw}` ไม่ถูกต้อง"),
            ));
        }

        let span = self.span_from(start_line, start_col, start_pos);
        if digits.is_empty() {
            let raw = &self.src[start_pos..self.pos];
            return Err(lex_error(
                "E0104",
                "invalid_number_literal",
                span,
                format!("empty {label} literal `{raw}`"),
                format!("ค่าเลขฐาน {label} `{raw}` ไม่มีตัวเลข"),
            ));
        }

        let value = u64::from_str_radix(&digits, radix).map_err(|_| {
            lex_error(
                "E0104",
                "integer_overflow",
                span.clone(),
                format!(
                    "integer literal `{}` exceeds u64 range",
                    &self.src[start_pos..self.pos]
                ),
                format!(
                    "ค่าจำนวนเต็ม `{}` เกินขอบเขตของ u64",
                    &self.src[start_pos..self.pos]
                ),
            )
        })?;
        self.push_token(TokenKind::IntLit(value), span);
        Ok(())
    }

    /// อ่านไบต์เดียว `'a'` (ASCII หนึ่งตัวหรือ escape) เป็นค่าชนิด `u8` (`D-038`)
    fn lex_byte(&mut self) -> Result<(), Box<Diagnostic>> {
        let start_line = self.line;
        let start_col = self.col;
        let start_pos = self.pos;
        let _ = self.bump(); // เครื่องหมาย `'` เปิด

        // อ่านให้ถึงเครื่องหมายปิดก่อน เพื่อให้ span ของ error คลุมทั้ง literal
        let body_pos = self.pos;
        loop {
            match self.peek() {
                None | Some('\n' | '\r') => {
                    return Err(lex_error(
                        "E0103",
                        "unclosed_byte_literal",
                        self.span_from(start_line, start_col, start_pos),
                        "unclosed byte literal; write one ASCII character as `'a'`",
                        "ไบต์ยังไม่ถูกปิดด้วย `'` ให้เขียนอักขระ ASCII หนึ่งตัว เช่น `'a'`",
                    ));
                }
                Some('\'') => break,
                Some('\\') => {
                    let _ = self.bump();
                    // ตัวที่ตามหลัง `\` ไม่ใช่เครื่องหมายปิด แต่ห้ามข้ามบรรทัด
                    if !matches!(self.peek(), None | Some('\n' | '\r')) {
                        let _ = self.bump();
                    }
                }
                Some(_) => {
                    let _ = self.bump();
                }
            }
        }
        let body = &self.src[body_pos..self.pos];
        let _ = self.bump(); // เครื่องหมาย `'` ปิด
        let span = self.span_from(start_line, start_col, start_pos);

        let value = match body.as_bytes() {
            [b'\\', b'n'] => Some(b'\n'),
            [b'\\', b'r'] => Some(b'\r'),
            [b'\\', b't'] => Some(b'\t'),
            [b'\\', b'0'] => Some(0),
            [b'\\', c @ (b'\\' | b'\'')] => Some(*c),
            [b'\\', b'x', hex @ ..] if hex.len() == 2 && hex.iter().all(u8::is_ascii_hexdigit) => {
                u8::from_str_radix(&body[2..], 16).ok()
            }
            [c] if c.is_ascii() && *c != b'\\' => Some(*c),
            _ => None,
        };
        if let Some(byte) = value {
            self.push_token(TokenKind::ByteLit(byte), span);
            return Ok(());
        }
        let (en, th) = if body.is_empty() {
            (
                "empty byte literal; write one ASCII character as `'a'`".to_string(),
                "ไบต์ว่างเปล่า ให้เขียนอักขระ ASCII หนึ่งตัว เช่น `'a'`".to_string(),
            )
        } else if body.starts_with('\\') {
            (
                format!(
                    "invalid byte escape `{body}`; use `\\n`, `\\r`, `\\t`, `\\0`, `\\\\`, `\\'` or `\\xNN`"
                ),
                format!(
                    "ไม่รู้จัก escape `{body}` ของไบต์ ใช้ได้เฉพาะ `\\n`, `\\r`, `\\t`, `\\0`, `\\\\`, `\\'` และ `\\xNN`"
                ),
            )
        } else {
            (
                format!(
                    "`'{body}'` is {} bytes, but `'...'` holds exactly one; use the `str` literal `\"{body}\"`",
                    body.len()
                ),
                format!(
                    "`'{body}'` ยาว {} ไบต์ แต่ `'...'` เก็บได้ไบต์เดียว ให้ใช้ข้อความ `\"{body}\"`",
                    body.len()
                ),
            )
        };
        Err(lex_error("E0103", "invalid_byte_literal", span, en, th))
    }

    /// อ่านสตริง `"..."` พร้อม escape sequences และปฏิเสธการขึ้นบรรทัดใหม่ดิบในสตริง
    fn lex_string(&mut self) -> Result<(), Box<Diagnostic>> {
        let start_line = self.line;
        let start_col = self.col;
        let start_pos = self.pos;
        let _ = self.bump(); // เครื่องหมาย '"' เปิดสตริง

        let mut value = String::new();
        loop {
            match self.peek() {
                None => {
                    return Err(lex_error(
                        "E0103",
                        "unclosed_string_literal",
                        self.span_from(start_line, start_col, start_pos),
                        "unclosed string literal",
                        "สตริงยังไม่ถูกปิดด้วยเครื่องหมาย `\"`",
                    ));
                }
                Some('\n') | Some('\r') => {
                    return Err(lex_error(
                        "E0103",
                        "invalid_string_literal",
                        self.span_from(start_line, start_col, start_pos),
                        "raw newline is not allowed inside string literal",
                        "ไม่อนุญาตให้ขึ้นบรรทัดใหม่ดิบภายในสตริง",
                    ));
                }
                Some('"') => {
                    let _ = self.bump();
                    let span = self.span_from(start_line, start_col, start_pos);
                    self.push_token(TokenKind::StrLit(value), span);
                    return Ok(());
                }
                Some('\\') => {
                    let esc_line = self.line;
                    let esc_col = self.col;
                    let esc_pos = self.pos;
                    let _ = self.bump(); // '\\'
                    let Some(esc) = self.bump() else {
                        return Err(lex_error(
                            "E0103",
                            "unclosed_string_literal",
                            self.span_from(start_line, start_col, start_pos),
                            "unclosed string escape sequence",
                            "escape sequence ท้ายสตริงไม่สมบูรณ์",
                        ));
                    };
                    match esc {
                        'n' => value.push('\n'),
                        'r' => value.push('\r'),
                        't' => value.push('\t'),
                        '\\' => value.push('\\'),
                        '"' => value.push('"'),
                        '0' => value.push('\0'),
                        'u' => {
                            let ch = self.lex_unicode_escape(esc_line, esc_col, esc_pos)?;
                            value.push(ch);
                        }
                        other => {
                            return Err(lex_error(
                                "E0103",
                                "invalid_string_escape",
                                self.span_from(esc_line, esc_col, esc_pos),
                                format!("unknown escape sequence `\\{other}`"),
                                format!("ไม่รู้จัก escape sequence `\\{other}`"),
                            ));
                        }
                    }
                }
                Some(_) => {
                    if let Some(ch) = self.bump() {
                        value.push(ch);
                    }
                }
            }
        }
    }

    /// อ่าน escape `\u{X..XXXXXX}` และตรวจให้เป็น Unicode scalar value ที่ถูกต้อง (ห้าม surrogate)
    fn lex_unicode_escape(
        &mut self,
        esc_line: u32,
        esc_col: u32,
        esc_pos: usize,
    ) -> Result<char, Box<Diagnostic>> {
        if self.peek() != Some('{') {
            return Err(lex_error(
                "E0103",
                "invalid_string_escape",
                self.span_from(esc_line, esc_col, esc_pos),
                "expected `{` after `\\u`",
                "ต้องมี `{` ตามหลัง `\\u`",
            ));
        }
        let _ = self.bump(); // '{'
        let mut hex = String::new();
        while let Some(ch) = self.peek() {
            if ch == '}' {
                break;
            }
            if !ch.is_ascii_hexdigit() {
                let _ = self.bump();
                return Err(lex_error(
                    "E0103",
                    "invalid_string_escape",
                    self.span_from(esc_line, esc_col, esc_pos),
                    format!("invalid hex digit `{ch}` in `\\u{{...}}` escape"),
                    format!("พบตัวอักษรที่ไม่ใช่เลขฐานสิบหก `{ch}` ใน `\\u{{...}}`"),
                ));
            }
            hex.push(ch);
            let _ = self.bump();
        }
        if self.peek() != Some('}') {
            return Err(lex_error(
                "E0103",
                "invalid_string_escape",
                self.span_from(esc_line, esc_col, esc_pos),
                "unclosed `\\u{...}` escape sequence",
                "ยังไม่ได้ปิด `}` ใน escape sequence `\\u{...}`",
            ));
        }
        let _ = self.bump(); // '}'
        if hex.is_empty() || hex.len() > 6 {
            return Err(lex_error(
                "E0103",
                "invalid_string_escape",
                self.span_from(esc_line, esc_col, esc_pos),
                "`\\u{...}` escape must contain 1 to 6 hex digits",
                "`\\u{...}` ต้องมีเลขฐานสิบหก 1 ถึง 6 หลัก",
            ));
        }
        let cp = u32::from_str_radix(&hex, 16).map_err(|_| {
            lex_error(
                "E0103",
                "invalid_string_escape",
                self.span_from(esc_line, esc_col, esc_pos),
                format!("invalid unicode code point `\\u{{{hex}}}`"),
                format!("รหัส Unicode `\\u{{{hex}}}` ไม่ถูกต้อง"),
            )
        })?;
        char::from_u32(cp).ok_or_else(|| {
            lex_error(
                "E0103",
                "invalid_string_escape",
                self.span_from(esc_line, esc_col, esc_pos),
                format!("`\\u{{{hex}}}` is not a valid Unicode scalar value"),
                format!("`\\u{{{hex}}}` ไม่ใช่ Unicode scalar value ที่ถูกต้อง"),
            )
        })
    }

    /// อ่านตัวดำเนินการและเครื่องหมายวรรคตอน (ตรวจแบบยาวก่อน: 3 ตัว → 2 ตัว → 1 ตัว)
    fn lex_symbol(&mut self) -> Result<(), Box<Diagnostic>> {
        let start_line = self.line;
        let start_col = self.col;
        let start_pos = self.pos;
        let ch = match self.peek() {
            Some(c) => c,
            None => return Ok(()),
        };
        let next = self.peek_second();

        // เครื่องหมายวรรคตอน 3 ตัวอักษร: ...
        if ch == '.' && self.src[self.pos..].starts_with("...") {
            let _ = self.bump();
            let _ = self.bump();
            let _ = self.bump();
            self.push_token(
                TokenKind::Ellipsis,
                self.span_from(start_line, start_col, start_pos),
            );
            return Ok(());
        }

        // ตัวดำเนินการที่ตามด้วย `=` (ต้องดูก่อน เพราะ `<<=` ขึ้นต้นด้วย `<<`)
        const OP_EQ: [(&str, TokenKind); 13] = [
            ("<<=", TokenKind::Shl),
            (">>=", TokenKind::Shr),
            ("+%=", TokenKind::PlusPercent),
            ("-%=", TokenKind::MinusPercent),
            ("*%=", TokenKind::StarPercent),
            ("+=", TokenKind::Plus),
            ("-=", TokenKind::Minus),
            ("*=", TokenKind::Star),
            ("/=", TokenKind::Slash),
            ("%=", TokenKind::Percent),
            ("&=", TokenKind::Amp),
            ("|=", TokenKind::Pipe),
            ("^=", TokenKind::Caret),
        ];
        let rest = &self.src[self.pos..];
        if let Some((text, op)) = OP_EQ.into_iter().find(|(t, _)| rest.starts_with(t)) {
            for _ in 0..text.len() {
                let _ = self.bump();
            }
            self.push_token(
                TokenKind::OpEq(Box::new(op)),
                self.span_from(start_line, start_col, start_pos),
            );
            return Ok(());
        }

        // ตัวดำเนินการ 2 ตัวอักษร
        let two = match (ch, next) {
            (':', Some('=')) => Some(TokenKind::ColonEq),
            ('=', Some('=')) => Some(TokenKind::EqEq),
            ('!', Some('=')) => Some(TokenKind::BangEq),
            ('<', Some('=')) => Some(TokenKind::LtEq),
            ('>', Some('=')) => Some(TokenKind::GtEq),
            ('&', Some('&')) => Some(TokenKind::AmpAmp),
            ('|', Some('|')) => Some(TokenKind::PipePipe),
            ('+', Some('%')) => Some(TokenKind::PlusPercent),
            ('-', Some('%')) => Some(TokenKind::MinusPercent),
            ('*', Some('%')) => Some(TokenKind::StarPercent),
            ('<', Some('<')) => Some(TokenKind::Shl),
            ('>', Some('>')) => Some(TokenKind::Shr),
            _ => None,
        };
        if let Some(kind) = two {
            let _ = self.bump();
            let _ = self.bump();
            self.push_token(kind, self.span_from(start_line, start_col, start_pos));
            return Ok(());
        }

        // ตัวดำเนินการและเครื่องหมายวรรคตอน 1 ตัวอักษร
        let one = match ch {
            '+' => Some(TokenKind::Plus),
            '-' => Some(TokenKind::Minus),
            '*' => Some(TokenKind::Star),
            '/' => Some(TokenKind::Slash),
            '%' => Some(TokenKind::Percent),
            '=' => Some(TokenKind::Eq),
            '!' => Some(TokenKind::Bang),
            '<' => Some(TokenKind::Lt),
            '>' => Some(TokenKind::Gt),
            '&' => Some(TokenKind::Amp),
            '|' => Some(TokenKind::Pipe),
            '^' => Some(TokenKind::Caret),
            '~' => Some(TokenKind::Tilde),
            '(' => {
                self.paren_depth += 1;
                Some(TokenKind::LParen)
            }
            ')' => {
                self.paren_depth = self.paren_depth.saturating_sub(1);
                Some(TokenKind::RParen)
            }
            '{' => Some(TokenKind::LBrace),
            '}' => Some(TokenKind::RBrace),
            '[' => {
                self.bracket_depth += 1;
                Some(TokenKind::LBracket)
            }
            ']' => {
                self.bracket_depth = self.bracket_depth.saturating_sub(1);
                Some(TokenKind::RBracket)
            }
            ',' => Some(TokenKind::Comma),
            '.' => Some(TokenKind::Dot),
            ':' => Some(TokenKind::Colon),
            ';' => Some(TokenKind::Semi),
            '@' => Some(TokenKind::At),
            '?' => Some(TokenKind::Question),
            _ => None,
        };

        let _ = self.bump();
        let span = self.span_from(start_line, start_col, start_pos);
        if let Some(kind) = one {
            self.push_token(kind, span);
            Ok(())
        } else {
            Err(lex_error(
                "E0105",
                "unexpected_character",
                span,
                format!("unexpected character `{ch}`"),
                format!("พบอักขระที่ไม่คาดคิด `{ch}`"),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        tokenize("test.vex", src)
            .unwrap()
            .into_iter()
            .map(|t| t.kind)
            .collect()
    }

    #[test]
    fn empty_and_whitespace_eof_spans() {
        let t1 = tokenize("empty.vex", "").unwrap();
        assert_eq!(t1.len(), 1);
        assert_eq!(t1[0].kind, TokenKind::Eof);
        assert_eq!(t1[0].span, Span::point("empty.vex", 1, 1, 0));

        let t2 = tokenize("empty.vex", "   \n").unwrap();
        assert_eq!(t2.len(), 1);
        assert_eq!(t2[0].kind, TokenKind::Eof);
        assert_eq!(t2[0].span, Span::point("empty.vex", 2, 1, 4));

        let t3 = tokenize("empty.vex", "  \r\n\t").unwrap();
        assert_eq!(t3.len(), 1);
        assert_eq!(t3[0].span, Span::point("empty.vex", 2, 2, 5));
    }

    #[test]
    fn end_position_handles_utf8_thai_chars() {
        let src = "กี้\n  ";
        assert_eq!(end_position(src), (2, 3));
        assert_eq!(src.len(), 12);
    }

    #[test]
    fn tokenize_bytes_rejects_invalid_utf8_with_exact_span() {
        let bytes = b"ab\n\xffcd";
        let err = tokenize_bytes("bad.vex", bytes).unwrap_err();
        assert_eq!(err.code, "E0101");
        assert_eq!(
            err.span,
            Some(Span {
                file: "bad.vex".to_string(),
                line: 2,
                col: 1,
                byte_start: 3,
                byte_end: 4,
            })
        );
    }

    #[test]
    fn all_active_keywords_and_reserved_rejection() {
        let kw_src = "package pub func type struct var if else for break continue return true false unsafe extern dbg";
        assert_eq!(
            kinds(kw_src),
            vec![
                TokenKind::KwPackage,
                TokenKind::KwPub,
                TokenKind::KwFunc,
                TokenKind::KwType,
                TokenKind::KwStruct,
                TokenKind::KwVar,
                TokenKind::KwIf,
                TokenKind::KwElse,
                TokenKind::KwFor,
                TokenKind::KwBreak,
                TokenKind::KwContinue,
                TokenKind::KwReturn,
                TokenKind::KwTrue,
                TokenKind::KwFalse,
                TokenKind::KwUnsafe,
                TokenKind::KwExtern,
                TokenKind::KwDbg,
                TokenKind::Eof,
            ]
        );

        assert_eq!(
            kinds("use import enum match"),
            vec![
                TokenKind::KwUse,
                TokenKind::KwImport,
                TokenKind::KwEnum,
                TokenKind::KwMatch,
                TokenKind::Eof
            ]
        );
        for reserved in ["interface", "switch", "case", "default", "range"] {
            let err = tokenize("res.vex", reserved).unwrap_err();
            assert_eq!(err.code, "E0106", "expected E0106 for `{reserved}`");
        }

        // คำสงวนที่เลื่อนสถานะเป็น active ใน Phase 2 (`docs/spec/02-safety.md` §2.1)
        assert_eq!(
            kinds("inout move defer"),
            vec![
                TokenKind::KwInout,
                TokenKind::KwMove,
                TokenKind::KwDefer,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn question_mark_tokenizes_and_triggers_asi() {
        assert_eq!(
            kinds("x := f()?\ny"),
            vec![
                TokenKind::Ident("x".to_string()),
                TokenKind::ColonEq,
                TokenKind::Ident("f".to_string()),
                TokenKind::LParen,
                TokenKind::RParen,
                TokenKind::Question,
                TokenKind::Semi,
                TokenKind::Ident("y".to_string()),
                TokenKind::Semi,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn thai_identifiers_nfc_and_original_span() {
        let non_nfc = "ป\u{0E48}\u{0E38}"; // 9 bytes
        let tokens = tokenize("th.vex", non_nfc).unwrap();
        assert_eq!(
            tokens[0].kind,
            TokenKind::Ident("ป\u{0E38}\u{0E48}".to_string())
        );
        assert_eq!(
            tokens[0].span,
            Span {
                file: "th.vex".to_string(),
                line: 1,
                col: 1,
                byte_start: 0,
                byte_end: non_nfc.len(),
            }
        );

        assert_eq!(
            kinds("ผู้ใช้ คำนวณยอดสุทธิ กี้ รายการ๑"),
            vec![
                TokenKind::Ident("ผู้ใช้".to_string()),
                TokenKind::Ident("คำนวณยอดสุทธิ".to_string()),
                TokenKind::Ident("กี้".to_string()),
                TokenKind::Ident("รายการ๑".to_string()),
                TokenKind::Semi,
                TokenKind::Eof,
            ]
        );

        // ฿ และเลขไทยนำหน้าต้องไม่ผ่านเป็น identifier
        assert_eq!(tokenize("th.vex", "฿100").unwrap_err().code, "E0105");
        assert_eq!(tokenize("th.vex", "๑abc").unwrap_err().code, "E0105");
    }

    #[test]
    fn numbers_floats_and_unit_literals() {
        assert_eq!(
            kinds("0 1_000 0xFF 0b1010 3.14 8B 64KB 4MB 1GB"),
            vec![
                TokenKind::IntLit(0),
                TokenKind::IntLit(1000),
                TokenKind::IntLit(0xFF),
                TokenKind::IntLit(0b1010),
                TokenKind::FloatLit("3.14".to_string()),
                TokenKind::UnitLit {
                    value: 8,
                    unit: SizeUnit::B,
                },
                TokenKind::UnitLit {
                    value: 65536,
                    unit: SizeUnit::Kb,
                },
                TokenKind::UnitLit {
                    value: 4 * 1024 * 1024,
                    unit: SizeUnit::Mb,
                },
                TokenKind::UnitLit {
                    value: 1024 * 1024 * 1024,
                    unit: SizeUnit::Gb,
                },
                TokenKind::Semi,
                TokenKind::Eof,
            ]
        );

        // ตรวจเคส overflow และ suffix ตัวเลขที่ไม่ถูกต้อง
        assert_eq!(
            tokenize("n.vex", "99999999999999999999999")
                .unwrap_err()
                .code,
            "E0104"
        );
        assert_eq!(
            tokenize("n.vex", "18446744073709551615KB")
                .unwrap_err()
                .code,
            "E0104"
        );
        assert_eq!(tokenize("n.vex", "0x").unwrap_err().code, "E0104");
        assert_eq!(tokenize("n.vex", "0b").unwrap_err().code, "E0104");
        assert_eq!(tokenize("n.vex", "123abc").unwrap_err().code, "E0104");
        assert_eq!(tokenize("n.vex", "64KBx").unwrap_err().code, "E0104");
    }

    #[test]
    fn strings_and_escapes() {
        assert_eq!(
            kinds(r#""กาแฟ" "a\nb\tc\\d\"e\0\u{0E01}""#),
            vec![
                TokenKind::StrLit("กาแฟ".to_string()),
                TokenKind::StrLit("a\nb\tc\\d\"e\0ก".to_string()),
                TokenKind::Semi,
                TokenKind::Eof,
            ]
        );

        assert_eq!(tokenize("s.vex", "\"unclosed").unwrap_err().code, "E0103");
        assert_eq!(
            tokenize("s.vex", "\"line1\nline2\"").unwrap_err().code,
            "E0103"
        );
        assert_eq!(
            tokenize("s.vex", r#""\u{D800}""#).unwrap_err().code,
            "E0103"
        );
        assert_eq!(tokenize("s.vex", r#""\u{}"#).unwrap_err().code, "E0103");
        assert_eq!(tokenize("s.vex", r#""\q""#).unwrap_err().code, "E0103");
    }

    #[test]
    fn comments_nestable_and_asi() {
        let src = "x := 1 // line comment\ny := /* outer /* inner */ end */ 2\n";
        assert_eq!(
            kinds(src),
            vec![
                TokenKind::Ident("x".to_string()),
                TokenKind::ColonEq,
                TokenKind::IntLit(1),
                TokenKind::Semi,
                TokenKind::Ident("y".to_string()),
                TokenKind::ColonEq,
                TokenKind::IntLit(2),
                TokenKind::Semi,
                TokenKind::Eof,
            ]
        );

        let err = tokenize("c.vex", "/* outer /* inner */").unwrap_err();
        assert_eq!(err.code, "E0102");
        assert_eq!(
            err.span,
            Some(Span {
                file: "c.vex".to_string(),
                line: 1,
                col: 1,
                byte_start: 0,
                byte_end: 2,
            })
        );
    }

    #[test]
    fn operators_and_punctuation() {
        let src = "+ - * / % = ! < > & | ^ ~ ( ) { } [ ] , . : ; @ := == != <= >= && || +% -% *% << >> ...";
        assert_eq!(
            kinds(src),
            vec![
                TokenKind::Plus,
                TokenKind::Minus,
                TokenKind::Star,
                TokenKind::Slash,
                TokenKind::Percent,
                TokenKind::Eq,
                TokenKind::Bang,
                TokenKind::Lt,
                TokenKind::Gt,
                TokenKind::Amp,
                TokenKind::Pipe,
                TokenKind::Caret,
                TokenKind::Tilde,
                TokenKind::LParen,
                TokenKind::RParen,
                TokenKind::LBrace,
                TokenKind::RBrace,
                TokenKind::LBracket,
                TokenKind::RBracket,
                TokenKind::Comma,
                TokenKind::Dot,
                TokenKind::Colon,
                TokenKind::Semi,
                TokenKind::At,
                TokenKind::ColonEq,
                TokenKind::EqEq,
                TokenKind::BangEq,
                TokenKind::LtEq,
                TokenKind::GtEq,
                TokenKind::AmpAmp,
                TokenKind::PipePipe,
                TokenKind::PlusPercent,
                TokenKind::MinusPercent,
                TokenKind::StarPercent,
                TokenKind::Shl,
                TokenKind::Shr,
                TokenKind::Ellipsis,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn asi_rules_match_go_style() {
        // ไม่แทรก Semi หลัง +, =, , หรือภายใน (...) / [...]
        let src = "x := (1 +\n2)\ny := a +\nb\nreturn x\n";
        assert_eq!(
            kinds(src),
            vec![
                TokenKind::Ident("x".to_string()),
                TokenKind::ColonEq,
                TokenKind::LParen,
                TokenKind::IntLit(1),
                TokenKind::Plus,
                TokenKind::IntLit(2),
                TokenKind::RParen,
                TokenKind::Semi,
                TokenKind::Ident("y".to_string()),
                TokenKind::ColonEq,
                TokenKind::Ident("a".to_string()),
                TokenKind::Plus,
                TokenKind::Ident("b".to_string()),
                TokenKind::Semi,
                TokenKind::KwReturn,
                TokenKind::Ident("x".to_string()),
                TokenKind::Semi,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_realistic_phase1_program() {
        let src = r#"package main

extern "C" {
    func puts(s *const u8) i32
}

pub type ผู้ใช้ struct {
    ชื่อ str
    คะแนน u64
}

pub func main() {
    a := 10
    b := dbg(a +% 5)
    unsafe {
        puts("สวัสดี")
    }
    return
}
"#;
        let tokens = tokenize("main.vex", src).unwrap();
        assert_eq!(tokens.first().map(|t| &t.kind), Some(&TokenKind::KwPackage));
        assert_eq!(tokens.last().map(|t| &t.kind), Some(&TokenKind::Eof));
        assert!(
            tokens
                .iter()
                .any(|t| t.kind == TokenKind::Ident("ผู้ใช้".to_string()))
        );
        assert!(tokens.iter().any(|t| t.kind == TokenKind::PlusPercent));
        assert!(
            tokens
                .iter()
                .any(|t| t.kind == TokenKind::StrLit("สวัสดี".to_string()))
        );
    }

    #[test]
    fn spawn_is_keyword_and_scope_stays_ident() {
        let tokens = tokenize("conc.vex", "@scope { t := spawn work(scope) }").unwrap();
        assert!(tokens.iter().any(|t| t.kind == TokenKind::KwSpawn));
        assert_eq!(
            tokens
                .iter()
                .filter(|t| t.kind == TokenKind::Ident("scope".to_string()))
                .count(),
            2
        );
    }
}
