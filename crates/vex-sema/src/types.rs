//! ชนิดข้อมูลและตารางสัญลักษณ์ที่ผ่านการตรวจสอบจาก `vex-sema` (`docs/spec/01-mvp.md` §4)

use std::collections::BTreeMap;
use vex_diag::Span;
use vex_parser::ParamMode;

/// โหมดการคอมไพล์สำหรับคุมกฎเฉพาะ build profile (เช่น ห้าม `dbg(...)` ใน `Release`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildProfile {
    Dev,
    Release,
}

/// ตัวเลือกสำหรับการตรวจ semantic
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckOptions {
    pub profile: BuildProfile,
}

impl CheckOptions {
    /// ค่าเริ่มต้นสำหรับโหมดพัฒนา (`vex check`, `vex run`, `vex build`)
    #[must_use]
    pub const fn dev() -> Self {
        Self {
            profile: BuildProfile::Dev,
        }
    }

    /// ค่าสำหรับโหมด production (`--release` — บล็อก `dbg(...)` ด้วย `E0220`)
    #[must_use]
    pub const fn release() -> Self {
        Self {
            profile: BuildProfile::Release,
        }
    }
}

/// ชนิดข้อมูลระดับภาษา Vex ใน Phase 1–2 (`docs/spec/02-safety.md` §3)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    F32,
    F64,
    Bool,
    Str,
    Void,
    ConstPtr(Box<Type>),
    MutPtr(Box<Type>),
    Slice(Box<Type>),
    Result { ok: Box<Type>, err: Box<Type> },
    SlotMap(Box<Type>),
    Handle(Box<Type>),
    TestingT,
    Struct(String),
}

impl Type {
    /// แปลงชื่อชนิดพื้นฐานของภาษา Vex เป็น `Type`
    #[must_use]
    pub fn from_primitive_name(name: &str) -> Option<Self> {
        match name {
            "i8" => Some(Self::I8),
            "i16" => Some(Self::I16),
            "i32" => Some(Self::I32),
            "i64" => Some(Self::I64),
            "isize" => Some(Self::Isize),
            "u8" => Some(Self::U8),
            "u16" => Some(Self::U16),
            "u32" => Some(Self::U32),
            "u64" => Some(Self::U64),
            "usize" => Some(Self::Usize),
            "f32" => Some(Self::F32),
            "f64" => Some(Self::F64),
            "bool" => Some(Self::Bool),
            "str" => Some(Self::Str),
            "void" => Some(Self::Void),
            _ => None,
        }
    }

