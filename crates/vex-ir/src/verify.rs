//! ตัวตรวจความถูกต้องของ Vex SSA IR แบบ Fail-Closed (`docs/spec/01-mvp.md` §6.2)
//!
//! ตรวจ invariant ทั้ง 7 ข้อก่อนอนุญาตให้สร้าง `IrModule<Verified>` (`P8`):
//! 1. ชื่อ package ไม่ว่าง (`E0300`)
//! 2. ทุกฟังก์ชันมีอย่างน้อย 1 block, ID ตรง index, และทุก block มี terminator (`E0301`)
//! 3. ไม่มี `ValueId` นิยามซ้ำ และทุก operand ต้อง dominate จุดใช้งานใน CFG (`E0301`)
//! 4. ชนิดของ operand ตรงกับคำสั่งและ signature ของ callee (`E0301`)
//! 5. ทุก `Br` / `CondBr` ชี้ไป `BlockId` ที่มีอยู่จริง (`E0301`)
//! 6. ไม่มี `DbgPrint` ในโปรไฟล์ `Release` (`E0301`)
//! 7. ทุก `SlotId`, `StructId`, `FuncId`, `ExternId`, `StringId`, `field_idx` อยู่ในขอบเขต (`E0301`)

use std::collections::BTreeMap;
use vex_diag::{Diagnostic, Severity, Span};
use vex_sema::{BuildProfile, FloatOp};

use crate::ir::{
    IrEnum, IrFunction, IrInst, IrInstKind, IrTerminator, IrType, RawIrModule, ValueId,
};

/// บริบทการตรวจของฟังก์ชันหนึ่ง (เก็บ def_map และ CFG dominator sets)
struct FnCheckCtx<'f> {
    func: &'f IrFunction,
    def_map: BTreeMap<ValueId, (usize, usize, IrType)>,
    dom: Dominators,
}

/// ตรวจโมดูลที่ไม่มี enum
pub(crate) fn verify_raw_module(raw: &RawIrModule) -> Vec<Diagnostic> {
    verify_raw_module_with_enums(raw, &[])
}

/// ตรวจโมดูล IR ทั้งหมดแล้วคืนรายการข้อผิดพลาด (ว่าง = ผ่านทุก invariant)
///
/// ต้องส่งตาราง enum จริงเสมอ เพราะ enum ที่ไม่อยู่ในตารางถือว่าผิด (`BUG-046`)
pub(crate) fn verify_raw_module_with_enums(raw: &RawIrModule, enums: &[IrEnum]) -> Vec<Diagnostic> {
    let mut verifier = Verifier {
        raw,
        enums,
        diagnostics: Vec::new(),
    };
    verifier.verify();
    verifier.diagnostics
}

