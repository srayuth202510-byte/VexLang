#![forbid(unsafe_code)]
//! Zero-config canonical formatter สำหรับภาษา Vex (`D-020`)
//!
//! ทำงานแบบ fail-closed: ผ่าน `vex_lexer::tokenize_bytes` และ `vex_parser::parse` ก่อนเสมอ
//! รักษา comment (`//`, `/* ... */`) และ string/identifier/literal ดิบครบทุกตัวอักษร
//! และต้อง idempotent (`format(format(x)) == format(x)`)

use vex_diag::Diagnostic;
use vex_lexer::{Token, TokenKind, tokenize_bytes};
use vex_parser::parse;

/// ชิ้นส่วนในช่องว่างระหว่าง token ที่ต้องคงไว้ระหว่างจัดรูปแบบ
#[derive(Debug, Clone)]
enum GapItem<'a> {
    Newline,
    LineComment(&'a str),
    BlockComment(&'a str),
}

/// token จริง (ไม่รวม `Eof` และ ASI semicolon เสมือน) พร้อมข้อความดิบและตำแหน่งไบต์
#[derive(Debug, Clone)]
struct RealToken<'a> {
    kind: TokenKind,
    raw: &'a str,
    byte_start: usize,
    byte_end: usize,
}

/// แยกช่องว่างระหว่างสอง token ออกเป็น newline, line comment และ nested block comment
fn scan_gap(gap: &str) -> Vec<GapItem<'_>> {
    let mut items = Vec::new();
    let bytes = gap.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' => i += 1,
            b'\r' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    i += 2;
                } else {
                    i += 1;
                }
                items.push(GapItem::Newline);
            }
            b'\n' => {
                i += 1;
                items.push(GapItem::Newline);
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                let start = i;
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                items.push(GapItem::LineComment(gap[start..i].trim_end()));
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                let start = i;
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                items.push(GapItem::BlockComment(&gap[start..i]));
            }
            _ => i += 1,
        }
    }
    items
}

/// คืน `true` เมื่อเป็น token ที่มีอยู่ในไฟล์จริง (ตัด `Eof` และ ASI semicolon ที่ lexer แทรกเอง)
fn is_real_token(tok: &Token, src: &str) -> bool {
    match tok.kind {
        TokenKind::Eof => false,
        TokenKind::Semi => {
            tok.span.byte_start < tok.span.byte_end
                && src.get(tok.span.byte_start..tok.span.byte_end) == Some(";")
        }
        _ => true,
    }
}

/// ตรวจว่าเป็นตัวดำเนินการแบบ binary หรือ assignment ที่ต้องเว้นวรรคทั้งสองด้าน
fn is_binary_op(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::ColonEq
            | TokenKind::Eq
            | TokenKind::EqEq
            | TokenKind::BangEq
            | TokenKind::Lt
            | TokenKind::LtEq
            | TokenKind::Gt
            | TokenKind::GtEq
            | TokenKind::Plus
            | TokenKind::PlusPercent
            | TokenKind::MinusPercent
            | TokenKind::StarPercent
            | TokenKind::Slash
            | TokenKind::Percent
            | TokenKind::AmpAmp
            | TokenKind::PipePipe
            | TokenKind::Pipe
            | TokenKind::Caret
            | TokenKind::Shl
            | TokenKind::Shr
            | TokenKind::OpEq(_)
    )
}

/// ตรวจว่า token ก่อนหน้าทำให้เครื่องหมาย `+`/`-`/`*`/`&` ถัดไปเป็น unary operator หรือไม่
fn is_unary_prev(kind: &TokenKind) -> bool {
    is_binary_op(kind)
        || matches!(
            kind,
            TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::Comma
                | TokenKind::Colon
                | TokenKind::Semi
                | TokenKind::Minus
                | TokenKind::Plus
                | TokenKind::Star
                | TokenKind::Amp
                | TokenKind::Bang
                | TokenKind::Tilde
                | TokenKind::KwReturn
                | TokenKind::KwIf
                | TokenKind::KwFor
                | TokenKind::KwVar
                | TokenKind::KwInout
                | TokenKind::KwMove
                | TokenKind::KwDefer
                | TokenKind::KwUnsafe
                | TokenKind::KwElse
                | TokenKind::KwSpawn
        )
}

