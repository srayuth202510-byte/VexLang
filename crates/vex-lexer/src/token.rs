//! ชนิด token, หน่วยขนาด และกฎ keyword / ASI ของ `vex-lexer` (`docs/spec/01-mvp.md` §2)

use vex_diag::Span;

/// หน่วยขนาดสำหรับ unit literal (ฐาน 2 แบบ IEC: `B`, `KB`, `MB`, `GB`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeUnit {
    B,
    Kb,
    Mb,
    Gb,
}

impl SizeUnit {
    /// คืนตัวคูณเป็นจำนวนไบต์สำหรับหน่วยขนาดนั้น
    #[must_use]
    pub const fn multiplier(self) -> u64 {
        match self {
            Self::B => 1,
            Self::Kb => 1024,
            Self::Mb => 1024 * 1024,
            Self::Gb => 1024 * 1024 * 1024,
        }
    }

    /// คืนข้อความชื่อหน่วยสำหรับใช้สร้างข้อความ diagnostic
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

/// ชนิดของ token ทั้งหมดที่ `vex-lexer` ส่งออกใน Phase 1
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    // คำสงวนที่เปิดใช้งานใน Phase 1 (17 คำ)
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
    // คำสงวนที่เปิดใช้งานเพิ่มใน Phase 2 (`docs/spec/02-safety.md` §2.1)
    KwInout,
    KwMove,
    KwDefer,
    // คำสงวนที่เปิดใช้งานใน Phase 3
    KwUse,
    /// รูปแบบเก่าที่ parser ปฏิเสธพร้อมวิธีแก้ (`D-027`)
    KwImport,
    KwEnum,
    KwMatch,
    // คำสงวนที่เปิดใช้งานใน Phase 4 Structured Concurrency (`D-041`)
    KwSpawn,

    // ชื่อตัวแปร/ฟังก์ชัน (identifier) และค่าคงที่ (literal)
    Ident(String),
    IntLit(u64),
    UnitLit {
        value: u64,
        unit: SizeUnit,
    },
    FloatLit(String),
    StrLit(String),
    /// ไบต์เดียวแบบ `'a'` ชนิด `u8` (`D-038`)
    ByteLit(u8),

    // ตัวดำเนินการและเครื่องหมายวรรคตอน 1 ตัวอักษร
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
    Tilde,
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
    Question,

    // ตัวดำเนินการ 2 ตัวอักษร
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

    /// ตัวดำเนินการที่ตามด้วย `=` เช่น `+=`, `<<=`, `+%=` เก็บตัวดำเนินการข้างใน (`D-038`)
    OpEq(Box<TokenKind>),

    // เครื่องหมายวรรคตอน 3 ตัวอักษร (`...`)
    Ellipsis,

    Eof,
}

/// หนึ่ง token พร้อมตำแหน่งจริงในไฟล์ซอร์สต้นฉบับ (`Span`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

/// ผลการแยกคำสงวนออกจาก identifier ทั่วไป
pub enum KeywordLookup {
    /// คำสงวนที่เปิดใช้งานแล้วใน Phase 1
    Active(TokenKind),
    /// คำสงวนที่จองไว้สำหรับ Phase 2–3 (ห้ามใช้เป็น identifier ใน Phase 1)
    Reserved(&'static str),
    /// ไม่ใช่คำสงวน — ให้ถือเป็น identifier ทั่วไป
    Ident,
}

/// ตรวจว่าชื่อที่ normalize NFC แล้วเป็นคำสงวนหรือ identifier ทั่วไป
#[must_use]
pub fn lookup_keyword(ident: &str) -> KeywordLookup {
    match ident {
        // คำสงวนที่เปิดใช้ใน Phase 1 (17 คำ)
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
        "inout" => KeywordLookup::Active(TokenKind::KwInout),
        "move" => KeywordLookup::Active(TokenKind::KwMove),
        "defer" => KeywordLookup::Active(TokenKind::KwDefer),
        "use" => KeywordLookup::Active(TokenKind::KwUse),
        "import" => KeywordLookup::Active(TokenKind::KwImport),
        "enum" => KeywordLookup::Active(TokenKind::KwEnum),
        "match" => KeywordLookup::Active(TokenKind::KwMatch),
        "spawn" => KeywordLookup::Active(TokenKind::KwSpawn),

        // คำสงวนที่จองไว้สำหรับ Phase 3 ถัดไป (5 คำ)
        "interface" => KeywordLookup::Reserved("interface"),
        "switch" => KeywordLookup::Reserved("switch"),
        "case" => KeywordLookup::Reserved("case"),
        "default" => KeywordLookup::Reserved("default"),
        "range" => KeywordLookup::Reserved("range"),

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
            | TokenKind::ByteLit(_)
            | TokenKind::KwTrue
            | TokenKind::KwFalse
            | TokenKind::KwReturn
            | TokenKind::KwBreak
            | TokenKind::KwContinue
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::RBrace
            | TokenKind::Question
    )
}
