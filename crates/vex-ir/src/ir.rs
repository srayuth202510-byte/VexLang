//! โครงสร้างข้อมูลกลางแบบ SSA IR ของภาษา Vex (`docs/spec/01-mvp.md` §6)
//!
//! ทุก instruction และ terminator เก็บ `Span` จริงจากซอร์สโค้ดเพื่อสร้าง
//! source-mapped panic และตาราง DWARF line table ใน backend (`P4`)

use vex_diag::Span;
use vex_sema::{BuildProfile, FloatOp, Type};

/// ตัวระบุค่า SSA ภายในฟังก์ชันหนึ่ง (ต้องถูกนิยามครั้งเดียวและ dominate ทุกจุดใช้งาน)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValueId(pub u32);

/// ตัวระบุ basic block ภายในฟังก์ชันหนึ่ง
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(pub u32);

/// ตัวระบุ stack slot สำหรับตัวแปรท้องถิ่น (`:=`, `var`, พารามิเตอร์ และ temp ของ short-circuit)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SlotId(pub u32);

/// ตัวระบุโครงสร้าง `struct` ในตารางโมดูล
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StructId(pub u32);

/// ตัวระบุ `enum` ในตารางโมดูล (`D-018`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnumId(pub u32);

/// ตัวระบุฟังก์ชันภาษา Vex ในตารางโมดูล
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FuncId(pub u32);

/// ตัวระบุฟังก์ชัน `extern "C"` ในตารางโมดูล
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExternId(pub u32);

/// ตัวระบุ layout ของชนิด built-in `Result[T, E]` ในตารางโมดูล
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResultId(pub u32);

/// ตัวระบุข้อความใน string pool (backend สามารถเติม `\0` ใน rodata เมื่อสร้าง `StrPtr` ให้ C ABI)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StringId(pub u32);

/// ชนิดข้อมูลระดับ Vex IR (สอดคล้องกับ `vex_sema::Type` แต่ใช้ `StructId`/`ResultId` แทนชื่อ)
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IrType {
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
    Ptr,
    Str,
    Slice,
    Result(ResultId),
    Struct(StructId),
    Enum(EnumId),
    Void,
}

impl IrType {
    /// ตรวจว่าเป็นจำนวนเต็มแบบมีเครื่องหมายหรือไม่
    #[must_use]
    pub const fn is_signed_int(self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 | Self::Isize
        )
    }

    /// ตรวจว่าเป็นจำนวนเต็มหรือไม่
    #[must_use]
    pub const fn is_int(self) -> bool {
        matches!(
            self,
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
        )
    }

    /// ตรวจว่าเป็นจำนวนทศนิยมหรือไม่
    #[must_use]
    pub const fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    /// ตรวจว่าเป็นชนิด scalar ที่ใช้กับ `Select` (`cmov`) ได้หรือไม่
    #[must_use]
    pub const fn is_selectable_scalar(self) -> bool {
        self.is_numeric() || matches!(self, Self::Bool | Self::Ptr)
    }

    /// ตรวจว่าเป็นชนิดตัวเลขหรือไม่
    #[must_use]
    pub const fn is_numeric(self) -> bool {
        self.is_int() || self.is_float()
    }

    /// ตรวจว่าเป็นค่าเดี่ยวขนาด 8 ไบต์ที่ส่งในรีจิสเตอร์เดียวได้หรือไม่
    ///
    /// `struct` และ `enum` ขนาด 8 ไบต์ไม่นับ เพราะ backend ถือเป็นที่อยู่ ไม่ใช่ตัวค่า
    #[must_use]
    pub const fn is_word8(self) -> bool {
        matches!(
            self,
            Self::I64 | Self::U64 | Self::Isize | Self::Usize | Self::F64 | Self::Ptr
        )
    }

    /// คำนวณ `(size, align)` หน่วยเป็นไบต์ตามการจัดวางแบบ C (เป้าหมาย 64-bit)
    #[must_use]
    pub fn size_and_align(self, structs: &[IrStruct]) -> (u32, u32) {
        self.size_and_align_with(structs, &[], &[])
    }

    /// คำนวณ `(size, align)` โดยรองรับตาราง layout ของ `Result[T, E]` และ `enum` ด้วย
    #[must_use]
    pub fn size_and_align_with(
        self,
        structs: &[IrStruct],
        results: &[IrResult],
        enums: &[IrEnum],
    ) -> (u32, u32) {
        match self {
            Self::Void => (0, 1),
            Self::I8 | Self::U8 | Self::Bool => (1, 1),
            Self::I16 | Self::U16 => (2, 2),
            Self::I32 | Self::U32 | Self::F32 => (4, 4),
            Self::I64 | Self::U64 | Self::Isize | Self::Usize | Self::F64 | Self::Ptr => (8, 8),
            // str และ []T แทนด้วย slice 2 word: { ptr, len }
            Self::Str | Self::Slice => (16, 8),
            Self::Result(id) => results
                .get(id.0 as usize)
                .map_or((0, 1), |r| (r.size, r.align)),
            Self::Struct(id) => structs
                .get(id.0 as usize)
                .map_or((0, 1), |st| (st.size, st.align)),
            Self::Enum(id) => enums
                .get(id.0 as usize)
                .map_or((0, 1), |en| (en.size, en.align)),
        }
    }

    /// แปลง `vex_sema::Type` เป็น `IrType` (pointer ทุกชนิดยุบเป็น `IrType::Ptr`)
    #[must_use]
    pub fn from_sema(
        ty: &Type,
        struct_ids: &std::collections::BTreeMap<String, StructId>,
    ) -> Option<Self> {
        match ty {
            Type::I8 => Some(Self::I8),
            Type::I16 => Some(Self::I16),
            Type::I32 => Some(Self::I32),
            Type::I64 => Some(Self::I64),
            Type::Isize => Some(Self::Isize),
            Type::U8 => Some(Self::U8),
            Type::U16 => Some(Self::U16),
            Type::U32 => Some(Self::U32),
            Type::U64 => Some(Self::U64),
            Type::Usize => Some(Self::Usize),
            Type::F32 => Some(Self::F32),
            Type::F64 => Some(Self::F64),
            Type::Bool => Some(Self::Bool),
            Type::Str => Some(Self::Str),
            Type::Void => Some(Self::Void),
            Type::ConstPtr(_) | Type::MutPtr(_) => Some(Self::Ptr),
            Type::Slice(_) => Some(Self::Slice),
            // `SlotMap[T]`/`Handle[T]` และ `Result[T, E]` resolve ผ่าน ModuleLowerer
            Type::Handle(_) => Some(Self::U64),
            Type::SlotMap(_)
            | Type::Vec(_)
            | Type::Map { .. }
            | Type::Task(_)
            | Type::CancelToken
            | Type::Channel(_) => Some(Self::Ptr),
            Type::TestingT => Some(Self::U64),
            Type::Result { .. } => None,
            Type::Struct(name) => struct_ids.get(name).copied().map(Self::Struct),
            // Enum ถูก resolve ใน ModuleLowerer เช่นเดียวกับ Result
            Type::Enum(_) => None,
        }
    }
}