/// ตรวจว่าเป็น identifier `const` หรือ `mut` สำหรับแยก `*const T` / `*mut T` ออกจากการคูณ
fn is_pointer_qualifier(tok: Option<&RealToken<'_>>) -> bool {
    matches!(
        tok.map(|t| &t.kind),
        Some(TokenKind::Ident(s)) if s == "const" || s == "mut"
    )
}

/// ตรวจว่าเป็น token ประเภทคำหรือ literal ที่ต้องคั่นด้วยช่องว่างเมื่ออยู่ติดกัน
fn is_word_like(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::KwPackage
            | TokenKind::KwPub
            | TokenKind::KwFunc
            | TokenKind::KwType
            | TokenKind::KwStruct
            | TokenKind::KwVar
            | TokenKind::KwIf
            | TokenKind::KwElse
            | TokenKind::KwFor
            | TokenKind::KwBreak
            | TokenKind::KwContinue
            | TokenKind::KwReturn
            | TokenKind::KwTrue
            | TokenKind::KwFalse
            | TokenKind::KwUnsafe
            | TokenKind::KwExtern
            | TokenKind::KwDbg
            | TokenKind::KwInout
            | TokenKind::KwMove
            | TokenKind::KwDefer
            | TokenKind::KwUse
            | TokenKind::KwEnum
            | TokenKind::KwMatch
            | TokenKind::KwSpawn
            | TokenKind::Ident(_)
            | TokenKind::IntLit(_)
            | TokenKind::UnitLit { .. }
            | TokenKind::FloatLit(_)
            | TokenKind::StrLit(_)
            | TokenKind::ByteLit(_)
            | TokenKind::Ellipsis
    )
}

/// ตรวจว่าเป็นคำสำคัญของ dev contract (`requires` / `ensures`)
fn is_contract_kw(kind: &TokenKind) -> bool {
    matches!(kind, TokenKind::Ident(s) if s == "requires" || s == "ensures")
}

/// ข้อมูลบริบทของ token คู่ติดกันสำหรับตัดสินใจการเว้นวรรคในบรรทัดเดียวกัน
struct SpaceCtx<'a> {
    prev: Option<&'a RealToken<'a>>,
    prev_was_unary: bool,
    prev_was_slice_close: bool,
    curr: &'a RealToken<'a>,
    next: Option<&'a RealToken<'a>>,
    curr_is_unary: bool,
    curr_is_ptr_star: bool,
    curr_is_slice_open: bool,
    in_inline_brace: bool,
    prev_is_range_colon: bool,
}

