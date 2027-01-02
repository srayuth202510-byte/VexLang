//! ชนิดข้อมูลและตารางสัญลักษณ์ที่ผ่านการตรวจสอบจาก `vex-sema` (`docs/spec/01-mvp.md` §4)

use std::collections::{BTreeMap, BTreeSet};
use vex_diag::Span;
use vex_parser::{Expr, ExprKind, ParamMode};

/// โหมดการคอมไพล์สำหรับคุมกฎเฉพาะ build profile (เช่น ห้าม `dbg(...)` ใน `Release`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildProfile {
    Dev,
    Release,
}

/// ตัวเลือกสำหรับการตรวจ semantic
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOptions {
    pub profile: BuildProfile,
    /// `Some(set)` เมื่อตรวจใน project mode (`vex.toml`); `None` = single-file mode
    pub allowed_capabilities: Option<BTreeSet<String>>,
    /// อนุญาต `std/process` ใน single-file mode เท่านั้นเมื่อระบุ `--allow-process` (`D-060`)
    pub allow_process_without_manifest: bool,
}

impl CheckOptions {
    /// กำหนดชุด capability ที่อนุญาตจาก manifest (`D-019`)
    #[must_use]
    pub fn with_capabilities(mut self, caps: BTreeSet<String>) -> Self {
        self.allowed_capabilities = Some(caps);
        self
    }

    /// เปิดสิทธิ์ `std/process` สำหรับ single-file mode (`--allow-process`, `D-060`)
    #[must_use]
    pub const fn with_allow_process(mut self, allow: bool) -> Self {
        self.allow_process_without_manifest = allow;
        self
    }
}

impl CheckOptions {
    /// ค่าเริ่มต้นสำหรับโหมดพัฒนา (`vex check`, `vex run`, `vex build`)
    #[must_use]
    pub const fn dev() -> Self {
        Self {
            profile: BuildProfile::Dev,
            allowed_capabilities: None,
            allow_process_without_manifest: false,
        }
    }

    /// ค่าสำหรับโหมด production (`--release` — บล็อก `dbg(...)` ด้วย `E0220`)
    #[must_use]
    pub const fn release() -> Self {
        Self {
            profile: BuildProfile::Release,
            allowed_capabilities: None,
            allow_process_without_manifest: false,
        }
    }
}