/// โหมดจัดการ integer overflow ของคำสั่ง `+`, `-`, `*`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowMode {
    /// ตรวจ overflow และ panic พร้อม span ใน dev build
    Checked,
    /// wrap-around แบบ 2's complement (`+%`, `-%`, `*%`)
    Wrap,
}

/// ชนิดตัวดำเนินการคำนวณ/บิตระดับ IR
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOpKind {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

/// ชนิดตัวดำเนินการเปรียบเทียบระดับ IR
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// ฟิลด์ของ `struct` พร้อม byte offset ที่จัดแนว (aligned) แล้ว
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrField {
    pub name: String,
    pub ty: IrType,
    pub offset: u32,
}

/// โครงสร้าง `struct` ระดับ IR พร้อมขนาดรวมและ alignment แบบ C
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrStruct {
    pub id: StructId,
    pub name: String,
    pub fields: Vec<IrField>,
    pub size: u32,
    pub align: u32,
    pub span: Span,
}

/// Layout ของ tagged union built-in `Result[T, E]` (`tag: u8` ที่ offset 0, payload ที่ `payload_offset`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrResult {
    pub id: ResultId,
    pub ok: IrType,
    pub err: IrType,
    pub payload_offset: u32,
    pub size: u32,
    pub align: u32,
}

/// หนึ่ง variant ของ `enum` พร้อม offset ของแต่ละฟิลด์
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrEnumVariant {
    pub name: String,
    pub tag: u32,
    pub fields: Vec<IrType>,
    pub field_offsets: Vec<u32>,
}

/// Layout ของ `enum` แบบ tagged union (`tag: u8` offset 0 + payload)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrEnum {
    pub id: EnumId,
    pub name: String,
    pub variants: Vec<IrEnumVariant>,
    pub payload_offset: u32,
    pub size: u32,
    pub align: u32,
    pub span: Span,
}

/// ลายเซ็นฟังก์ชัน `extern "C"` ระดับ IR
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrExternFn {
    pub id: ExternId,
    pub name: String,
    pub params: Vec<IrType>,
    pub ret: IrType,
    pub is_variadic: bool,
    pub span: Span,
}

/// ช่องเก็บข้อมูลบน stack ของฟังก์ชัน
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrLocalSlot {
    pub id: SlotId,
    pub name: String,
    pub ty: IrType,
    pub span: Span,
}

/// พารามิเตอร์ขาเข้าของฟังก์ชัน (นิยาม `val` ณ ต้น entry block `BlockId(0)`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrParam {
    pub name: String,
    pub ty: IrType,
    pub val: ValueId,
    /// ชนิดของค่าที่ `val` ชี้อยู่ เมื่อเป็นพารามิเตอร์ `inout`
    pub inout: Option<IrType>,
    pub span: Span,
}

/// หนึ่งคำสั่ง SSA ภายใน basic block
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrInst {
    /// `Some(ValueId)` เมื่อคำสั่งสร้างผลลัพธ์; `None` สำหรับคำสั่ง side-effect (`Store`, call คืน `Void`)
    pub result: Option<ValueId>,
    pub result_ty: IrType,
    pub kind: IrInstKind,
    pub span: Span,
}

/// ชนิด event สำหรับ IR-level structured execution trace (`D-021`, metadata เท่านั้นตาม `INH-002`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceEventKind {
    FuncEnter,
    FuncExit,
    Branch,
}

impl TraceEventKind {
    /// แปลงชนิด trace event เป็นรหัส `u8` สำหรับส่งข้ามไปยัง runtime/ABI
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::FuncEnter => 0,
            Self::FuncExit => 1,
            Self::Branch => 2,
        }
    }

    /// คืนชื่อชนิด trace event สำหรับรายงาน JSON
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FuncEnter => "func_enter",
            Self::FuncExit => "func_exit",
            Self::Branch => "branch",
        }
    }
}

/// รูปแบบตัวเลขของ `std/fmt` (`D-062`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FmtKind {
    Fixed = 0,
    Int = 1,
    Uint = 2,
    Hex = 3,
}