    /// ตรวจว่าเป็นจำนวนเต็มแบบมีเครื่องหมายหรือไม่
    #[must_use]
    pub const fn is_signed_int(&self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::Isize
        )
    }

    /// ตรวจว่าเป็นจำนวนเต็มแบบไม่มีเครื่องหมายหรือไม่
    #[must_use]
    pub const fn is_unsigned_int(&self) -> bool {
        matches!(
            self,
            Self::U8 | Self::U16 | Self::U32 | Self::U64 | Self::Usize
        )
    }

    /// ตรวจว่าเป็นจำนวนเต็มหรือไม่
    #[must_use]
    pub const fn is_int(&self) -> bool {
        self.is_signed_int() || self.is_unsigned_int()
    }

    /// ตรวจว่าเป็นจำนวนทศนิยมหรือไม่
    #[must_use]
    pub const fn is_float(&self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    /// ตรวจว่าเป็นชนิดตัวเลข (int หรือ float) หรือไม่
    #[must_use]
    pub const fn is_numeric(&self) -> bool {
        self.is_int() || self.is_float()
    }

    /// ตรวจว่าค่าจำนวนเต็มไม่ติดลบ `val` อยู่ในช่วงของชนิดเป้าหมายหรือไม่
    #[must_use]
    pub const fn fits_u64_literal(&self, val: u64) -> bool {
        match self {
            Self::I8 => val <= i8::MAX as u64,
            Self::I16 => val <= i16::MAX as u64,
            Self::I32 => val <= i32::MAX as u64,
            Self::I64 | Self::Isize => val <= i64::MAX as u64,
            Self::U8 => val <= u8::MAX as u64,
            Self::U16 => val <= u16::MAX as u64,
            Self::U32 => val <= u32::MAX as u64,
            Self::U64 | Self::Usize => true,
            _ => false,
        }
    }

    /// ตรวจว่าค่าจำนวนเต็มติดลบ `-magnitude` อยู่ในช่วงของชนิด signed หรือไม่ (รองรับ `MIN`)
    #[must_use]
    pub const fn fits_neg_u64_literal(&self, magnitude: u64) -> bool {
        match self {
            Self::I8 => magnitude <= (i8::MAX as u64) + 1,
            Self::I16 => magnitude <= (i16::MAX as u64) + 1,
            Self::I32 => magnitude <= (i32::MAX as u64) + 1,
            Self::I64 | Self::Isize => magnitude <= (i64::MAX as u64) + 1,
            _ => false,
        }
    }

    /// ตรวจว่าอนุญาตให้แปลงชนิดแบบชัดเจนด้วย `TargetType(expr)` หรือไม่
    #[must_use]
    pub const fn can_explicitly_cast(from: &Self, to: &Self) -> bool {
        if from.is_numeric() && to.is_numeric() {
            return true;
        }
        // แปลง bool เป็น int แบบชัดเจนได้ แต่ไม่แปลงย้อนกลับโดยไม่มีการเปรียบเทียบ
        if matches!(from, Self::Bool) && to.is_int() {
            return true;
        }
        false
    }

    /// ตรวจว่าชนิดนี้สามารถเก็บการอ้างอิงที่ผูกกับ `@arena` ได้หรือไม่ (Local O(n) Type-Directed Rule, `D-016`)
    #[must_use]
    pub fn can_hold_region_ref(&self, structs: &BTreeMap<String, StructInfo>) -> bool {
        match self {
            Self::Str | Self::Slice(_) | Self::ConstPtr(_) | Self::MutPtr(_) | Self::SlotMap(_) => {
                true
            }
            Self::Result { ok, err } => {
                ok.can_hold_region_ref(structs) || err.can_hold_region_ref(structs)
            }
            Self::Struct(name) => structs.get(name).is_some_and(|info| {
                info.fields
                    .iter()
                    .any(|f| f.ty.can_hold_region_ref(structs))
            }),
            Self::I8
            | Self::I16
            | Self::I32
            | Self::I64
            | Self::Isize
            | Self::U8
            | Self::U16
            | Self::U32
            | Self::U64
            | Self::Usize
            | Self::F32
            | Self::F64
            | Self::Bool
            | Self::Void
            | Self::Handle(_)
            | Self::TestingT => false,
        }
    }

    /// ตรวจว่าเป็นชนิด Copy หรือไม่ตาม `docs/spec/02-safety.md` §4.2
    ///
    /// `Slice` และ `SlotMap` เป็นชนิด non-Copy (owned) ส่วน `Result` และ `Struct`
    /// เป็น Copy ก็ต่อเมื่อสมาชิกทุกตัวภายในเป็น Copy
    #[must_use]
    pub fn is_copy(&self, structs: &BTreeMap<String, StructInfo>) -> bool {
        match self {
            Self::I8
            | Self::I16
            | Self::I32
            | Self::I64
            | Self::Isize
            | Self::U8
            | Self::U16
            | Self::U32
            | Self::U64
            | Self::Usize
            | Self::F32
            | Self::F64
            | Self::Bool
            | Self::Str
            | Self::Void
            | Self::ConstPtr(_)
            | Self::MutPtr(_)
            | Self::Handle(_) => true,
            Self::Slice(_) | Self::SlotMap(_) | Self::TestingT => false,
            Self::Result { ok, err } => ok.is_copy(structs) && err.is_copy(structs),
            Self::Struct(name) => structs.get(name).is_some_and(|info| {
                // ป้องกัน recursion กรณี struct ผิดพลาดก่อนผ่านการตรวจวงจร
                info.fields.iter().all(|f| f.ty.is_copy(structs))
            }),
        }
    }

    /// คืนชื่อชนิดสำหรับแสดงผลใน diagnostic และ `dbg(...)`
    #[must_use]
    pub fn display_name(&self) -> String {
        match self {
            Self::I8 => "i8".to_string(),
            Self::I16 => "i16".to_string(),
            Self::I32 => "i32".to_string(),
            Self::I64 => "i64".to_string(),
            Self::Isize => "isize".to_string(),
            Self::U8 => "u8".to_string(),
            Self::U16 => "u16".to_string(),
            Self::U32 => "u32".to_string(),
            Self::U64 => "u64".to_string(),
            Self::Usize => "usize".to_string(),
            Self::F32 => "f32".to_string(),
            Self::F64 => "f64".to_string(),
            Self::Bool => "bool".to_string(),
            Self::Str => "str".to_string(),
            Self::Void => "void".to_string(),
            Self::ConstPtr(inner) => format!("*const {}", inner.display_name()),
            Self::MutPtr(inner) => format!("*mut {}", inner.display_name()),
            Self::Slice(elem) => format!("[]{}", elem.display_name()),
            Self::Result { ok, err } => {
                format!("Result[{}, {}]", ok.display_name(), err.display_name())
            }
            Self::SlotMap(elem) => format!("SlotMap[{}]", elem.display_name()),
            Self::Handle(elem) => format!("Handle[{}]", elem.display_name()),
            Self::TestingT => "testing.T".to_string(),
            Self::Struct(name) => name.clone(),
        }
    }
}