/// ชนิดข้อมูลระดับภาษา Vex ใน Phase 1–2 (`docs/spec/02-safety.md` §3)
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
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
    Result {
        ok: Box<Type>,
        err: Box<Type>,
    },
    SlotMap(Box<Type>),
    Handle(Box<Type>),
    /// ชนิด owned task handle คู่กับ `@scope` / `spawn` (`Task[T]`, `D-041`)
    Task(Box<Type>),
    /// ชนิด Copy handle สำหรับ cooperative cancellation (`CancelToken`, `D-041`)
    CancelToken,
    /// ชนิด bounded interior-synchronized channel (`Channel[T]`, `D-041`)
    Channel(Box<Type>),
    /// ชนิด dynamic array built-in (`Vec[T]`, `D-022`)
    Vec(Box<Type>),
    /// ชนิด map built-in (`Map[K, V]`, `D-022`)
    Map {
        key: Box<Type>,
        val: Box<Type>,
    },
    TestingT,
    Struct(String),
    Enum(String),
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

    /// ตรวจว่า `==` และ `!=` เทียบค่าของชนิดนี้ได้จริง; backend เก็บชนิดอื่นเป็นที่อยู่ การเทียบจึงผิดเงียบ ๆ
    #[must_use]
    pub const fn supports_equality(&self) -> bool {
        self.is_numeric()
            || matches!(
                self,
                Self::Bool | Self::Str | Self::ConstPtr(_) | Self::MutPtr(_) | Self::Handle(_)
            )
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
            Self::Str
            | Self::Slice(_)
            | Self::ConstPtr(_)
            | Self::MutPtr(_)
            | Self::SlotMap(_)
            | Self::Vec(_)
            | Self::Map { .. }
            | Self::Task(_)
            | Self::CancelToken
            | Self::Channel(_) => true,
            Self::Result { ok, err } => {
                ok.can_hold_region_ref(structs) || err.can_hold_region_ref(structs)
            }
            // enum อาจเก็บ slice/str/pointer ใน variant ได้ — conservative fail-safe
            Self::Enum(_) => true,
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

    /// ตรวจว่าเป็นชนิด raw pointer (`*const T` หรือ `*mut T`)
    pub(crate) const fn is_pointer(&self) -> bool {
        matches!(self, Self::ConstPtr(_) | Self::MutPtr(_))
    }

    /// ค่าชนิดนี้คือตัวชี้หน่วยความจำก้อนหนึ่งโดยตรง ไม่ใช่ struct ที่มีตัวชี้อยู่ข้างใน
    pub(crate) const fn is_memory_handle(&self) -> bool {
        matches!(
            self,
            Self::Str
                | Self::Slice(_)
                | Self::Vec(_)
                | Self::SlotMap(_)
                | Self::Map { .. }
                | Self::Channel(_)
        )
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
            | Self::Handle(_)
            | Self::CancelToken => true,
            Self::Slice(_)
            | Self::SlotMap(_)
            | Self::Vec(_)
            | Self::Map { .. }
            | Self::Task(_)
            | Self::Channel(_)
            | Self::TestingT
            | Self::Enum(_) => false,
            Self::Result { ok, err } => ok.is_copy(structs) && err.is_copy(structs),
            Self::Struct(name) => structs.get(name).is_some_and(|info| {
                // ป้องกัน recursion กรณี struct ผิดพลาดก่อนผ่านการตรวจวงจร
                info.fields.iter().all(|f| f.ty.is_copy(structs))
            }),
        }
    }

    /// ตรวจว่าชนิดนี้มี raw pointer (`*const T` หรือ `*mut T`) โดยตรงหรือซ้อนอยู่ภายใน (`E0251`, `05-concurrency.md`)
    #[must_use]
    pub fn contains_raw_pointer(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
    ) -> bool {
        self.contains_raw_pointer_inner(structs, enums, &mut BTreeSet::new())
    }

    /// ตัวช่วย recursive ของ `contains_raw_pointer` พร้อมตัวกันวงจร
    fn contains_raw_pointer_inner(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
        visited: &mut BTreeSet<String>,
    ) -> bool {
        match self {
            Self::ConstPtr(_) | Self::MutPtr(_) => true,
            Self::Slice(elem)
            | Self::Vec(elem)
            | Self::SlotMap(elem)
            | Self::Task(elem)
            | Self::Channel(elem) => elem.contains_raw_pointer_inner(structs, enums, visited),
            Self::Map { key, val } => {
                key.contains_raw_pointer_inner(structs, enums, visited)
                    || val.contains_raw_pointer_inner(structs, enums, visited)
            }
            Self::Result { ok, err } => {
                ok.contains_raw_pointer_inner(structs, enums, visited)
                    || err.contains_raw_pointer_inner(structs, enums, visited)
            }
            Self::Struct(name) => {
                visited.insert(name.clone())
                    && structs.get(name).is_some_and(|info| {
                        info.fields
                            .iter()
                            .any(|f| f.ty.contains_raw_pointer_inner(structs, enums, visited))
                    })
            }
            Self::Enum(name) => {
                visited.insert(name.clone())
                    && enums.get(name).is_some_and(|info| {
                        info.variants
                            .iter()
                            .flat_map(|v| v.fields.iter())
                            .any(|t| t.contains_raw_pointer_inner(structs, enums, visited))
                    })
            }
            _ => false,
        }
    }

    /// ตรวจว่าชนิดนี้มี `Task[T]` โดยตรงหรือซ้อนอยู่ภายใน (ห้ามเก็บใน container/slice ตาม `KL-006`)
    #[must_use]
    pub fn contains_task(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
    ) -> bool {
        self.contains_task_inner(structs, enums, &mut BTreeSet::new())
    }

    /// ตัวช่วย recursive ของ `contains_task` พร้อมตัวกันวงจร
    fn contains_task_inner(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
        visited: &mut BTreeSet<String>,
    ) -> bool {
        match self {
            Self::Task(_) => true,
            Self::Slice(elem) | Self::Vec(elem) | Self::SlotMap(elem) | Self::Channel(elem) => {
                elem.contains_task_inner(structs, enums, visited)
            }
            Self::Map { key, val } => {
                key.contains_task_inner(structs, enums, visited)
                    || val.contains_task_inner(structs, enums, visited)
            }
            Self::Result { ok, err } => {
                ok.contains_task_inner(structs, enums, visited)
                    || err.contains_task_inner(structs, enums, visited)
            }
            Self::Struct(name) => {
                visited.insert(name.clone())
                    && structs.get(name).is_some_and(|info| {
                        info.fields
                            .iter()
                            .any(|f| f.ty.contains_task_inner(structs, enums, visited))
                    })
            }
            Self::Enum(name) => {
                visited.insert(name.clone())
                    && enums.get(name).is_some_and(|info| {
                        info.variants
                            .iter()
                            .flat_map(|v| v.fields.iter())
                            .any(|t| t.contains_task_inner(structs, enums, visited))
                    })
            }
            _ => false,
        }
    }

    /// ตรวจว่าผู้ที่แก้ค่าชนิดนี้ได้เข้าถึง container ได้ ไม่ว่าเป็นเจ้าของเองหรือผ่าน slice และ pointer (`BUG-071`)
    #[must_use]
    pub fn reaches_container(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
    ) -> bool {
        self.reaches_container_inner(structs, enums, &mut BTreeSet::new())
    }

    fn reaches_container_inner(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
        visited: &mut BTreeSet<String>,
    ) -> bool {
        let mut reaches = |ty: &Self| ty.reaches_container_inner(structs, enums, visited);
        match self {
            Self::Slice(inner) | Self::ConstPtr(inner) | Self::MutPtr(inner) => reaches(inner),
            Self::Result { ok, err } => reaches(ok) || reaches(err),
            Self::Struct(name) => {
                visited.insert(name.clone())
                    && structs.get(name).is_none_or(|info| {
                        info.fields
                            .iter()
                            .any(|f| f.ty.reaches_container_inner(structs, enums, visited))
                    })
            }
            Self::Enum(name) => {
                visited.insert(name.clone())
                    && enums.get(name).is_none_or(|info| {
                        info.variants
                            .iter()
                            .flat_map(|v| v.fields.iter())
                            .any(|t| t.reaches_container_inner(structs, enums, visited))
                    })
            }
            _ => self.owns_container(structs, enums),
        }
    }

    /// ตรวจว่าค่าชนิดนี้เป็นเจ้าของ container บน heap (`Vec`/`Map`/`SlotMap`) โดยตรงหรือซ้อนอยู่ภายใน (`D-025`)
    ///
    /// ใช้ร่วมกันทั้ง `vex-sema` (ติดตาม move) และ `vex-ir` (สร้าง drop) เพื่อให้สองชั้นตัดสินตรงกันเสมอ
    #[must_use]
    pub fn owns_container(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
    ) -> bool {
        self.owned_container(structs, enums).is_some()
    }

    /// container ตัวแรกที่ค่าชนิดนี้เป็นเจ้าของ อาจเป็นตัวมันเองหรืออยู่ข้างใน
    #[must_use]
    pub fn owned_container(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
    ) -> Option<Self> {
        self.owned_container_inner(structs, enums, &mut BTreeSet::new())
    }

    /// ตัวช่วย recursive ของ `owned_container` ที่จำชื่อชนิดซึ่งเคยเข้าแล้วกันวงจร
    fn owned_container_inner(
        &self,
        structs: &BTreeMap<String, StructInfo>,
        enums: &BTreeMap<String, EnumInfo>,
        visited: &mut BTreeSet<String>,
    ) -> Option<Self> {
        match self {
            Self::Vec(_) | Self::Map { .. } | Self::SlotMap(_) | Self::Channel(_) => {
                Some(self.clone())
            }
            Self::Result { ok, err } => ok
                .owned_container_inner(structs, enums, visited)
                .or_else(|| err.owned_container_inner(structs, enums, visited)),
            Self::Struct(name) if visited.insert(name.clone()) => structs
                .get(name)?
                .fields
                .iter()
                .find_map(|f| f.ty.owned_container_inner(structs, enums, visited)),
            Self::Enum(name) if visited.insert(name.clone()) => enums
                .get(name)?
                .variants
                .iter()
                .flat_map(|v| v.fields.iter())
                .find_map(|t| t.owned_container_inner(structs, enums, visited)),
            _ => None,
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
            Self::Task(elem) => format!("Task[{}]", elem.display_name()),
            Self::CancelToken => "CancelToken".to_string(),
            Self::Channel(elem) => format!("Channel[{}]", elem.display_name()),
            Self::Vec(elem) => format!("Vec[{}]", elem.display_name()),
            Self::Map { key, val } => {
                format!("Map[{}, {}]", key.display_name(), val.display_name())
            }
            Self::TestingT => "testing.T".to_string(),
            Self::Struct(name) | Self::Enum(name) => name.clone(),
        }
    }
}