impl FmtKind {
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// รายการ built-in stdlib calls ระดับ IR (`D-022`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdOp {
    TextUtf8ByteLen,
    TextUtf8CodepointCount,
    TextUtf8GraphemeCount,
    TextGraphemeNext,
    TextNfc,
    TextIsValidUtf8,
    /// คัดลอกช่วงไบต์ที่ตรวจ UTF-8 แล้วลง `@arena` (`D-029`)
    TextFromUtf8,
    IoPrint,
    IoPrintln,
    IoEprint,
    /// พิมพ์จำนวนเต็มที่ขยายเป็น 64 บิตแล้ว (`D-029`)
    IoPrintInt {
        signed: bool,
        stderr: bool,
    },
    IoPrintBool {
        stderr: bool,
    },
    /// พิมพ์ `f32` (`single`) หรือ `f64` (`D-031`)
    IoPrintFloat {
        single: bool,
        stderr: bool,
    },
    IoReadLine,
    OsArgs,
    OsGetenv,
    OsExit,
    ClockNowMs,
    NetTcpConnect,
    /// `D-056`
    FsExists,
    /// จองชื่อใน `@arena` ตัวแรก แล้วต่อเข้า `Vec[str]` ตัวที่สาม
    FsReadDir,
    FsIsDir,
    FsCreateDir,
    FsRemoveFile,
    FsRemoveDir,
    FsRename,
    FsReadFile,
    /// `D-061`
    FsReadToVec,
    /// เนื้อหาเป็น `str` เมื่อ `text` ไม่งั้นเป็น `[]u8`
    FsWriteFile {
        text: bool,
        append: bool,
    },
    /// `D-060`
    ProcessRun,
    ProcessRunIn,
    ProcessCapture,
    ProcessCaptureIn,
    /// `D-062`
    FmtAppend {
        kind: FmtKind,
    },
    /// จองผลลัพธ์ใน `@arena` ตัวแรก
    FmtArena {
        kind: FmtKind,
    },
}

impl StdOp {
    /// ชนิดอาร์กิวเมนต์ที่ runtime รับ · ใช้ทั้งตอน lowering และ verifier (`BUG-023`)
    pub fn param_types(self) -> &'static [IrType] {
        match self {
            Self::TextGraphemeNext => &[IrType::Str, IrType::Usize],
            Self::TextFromUtf8 => &[IrType::Ptr, IrType::Slice, IrType::Usize, IrType::Usize],
            Self::FsReadDir => &[IrType::Ptr, IrType::Str, IrType::Ptr],
            Self::IoPrintInt { signed: true, .. } => &[IrType::I64],
            Self::IoPrintInt { signed: false, .. } => &[IrType::U64],
            Self::IoPrintBool { .. } => &[IrType::Bool],
            Self::IoPrintFloat { single: true, .. } => &[IrType::F32],
            Self::IoPrintFloat { single: false, .. } => &[IrType::F64],
            Self::OsExit => &[IrType::I32],
            Self::FsRename | Self::FsWriteFile { text: true, .. } => &[IrType::Str, IrType::Str],
            Self::FsReadFile | Self::FsWriteFile { text: false, .. } => {
                &[IrType::Str, IrType::Slice]
            }
            Self::FsReadToVec => &[IrType::Str, IrType::Ptr, IrType::Usize],
            Self::ProcessRun => &[IrType::Slice],
            Self::ProcessRunIn => &[IrType::Str, IrType::Slice],
            Self::ProcessCapture => &[IrType::Slice, IrType::Ptr, IrType::Ptr, IrType::Usize],
            Self::ProcessCaptureIn => &[
                IrType::Str,
                IrType::Slice,
                IrType::Ptr,
                IrType::Ptr,
                IrType::Usize,
            ],
            Self::FmtAppend { kind } | Self::FmtArena { kind } => match kind {
                FmtKind::Fixed => &[IrType::Ptr, IrType::F64, IrType::Usize],
                FmtKind::Int => &[IrType::Ptr, IrType::I64, IrType::Usize],
                FmtKind::Uint | FmtKind::Hex => &[IrType::Ptr, IrType::U64, IrType::Usize],
            },
            Self::IoReadLine | Self::OsArgs | Self::ClockNowMs => &[],
            Self::TextUtf8ByteLen
            | Self::TextUtf8CodepointCount
            | Self::TextUtf8GraphemeCount
            | Self::TextNfc
            | Self::TextIsValidUtf8
            | Self::IoPrint
            | Self::IoPrintln
            | Self::IoEprint
            | Self::OsGetenv
            | Self::NetTcpConnect
            | Self::FsExists
            | Self::FsIsDir
            | Self::FsCreateDir
            | Self::FsRemoveFile
            | Self::FsRemoveDir => &[IrType::Str],
        }
    }
}

/// ชนิดของค่าที่แปลงเป็นข้อความได้ (`io.print*`, `arena_str`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    Str,
    Bool,
    /// ขยายเป็น 64 บิตแล้ว
    Int {
        signed: bool,
    },
    Float {
        single: bool,
    },
}

impl TextKind {
    /// คืน `IrType` ที่สอดคล้องกับค่าที่แปลงแล้วสำหรับส่งเข้า runtime
    #[must_use]
    pub const fn ir_type(self) -> IrType {
        match self {
            Self::Str => IrType::Str,
            Self::Bool => IrType::Bool,
            Self::Int { signed: true } => IrType::I64,
            Self::Int { signed: false } => IrType::U64,
            Self::Float { single: true } => IrType::F32,
            Self::Float { single: false } => IrType::F64,
        }
    }
}

/// ชนิด container สำหรับ `LiveTransfer` ข้าม thread (`D-041`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    Vec = 0,
    Map = 1,
    SlotMap = 2,
    Channel = 3,
}

