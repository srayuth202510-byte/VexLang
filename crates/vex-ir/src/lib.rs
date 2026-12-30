#![forbid(unsafe_code)]
//! Vex Mid-level SSA IR พร้อม type-state `IrModule<Verified>` (`P8`)
//!
//! รับเฉพาะ [`TypedAst`] จาก `vex-sema` และต้องผ่าน verifier (`verify::verify_raw_module`)
//! ครบทุก invariant ก่อนคืน `IrModule<Verified>` ที่ฟิลด์ภายในทั้งหมดเป็น private

mod if_convert;
mod inline;
mod ir;
mod lower;
mod rotate;
mod verify;

pub use ir::{
    BinOpKind, BlockId, CmpOp, ContainerKind, EnumId, ExternId, FuncId, IrBlock, IrEnum,
    IrEnumVariant, IrExternFn, IrField, IrFunction, IrInst, IrInstKind, IrLocalSlot, IrParam,
    IrResult, IrStruct, IrTerminator, IrType, OverflowMode, ResultId, SlotId, StdOp, StringId,
    StructId, TextKind, TraceEventKind, ValueId, register_slots,
};

use std::marker::PhantomData;
use vex_diag::{Diagnostic, Span};
use vex_sema::{BuildProfile, TypedAst};

/// สถานะของ IR ที่ผ่านการตรวจสอบโครงสร้าง CFG, SSA dominance และ type ครบแล้ว
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified;

/// โมดูล IR ที่ฟิลด์ภายในเป็น private เพื่อกันการแก้ไขหลังผ่านการตรวจ (`P8`)
///
/// ```compile_fail
/// use vex_ir::{IrModule, Verified};
///
/// fn forge(m: &mut IrModule<Verified>) {
///     m.package = "forged".to_string();
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrModule<State> {
    package: String,
    span: Span,
    profile: BuildProfile,
    structs: Vec<IrStruct>,
    enums: Vec<IrEnum>,
    results: Vec<IrResult>,
    externs: Vec<IrExternFn>,
    functions: Vec<IrFunction>,
    strings: Vec<String>,
    _state: PhantomData<State>,
}

impl<State> IrModule<State> {
    /// ชื่อ package ของโมดูล
    #[must_use]
    pub fn package(&self) -> &str {
        &self.package
    }

    /// ตำแหน่ง `Span` ของการประกาศ `package`
    #[must_use]
    pub fn span(&self) -> &Span {
        &self.span
    }

    /// โปรไฟล์การคอมไพล์ (`Dev` หรือ `Release`) ที่ใช้ตอนสร้างโมดูล
    #[must_use]
    pub const fn profile(&self) -> BuildProfile {
        self.profile
    }

    /// รายการนิยาม `struct` พร้อม C-ABI layout ทั้งหมดในโมดูล
    #[must_use]
    pub fn structs(&self) -> &[IrStruct] {
        &self.structs
    }

    /// รายการนิยาม `enum` (tagged union) พร้อม layout ทั้งหมดในโมดูล
    #[must_use]
    pub fn enums(&self) -> &[IrEnum] {
        &self.enums
    }

    /// รายการ specialization ของ `Result[T, E]` ที่ใช้ในโมดูล
    #[must_use]
    pub fn results(&self) -> &[IrResult] {
        &self.results
    }

    /// รายการฟังก์ชัน `extern "C"` ที่ประกาศในโมดูล
    #[must_use]
    pub fn externs(&self) -> &[IrExternFn] {
        &self.externs
    }

    /// รายการฟังก์ชัน IR ทั้งหมดในโมดูล
    #[must_use]
    pub fn functions(&self) -> &[IrFunction] {
        &self.functions
    }

    /// ตาราง string literal (rodata) ทั้งหมดในโมดูล
    #[must_use]
    pub fn strings(&self) -> &[String] {
        &self.strings
    }
}