/// ตัวตรวจความถูกต้องของ `RawIrModule` (CFG, SSA dominance, ชนิด และขอบเขต id)
struct Verifier<'a> {
    raw: &'a RawIrModule,
    enums: &'a [IrEnum],
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Verifier<'a> {
    /// บันทึกข้อผิดพลาด IR ระดับ Error ลงในรายการ `diagnostics`
    fn emit(
        &mut self,
        code: &'static str,
        kind: &'static str,
        span: &Span,
        message_en: impl Into<String>,
        message_th: impl Into<String>,
    ) {
        self.diagnostics.push(Diagnostic {
            code,
            kind,
            severity: Severity::Error,
            span: Some(span.clone()),
            message_en: message_en.into(),
            message_th: message_th.into(),
            suggested_edits: Vec::new(),
        });
    }

    /// ตรวจโครงสร้างระดับโมดูล (ชื่อ package ไม่ว่าง) และไล่ตรวจทุกฟังก์ชัน
    fn verify(&mut self) {
        if self.raw.package.trim().is_empty() {
            self.emit(
                "E0300",
                "ir_empty_package",
                &self.raw.span,
                "cannot lower IR module with an empty package name",
                "ไม่สามารถแปลงเป็น IR ได้เนื่องจากชื่อ package ว่าง",
            );
            return;
        }

        for func in &self.raw.functions {
            self.verify_function(func);
        }
    }

    /// ตรวจฟังก์ชันหนึ่งตัว: ขอบเขต CFG, การนิยาม SSA ซ้ำ, dominance และทุก instruction/terminator
    fn verify_function(&mut self, func: &IrFunction) {
        if func.blocks.is_empty() {
            self.emit(
                "E0301",
                "ir_empty_function",
                &func.span,
                format!("IR function `{}` has no basic blocks", func.name),
                format!("ฟังก์ชัน IR `{}` ไม่มี basic block", func.name),
            );
            return;
        }

        let block_count = func.blocks.len();
        // 1) ตรวจ BlockId, terminator และขอบเขตปลายทางของการกระโดด
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); block_count];
        let mut succs: Vec<Vec<usize>> = vec![Vec::new(); block_count];
        for (idx, block) in func.blocks.iter().enumerate() {
            if block.id.0 as usize != idx {
                self.emit(
                    "E0301",
                    "ir_invalid_block_id",
                    &func.span,
                    format!(
                        "function `{}` block index {idx} has mismatched id {}",
                        func.name, block.id.0
                    ),
                    format!(
                        "ฟังก์ชัน `{}` block ลำดับ {idx} มี id {} ไม่ตรงกัน",
                        func.name, block.id.0
                    ),
                );
            }
            let Some(term) = &block.terminator else {
                self.emit(
                    "E0301",
                    "ir_missing_terminator",
                    &func.span,
                    format!(
                        "function `{}` block bb{} is missing terminator",
                        func.name, idx
                    ),
                    format!("ฟังก์ชัน `{}` block bb{} ไม่มี terminator ปิดท้าย", func.name, idx),
                );
                continue;
            };
            match term {
                IrTerminator::Br { target, span } => {
                    let t = target.0 as usize;
                    if t >= block_count {
                        self.emit(
                            "E0301",
                            "ir_invalid_block_target",
                            span,
                            format!("branch target bb{t} does not exist in `{}`", func.name),
                            format!("ปลายทางการกระโดด bb{t} ไม่มีอยู่ในฟังก์ชัน `{}`", func.name),
                        );
                    } else {
                        succs[idx].push(t);
                        preds[t].push(idx);
                    }
                }
                IrTerminator::CondBr {
                    then_bb,
                    else_bb,
                    span,
                    ..
                } => {
                    for target in [*then_bb, *else_bb] {
                        let t = target.0 as usize;
                        if t >= block_count {
                            self.emit(
                                "E0301",
                                "ir_invalid_block_target",
                                span,
                                format!("branch target bb{t} does not exist in `{}`", func.name),
                                format!("ปลายทางการกระโดด bb{t} ไม่มีอยู่ในฟังก์ชัน `{}`", func.name),
                            );
                        } else {
                            succs[idx].push(t);
                            preds[t].push(idx);
                        }
                    }
                }
                IrTerminator::Ret { .. } | IrTerminator::Panic { .. } => {}
            }
        }

        // 2) เก็บตำแหน่งนิยามของทุก ValueId และกันการนิยามซ้ำ
        //    ค่า def_pos: (block_idx, inst_idx) โดยพารามิเตอร์ฟังก์ชันมี inst_idx = usize::MIN (0)
        //    และคำสั่งใน block มี inst_idx = index + 1
        let mut def_map: BTreeMap<ValueId, (usize, usize, IrType)> = BTreeMap::new();
        for p in &func.params {
            if def_map.insert(p.val, (0, 0, p.ty)).is_some() {
                self.emit(
                    "E0301",
                    "ir_duplicate_value_def",
                    &p.span,
                    format!(
                        "duplicate definition of ValueId({}) in `{}`",
                        p.val.0, func.name
                    ),
                    format!("นิยาม ValueId({}) ซ้ำในฟังก์ชัน `{}`", p.val.0, func.name),
                );
            }
        }
        for (b_idx, block) in func.blocks.iter().enumerate() {
            for (i_idx, inst) in block.insts.iter().enumerate() {
                if let Some(val) = inst.result
                    && def_map
                        .insert(val, (b_idx, i_idx + 1, inst.result_ty))
                        .is_some()
                {
                    self.emit(
                        "E0301",
                        "ir_duplicate_value_def",
                        &inst.span,
                        format!(
                            "duplicate definition of ValueId({}) in `{}`",
                            val.0, func.name
                        ),
                        format!("นิยาม ValueId({}) ซ้ำในฟังก์ชัน `{}`", val.0, func.name),
                    );
                }
            }
        }

        // 3) คำนวณ reachable blocks และ CFG dominators จาก entry (bb0)
        let dom = Dominators::new(&succs, &preds);
        let ctx = FnCheckCtx { func, def_map, dom };

        // 4) ตรวจทุก instruction และ terminator บนทุก reachable block
        for (b_idx, block) in func.blocks.iter().enumerate() {
            if !ctx.dom.is_reachable(b_idx) {
                continue;
            }
            for (i_idx, inst) in block.insts.iter().enumerate() {
                self.verify_inst(&ctx, inst, b_idx, i_idx + 1);
            }
            if let Some(term) = &block.terminator {
                self.verify_terminator(&ctx, term, b_idx);
            }
        }
    }

    /// ตรวจว่า `val` ถูกนิยามแล้วและ dominate จุดใช้งาน `(use_b, use_pos)` แล้วคืนชนิดของมัน
    fn check_value_use(
        &mut self,
        ctx: &FnCheckCtx<'_>,
        val: ValueId,
        use_b: usize,
        use_pos: usize,
        span: &Span,
    ) -> Option<IrType> {
        let Some(&(def_b, def_pos, ty)) = ctx.def_map.get(&val) else {
            self.emit(
                "E0301",
                "ir_undefined_value",
                span,
                format!("use of undefined ValueId({}) in `{}`", val.0, ctx.func.name),
                format!(
                    "ใช้งาน ValueId({}) ที่ไม่ได้นิยามในฟังก์ชัน `{}`",
                    val.0, ctx.func.name
                ),
            );
            return None;
        };

        let dominates = if def_b == use_b {
            def_pos < use_pos
        } else {
            ctx.dom.dominates(def_b, use_b)
        };
        if !dominates {
            self.emit(
                "E0301",
                "ir_non_dominating_use",
                span,
                format!(
                    "ValueId({}) used in bb{use_b} is not dominated by its definition in bb{def_b}",
                    val.0
                ),
                format!(
                    "ValueId({}) ที่ใช้ใน bb{use_b} ไม่ได้ถูก dominate โดยจุดนิยามใน bb{def_b}",
                    val.0
                ),
            );
            return None;
        }
        Some(ty)
    }

    /// ตรวจว่าชนิด IR จริงตรงกับชนิดที่คาดหวัง และยิง `E0301` เมื่อไม่ตรง
    fn verify_type_eq(&mut self, actual: IrType, expected: IrType, span: &Span, context: &str) {
        if actual != expected {
            self.emit(
                "E0301",
                "ir_type_mismatch",
                span,
                format!("IR type mismatch in {context}: expected {expected:?}, found {actual:?}"),
                format!("ชนิด IR ไม่ตรงกันใน {context}: คาดว่า {expected:?} แต่พบ {actual:?}"),
            );
        }
    }

    /// ตรวจว่า `StringId` ไม่เกินขอบเขตตาราง string ของโมดูล
    fn verify_string_id(&mut self, id: crate::ir::StringId, span: &Span) {
        if (id.0 as usize) >= self.raw.strings.len() {
            self.emit(
                "E0301",
                "ir_invalid_string_id",
                span,
                format!("string id {} out of bounds", id.0),
                format!("string id {} เกินขอบเขต", id.0),
            );
        }
    }

    /// ตรวจชนิด ผลลัพธ์ และ dominance ของตัวถูกดำเนินการในคำสั่ง SSA หนึ่งคำสั่ง
    fn verify_inst(&mut self, ctx: &FnCheckCtx<'_>, inst: &IrInst, b_idx: usize, use_pos: usize) {
        let func = ctx.func;
        let span = &inst.span;
        match &inst.kind {
            IrInstKind::ConstInt { ty, .. } => {
                if !ty.is_int() {
                    self.emit(
                        "E0301",
                        "ir_type_mismatch",
                        span,
                        "ConstInt requires integer type",
                        "ConstInt ต้องเป็นชนิดจำนวนเต็ม",
                    );
                }
                self.verify_type_eq(inst.result_ty, *ty, span, "ConstInt");
            }
            IrInstKind::ConstFloat { ty, .. } => {
                if !ty.is_float() {
                    self.emit(
                        "E0301",
                        "ir_type_mismatch",
                        span,
                        "ConstFloat requires float type",
                        "ConstFloat ต้องเป็นชนิดทศนิยม",
                    );
                }
                self.verify_type_eq(inst.result_ty, *ty, span, "ConstFloat");
            }
            IrInstKind::ConstBool(_) => {
                self.verify_type_eq(inst.result_ty, IrType::Bool, span, "ConstBool");
            }
            IrInstKind::ConstStr { string_id } => {
                self.verify_string_id(*string_id, span);
                self.verify_type_eq(inst.result_ty, IrType::Str, span, "ConstStr");
            }
            IrInstKind::SlotAddr { slot } => {
                if (slot.0 as usize) >= func.slots.len() {
                    self.emit(
                        "E0301",
                        "ir_invalid_slot_id",
                        span,
                        format!("slot id {} out of bounds in `{}`", slot.0, func.name),
                        format!("slot id {} เกินขอบเขตในฟังก์ชัน `{}`", slot.0, func.name),
                    );
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "SlotAddr");
            }
            IrInstKind::FieldAddr {
                base_ptr,
                struct_id,
                field_idx,
            } => {
                if let Some(t) = self.check_value_use(ctx, *base_ptr, b_idx, use_pos, span) {
                    self.verify_type_eq(t, IrType::Ptr, span, "FieldAddr.base_ptr");
                }
                self.verify_struct_field(*struct_id, *field_idx, span);
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "FieldAddr");
            }
            IrInstKind::Load { ptr, ty } => {
                if let Some(t) = self.check_value_use(ctx, *ptr, b_idx, use_pos, span) {
                    self.verify_type_eq(t, IrType::Ptr, span, "Load.ptr");
                }
                self.verify_type_eq(inst.result_ty, *ty, span, "Load");
            }
            IrInstKind::Store { ptr, val, ty } => {
                if let Some(t) = self.check_value_use(ctx, *ptr, b_idx, use_pos, span) {
                    self.verify_type_eq(t, IrType::Ptr, span, "Store.ptr");
                }
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, *ty, span, "Store.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "Store");
            }
            IrInstKind::FloatUnary { op, operand } => {
                let (from, to) = match op {
                    FloatOp::ToBits => (IrType::F64, IrType::U64),
                    FloatOp::FromBits => (IrType::U64, IrType::F64),
                    FloatOp::Sqrt | FloatOp::Floor | FloatOp::Ceil | FloatOp::Trunc => {
                        (IrType::F64, IrType::F64)
                    }
                };
                if let Some(t) = self.check_value_use(ctx, *operand, b_idx, use_pos, span) {
                    self.verify_type_eq(t, from, span, "FloatUnary");
                }
                self.verify_type_eq(inst.result_ty, to, span, "FloatUnary.result");
            }
            IrInstKind::UnaryNeg { ty, operand } => {
                if let Some(t) = self.check_value_use(ctx, *operand, b_idx, use_pos, span) {
                    self.verify_type_eq(t, *ty, span, "UnaryNeg");
                }
                if !(ty.is_signed_int() || ty.is_float()) {
                    self.emit(
                        "E0301",
                        "ir_type_mismatch",
                        span,
                        "UnaryNeg requires signed integer or float",
                        "UnaryNeg ใช้ได้เฉพาะ signed int หรือ float",
                    );
                }
                self.verify_type_eq(inst.result_ty, *ty, span, "UnaryNeg.result");
            }
            IrInstKind::UnaryNot { operand } => {
                if let Some(t) = self.check_value_use(ctx, *operand, b_idx, use_pos, span) {
                    self.verify_type_eq(t, IrType::Bool, span, "UnaryNot");
                }
                self.verify_type_eq(inst.result_ty, IrType::Bool, span, "UnaryNot.result");
            }
            IrInstKind::BinOp { ty, lhs, rhs, .. } => {
                if let Some(lt) = self.check_value_use(ctx, *lhs, b_idx, use_pos, span) {
                    self.verify_type_eq(lt, *ty, span, "BinOp.lhs");
                }
                if let Some(rt) = self.check_value_use(ctx, *rhs, b_idx, use_pos, span) {
                    self.verify_type_eq(rt, *ty, span, "BinOp.rhs");
                }
                self.verify_type_eq(inst.result_ty, *ty, span, "BinOp.result");
            }
            IrInstKind::Cmp { ty, lhs, rhs, .. } => {
                if let Some(lt) = self.check_value_use(ctx, *lhs, b_idx, use_pos, span) {
                    self.verify_type_eq(lt, *ty, span, "Cmp.lhs");
                }
                if let Some(rt) = self.check_value_use(ctx, *rhs, b_idx, use_pos, span) {
                    self.verify_type_eq(rt, *ty, span, "Cmp.rhs");
                }
                self.verify_type_eq(inst.result_ty, IrType::Bool, span, "Cmp.result");
            }
            IrInstKind::Select {
                ty,
                cond,
                then_val,
                else_val,
            } => {
                if inst.result.is_none() {
                    self.emit(
                        "E0301",
                        "ir_missing_result",
                        span,
                        "Select instruction must produce a value",
                        "คำสั่ง Select ต้องมีค่าผลลัพธ์",
                    );
                }
                if !ty.is_selectable_scalar() {
                    self.emit(
                        "E0301",
                        "ir_type_mismatch",
                        span,
                        format!("Select requires scalar type, found {ty:?}"),
                        format!("Select ใช้ได้เฉพาะชนิด scalar แต่พบ {ty:?}"),
                    );
                }
                if let Some(ct) = self.check_value_use(ctx, *cond, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Bool, span, "Select.cond");
                }
                if let Some(tt) = self.check_value_use(ctx, *then_val, b_idx, use_pos, span) {
                    self.verify_type_eq(tt, *ty, span, "Select.then_val");
                }
                if let Some(et) = self.check_value_use(ctx, *else_val, b_idx, use_pos, span) {
                    self.verify_type_eq(et, *ty, span, "Select.else_val");
                }
                self.verify_type_eq(inst.result_ty, *ty, span, "Select.result");
            }
            IrInstKind::Cast { from, to, val, .. } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, *from, span, "Cast.val");
                }
                self.verify_type_eq(inst.result_ty, *to, span, "Cast.result");
            }
            IrInstKind::StructInit { struct_id, fields } => {
                if let Some(st) = self.raw.structs.get(struct_id.0 as usize).cloned() {
                    if fields.len() != st.fields.len() {
                        self.emit(
                            "E0301",
                            "ir_struct_init_arity",
                            span,
                            format!(
                                "StructInit `{}` expects {} fields, found {}",
                                st.name,
                                st.fields.len(),
                                fields.len()
                            ),
                            format!(
                                "StructInit `{}` ต้องการ {} ฟิลด์ แต่พบ {}",
                                st.name,
                                st.fields.len(),
                                fields.len()
                            ),
                        );
                    } else {
                        for (val, f) in fields.iter().zip(st.fields.iter()) {
                            if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span)
                            {
                                self.verify_type_eq(vt, f.ty, span, "StructInit.field");
                            }
                        }
                    }
                    self.verify_type_eq(
                        inst.result_ty,
                        IrType::Struct(*struct_id),
                        span,
                        "StructInit",
                    );
                } else {
                    self.emit(
                        "E0301",
                        "ir_invalid_struct_id",
                        span,
                        format!("struct id {} out of bounds", struct_id.0),
                        format!("struct id {} เกินขอบเขต", struct_id.0),
                    );
                }
            }
            IrInstKind::EnumInit {
                enum_id,
                variant,
                fields,
            } => {
                if let Some(en) = self.enums.get(enum_id.0 as usize).cloned() {
                    if let Some(v) = en.variants.get(*variant as usize).cloned() {
                        if fields.len() != v.fields.len() {
                            self.emit(
                                "E0301",
                                "ir_enum_init_arity",
                                span,
                                format!(
                                    "EnumInit `{}.{}` expects {} fields, found {}",
                                    en.name,
                                    v.name,
                                    v.fields.len(),
                                    fields.len()
                                ),
                                format!(
                                    "EnumInit `{}.{}` ต้องการ {} ฟิลด์ แต่พบ {}",
                                    en.name,
                                    v.name,
                                    v.fields.len(),
                                    fields.len()
                                ),
                            );
                        } else {
                            for (val, expected_ty) in fields.iter().zip(v.fields.iter()) {
                                if let Some(vt) =
                                    self.check_value_use(ctx, *val, b_idx, use_pos, span)
                                {
                                    self.verify_type_eq(vt, *expected_ty, span, "EnumInit.field");
                                }
                            }
                        }
                    } else {
                        self.emit(
                            "E0301",
                            "ir_invalid_enum_variant",
                            span,
                            format!("enum `{}` has no variant index {variant}", en.name),
                            format!("enum `{}` ไม่มี variant ลำดับ {variant}", en.name),
                        );
                    }
                    self.verify_type_eq(inst.result_ty, IrType::Enum(*enum_id), span, "EnumInit");
                } else {
                    self.emit(
                        "E0301",
                        "ir_invalid_enum_id",
                        span,
                        format!("enum id {} out of bounds", enum_id.0),
                        format!("enum id {} เกินขอบเขต", enum_id.0),
                    );
                }
            }
            IrInstKind::EnumTag { val, enum_id } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Enum(*enum_id), span, "EnumTag.val");
                }
                if (enum_id.0 as usize) >= self.enums.len() {
                    self.emit(
                        "E0301",
                        "ir_invalid_enum_id",
                        span,
                        format!("enum id {} out of bounds", enum_id.0),
                        format!("enum id {} เกินขอบเขต", enum_id.0),
                    );
                }
                self.verify_type_eq(inst.result_ty, IrType::U32, span, "EnumTag.result");
            }
            IrInstKind::EnumFieldGet {
                val,
                enum_id,
                variant,
                field_idx,
            } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Enum(*enum_id), span, "EnumFieldGet.val");
                }
                if let Some(en) = self.enums.get(enum_id.0 as usize) {
                    if let Some(v) = en.variants.get(*variant as usize) {
                        if let Some(&expected_ty) = v.fields.get(*field_idx as usize) {
                            self.verify_type_eq(
                                inst.result_ty,
                                expected_ty,
                                span,
                                "EnumFieldGet.result",
                            );
                        } else {
                            self.emit(
                                "E0301",
                                "ir_invalid_enum_field",
                                span,
                                format!(
                                    "enum `{}` variant `{}` field index {} out of bounds",
                                    en.name, v.name, field_idx
                                ),
                                format!(
                                    "ฟิลด์ลำดับ {field_idx} ของ enum `{}.{}` เกินขอบเขต",
                                    en.name, v.name
                                ),
                            );
                        }
                    } else {
                        self.emit(
                            "E0301",
                            "ir_invalid_enum_variant",
                            span,
                            format!("enum `{}` variant index {} out of bounds", en.name, variant),
                            format!("variant ลำดับ {variant} ของ enum `{}` เกินขอบเขต", en.name),
                        );
                    }
                } else {
                    self.emit(
                        "E0301",
                        "ir_invalid_enum_id",
                        span,
                        format!("enum id {} out of bounds", enum_id.0),
                        format!("enum id {} เกินขอบเขต", enum_id.0),
                    );
                }
            }
            IrInstKind::FieldGet {
                base,
                struct_id,
                field_idx,
            } => {
                if let Some(bt) = self.check_value_use(ctx, *base, b_idx, use_pos, span) {
                    self.verify_type_eq(bt, IrType::Struct(*struct_id), span, "FieldGet.base");
                }
                if let Some(expected_ty) = self.verify_struct_field(*struct_id, *field_idx, span) {
                    self.verify_type_eq(inst.result_ty, expected_ty, span, "FieldGet.result");
                }
            }
            IrInstKind::StrPtr { val } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Str, span, "StrPtr.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "StrPtr.result");
            }
            IrInstKind::StrLen { val } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Str, span, "StrLen.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::Usize, span, "StrLen.result");
            }
            IrInstKind::Call { func_id, args } => {
                let Some(callee) = self.raw.functions.get(func_id.0 as usize) else {
                    self.emit(
                        "E0301",
                        "ir_invalid_func_id",
                        span,
                        format!("func id {} out of bounds", func_id.0),
                        format!("func id {} เกินขอบเขต", func_id.0),
                    );
                    return;
                };
                let expected_params: Vec<IrType> = callee.params.iter().map(|p| p.ty).collect();
                let expected_ret = callee.ret;
                if args.len() != expected_params.len() {
                    self.emit(
                        "E0301",
                        "ir_call_arity",
                        span,
                        format!(
                            "Call expects {} args, found {}",
                            expected_params.len(),
                            args.len()
                        ),
                        format!(
                            "Call ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                            expected_params.len(),
                            args.len()
                        ),
                    );
                } else {
                    for (arg, pty) in args.iter().zip(expected_params.iter()) {
                        if let Some(at) = self.check_value_use(ctx, *arg, b_idx, use_pos, span) {
                            self.verify_type_eq(at, *pty, span, "Call.arg");
                        }
                    }
                }
                self.verify_type_eq(inst.result_ty, expected_ret, span, "Call.ret");
            }
            IrInstKind::CallExtern { extern_id, args } => {
                let Some(callee) = self.raw.externs.get(extern_id.0 as usize) else {
                    self.emit(
                        "E0301",
                        "ir_invalid_extern_id",
                        span,
                        format!("extern id {} out of bounds", extern_id.0),
                        format!("extern id {} เกินขอบเขต", extern_id.0),
                    );
                    return;
                };
                let expected_params = callee.params.clone();
                let expected_ret = callee.ret;
                let is_variadic = callee.is_variadic;
                let arity_ok = if is_variadic {
                    args.len() >= expected_params.len()
                } else {
                    args.len() == expected_params.len()
                };
                if !arity_ok {
                    self.emit(
                        "E0301",
                        "ir_call_arity",
                        span,
                        format!(
                            "CallExtern expects {} args, found {}",
                            expected_params.len(),
                            args.len()
                        ),
                        format!(
                            "CallExtern ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                            expected_params.len(),
                            args.len()
                        ),
                    );
                } else {
                    for (idx, arg) in args.iter().enumerate() {
                        if let Some(at) = self.check_value_use(ctx, *arg, b_idx, use_pos, span)
                            && let Some(pty) = expected_params.get(idx)
                        {
                            self.verify_type_eq(at, *pty, span, "CallExtern.arg");
                        }
                    }
                }
                self.verify_type_eq(inst.result_ty, expected_ret, span, "CallExtern.ret");
            }
            IrInstKind::DbgPrint {
                label_id,
                ty_name_id,
                val,
                val_ty,
            } => {
                if self.raw.profile == BuildProfile::Release {
                    self.emit(
                        "E0301",
                        "dbg_in_release_ir",
                        span,
                        "DbgPrint instruction is forbidden in Release IR",
                        "ห้ามมีคำสั่ง DbgPrint ใน IR โหมด Release",
                    );
                }
                self.verify_string_id(*label_id, span);
                self.verify_string_id(*ty_name_id, span);
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, *val_ty, span, "DbgPrint.val");
                }
                self.verify_type_eq(inst.result_ty, *val_ty, span, "DbgPrint.result");
            }
            IrInstKind::ResultOk { result_id, val } => {
                if let Some(res) = self.raw.results.get(result_id.0 as usize).cloned() {
                    match (res.ok, val) {
                        (IrType::Void, None) => {}
                        (expected, Some(vid)) => {
                            if let Some(vt) = self.check_value_use(ctx, *vid, b_idx, use_pos, span)
                            {
                                self.verify_type_eq(vt, expected, span, "ResultOk.val");
                            }
                        }
                        _ => {
                            self.emit(
                                "E0301",
                                "ir_result_arity",
                                span,
                                "ResultOk payload presence mismatch",
                                "จำนวน payload ของ ResultOk ไม่ตรงกับชนิด",
                            );
                        }
                    }
                    self.verify_type_eq(
                        inst.result_ty,
                        IrType::Result(*result_id),
                        span,
                        "ResultOk",
                    );
                } else {
                    self.emit(
                        "E0301",
                        "ir_invalid_result_id",
                        span,
                        format!("result id {} out of bounds", result_id.0),
                        format!("result id {} เกินขอบเขต", result_id.0),
                    );
                }
            }
            IrInstKind::ResultErr { result_id, val } => {
                if let Some(res) = self.raw.results.get(result_id.0 as usize).cloned() {
                    match (res.err, val) {
                        (IrType::Void, None) => {}
                        (expected, Some(vid)) => {
                            if let Some(vt) = self.check_value_use(ctx, *vid, b_idx, use_pos, span)
                            {
                                self.verify_type_eq(vt, expected, span, "ResultErr.val");
                            }
                        }
                        _ => {
                            self.emit(
                                "E0301",
                                "ir_result_arity",
                                span,
                                "ResultErr payload presence mismatch",
                                "จำนวน payload ของ ResultErr ไม่ตรงกับชนิด",
                            );
                        }
                    }
                    self.verify_type_eq(
                        inst.result_ty,
                        IrType::Result(*result_id),
                        span,
                        "ResultErr",
                    );
                } else {
                    self.emit(
                        "E0301",
                        "ir_invalid_result_id",
                        span,
                        format!("result id {} out of bounds", result_id.0),
                        format!("result id {} เกินขอบเขต", result_id.0),
                    );
                }
            }
            IrInstKind::ResultTag { val, result_id } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Result(*result_id), span, "ResultTag.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::U8, span, "ResultTag.result");
            }
            IrInstKind::ResultUnwrapOk { val, result_id } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Result(*result_id), span, "ResultUnwrapOk.val");
                }
                if let Some(res) = self.raw.results.get(result_id.0 as usize).cloned() {
                    self.verify_type_eq(inst.result_ty, res.ok, span, "ResultUnwrapOk.result");
                }
            }
            IrInstKind::ResultUnwrapErr { val, result_id } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(
                        vt,
                        IrType::Result(*result_id),
                        span,
                        "ResultUnwrapErr.val",
                    );
                }
                if let Some(res) = self.raw.results.get(result_id.0 as usize).cloned() {
                    self.verify_type_eq(inst.result_ty, res.err, span, "ResultUnwrapErr.result");
                }
            }
            IrInstKind::ErrTraceClear | IrInstKind::ErrTracePush { .. } => {
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "ErrTrace");
            }
            IrInstKind::TraceEvent {
                func_id, block_id, ..
            } => {
                if inst.result.is_some() {
                    self.emit(
                        "E0301",
                        "ir_type_mismatch",
                        span,
                        "TraceEvent instruction must not produce a value",
                        "คำสั่ง TraceEvent ต้องไม่คืนค่า SSA",
                    );
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "TraceEvent");
                if let Some(target_fn) = self.raw.functions.get(func_id.0 as usize) {
                    if (block_id.0 as usize) >= target_fn.blocks.len() {
                        self.emit(
                            "E0301",
                            "ir_invalid_block_id",
                            span,
                            format!(
                                "TraceEvent references out-of-bounds block {} in function `{}`",
                                block_id.0, target_fn.name
                            ),
                            format!(
                                "TraceEvent อ้างถึง block {} ที่ไม่มีอยู่ในฟังก์ชัน `{}`",
                                block_id.0, target_fn.name
                            ),
                        );
                    }
                } else {
                    self.emit(
                        "E0301",
                        "ir_invalid_func_id",
                        span,
                        format!("TraceEvent references invalid func_id {}", func_id.0),
                        format!("TraceEvent อ้างถึง func_id {} ที่ไม่ถูกต้อง", func_id.0),
                    );
                }
            }
            IrInstKind::SlicePtr { val } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Slice, span, "SlicePtr.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "SlicePtr.result");
            }
            IrInstKind::SliceLen { val } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Slice, span, "SliceLen.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::Usize, span, "SliceLen.result");
            }
            IrInstKind::SliceIndex {
                slice,
                index,
                elem_ty,
            } => {
                if let Some(st) = self.check_value_use(ctx, *slice, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Slice, span, "SliceIndex.slice");
                }
                if let Some(it) = self.check_value_use(ctx, *index, b_idx, use_pos, span) {
                    self.verify_type_eq(it, IrType::Usize, span, "SliceIndex.index");
                }
                self.verify_type_eq(inst.result_ty, *elem_ty, span, "SliceIndex.result");
            }
            IrInstKind::SliceRange {
                base,
                start,
                end,
                elem_ty,
            } => {
                let ty = if elem_ty.is_some() {
                    IrType::Slice
                } else {
                    IrType::Str
                };
                if let Some(bt) = self.check_value_use(ctx, *base, b_idx, use_pos, span) {
                    self.verify_type_eq(bt, ty, span, "SliceRange.base");
                }
                for bound in [start, end].into_iter().flatten() {
                    if let Some(it) = self.check_value_use(ctx, *bound, b_idx, use_pos, span) {
                        self.verify_type_eq(it, IrType::Usize, span, "SliceRange.bound");
                    }
                }
                self.verify_type_eq(inst.result_ty, ty, span, "SliceRange.result");
            }
            IrInstKind::SliceIndexAddr { slice, index, .. } => {
                if let Some(st) = self.check_value_use(ctx, *slice, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Slice, span, "SliceIndexAddr.slice");
                }
                if let Some(it) = self.check_value_use(ctx, *index, b_idx, use_pos, span) {
                    self.verify_type_eq(it, IrType::Usize, span, "SliceIndexAddr.index");
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "SliceIndexAddr.result");
            }
            IrInstKind::SliceIndexStore {
                slice,
                index,
                val,
                elem_ty,
            } => {
                if let Some(st) = self.check_value_use(ctx, *slice, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Slice, span, "SliceIndexStore.slice");
                }
                if let Some(it) = self.check_value_use(ctx, *index, b_idx, use_pos, span) {
                    self.verify_type_eq(it, IrType::Usize, span, "SliceIndexStore.index");
                }
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, *elem_ty, span, "SliceIndexStore.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "SliceIndexStore.result");
            }
            IrInstKind::ArenaEnter { size, .. } => {
                if let Some(st) = self.check_value_use(ctx, *size, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Usize, span, "ArenaEnter.size");
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "ArenaEnter.result");
            }
            IrInstKind::ArenaAlloc { handle, len, .. } => {
                if let Some(ht) = self.check_value_use(ctx, *handle, b_idx, use_pos, span) {
                    self.verify_type_eq(ht, IrType::Ptr, span, "ArenaAlloc.handle");
                }
                if let Some(lt) = self.check_value_use(ctx, *len, b_idx, use_pos, span) {
                    self.verify_type_eq(lt, IrType::Usize, span, "ArenaAlloc.len");
                }
                self.verify_type_eq(inst.result_ty, IrType::Slice, span, "ArenaAlloc.result");
            }
            IrInstKind::ArenaConcat { handle, parts } => {
                if let Some(ht) = self.check_value_use(ctx, *handle, b_idx, use_pos, span) {
                    self.verify_type_eq(ht, IrType::Ptr, span, "ArenaConcat.handle");
                }
                for (kind, val) in parts {
                    if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                        self.verify_type_eq(vt, kind.ir_type(), span, "ArenaConcat.part");
                    }
                }
                self.verify_type_eq(inst.result_ty, IrType::Str, span, "ArenaConcat.result");
            }
            IrInstKind::ArenaCopyStr { handle, src } => {
                if let Some(ht) = self.check_value_use(ctx, *handle, b_idx, use_pos, span) {
                    self.verify_type_eq(ht, IrType::Ptr, span, "ArenaCopyStr.handle");
                }
                if let Some(st) = self.check_value_use(ctx, *src, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Str, span, "ArenaCopyStr.src");
                }
                self.verify_type_eq(inst.result_ty, IrType::Str, span, "ArenaCopyStr.result");
            }
            IrInstKind::ArenaExit { handle, .. } => {
                if let Some(ht) = self.check_value_use(ctx, *handle, b_idx, use_pos, span) {
                    self.verify_type_eq(ht, IrType::Ptr, span, "ArenaExit.handle");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "ArenaExit.result");
            }
            IrInstKind::StackAlloc { size, align } => {
                if *size == 0 || *align == 0 || !align.is_power_of_two() {
                    self.emit(
                        "E0301",
                        "ir_invalid_stack_alloc",
                        span,
                        "invalid StackAlloc size/align (must be non-zero and power-of-two align)",
                        "ขนาดหรือ alignment ของ StackAlloc ไม่ถูกต้อง",
                    );
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "StackAlloc.result");
            }
            IrInstKind::PtrOffset { base, .. } => {
                if let Some(bt) = self.check_value_use(ctx, *base, b_idx, use_pos, span) {
                    self.verify_type_eq(bt, IrType::Ptr, span, "PtrOffset.base");
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "PtrOffset.result");
            }
            IrInstKind::ScopeEnter => {
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "ScopeEnter.result");
            }
            IrInstKind::ScopeExit { scope, .. } => {
                if let Some(st) = self.check_value_use(ctx, *scope, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Ptr, span, "ScopeExit.scope");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "ScopeExit.result");
            }
            IrInstKind::TaskSpawn {
                scope,
                thunk_func,
                drop_thunk_func,
                payload_ptr,
                payload_len,
                result_offset,
                result_size,
            } => {
                if let Some(st) = self.check_value_use(ctx, *scope, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Ptr, span, "TaskSpawn.scope");
                }
                if let Some(pt) = self.check_value_use(ctx, *payload_ptr, b_idx, use_pos, span) {
                    self.verify_type_eq(pt, IrType::Ptr, span, "TaskSpawn.payload_ptr");
                }
                if result_offset.saturating_add(*result_size) > *payload_len {
                    self.emit(
                        "E0301",
                        "ir_task_spawn_bounds",
                        span,
                        "TaskSpawn result range exceeds payload_len",
                        "ช่วง result ของ TaskSpawn เกินขนาด payload_len",
                    );
                }
                for (label, fid) in std::iter::once(("thunk_func", Some(*thunk_func)))
                    .chain(std::iter::once(("drop_thunk_func", *drop_thunk_func)))
                {
                    if let Some(id) = fid {
                        let ok = self.raw.functions.get(id.0 as usize).is_some_and(|f| {
                            f.ret == IrType::Void
                                && f.params.len() == 1
                                && f.params[0].ty == IrType::Ptr
                        });
                        if !ok {
                            self.emit(
                                "E0301",
                                "ir_task_spawn_thunk",
                                span,
                                format!(
                                    "TaskSpawn.{label} must reference a (ptr) -> void function"
                                ),
                                format!("TaskSpawn.{label} ต้องอ้างอิงฟังก์ชัน (ptr) -> void"),
                            );
                        }
                    }
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "TaskSpawn.result");
            }
            IrInstKind::TaskJoin {
                task,
                result_ptr,
                result_size,
            } => {
                if let Some(tt) = self.check_value_use(ctx, *task, b_idx, use_pos, span) {
                    self.verify_type_eq(tt, IrType::Ptr, span, "TaskJoin.task");
                }
                if let Some(rp) = result_ptr {
                    if let Some(rt) = self.check_value_use(ctx, *rp, b_idx, use_pos, span) {
                        self.verify_type_eq(rt, IrType::Ptr, span, "TaskJoin.result_ptr");
                    }
                } else if *result_size > 0 {
                    self.emit(
                        "E0301",
                        "ir_task_join_missing_buf",
                        span,
                        "TaskJoin requires result_ptr when result_size > 0",
                        "TaskJoin ต้องมี result_ptr เมื่อ result_size > 0",
                    );
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "TaskJoin.result");
            }
            IrInstKind::LiveTransfer { ptr, .. } => {
                if let Some(pt) = self.check_value_use(ctx, *ptr, b_idx, use_pos, span) {
                    self.verify_type_eq(pt, IrType::Ptr, span, "LiveTransfer.ptr");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "LiveTransfer.result");
            }
            IrInstKind::ScopeIsCancelled { scope } => {
                if let Some(st) = self.check_value_use(ctx, *scope, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Ptr, span, "ScopeIsCancelled.scope");
                }
                self.verify_type_eq(
                    inst.result_ty,
                    IrType::Bool,
                    span,
                    "ScopeIsCancelled.result",
                );
            }
            IrInstKind::ScopeCancel { scope } => {
                if let Some(st) = self.check_value_use(ctx, *scope, b_idx, use_pos, span) {
                    self.verify_type_eq(st, IrType::Ptr, span, "ScopeCancel.scope");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "ScopeCancel.result");
            }
            IrInstKind::ChanNew {
                cap,
                elem_align,
                drop_elem_thunk,
                ..
            } => {
                if let Some(ct) = self.check_value_use(ctx, *cap, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Usize, span, "ChanNew.cap");
                }
                if *elem_align == 0 || !elem_align.is_power_of_two() {
                    self.emit(
                        "E0301",
                        "ir_invalid_chan_align",
                        span,
                        "ChanNew.elem_align must be a non-zero power of two",
                        "ChanNew.elem_align ต้องเป็นกำลังสองที่มากกว่า 0",
                    );
                }
                if let Some(id) = drop_elem_thunk {
                    let ok = self.raw.functions.get(id.0 as usize).is_some_and(|f| {
                        f.ret == IrType::Void
                            && f.params.len() == 1
                            && f.params[0].ty == IrType::Ptr
                    });
                    if !ok {
                        self.emit(
                            "E0301",
                            "ir_chan_drop_thunk",
                            span,
                            "ChanNew.drop_elem_thunk must reference a (ptr) -> void function",
                            "ChanNew.drop_elem_thunk ต้องอ้างอิงฟังก์ชัน (ptr) -> void",
                        );
                    }
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "ChanNew.result");
            }
            IrInstKind::ChanSend {
                chan,
                val,
                elem_ty,
                result_id,
            } => {
                if let Some(ct) = self.check_value_use(ctx, *chan, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Ptr, span, "ChanSend.chan");
                }
                if let Some(v) = val {
                    if let Some(vt) = self.check_value_use(ctx, *v, b_idx, use_pos, span) {
                        self.verify_type_eq(vt, *elem_ty, span, "ChanSend.val");
                    }
                } else if *elem_ty != IrType::Void {
                    self.emit(
                        "E0301",
                        "ir_chan_send_missing_val",
                        span,
                        "ChanSend requires val when elem_ty is non-void",
                        "ChanSend ต้องมี val เมื่อ elem_ty ไม่ใช่ void",
                    );
                }
                let ok_res = self
                    .raw
                    .results
                    .get(result_id.0 as usize)
                    .is_some_and(|r| r.ok == IrType::Void && r.err == IrType::Str);
                if !ok_res {
                    self.emit(
                        "E0301",
                        "ir_chan_send_result",
                        span,
                        "ChanSend result_id must be Result[void, str]",
                        "ChanSend result_id ต้องเป็น Result[void, str]",
                    );
                }
                self.verify_type_eq(
                    inst.result_ty,
                    IrType::Result(*result_id),
                    span,
                    "ChanSend.result",
                );
            }
            IrInstKind::ChanRecv {
                chan,
                elem_ty,
                result_id,
            } => {
                if let Some(ct) = self.check_value_use(ctx, *chan, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Ptr, span, "ChanRecv.chan");
                }
                let ok_res = self
                    .raw
                    .results
                    .get(result_id.0 as usize)
                    .is_some_and(|r| r.ok == *elem_ty && r.err == IrType::Str);
                if !ok_res {
                    self.emit(
                        "E0301",
                        "ir_chan_recv_result",
                        span,
                        "ChanRecv result_id must be Result[elem_ty, str]",
                        "ChanRecv result_id ต้องเป็น Result[elem_ty, str]",
                    );
                }
                self.verify_type_eq(
                    inst.result_ty,
                    IrType::Result(*result_id),
                    span,
                    "ChanRecv.result",
                );
            }
            IrInstKind::ChanClose { chan } => {
                if let Some(ct) = self.check_value_use(ctx, *chan, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Ptr, span, "ChanClose.chan");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "ChanClose.result");
            }
            IrInstKind::ChanFree { chan } => {
                if let Some(ct) = self.check_value_use(ctx, *chan, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Ptr, span, "ChanFree.chan");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "ChanFree.result");
            }
            IrInstKind::SlotMapNew { cap, .. } => {
                if let Some(ct) = self.check_value_use(ctx, *cap, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Usize, span, "SlotMapNew.cap");
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "SlotMapNew.result");
            }
            IrInstKind::SlotMapInsert { map, val, elem_ty } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "SlotMapInsert.map");
                }
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, *elem_ty, span, "SlotMapInsert.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::U64, span, "SlotMapInsert.result");
            }
            IrInstKind::SlotMapRemove { map, handle } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "SlotMapRemove.map");
                }
                if let Some(ht) = self.check_value_use(ctx, *handle, b_idx, use_pos, span) {
                    self.verify_type_eq(ht, IrType::U64, span, "SlotMapRemove.handle");
                }
                self.verify_type_eq(inst.result_ty, IrType::Bool, span, "SlotMapRemove.result");
            }
            IrInstKind::SlotMapGet {
                map,
                handle,
                result_id,
                elem_ty,
            } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "SlotMapGet.map");
                }
                if let Some(ht) = self.check_value_use(ctx, *handle, b_idx, use_pos, span) {
                    self.verify_type_eq(ht, IrType::U64, span, "SlotMapGet.handle");
                }
                if let Some(res) = self.raw.results.get(result_id.0 as usize).cloned() {
                    self.verify_type_eq(res.ok, *elem_ty, span, "SlotMapGet.ok");
                    self.verify_type_eq(res.err, IrType::Str, span, "SlotMapGet.err");
                } else {
                    self.emit(
                        "E0301",
                        "ir_invalid_result_id",
                        span,
                        format!("result id {} out of bounds", result_id.0),
                        format!("result id {} เกินขอบเขต", result_id.0),
                    );
                }
                self.verify_type_eq(
                    inst.result_ty,
                    IrType::Result(*result_id),
                    span,
                    "SlotMapGet.result",
                );
            }
            IrInstKind::SlotMapLen { map } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "SlotMapLen.map");
                }
                self.verify_type_eq(inst.result_ty, IrType::Usize, span, "SlotMapLen.result");
            }
            IrInstKind::SlotMapFree { map } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "SlotMapFree.map");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "SlotMapFree.result");
            }
            IrInstKind::StrByteAt { val, index } => {
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Str, span, "StrByteAt.val");
                }
                if let Some(it) = self.check_value_use(ctx, *index, b_idx, use_pos, span) {
                    self.verify_type_eq(it, IrType::Usize, span, "StrByteAt.index");
                }
                self.verify_type_eq(inst.result_ty, IrType::U8, span, "StrByteAt.result");
            }
            IrInstKind::TestFail { msg } => {
                if let Some(mt) = self.check_value_use(ctx, *msg, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Str, span, "TestFail.msg");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "TestFail.result");
            }
            IrInstKind::TestAssert { cond, msg } => {
                if let Some(ct) = self.check_value_use(ctx, *cond, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Bool, span, "TestAssert.cond");
                }
                if let Some(mt) = self.check_value_use(ctx, *msg, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Str, span, "TestAssert.msg");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "TestAssert.result");
            }
            IrInstKind::StdCall {
                op,
                args,
                result_id,
            } => {
                let params = op.param_types();
                if args.len() != params.len() {
                    self.emit(
                        "E0301",
                        "ir_std_call_arity",
                        span,
                        format!(
                            "StdCall {op:?} expects {} argument(s), found {}",
                            params.len(),
                            args.len()
                        ),
                        format!(
                            "StdCall {op:?} ต้องการ {} อาร์กิวเมนต์ แต่พบ {}",
                            params.len(),
                            args.len()
                        ),
                    );
                }
                for (a, want) in args.iter().zip(params) {
                    if let Some(at) = self.check_value_use(ctx, *a, b_idx, use_pos, span) {
                        self.verify_type_eq(at, *want, span, "StdCall.arg");
                    }
                }
                let expected_ret = match op {
                    crate::StdOp::TextUtf8ByteLen
                    | crate::StdOp::TextUtf8CodepointCount
                    | crate::StdOp::TextUtf8GraphemeCount
                    | crate::StdOp::TextGraphemeNext => IrType::Usize,
                    crate::StdOp::TextNfc => IrType::Str,
                    crate::StdOp::TextIsValidUtf8 => IrType::Bool,
                    crate::StdOp::IoPrint
                    | crate::StdOp::IoPrintln
                    | crate::StdOp::IoEprint
                    | crate::StdOp::IoPrintInt { .. }
                    | crate::StdOp::IoPrintBool { .. }
                    | crate::StdOp::IoPrintFloat { .. }
                    | crate::StdOp::OsExit
                    | crate::StdOp::FmtAppend { .. } => IrType::Void,
                    crate::StdOp::FmtArena { .. } => IrType::Str,
                    crate::StdOp::OsArgs => IrType::Slice,
                    crate::StdOp::ClockNowMs => IrType::U64,
                    crate::StdOp::TextFromUtf8
                    | crate::StdOp::IoReadLine
                    | crate::StdOp::OsGetenv
                    | crate::StdOp::NetTcpConnect
                    | crate::StdOp::FsExists
                    | crate::StdOp::FsReadDir
                    | crate::StdOp::FsIsDir
                    | crate::StdOp::FsCreateDir
                    | crate::StdOp::FsRemoveFile
                    | crate::StdOp::FsRemoveDir
                    | crate::StdOp::FsRename
                    | crate::StdOp::FsReadFile
                    | crate::StdOp::FsReadToVec
                    | crate::StdOp::FsWriteFile { .. }
                    | crate::StdOp::ProcessRun
                    | crate::StdOp::ProcessRunIn
                    | crate::StdOp::ProcessCapture
                    | crate::StdOp::ProcessCaptureIn => match result_id {
                        Some(rid) if (rid.0 as usize) < self.raw.results.len() => {
                            IrType::Result(*rid)
                        }
                        _ => {
                            self.emit(
                                "E0301",
                                "ir_invalid_result_id",
                                span,
                                "StdCall returning Result requires valid ResultId",
                                "StdCall ที่คืน Result ต้องมี ResultId ที่ถูกต้อง",
                            );
                            return;
                        }
                    },
                };
                self.verify_type_eq(inst.result_ty, expected_ret, span, "StdCall.result");
            }
            IrInstKind::VecNew { cap, .. } => {
                if let Some(ct) = self.check_value_use(ctx, *cap, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Usize, span, "VecNew.cap");
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "VecNew.result");
            }
            IrInstKind::VecPush { vec, val, elem_ty } => {
                if let Some(vt) = self.check_value_use(ctx, *vec, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Ptr, span, "VecPush.vec");
                }
                if let Some(xt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(xt, *elem_ty, span, "VecPush.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "VecPush.result");
            }
            IrInstKind::VecAppendText { vec, parts } => {
                if let Some(vt) = self.check_value_use(ctx, *vec, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Ptr, span, "VecAppendText.vec");
                }
                for (kind, val) in parts {
                    if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                        self.verify_type_eq(vt, kind.ir_type(), span, "VecAppendText.part");
                    }
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "VecAppendText.result");
            }
            IrInstKind::VecGet {
                vec,
                index,
                result_id,
                ..
            } => {
                if let Some(vt) = self.check_value_use(ctx, *vec, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Ptr, span, "VecGet.vec");
                }
                if let Some(it) = self.check_value_use(ctx, *index, b_idx, use_pos, span) {
                    self.verify_type_eq(it, IrType::Usize, span, "VecGet.index");
                }
                if (result_id.0 as usize) >= self.raw.results.len() {
                    self.emit(
                        "E0301",
                        "ir_invalid_result_id",
                        span,
                        format!("result id {} out of bounds", result_id.0),
                        format!("result id {} เกินขอบเขต", result_id.0),
                    );
                }
                self.verify_type_eq(
                    inst.result_ty,
                    IrType::Result(*result_id),
                    span,
                    "VecGet.result",
                );
            }
            IrInstKind::VecPop { vec, result_id, .. } => {
                if let Some(vt) = self.check_value_use(ctx, *vec, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Ptr, span, "VecPop.vec");
                }
                if (result_id.0 as usize) >= self.raw.results.len() {
                    self.emit(
                        "E0301",
                        "ir_invalid_result_id",
                        span,
                        format!("result id {} out of bounds", result_id.0),
                        format!("result id {} เกินขอบเขต", result_id.0),
                    );
                }
                self.verify_type_eq(
                    inst.result_ty,
                    IrType::Result(*result_id),
                    span,
                    "VecPop.result",
                );
            }
            IrInstKind::VecLen { vec } => {
                if let Some(vt) = self.check_value_use(ctx, *vec, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Ptr, span, "VecLen.vec");
                }
                self.verify_type_eq(inst.result_ty, IrType::Usize, span, "VecLen.result");
            }
            IrInstKind::VecBytes { vec } => {
                if let Some(vt) = self.check_value_use(ctx, *vec, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Ptr, span, "VecBytes.vec");
                }
                self.verify_type_eq(inst.result_ty, IrType::Slice, span, "VecBytes.result");
            }
            IrInstKind::VecFree { vec } => {
                if let Some(vt) = self.check_value_use(ctx, *vec, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, IrType::Ptr, span, "VecFree.vec");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "VecFree.result");
            }
            IrInstKind::MapNew { cap, .. } => {
                if let Some(ct) = self.check_value_use(ctx, *cap, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Usize, span, "MapNew.cap");
                }
                self.verify_type_eq(inst.result_ty, IrType::Ptr, span, "MapNew.result");
            }
            IrInstKind::MapInsert {
                map,
                key,
                val,
                key_ty,
                val_ty,
            } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "MapInsert.map");
                }
                if let Some(kt) = self.check_value_use(ctx, *key, b_idx, use_pos, span) {
                    self.verify_type_eq(kt, *key_ty, span, "MapInsert.key");
                }
                if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                    self.verify_type_eq(vt, *val_ty, span, "MapInsert.val");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "MapInsert.result");
            }
            IrInstKind::MapGet {
                map,
                key,
                result_id,
                key_ty,
                ..
            } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "MapGet.map");
                }
                if let Some(kt) = self.check_value_use(ctx, *key, b_idx, use_pos, span) {
                    self.verify_type_eq(kt, *key_ty, span, "MapGet.key");
                }
                if (result_id.0 as usize) >= self.raw.results.len() {
                    self.emit(
                        "E0301",
                        "ir_invalid_result_id",
                        span,
                        format!("result id {} out of bounds", result_id.0),
                        format!("result id {} เกินขอบเขต", result_id.0),
                    );
                }
                self.verify_type_eq(
                    inst.result_ty,
                    IrType::Result(*result_id),
                    span,
                    "MapGet.result",
                );
            }
            IrInstKind::MapLen { map } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "MapLen.map");
                }
                self.verify_type_eq(inst.result_ty, IrType::Usize, span, "MapLen.result");
            }
            IrInstKind::MapFree { map } => {
                if let Some(mt) = self.check_value_use(ctx, *map, b_idx, use_pos, span) {
                    self.verify_type_eq(mt, IrType::Ptr, span, "MapFree.map");
                }
                self.verify_type_eq(inst.result_ty, IrType::Void, span, "MapFree.result");
            }
        }
    }

    /// ตรวจความถูกต้องของ `struct_id` และ `field_idx` แล้วคืนชนิดของฟิลด์
    fn verify_struct_field(
        &mut self,
        struct_id: crate::ir::StructId,
        field_idx: u32,
        span: &Span,
    ) -> Option<IrType> {
        let Some(st) = self.raw.structs.get(struct_id.0 as usize) else {
            self.emit(
                "E0301",
                "ir_invalid_struct_id",
                span,
                format!("struct id {} out of bounds", struct_id.0),
                format!("struct id {} เกินขอบเขต", struct_id.0),
            );
            return None;
        };
        let Some(field) = st.fields.get(field_idx as usize) else {
            self.emit(
                "E0301",
                "ir_invalid_field_idx",
                span,
                format!(
                    "field index {field_idx} out of bounds for struct `{}`",
                    st.name
                ),
                format!("ดัชนีฟิลด์ {field_idx} เกินขอบเขตของ struct `{}`", st.name),
            );
            return None;
        };
        Some(field.ty)
    }

    /// ตรวจความถูกต้องของ terminator ปิดท้าย basic block (ชนิดเงื่อนไขและค่าคืนกลับ)
    fn verify_terminator(&mut self, ctx: &FnCheckCtx<'_>, term: &IrTerminator, b_idx: usize) {
        let func = ctx.func;
        let use_pos = usize::MAX;
        match term {
            IrTerminator::Br { .. } => {}
            IrTerminator::CondBr { cond, span, .. } => {
                if let Some(ct) = self.check_value_use(ctx, *cond, b_idx, use_pos, span) {
                    self.verify_type_eq(ct, IrType::Bool, span, "CondBr.cond");
                }
            }
            IrTerminator::Ret { value, span } => match (value, func.ret) {
                (None, IrType::Void) => {}
                (Some(val), expected) if expected != IrType::Void => {
                    if let Some(vt) = self.check_value_use(ctx, *val, b_idx, use_pos, span) {
                        self.verify_type_eq(vt, expected, span, "Ret.value");
                    }
                }
                _ => {
                    self.emit(
                        "E0301",
                        "ir_return_mismatch",
                        span,
                        format!(
                            "return terminator does not match function return type {:?}",
                            func.ret
                        ),
                        format!("คำสั่ง return ไม่ตรงกับชนิดคืนค่าของฟังก์ชัน {:?}", func.ret),
                    );
                }
            },
            IrTerminator::Panic { code, msg, span } => {
                self.verify_string_id(*code, span);
                self.verify_string_id(*msg, span);
            }
        }
    }
}