/// คืน `true` เมื่อค่าของนิพจน์ยังมีเจ้าของอื่นอยู่ (อ่านจากตัวแปร/ฟิลด์/สมาชิก/pointer) ไม่ใช่ค่าชั่วคราวใหม่
#[must_use]
pub fn is_place_expr(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::Index { .. } => true,
        ExprKind::Unary { op, .. } => matches!(op, vex_parser::UnaryOp::Deref),
        ExprKind::Dbg { expr: inner } => is_place_expr(inner),
        _ => false,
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

/// ข้อมูล variant ของ enum (`D-018`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumVariantInfo {
    pub name: String,
    pub fields: Vec<Type>,
    pub span: Span,
}

/// ข้อมูล tagged union `enum` ที่ผ่านการตรวจแล้ว
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumInfo {
    pub name: String,
    pub is_pub: bool,
    pub variants: Vec<EnumVariantInfo>,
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
    enums: BTreeMap<String, EnumInfo>,
    functions: BTreeMap<String, FuncSig>,
    profile: BuildProfile,
    /// capability ที่ผู้ใช้ประกาศใน `vex.toml` (`D-019`); `None` = single-file mode
    allowed_capabilities: Option<BTreeSet<String>>,
}

impl CheckedProgram {
    /// สร้างข้อมูลโปรแกรมที่ผ่านการตรวจชนิดแล้วสำหรับส่งเข้า Stage 2 ownership verifier
    pub(crate) fn new(
        structs: BTreeMap<String, StructInfo>,
        enums: BTreeMap<String, EnumInfo>,
        functions: BTreeMap<String, FuncSig>,
        profile: BuildProfile,
        allowed_capabilities: Option<BTreeSet<String>>,
    ) -> Self {
        Self {
            structs,
            enums,
            functions,
            profile,
            allowed_capabilities,
        }
    }