/// รายละเอียดคำสั่ง SSA แต่ละชนิด
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrInstKind {
    ConstInt {
        ty: IrType,
        bits: u64,
    },
    ConstFloat {
        ty: IrType,
        /// เก็บ IEEE-754 bits ของ f32/f64 เพื่อให้ `Eq` ทำงานแม่นยำกับ NaN/-0.0
        bits: u64,
    },
    ConstBool(bool),
    ConstStr {
        string_id: StringId,
    },
    /// คืน pointer ชี้ไปยัง stack slot
    SlotAddr {
        slot: SlotId,
    },
    /// คำนวณ pointer ไปยังฟิลด์ของ struct จาก `base_ptr`
    FieldAddr {
        base_ptr: ValueId,
        struct_id: StructId,
        field_idx: u32,
    },
    /// อ่านค่าชนิด `ty` จาก pointer
    Load {
        ptr: ValueId,
        ty: IrType,
    },
    /// เขียนค่าลง pointer
    Store {
        ptr: ValueId,
        val: ValueId,
        ty: IrType,
    },
    /// รากที่สอง การปัดเศษ หรือการอ่าน bit ของ `F64` ซึ่ง IEEE 754 กำหนดผลไว้ทุก bit (`D-055`)
    FloatUnary {
        op: FloatOp,
        operand: ValueId,
    },
    UnaryNeg {
        ty: IrType,
        operand: ValueId,
    },
    UnaryNot {
        operand: ValueId,
    },
    BinOp {
        op: BinOpKind,
        ty: IrType,
        overflow: OverflowMode,
        lhs: ValueId,
        rhs: ValueId,
    },
    Cmp {
        op: CmpOp,
        ty: IrType,
        lhs: ValueId,
        rhs: ValueId,
    },
    /// เลือกระหว่าง `then_val` กับ `else_val` ตาม `cond` โดยไม่แตกกิ่ง (`cmov`)
    Select {
        ty: IrType,
        cond: ValueId,
        then_val: ValueId,
        else_val: ValueId,
    },
    Cast {
        from: IrType,
        to: IrType,
        val: ValueId,
        signed: bool,
    },
    StructInit {
        struct_id: StructId,
        fields: Vec<ValueId>,
    },
    /// สร้างค่า `enum` ตาม variant (tag = ลำดับ variant)
    EnumInit {
        enum_id: EnumId,
        variant: u32,
        fields: Vec<ValueId>,
    },
    /// อ่าน tag (`u32`) ของ `enum`
    EnumTag {
        val: ValueId,
        enum_id: EnumId,
    },
    /// อ่านฟิลด์ payload ของ `enum` ตาม `variant` และ `field_idx`
    EnumFieldGet {
        val: ValueId,
        enum_id: EnumId,
        variant: u32,
        field_idx: u32,
    },
    FieldGet {
        base: ValueId,
        struct_id: StructId,
        field_idx: u32,
    },
    /// ดึง pointer (`*const u8`) ของ `str`
    StrPtr {
        val: ValueId,
    },
    /// ดึงความยาว (`usize`) ของ `str`
    StrLen {
        val: ValueId,
    },
    Call {
        func_id: FuncId,
        args: Vec<ValueId>,
    },
    CallExtern {
        extern_id: ExternId,
        args: Vec<ValueId>,
    },
    /// พิมพ์ค่าดีบักออก `stderr` แล้วคืนค่าเดิม (ห้ามปรากฏในโปรไฟล์ `Release`)
    DbgPrint {
        label_id: StringId,
        ty_name_id: StringId,
        val: ValueId,
        val_ty: IrType,
    },
    /// สร้างค่า `Result::Ok(val)` (tag = 0)
    ResultOk {
        result_id: ResultId,
        val: Option<ValueId>,
    },
    /// สร้างค่า `Result::Err(val)` (tag = 1)
    ResultErr {
        result_id: ResultId,
        val: Option<ValueId>,
    },
    /// อ่าน tag ของ `Result[T, E]` (`0` = Ok, `1` = Err)
    ResultTag {
        val: ValueId,
        result_id: ResultId,
    },
    /// ดึง payload ฝั่ง `Ok` จาก `Result[T, E]`
    ResultUnwrapOk {
        val: ValueId,
        result_id: ResultId,
    },
    /// ดึง payload ฝั่ง `Err` จาก `Result[T, E]`
    ResultUnwrapErr {
        val: ValueId,
        result_id: ResultId,
    },
    /// ล้าง zero-alloc Error Return Trace ring buffer เมื่อเริ่มสร้าง `Err(...)`
    ErrTraceClear,
    /// บันทึกตำแหน่ง `(file, line, col)` ลง ring buffer (`is_origin = true` สำหรับ `Err`, `false` สำหรับ `?`)
    ErrTracePush {
        is_origin: bool,
    },
    /// ดึง pointer ของ slice (`[]T`)
    SlicePtr {
        val: ValueId,
    },
    /// ดึงความยาว (`usize`) ของ slice (`[]T`)
    SliceLen {
        val: ValueId,
    },
    /// อ่านสมาชิก `slice[index]` พร้อม bounds check (`E0910`)
    SliceIndex {
        slice: ValueId,
        index: ValueId,
        elem_ty: IrType,
    },
    /// ตัดช่วง `base[start:end]` ของ `str`/`[]T` โดยไม่คัดลอก (`E0910` เมื่อช่วงผิดหรือตัดกลางตัวอักษร, `D-032`)
    ///
    /// `elem_ty` เป็น `None` เมื่อ `base` เป็น `str`
    SliceRange {
        base: ValueId,
        start: Option<ValueId>,
        end: Option<ValueId>,
        elem_ty: Option<IrType>,
    },
    /// คืน address ของสมาชิก `slice[index]` พร้อม bounds check (`E0910`) สำหรับส่ง `inout s[i]`
    SliceIndexAddr {
        slice: ValueId,
        index: ValueId,
        elem_ty: IrType,
    },
    /// เขียนค่าลงสมาชิก `slice[index]` พร้อม bounds check (`E0910`)
    SliceIndexStore {
        slice: ValueId,
        index: ValueId,
        val: ValueId,
        elem_ty: IrType,
    },
    /// เปิดขอบเขต `@arena(size[, zero_on_free])` และคืน arena handle (`IrType::Ptr`)
    ArenaEnter {
        region_id: u32,
        size: ValueId,
        zero_on_free: bool,
    },
    /// จอง `[]T` จาก `@arena` handle ที่ครอบอยู่
    ArenaAlloc {
        handle: ValueId,
        len: ValueId,
        elem_size: u32,
        elem_align: u32,
    },
    /// ต่อหลายค่าเป็น `str` เดียวใน `@arena` ด้วยการจองครั้งเดียว (`D-032`)
    ArenaConcat {
        handle: ValueId,
        parts: Vec<(TextKind, ValueId)>,
    },
    /// คัดลอก `str` ลง `@arena` handle ที่ครอบอยู่ (ห้าม log payload เมื่อ `zero_on_free`)
    ArenaCopyStr {
        handle: ValueId,
        src: ValueId,
    },
    /// ปิดขอบเขต `@arena` (volatile zero-wipe ก่อน free หาก `zero_on_free = true`)
    ArenaExit {
        handle: ValueId,
        region_id: u32,
        zero_on_free: bool,
    },
    /// จอง buffer บน stack ด้วยขนาดและ alignment คงที่ (`IrType::Ptr`)
    StackAlloc {
        size: u32,
        align: u32,
    },
    /// เลื่อน pointer ไปข้างหน้า `offset` ไบต์ (`IrType::Ptr`)
    PtrOffset {
        base: ValueId,
        offset: u32,
    },
    /// เปิดขอบเขต `@scope` และคืน scope handle (`IrType::Ptr`, `D-041`)
    ScopeEnter,
    /// ปิดขอบเขต `@scope` พร้อม join ทุก task ที่ยังไม่จบ (`D-041`)
    ScopeExit {
        scope: ValueId,
        early: bool,
    },
    /// แตก task ขนานลง OS thread โดยส่ง packed payload และ thunk (`IrType::Ptr`, `D-041`)
    TaskSpawn {
        scope: ValueId,
        thunk_func: FuncId,
        drop_thunk_func: Option<FuncId>,
        payload_ptr: ValueId,
        payload_len: u32,
        result_offset: u32,
        result_size: u32,
    },
    /// รอ `Task[T]` จบและคัดลอกผลลัพธ์ลง `result_ptr` (ถ้า `result_size > 0`)
    TaskJoin {
        task: ValueId,
        result_ptr: Option<ValueId>,
        result_size: u32,
    },
    /// แยก/แนบ `Live` node ของ container ข้าม `threadlocal var live` (`D-041`)
    LiveTransfer {
        ptr: ValueId,
        kind: ContainerKind,
        attach: bool,
    },
    /// อ่านสถานะยกเลิกของ `@scope` จาก `CancelToken` (`IrType::Bool`, `D-041`)
    ScopeIsCancelled {
        scope: ValueId,
    },
    /// ตั้งสถานะยกเลิกและปลุก `Channel` ที่รออยู่ใน `@scope` (`D-041`)
    ScopeCancel {
        scope: ValueId,
    },
    /// สร้าง bounded `Channel[T]` ใหม่ (`IrType::Ptr`, `D-041`)
    ChanNew {
        cap: ValueId,
        elem_size: u32,
        elem_align: u32,
        drop_elem_thunk: Option<FuncId>,
    },
    /// ส่งค่าเข้า bounded `Channel[T]` คืน `Result[void, str]` (`D-041`)
    ChanSend {
        chan: ValueId,
        val: Option<ValueId>,
        elem_ty: IrType,
        result_id: ResultId,
    },
    /// รับค่าจาก bounded `Channel[T]` คืน `Result[T, str]` (`D-041`)
    ChanRecv {
        chan: ValueId,
        elem_ty: IrType,
        result_id: ResultId,
    },
    /// ปิด bounded `Channel[T]` แบบ idempotent (`D-041`)
    ChanClose {
        chan: ValueId,
    },
    /// คืนหน่วยความจำของ bounded `Channel[T]` (`D-041`)
    ChanFree {
        chan: ValueId,
    },
    /// สร้าง `SlotMap[T]` ใหม่ (pointer handle)
    SlotMapNew {
        cap: ValueId,
        elem_size: u32,
        elem_align: u32,
        zero_on_free: bool,
    },
    /// แทรกค่าลง `SlotMap[T]` และคืน generational `Handle[T]` (`u64`)
    SlotMapInsert {
        map: ValueId,
        val: ValueId,
        elem_ty: IrType,
    },
    /// ลบสมาชิกจาก `SlotMap[T]` (เพิ่ม generation และ wipe หาก `zero_on_free`)
    SlotMapRemove {
        map: ValueId,
        handle: ValueId,
    },
    /// อ่านสมาชิกจาก `SlotMap[T]` คืน `Result[T, str]` (dev build panic `E0911` พร้อม origin หาก stale)
    SlotMapGet {
        map: ValueId,
        handle: ValueId,
        result_id: ResultId,
        elem_ty: IrType,
    },
    /// คืนจำนวนสมาชิกที่ยังใช้งานอยู่ใน `SlotMap[T]`
    SlotMapLen {
        map: ValueId,
    },
    /// คืนหน่วยความจำของ `SlotMap[T]` (volatile zero-wipe ก่อน free หาก `zero_on_free`)
    SlotMapFree {
        map: ValueId,
    },
    /// อ่านไบต์ที่ตำแหน่ง `index` จาก `str` พร้อม bounds check (`E0910`)
    StrByteAt {
        val: ValueId,
        index: ValueId,
    },
    /// บันทึกความล้มเหลวของเทสต์จาก `t.Fail(msg)`
    TestFail {
        msg: ValueId,
    },
    /// ตรวจเงื่อนไขจาก `t.Assert(cond, msg)` (หาก `cond == false` ให้เรียก `__vex_test_fail`)
    TestAssert {
        cond: ValueId,
        msg: ValueId,
    },
    /// บันทึก metadata event ลง bounded ring buffer 256 รายการ (ห้ามมี payload ตาม `INH-002`)
    TraceEvent {
        kind: TraceEventKind,
        func_id: FuncId,
        block_id: BlockId,
    },
    /// เรียก built-in standard library function (`D-022`)
    StdCall {
        op: StdOp,
        args: Vec<ValueId>,
        result_id: Option<ResultId>,
    },
    /// สร้าง `Vec[T]` ใหม่ (pointer handle)
    VecNew {
        cap: ValueId,
        elem_size: u32,
        elem_align: u32,
    },
    /// เพิ่มสมาชิกท้าย `Vec[T]`
    VecPush {
        vec: ValueId,
        val: ValueId,
        elem_ty: IrType,
    },
    /// ต่อหลายค่าเป็นข้อความท้าย `Vec[u8]` โดยขยายที่เก็บไม่เกินหนึ่งครั้ง (`D-057`)
    VecAppendText {
        vec: ValueId,
        parts: Vec<(TextKind, ValueId)>,
    },
    /// อ่านสมาชิก `Vec[T]` คืน `Result[T, str]`
    VecGet {
        vec: ValueId,
        index: ValueId,
        result_id: ResultId,
        elem_ty: IrType,
    },
    /// เอาตัวท้ายของ `Vec[T]` ออก คืน `Result[T, str]`
    VecPop {
        vec: ValueId,
        result_id: ResultId,
        elem_ty: IrType,
    },
    /// คืนความยาวของ `Vec[T]`
    VecLen {
        vec: ValueId,
    },
    /// ไบต์ทั้งหมดของ `Vec[u8]` เป็น slice ใช้ได้ถึงก่อน `Vec` เปลี่ยนครั้งถัดไปเท่านั้น (`D-057`)
    VecBytes {
        vec: ValueId,
    },
    /// คืนหน่วยความจำของ `Vec[T]`
    VecFree {
        vec: ValueId,
    },
    /// สร้าง `Map[K, V]` ใหม่ (pointer handle)
    MapNew {
        cap: ValueId,
        key_is_str: bool,
        key_size: u32,
        val_size: u32,
        val_align: u32,
    },
    /// แทรกหรือทับค่าใน `Map[K, V]`
    MapInsert {
        map: ValueId,
        key: ValueId,
        val: ValueId,
        key_ty: IrType,
        val_ty: IrType,
    },
    /// อ่านค่าจาก `Map[K, V]` คืน `Result[V, str]`
    MapGet {
        map: ValueId,
        key: ValueId,
        result_id: ResultId,
        key_ty: IrType,
        val_ty: IrType,
    },
    /// คืนจำนวนรายการใน `Map[K, V]`
    MapLen {
        map: ValueId,
    },
    /// คืนหน่วยความจำของ `Map[K, V]`
    MapFree {
        map: ValueId,
    },
}