/// แปลง [`TypedAst`] เป็น `IrModule<Verified>` พร้อมรัน verifier (fail-closed ตาม P1/P8)
///
/// ไม่สามารถข้าม `vex-sema` ด้วยการส่ง `Ast<Unchecked>` เข้าฟังก์ชันนี้ได้:
///
/// ```compile_fail
/// use vex_diag::Span;
/// use vex_parser::Ast;
///
/// let unchecked = Ast::new_unchecked("billing", Span::point("billing.vex", 1, 1, 0));
/// let _ = vex_ir::lower(unchecked);
/// ```
pub fn lower(ast: TypedAst) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
    let (raw, enums) = lower::lower_typed_ast(ast)?;
    let errors = verify::verify_raw_module_with_enums(&raw, &enums);
    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(IrModule {
        package: raw.package,
        span: raw.span,
        profile: raw.profile,
        structs: raw.structs,
        enums,
        results: raw.results,
        externs: raw.externs,
        functions: raw.functions,
        strings: raw.strings,
        _state: PhantomData,
    })
}

/// แทรกคำสั่ง `TraceEvent` (`FuncEnter`, `Branch`, `FuncExit`) ระดับ IR พร้อม re-verify (`D-021`, `P8`)
///
/// เก็บเฉพาะ metadata (ไม่มีค่าตัวแปรหรือ payload จาก `@arena(..., zero_on_free)` ตาม `INH-002`)
pub fn instrument_trace(module: IrModule<Verified>) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
    let mut functions = module.functions;
    let enums = module.enums;

    for func in &mut functions {
        if let Some(entry_bb) = func.blocks.first_mut() {
            entry_bb.insts.insert(
                0,
                IrInst {
                    result: None,
                    result_ty: IrType::Void,
                    kind: IrInstKind::TraceEvent {
                        kind: TraceEventKind::FuncEnter,
                        func_id: func.id,
                        block_id: entry_bb.id,
                    },
                    span: func.span.clone(),
                },
            );
        }
        for block in &mut func.blocks {
            match &block.terminator {
                Some(IrTerminator::CondBr { span, .. }) => {
                    let event_span = span.clone();
                    block.insts.push(IrInst {
                        result: None,
                        result_ty: IrType::Void,
                        kind: IrInstKind::TraceEvent {
                            kind: TraceEventKind::Branch,
                            func_id: func.id,
                            block_id: block.id,
                        },
                        span: event_span,
                    });
                }
                Some(IrTerminator::Ret { span, .. }) => {
                    let event_span = span.clone();
                    block.insts.push(IrInst {
                        result: None,
                        result_ty: IrType::Void,
                        kind: IrInstKind::TraceEvent {
                            kind: TraceEventKind::FuncExit,
                            func_id: func.id,
                            block_id: block.id,
                        },
                        span: event_span,
                    });
                }
                _ => {}
            }
        }
    }

    let raw = ir::RawIrModule {
        package: module.package,
        span: module.span,
        profile: module.profile,
        structs: module.structs,
        results: module.results,
        externs: module.externs,
        functions,
        strings: module.strings,
    };
    let errors = verify::verify_raw_module(&raw);
    if !errors.is_empty() {
        return Err(errors);
    }
    let errors = verify::verify_raw_module_with_enums(&raw, &enums);
    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(IrModule {
        package: raw.package,
        span: raw.span,
        profile: raw.profile,
        structs: raw.structs,
        enums,
        results: raw.results,
        externs: raw.externs,
        functions: raw.functions,
        strings: raw.strings,
        _state: PhantomData,
    })
}

/// แทนการเรียกฟังก์ชันเล็กด้วยเนื้อฟังก์ชันนั้น พร้อม re-verify (`P8`)
///
/// ทำเฉพาะโปรไฟล์ `Release` เพื่อให้ build แบบ dev ยังตั้ง breakpoint และเห็น stack ครบทุกฟังก์ชัน
/// ห้ามเรียกหลัง [`instrument_trace`] เพราะ event ผูกกับ block เดิม (โมดูลแบบนั้นจะคืนกลับโดยไม่เปลี่ยน)
pub fn inline_small_functions(
    mut module: IrModule<Verified>,
) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
    if module.profile != BuildProfile::Release || !inline::run(&mut module.functions) {
        return Ok(module);
    }
    reverify(module)
}

/// แปลง `if`/`else` แบบสั้นที่ไม่มีผลข้างเคียงเป็น `Select` (`cmov`) พร้อม re-verify (`P8`)
///
/// ทำเฉพาะโปรไฟล์ `Release` และห้ามเรียกหลัง [`instrument_trace`] เพราะ event ผูกกับ block เดิม
pub fn if_convert(mut module: IrModule<Verified>) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
    if module.profile != BuildProfile::Release {
        return Ok(module);
    }
    let mut changed = false;
    for func in &mut module.functions {
        changed |= if_convert::run(func);
    }
    if changed {
        reverify(module)
    } else {
        Ok(module)
    }
}