/// ต้นไม้ dominator ของ block ที่เดินถึงได้จาก entry
///
/// เก็บเฉพาะ dominator ที่ใกล้ที่สุดของแต่ละ block แทนเซ็ตเต็มซึ่งโตเป็นกำลังสอง (`BUG-060`)
struct Dominators {
    /// ช่วงเลขลำดับ `[เริ่ม, จบ)` ของต้นไม้ย่อยใต้แต่ละ block; `None` คือเดินไปไม่ถึง
    spans: Vec<Option<(usize, usize)>>,
}

impl Dominators {
    /// ใช้วิธีของ Cooper, Harvey และ Kennedy ("A Simple, Fast Dominance Algorithm")
    fn new(succs: &[Vec<usize>], preds: &[Vec<usize>]) -> Self {
        let order = reverse_postorder(succs);
        let mut spans = vec![None; succs.len()];
        let mut rank: Vec<Option<usize>> = vec![None; succs.len()];
        for (at, &block) in order.iter().enumerate() {
            rank[block] = Some(at);
        }

        // จากนี้เรียก block ด้วยลำดับใน `order` ซึ่ง dominator มาก่อนเสมอ
        let mut idom: Vec<Option<usize>> = vec![None; order.len()];
        if let Some(entry) = idom.first_mut() {
            *entry = Some(0);
        }
        let mut changed = true;
        while changed {
            changed = false;
            for (at, &block) in order.iter().enumerate().skip(1) {
                let known = preds[block].iter().filter_map(|&pred| rank[pred]);
                let new = known
                    .filter(|&pred| idom[pred].is_some())
                    .reduce(|a, b| common_dominator(&idom, a, b));
                if new != idom[at] {
                    idom[at] = new;
                    changed = true;
                }
            }
        }

        let mut size = vec![1usize; order.len()];
        for at in (1..order.len()).rev() {
            if let Some(parent) = idom[at] {
                size[parent] += size[at];
            }
        }
        // เลขว่างถัดไปสำหรับลูกของแต่ละ block
        let mut next = vec![1usize; order.len()];
        for (at, &block) in order.iter().enumerate() {
            let start = match idom[at] {
                Some(parent) if at != 0 => {
                    let start = next[parent];
                    next[parent] += size[at];
                    start
                }
                _ => 0,
            };
            next[at] = start + 1;
            spans[block] = Some((start, start + size[at]));
        }
        Self { spans }
    }