/// ข้อมูลฟิลด์ของ `struct` ที่ผ่านการตรวจแล้ว พร้อม `Span` ต้นฉบับ (`P4`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldInfo {
    pub name: String,
    pub ty: Type,
    pub is_pub: bool,
    pub span: Span,
}

/// ข้อมูลโครงสร้าง `struct` ที่ผ่านการตรวจแล้ว
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructInfo {
    pub name: String,
    pub is_pub: bool,
    /// รายการฟิลด์ตามลำดับการประกาศ
    pub fields: Vec<FieldInfo>,
    pub span: Span,
}

/// ลายเซ็น (signature) ของฟังก์ชันและฟังก์ชัน `extern "C"`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncSig {
    pub name: String,
    pub params: Vec<Type>,
    /// โหมดของแต่ละพารามิเตอร์ (เรียง 1-ต่อ-1 กับ `params`)
    pub param_modes: Vec<ParamMode>,
    pub ret: Type,
    pub is_extern: bool,
    pub is_variadic: bool,
    pub span: Span,
}

/// สรุปข้อมูล symbol table ที่ผ่านการตรวจแล้วสำหรับส่งต่อให้ `vex-ir`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedProgram {
    structs: BTreeMap<String, StructInfo>,
    functions: BTreeMap<String, FuncSig>,
    profile: BuildProfile,
}

impl CheckedProgram {
    pub(crate) fn new(
        structs: BTreeMap<String, StructInfo>,
        functions: BTreeMap<String, FuncSig>,
        profile: BuildProfile,
    ) -> Self {
        Self {
            structs,
            functions,
            profile,
        }
    }

    #[must_use]
    pub fn structs(&self) -> &BTreeMap<String, StructInfo> {
        &self.structs
    }

    #[must_use]
    pub fn functions(&self) -> &BTreeMap<String, FuncSig> {
        &self.functions
    }

    #[must_use]
    pub const fn profile(&self) -> BuildProfile {
        self.profile
    }
}