/// ย้ายการตรวจเงื่อนไขไปท้ายลูป พร้อม re-verify (`P8`)
///
/// ทำเฉพาะโปรไฟล์ `Release` และห้ามเรียกก่อน [`instrument_trace`] ซึ่งนับ event ตาม block เดิม
pub fn rotate_loops(mut module: IrModule<Verified>) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
    if module.profile != BuildProfile::Release {
        return Ok(module);
    }
    let mut changed = false;
    for func in &mut module.functions {
        changed |= rotate::run(func);
    }
    if changed {
        reverify(module)
    } else {
        Ok(module)
    }
}

/// ตรวจโมดูลที่ถูกแก้ใหม่ทั้งหมดก่อนส่งต่อ (fail-closed)
fn reverify(module: IrModule<Verified>) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
    let enums = module.enums;
    let raw = ir::RawIrModule {
        package: module.package,
        span: module.span,
        profile: module.profile,
        structs: module.structs,
        results: module.results,
        externs: module.externs,
        functions: module.functions,
        strings: module.strings,
    };
    let errors = verify::verify_raw_module_with_enums(&raw, &enums);
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(IrModule {
        package: raw.package,
        span: raw.span,
        profile: raw.profile,
        structs: raw.structs,
        enums,
        results: raw.results,
        externs: raw.externs,
        functions: raw.functions,
        strings: raw.strings,
        _state: PhantomData,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vex_lexer::tokenize;
    use vex_parser::{Ast, parse};
    use vex_sema::{CheckOptions, check, check_with_options};

    fn lower_src(src: &str, opts: CheckOptions) -> Result<IrModule<Verified>, Vec<Diagnostic>> {
        let tokens = tokenize("test.vex", src).unwrap();
        let ast = parse("test.vex", &tokens).unwrap();
        let typed = check_with_options(ast, opts)?;
        lower(typed)
    }

    #[test]
    fn lowers_checked_typed_ast_to_verified_ir() {
        let span = Span::point("billing.vex", 1, 1, 0);
        let typed = check(Ast::new_unchecked("billing", span.clone())).unwrap();
        let ir = lower(typed).unwrap();
        assert_eq!(ir.package(), "billing");
        assert_eq!(ir.span(), &span);
    }

    #[test]
    fn lowers_full_phase1_thai_program_and_verifies_layout_and_ops() {
        let src = r#"package main

extern "C" {
    func puts(s *const u8) i32
}

pub type ผู้ใช้ struct {
    pub ชื่อ str
    คะแนน u64
}

pub func เพิ่มคะแนน(u ผู้ใช้, delta u32) u64 {
    รวม := dbg(u.คะแนน +% u64(delta))
    if รวม > 100 {
        return 100
    } else {
        return รวม
    }
}

pub func main() {
    var u = ผู้ใช้ { ชื่อ: "สมชาย", คะแนน: 10 }
    var i u32 = 0
    for i < 3 {
        i = i + 1
    }
    unsafe {
        puts("สวัสดี")
    }
    _ = เพิ่มคะแนน(u, i)
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        assert_eq!(ir.structs().len(), 1);
        let user_st = &ir.structs()[0];
        assert_eq!(user_st.name, "ผู้ใช้");
        // str = 16 bytes (align 8) + u64 = 8 bytes (align 8) => size 24, align 8
        assert_eq!(user_st.size, 24);
        assert_eq!(user_st.align, 8);
        assert_eq!(user_st.fields[0].offset, 0);
        assert_eq!(user_st.fields[1].offset, 16);

        let has_wrap_add = ir.functions().iter().any(|f| {
            f.blocks.iter().any(|b| {
                b.insts.iter().any(|i| {
                    matches!(
                        i.kind,
                        IrInstKind::BinOp {
                            op: BinOpKind::Add,
                            overflow: OverflowMode::Wrap,
                            ..
                        }
                    )
                })
            })
        });
        let has_checked_add = ir.functions().iter().any(|f| {
            f.blocks.iter().any(|b| {
                b.insts.iter().any(|i| {
                    matches!(
                        i.kind,
                        IrInstKind::BinOp {
                            op: BinOpKind::Add,
                            overflow: OverflowMode::Checked,
                            ..
                        }
                    )
                })
            })
        });
        let dbg_inst = ir.functions().iter().find_map(|f| {
            f.blocks.iter().find_map(|b| {
                b.insts.iter().find_map(|i| match i.kind {
                    IrInstKind::DbgPrint { label_id, .. } => Some(label_id),
                    _ => None,
                })
            })
        });
        let has_extern_call = ir.functions().iter().any(|f| {
            f.blocks.iter().any(|b| {
                b.insts
                    .iter()
                    .any(|i| matches!(i.kind, IrInstKind::CallExtern { .. }))
            })
        });
        assert!(has_wrap_add);
        assert!(has_checked_add);
        let label_id = dbg_inst.unwrap();
        assert_eq!(ir.strings()[label_id.0 as usize], "u.คะแนน +% u64(delta)");
        assert!(has_extern_call);
    }

    #[test]
    fn lowers_short_circuit_logic_into_multiple_blocks() {
        let src = r#"package main
func both(a bool, b bool) bool {
    return a && b || !a
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        assert!(ir.functions()[0].blocks.len() >= 5);
    }

    #[test]
    fn lowers_classic_for_with_continue_and_break_and_separate_scope() {
        let src = r#"package main
func sum(n u64) u64 {
    var total u64 = 0
    for var i u64 = 0; i < n; i = i + 1 {
        if i == 2 {
            continue
        }
        if i == 5 {
            break
        }
        i := 10
        total = total + u64(i)
    }
    return total
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        assert_eq!(ir.functions()[0].name, "sum");
    }

    #[test]
    fn lowers_pointers_symmetric_cmp_and_unsafe_expr() {
        let src = r#"package main
type P struct { x i32 }
func f(mp *mut P, n u64) bool {
    unsafe {
        (*mp).x = 7
    }
    var y u64 = unsafe { 1 }
    if 1 < n {
        return y == 1
    }
    return false
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        assert_eq!(ir.functions()[0].name, "f");
    }

    #[test]
    fn inlines_small_leaf_functions_only_in_release() {
        let src = r#"package main
func min(a i64, b i64) i64 {
    if a < b { return a }
    return b
}
func down(n i64) i64 {
    if n <= 0 { return 0 }
    return down(n - 1)
}
func main() i32 {
    var n i64 = 0
    for n < 3 { n += min(1, 2) }
    return i32(min(n, down(n)))
}
"#;
        let calls = |opts, name: &str| -> Vec<String> {
            let ir = inline_small_functions(lower_src(src, opts).unwrap()).unwrap();
            let func = ir.functions().iter().find(|f| f.name == name).unwrap();
            let insts = func.blocks.iter().flat_map(|b| &b.insts);
            insts
                .filter_map(|i| match &i.kind {
                    IrInstKind::Call { func_id, .. } => {
                        Some(ir.functions()[func_id.0 as usize].name.clone())
                    }
                    _ => None,
                })
                .collect()
        };
        assert_eq!(calls(CheckOptions::dev(), "main"), ["min", "down", "min"]);
        assert_eq!(calls(CheckOptions::release(), "main"), ["down"]);
        assert_eq!(calls(CheckOptions::release(), "down"), ["down"]);
    }

    #[test]
    fn loops_test_their_condition_at_the_end_only_in_release() {
        let src = r#"package main
func main() i32 {
    var n i32 = 0
    for n < 9 {
        n += 1
        if n == 3 { continue }
        for var i i32 = 0; i < n && n != 5; i += 1 { n += 1 }
    }
    return n
}
"#;
        // จำนวนการกระโดดกลับแบบไม่มีเงื่อนไข และจำนวนจุดที่ตรวจเงื่อนไข
        let shape = |opts| {
            let ir = rotate_loops(lower_src(src, opts).unwrap()).unwrap();
            let mut shape = (0, 0);
            for block in &ir.functions()[0].blocks {
                match &block.terminator {
                    Some(IrTerminator::Br { target, .. }) if *target <= block.id => shape.0 += 1,
                    Some(IrTerminator::CondBr { .. }) => shape.1 += 1,
                    _ => {}
                }
            }
            shape
        };
        let (dev, release) = (shape(CheckOptions::dev()), shape(CheckOptions::release()));
        assert_eq!(dev.0, 3);
        assert_eq!(release, (0, dev.1 + 3));
    }

    #[test]
    fn release_profile_ir_contains_no_dbg_print() {
        let src = r#"package main
func add(a i64, b i64) i64 {
    return a + b
}
"#;
        let ir = lower_src(src, CheckOptions::release()).unwrap();
        assert_eq!(ir.profile(), BuildProfile::Release);
        let has_dbg = ir.functions().iter().any(|f| {
            f.blocks.iter().any(|b| {
                b.insts
                    .iter()
                    .any(|i| matches!(i.kind, IrInstKind::DbgPrint { .. }))
            })
        });
        assert!(!has_dbg);
    }

    #[test]
    fn lowers_phase2_result_try_and_lifo_defer() {
        let src = r#"package main
func leaf() Result[i64, str] {
    return Err("boom")
}
func mid() Result[i64, str] {
    defer { _ = 1 }
    defer { _ = 2 }
    v := leaf()?
    return Ok(v)
}
func main() Result[void, str] {
    _ = mid()?
    return Ok()
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        assert!(!ir.results().is_empty());
        let has_trace_push = ir.functions().iter().any(|f| {
            f.blocks.iter().any(|b| {
                b.insts
                    .iter()
                    .any(|i| matches!(i.kind, IrInstKind::ErrTracePush { .. }))
            })
        });
        assert!(has_trace_push);
    }

    #[test]
    fn lowers_inout_param_as_ptr_and_verifies() {
        let src = r#"package main
type Point struct { x i64; y i64 }
func swap(inout a i64, inout b i64) {
    tmp := a
    a = b
    b = tmp
}
func main() {
    var p = Point { x: 1, y: 2 }
    swap(inout p.x, inout p.y)
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        let swap = ir.functions().iter().find(|f| f.name == "swap").unwrap();
        assert_eq!(swap.params.len(), 2);
        assert_eq!(swap.params[0].ty, IrType::Ptr);
        assert_eq!(swap.params[1].ty, IrType::Ptr);
    }

    #[test]
    fn lowers_arena_defer_lifo_and_slice_store() {
        let src = r#"package main
func main() usize {
    @arena(4KB, zero_on_free) {
        defer { _ = 1 }
        var buf []i64 = arena_alloc(4)
        buf[0] = 42
        s := arena_str("secret")
        return s.len + usize(buf[0])
    }
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        let insts = &ir.functions()[0].blocks[0].insts;
        assert!(insts.iter().any(|i| matches!(
            i.kind,
            IrInstKind::ArenaEnter {
                zero_on_free: true,
                ..
            }
        )));
        assert!(
            insts
                .iter()
                .any(|i| matches!(i.kind, IrInstKind::ArenaAlloc { .. }))
        );
        assert!(
            insts
                .iter()
                .any(|i| matches!(i.kind, IrInstKind::SliceIndexStore { .. }))
        );
        assert!(
            insts
                .iter()
                .any(|i| matches!(i.kind, IrInstKind::ArenaCopyStr { .. }))
        );
        assert!(insts.iter().any(|i| matches!(
            i.kind,
            IrInstKind::ArenaExit {
                zero_on_free: true,
                ..
            }
        )));
    }

    #[test]
    fn lowers_slotmap_lifecycle_and_verifies() {
        let src = r#"package main
func main() Result[i64, str] {
    var m SlotMap[i64] = slotmap_new(4)
    h := m.Insert(42)
    v := m.Get(h)?
    _ = m.Remove(h)
    return Ok(v + i64(m.Len()))
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        let all_insts: Vec<&IrInstKind> = ir.functions()[0]
            .blocks
            .iter()
            .flat_map(|b| b.insts.iter().map(|i| &i.kind))
            .collect();
        assert!(
            all_insts
                .iter()
                .any(|k| matches!(k, IrInstKind::SlotMapNew { .. }))
        );
        assert!(
            all_insts
                .iter()
                .any(|k| matches!(k, IrInstKind::SlotMapInsert { .. }))
        );
        assert!(
            all_insts
                .iter()
                .any(|k| matches!(k, IrInstKind::SlotMapGet { .. }))
        );
        assert!(
            all_insts
                .iter()
                .any(|k| matches!(k, IrInstKind::SlotMapRemove { .. }))
        );
        assert!(
            all_insts
                .iter()
                .any(|k| matches!(k, IrInstKind::SlotMapLen { .. }))
        );
        assert!(
            all_insts
                .iter()
                .any(|k| matches!(k, IrInstKind::SlotMapFree { .. }))
        );
    }
    #[test]
    fn lowers_phase3_enum_layout_construction_and_tag() {
        let src = r#"package main
type Shape enum {
    Unit
    Circle(i64)
    Rect(i64, i64)
}
func describe(s Shape) i64 {
    if s.tag == 1 { return 7 }
    return 0
}
pub func main() i32 {
    s := Shape.Circle(7)
    if describe(s) == 7 && s.tag == 1 { return 0 }
    return 1
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        assert_eq!(ir.enums().len(), 1);
        let en = &ir.enums()[0];
        assert_eq!(en.name, "Shape");
        // tag u8 at offset 0, payload aligned to 8 => payload offset 8; i64 payload size 8
        assert_eq!(en.size, 24);
        assert_eq!(en.align, 8);
        assert_eq!(en.payload_offset, 8);
        assert_eq!(en.variants.len(), 3);
        assert_eq!(en.variants[0].name, "Unit");
        assert!(en.variants[0].fields.is_empty());
        assert_eq!(en.variants[1].name, "Circle");
        assert_eq!(en.variants[1].fields.len(), 1);
        assert_eq!(en.variants[1].field_offsets, vec![8]);
        assert_eq!(en.variants[2].name, "Rect");
        assert_eq!(en.variants[2].fields.len(), 2);
        assert_eq!(en.variants[2].field_offsets, vec![8, 16]);
        // `Shape.Circle(7)` ต้องถูก rewrite เป็น `EnumVariant` และ emit `EnumInit`
        let main_fn = ir.functions().iter().find(|f| f.name == "main").unwrap();
        let has_enum_init = main_fn.blocks.iter().any(|b| {
            b.insts
                .iter()
                .any(|i| matches!(i.kind, IrInstKind::EnumInit { .. }))
        });
        assert!(has_enum_init);
        // `.tag` ต้องเป็น `EnumTag` แล้ว
        let has_enum_tag = main_fn.blocks.iter().any(|b| {
            b.insts
                .iter()
                .any(|i| matches!(i.kind, IrInstKind::EnumTag { .. }))
        });
        assert!(has_enum_tag);
    }

    #[test]
    fn lowers_generic_function_specialization_by_deterministic_name() {
        let src = r#"package main
func identity[T](x T) T { return x }
func main() i32 {
    x := identity(42)
    if x == 42 { return 0 }
    return 1
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        assert!(ir.functions().iter().any(|f| f.name == "identity$i64"));
        let id = ir
            .functions()
            .iter()
            .find(|f| f.name == "identity$i64")
            .unwrap();
        assert_eq!(id.params.len(), 1);
        assert_eq!(id.params[0].ty, IrType::I64);
        assert_eq!(id.ret, IrType::I64);
    }

    #[test]
    fn instrument_trace_inserts_enter_branch_exit_and_verifies() {
        let src = r#"package main
func pick(x i64) i64 {
    if x > 0 { return 1 }
    return 0
}
func main() i32 {
    return i32(pick(3))
}
"#;
        let ir = lower_src(src, CheckOptions::dev()).unwrap();
        let traced = instrument_trace(ir).unwrap();
        let mut saw_enter = false;
        let mut saw_branch = false;
        let mut saw_exit = false;
        for f in traced.functions() {
            for b in &f.blocks {
                for inst in &b.insts {
                    if let IrInstKind::TraceEvent { kind, .. } = inst.kind {
                        match kind {
                            TraceEventKind::FuncEnter => saw_enter = true,
                            TraceEventKind::Branch => saw_branch = true,
                            TraceEventKind::FuncExit => saw_exit = true,
                        }
                    }
                }
            }
        }
        assert!(saw_enter);
        assert!(saw_branch);
        assert!(saw_exit);
    }

    /// ตัวตรวจ IR ต้องจับอาร์กิวเมนต์ของ `StdCall` ที่ผิดชนิดหรือขาด ก่อนถึง backend (`BUG-023`)
    #[test]
    fn verifier_rejects_std_call_with_wrong_argument_types_or_count() {
        let src = r#"package main
use std/text
func main() i32 {
    _ = text.grapheme_next("ab", 0)
    return 0
}
"#;
        type Mutate = fn(&mut Vec<ValueId>);
        let cases: [(&str, Mutate); 3] = [
            ("ok", |_| {}),
            ("ir_type_mismatch", |args| args[1] = args[0]),
            ("ir_std_call_arity", |args| args.truncate(1)),
        ];
        for (want, mutate) in cases {
            let mut ir = lower_src(src, CheckOptions::dev()).unwrap();
            let args = ir
                .functions
                .iter_mut()
                .flat_map(|f| &mut f.blocks)
                .flat_map(|b| &mut b.insts)
                .find_map(|i| match &mut i.kind {
                    IrInstKind::StdCall { args, .. } => Some(args),
                    _ => None,
                })
                .unwrap();
            mutate(args);
            match instrument_trace(ir) {
                Ok(_) => assert_eq!(want, "ok"),
                Err(diags) => assert!(diags.iter().any(|d| d.kind == want), "{want}: {diags:?}"),
            }
        }
    }

    #[test]
    fn inlines_nested_small_helpers_across_multiple_rounds() {
        let src = r#"package main
func min2(a i64, b i64) i64 {
    if a < b { return a }
    return b
}
func min3(a i64, b i64, c i64) i64 {
    return min2(a, min2(b, c))
}
func main() i32 {
    return i32(min3(9, 4, 7))
}
"#;
        let ir = inline_small_functions(lower_src(src, CheckOptions::release()).unwrap()).unwrap();
        let main_fn = ir.functions().iter().find(|f| f.name == "main").unwrap();
        let call_count = main_fn
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(i.kind, IrInstKind::Call { .. }))
            .count();
        assert_eq!(call_count, 0);
    }

    #[test]
    fn if_convert_turns_pure_diamonds_into_select_only_in_release() {
        let src = r#"package main
func min2(a i64, b i64) i64 {
    if a < b { return a }
    return b
}
func pure_cases(a i64, b i64, c i64) i64 {
    var left i64 = 0
    if a >= left {
        left = a + 1
    }
    var pick i64 = 0
    if b > c {
        t := b + 2
        pick = t
    } else {
        pick = c - 1
    }
    return left + pick + min2(a, min2(b, c))
}
func main() i32 {
    return i32(pure_cases(3, 5, 2))
}
"#;
        let count_selects = |ir: &IrModule<Verified>, name: &str| {
            let f = ir.functions().iter().find(|f| f.name == name).unwrap();
            f.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .filter(|i| matches!(i.kind, IrInstKind::Select { .. }))
                .count()
        };

        let dev_ir = if_convert(lower_src(src, CheckOptions::dev()).unwrap()).unwrap();
        assert_eq!(count_selects(&dev_ir, "pure_cases"), 0);

        let rel_ir = lower_src(src, CheckOptions::release())
            .and_then(inline_small_functions)
            .and_then(if_convert)
            .unwrap();
        // 1-sided if + 2-sided if/else + 2 inlined min2 diamonds
        assert_eq!(count_selects(&rel_ir, "pure_cases"), 4);
    }

    #[test]
    fn if_convert_skips_impure_arms_and_arm_local_uninitialized_reads() {
        let src = r#"package main
func helper(x i64) i64 { return x + 1 }
func impure(s []i64, a i64, b i64) i64 {
    var out i64 = 0
    if a > 0 {
        out = a / b
    }
    if a > 1 {
        out = a % b
    }
    if a > 2 {
        out = s[0]
    }
    if a > 3 {
        out = helper(a)
    }
    return out
}
func main() i32 { return 0 }
"#;
        let rel_ir = if_convert(lower_src(src, CheckOptions::release()).unwrap()).unwrap();
        let f = rel_ir
            .functions()
            .iter()
            .find(|f| f.name == "impure")
            .unwrap();
        let selects = f
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .filter(|i| matches!(i.kind, IrInstKind::Select { .. }))
            .count();
        assert_eq!(selects, 0);
    }

    #[test]
    fn if_convert_reuses_head_slice_reads_but_skips_different_index_or_store() {
        let src = r#"package main
func reuse_ok(h []i64, l usize) i64 {
    var ml i64 = 0
    var water i64 = 0
    if h[l] >= ml {
        ml = h[l]
    } else {
        water += ml - h[l]
    }
    return ml + water
}
func diff_index(h []i64, l usize, r usize) i64 {
    var out i64 = 0
    if h[l] >= out {
        out = h[r]
    }
    return out
}
func writes_slice(inout h []i64, l usize) i64 {
    var out i64 = 0
    if h[l] >= out {
        h[l] = 1
        out = h[l]
    }
    return out
}
func main() i32 { return 0 }
"#;
        let ir = if_convert(lower_src(src, CheckOptions::release()).unwrap()).unwrap();
        let count_selects = |name: &str| {
            let f = ir.functions().iter().find(|f| f.name == name).unwrap();
            f.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .filter(|i| matches!(i.kind, IrInstKind::Select { .. }))
                .count()
        };
        assert_eq!(count_selects("reuse_ok"), 2);
        assert_eq!(count_selects("diff_index"), 0);
        assert_eq!(count_selects("writes_slice"), 0);
    }

    #[test]
    fn verifier_rejects_invalid_select_instructions() {
        let src = r#"package main
func main() i32 {
    var a i64 = 1
    var b i64 = 2
    if a < b {
        a = b
    }
    return i32(a)
}
"#;
        let make_base = || {
            lower_src(src, CheckOptions::release())
                .and_then(if_convert)
                .unwrap()
        };

        // 1. cond ไม่ใช่ Bool
        let mut ir = make_base();
        let span = ir.span().clone();
        let func = &mut ir.functions[0];
        let v_int = ValueId(func.next_value());
        let v_sel = ValueId(v_int.0 + 1);
        let blk = &mut func.blocks[0];
        blk.insts.push(IrInst {
            result: Some(v_int),
            result_ty: IrType::I64,
            kind: IrInstKind::ConstInt {
                ty: IrType::I64,
                bits: 1,
            },
            span: span.clone(),
        });
        blk.insts.push(IrInst {
            result: Some(v_sel),
            result_ty: IrType::I64,
            kind: IrInstKind::Select {
                ty: IrType::I64,
                cond: v_int,
                then_val: v_int,
                else_val: v_int,
            },
            span: span.clone(),
        });
        assert!(reverify(ir).is_err());

        // 2. ชนิด `IrType::Str` ใช้ Select ไม่ได้
        let mut ir = make_base();
        let func = &mut ir.functions[0];
        let v_cond = ValueId(func.next_value());
        let v_str = ValueId(v_cond.0 + 1);
        let v_sel = ValueId(v_str.0 + 1);
        let sid = StringId(ir.strings.len() as u32);
        ir.strings.push("x".to_string());
        let blk = &mut func.blocks[0];
        blk.insts.push(IrInst {
            result: Some(v_cond),
            result_ty: IrType::Bool,
            kind: IrInstKind::ConstBool(true),
            span: span.clone(),
        });
        blk.insts.push(IrInst {
            result: Some(v_str),
            result_ty: IrType::Str,
            kind: IrInstKind::ConstStr { string_id: sid },
            span: span.clone(),
        });
        blk.insts.push(IrInst {
            result: Some(v_sel),
            result_ty: IrType::Str,
            kind: IrInstKind::Select {
                ty: IrType::Str,
                cond: v_cond,
                then_val: v_str,
                else_val: v_str,
            },
            span: span.clone(),
        });
        assert!(reverify(ir).is_err());

        // 3. then_val กับ else_val ชนิดไม่ตรงกัน
        let mut ir = make_base();
        let func = &mut ir.functions[0];
        let v_cond = ValueId(func.next_value());
        let v_i64 = ValueId(v_cond.0 + 1);
        let v_i32 = ValueId(v_i64.0 + 1);
        let v_sel = ValueId(v_i32.0 + 1);
        let blk = &mut func.blocks[0];
        blk.insts.push(IrInst {
            result: Some(v_cond),
            result_ty: IrType::Bool,
            kind: IrInstKind::ConstBool(true),
            span: span.clone(),
        });
        blk.insts.push(IrInst {
            result: Some(v_i64),
            result_ty: IrType::I64,
            kind: IrInstKind::ConstInt {
                ty: IrType::I64,
                bits: 1,
            },
            span: span.clone(),
        });
        blk.insts.push(IrInst {
            result: Some(v_i32),
            result_ty: IrType::I32,
            kind: IrInstKind::ConstInt {
                ty: IrType::I32,
                bits: 2,
            },
            span: span.clone(),
        });
        blk.insts.push(IrInst {
            result: Some(v_sel),
            result_ty: IrType::I64,
            kind: IrInstKind::Select {
                ty: IrType::I64,
                cond: v_cond,
                then_val: v_i64,
                else_val: v_i32,
            },
            span,
        });
        assert!(reverify(ir).is_err());
    }
}