impl IrInstKind {
    /// เรียก `f` กับทุกค่าที่คำสั่งนี้ใช้
    pub fn for_each_operand(&self, mut f: impl FnMut(ValueId)) {
        self.clone().for_each_operand_mut(|val| f(*val));
    }

    /// เรียก `f` กับทุกค่าที่คำสั่งนี้ใช้ เพื่ออ่านหรือเปลี่ยน
    ///
    /// แจกแจงทุกฟิลด์โดยไม่ใช้ `_` หรือ `..` เพื่อให้คำสั่งหรือฟิลด์ใหม่คอมไพล์ไม่ผ่านจนกว่าจะระบุที่นี่
    pub fn for_each_operand_mut(&mut self, mut f: impl FnMut(&mut ValueId)) {
        match self {
            Self::ConstInt { ty: _, bits: _ }
            | Self::ConstFloat { ty: _, bits: _ }
            | Self::ConstBool(_)
            | Self::ConstStr { string_id: _ }
            | Self::SlotAddr { slot: _ }
            | Self::ErrTraceClear
            | Self::ErrTracePush { is_origin: _ }
            | Self::TraceEvent {
                kind: _,
                func_id: _,
                block_id: _,
            } => {}
            Self::FieldAddr {
                base_ptr,
                struct_id: _,
                field_idx: _,
            } => {
                f(base_ptr);
            }
            Self::Load { ptr, ty: _ } => {
                f(ptr);
            }
            Self::Store { ptr, val, ty: _ } => {
                f(ptr);
                f(val);
            }
            Self::FloatUnary { op: _, operand } => {
                f(operand);
            }
            Self::UnaryNeg { ty: _, operand } => {
                f(operand);
            }
            Self::UnaryNot { operand } => {
                f(operand);
            }
            Self::BinOp {
                op: _,
                ty: _,
                overflow: _,
                lhs,
                rhs,
            } => {
                f(lhs);
                f(rhs);
            }
            Self::Cmp {
                op: _,
                ty: _,
                lhs,
                rhs,
            } => {
                f(lhs);
                f(rhs);
            }
            Self::Select {
                ty: _,
                cond,
                then_val,
                else_val,
            } => {
                f(cond);
                f(then_val);
                f(else_val);
            }
            Self::Cast {
                from: _,
                to: _,
                val,
                signed: _,
            } => {
                f(val);
            }
            Self::StructInit {
                struct_id: _,
                fields,
            } => {
                fields.iter_mut().for_each(&mut f);
            }
            Self::EnumInit {
                enum_id: _,
                variant: _,
                fields,
            } => {
                fields.iter_mut().for_each(&mut f);
            }
            Self::EnumTag { val, enum_id: _ } => {
                f(val);
            }
            Self::EnumFieldGet {
                val,
                enum_id: _,
                variant: _,
                field_idx: _,
            } => {
                f(val);
            }
            Self::FieldGet {
                base,
                struct_id: _,
                field_idx: _,
            } => {
                f(base);
            }
            Self::StrPtr { val } => {
                f(val);
            }
            Self::StrLen { val } => {
                f(val);
            }
            Self::Call { func_id: _, args } => {
                args.iter_mut().for_each(&mut f);
            }
            Self::CallExtern { extern_id: _, args } => {
                args.iter_mut().for_each(&mut f);
            }
            Self::DbgPrint {
                label_id: _,
                ty_name_id: _,
                val,
                val_ty: _,
            } => {
                f(val);
            }
            Self::ResultOk { result_id: _, val } => {
                val.iter_mut().for_each(&mut f);
            }
            Self::ResultErr { result_id: _, val } => {
                val.iter_mut().for_each(&mut f);
            }
            Self::ResultTag { val, result_id: _ } => {
                f(val);
            }
            Self::ResultUnwrapOk { val, result_id: _ } => {
                f(val);
            }
            Self::ResultUnwrapErr { val, result_id: _ } => {
                f(val);
            }
            Self::SlicePtr { val } => {
                f(val);
            }
            Self::SliceLen { val } => {
                f(val);
            }
            Self::SliceIndex {
                slice,
                index,
                elem_ty: _,
            } => {
                f(slice);
                f(index);
            }
            Self::SliceRange {
                base,
                start,
                end,
                elem_ty: _,
            } => {
                f(base);
                start.iter_mut().for_each(&mut f);
                end.iter_mut().for_each(&mut f);
            }
            Self::SliceIndexAddr {
                slice,
                index,
                elem_ty: _,
            } => {
                f(slice);
                f(index);
            }
            Self::SliceIndexStore {
                slice,
                index,
                val,
                elem_ty: _,
            } => {
                f(slice);
                f(index);
                f(val);
            }
            Self::ArenaEnter {
                region_id: _,
                size,
                zero_on_free: _,
            } => {
                f(size);
            }
            Self::ArenaAlloc {
                handle,
                len,
                elem_size: _,
                elem_align: _,
            } => {
                f(handle);
                f(len);
            }
            Self::ArenaConcat { handle, parts } => {
                f(handle);
                parts.iter_mut().for_each(|(_, v)| f(v));
            }
            Self::ArenaCopyStr { handle, src } => {
                f(handle);
                f(src);
            }
            Self::ArenaExit {
                handle,
                region_id: _,
                zero_on_free: _,
            } => {
                f(handle);
            }
            Self::StackAlloc { .. } | Self::ScopeEnter => {}
            Self::PtrOffset { base, offset: _ } => {
                f(base);
            }
            Self::ScopeExit { scope, early: _ } => {
                f(scope);
            }
            Self::TaskSpawn {
                scope,
                payload_ptr,
                thunk_func: _,
                drop_thunk_func: _,
                payload_len: _,
                result_offset: _,
                result_size: _,
            } => {
                f(scope);
                f(payload_ptr);
            }
            Self::TaskJoin {
                task,
                result_ptr,
                result_size: _,
            } => {
                f(task);
                if let Some(rp) = result_ptr {
                    f(rp);
                }
            }
            Self::LiveTransfer {
                ptr,
                kind: _,
                attach: _,
            } => {
                f(ptr);
            }
            Self::ScopeIsCancelled { scope } | Self::ScopeCancel { scope } => {
                f(scope);
            }
            Self::ChanNew {
                cap,
                elem_size: _,
                elem_align: _,
                drop_elem_thunk: _,
            } => {
                f(cap);
            }
            Self::ChanSend {
                chan,
                val,
                elem_ty: _,
                result_id: _,
            } => {
                f(chan);
                if let Some(v) = val {
                    f(v);
                }
            }
            Self::ChanRecv {
                chan,
                elem_ty: _,
                result_id: _,
            }
            | Self::ChanClose { chan }
            | Self::ChanFree { chan } => {
                f(chan);
            }
            Self::SlotMapNew {
                cap,
                elem_size: _,
                elem_align: _,
                zero_on_free: _,
            } => {
                f(cap);
            }
            Self::SlotMapInsert {
                map,
                val,
                elem_ty: _,
            } => {
                f(map);
                f(val);
            }
            Self::SlotMapRemove { map, handle } => {
                f(map);
                f(handle);
            }
            Self::SlotMapGet {
                map,
                handle,
                result_id: _,
                elem_ty: _,
            } => {
                f(map);
                f(handle);
            }
            Self::SlotMapLen { map } => {
                f(map);
            }
            Self::SlotMapFree { map } => {
                f(map);
            }
            Self::StrByteAt { val, index } => {
                f(val);
                f(index);
            }
            Self::TestFail { msg } => {
                f(msg);
            }
            Self::TestAssert { cond, msg } => {
                f(cond);
                f(msg);
            }
            Self::StdCall {
                op: _,
                args,
                result_id: _,
            } => {
                args.iter_mut().for_each(&mut f);
            }
            Self::VecNew {
                cap,
                elem_size: _,
                elem_align: _,
            } => {
                f(cap);
            }
            Self::VecPush {
                vec,
                val,
                elem_ty: _,
            } => {
                f(vec);
                f(val);
            }
            Self::VecAppendText { vec, parts } => {
                f(vec);
                parts.iter_mut().for_each(|(_, v)| f(v));
            }
            Self::VecGet {
                vec,
                index,
                result_id: _,
                elem_ty: _,
            } => {
                f(vec);
                f(index);
            }
            Self::VecPop {
                vec,
                result_id: _,
                elem_ty: _,
            } => {
                f(vec);
            }
            Self::VecLen { vec } | Self::VecBytes { vec } => {
                f(vec);
            }
            Self::VecFree { vec } => {
                f(vec);
            }
            Self::MapNew {
                cap,
                key_is_str: _,
                key_size: _,
                val_size: _,
                val_align: _,
            } => {
                f(cap);
            }
            Self::MapInsert {
                map,
                key,
                val,
                key_ty: _,
                val_ty: _,
            } => {
                f(map);
                f(key);
                f(val);
            }
            Self::MapGet {
                map,
                key,
                result_id: _,
                key_ty: _,
                val_ty: _,
            } => {
                f(map);
                f(key);
            }
            Self::MapLen { map } => {
                f(map);
            }
            Self::MapFree { map } => {
                f(map);
            }
        }
    }
}