    /// ตารางนิยาม `struct` ทั้งหมดในโปรแกรม
    #[must_use]
    pub fn structs(&self) -> &BTreeMap<String, StructInfo> {
        &self.structs
    }

    /// ตารางนิยาม `enum` ทั้งหมดในโปรแกรม
    #[must_use]
    pub fn enums(&self) -> &BTreeMap<String, EnumInfo> {
        &self.enums
    }

    /// ตาราง signature ฟังก์ชันทั้งหมดในโปรแกรม (รวม `extern "C"`)
    #[must_use]
    pub fn functions(&self) -> &BTreeMap<String, FuncSig> {
        &self.functions
    }

    /// capability ที่อนุญาต (`None` = single-file mode ไม่จำกัด)
    #[must_use]
    pub fn allowed_capabilities(&self) -> Option<&BTreeSet<String>> {
        self.allowed_capabilities.as_ref()
    }

    /// ตรวจสิทธิ์ capability แบบ fail-closed (`D-019`)
    #[must_use]
    pub fn has_capability(&self, cap: &str) -> bool {
        self.allowed_capabilities
            .as_ref()
            .is_none_or(|set| set.contains(cap))
    }

    /// โปรไฟล์การคอมไพล์ (`Dev` หรือ `Release`)
    #[must_use]
    pub const fn profile(&self) -> BuildProfile {
        self.profile
    }
}