/// ตัดสินใจว่าต้องแทรกช่องว่าง 1 ช่องก่อน `ctx.curr` หรือไม่ตามกฎการจัดรูปแบบ canonical
fn needs_space_before(ctx: &SpaceCtx<'_>) -> bool {
    let SpaceCtx {
        prev,
        prev_was_unary,
        prev_was_slice_close,
        curr,
        next,
        curr_is_unary,
        curr_is_ptr_star,
        curr_is_slice_open,
        in_inline_brace,
        prev_is_range_colon,
    } = *ctx;
    let Some(p) = prev else {
        return false;
    };

    // หลัง unary operator / `@` / `.` / `:` ของช่วง `x[a:b]` ไม่เว้นวรรค
    if prev_was_unary || prev_is_range_colon || matches!(p.kind, TokenKind::At | TokenKind::Dot) {
        return false;
    }

    // ก่อน `.` `,` `:` `;` `?` `)` `]` ไม่เว้นวรรค
    if matches!(
        curr.kind,
        TokenKind::Dot
            | TokenKind::Comma
            | TokenKind::Colon
            | TokenKind::Semi
            | TokenKind::Question
            | TokenKind::RParen
            | TokenKind::RBracket
    ) {
        return false;
    }

    // หลัง `(` `[` ไม่เว้นวรรค
    if matches!(p.kind, TokenKind::LParen | TokenKind::LBracket) {
        return false;
    }

    // หลัง `]` ของ slice `[]T` ไม่เว้นวรรคก่อน element type (เช่น `[]u8`, `[]*const u8`, `[][]u8`)
    if prev_was_slice_close
        && (matches!(
            curr.kind,
            TokenKind::Ident(_) | TokenKind::LBracket | TokenKind::Star
        ))
    {
        return false;
    }

    // ภายใน inline brace `{ ... }` เว้นวรรคหลัง `{` และก่อน `}`
    if p.kind == TokenKind::LBrace {
        return in_inline_brace && curr.kind != TokenKind::RBrace;
    }
    if curr.kind == TokenKind::RBrace {
        return in_inline_brace && p.kind != TokenKind::LBrace;
    }

    // ก่อน `{` เว้นวรรคเสมอ
    if curr.kind == TokenKind::LBrace {
        return true;
    }

    // หลัง `,` `:` `;` เว้นวรรคเสมอ
    if matches!(
        p.kind,
        TokenKind::Comma | TokenKind::Colon | TokenKind::Semi
    ) {
        return true;
    }

    // หลัง `}` ในบรรทัดเดียวกัน (เช่น `} else {`)
    if p.kind == TokenKind::RBrace {
        return curr.kind != TokenKind::LParen && curr.kind != TokenKind::LBracket;
    }

    // binary operator เว้นวรรคทั้งสองด้าน
    if is_binary_op(&curr.kind) || is_binary_op(&p.kind) {
        return true;
    }
    if matches!(
        curr.kind,
        TokenKind::Minus | TokenKind::Plus | TokenKind::Star | TokenKind::Amp
    ) && !curr_is_unary
        && !curr_is_ptr_star
    {
        return true;
    }
    if matches!(
        p.kind,
        TokenKind::Minus | TokenKind::Plus | TokenKind::Star | TokenKind::Amp
    ) {
        return true;
    }

    // pointer type `*const T` / `*mut T`
    if curr_is_ptr_star {
        return !matches!(p.kind, TokenKind::LParen | TokenKind::LBracket);
    }

    // unary operator ที่ไม่ได้ตามหลัง `(`, `[`, binary op (เช่น `return -x`, `var p *mut`)
    if curr_is_unary {
        return true;
    }

    // `(` หลังชื่อฟังก์ชัน/`dbg`/`)`/`]`/`?` ไม่เว้นวรรค
    if curr.kind == TokenKind::LParen {
        return !matches!(
            p.kind,
            TokenKind::Ident(_)
                | TokenKind::KwDbg
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Question
        );
    }

    // `[` ของ slice `[]T` กับ `[` ของ generic/index `Box[T]` / `s[i]`
    if curr.kind == TokenKind::LBracket {
        if curr_is_slice_open {
            return true;
        }
        return !matches!(
            p.kind,
            TokenKind::Ident(_) | TokenKind::RParen | TokenKind::RBracket
        );
    }

    // หลัง `)` ถ้าตามด้วยคำหรือ literal (เช่น `func f(x i64) i64`)
    if p.kind == TokenKind::RParen {
        return is_word_like(&curr.kind);
    }

    // หลัง `]` (ที่ไม่ใช่ slice `[]`) ถ้าตามด้วยคำ (เช่น `b Box[i64]`)
    if p.kind == TokenKind::RBracket {
        return is_word_like(&curr.kind) || curr.kind == TokenKind::Star;
    }

    // หลัง `?` ถ้าตามด้วยคำอื่น (เช่น `a? + b` จัดการด้านบนแล้ว)
    if p.kind == TokenKind::Question {
        return is_word_like(&curr.kind);
    }

    // ระหว่างคำ/identifier/keyword/literal สองตัว
    if is_word_like(&p.kind) && is_word_like(&curr.kind) {
        // กรณี `return -1` ฯลฯ จัดการด้านบนแล้ว
        let _ = next;
        return true;
    }

    false
}

/// เติมย่อหน้า 4 ช่องต่อระดับความลึกของ `{ ... }`
fn push_indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("    ");
    }
}