/// คำสั่งปิดท้าย basic block (ต้องมีพอดี 1 ตัวต่อ block)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrTerminator {
    Br {
        target: BlockId,
        span: Span,
    },
    CondBr {
        cond: ValueId,
        then_bb: BlockId,
        else_bb: BlockId,
        span: Span,
    },
    Ret {
        value: Option<ValueId>,
        span: Span,
    },
    Panic {
        code: StringId,
        msg: StringId,
        span: Span,
    },
}

/// หนึ่ง basic block ภายในฟังก์ชัน
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrBlock {
    pub id: BlockId,
    pub insts: Vec<IrInst>,
    pub terminator: Option<IrTerminator>,
}

/// หนึ่งฟังก์ชันภาษา Vex ในระดับ IR
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrFunction {
    pub id: FuncId,
    pub name: String,
    pub params: Vec<IrParam>,
    pub ret: IrType,
    pub slots: Vec<IrLocalSlot>,
    pub blocks: Vec<IrBlock>,
    pub span: Span,
}

impl IrFunction {
    /// ค่า `id` เป็นจำนวนเต็มมีเครื่องหมายหรือไม่ ใช้เลือกวิธีขยายขนาดตาม C ABI
    #[must_use]
    pub fn is_signed_value(&self, id: ValueId) -> bool {
        let params = self.params.iter().map(|p| (Some(p.val), p.ty));
        let insts = self.blocks.iter().flat_map(|b| &b.insts);
        params
            .chain(insts.map(|i| (i.result, i.result_ty)))
            .any(|(val, ty)| val == Some(id) && ty.is_signed_int())
    }

