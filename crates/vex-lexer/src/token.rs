//! ชนิด token, หน่วยขนาด และกฎ keyword / ASI ของ `vex-lexer` (`docs/spec/01-mvp.md` §2)

use vex_diag::Span;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeUnit {
    B,
    Kb,
    Mb,
    Gb,
}

impl SizeUnit {
    #[must_use]
    pub const fn multiplier(self) -> u64 {
        match self {
            Self::B => 1,
            Self::Kb => 1024,
            Self::Mb => 1024 * 1024,
            Self::Gb => 1024 * 1024 * 1024,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::B => "B",
            Self::Kb => "KB",
            Self::Mb => "MB",
            Self::Gb => "GB",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    // Phase 1 active keywords (17 คำ)
    KwPackage,
    KwPub,
    KwFunc,
    KwType,
    KwStruct,
    KwVar,
    KwIf,
    KwElse,
    KwFor,
    KwBreak,
    KwContinue,
    KwReturn,
    KwTrue,
    KwFalse,
    KwUnsafe,
    KwExtern,
    KwDbg,

    // Identifiers & literals
    Ident(String),
    IntLit(u64),
    UnitLit { value: u64, unit: SizeUnit },
    FloatLit(String),
    StrLit(String),

    // Single-character operators & punctuation
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    Bang,
    Lt,
    Gt,
    Amp,
    Pipe,
    Caret,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Dot,
    Colon,
    Semi,
    At,

    // Two-character operators
    ColonEq,
    EqEq,
    BangEq,
    LtEq,
    GtEq,
    AmpAmp,
    PipePipe,
    PlusPercent,
    MinusPercent,
    StarPercent,
    Shl,
    Shr,

    // Three-character punctuation
    Ellipsis,

    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub enum KeywordLookup {
    Active(TokenKind),
    Reserved(&'static str),
    Ident,
}

#[must_use]
pub fn lookup_keyword(ident: &str) -> KeywordLookup {
    match ident {
        // 17 active keywords (Phase 1)
        "package" => KeywordLookup::Active(TokenKind::KwPackage),
        "pub" => KeywordLookup::Active(TokenKind::KwPub),
        "func" => KeywordLookup::Active(TokenKind::KwFunc),
        "type" => KeywordLookup::Active(TokenKind::KwType),
        "struct" => KeywordLookup::Active(TokenKind::KwStruct),
        "var" => KeywordLookup::Active(TokenKind::KwVar),
        "if" => KeywordLookup::Active(TokenKind::KwIf),
        "else" => KeywordLookup::Active(TokenKind::KwElse),
        "for" => KeywordLookup::Active(TokenKind::KwFor),
        "break" => KeywordLookup::Active(TokenKind::KwBreak),
        "continue" => KeywordLookup::Active(TokenKind::KwContinue),
        "return" => KeywordLookup::Active(TokenKind::KwReturn),
        "true" => KeywordLookup::Active(TokenKind::KwTrue),
        "false" => KeywordLookup::Active(TokenKind::KwFalse),
        "unsafe" => KeywordLookup::Active(TokenKind::KwUnsafe),
        "extern" => KeywordLookup::Active(TokenKind::KwExtern),
        "dbg" => KeywordLookup::Active(TokenKind::KwDbg),

        // 10 reserved keywords (Phase 2–3)
        "import" => KeywordLookup::Reserved("import"),
        "enum" => KeywordLookup::Reserved("enum"),
        "interface" => KeywordLookup::Reserved("interface"),
        "switch" => KeywordLookup::Reserved("switch"),
        "case" => KeywordLookup::Reserved("case"),
        "default" => KeywordLookup::Reserved("default"),
        "range" => KeywordLookup::Reserved("range"),
        "inout" => KeywordLookup::Reserved("inout"),
        "move" => KeywordLookup::Reserved("move"),
        "defer" => KeywordLookup::Reserved("defer"),

        _ => KeywordLookup::Ident,
    }
}

/// ตรวจว่า token นี้กระตุ้น Automatic Semicolon Insertion (ASI) เมื่อขึ้นบรรทัดใหม่หรือ EOF หรือไม่
#[must_use]
pub fn triggers_asi(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Ident(_)
            | TokenKind::IntLit(_)
            | TokenKind::FloatLit(_)
            | TokenKind::UnitLit { .. }
            | TokenKind::StrLit(_)
            | TokenKind::KwTrue
            | TokenKind::KwFalse
            | TokenKind::KwReturn
            | TokenKind::KwBreak
            | TokenKind::KwContinue
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::RBrace
    )
}