    fn is_reachable(&self, block: usize) -> bool {
        self.spans.get(block).is_some_and(Option::is_some)
    }

    /// ทุกทางจาก entry มาถึง `block` ต้องผ่าน `by`
    fn dominates(&self, by: usize, block: usize) -> bool {
        let span = |at: usize| self.spans.get(at).copied().flatten();
        match (span(by), span(block)) {
            (Some((start, end)), Some((at, _))) => (start..end).contains(&at),
            _ => false,
        }
    }
}

/// dominator ร่วมที่ใกล้ที่สุดของ `a` และ `b` ซึ่งเป็นลำดับใน reverse postorder
fn common_dominator(idom: &[Option<usize>], mut a: usize, mut b: usize) -> usize {
    while a != b {
        let deeper = if a > b { &mut a } else { &mut b };
        // ทุก block ที่ส่งเข้ามามี `idom` แล้ว และ `idom` มีลำดับน้อยกว่าเสมอ จึงจบที่ entry
        *deeper = idom[*deeper].unwrap_or(0);
    }
    a
}

/// block ที่เดินถึงได้จาก entry (`0`) โดยผู้มาก่อนอยู่ก่อนเสมอยกเว้นทางวนกลับ
fn reverse_postorder(succs: &[Vec<usize>]) -> Vec<usize> {
    let mut order = Vec::new();
    let mut seen = vec![false; succs.len()];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    if let Some(entry) = seen.first_mut() {
        *entry = true;
        stack.push((0, 0));
    }
    while let Some((block, child)) = stack.last_mut() {
        if let Some(&next) = succs[*block].get(*child) {
            *child += 1;
            if !seen[next] {
                seen[next] = true;
                stack.push((next, 0));
            }
        } else {
            order.push(*block);
            stack.pop();
        }
    }
    order.reverse();
    order
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, VecDeque};

    use super::*;
    use crate::ir::{BlockId, FuncId, IrBlock, IrInst, IrInstKind, StringId};

    fn sp() -> Span {
        Span::point("bad.vex", 1, 1, 0)
    }

    fn base_raw(blocks: Vec<IrBlock>, profile: BuildProfile) -> RawIrModule {
        RawIrModule {
            package: "demo".to_string(),
            span: sp(),
            profile,
            structs: Vec::new(),
            results: Vec::new(),
            externs: Vec::new(),
            functions: vec![IrFunction {
                id: FuncId(0),
                name: "main".to_string(),
                params: Vec::new(),
                ret: IrType::Void,
                slots: Vec::new(),
                blocks,
                span: sp(),
            }],
            strings: vec!["x".to_string(), "i64".to_string()],
        }
    }

    #[test]
    fn rejects_missing_terminator() {
        let raw = base_raw(
            vec![IrBlock {
                id: BlockId(0),
                insts: Vec::new(),
                terminator: None,
            }],
            BuildProfile::Dev,
        );
        let errs = verify_raw_module(&raw);
        assert!(errs.iter().any(|d| d.kind == "ir_missing_terminator"));
    }

    #[test]
    fn rejects_duplicate_and_undefined_value_id() {
        let raw_dup = base_raw(
            vec![IrBlock {
                id: BlockId(0),
                insts: vec![
                    IrInst {
                        result: Some(ValueId(0)),
                        result_ty: IrType::I64,
                        kind: IrInstKind::ConstInt {
                            ty: IrType::I64,
                            bits: 1,
                        },
                        span: sp(),
                    },
                    IrInst {
                        result: Some(ValueId(0)),
                        result_ty: IrType::I64,
                        kind: IrInstKind::ConstInt {
                            ty: IrType::I64,
                            bits: 2,
                        },
                        span: sp(),
                    },
                ],
                terminator: Some(IrTerminator::Ret {
                    value: None,
                    span: sp(),
                }),
            }],
            BuildProfile::Dev,
        );
        assert!(
            verify_raw_module(&raw_dup)
                .iter()
                .any(|d| d.kind == "ir_duplicate_value_def")
        );

        let raw_undef = base_raw(
            vec![IrBlock {
                id: BlockId(0),
                insts: Vec::new(),
                terminator: Some(IrTerminator::CondBr {
                    cond: ValueId(99),
                    then_bb: BlockId(0),
                    else_bb: BlockId(0),
                    span: sp(),
                }),
            }],
            BuildProfile::Dev,
        );
        assert!(
            verify_raw_module(&raw_undef)
                .iter()
                .any(|d| d.kind == "ir_undefined_value")
        );
    }

    #[test]
    fn rejects_non_dominating_cross_branch_value_use() {
        // v1 นิยามใน bb1 แต่ถูกใช้ใน bb2 (ซึ่ง bb1 ไม่ dominate bb2)
        let raw = base_raw(
            vec![
                IrBlock {
                    id: BlockId(0),
                    insts: vec![IrInst {
                        result: Some(ValueId(0)),
                        result_ty: IrType::Bool,
                        kind: IrInstKind::ConstBool(true),
                        span: sp(),
                    }],
                    terminator: Some(IrTerminator::CondBr {
                        cond: ValueId(0),
                        then_bb: BlockId(1),
                        else_bb: BlockId(2),
                        span: sp(),
                    }),
                },
                IrBlock {
                    id: BlockId(1),
                    insts: vec![IrInst {
                        result: Some(ValueId(1)),
                        result_ty: IrType::Bool,
                        kind: IrInstKind::ConstBool(false),
                        span: sp(),
                    }],
                    terminator: Some(IrTerminator::Br {
                        target: BlockId(2),
                        span: sp(),
                    }),
                },
                IrBlock {
                    id: BlockId(2),
                    insts: vec![IrInst {
                        result: Some(ValueId(2)),
                        result_ty: IrType::Bool,
                        kind: IrInstKind::UnaryNot {
                            operand: ValueId(1),
                        },
                        span: sp(),
                    }],
                    terminator: Some(IrTerminator::Ret {
                        value: None,
                        span: sp(),
                    }),
                },
            ],
            BuildProfile::Dev,
        );
        assert!(
            verify_raw_module(&raw)
                .iter()
                .any(|d| d.kind == "ir_non_dominating_use")
        );
    }

    #[test]
    fn rejects_invalid_branch_target_and_non_bool_cond_and_release_dbg() {
        let raw_bad_bb = base_raw(
            vec![IrBlock {
                id: BlockId(0),
                insts: Vec::new(),
                terminator: Some(IrTerminator::Br {
                    target: BlockId(7),
                    span: sp(),
                }),
            }],
            BuildProfile::Dev,
        );
        assert!(
            verify_raw_module(&raw_bad_bb)
                .iter()
                .any(|d| d.kind == "ir_invalid_block_target")
        );

        let raw_non_bool = base_raw(
            vec![IrBlock {
                id: BlockId(0),
                insts: vec![IrInst {
                    result: Some(ValueId(0)),
                    result_ty: IrType::I64,
                    kind: IrInstKind::ConstInt {
                        ty: IrType::I64,
                        bits: 1,
                    },
                    span: sp(),
                }],
                terminator: Some(IrTerminator::CondBr {
                    cond: ValueId(0),
                    then_bb: BlockId(0),
                    else_bb: BlockId(0),
                    span: sp(),
                }),
            }],
            BuildProfile::Dev,
        );
        assert!(
            verify_raw_module(&raw_non_bool)
                .iter()
                .any(|d| d.kind == "ir_type_mismatch")
        );

        let raw_dbg_release = base_raw(
            vec![IrBlock {
                id: BlockId(0),
                insts: vec![
                    IrInst {
                        result: Some(ValueId(0)),
                        result_ty: IrType::I64,
                        kind: IrInstKind::ConstInt {
                            ty: IrType::I64,
                            bits: 42,
                        },
                        span: sp(),
                    },
                    IrInst {
                        result: Some(ValueId(1)),
                        result_ty: IrType::I64,
                        kind: IrInstKind::DbgPrint {
                            label_id: StringId(0),
                            ty_name_id: StringId(1),
                            val: ValueId(0),
                            val_ty: IrType::I64,
                        },
                        span: sp(),
                    },
                ],
                terminator: Some(IrTerminator::Ret {
                    value: None,
                    span: sp(),
                }),
            }],
            BuildProfile::Release,
        );
        assert!(
            verify_raw_module(&raw_dbg_release)
                .iter()
                .any(|d| d.kind == "dbg_in_release_ir")
        );
    }

    /// หา set ของ basic block ที่เดินถึงได้จาก entry block (`0`) ด้วย BFS
    fn compute_reachable(block_count: usize, succs: &[Vec<usize>]) -> BTreeSet<usize> {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        if block_count > 0 {
            visited.insert(0);
            queue.push_back(0);
        }
        while let Some(cur) = queue.pop_front() {
            for &next in &succs[cur] {
                if visited.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        visited
    }

    /// ตัวเฉลยแบบตรงตามนิยาม: คำนวณ dominator set ของทุก reachable block แบบ iterative fixed-point
    fn compute_dominators(
        block_count: usize,
        reachable: &BTreeSet<usize>,
        preds: &[Vec<usize>],
    ) -> Vec<BTreeSet<usize>> {
        let mut dom: Vec<BTreeSet<usize>> = (0..block_count)
            .map(|b| {
                if b == 0 {
                    BTreeSet::from([0])
                } else if reachable.contains(&b) {
                    reachable.clone()
                } else {
                    BTreeSet::new()
                }
            })
            .collect();

        let mut changed = true;
        while changed {
            changed = false;
            for &b in reachable {
                if b == 0 {
                    continue;
                }
                let mut pred_iter = preds[b].iter().copied().filter(|p| reachable.contains(p));
                let Some(first) = pred_iter.next() else {
                    continue;
                };
                let mut new_set = dom[first].clone();
                for p in pred_iter {
                    new_set.retain(|node| dom[p].contains(node));
                }
                new_set.insert(b);
                if new_set != dom[b] {
                    dom[b] = new_set;
                    changed = true;
                }
            }
        }
        dom
    }

    /// เทียบกับตัวเฉลยทุกคู่ block บนกราฟสุ่ม รวมทางวนกลับ ทางซ้ำ และ block ที่เดินไปไม่ถึง
    #[test]
    fn dominator_tree_matches_full_sets_on_random_graphs() {
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let (mut dominated, mut unreachable) = (0, 0);
        for round in 0..3000 {
            let count = 1 + random(14);
            let mut succs = vec![Vec::new(); count];
            let mut preds = vec![Vec::new(); count];
            for (from, out) in succs.iter_mut().enumerate() {
                for _ in 0..random(3) {
                    // ครึ่งหนึ่งเป็นกราฟที่ไปข้างหน้าเป็นหลักเหมือนโค้ดจริง
                    let near = round % 2 == 0 && random(4) > 0;
                    let to = if near {
                        (from + 1 + random(3)).min(count - 1)
                    } else {
                        random(count)
                    };
                    out.push(to);
                    preds[to].push(from);
                }
            }
            let reachable = compute_reachable(count, &succs);
            let sets = compute_dominators(count, &reachable, &preds);
            let tree = Dominators::new(&succs, &preds);
            for (block, set) in sets.iter().enumerate() {
                assert_eq!(
                    tree.is_reachable(block),
                    reachable.contains(&block),
                    "{succs:?}"
                );
                unreachable += usize::from(!reachable.contains(&block));
                for by in 0..count {
                    let want = set.contains(&by);
                    assert_eq!(
                        tree.dominates(by, block),
                        want,
                        "bb{by} -> bb{block}: {succs:?}"
                    );
                    dominated += usize::from(want && by != block && by != 0);
                }
            }
        }
        assert!(
            dominated > 1000 && unreachable > 1000,
            "{dominated} {unreachable}"
        );
    }
}