    /// เลข [`ValueId`] แรกที่ยังไม่ถูกใช้
    pub(crate) fn next_value(&self) -> u32 {
        let params = self.params.iter().map(|p| p.val.0);
        let insts = self.blocks.iter().flat_map(|b| &b.insts);
        let results = insts.filter_map(|i| i.result).map(|v| v.0);
        params.chain(results).max().map_or(0, |v| v + 1)
    }
}

/// โครงสร้างภายในก่อนผ่าน `verify::verify_raw_module_with_enums` (ห้าม expose ออกนอก crate โดยตรง)
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawIrModule {
    pub package: String,
    pub span: Span,
    pub profile: BuildProfile,
    pub structs: Vec<IrStruct>,
    pub results: Vec<IrResult>,
    pub externs: Vec<IrExternFn>,
    pub functions: Vec<IrFunction>,
    pub strings: Vec<String>,
}

/// ผลของ `SlotAddr` ที่ใช้เป็นที่อยู่ของ `Load`/`Store` ชนิดเดียวกับตัวแปรเท่านั้น จับคู่กับตัวแปรของมัน
///
/// ตัวแปรที่ถูกส่งที่อยู่ไปที่อื่น เช่น `inout` หรือ `&x` ต้องอยู่บน stack
#[must_use]
pub fn register_slots(func: &IrFunction) -> std::collections::BTreeMap<ValueId, SlotId> {
    use std::collections::{BTreeMap, BTreeSet};

    let types: BTreeMap<SlotId, IrType> = func.slots.iter().map(|s| (s.id, s.ty)).collect();
    let insts = || func.blocks.iter().flat_map(|b| &b.insts);
    let mut addrs: BTreeMap<ValueId, SlotId> = insts()
        .filter_map(|inst| match (&inst.kind, inst.result) {
            (IrInstKind::SlotAddr { slot }, Some(val)) => Some((val, *slot)),
            _ => None,
        })
        .collect();

    let mut in_memory: BTreeSet<SlotId> = BTreeSet::new();
    let mut escape = |val: ValueId| in_memory.extend(addrs.get(&val));
    for inst in insts() {
        match &inst.kind {
            IrInstKind::Load { ptr, ty } | IrInstKind::Store { ptr, ty, .. }
                if addrs.get(ptr).and_then(|slot| types.get(slot)) == Some(ty) =>
            {
                if let IrInstKind::Store { val, .. } = &inst.kind {
                    escape(*val);
                }
            }
            kind => kind.for_each_operand(&mut escape),
        }
    }
    for block in &func.blocks {
        match &block.terminator {
            Some(IrTerminator::CondBr { cond, .. }) => escape(*cond),
            Some(IrTerminator::Ret { value, .. }) => value.iter().copied().for_each(&mut escape),
            Some(IrTerminator::Br { .. } | IrTerminator::Panic { .. }) | None => {}
        }
    }
    addrs.retain(|_, slot| !in_memory.contains(slot));
    addrs
}

/// ปัด `offset` ขึ้นให้เป็นพหุคูณของ `align` (ป้องกัน overflow)
#[must_use]
pub(crate) fn align_up(offset: u32, align: u32) -> u32 {
    let a = align.max(1);
    let rem = offset % a;
    if rem == 0 {
        offset
    } else {
        offset.saturating_add(a - rem)
    }
}