/// ตัดช่องว่างและแท็บท้ายบรรทัดออกเพื่อความสะอาดและ idempotency
fn trim_line_trailing_spaces(out: &mut String) {
    while out.ends_with(' ') || out.ends_with('\t') {
        let _ = out.pop();
    }
}

/// จัดรูปแบบซอร์สโค้ด `.vex` แบบ canonical (fail-closed เมื่อ lex/parse ไม่ผ่าน)
pub fn format_source(path: &str, bytes: &[u8]) -> Result<String, Box<Diagnostic>> {
    let tokens = tokenize_bytes(path, bytes)?;
    let _ast = parse(path, &tokens)?;

    let src = std::str::from_utf8(bytes).map_err(|err| {
        Box::new(Diagnostic {
            code: "E0101",
            kind: "invalid_utf8",
            severity: vex_diag::Severity::Error,
            span: Some(vex_diag::Span::point(path, 1, 1, 0)),
            message_en: format!("source file `{path}` is not valid UTF-8: {err}"),
            message_th: format!("ไฟล์ซอร์ส `{path}` ไม่ใช่ UTF-8 ที่ถูกต้อง: {err}"),
            suggested_edits: Vec::new(),
        })
    })?;

    let real: Vec<RealToken<'_>> = tokens
        .iter()
        .filter(|t| is_real_token(t, src))
        .map(|t| RealToken {
            kind: t.kind.clone(),
            raw: &src[t.span.byte_start..t.span.byte_end],
            byte_start: t.span.byte_start,
            byte_end: t.span.byte_end,
        })
        .collect();

    if real.is_empty() {
        return Ok(String::new());
    }

    // จับคู่ `{` -> `}` และตรวจว่าเป็น inline brace (ไม่มี newline ข้างใน) หรือ multiline brace
    let mut brace_inline = vec![false; real.len()];
    let mut brace_pair = vec![None; real.len()];
    let mut brace_stack: Vec<usize> = Vec::new();
    for (idx, tok) in real.iter().enumerate() {
        match tok.kind {
            TokenKind::LBrace => brace_stack.push(idx),
            TokenKind::RBrace => {
                if let Some(open_idx) = brace_stack.pop() {
                    let span_slice = &src[real[open_idx].byte_end..tok.byte_start];
                    let has_nl = span_slice.contains('\n') || span_slice.contains('\r');
                    brace_inline[open_idx] = !has_nl;
                    brace_inline[idx] = !has_nl;
                    brace_pair[open_idx] = Some(idx);
                    brace_pair[idx] = Some(open_idx);
                }
            }
            _ => {}
        }
    }

    // `use a/b/c` ต้องติดกัน ต่างจาก `/` ที่เป็นการหาร (`D-027`)
    let mut in_use_path = vec![false; real.len()];
    let mut after_use = false;
    for (idx, pair) in real.windows(2).enumerate() {
        if pair[0].kind == TokenKind::KwUse {
            after_use = true;
        } else if after_use && pair[0].byte_end == pair[1].byte_start {
            in_use_path[idx + 1] = pair[1].kind != TokenKind::Semi;
        } else {
            after_use = false;
        }
    }

    let mut out = String::with_capacity(src.len() + 64);
    let mut indent_level: usize = 0;
    let mut inline_brace_depth: usize = 0;
    let mut multiline_brace_stack: Vec<bool> = Vec::new();
    let mut at_line_start = true;
    let mut pending_blank_line = false;
    let mut prev_end = 0usize;
    let mut prev_tok: Option<&RealToken<'_>> = None;
    let mut prev_was_unary = false;
    let mut prev_was_multiline_lbrace = false;
    let mut prev_was_range_colon = false;
    let mut open_delims: Vec<&TokenKind> = Vec::new();
    let mut prev_was_slice_open = false;
    let mut prev_was_slice_close = false;
    let mut prev_was_comment = false;

    for (idx, tok) in real.iter().enumerate() {
        let gap_items = scan_gap(&src[prev_end..tok.byte_start]);
        let mut newline_count = 0usize;
        let mut had_comment_in_gap = false;

        for item in &gap_items {
            match item {
                GapItem::Newline => {
                    newline_count += 1;
                }
                GapItem::LineComment(text) => {
                    had_comment_in_gap = true;
                    if newline_count == 0 && !at_line_start {
                        out.push(' ');
                        out.push_str(text);
                        out.push('\n');
                        at_line_start = true;
                        pending_blank_line = false;
                        newline_count = 1;
                    } else {
                        if !at_line_start {
                            trim_line_trailing_spaces(&mut out);
                            out.push('\n');
                        }
                        if newline_count >= 2 && !out.is_empty() && !out.ends_with("\n\n") {
                            // คง blank line สูงสุด 1 บรรทัด
                            out.push('\n');
                        }
                        push_indent(&mut out, indent_level);
                        out.push_str(text);
                        out.push('\n');
                        at_line_start = true;
                        pending_blank_line = false;
                        newline_count = 0;
                    }
                    prev_was_comment = true;
                }
                GapItem::BlockComment(text) => {
                    had_comment_in_gap = true;
                    let is_multiline = text.contains('\n') || text.contains('\r');
                    if newline_count > 0 || at_line_start {
                        if !at_line_start {
                            trim_line_trailing_spaces(&mut out);
                            out.push('\n');
                        }
                        if newline_count >= 2 && !out.is_empty() && !out.ends_with("\n\n") {
                            out.push('\n');
                        }
                        push_indent(&mut out, indent_level);
                        out.push_str(text);
                        out.push('\n');
                        at_line_start = true;
                        pending_blank_line = false;
                        newline_count = 0;
                    } else {
                        out.push(' ');
                        out.push_str(text);
                        if is_multiline {
                            out.push('\n');
                            at_line_start = true;
                            newline_count = 1;
                        } else {
                            out.push(' ');
                        }
                    }
                    prev_was_comment = true;
                }
            }
        }

        // บังคับขึ้นบรรทัดใหม่หลัง `{` ที่เป็น multiline และก่อน `}` ที่ปิด multiline block
        let closing_multiline = tok.kind == TokenKind::RBrace && !brace_inline[idx];
        let opening_multiline = tok.kind == TokenKind::LBrace && !brace_inline[idx];

        let mut line_break_here = newline_count > 0;
        if closing_multiline && !at_line_start {
            line_break_here = true;
        }
        if prev_was_multiline_lbrace && !at_line_start {
            line_break_here = true;
        }

        if line_break_here && !at_line_start {
            trim_line_trailing_spaces(&mut out);
            out.push('\n');
            at_line_start = true;
        }

        if newline_count >= 2 && !out.is_empty() && !closing_multiline {
            // ไม่ใส่ blank line ติดทันทีหลัง `{` หรือก่อน `}`
            let prev_was_open_brace = prev_tok.is_some_and(|p| p.kind == TokenKind::LBrace);
            if !prev_was_open_brace {
                pending_blank_line = true;
            }
        }

        if closing_multiline {
            if let Some(true) = multiline_brace_stack.pop() {
                indent_level = indent_level.saturating_sub(1);
            }
            pending_blank_line = false;
        } else if tok.kind == TokenKind::RBrace && brace_inline[idx] {
            inline_brace_depth = inline_brace_depth.saturating_sub(1);
        }

        if at_line_start {
            if pending_blank_line && !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            pending_blank_line = false;
            let extra = if indent_level == 0 && is_contract_kw(&tok.kind) {
                1
            } else {
                0
            };
            push_indent(&mut out, indent_level + extra);
            at_line_start = false;
        }

        let next_tok = real.get(idx + 1);
        let curr_is_ptr_star = tok.kind == TokenKind::Star && is_pointer_qualifier(next_tok);
        let curr_is_unary = !curr_is_ptr_star
            && match tok.kind {
                TokenKind::Bang | TokenKind::Tilde => true,
                TokenKind::Minus | TokenKind::Plus | TokenKind::Star | TokenKind::Amp => {
                    // นอก `()` และ `[]` บรรทัดใหม่จบคำสั่งเดิม (ASI) ตัวดำเนินการต้นบรรทัดจึงเป็นตัวนำหน้า
                    let starts_stmt =
                        newline_count > 0 && open_delims.iter().all(|d| **d == TokenKind::LBrace);
                    if starts_stmt || had_comment_in_gap && newline_count > 0 {
                        true
                    } else {
                        match prev_tok {
                            None => true,
                            Some(p) => is_unary_prev(&p.kind),
                        }
                    }
                }
                _ => false,
            };
        let curr_is_slice_open = tok.kind == TokenKind::LBracket
            && matches!(next_tok.map(|t| &t.kind), Some(TokenKind::RBracket));
        let curr_is_slice_close = tok.kind == TokenKind::RBracket && prev_was_slice_open;

        let space_ctx = SpaceCtx {
            prev: prev_tok,
            prev_was_unary,
            prev_was_slice_close,
            curr: tok,
            next: next_tok,
            curr_is_unary,
            curr_is_ptr_star,
            curr_is_slice_open,
            in_inline_brace: inline_brace_depth > 0
                || (tok.kind == TokenKind::RBrace && brace_inline[idx]),
            prev_is_range_colon: prev_was_range_colon,
        };
        let can_space = if prev_was_comment {
            !out.ends_with('\n') && !out.ends_with(' ') && !out.ends_with("    ")
        } else {
            prev_tok.is_some() && !out.ends_with('\n') && !out.ends_with(' ')
        };
        if can_space && !in_use_path[idx] && needs_space_before(&space_ctx) {
            out.push(' ');
        }

        out.push_str(tok.raw);

        if opening_multiline {
            indent_level += 1;
            multiline_brace_stack.push(true);
        } else if tok.kind == TokenKind::LBrace && brace_inline[idx] {
            inline_brace_depth += 1;
        }

        match tok.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => {
                open_delims.push(&tok.kind);
            }
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                let _ = open_delims.pop();
            }
            _ => {}
        }
        // `:` ที่อยู่ใน `[ ]` ชั้นในสุดคือช่วงของ `x[a:b]` ไม่ใช่ฟิลด์ของ struct literal
        prev_was_range_colon =
            tok.kind == TokenKind::Colon && matches!(open_delims.last(), Some(TokenKind::LBracket));
        prev_end = tok.byte_end;
        prev_tok = Some(tok);
        prev_was_unary = curr_is_unary || curr_is_ptr_star || tok.kind == TokenKind::At;
        prev_was_multiline_lbrace = opening_multiline;
        prev_was_slice_open = curr_is_slice_open;
        prev_was_slice_close = curr_is_slice_close;
        prev_was_comment = false;
    }

    // เก็บ trailing comments ท้ายไฟล์หลัง token สุดท้าย
    let tail_items = scan_gap(&src[prev_end..]);
    let mut tail_nl = 0usize;
    for item in &tail_items {
        match item {
            GapItem::Newline => tail_nl += 1,
            GapItem::LineComment(text) => {
                if tail_nl == 0 && !at_line_start {
                    out.push(' ');
                    out.push_str(text);
                    out.push('\n');
                    at_line_start = true;
                    tail_nl = 1;
                } else {
                    if !at_line_start {
                        trim_line_trailing_spaces(&mut out);
                        out.push('\n');
                    }
                    if tail_nl >= 2 && !out.ends_with("\n\n") {
                        out.push('\n');
                    }
                    out.push_str(text);
                    out.push('\n');
                    at_line_start = true;
                    tail_nl = 0;
                }
            }
            GapItem::BlockComment(text) => {
                if !at_line_start {
                    trim_line_trailing_spaces(&mut out);
                    out.push('\n');
                }
                if tail_nl >= 2 && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                out.push_str(text);
                out.push('\n');
                at_line_start = true;
                tail_nl = 0;
            }
        }
    }

    trim_line_trailing_spaces(&mut out);
    if !out.ends_with('\n') {
        out.push('\n');
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(src: &str) -> String {
        match format_source("test.vex", src.as_bytes()) {
            Ok(s) => s,
            Err(e) => panic!("format failed: {}", e.message_en),
        }
    }

    #[test]
    fn use_paths_stay_contiguous_while_division_is_spaced() {
        let out = fmt(
            "package main\nuse   std/io;use lib/ก/math // note\nfunc f(a i64) i64 { return a/2 }\n",
        );
        assert!(out.contains("use std/io;"), "{out}");
        assert!(out.contains("use lib/ก/math // note\n"), "{out}");
        assert!(out.contains("a / 2"), "{out}");
        assert_eq!(fmt(&out), out);
    }

    #[test]
    fn formats_messy_code_and_preserves_idempotency() {
        let input = r#"package main
type Point struct{
x i64
y i64
}
func f(p *const u8,xs []i64)Result[i64,str]
requires true
ensures true
{
a:=1+2*3
pt:=Point{x:a,y: -a}
q:=(*const i32)(p)
@arena(4KB,zero_on_free){
s:=arena_str("a:=1+2 // not a comment")
_ = s
}
return Ok(pt.x)
}
"#;
        let once = fmt(input);
        let twice = fmt(&once);
        assert_eq!(once, twice, "formatter must be idempotent");
        assert!(once.contains("func f(p *const u8, xs []i64) Result[i64, str]"));
        assert!(once.contains("    requires true\n"));
        assert!(once.contains("    ensures true\n"));
        assert!(once.contains("    a := 1 + 2 * 3\n"));
        assert!(once.contains("    pt := Point { x: a, y: -a }\n"));
        assert!(once.contains("    q := (*const i32)(p)\n"));
        assert!(once.contains("    @arena(4KB, zero_on_free) {\n"));
        assert!(once.contains("\"a:=1+2 // not a comment\""));
    }

    #[test]
    fn preserves_comments_and_thai_identifiers() {
        let input = r#"package main

// คอมเมนต์ด้านบน
/* nested /* block */ comment */
pub func คำนวณ(x i64) i64 {
    return x+1 // ท้ายบรรทัด
}
// trailing comment
"#;
        let once = fmt(input);
        let twice = fmt(&once);
        assert_eq!(once, twice);
        assert!(once.contains("// คอมเมนต์ด้านบน"));
        assert!(once.contains("/* nested /* block */ comment */"));
        assert!(once.contains("pub func คำนวณ(x i64) i64 {"));
        assert!(once.contains("    return x + 1 // ท้ายบรรทัด"));
        assert!(once.ends_with("// trailing comment\n"));
    }

    #[test]
    fn fails_closed_on_lex_and_parse_errors() {
        let bad_parse = "package main\nfunc broken( { }\n";
        assert!(format_source("bad.vex", bad_parse.as_bytes()).is_err());

        let bad_utf8 = [0xffu8, 0xfe, 0xfd];
        assert!(format_source("bad.vex", &bad_utf8).is_err());
    }

    #[test]
    fn formats_scope_and_spawn_idempotently() {
        let input = r#"package main
func main() i32 {
var ch Channel[i64]=chan_new(4)
@scope{
t:=spawn work(x)
}
@scope(tok){
if tok.is_cancelled(){
tok.cancel()
}
v:=1
ch.send(move v)?
_=ch.recv()
ch.close()
t:=spawn work2(tok,x)
}
return 0
}
"#;
        let once = fmt(input);
        let twice = fmt(&once);
        assert_eq!(once, twice);
        assert!(once.contains("    var ch Channel[i64] = chan_new(4)\n"));
        assert!(once.contains("    @scope {\n"));
        assert!(once.contains("        t := spawn work(x)\n"));
        assert!(once.contains("    @scope(tok) {\n"));
        assert!(once.contains("        if tok.is_cancelled() {\n"));
        assert!(once.contains("            tok.cancel()\n"));
        assert!(once.contains("        ch.send(move v)?\n"));
        assert!(once.contains("        _ = ch.recv()\n"));
        assert!(once.contains("        ch.close()\n"));
        assert!(once.contains("        t := spawn work2(tok, x)\n"));
    }
}
