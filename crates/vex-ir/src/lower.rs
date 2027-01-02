//! ตัวแปลง `TypedAst` จาก `vex-sema` ไปเป็น `RawIrModule` (SSA IR + CFG)
//!
//! ใช้ local stack slot สำหรับพารามิเตอร์และตัวแปรท้องถิ่น (`:=` / `var`) เพื่อให้
//! การแก้ไขค่าข้าม `if`/`for`, `&x` และ `(*mp).field = val` ทำงานตรงไปตรงมาโดยไม่เสี่ยงบั๊ก phi

use std::collections::BTreeMap;
use vex_diag::{Diagnostic, Severity, Span};
use vex_parser::{
    BinaryOp, Block, CallArg, ContractClause, ContractKind, DeferBody, ElseBranch, Expr, ExprKind,
    ForStmt, FuncDecl, IfStmt, MatchArm, MatchStmt, ParamMode, Stmt, TopDecl, UnaryOp,
};
use vex_sema::{BuildProfile, FuncSig, Type, TypedAst, is_place_expr};

use crate::ir::{
    BinOpKind, BlockId, CmpOp, ContainerKind, EnumId, ExternId, FuncId, IrBlock, IrEnum,
    IrEnumVariant, IrExternFn, IrField, IrFunction, IrInst, IrInstKind, IrLocalSlot, IrParam,
    IrResult, IrStruct, IrTerminator, IrType, OverflowMode, RawIrModule, ResultId, SlotId,
    StringId, StructId, ValueId, align_up,
};

/// แปลง `TypedAst` เป็น `RawIrModule` (คืน `Err` แบบ fail-closed หากพบสภาพไม่คาดคิด)
pub(crate) fn lower_typed_ast(
    ast: TypedAst,
) -> Result<(RawIrModule, Vec<IrEnum>), Vec<Diagnostic>> {
    let mut ctx = ModuleLowerer {
        profile: ast.profile(),
        ast_structs: ast.structs().clone(),
        ast_enums: ast.enums().clone(),
        ast_funcs: ast.functions().clone(),
        struct_ids: BTreeMap::new(),
        enum_ids: BTreeMap::new(),
        result_map: BTreeMap::new(),
        func_ids: BTreeMap::new(),
        extern_ids: BTreeMap::new(),
        structs: Vec::new(),
        enums: Vec::new(),
        results: Vec::new(),
        externs: Vec::new(),
        functions: Vec::new(),
        strings: Vec::new(),
        string_map: BTreeMap::new(),
        diagnostics: Vec::new(),
    };

    ctx.lower_decls(ast.ast().decls());

    if !ctx.diagnostics.is_empty() {
        return Err(ctx.diagnostics);
    }

    let raw = RawIrModule {
        package: ast.package().to_string(),
        span: ast.span().clone(),
        profile: ast.profile(),
        structs: ctx.structs,
        results: ctx.results,
        externs: ctx.externs,
        functions: ctx.functions,
        strings: ctx.strings,
    };
    Ok((raw, ctx.enums))
}

/// สถานะและตารางกลางระหว่างแปลง `TypedAst` เป็น `RawIrModule`
struct ModuleLowerer {
    profile: BuildProfile,
    ast_structs: BTreeMap<String, vex_sema::StructInfo>,
    ast_enums: BTreeMap<String, vex_sema::EnumInfo>,
    ast_funcs: BTreeMap<String, FuncSig>,
    struct_ids: BTreeMap<String, StructId>,
    enum_ids: BTreeMap<String, EnumId>,
    result_map: BTreeMap<(IrType, IrType), ResultId>,
    func_ids: BTreeMap<String, FuncId>,
    extern_ids: BTreeMap<String, ExternId>,
    structs: Vec<IrStruct>,
    enums: Vec<IrEnum>,
    results: Vec<IrResult>,
    externs: Vec<IrExternFn>,
    functions: Vec<IrFunction>,
    strings: Vec<String>,
    string_map: BTreeMap<String, StringId>,
    diagnostics: Vec<Diagnostic>,
}

impl ModuleLowerer {
    /// บันทึกข้อผิดพลาดระหว่าง IR lowering (`E0301`)
    fn emit(&mut self, span: &Span, en: impl Into<String>, th: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            code: "E0301",
            kind: "ir_lowering_error",
            severity: Severity::Error,
            span: Some(span.clone()),
            message_en: en.into(),
            message_th: th.into(),
            suggested_edits: Vec::new(),
        });
    }

    /// ลงทะเบียน string literal ในตาราง rodata แบบไม่ซ้ำแล้วคืน `StringId`
    fn intern_string(&mut self, s: &str) -> StringId {
        if let Some(&id) = self.string_map.get(s) {
            return id;
        }
        let id = StringId(self.strings.len() as u32);
        self.strings.push(s.to_string());
        self.string_map.insert(s.to_string(), id);
        id
    }

    /// ลงทะเบียนและคำนวณ layout `{ tag: u8, payload }` ของ `Result[ok, err]` แบบไม่ซ้ำ
    fn intern_result(&mut self, ok: IrType, err: IrType) -> ResultId {
        if let Some(&id) = self.result_map.get(&(ok, err)) {
            return id;
        }
        let (ok_size, ok_align) = ok.size_and_align_with(&self.structs, &self.results, &self.enums);
        let (err_size, err_align) =
            err.size_and_align_with(&self.structs, &self.results, &self.enums);
        let max_align = ok_align.max(err_align).max(1);
        let max_size = ok_size.max(err_size);
        let payload_offset = align_up(1, max_align);
        let size = align_up(payload_offset.saturating_add(max_size), max_align);
        let id = ResultId(self.results.len() as u32);
        self.results.push(IrResult {
            id,
            ok,
            err,
            payload_offset,
            size,
            align: max_align,
        });
        self.result_map.insert((ok, err), id);
        id
    }

    /// แปลงชนิดจาก `vex-sema` เป็น `IrType` พร้อม intern `Result` อัตโนมัติ
    fn sema_to_ir(&mut self, ty: &Type, span: &Span) -> Option<IrType> {
        if let Type::Result { ok, err } = ty {
            let ok_ir = self.sema_to_ir(ok, span)?;
            let err_ir = self.sema_to_ir(err, span)?;
            let rid = self.intern_result(ok_ir, err_ir);
            return Some(IrType::Result(rid));
        }
        if let Type::Enum(name) = ty {
            return self.enum_ids.get(name).copied().map(IrType::Enum);
        }
        match IrType::from_sema(ty, &self.struct_ids) {
            Some(t) => Some(t),
            None => {
                self.emit(
                    span,
                    format!("cannot lower unknown type `{}`", ty.display_name()),
                    format!("ไม่สามารถแปลงชนิด `{}` เป็น IR ได้", ty.display_name()),
                );
                None
            }
        }
    }

    /// ตรวจว่าชนิด `struct`/`enum`/`Result` ที่อ้างถึงภายในมี layout คำนวณเสร็จแล้วหรือไม่
    fn sema_type_deps_ready(&self, ty: &Type, struct_done: &[bool], enum_done: &[bool]) -> bool {
        match ty {
            Type::Struct(name) => self
                .struct_ids
                .get(name)
                .is_some_and(|id| struct_done[id.0 as usize]),
            Type::Enum(name) => self
                .enum_ids
                .get(name)
                .is_some_and(|id| enum_done[id.0 as usize]),
            Type::Result { ok, err } => {
                self.sema_type_deps_ready(ok, struct_done, enum_done)
                    && self.sema_type_deps_ready(err, struct_done, enum_done)
            }
            _ => true,
        }
    }

    /// แปลง declarations ทั้งโมดูล: จอง id → คำนวณ layout แบบ C-ABI → ลงทะเบียนฟังก์ชัน → lower body
    fn lower_decls(&mut self, decls: &[TopDecl]) {
        // 1) กำหนด StructId และ EnumId ให้ครบก่อนเพื่อให้ layout อ้างข้ามกันได้
        let struct_names: Vec<String> = self.ast_structs.keys().cloned().collect();
        for name in &struct_names {
            let id = StructId(self.structs.len() as u32);
            self.struct_ids.insert(name.clone(), id);
            if let Some(info) = self.ast_structs.get(name) {
                self.structs.push(IrStruct {
                    id,
                    name: info.name.clone(),
                    fields: Vec::new(),
                    size: 0,
                    align: 1,
                    span: info.span.clone(),
                });
            }
        }
        let enum_names: Vec<String> = self.ast_enums.keys().cloned().collect();
        for name in &enum_names {
            let id = EnumId(self.enums.len() as u32);
            self.enum_ids.insert(name.clone(), id);
            if let Some(info) = self.ast_enums.get(name) {
                self.enums.push(IrEnum {
                    id,
                    name: info.name.clone(),
                    variants: Vec::new(),
                    payload_offset: 1,
                    size: 0,
                    align: 1,
                    span: info.span.clone(),
                });
            }
        }

        // คำนวณ field offset, size และ align แบบ C (วนแก้จนครบในกรณีประกาศสลับลำดับ)
        let mut struct_done = vec![false; self.structs.len()];
        let mut enum_done = vec![false; self.enums.len()];
        let total = struct_names.len() + enum_names.len();
        for _ in 0..=total {
            let mut progress = false;
            for (idx, name) in struct_names.iter().enumerate() {
                if struct_done[idx] {
                    continue;
                }
                let Some(info) = self.ast_structs.get(name).cloned() else {
                    continue;
                };
                let deps_ready = info
                    .fields
                    .iter()
                    .all(|f| self.sema_type_deps_ready(&f.ty, &struct_done, &enum_done));
                if !deps_ready {
                    continue;
                }
                let mut offset: u32 = 0;
                let mut max_align: u32 = 1;
                let mut ir_fields = Vec::with_capacity(info.fields.len());
                for f in &info.fields {
                    let Some(ir_ty) = self.sema_to_ir(&f.ty, &f.span) else {
                        continue;
                    };
                    let (fsize, falign) =
                        ir_ty.size_and_align_with(&self.structs, &self.results, &self.enums);
                    offset = align_up(offset, falign);
                    ir_fields.push(IrField {
                        name: f.name.clone(),
                        ty: ir_ty,
                        offset,
                    });
                    offset = offset.saturating_add(fsize);
                    max_align = max_align.max(falign);
                }
                let total_size = align_up(offset, max_align);
                self.structs[idx].fields = ir_fields;
                self.structs[idx].size = total_size;
                self.structs[idx].align = max_align;
                struct_done[idx] = true;
                progress = true;
            }
            for (idx, name) in enum_names.iter().enumerate() {
                if enum_done[idx] {
                    continue;
                }
                let Some(info) = self.ast_enums.get(name).cloned() else {
                    continue;
                };
                let deps_ready = info.variants.iter().all(|v| {
                    v.fields
                        .iter()
                        .all(|t| self.sema_type_deps_ready(t, &struct_done, &enum_done))
                });
                if !deps_ready {
                    continue;
                }
                let mut variants = Vec::with_capacity(info.variants.len());
                let mut max_align: u32 = 1;
                let mut max_payload: u32 = 0;
                let mut rel_offsets_all: Vec<Vec<u32>> = Vec::new();
                for (tag, v) in info.variants.iter().enumerate() {
                    let mut rel_off: u32 = 0;
                    let mut fields = Vec::with_capacity(v.fields.len());
                    let mut rel_offsets = Vec::with_capacity(v.fields.len());
                    for fty in &v.fields {
                        let Some(ir_ty) = self.sema_to_ir(fty, &v.span) else {
                            continue;
                        };
                        let (fsize, falign) =
                            ir_ty.size_and_align_with(&self.structs, &self.results, &self.enums);
                        rel_off = align_up(rel_off, falign);
                        rel_offsets.push(rel_off);
                        fields.push(ir_ty);
                        rel_off = rel_off.saturating_add(fsize);
                        max_align = max_align.max(falign);
                    }
                    max_payload = max_payload.max(rel_off);
                    rel_offsets_all.push(rel_offsets);
                    variants.push(IrEnumVariant {
                        name: v.name.clone(),
                        tag: tag as u32,
                        fields,
                        field_offsets: Vec::new(),
                    });
                }
                let payload_offset = align_up(1, max_align);
                for (v, rels) in variants.iter_mut().zip(rel_offsets_all) {
                    v.field_offsets = rels
                        .into_iter()
                        .map(|r| payload_offset.saturating_add(r))
                        .collect();
                }
                let size = align_up(payload_offset.saturating_add(max_payload), max_align);
                self.enums[idx].variants = variants;
                self.enums[idx].payload_offset = payload_offset;
                self.enums[idx].size = size;
                self.enums[idx].align = max_align;
                enum_done[idx] = true;
                progress = true;
            }
            if !progress {
                break;
            }
        }

        // 2) ลงทะเบียน extern "C" และฟังก์ชันภาษา Vex ทั้งหมดก่อน lower body
        let func_sigs: Vec<FuncSig> = self.ast_funcs.values().cloned().collect();
        for sig in func_sigs {
            let mut ir_params = Vec::with_capacity(sig.params.len());
            for (idx, p) in sig.params.iter().enumerate() {
                let mode = sig.param_modes.get(idx).copied().unwrap_or(ParamMode::Let);
                if !sig.is_extern && mode == ParamMode::Inout {
                    ir_params.push(IrType::Ptr);
                } else if let Some(t) = self.sema_to_ir(p, &sig.span) {
                    ir_params.push(t);
                }
            }
            let ret = self.sema_to_ir(&sig.ret, &sig.span).unwrap_or(IrType::Void);
            if sig.is_extern {
                let id = ExternId(self.externs.len() as u32);
                self.extern_ids.insert(sig.name.clone(), id);
                self.externs.push(IrExternFn {
                    id,
                    name: sig.name,
                    params: ir_params,
                    ret,
                    is_variadic: sig.is_variadic,
                    span: sig.span,
                });
            } else {
                let id = FuncId(self.functions.len() as u32);
                self.func_ids.insert(sig.name.clone(), id);
                self.functions.push(IrFunction {
                    id,
                    name: sig.name,
                    params: Vec::new(),
                    ret,
                    slots: Vec::new(),
                    blocks: Vec::new(),
                    span: sig.span,
                });
            }
        }

        // 3) Lower เนื้อหาของทุกฟังก์ชัน
        for decl in decls {
            if let TopDecl::Func(func) = decl {
                self.lower_func_body(func);
            }
        }
    }

    /// จอง `FuncId` ใหม่สำหรับ thunk ของ `spawn` (`D-041`)
    fn alloc_thunk_func(&mut self, prefix: &str, span: &Span) -> FuncId {
        let id = FuncId(self.functions.len() as u32);
        self.functions.push(IrFunction {
            id,
            name: format!("{prefix}_{}", id.0),
            params: vec![IrParam {
                name: "ctx".to_string(),
                ty: IrType::Ptr,
                val: ValueId(0),
                inout: None,
                span: span.clone(),
            }],
            ret: IrType::Void,
            slots: Vec::new(),
            blocks: Vec::new(),
            span: span.clone(),
        });
        id
    }

    /// แปลงเนื้อหาฟังก์ชันหนึ่งตัวเป็น basic blocks, local slots และ cleanup scopes
    fn lower_func_body(&mut self, func: &FuncDecl) {
        let Some(&func_id) = self.func_ids.get(&func.name) else {
            return;
        };
        let Some(sig) = self.ast_funcs.get(&func.name).cloned() else {
            return;
        };
        let ret_ir = self
            .sema_to_ir(&sig.ret, &func.span)
            .unwrap_or(IrType::Void);

        let ensures = if self.profile == BuildProfile::Dev {
            func.contracts
                .iter()
                .filter(|c| c.kind == ContractKind::Ensures)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let mut fl = FnLowerer {
            module: self,
            next_val: 0,
            slots: Vec::new(),
            blocks: Vec::new(),
            cur_bb: BlockId(0),
            scopes: Vec::new(),
            cleanup_scopes: Vec::new(),
            scope_handles: Vec::new(),
            arena_handles: Vec::new(),
            arena_zero_flags: Vec::new(),
            next_region_id: 0,
            loop_stack: Vec::new(),
            temps: Vec::new(),
            ret_sema: sig.ret.clone(),
            ret_ir,
            ensures,
        };

        let entry = fl.new_block();
        fl.cur_bb = entry;
        fl.push_scope();

        let mut ir_params = Vec::with_capacity(func.params.len());
        for (p_ast, (p_sema, &mode)) in func
            .params
            .iter()
            .zip(sig.params.iter().zip(sig.param_modes.iter()))
        {
            let Some(inner_ir) = fl.module.sema_to_ir(p_sema, &p_ast.span) else {
                continue;
            };
            let is_indirect = mode == ParamMode::Inout;
            // พารามิเตอร์ `inout` รับเป็น pointer ชี้ไปยังตำแหน่งหน่วยความจำของผู้เรียก
            let param_ir = if is_indirect { IrType::Ptr } else { inner_ir };
            let val = fl.fresh_val();
            ir_params.push(IrParam {
                name: p_ast.name.clone(),
                ty: param_ir,
                val,
                inout: is_indirect.then_some(inner_ir),
                span: p_ast.span.clone(),
            });
            let slot = fl.new_slot(&p_ast.name, param_ir, &p_ast.span);
            let slot_addr = fl.emit_val(
                IrType::Ptr,
                IrInstKind::SlotAddr { slot },
                p_ast.span.clone(),
            );
            fl.emit_void(
                IrInstKind::Store {
                    ptr: slot_addr,
                    val,
                    ty: param_ir,
                },
                p_ast.span.clone(),
            );
            // พารามิเตอร์ `move` ทำให้ฟังก์ชันนี้เป็นเจ้าของ จึงต้องคืนตอนออก scope
            let drop_flag = if mode == ParamMode::Move {
                fl.register_owned(slot, p_sema, inner_ir, &p_ast.span)
            } else {
                None
            };
            fl.bind_var(
                p_ast.name.clone(),
                LocalVar {
                    slot,
                    sema_ty: p_sema.clone(),
                    ir_ty: inner_ir,
                    is_indirect,
                    drop_flag,
                },
            );
        }

        fl.lower_block(&func.body, false);

        if !fl.is_terminated() {
            fl.emit_defers_down_to(0);
            if fl.ret_ir == IrType::Void {
                fl.terminate(IrTerminator::Ret {
                    value: None,
                    span: func.body.span.clone(),
                });
            } else {
                let code = fl.module.intern_string("E0910");
                let msg = fl
                    .module
                    .intern_string("reached end of non-void function without return");
                fl.terminate(IrTerminator::Panic {
                    code,
                    msg,
                    span: func.body.span.clone(),
                });
            }
        }

        fl.pop_scope();
        let target_fn = &mut fl.module.functions[func_id.0 as usize];
        target_fn.params = ir_params;
        target_fn.slots = fl.slots;
        target_fn.blocks = fl.blocks;
    }
}

/// ข้อมูลตัวแปรท้องถิ่นหรือพารามิเตอร์ที่ผูกไว้ใน stack slot ของฟังก์ชัน
#[derive(Debug, Clone)]
struct LocalVar {
    slot: SlotId,
    sema_ty: Type,
    ir_ty: IrType,
    /// `true` สำหรับพารามิเตอร์ `inout` ซึ่ง `slot` เก็บ `IrType::Ptr` ชี้ไปหาตำแหน่งจริงของผู้เรียก
    is_indirect: bool,
    /// ช่อง `bool` บอกว่าตัวแปร aggregate (`struct`/`enum`/`Result`) ยังเป็นเจ้าของ container ภายในอยู่
    drop_flag: Option<SlotId>,
}

/// ตัวแปรที่ scope เป็นเจ้าของ container และต้องคืนเมื่อออก scope (`D-025`)
///
/// container ตรงๆ ใช้ค่า null แทนสถานะ "ย้ายออกแล้ว" ส่วน aggregate ใช้ `drop_flag`
#[derive(Debug, Clone)]
struct OwnedSlot {
    slot: SlotId,
    drop_flag: Option<SlotId>,
    sema_ty: Type,
    ir_ty: IrType,
    span: Span,
}

/// ค่าชั่วคราวที่เป็นเจ้าของ container
#[derive(Clone)]
struct Temp {
    val: ValueId,
    ty: Type,
    span: Span,
    /// กำลังรอโอนไปให้เจ้าของใหม่ `mark_moved` จะเอาออกจากรายการเมื่อโอนจริง
    moving: bool,
}

/// เป้าหมายการกระโดดของ `break`/`continue` และระดับ cleanup/temp ที่ต้องคืนก่อนกระโดด
#[derive(Debug, Clone, Copy)]
struct LoopTarget {
    continue_bb: BlockId,
    break_bb: BlockId,
    defer_depth: usize,
    /// จำนวนค่าชั่วคราวที่ค้างอยู่ก่อนเข้าลูป (ค่าที่เกินจากนี้ต้องคืนก่อนกระโดดออก)
    temp_depth: usize,
}

/// ข้อมูล `@arena` ที่ผูกกับ lexical scope เพื่อปล่อย `ArenaExit` ตอนออกจาก scope
#[derive(Debug, Clone)]
struct ArenaScopeInfo {
    handle: ValueId,
    region_id: u32,
    zero_on_free: bool,
    span: Span,
}

/// รายการทรัพยากรที่ต้องคืนเมื่อจบ scope ตามลำดับ `scope_exit` → `defer` → `owned` → `arena` (`D-013`, `D-041`)
#[derive(Debug, Clone, Default)]
struct ScopeCleanup {
    scope: Option<(ValueId, Span)>,
    defers: Vec<DeferBody>,
    /// ตัวแปรที่เป็นเจ้าของ container ตามลำดับประกาศ (คืนแบบ LIFO หลัง `defer` และก่อน `ArenaExit`)
    owned: Vec<OwnedSlot>,
    arena: Option<ArenaScopeInfo>,
}

/// สถานะตัวสร้าง SSA IR ภายในฟังก์ชันเดียว
struct FnLowerer<'m> {
    module: &'m mut ModuleLowerer,
    next_val: u32,
    slots: Vec<IrLocalSlot>,
    blocks: Vec<IrBlock>,
    cur_bb: BlockId,
    scopes: Vec<BTreeMap<String, LocalVar>>,
    /// stack ของ cleanup (`scope` → `defer` LIFO → `owned` → `@arena` exit) แยกตาม lexical scope (`D-013`, `D-041`)
    cleanup_scopes: Vec<ScopeCleanup>,
    scope_handles: Vec<ValueId>,
    arena_handles: Vec<ValueId>,
    arena_zero_flags: Vec<bool>,
    next_region_id: u32,
    loop_stack: Vec<LoopTarget>,
    /// ค่าชั่วคราวที่เป็นเจ้าของ container และรอคืนเมื่อจบ statement (`D-026`)
    temps: Vec<Temp>,
    ret_sema: Type,
    ret_ir: IrType,
    /// เงื่อนไข `ensures` ที่ต้องตรวจเมื่อ `?` คืนค่าก่อนกำหนด (ว่างเสมอใน `--release`)
    ensures: Vec<ContractClause>,
}

impl<'m> FnLowerer<'m> {
    /// ออกเลข `ValueId` ใหม่ที่ไม่ซ้ำภายในฟังก์ชัน
    fn fresh_val(&mut self) -> ValueId {
        let id = ValueId(self.next_val);
        self.next_val += 1;
        id
    }

    /// สร้าง stack slot ใหม่สำหรับตัวแปรท้องถิ่นหรือค่าชั่วคราว
    fn new_slot(&mut self, name: &str, ty: IrType, span: &Span) -> SlotId {
        let id = SlotId(self.slots.len() as u32);
        self.slots.push(IrLocalSlot {
            id,
            name: name.to_string(),
            ty,
            span: span.clone(),
        });
        id
    }

    /// สร้าง basic block ใหม่ที่ยังไม่มี terminator
    fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(IrBlock {
            id,
            insts: Vec::new(),
            terminator: None,
        });
        id
    }

    /// ตรวจว่า basic block ปัจจุบันปิดด้วย terminator แล้วหรือยัง
    fn is_terminated(&self) -> bool {
        self.blocks
            .get(self.cur_bb.0 as usize)
            .is_some_and(|b| b.terminator.is_some())
    }

    /// ปล่อยคำสั่ง SSA ที่คืนค่าใหม่ลง block ปัจจุบัน (ข้ามหากปิด terminator แล้ว)
    fn emit_val(&mut self, ty: IrType, kind: IrInstKind, span: Span) -> ValueId {
        let id = self.fresh_val();
        if let Some(block) = self.blocks.get_mut(self.cur_bb.0 as usize)
            && block.terminator.is_none()
        {
            block.insts.push(IrInst {
                result: Some(id),
                result_ty: ty,
                kind,
                span,
            });
        }
        id
    }

    /// ปล่อยคำสั่งที่ไม่คืนค่า (`Void`) ลง block ปัจจุบัน
    fn emit_void(&mut self, kind: IrInstKind, span: Span) {
        if let Some(block) = self.blocks.get_mut(self.cur_bb.0 as usize)
            && block.terminator.is_none()
        {
            block.insts.push(IrInst {
                result: None,
                result_ty: IrType::Void,
                kind,
                span,
            });
        }
    }

    /// ปิด block ปัจจุบันด้วย terminator (ไม่เขียนทับหากมีอยู่แล้ว)
    fn terminate(&mut self, term: IrTerminator) {
        if let Some(block) = self.blocks.get_mut(self.cur_bb.0 as usize)
            && block.terminator.is_none()
        {
            block.terminator = Some(term);
        }
    }

    /// เปิด lexical scope ใหม่พร้อม stack `ScopeCleanup`
    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
        self.cleanup_scopes.push(ScopeCleanup::default());
    }

    /// ปิด lexical scope ปัจจุบัน
    fn pop_scope(&mut self) {
        let _ = self.scopes.pop();
        let _ = self.cleanup_scopes.pop();
    }

    /// รัน cleanup (`scope` → `defer` LIFO → `owned` → `ArenaExit`) ของ scope ปัจจุบัน
    fn emit_top_scope_defers(&mut self) {
        if let Some(top) = self.cleanup_scopes.last().cloned() {
            self.emit_scope_cleanup(&top, false);
        }
    }

    /// รัน cleanup ของทุก scope ตั้งแต่ชั้นในสุดลงไปจนถึง `target_depth` (`D-013`, `D-041`)
    fn emit_defers_down_to(&mut self, target_depth: usize) {
        let snapshot: Vec<ScopeCleanup> = self
            .cleanup_scopes
            .iter()
            .skip(target_depth)
            .cloned()
            .collect();
        for scope in snapshot.into_iter().rev() {
            self.emit_scope_cleanup(&scope, true);
        }
    }

    /// ปล่อยคำสั่ง cleanup ทั้งหมด (`scope` → `defer` → `owned` → `arena`) ของ scope หนึ่ง
    fn emit_scope_cleanup(&mut self, scope: &ScopeCleanup, early: bool) {
        // ขั้นที่ 0: หากเป็น `@scope` ต้อง join ทุก task ให้จบก่อนรัน `defer`/`@arena` (`05-concurrency.md` §5.1)
        if let Some((scope_handle, ref span)) = scope.scope
            && !self.is_terminated()
        {
            self.emit_void(
                IrInstKind::ScopeExit {
                    scope: scope_handle,
                    early,
                },
                span.clone(),
            );
        }
        // ขั้นที่ 1: รัน defer แบบ LIFO (ระหว่างนี้ SlotMap และ @arena ของ scope ยังมีชีวิตอยู่)
        self.emit_defer_list_lifo(&scope.defers);
        // ขั้นที่ 2: คืน/zero-wipe container ที่ scope นี้เป็นเจ้าของแบบ LIFO
        for owned in scope.owned.iter().rev() {
            if self.is_terminated() {
                break;
            }
            self.emit_drop_slot(owned);
        }
        // ขั้นที่ 3: คืน/zero-wipe @arena ของ scope นี้
        if let Some(ref arena) = scope.arena
            && !self.is_terminated()
        {
            self.emit_void(
                IrInstKind::ArenaExit {
                    handle: arena.handle,
                    region_id: arena.region_id,
                    zero_on_free: arena.zero_on_free,
                },
                arena.span.clone(),
            );
        }
    }

    /// ปล่อยคำสั่งในรายการ `defer` ย้อนกลับแบบ LIFO
    fn emit_defer_list_lifo(&mut self, list: &[DeferBody]) {
        if list.is_empty() {
            return;
        }
        // ถอด cleanup_scopes ออกชั่วคราวระหว่าง lower body ของ defer เพื่อกันการเรียกซ้อนไม่สิ้นสุด
        let saved = std::mem::take(&mut self.cleanup_scopes);
        for body in list.iter().rev() {
            if self.is_terminated() {
                break;
            }
            match body {
                DeferBody::Block(block) => {
                    self.scopes.push(BTreeMap::new());
                    self.cleanup_scopes.push(ScopeCleanup::default());
                    for stmt in &block.stmts {
                        if self.is_terminated() {
                            break;
                        }
                        self.lower_stmt(stmt);
                    }
                    if !self.is_terminated() {
                        self.emit_top_scope_defers();
                    }
                    let _ = self.cleanup_scopes.pop();
                    let _ = self.scopes.pop();
                }
                DeferBody::Expr(expr) => self.lower_discard(expr, None, &expr.span),
            }
        }
        self.cleanup_scopes = saved;
    }

    /// ผูกชื่อตัวแปรเข้ากับ scope ชั้นในสุด
    fn bind_var(&mut self, name: String, var: LocalVar) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, var);
        }
    }

    /// ค้นหาตัวแปรจาก scope ชั้นในสุดไล่ออกด้านนอก
    fn lookup_var(&self, name: &str) -> Option<&LocalVar> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v);
            }
        }
        None
    }

    /// lower คำสั่งทั้งหมดในบล็อก พร้อมจัดการ push/pop scope และ cleanup เมื่อ `create_scope` เป็นจริง
    fn lower_block(&mut self, block: &Block, create_scope: bool) {
        if create_scope {
            self.push_scope();
        }
        for stmt in &block.stmts {
            if self.is_terminated() {
                break;
            }
            self.lower_stmt(stmt);
        }
        if create_scope {
            if !self.is_terminated() {
                self.emit_top_scope_defers();
            }
            self.pop_scope();
        }
    }

    /// ตรวจว่าเป็น container บน heap โดยตรง (`SlotMap`/`Vec`/`Map`/`Channel`)
    fn is_owned_container(ty: &Type) -> bool {
        matches!(
            ty,
            Type::SlotMap(_) | Type::Vec(_) | Type::Map { .. } | Type::Channel(_)
        )
    }

    /// ตรวจว่าชนิดเป็นหรือมี owned container ซ้อนอยู่ภายใน (`D-025`)
    fn owns_container(&self, ty: &Type) -> bool {
        ty.owns_container(&self.module.ast_structs, &self.module.ast_enums)
    }

    /// โหลดค่าจาก stack slot ที่ระบุ
    fn emit_slot_load(&mut self, slot: SlotId, ty: IrType, span: &Span) -> ValueId {
        let ptr = self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
        self.emit_val(ty, IrInstKind::Load { ptr, ty }, span.clone())
    }

    /// เขียนสถานะ `live` ลงใน stack slot ของ drop flag
    fn emit_drop_flag(&mut self, flag: SlotId, live: bool, span: &Span) {
        let val = self.emit_val(IrType::Bool, IrInstKind::ConstBool(live), span.clone());
        let ptr = self.emit_val(
            IrType::Ptr,
            IrInstKind::SlotAddr { slot: flag },
            span.clone(),
        );
        self.emit_void(
            IrInstKind::Store {
                ptr,
                val,
                ty: IrType::Bool,
            },
            span.clone(),
        );
    }

    /// ลงทะเบียนตัวแปรที่เพิ่งเก็บค่าแล้วให้ scope ปัจจุบันคืน container ให้ (คืน slot ของ drop flag ถ้ามี)
    fn register_owned(
        &mut self,
        slot: SlotId,
        sema_ty: &Type,
        ir_ty: IrType,
        span: &Span,
    ) -> Option<SlotId> {
        if !self.owns_container(sema_ty) {
            return None;
        }
        let drop_flag = if Self::is_owned_container(sema_ty) {
            None
        } else {
            let flag = self.new_slot("$drop_flag", IrType::Bool, span);
            self.emit_drop_flag(flag, true, span);
            Some(flag)
        };
        if let Some(top) = self.cleanup_scopes.last_mut() {
            top.owned.push(OwnedSlot {
                slot,
                drop_flag,
                sema_ty: sema_ty.clone(),
                ir_ty,
                span: span.clone(),
            });
        }
        drop_flag
    }

    /// แตกแขนงไปทำ `body` เฉพาะเมื่อ `cond` เป็นจริง แล้วกลับมารวมที่บล็อกเดียว
    fn emit_when(&mut self, cond: ValueId, span: &Span, body: impl FnOnce(&mut Self)) {
        let then_bb = self.new_block();
        let cont_bb = self.new_block();
        self.terminate(IrTerminator::CondBr {
            cond,
            then_bb,
            else_bb: cont_bb,
            span: span.clone(),
        });
        self.cur_bb = then_bb;
        body(self);
        self.terminate(IrTerminator::Br {
            target: cont_bb,
            span: span.clone(),
        });
        self.cur_bb = cont_bb;
    }

    /// สร้างเงื่อนไขเปรียบเทียบค่า tag ของ `Result`/`enum` กับค่าที่คาดหวัง
    fn emit_tag_eq(&mut self, tag: ValueId, ty: IrType, expected: u32, span: &Span) -> ValueId {
        let rhs = self.emit_val(
            ty,
            IrInstKind::ConstInt {
                ty,
                bits: u64::from(expected),
            },
            span.clone(),
        );
        self.emit_val(
            IrType::Bool,
            IrInstKind::Cmp {
                op: CmpOp::Eq,
                ty,
                lhs: tag,
                rhs,
            },
            span.clone(),
        )
    }

    /// คืนตัวแปรหนึ่งตัวถ้ายังเป็นเจ้าของอยู่
    fn emit_drop_slot(&mut self, owned: &OwnedSlot) {
        let drop_now = |fl: &mut Self| {
            let val = fl.emit_slot_load(owned.slot, owned.ir_ty, &owned.span);
            fl.emit_drop_value(val, &owned.sema_ty, &owned.span);
        };
        match owned.drop_flag {
            Some(flag) => {
                let live = self.emit_slot_load(flag, IrType::Bool, &owned.span);
                self.emit_when(live, &owned.span, drop_now);
            }
            None => drop_now(self),
        }
    }

    /// คืน container ทุกตัวที่ `val` เป็นเจ้าของ รวมที่ซ้อนใน `struct`/`enum`/`Result`
    fn emit_drop_value(&mut self, val: ValueId, ty: &Type, span: &Span) {
        if !self.owns_container(ty) {
            return;
        }
        match ty {
            Type::Vec(_) | Type::Map { .. } | Type::SlotMap(_) | Type::Channel(_) => {
                self.emit_container_free(val, ty, span);
            }
            Type::Struct(name) => {
                let (Some(&struct_id), Some(info)) = (
                    self.module.struct_ids.get(name),
                    self.module.ast_structs.get(name).cloned(),
                ) else {
                    return;
                };
                for (idx, field) in info.fields.iter().enumerate() {
                    if !self.owns_container(&field.ty) {
                        continue;
                    }
                    let Some(f_ir) = self.module.sema_to_ir(&field.ty, span) else {
                        return;
                    };
                    let f_val = self.emit_val(
                        f_ir,
                        IrInstKind::FieldGet {
                            base: val,
                            struct_id,
                            field_idx: idx as u32,
                        },
                        span.clone(),
                    );
                    self.emit_drop_value(f_val, &field.ty, span);
                }
            }
            Type::Result { ok, err } => {
                let Some(IrType::Result(result_id)) = self.module.sema_to_ir(ty, span) else {
                    return;
                };
                let tag = self.emit_val(
                    IrType::U8,
                    IrInstKind::ResultTag { val, result_id },
                    span.clone(),
                );
                for (tag_val, side) in [(0, ok), (1, err)] {
                    if !self.owns_container(side) {
                        continue;
                    }
                    let Some(side_ir) = self.module.sema_to_ir(side, span) else {
                        return;
                    };
                    let kind = if tag_val == 0 {
                        IrInstKind::ResultUnwrapOk { val, result_id }
                    } else {
                        IrInstKind::ResultUnwrapErr { val, result_id }
                    };
                    let is_side = self.emit_tag_eq(tag, IrType::U8, tag_val, span);
                    self.emit_when(is_side, span, |fl| {
                        let payload = fl.emit_val(side_ir, kind, span.clone());
                        fl.emit_drop_value(payload, side, span);
                    });
                }
            }
            Type::Enum(name) => {
                let (Some(&enum_id), Some(info)) = (
                    self.module.enum_ids.get(name),
                    self.module.ast_enums.get(name).cloned(),
                ) else {
                    return;
                };
                let tag = self.emit_val(
                    IrType::U32,
                    IrInstKind::EnumTag { val, enum_id },
                    span.clone(),
                );
                for (v_idx, variant) in info.variants.iter().enumerate() {
                    if !variant.fields.iter().any(|t| self.owns_container(t)) {
                        continue;
                    }
                    let is_variant = self.emit_tag_eq(tag, IrType::U32, v_idx as u32, span);
                    self.emit_when(is_variant, span, |fl| {
                        for (f_idx, f_ty) in variant.fields.iter().enumerate() {
                            if !fl.owns_container(f_ty) {
                                continue;
                            }
                            let Some(f_ir) = fl.module.sema_to_ir(f_ty, span) else {
                                return;
                            };
                            let f_val = fl.emit_val(
                                f_ir,
                                IrInstKind::EnumFieldGet {
                                    val,
                                    enum_id,
                                    variant: v_idx as u32,
                                    field_idx: f_idx as u32,
                                },
                                span.clone(),
                            );
                            fl.emit_drop_value(f_val, f_ty, span);
                        }
                    });
                }
            }
            _ => {}
        }
    }

    /// แยก (`attach=false`) หรือแนบ (`attach=true`) `Live` node ของ container ทั้งหมดใน `val` ข้าม thread (`D-041`)
    fn emit_live_transfer_value(&mut self, val: ValueId, ty: &Type, attach: bool, span: &Span) {
        if !self.owns_container(ty) {
            return;
        }
        match ty {
            Type::Vec(_) => {
                self.emit_void(
                    IrInstKind::LiveTransfer {
                        ptr: val,
                        kind: ContainerKind::Vec,
                        attach,
                    },
                    span.clone(),
                );
            }
            Type::Map { .. } => {
                self.emit_void(
                    IrInstKind::LiveTransfer {
                        ptr: val,
                        kind: ContainerKind::Map,
                        attach,
                    },
                    span.clone(),
                );
            }
            Type::SlotMap(_) => {
                self.emit_void(
                    IrInstKind::LiveTransfer {
                        ptr: val,
                        kind: ContainerKind::SlotMap,
                        attach,
                    },
                    span.clone(),
                );
            }
            Type::Channel(_) => {
                self.emit_void(
                    IrInstKind::LiveTransfer {
                        ptr: val,
                        kind: ContainerKind::Channel,
                        attach,
                    },
                    span.clone(),
                );
            }
            Type::Struct(name) => {
                let (Some(&struct_id), Some(info)) = (
                    self.module.struct_ids.get(name),
                    self.module.ast_structs.get(name).cloned(),
                ) else {
                    return;
                };
                for (idx, field) in info.fields.iter().enumerate() {
                    if !self.owns_container(&field.ty) {
                        continue;
                    }
                    let Some(f_ir) = self.module.sema_to_ir(&field.ty, span) else {
                        return;
                    };
                    let f_val = self.emit_val(
                        f_ir,
                        IrInstKind::FieldGet {
                            base: val,
                            struct_id,
                            field_idx: idx as u32,
                        },
                        span.clone(),
                    );
                    self.emit_live_transfer_value(f_val, &field.ty, attach, span);
                }
            }
            Type::Result { ok, err } => {
                let Some(IrType::Result(result_id)) = self.module.sema_to_ir(ty, span) else {
                    return;
                };
                let tag = self.emit_val(
                    IrType::U8,
                    IrInstKind::ResultTag { val, result_id },
                    span.clone(),
                );
                for (tag_val, side) in [(0, ok), (1, err)] {
                    if !self.owns_container(side) {
                        continue;
                    }
                    let Some(side_ir) = self.module.sema_to_ir(side, span) else {
                        return;
                    };
                    let kind = if tag_val == 0 {
                        IrInstKind::ResultUnwrapOk { val, result_id }
                    } else {
                        IrInstKind::ResultUnwrapErr { val, result_id }
                    };
                    let is_side = self.emit_tag_eq(tag, IrType::U8, tag_val, span);
                    self.emit_when(is_side, span, |fl| {
                        let payload = fl.emit_val(side_ir, kind, span.clone());
                        fl.emit_live_transfer_value(payload, side, attach, span);
                    });
                }
            }
            Type::Enum(name) => {
                let (Some(&enum_id), Some(info)) = (
                    self.module.enum_ids.get(name),
                    self.module.ast_enums.get(name).cloned(),
                ) else {
                    return;
                };
                let tag = self.emit_val(
                    IrType::U32,
                    IrInstKind::EnumTag { val, enum_id },
                    span.clone(),
                );
                for (v_idx, variant) in info.variants.iter().enumerate() {
                    if !variant.fields.iter().any(|t| self.owns_container(t)) {
                        continue;
                    }
                    let is_variant = self.emit_tag_eq(tag, IrType::U32, v_idx as u32, span);
                    self.emit_when(is_variant, span, |fl| {
                        for (f_idx, f_ty) in variant.fields.iter().enumerate() {
                            if !fl.owns_container(f_ty) {
                                continue;
                            }
                            let Some(f_ir) = fl.module.sema_to_ir(f_ty, span) else {
                                return;
                            };
                            let f_val = fl.emit_val(
                                f_ir,
                                IrInstKind::EnumFieldGet {
                                    val,
                                    enum_id,
                                    variant: v_idx as u32,
                                    field_idx: f_idx as u32,
                                },
                                span.clone(),
                            );
                            fl.emit_live_transfer_value(f_val, f_ty, attach, span);
                        }
                    });
                }
            }
            _ => {}
        }
    }

    /// คำนวณนิพจน์แล้วทิ้งผล: ค่าชั่วคราวถูกคืนทันที ส่วนค่าที่ยังมีเจ้าของเดิมปล่อยไว้ตามเดิม
    fn lower_discard(&mut self, expr: &Expr, expected: Option<&Type>, span: &Span) {
        let mark = self.temps.len();
        if let Some((val, sema_ty, _)) = self.lower_expr(expr, expected)
            && !is_place_expr(expr)
        {
            self.mark_moved(expr, span);
            self.emit_drop_value(val, &sema_ty, span);
        }
        self.finish_temps(mark);
    }

    /// จดค่าชั่วคราวที่ถูกใช้แบบยืม (receiver, อ่านฟิลด์, อาร์กิวเมนต์ `let`) ไว้คืนเมื่อจบ statement
    fn hold_temp(&mut self, expr: &Expr, val: ValueId, ty: &Type) {
        if !is_place_expr(expr) && self.owns_container(ty) {
            self.mark_moved(expr, &expr.span);
            self.temps.push(Temp {
                val,
                ty: ty.clone(),
                span: expr.span.clone(),
                moving: false,
            });
        }
    }

    /// จดค่าใหม่ที่กำลังจะโอน เพื่อให้ `?` หรือ `break` ที่ออกก่อนโอนยังคืนมันได้ (`BUG-074`)
    ///
    /// ตัวแปรยังเป็นเจ้าของค่าของมันจนกว่าจะโอน และสมาชิกของ `Ok(...)`/struct/enum ถูกจดทีละตัวแล้ว
    fn hold_moving(&mut self, expr: &Expr, val: ValueId, ty: &Type) {
        match &expr.kind {
            ExprKind::Dbg { expr: inner } => self.hold_moving(inner, val, ty),
            ExprKind::StructLit { .. } | ExprKind::EnumVariant { .. } => {}
            ExprKind::Call { callee, .. } if is_result_ctor(callee) => {}
            _ if !is_place_expr(expr) && self.owns_container(ty) => self.temps.push(Temp {
                val,
                ty: ty.clone(),
                span: expr.span.clone(),
                moving: true,
            }),
            _ => {}
        }
    }

    /// คำนวณค่าที่จะโอนเข้าไปในค่าอื่นหรือในฟังก์ชัน
    fn lower_moving(
        &mut self,
        expr: &Expr,
        expected: Option<&Type>,
    ) -> Option<(ValueId, Type, IrType)> {
        let out = self.lower_expr(expr, expected)?;
        self.hold_moving(expr, out.0, &out.1);
        Some(out)
    }

    /// คืนค่าชั่วคราวที่ค้างตั้งแต่ `mark` โดยยังไม่เอาออกจากรายการ (ใช้บนเส้นทางที่กระโดดออกก่อน)
    fn emit_temps_from(&mut self, mark: usize) {
        let pending: Vec<_> = self.temps.iter().skip(mark).cloned().collect();
        for temp in pending.iter().rev() {
            if self.is_terminated() {
                break;
            }
            self.emit_drop_value(temp.val, &temp.ty, &temp.span);
        }
    }

    /// คืนค่าชั่วคราวตั้งแต่ตำแหน่ง `mark` ขึ้นไปแล้วตัด `self.temps` กลับ
    fn finish_temps(&mut self, mark: usize) {
        self.emit_temps_from(mark);
        self.temps.truncate(mark);
    }

    /// คำนวณเงื่อนไขแล้วคืนค่าชั่วคราวทันที ก่อนแตกแขนงหรือวนรอบถัดไป
    fn lower_cond(&mut self, cond: &Expr) -> Option<ValueId> {
        let mark = self.temps.len();
        let out = self.lower_expr(cond, Some(&Type::Bool));
        self.finish_temps(mark);
        out.map(|(val, _, _)| val)
    }

    /// ประกาศตัวแปรท้องถิ่นจาก `value` พร้อมโอนความเป็นเจ้าของ container มายัง scope ปัจจุบัน
    fn lower_local_decl(&mut self, name: &str, value: &Expr, expected: Option<&Type>, span: &Span) {
        if name == "_" {
            self.lower_discard(value, expected, span);
            return;
        }
        let Some((val, sema_ty, ir_ty)) = self.lower_expr(value, expected) else {
            return;
        };
        self.mark_moved(value, span);
        let slot = self.new_slot(name, ir_ty, span);
        let addr = self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
        self.emit_void(
            IrInstKind::Store {
                ptr: addr,
                val,
                ty: ir_ty,
            },
            span.clone(),
        );
        let drop_flag = self.register_owned(slot, &sema_ty, ir_ty, span);
        self.bind_var(
            name.to_string(),
            LocalVar {
                slot,
                sema_ty,
                ir_ty,
                is_indirect: false,
                drop_flag,
            },
        );
    }

    /// ค่าเดิมของเป้าหมายคืนได้เมื่อรู้แน่ว่ายังมีชีวิต
    ///
    /// ผ่าน raw pointer ไม่รู้ว่า aggregate ปลายทางถูกย้ายออกแล้วหรือไม่ จึงยอม leak แทน double-free
    fn is_droppable_place(target: &Expr, ty: &Type) -> bool {
        /// ตรวจว่า expression เดินผ่านการ dereference raw pointer หรือไม่
        fn through_ptr(expr: &Expr) -> bool {
            match &expr.kind {
                ExprKind::Field { base, .. }
                | ExprKind::Index { base, .. }
                | ExprKind::Slice { base, .. } => through_ptr(base),
                ExprKind::Unary { .. } => true,
                _ => false,
            }
        }
        let direct_container = Self::is_owned_container(ty)
            && matches!(
                &target.kind,
                ExprKind::Unary {
                    op: UnaryOp::Deref,
                    ..
                }
            );
        direct_container || !through_ptr(target)
    }

    /// เขียนค่า pointer เป็น null ลงใน stack slot ของ container ที่ถูกย้ายออกแล้ว
    fn emit_null_slot(&mut self, slot: SlotId, span: &Span) {
        let ptr = self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
        self.emit_null_place(ptr, span);
    }

    /// ทำให้ container ทุกตัวในฟิลด์ที่ถูกย้ายออกเป็น null เพื่อให้ drop ของ struct แม่ข้ามไป
    fn emit_null_owned_field(&mut self, ptr: ValueId, ty: &Type, span: &Span) {
        if Self::is_owned_container(ty) {
            self.emit_null_place(ptr, span);
            return;
        }
        let Type::Struct(name) = ty else {
            return;
        };
        let (Some(&struct_id), Some(info)) = (
            self.module.struct_ids.get(name),
            self.module.ast_structs.get(name).cloned(),
        ) else {
            return;
        };
        for (idx, field) in info.fields.iter().enumerate() {
            if self.owns_container(&field.ty) {
                let addr = self.emit_val(
                    IrType::Ptr,
                    IrInstKind::FieldAddr {
                        base_ptr: ptr,
                        struct_id,
                        field_idx: idx as u32,
                    },
                    span.clone(),
                );
                self.emit_null_owned_field(addr, &field.ty, span);
            }
        }
    }

    /// เขียนค่า null pointer ลงที่อยู่ `ptr` เพื่อทำเครื่องหมายว่า container ถูกโอนไปแล้ว
    fn emit_null_place(&mut self, ptr: ValueId, span: &Span) {
        let zero_u = self.emit_val(
            IrType::Usize,
            IrInstKind::ConstInt {
                ty: IrType::Usize,
                bits: 0,
            },
            span.clone(),
        );
        let null_p = self.emit_val(
            IrType::Ptr,
            IrInstKind::Cast {
                from: IrType::Usize,
                to: IrType::Ptr,
                val: zero_u,
                signed: false,
            },
            span.clone(),
        );
        self.emit_void(
            IrInstKind::Store {
                ptr,
                val: null_p,
                ty: IrType::Ptr,
            },
            span.clone(),
        );
    }

    /// ปล่อยคำสั่งคืนหน่วยความจำของ container (`SlotMapFree`/`VecFree`/`MapFree`)
    fn emit_container_free(&mut self, ptr: ValueId, ty: &Type, span: &Span) {
        match ty {
            Type::SlotMap(_) => {
                self.emit_void(IrInstKind::SlotMapFree { map: ptr }, span.clone());
            }
            Type::Vec(_) => {
                self.emit_void(IrInstKind::VecFree { vec: ptr }, span.clone());
            }
            Type::Map { .. } => {
                self.emit_void(IrInstKind::MapFree { map: ptr }, span.clone());
            }
            Type::Channel(_) => {
                self.emit_void(IrInstKind::ChanFree { chan: ptr }, span.clone());
            }
            _ => {}
        }
    }

    /// ปลดความเป็นเจ้าของของทุกตัวแปรที่ `expr` นำค่าไป (คู่กับ `consume_owned` ใน `vex-sema`, `D-025`)
    fn mark_moved(&mut self, expr: &Expr, span: &Span) {
        match &expr.kind {
            ExprKind::Ident(var_name) => {
                if let Some(var) = self.lookup_var(var_name).cloned()
                    && !var.is_indirect
                {
                    if Self::is_owned_container(&var.sema_ty) {
                        self.emit_null_slot(var.slot, span);
                    } else if let Some(flag) = var.drop_flag {
                        self.emit_drop_flag(flag, false, span);
                    }
                }
            }
            // `vex-sema` ยอมเฉพาะสาย `a.b.c` จากตัวแปรที่เป็นเจ้าของเอง (`movable_field_root`)
            ExprKind::Field { .. } => {
                if let Some((ptr, ty, _)) = self.owned_field_place(expr) {
                    self.emit_null_owned_field(ptr, &ty, span);
                }
            }
            ExprKind::Dbg { expr: inner } => self.mark_moved(inner, span),
            ExprKind::Call { callee, args } if is_result_ctor(callee) => {
                for arg in args {
                    self.mark_moved(&arg.expr, span);
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for f in fields {
                    self.mark_moved(&f.value, span);
                }
            }
            ExprKind::EnumVariant { args, .. } => {
                for arg in args {
                    self.mark_moved(arg, span);
                }
            }
            _ => {
                let held = |t: &Temp| t.moving && t.span == expr.span;
                if let Some(at) = self.temps.iter().rposition(held) {
                    self.temps.remove(at);
                }
            }
        }
    }

    /// เปรียบเทียบความเท่ากันของค่า (สำหรับ `enum` จะเทียบ tag ก่อนแล้วไล่เทียบ payload ทุกฟิลด์ตาม `BUG-007`)
    fn lower_eq_values(&mut self, ty: IrType, lhs: ValueId, rhs: ValueId, span: &Span) -> ValueId {
        let IrType::Enum(eid) = ty else {
            return self.emit_val(
                IrType::Bool,
                IrInstKind::Cmp {
                    op: CmpOp::Eq,
                    ty,
                    lhs,
                    rhs,
                },
                span.clone(),
            );
        };
        let en = self.module.enums[eid.0 as usize].clone();
        let lt = self.emit_val(
            IrType::U32,
            IrInstKind::EnumTag {
                val: lhs,
                enum_id: eid,
            },
            span.clone(),
        );
        let rt = self.emit_val(
            IrType::U32,
            IrInstKind::EnumTag {
                val: rhs,
                enum_id: eid,
            },
            span.clone(),
        );
        let tag_eq = self.emit_val(
            IrType::Bool,
            IrInstKind::Cmp {
                op: CmpOp::Eq,
                ty: IrType::U32,
                lhs: lt,
                rhs: rt,
            },
            span.clone(),
        );
        if en.variants.iter().all(|v| v.fields.is_empty()) {
            return tag_eq;
        }
        let res_slot = self.new_slot("$eq_res", IrType::Bool, span);
        let res_addr = self.emit_val(
            IrType::Ptr,
            IrInstKind::SlotAddr { slot: res_slot },
            span.clone(),
        );
        let init_false = self.emit_val(IrType::Bool, IrInstKind::ConstBool(false), span.clone());
        self.emit_void(
            IrInstKind::Store {
                ptr: res_addr,
                val: init_false,
                ty: IrType::Bool,
            },
            span.clone(),
        );
        let check_bb = self.new_block();
        let done_bb = self.new_block();
        self.terminate(IrTerminator::CondBr {
            cond: tag_eq,
            then_bb: check_bb,
            else_bb: done_bb,
            span: span.clone(),
        });

        self.cur_bb = check_bb;
        for (v_idx, variant) in en.variants.iter().enumerate() {
            let vtag = self.emit_val(
                IrType::U32,
                IrInstKind::ConstInt {
                    ty: IrType::U32,
                    bits: u64::from(variant.tag),
                },
                span.clone(),
            );
            let is_v = self.emit_val(
                IrType::Bool,
                IrInstKind::Cmp {
                    op: CmpOp::Eq,
                    ty: IrType::U32,
                    lhs: lt,
                    rhs: vtag,
                },
                span.clone(),
            );
            let match_bb = self.new_block();
            let next_bb = self.new_block();
            self.terminate(IrTerminator::CondBr {
                cond: is_v,
                then_bb: match_bb,
                else_bb: next_bb,
                span: span.clone(),
            });

            self.cur_bb = match_bb;
            let all_true = self.emit_val(IrType::Bool, IrInstKind::ConstBool(true), span.clone());
            let mut cur_eq = all_true;
            for (f_idx, &f_ty) in variant.fields.iter().enumerate() {
                let lf = self.emit_val(
                    f_ty,
                    IrInstKind::EnumFieldGet {
                        val: lhs,
                        enum_id: eid,
                        variant: v_idx as u32,
                        field_idx: f_idx as u32,
                    },
                    span.clone(),
                );
                let rf = self.emit_val(
                    f_ty,
                    IrInstKind::EnumFieldGet {
                        val: rhs,
                        enum_id: eid,
                        variant: v_idx as u32,
                        field_idx: f_idx as u32,
                    },
                    span.clone(),
                );
                let field_match_bb = self.new_block();
                let field_fail_bb = self.new_block();
                let feq = self.lower_eq_values(f_ty, lf, rf, span);
                self.terminate(IrTerminator::CondBr {
                    cond: feq,
                    then_bb: field_match_bb,
                    else_bb: field_fail_bb,
                    span: span.clone(),
                });
                self.cur_bb = field_fail_bb;
                self.terminate(IrTerminator::Br {
                    target: done_bb,
                    span: span.clone(),
                });
                self.cur_bb = field_match_bb;
                cur_eq = self.emit_val(IrType::Bool, IrInstKind::ConstBool(true), span.clone());
            }
            let addr = self.emit_val(
                IrType::Ptr,
                IrInstKind::SlotAddr { slot: res_slot },
                span.clone(),
            );
            self.emit_void(
                IrInstKind::Store {
                    ptr: addr,
                    val: cur_eq,
                    ty: IrType::Bool,
                },
                span.clone(),
            );
            self.terminate(IrTerminator::Br {
                target: done_bb,
                span: span.clone(),
            });

            self.cur_bb = next_bb;
        }
        self.terminate(IrTerminator::Br {
            target: done_bb,
            span: span.clone(),
        });

        self.cur_bb = done_bb;
        let out_addr = self.emit_val(
            IrType::Ptr,
            IrInstKind::SlotAddr { slot: res_slot },
            span.clone(),
        );
        self.emit_val(
            IrType::Bool,
            IrInstKind::Load {
                ptr: out_addr,
                ty: IrType::Bool,
            },
            span.clone(),
        )
    }

    /// คืนที่อยู่ของฟิลด์เมื่อฟิลด์นั้นเป็นเจ้าของ container และรากเป็นตัวแปรของฟังก์ชันนี้
    fn owned_field_place(&mut self, expr: &Expr) -> Option<(ValueId, Type, IrType)> {
        let mut path = Vec::new();
        let mut cur = expr;
        while let ExprKind::Field { base, name } = &cur.kind {
            path.push(name);
            cur = base;
        }
        let ExprKind::Ident(root) = &cur.kind else {
            return None;
        };
        let mut ty = self
            .lookup_var(root)
            .filter(|v| !v.is_indirect)?
            .sema_ty
            .clone();
        for name in path.iter().rev() {
            let Type::Struct(sname) = &ty else {
                return None;
            };
            let info = self.module.ast_structs.get(sname)?;
            ty = info.fields.iter().find(|f| f.name == **name)?.ty.clone();
        }
        if !self.owns_container(&ty) {
            return None;
        }
        self.lower_place_addr(expr)
    }

    /// lower คำสั่งหนึ่งคำสั่งแล้วคืนค่าชั่วคราวที่เกิดขึ้นเมื่อจบคำสั่ง (`D-026`)
    fn lower_stmt(&mut self, stmt: &Stmt) {
        let mark = self.temps.len();
        self.lower_stmt_inner(stmt);
        self.finish_temps(mark);
    }

    /// lower รายละเอียดคำสั่งแต่ละชนิดใน AST
    fn lower_stmt_inner(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::ShortVarDecl { name, value, span } => {
                self.lower_local_decl(name, value, None, span);
            }
            Stmt::VarDecl {
                name,
                ty,
                value,
                span,
            } => {
                let expected = ty.as_ref().and_then(|t| self.resolve_ast_type(t));
                if let Some(val_expr) = value {
                    self.lower_local_decl(name, val_expr, expected.as_ref(), span);
                }
            }
            Stmt::Assign {
                target,
                value:
                    Expr {
                        kind: ExprKind::Binary { op, rhs, .. },
                        ..
                    },
                compound: true,
                span,
            } => {
                // หาตำแหน่งครั้งเดียว อ่านค่าเดิม แล้วจึงคำนวณฝั่งขวา (`D-038`)
                if let Some((ptr, sema, ty)) = self.lower_place_addr(target) {
                    let old = self.emit_val(ty, IrInstKind::Load { ptr, ty }, span.clone());
                    if let Some((rval, _, _)) = self.lower_expr(rhs, Some(&sema))
                        && let Some(val) = self.emit_arith(*op, ty, old, rval, span)
                    {
                        self.emit_void(IrInstKind::Store { ptr, val, ty }, span.clone());
                    }
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                if matches!(&target.kind, ExprKind::Ident(n) if n == "_") {
                    self.lower_discard(value, None, span);
                    return;
                }
                if let ExprKind::Index { base, index } = &target.kind {
                    if let Some((slice, slice_sema, _)) = self.lower_expr(base, None)
                        && let Type::Slice(elem_sema) = slice_sema
                        && let Some((idx_val, _, _)) = self.lower_expr(index, Some(&Type::Usize))
                        && let Some((val, _, elem_ir)) = self.lower_expr(value, Some(&elem_sema))
                    {
                        self.mark_moved(value, span);
                        self.emit_void(
                            IrInstKind::SliceIndexStore {
                                slice,
                                index: idx_val,
                                val,
                                elem_ty: elem_ir,
                            },
                            span.clone(),
                        );
                    }
                    return;
                }
                if let Some((ptr, target_sema, target_ir)) = self.lower_place_addr(target)
                    && let Some((val, _, _)) = self.lower_expr(value, Some(&target_sema))
                {
                    let is_self_assign = matches!(
                        (&target.kind, &value.kind),
                        (ExprKind::Ident(a), ExprKind::Ident(b)) if a == b
                    );
                    if !is_self_assign {
                        // ปลดต้นทางก่อน แล้วค่อยคืนค่าเดิมของเป้าหมายที่ยังเป็นเจ้าของอยู่
                        self.mark_moved(value, span);
                        let target_flag = match &target.kind {
                            ExprKind::Ident(n) => self.lookup_var(n).and_then(|v| v.drop_flag),
                            _ => None,
                        };
                        let drop_old = |fl: &mut Self| {
                            let old = fl.emit_val(
                                target_ir,
                                IrInstKind::Load { ptr, ty: target_ir },
                                span.clone(),
                            );
                            fl.emit_drop_value(old, &target_sema, span);
                        };
                        if let Some(flag) = target_flag {
                            let live = self.emit_slot_load(flag, IrType::Bool, span);
                            self.emit_when(live, span, drop_old);
                        } else if Self::is_droppable_place(target, &target_sema) {
                            drop_old(self);
                        }
                        self.emit_void(
                            IrInstKind::Store {
                                ptr,
                                val,
                                ty: target_ir,
                            },
                            span.clone(),
                        );
                        if let Some(flag) = target_flag {
                            self.emit_drop_flag(flag, true, span);
                        }
                    }
                }
            }
            Stmt::If(if_stmt) => self.lower_if(if_stmt),
            Stmt::Match(m) => self.lower_match(m),
            Stmt::For(for_stmt) => self.lower_for(for_stmt),
            Stmt::Return { value, span } => {
                if let Some(expr) = value {
                    let expected = self.ret_sema.clone();
                    if let Some((val, _, _)) = self.lower_expr(expr, Some(&expected)) {
                        self.mark_moved(expr, span);
                        self.emit_temps_from(0);
                        self.emit_defers_down_to(0);
                        self.terminate(IrTerminator::Ret {
                            value: Some(val),
                            span: span.clone(),
                        });
                    }
                } else {
                    self.emit_temps_from(0);
                    self.emit_defers_down_to(0);
                    self.terminate(IrTerminator::Ret {
                        value: None,
                        span: span.clone(),
                    });
                }
            }
            Stmt::Break { span } => {
                if let Some(target) = self.loop_stack.last().copied() {
                    self.emit_temps_from(target.temp_depth);
                    self.emit_defers_down_to(target.defer_depth);
                    self.terminate(IrTerminator::Br {
                        target: target.break_bb,
                        span: span.clone(),
                    });
                }
            }
            Stmt::Continue { span } => {
                if let Some(target) = self.loop_stack.last().copied() {
                    self.emit_temps_from(target.temp_depth);
                    self.emit_defers_down_to(target.defer_depth);
                    self.terminate(IrTerminator::Br {
                        target: target.continue_bb,
                        span: span.clone(),
                    });
                }
            }
            Stmt::Unsafe { body, .. } => self.lower_block(body, true),
            Stmt::Scope { token, body, span } => {
                let scope_handle = self.emit_val(IrType::Ptr, IrInstKind::ScopeEnter, span.clone());
                self.scope_handles.push(scope_handle);
                self.scopes.push(BTreeMap::new());
                self.cleanup_scopes.push(ScopeCleanup {
                    scope: Some((scope_handle, span.clone())),
                    defers: Vec::new(),
                    owned: Vec::new(),
                    arena: None,
                });
                if let Some(tok_name) = token {
                    let slot = self.new_slot(tok_name, IrType::Ptr, span);
                    let ptr =
                        self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
                    self.emit_void(
                        IrInstKind::Store {
                            ptr,
                            val: scope_handle,
                            ty: IrType::Ptr,
                        },
                        span.clone(),
                    );
                    if let Some(top) = self.scopes.last_mut() {
                        top.insert(
                            tok_name.clone(),
                            LocalVar {
                                slot,
                                sema_ty: Type::CancelToken,
                                ir_ty: IrType::Ptr,
                                is_indirect: false,
                                drop_flag: None,
                            },
                        );
                    }
                }
                self.lower_block(body, false);
                if !self.is_terminated() {
                    self.emit_top_scope_defers();
                }
                self.pop_scope();
                let _ = self.scope_handles.pop();
            }
            Stmt::Arena {
                size,
                zero_on_free,
                body,
                span,
            } => {
                let mark = self.temps.len();
                let Some((size_val, _, _)) = self.lower_expr(size, Some(&Type::Usize)) else {
                    return;
                };
                // ค่าชั่วคราวของนิพจน์ขนาดไม่ควรค้างข้ามทั้งบล็อก `@arena`
                self.finish_temps(mark);
                let region_id = self.next_region_id;
                self.next_region_id += 1;
                let handle = self.emit_val(
                    IrType::Ptr,
                    IrInstKind::ArenaEnter {
                        region_id,
                        size: size_val,
                        zero_on_free: *zero_on_free,
                    },
                    span.clone(),
                );
                self.scopes.push(BTreeMap::new());
                self.cleanup_scopes.push(ScopeCleanup {
                    scope: None,
                    defers: Vec::new(),
                    owned: Vec::new(),
                    arena: Some(ArenaScopeInfo {
                        handle,
                        region_id,
                        zero_on_free: *zero_on_free,
                        span: span.clone(),
                    }),
                });
                self.arena_handles.push(handle);
                self.arena_zero_flags.push(*zero_on_free);
                self.lower_block(body, false);
                if !self.is_terminated() {
                    self.emit_top_scope_defers();
                }
                let _ = self.arena_zero_flags.pop();
                let _ = self.arena_handles.pop();
                self.pop_scope();
            }
            Stmt::Defer { body, .. } => {
                if let Some(top) = self.cleanup_scopes.last_mut() {
                    top.defers.push(body.clone());
                }
            }
            Stmt::ContractCheck { kind, cond, span } => self.lower_contract(*kind, cond, span),
            Stmt::Expr { expr, span } => self.lower_discard(expr, None, span),
        }
    }

    /// ตรวจ contract โดยเห็นเฉพาะพารามิเตอร์ ไม่ใช่ตัวแปรชื่อซ้ำในบล็อกที่ครอบจุดตรวจอยู่ (`BUG-025`)
    fn lower_contract(&mut self, kind: ContractKind, cond: &Expr, span: &Span) {
        let mut inner_scopes = self.scopes.split_off(1.min(self.scopes.len()));
        // `?` ภายในเงื่อนไขเองต้องไม่ตรวจ `ensures` ซ้อนไม่รู้จบ
        let ensures = std::mem::take(&mut self.ensures);
        let cond_val = self.lower_cond(cond);
        self.ensures = ensures;
        self.scopes.append(&mut inner_scopes);
        let Some(cond_val) = cond_val else {
            return;
        };
        let cont_bb = self.new_block();
        let panic_bb = self.new_block();
        self.terminate(IrTerminator::CondBr {
            cond: cond_val,
            then_bb: cont_bb,
            else_bb: panic_bb,
            span: span.clone(),
        });
        self.cur_bb = panic_bb;
        let code = self.module.intern_string("E0214");
        let msg = match kind {
            ContractKind::Requires => "function requires contract violated",
            ContractKind::Ensures => "function ensures contract violated",
        };
        let msg_id = self.module.intern_string(msg);
        self.terminate(IrTerminator::Panic {
            code,
            msg: msg_id,
            span: span.clone(),
        });
        self.cur_bb = cont_bb;
    }

    /// lower คำสั่ง `if`/`else if`/`else` เป็น basic block และ `CondBr`
    fn lower_if(&mut self, if_stmt: &IfStmt) {
        let Some(cond) = self.lower_cond(&if_stmt.cond) else {
            return;
        };
        let then_bb = self.new_block();
        let else_bb = self.new_block();
        self.terminate(IrTerminator::CondBr {
            cond,
            then_bb,
            else_bb,
            span: if_stmt.cond.span.clone(),
        });

        self.cur_bb = then_bb;
        self.lower_block(&if_stmt.then_block, true);
        let then_end = self.cur_bb;
        let then_open = !self.is_terminated();

        self.cur_bb = else_bb;
        match &if_stmt.else_branch {
            Some(ElseBranch::If(nested)) => self.lower_if(nested),
            Some(ElseBranch::Block(block)) => self.lower_block(block, true),
            None => {}
        }
        let else_end = self.cur_bb;
        let else_open = !self.is_terminated();

        if then_open || else_open {
            let merge_bb = self.new_block();
            if then_open {
                self.cur_bb = then_end;
                self.terminate(IrTerminator::Br {
                    target: merge_bb,
                    span: if_stmt.then_block.span.clone(),
                });
            }
            if else_open {
                self.cur_bb = else_end;
                self.terminate(IrTerminator::Br {
                    target: merge_bb,
                    span: if_stmt.span.clone(),
                });
            }
            self.cur_bb = merge_bb;
        }
    }

    /// แตก `match` เป็นสายของการเทียบ tag โดยคำนวณค่าที่ match ครั้งเดียว (`D-028`)
    fn lower_match(&mut self, m: &MatchStmt) {
        let span = &m.scrutinee.span;
        // scope นี้เป็นเจ้าของค่าชั่วคราวที่ match จึงคืนหลัง `defer` ในแขนเสมอ แม้ออกด้วย `return`/`break`
        self.push_scope();
        let mark = self.temps.len();
        let lowered = self.lower_expr(&m.scrutinee, None);
        if let Some((val, sema_ty, ir_ty)) = &lowered
            && !is_place_expr(&m.scrutinee)
            && self.owns_container(sema_ty)
        {
            self.mark_moved(&m.scrutinee, span);
            let slot = self.new_slot("$match", *ir_ty, span);
            let ptr = self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
            self.emit_void(
                IrInstKind::Store {
                    ptr,
                    val: *val,
                    ty: *ir_ty,
                },
                span.clone(),
            );
            let _ = self.register_owned(slot, sema_ty, *ir_ty, span);
        }
        self.finish_temps(mark);
        if let Some((val, sema_ty, ir_ty)) = lowered {
            self.lower_match_arms(m, val, &sema_ty, ir_ty);
        }
        if !self.is_terminated() {
            self.emit_top_scope_defers();
        }
        self.pop_scope();
    }

    /// lower แขนทั้งหมดของ `match` เป็นห่วงโซ่เทียบ tag และรวมผลกลับ `merge_bb` (`D-028`)
    fn lower_match_arms(&mut self, m: &MatchStmt, val: ValueId, sema_ty: &Type, ir_ty: IrType) {
        let span = &m.scrutinee.span;
        let (tag_ty, tag_kind) = match ir_ty {
            IrType::Result(result_id) => (IrType::U8, IrInstKind::ResultTag { val, result_id }),
            IrType::Enum(enum_id) => (IrType::U32, IrInstKind::EnumTag { val, enum_id }),
            _ => {
                self.module.emit(
                    span,
                    "`match` value is not an `enum` or `Result`",
                    "ค่าที่ `match` ไม่ใช่ `enum` หรือ `Result`",
                );
                return;
            }
        };
        let tag = self.emit_val(tag_ty, tag_kind, span.clone());
        let mut open_ends = Vec::new();
        for (idx, arm) in m.arms.iter().enumerate() {
            let Some((variant, payload)) = self.match_arm_payload(arm, val, sema_ty, ir_ty) else {
                self.module.emit(
                    &arm.variant_span,
                    "unknown variant in `match` arm",
                    "ไม่รู้จัก variant ในแขนของ `match`",
                );
                return;
            };
            // `vex-sema` ยืนยันแล้วว่าครบทุก variant (`E0215`) แขนสุดท้ายจึงไม่ต้องเทียบ tag
            let is_last = m.else_block.is_none() && idx + 1 == m.arms.len();
            let next_bb = if is_last {
                None
            } else {
                let cond = self.emit_tag_eq(tag, tag_ty, variant, &arm.variant_span);
                let then_bb = self.new_block();
                let else_bb = self.new_block();
                self.terminate(IrTerminator::CondBr {
                    cond,
                    then_bb,
                    else_bb,
                    span: arm.variant_span.clone(),
                });
                self.cur_bb = then_bb;
                Some(else_bb)
            };
            self.push_scope();
            for ((name, name_span), (kind, field_ty)) in arm.bindings.iter().zip(payload) {
                if name != "_" {
                    self.bind_match_payload(name, kind, field_ty, name_span);
                }
            }
            self.lower_block(&arm.body, false);
            if !self.is_terminated() {
                self.emit_top_scope_defers();
            }
            self.pop_scope();
            if !self.is_terminated() {
                open_ends.push((self.cur_bb, arm.body.span.clone()));
            }
            if let Some(next_bb) = next_bb {
                self.cur_bb = next_bb;
            }
        }
        if let Some(block) = &m.else_block {
            self.lower_block(block, true);
            if !self.is_terminated() {
                open_ends.push((self.cur_bb, block.span.clone()));
            }
        }
        if open_ends.is_empty() {
            return;
        }
        let merge_bb = self.new_block();
        for (end_bb, end_span) in open_ends {
            self.cur_bb = end_bb;
            self.terminate(IrTerminator::Br {
                target: merge_bb,
                span: end_span,
            });
        }
        self.cur_bb = merge_bb;
    }

    /// คืนเลข tag ของ variant พร้อมคำสั่งอ่าน field แต่ละตัวและชนิดของมัน
    fn match_arm_payload(
        &self,
        arm: &MatchArm,
        val: ValueId,
        sema_ty: &Type,
        ir_ty: IrType,
    ) -> Option<(u32, Vec<(IrInstKind, Type)>)> {
        match (sema_ty, ir_ty) {
            (Type::Result { ok, err }, IrType::Result(result_id)) => {
                let (tag, kind, ty) = match arm.variant.as_str() {
                    "Ok" => (0, IrInstKind::ResultUnwrapOk { val, result_id }, ok),
                    "Err" => (1, IrInstKind::ResultUnwrapErr { val, result_id }, err),
                    _ => return None,
                };
                let payload = if **ty == Type::Void {
                    Vec::new()
                } else {
                    vec![(kind, (**ty).clone())]
                };
                Some((tag, payload))
            }
            (Type::Enum(name), IrType::Enum(enum_id)) => {
                let info = self.module.ast_enums.get(name)?;
                let idx = info.variants.iter().position(|v| v.name == arm.variant)?;
                let variant = idx as u32;
                let payload = info.variants[idx]
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(f, ty)| {
                        let kind = IrInstKind::EnumFieldGet {
                            val,
                            enum_id,
                            variant,
                            field_idx: f as u32,
                        };
                        (kind, ty.clone())
                    })
                    .collect();
                Some((variant, payload))
            }
            _ => None,
        }
    }

    /// ผูกชื่อกับ field ที่แกะออกมา โดยไม่ลงทะเบียน drop เพราะค่าที่ match ยังเป็นเจ้าของ container
    fn bind_match_payload(&mut self, name: &str, kind: IrInstKind, sema_ty: Type, span: &Span) {
        let Some(ir_ty) = self.module.sema_to_ir(&sema_ty, span) else {
            return;
        };
        let val = self.emit_val(ir_ty, kind, span.clone());
        let slot = self.new_slot(name, ir_ty, span);
        let ptr = self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
        self.emit_void(
            IrInstKind::Store {
                ptr,
                val,
                ty: ir_ty,
            },
            span.clone(),
        );
        self.bind_var(
            name.to_string(),
            LocalVar {
                slot,
                sema_ty,
                ir_ty,
                is_indirect: false,
                drop_flag: None,
            },
        );
    }

    /// lower ลูป `for` ทั้ง 3 รูปแบบ (`Infinite`, `While`, `Classic`) พร้อมผูก `LoopTarget`
    fn lower_for(&mut self, for_stmt: &ForStmt) {
        match for_stmt {
            ForStmt::Infinite { body, span } => {
                let body_bb = self.new_block();
                let exit_bb = self.new_block();
                self.terminate(IrTerminator::Br {
                    target: body_bb,
                    span: span.clone(),
                });

                self.cur_bb = body_bb;
                self.loop_stack.push(LoopTarget {
                    continue_bb: body_bb,
                    break_bb: exit_bb,
                    defer_depth: self.cleanup_scopes.len(),
                    temp_depth: self.temps.len(),
                });
                self.lower_block(body, true);
                let _ = self.loop_stack.pop();
                if !self.is_terminated() {
                    self.terminate(IrTerminator::Br {
                        target: body_bb,
                        span: body.span.clone(),
                    });
                }
                self.cur_bb = exit_bb;
            }
            ForStmt::While { cond, body, span } => {
                let cond_bb = self.new_block();
                let body_bb = self.new_block();
                let exit_bb = self.new_block();
                self.terminate(IrTerminator::Br {
                    target: cond_bb,
                    span: span.clone(),
                });

                self.cur_bb = cond_bb;
                if let Some(cond_val) = self.lower_cond(cond) {
                    self.terminate(IrTerminator::CondBr {
                        cond: cond_val,
                        then_bb: body_bb,
                        else_bb: exit_bb,
                        span: cond.span.clone(),
                    });
                }

                self.cur_bb = body_bb;
                self.loop_stack.push(LoopTarget {
                    continue_bb: cond_bb,
                    break_bb: exit_bb,
                    defer_depth: self.cleanup_scopes.len(),
                    temp_depth: self.temps.len(),
                });
                self.lower_block(body, true);
                let _ = self.loop_stack.pop();
                if !self.is_terminated() {
                    self.terminate(IrTerminator::Br {
                        target: cond_bb,
                        span: body.span.clone(),
                    });
                }
                self.cur_bb = exit_bb;
            }
            ForStmt::Classic {
                init,
                cond,
                post,
                body,
                span,
            } => {
                self.push_scope();
                if let Some(init_stmt) = init {
                    self.lower_stmt(init_stmt);
                }
                let cond_bb = self.new_block();
                let body_bb = self.new_block();
                let post_bb = self.new_block();
                let exit_bb = self.new_block();
                self.terminate(IrTerminator::Br {
                    target: cond_bb,
                    span: span.clone(),
                });

                self.cur_bb = cond_bb;
                if let Some(cond_expr) = cond {
                    if let Some(cond_val) = self.lower_cond(cond_expr) {
                        self.terminate(IrTerminator::CondBr {
                            cond: cond_val,
                            then_bb: body_bb,
                            else_bb: exit_bb,
                            span: cond_expr.span.clone(),
                        });
                    }
                } else {
                    self.terminate(IrTerminator::Br {
                        target: body_bb,
                        span: span.clone(),
                    });
                }

                self.cur_bb = body_bb;
                // แยก scope ของ body ออกจาก init/post และให้ continue กระโดดไป post_bb
                self.loop_stack.push(LoopTarget {
                    continue_bb: post_bb,
                    break_bb: exit_bb,
                    defer_depth: self.cleanup_scopes.len(),
                    temp_depth: self.temps.len(),
                });
                self.lower_block(body, true);
                let _ = self.loop_stack.pop();
                if !self.is_terminated() {
                    self.terminate(IrTerminator::Br {
                        target: post_bb,
                        span: body.span.clone(),
                    });
                }

                self.cur_bb = post_bb;
                if let Some(post_stmt) = post {
                    self.lower_stmt(post_stmt);
                }
                if !self.is_terminated() {
                    self.terminate(IrTerminator::Br {
                        target: cond_bb,
                        span: span.clone(),
                    });
                }

                self.cur_bb = exit_bb;
                if !self.is_terminated() {
                    self.emit_top_scope_defers();
                }
                self.pop_scope();
            }
        }
    }

    /// แปลง `TypeExpr` จาก AST เป็น `Type` ของ `vex-sema` (รวมชื่อ generic แบบ mangled)
    fn resolve_ast_type(&self, ty_expr: &vex_parser::TypeExpr) -> Option<Type> {
        match &ty_expr.kind {
            vex_parser::TypeKind::Named(name) => {
                if name == "testing.T" {
                    Some(Type::TestingT)
                } else if let Some(prim) = Type::from_primitive_name(name) {
                    Some(prim)
                } else if self.module.ast_structs.contains_key(name) {
                    Some(Type::Struct(name.clone()))
                } else if self.module.ast_enums.contains_key(name) {
                    Some(Type::Enum(name.clone()))
                } else {
                    None
                }
            }
            vex_parser::TypeKind::UserGeneric { name, args } => {
                if name == "Vec" && args.len() == 1 {
                    return self
                        .resolve_ast_type(&args[0])
                        .map(|t| Type::Vec(Box::new(t)));
                }
                if name == "Map" && args.len() == 2 {
                    let k = self.resolve_ast_type(&args[0])?;
                    let v = self.resolve_ast_type(&args[1])?;
                    return Some(Type::Map {
                        key: Box::new(k),
                        val: Box::new(v),
                    });
                }
                let mut parts = Vec::with_capacity(args.len());
                for a in args {
                    parts.push(self.resolve_ast_type(a)?.display_name());
                }
                let mangled = format!("{name}${}", parts.join(","));
                if self.module.ast_structs.contains_key(&mangled) {
                    Some(Type::Struct(mangled))
                } else if self.module.ast_enums.contains_key(&mangled) {
                    Some(Type::Enum(mangled))
                } else {
                    None
                }
            }
            vex_parser::TypeKind::ConstPtr(inner) => self
                .resolve_ast_type(inner)
                .map(|t| Type::ConstPtr(Box::new(t))),
            vex_parser::TypeKind::MutPtr(inner) => self
                .resolve_ast_type(inner)
                .map(|t| Type::MutPtr(Box::new(t))),
            vex_parser::TypeKind::Slice(elem) => self
                .resolve_ast_type(elem)
                .map(|t| Type::Slice(Box::new(t))),
            vex_parser::TypeKind::Result { ok, err } => Some(Type::Result {
                ok: Box::new(self.resolve_ast_type(ok)?),
                err: Box::new(self.resolve_ast_type(err)?),
            }),
            vex_parser::TypeKind::SlotMap(elem) => self
                .resolve_ast_type(elem)
                .map(|t| Type::SlotMap(Box::new(t))),
            vex_parser::TypeKind::Handle(elem) => self
                .resolve_ast_type(elem)
                .map(|t| Type::Handle(Box::new(t))),
            vex_parser::TypeKind::Task(elem) => {
                self.resolve_ast_type(elem).map(|t| Type::Task(Box::new(t)))
            }
            vex_parser::TypeKind::CancelToken => Some(Type::CancelToken),
            vex_parser::TypeKind::Channel(elem) => self
                .resolve_ast_type(elem)
                .map(|t| Type::Channel(Box::new(t))),
        }
    }

    /// ตรวจว่าเป็น literal ที่ยังไม่มีชนิดตายตัว (จำนวนเต็ม หน่วย หรือทศนิยม)
    fn is_untyped_literal(expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::IntLit(_) | ExprKind::UnitLit { .. } | ExprKind::FloatLit(_) => true,
            // `-1 ^ a` และ `~0x0f & a` ให้ชนิดตาม `a` เหมือน `1 ^ a` (`BUG-035`, `D-042`)
            ExprKind::Unary {
                op: UnaryOp::Neg | UnaryOp::BitNot,
                operand,
            } => Self::is_untyped_literal(operand),
            _ => false,
        }
    }

    /// คืน `(ptr_value, sema_ty, ir_ty)` ของตำแหน่งที่อยู่หน่วยความจำ (`x`, `s.f`, `*p`)
    fn lower_place_addr(&mut self, expr: &Expr) -> Option<(ValueId, Type, IrType)> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                let var = self.lookup_var(name)?.clone();
                let slot_addr = self.emit_val(
                    IrType::Ptr,
                    IrInstKind::SlotAddr { slot: var.slot },
                    expr.span.clone(),
                );
                let addr = if var.is_indirect {
                    // โหลด pointer ที่ส่งเข้ามาจากผู้เรียกเพื่อให้การอ่าน/เขียนและส่งต่อ inout แก้ค่าต้นทางจริง
                    self.emit_val(
                        IrType::Ptr,
                        IrInstKind::Load {
                            ptr: slot_addr,
                            ty: IrType::Ptr,
                        },
                        expr.span.clone(),
                    )
                } else {
                    slot_addr
                };
                Some((addr, var.sema_ty, var.ir_ty))
            }
            ExprKind::Field { base, name } => {
                let (base_ptr, base_sema, _) = self.lower_place_addr(base)?;
                let Type::Struct(sname) = base_sema else {
                    self.module.emit(
                        &expr.span,
                        "cannot take address of non-struct field",
                        "ไม่สามารถหาที่อยู่ของฟิลด์ที่ไม่ใช่ struct ได้",
                    );
                    return None;
                };
                let struct_id = *self.module.struct_ids.get(&sname)?;
                let info = self.module.ast_structs.get(&sname)?.clone();
                let (idx, finfo) = info
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.name == *name)?;
                let f_ir = self.module.sema_to_ir(&finfo.ty, &expr.span)?;
                let addr = self.emit_val(
                    IrType::Ptr,
                    IrInstKind::FieldAddr {
                        base_ptr,
                        struct_id,
                        field_idx: idx as u32,
                    },
                    expr.span.clone(),
                );
                Some((addr, finfo.ty.clone(), f_ir))
            }
            ExprKind::Index { base, index } => {
                let (base_val, base_sema, _) = self.lower_expr(base, None)?;
                let Type::Slice(elem) = base_sema else {
                    self.module.emit(
                        &expr.span,
                        "cannot take address of non-slice index",
                        "ไม่สามารถหาที่อยู่ของ index ที่ไม่ใช่ slice ได้",
                    );
                    return None;
                };
                let (idx_val, _, _) = self.lower_expr(index, Some(&Type::Usize))?;
                let elem_ir = self.module.sema_to_ir(&elem, &expr.span)?;
                let addr = self.emit_val(
                    IrType::Ptr,
                    IrInstKind::SliceIndexAddr {
                        slice: base_val,
                        index: idx_val,
                        elem_ty: elem_ir,
                    },
                    expr.span.clone(),
                );
                Some((addr, *elem, elem_ir))
            }
            ExprKind::Unary {
                op: UnaryOp::Deref,
                operand,
            } => {
                let (ptr_val, ptr_sema, _) = self.lower_expr(operand, None)?;
                let inner_sema = match ptr_sema {
                    Type::ConstPtr(inner) | Type::MutPtr(inner) => *inner,
                    _ => return None,
                };
                let inner_ir = self.module.sema_to_ir(&inner_sema, &expr.span)?;
                Some((ptr_val, inner_sema, inner_ir))
            }
            _ => {
                // กรณี `&rvalue` ให้พักค่าใน stack slot ชั่วคราวแล้วคืน address ของ slot
                let (val, sema_ty, ir_ty) = self.lower_expr(expr, None)?;
                let slot = self.new_slot("$addr_tmp", ir_ty, &expr.span);
                let addr = self.emit_val(
                    IrType::Ptr,
                    IrInstKind::SlotAddr { slot },
                    expr.span.clone(),
                );
                self.emit_void(
                    IrInstKind::Store {
                        ptr: addr,
                        val,
                        ty: ir_ty,
                    },
                    expr.span.clone(),
                );
                Some((addr, sema_ty, ir_ty))
            }
        }
    }

    /// lower expression เป็น `(ValueId, sema_ty, ir_ty)` โดยใช้ `expected` เป็นคำใบ้ชนิดสำหรับ literal/constructor
    fn lower_expr(
        &mut self,
        expr: &Expr,
        expected: Option<&Type>,
    ) -> Option<(ValueId, Type, IrType)> {
        match &expr.kind {
            ExprKind::IntLit(v) => {
                let sema_ty = match expected {
                    Some(t) if t.is_int() => t.clone(),
                    _ => Type::I64,
                };
                let ir_ty = self.module.sema_to_ir(&sema_ty, &expr.span)?;
                let val = self.emit_val(
                    ir_ty,
                    IrInstKind::ConstInt {
                        ty: ir_ty,
                        bits: *v,
                    },
                    expr.span.clone(),
                );
                Some((val, sema_ty, ir_ty))
            }
            ExprKind::UnitLit { value, .. } => {
                let sema_ty = match expected {
                    Some(t) if t.is_int() => t.clone(),
                    _ => Type::Usize,
                };
                let ir_ty = self.module.sema_to_ir(&sema_ty, &expr.span)?;
                let val = self.emit_val(
                    ir_ty,
                    IrInstKind::ConstInt {
                        ty: ir_ty,
                        bits: *value,
                    },
                    expr.span.clone(),
                );
                Some((val, sema_ty, ir_ty))
            }
            ExprKind::FloatLit(raw) => {
                let (sema_ty, ir_ty, bits) = match expected {
                    Some(Type::F32) => {
                        let parsed = raw.parse::<f32>().unwrap_or(0.0);
                        (Type::F32, IrType::F32, parsed.to_bits() as u64)
                    }
                    _ => {
                        let parsed = raw.parse::<f64>().unwrap_or(0.0);
                        (Type::F64, IrType::F64, parsed.to_bits())
                    }
                };
                let val = self.emit_val(
                    ir_ty,
                    IrInstKind::ConstFloat { ty: ir_ty, bits },
                    expr.span.clone(),
                );
                Some((val, sema_ty, ir_ty))
            }
            ExprKind::StrLit(s) => {
                let string_id = self.module.intern_string(s);
                let val = self.emit_val(
                    IrType::Str,
                    IrInstKind::ConstStr { string_id },
                    expr.span.clone(),
                );
                Some((val, Type::Str, IrType::Str))
            }
            ExprKind::ByteLit(b) => {
                let ty = IrType::U8;
                let bits = u64::from(*b);
                let val = self.emit_val(ty, IrInstKind::ConstInt { ty, bits }, expr.span.clone());
                Some((val, Type::U8, ty))
            }
            ExprKind::BoolLit(b) => {
                let val = self.emit_val(IrType::Bool, IrInstKind::ConstBool(*b), expr.span.clone());
                Some((val, Type::Bool, IrType::Bool))
            }
            ExprKind::Ident(_) => {
                let (addr, sema_ty, ir_ty) = self.lower_place_addr(expr)?;
                let val = self.emit_val(
                    ir_ty,
                    IrInstKind::Load {
                        ptr: addr,
                        ty: ir_ty,
                    },
                    expr.span.clone(),
                );
                Some((val, sema_ty, ir_ty))
            }
            ExprKind::Unary { op, operand } => self.lower_unary(*op, operand, expected, &expr.span),
            ExprKind::Binary { op, lhs, rhs } => {
                self.lower_binary(*op, lhs, rhs, expected, &expr.span)
            }
            ExprKind::Call { callee, args } => self.lower_call(callee, args, expected, &expr.span),
            ExprKind::Spawn { expr: inner } => self.lower_spawn(inner, &expr.span),
            ExprKind::Dbg { expr: inner } => {
                let (val, sema_ty, ir_ty) = self.lower_expr(inner, expected)?;
                // เก็บข้อความนิพจน์ต้นฉบับ (ตำแหน่งไฟล์/บรรทัด/คอลัมน์อยู่ใน inst.span แล้ว)
                let label_text = format_expr_label(inner);
                let label_id = self.module.intern_string(&label_text);
                let ty_name_id = self.module.intern_string(&sema_ty.display_name());
                let dbg_val = self.emit_val(
                    ir_ty,
                    IrInstKind::DbgPrint {
                        label_id,
                        ty_name_id,
                        val,
                        val_ty: ir_ty,
                    },
                    expr.span.clone(),
                );
                Some((dbg_val, sema_ty, ir_ty))
            }
            ExprKind::Field { base, name } => {
                let (base_val, base_sema, _) = self.lower_expr(base, None)?;
                self.hold_temp(base, base_val, &base_sema);
                match base_sema {
                    Type::Str if name == "ptr" => {
                        let ptr = self.emit_val(
                            IrType::Ptr,
                            IrInstKind::StrPtr { val: base_val },
                            expr.span.clone(),
                        );
                        Some((ptr, Type::ConstPtr(Box::new(Type::U8)), IrType::Ptr))
                    }
                    Type::Str if name == "len" => {
                        let len = self.emit_val(
                            IrType::Usize,
                            IrInstKind::StrLen { val: base_val },
                            expr.span.clone(),
                        );
                        Some((len, Type::Usize, IrType::Usize))
                    }
                    Type::Slice(elem) if name == "ptr" => {
                        let ptr = self.emit_val(
                            IrType::Ptr,
                            IrInstKind::SlicePtr { val: base_val },
                            expr.span.clone(),
                        );
                        Some((ptr, Type::ConstPtr(elem), IrType::Ptr))
                    }
                    Type::Slice(_) if name == "len" => {
                        let len = self.emit_val(
                            IrType::Usize,
                            IrInstKind::SliceLen { val: base_val },
                            expr.span.clone(),
                        );
                        Some((len, Type::Usize, IrType::Usize))
                    }
                    Type::Handle(_) if name == "index" => {
                        let idx = self.emit_val(
                            IrType::U32,
                            IrInstKind::Cast {
                                from: IrType::U64,
                                to: IrType::U32,
                                val: base_val,
                                signed: false,
                            },
                            expr.span.clone(),
                        );
                        Some((idx, Type::U32, IrType::U32))
                    }
                    Type::Handle(_) if name == "generation" => {
                        let shift = self.emit_val(
                            IrType::U64,
                            IrInstKind::ConstInt {
                                ty: IrType::U64,
                                bits: 32,
                            },
                            expr.span.clone(),
                        );
                        let high = self.emit_val(
                            IrType::U64,
                            IrInstKind::BinOp {
                                op: BinOpKind::Shr,
                                ty: IrType::U64,
                                overflow: OverflowMode::Wrap,
                                lhs: base_val,
                                rhs: shift,
                            },
                            expr.span.clone(),
                        );
                        let gen_val = self.emit_val(
                            IrType::U32,
                            IrInstKind::Cast {
                                from: IrType::U64,
                                to: IrType::U32,
                                val: high,
                                signed: false,
                            },
                            expr.span.clone(),
                        );
                        Some((gen_val, Type::U32, IrType::U32))
                    }
                    Type::Result { .. } if matches!(name.as_str(), "is_ok" | "is_err") => {
                        let IrType::Result(rid) = self.module.sema_to_ir(&base_sema, &expr.span)?
                        else {
                            return None;
                        };
                        let tag = self.emit_val(
                            IrType::U8,
                            IrInstKind::ResultTag {
                                val: base_val,
                                result_id: rid,
                            },
                            expr.span.clone(),
                        );
                        let zero = self.emit_val(
                            IrType::U8,
                            IrInstKind::ConstInt {
                                ty: IrType::U8,
                                bits: 0,
                            },
                            expr.span.clone(),
                        );
                        let op = if name == "is_ok" {
                            CmpOp::Eq
                        } else {
                            CmpOp::Ne
                        };
                        let b = self.emit_val(
                            IrType::Bool,
                            IrInstKind::Cmp {
                                op,
                                ty: IrType::U8,
                                lhs: tag,
                                rhs: zero,
                            },
                            expr.span.clone(),
                        );
                        Some((b, Type::Bool, IrType::Bool))
                    }
                    Type::Struct(sname) => {
                        let struct_id = *self.module.struct_ids.get(&sname)?;
                        let info = self.module.ast_structs.get(&sname)?.clone();
                        let (idx, finfo) = info
                            .fields
                            .iter()
                            .enumerate()
                            .find(|(_, f)| f.name == *name)?;
                        let f_ir = self.module.sema_to_ir(&finfo.ty, &expr.span)?;
                        let val = self.emit_val(
                            f_ir,
                            IrInstKind::FieldGet {
                                base: base_val,
                                struct_id,
                                field_idx: idx as u32,
                            },
                            expr.span.clone(),
                        );
                        Some((val, finfo.ty.clone(), f_ir))
                    }
                    Type::Enum(ename) if name == "tag" => {
                        let enum_id = *self.module.enum_ids.get(&ename)?;
                        let val = self.emit_val(
                            IrType::U32,
                            IrInstKind::EnumTag {
                                val: base_val,
                                enum_id,
                            },
                            expr.span.clone(),
                        );
                        Some((val, Type::U32, IrType::U32))
                    }
                    _ => None,
                }
            }
            ExprKind::Try { expr: inner } => {
                let (res_val, res_sema, res_ir) = self.lower_expr(inner, None)?;
                let (
                    Type::Result {
                        ok: ok_sema,
                        err: err_sema,
                    },
                    IrType::Result(src_rid),
                ) = (res_sema, res_ir)
                else {
                    return None;
                };
                let IrType::Result(ret_rid) = self.ret_ir else {
                    return None;
                };
                // payload ถูกย้ายออกทั้งสองแขนง จึงปลดเจ้าของเดิมก่อนแตกแขนงกัน double-free
                self.mark_moved(inner, &expr.span);
                let tag = self.emit_val(
                    IrType::U8,
                    IrInstKind::ResultTag {
                        val: res_val,
                        result_id: src_rid,
                    },
                    expr.span.clone(),
                );
                let zero = self.emit_val(
                    IrType::U8,
                    IrInstKind::ConstInt {
                        ty: IrType::U8,
                        bits: 0,
                    },
                    expr.span.clone(),
                );
                let is_err = self.emit_val(
                    IrType::Bool,
                    IrInstKind::Cmp {
                        op: CmpOp::Ne,
                        ty: IrType::U8,
                        lhs: tag,
                        rhs: zero,
                    },
                    expr.span.clone(),
                );

                let err_bb = self.new_block();
                let ok_bb = self.new_block();
                self.terminate(IrTerminator::CondBr {
                    cond: is_err,
                    then_bb: err_bb,
                    else_bb: ok_bb,
                    span: expr.span.clone(),
                });

                self.cur_bb = err_bb;
                self.emit_void(
                    IrInstKind::ErrTracePush { is_origin: false },
                    expr.span.clone(),
                );
                for clause in self.ensures.clone() {
                    self.lower_contract(clause.kind, &clause.expr, &clause.span);
                }
                let err_ir = self.module.sema_to_ir(&err_sema, &expr.span)?;
                let err_payload = if err_ir == IrType::Void {
                    None
                } else {
                    Some(self.emit_val(
                        err_ir,
                        IrInstKind::ResultUnwrapErr {
                            val: res_val,
                            result_id: src_rid,
                        },
                        expr.span.clone(),
                    ))
                };
                let ret_res = self.emit_val(
                    IrType::Result(ret_rid),
                    IrInstKind::ResultErr {
                        result_id: ret_rid,
                        val: err_payload,
                    },
                    expr.span.clone(),
                );
                self.emit_temps_from(0);
                self.emit_defers_down_to(0);
                self.terminate(IrTerminator::Ret {
                    value: Some(ret_res),
                    span: expr.span.clone(),
                });

                self.cur_bb = ok_bb;
                let ok_ir = self.module.sema_to_ir(&ok_sema, &expr.span)?;
                if ok_ir == IrType::Void {
                    None
                } else {
                    let ok_val = self.emit_val(
                        ok_ir,
                        IrInstKind::ResultUnwrapOk {
                            val: res_val,
                            result_id: src_rid,
                        },
                        expr.span.clone(),
                    );
                    Some((ok_val, *ok_sema, ok_ir))
                }
            }
            ExprKind::Slice { base, start, end } => {
                let (base_val, base_sema, base_ir) = self.lower_expr(base, None)?;
                let elem_ty = match &base_sema {
                    Type::Slice(elem) => Some(self.module.sema_to_ir(elem, &expr.span)?),
                    Type::Str => None,
                    _ => return None,
                };
                let mut bounds = [None, None];
                for (slot, bound) in bounds.iter_mut().zip([start, end]) {
                    if let Some(bound) = bound {
                        *slot = Some(self.lower_expr(bound, Some(&Type::Usize))?.0);
                    }
                }
                let [start, end] = bounds;
                let val = self.emit_val(
                    base_ir,
                    IrInstKind::SliceRange {
                        base: base_val,
                        start,
                        end,
                        elem_ty,
                    },
                    expr.span.clone(),
                );
                Some((val, base_sema, base_ir))
            }
            ExprKind::Index { base, index } => {
                let (base_val, base_sema, _) = self.lower_expr(base, None)?;
                let (idx_val, _, _) = self.lower_expr(index, Some(&Type::Usize))?;
                match base_sema {
                    Type::Str => {
                        let val = self.emit_val(
                            IrType::U8,
                            IrInstKind::StrByteAt {
                                val: base_val,
                                index: idx_val,
                            },
                            expr.span.clone(),
                        );
                        Some((val, Type::U8, IrType::U8))
                    }
                    Type::Slice(elem_sema) => {
                        let elem_ir = self.module.sema_to_ir(&elem_sema, &expr.span)?;
                        let val = self.emit_val(
                            elem_ir,
                            IrInstKind::SliceIndex {
                                slice: base_val,
                                index: idx_val,
                                elem_ty: elem_ir,
                            },
                            expr.span.clone(),
                        );
                        Some((val, *elem_sema, elem_ir))
                    }
                    _ => None,
                }
            }
            ExprKind::StructLit { name, fields } => {
                let struct_id = *self.module.struct_ids.get(name)?;
                let info = self.module.ast_structs.get(name)?.clone();
                let mut ordered_vals = Vec::with_capacity(info.fields.len());
                // จัดเรียงค่าตามลำดับการประกาศใน struct ไม่ใช่ลำดับที่เขียนใน literal
                for f_decl in &info.fields {
                    let init = fields.iter().find(|i| i.name == f_decl.name)?;
                    let (f_val, _, _) = self.lower_moving(&init.value, Some(&f_decl.ty))?;
                    ordered_vals.push(f_val);
                }
                let ir_ty = IrType::Struct(struct_id);
                let val = self.emit_val(
                    ir_ty,
                    IrInstKind::StructInit {
                        struct_id,
                        fields: ordered_vals,
                    },
                    expr.span.clone(),
                );
                Some((val, Type::Struct(name.clone()), ir_ty))
            }
            ExprKind::EnumVariant {
                enum_name,
                variant,
                args,
            } => {
                let enum_id = *self.module.enum_ids.get(enum_name)?;
                let info = self.module.ast_enums.get(enum_name)?.clone();
                let (tag, vinfo) = info
                    .variants
                    .iter()
                    .enumerate()
                    .find(|(_, v)| v.name == *variant)?;
                let mut ordered = Vec::with_capacity(vinfo.fields.len());
                for (arg, expected_ty) in args.iter().zip(vinfo.fields.iter()) {
                    let (v, _, _) = self.lower_moving(arg, Some(expected_ty))?;
                    ordered.push(v);
                }
                let ir_ty = IrType::Enum(enum_id);
                let val = self.emit_val(
                    ir_ty,
                    IrInstKind::EnumInit {
                        enum_id,
                        variant: tag as u32,
                        fields: ordered,
                    },
                    expr.span.clone(),
                );
                Some((val, Type::Enum(enum_name.clone()), ir_ty))
            }
            ExprKind::PointerCast {
                target,
                expr: inner,
            } => {
                let (val, _, _) = self.lower_expr(inner, None)?;
                let target_ty = self.resolve_ast_type(target)?;
                Some((val, target_ty, IrType::Ptr))
            }
            ExprKind::GenericStructLit { .. } => None,
            ExprKind::UnsafeBlock(block) => {
                self.push_scope();
                let last_idx = block.stmts.len().saturating_sub(1);
                let mut out: Option<(ValueId, Type, IrType)> = None;
                for (idx, stmt) in block.stmts.iter().enumerate() {
                    if self.is_terminated() {
                        break;
                    }
                    if idx == last_idx
                        && let Stmt::Expr { expr: tail, .. } = stmt
                    {
                        out = self.lower_expr(tail, expected);
                        self.mark_moved(tail, &tail.span);
                    } else {
                        self.lower_stmt(stmt);
                    }
                }
                if !self.is_terminated() {
                    self.emit_top_scope_defers();
                }
                self.pop_scope();
                out
            }
        }
    }

    /// lower ตัวดำเนินการ unary (`-`, `!`, `*`, `&`)
    fn lower_unary(
        &mut self,
        op: UnaryOp,
        operand: &Expr,
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<(ValueId, Type, IrType)> {
        match op {
            UnaryOp::Neg => {
                if let ExprKind::IntLit(mag) = operand.kind {
                    let sema_ty = match expected {
                        Some(t) if t.is_signed_int() => t.clone(),
                        _ => Type::I64,
                    };
                    let ir_ty = self.module.sema_to_ir(&sema_ty, span)?;
                    let bits = 0u64.wrapping_sub(mag);
                    let val = self.emit_val(
                        ir_ty,
                        IrInstKind::ConstInt { ty: ir_ty, bits },
                        span.clone(),
                    );
                    return Some((val, sema_ty, ir_ty));
                }
                let (op_val, sema_ty, ir_ty) = self.lower_expr(operand, expected)?;
                let val = self.emit_val(
                    ir_ty,
                    IrInstKind::UnaryNeg {
                        ty: ir_ty,
                        operand: op_val,
                    },
                    span.clone(),
                );
                Some((val, sema_ty, ir_ty))
            }
            UnaryOp::BitNot => {
                let (op_val, sema_ty, ty) = self.lower_expr(operand, expected)?;
                let ones = self.emit_val(
                    ty,
                    IrInstKind::ConstInt { ty, bits: u64::MAX },
                    span.clone(),
                );
                let val = self.emit_val(
                    ty,
                    IrInstKind::BinOp {
                        op: BinOpKind::BitXor,
                        ty,
                        overflow: OverflowMode::Wrap,
                        lhs: op_val,
                        rhs: ones,
                    },
                    span.clone(),
                );
                Some((val, sema_ty, ty))
            }
            UnaryOp::Not => {
                let (op_val, _, _) = self.lower_expr(operand, Some(&Type::Bool))?;
                let val = self.emit_val(
                    IrType::Bool,
                    IrInstKind::UnaryNot { operand: op_val },
                    span.clone(),
                );
                Some((val, Type::Bool, IrType::Bool))
            }
            UnaryOp::Deref => {
                let (ptr_val, ptr_sema, _) = self.lower_expr(operand, None)?;
                let inner_sema = match ptr_sema {
                    Type::ConstPtr(inner) | Type::MutPtr(inner) => *inner,
                    _ => return None,
                };
                let inner_ir = self.module.sema_to_ir(&inner_sema, span)?;
                let val = self.emit_val(
                    inner_ir,
                    IrInstKind::Load {
                        ptr: ptr_val,
                        ty: inner_ir,
                    },
                    span.clone(),
                );
                Some((val, inner_sema, inner_ir))
            }
            UnaryOp::AddrOf => {
                let (addr, inner_sema, _) = self.lower_place_addr(operand)?;
                let ptr_sema = Type::ConstPtr(Box::new(inner_sema));
                Some((addr, ptr_sema, IrType::Ptr))
            }
        }
    }

    /// lower ตัวดำเนินการ binary (รองรับ short-circuit `&&`/`||` และอนุมานชนิด literal)
    fn lower_binary(
        &mut self,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<(ValueId, Type, IrType)> {
        // short-circuit `&&` และ `||` ด้วย basic block แยกและ temp bool slot
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let slot = self.new_slot("$sc_tmp", IrType::Bool, span);
            let (lval, _, _) = self.lower_expr(lhs, Some(&Type::Bool))?;
            let slot_addr_l =
                self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
            self.emit_void(
                IrInstKind::Store {
                    ptr: slot_addr_l,
                    val: lval,
                    ty: IrType::Bool,
                },
                span.clone(),
            );
            let rhs_bb = self.new_block();
            let merge_bb = self.new_block();
            if op == BinaryOp::And {
                self.terminate(IrTerminator::CondBr {
                    cond: lval,
                    then_bb: rhs_bb,
                    else_bb: merge_bb,
                    span: span.clone(),
                });
            } else {
                self.terminate(IrTerminator::CondBr {
                    cond: lval,
                    then_bb: merge_bb,
                    else_bb: rhs_bb,
                    span: span.clone(),
                });
            }

            self.cur_bb = rhs_bb;
            // rhs อาจไม่ถูกคำนวณ จึงต้องคืนค่าชั่วคราวให้จบภายในแขนงนี้
            if let Some(rval) = self.lower_cond(rhs) {
                let slot_addr_r =
                    self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
                self.emit_void(
                    IrInstKind::Store {
                        ptr: slot_addr_r,
                        val: rval,
                        ty: IrType::Bool,
                    },
                    span.clone(),
                );
            }
            if !self.is_terminated() {
                self.terminate(IrTerminator::Br {
                    target: merge_bb,
                    span: span.clone(),
                });
            }

            self.cur_bb = merge_bb;
            let slot_addr_m =
                self.emit_val(IrType::Ptr, IrInstKind::SlotAddr { slot }, span.clone());
            let res = self.emit_val(
                IrType::Bool,
                IrInstKind::Load {
                    ptr: slot_addr_m,
                    ty: IrType::Bool,
                },
                span.clone(),
            );
            return Some((res, Type::Bool, IrType::Bool));
        }

        // แยก operand_hint ออกจาก expected ของผลลัพธ์ให้ตรงกับ vex-sema (ไม่ให้ 1 < x พลาด)
        let is_cmp = matches!(
            op,
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
        );
        let operand_hint = if is_cmp { None } else { expected };

        let ((lval, lsema, lir), (rval, _, _)) = if operand_hint.is_none()
            && Self::is_untyped_literal(lhs)
            && !Self::is_untyped_literal(rhs)
        {
            let r = self.lower_expr(rhs, None)?;
            let l = self.lower_expr(lhs, Some(&r.1))?;
            (l, r)
        } else {
            let l = self.lower_expr(lhs, operand_hint)?;
            let r = self.lower_expr(rhs, Some(&l.1))?;
            (l, r)
        };

        let cmp_op = match op {
            BinaryOp::Eq => Some(CmpOp::Eq),
            BinaryOp::Ne => Some(CmpOp::Ne),
            BinaryOp::Lt => Some(CmpOp::Lt),
            BinaryOp::Le => Some(CmpOp::Le),
            BinaryOp::Gt => Some(CmpOp::Gt),
            BinaryOp::Ge => Some(CmpOp::Ge),
            _ => None,
        };
        if let Some(cop) = cmp_op {
            let val = self.emit_val(
                IrType::Bool,
                IrInstKind::Cmp {
                    op: cop,
                    ty: lir,
                    lhs: lval,
                    rhs: rval,
                },
                span.clone(),
            );
            return Some((val, Type::Bool, IrType::Bool));
        }

        let val = self.emit_arith(op, lir, lval, rval, span)?;
        Some((val, lsema, lir))
    }

    /// คำนวณ `lhs op rhs` ที่ไม่ใช่การเปรียบเทียบหรือตรรกะ
    fn emit_arith(
        &mut self,
        op: BinaryOp,
        ty: IrType,
        lhs: ValueId,
        rhs: ValueId,
        span: &Span,
    ) -> Option<ValueId> {
        let (kind, overflow) = match op {
            BinaryOp::Add => (BinOpKind::Add, OverflowMode::Checked),
            BinaryOp::Sub => (BinOpKind::Sub, OverflowMode::Checked),
            BinaryOp::Mul => (BinOpKind::Mul, OverflowMode::Checked),
            BinaryOp::AddWrap => (BinOpKind::Add, OverflowMode::Wrap),
            BinaryOp::SubWrap => (BinOpKind::Sub, OverflowMode::Wrap),
            BinaryOp::MulWrap => (BinOpKind::Mul, OverflowMode::Wrap),
            BinaryOp::Div => (BinOpKind::Div, OverflowMode::Checked),
            BinaryOp::Rem => (BinOpKind::Rem, OverflowMode::Checked),
            BinaryOp::BitAnd => (BinOpKind::BitAnd, OverflowMode::Wrap),
            BinaryOp::BitOr => (BinOpKind::BitOr, OverflowMode::Wrap),
            BinaryOp::BitXor => (BinOpKind::BitXor, OverflowMode::Wrap),
            BinaryOp::Shl => (BinOpKind::Shl, OverflowMode::Wrap),
            BinaryOp::Shr => (BinOpKind::Shr, OverflowMode::Wrap),
            _ => return None,
        };

        Some(self.emit_val(
            ty,
            IrInstKind::BinOp {
                op: kind,
                ty,
                overflow,
                lhs,
                rhs,
            },
            span.clone(),
        ))
    }

    /// lower การเรียกฟังก์ชัน built-in (`arena_*`, `slotmap_new`, `Ok`/`Err`), cast, extern และฟังก์ชัน Vex
    fn lower_call(
        &mut self,
        callee: &Expr,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<(ValueId, Type, IrType)> {
        if let ExprKind::Field { base, name } = &callee.kind {
            if let ExprKind::Ident(alias) = &base.kind
                && self.lookup_var(alias).is_none()
                && matches!(
                    alias.as_str(),
                    "text"
                        | "io"
                        | "collections"
                        | "os"
                        | "net"
                        | "clock"
                        | "fs"
                        | "process"
                        | "fmt"
                )
            {
                return self.lower_std_call(alias, name, args, expected, span);
            }
            return self.lower_slotmap_method(base, name, args, span);
        }

        let ExprKind::Ident(name) = &callee.kind else {
            return None;
        };

        if name == "vec_new" {
            return self.lower_vec_new(args, expected, span);
        }
        if name == "map_new" {
            return self.lower_map_new(args, expected, span);
        }
        if let Some(op) = vex_sema::FloatOp::from_internal_name(name) {
            let (operand, _, _) = self.lower_expr(&args.first()?.expr, Some(&op.operand_type()))?;
            let result = op.result_type();
            let result_ir = self.module.sema_to_ir(&result, span)?;
            let val = self.emit_val(
                result_ir,
                IrInstKind::FloatUnary { op, operand },
                span.clone(),
            );
            return Some((val, result, result_ir));
        }
        if name == "chan_new" {
            return self.lower_chan_new(args, expected, span);
        }

        // built-in `slotmap_new(cap)` สำหรับ `SlotMap[T]`
        if name == "slotmap_new" {
            let Some(exp @ Type::SlotMap(elem)) = expected else {
                return None;
            };
            let elem_ir = self.module.sema_to_ir(elem, span)?;
            let (elem_size, elem_align) = elem_ir.size_and_align_with(
                &self.module.structs,
                &self.module.results,
                &self.module.enums,
            );
            let cap_arg = &args.first()?.expr;
            let (cap_val, _, _) = self.lower_expr(cap_arg, Some(&Type::Usize))?;
            let explicit_zero = args.len() == 2
                && matches!(&args[1].expr.kind, ExprKind::Ident(n) if n == "zero_on_free");
            let zero_on_free = explicit_zero || self.arena_zero_flags.iter().any(|&z| z);
            let val = self.emit_val(
                IrType::Ptr,
                IrInstKind::SlotMapNew {
                    cap: cap_val,
                    elem_size,
                    elem_align,
                    zero_on_free,
                },
                span.clone(),
            );
            return Some((val, exp.clone(), IrType::Ptr));
        }

        // built-in `arena_alloc(len)` / `arena_str(s)` สำหรับ `@arena`
        if name == "arena_alloc" {
            let handle = *self.arena_handles.last()?;
            let Some(exp @ Type::Slice(elem)) = expected else {
                return None;
            };
            let elem_ir = self.module.sema_to_ir(elem, span)?;
            let (elem_size, elem_align) = elem_ir.size_and_align_with(
                &self.module.structs,
                &self.module.results,
                &self.module.enums,
            );
            let len_arg = &args.first()?.expr;
            let (len_val, _, _) = self.lower_expr(len_arg, Some(&Type::Usize))?;
            let val = self.emit_val(
                IrType::Slice,
                IrInstKind::ArenaAlloc {
                    handle,
                    len: len_val,
                    elem_size,
                    elem_align,
                },
                span.clone(),
            );
            return Some((val, exp.clone(), IrType::Slice));
        }
        if name == "arena_str" {
            let handle = *self.arena_handles.last()?;
            let mut parts = Vec::with_capacity(args.len());
            for a in args {
                parts.push(self.lower_text_value(&a.expr)?);
            }
            let kind = match parts.as_slice() {
                [(crate::TextKind::Str, src)] => IrInstKind::ArenaCopyStr { handle, src: *src },
                _ => IrInstKind::ArenaConcat { handle, parts },
            };
            let val = self.emit_val(IrType::Str, kind, span.clone());
            return Some((val, Type::Str, IrType::Str));
        }

        // built-in `Ok(...)` / `Err(...)` ของ `Result[T, E]`
        if matches!(name.as_str(), "Ok" | "Err") {
            let Some(exp @ Type::Result { ok, err }) = expected else {
                return None;
            };
            let res_ir = self.module.sema_to_ir(exp, span)?;
            let IrType::Result(rid) = res_ir else {
                return None;
            };
            if name == "Ok" {
                let ok_ir = self.module.sema_to_ir(ok, span)?;
                let payload = if ok_ir == IrType::Void {
                    None
                } else {
                    let arg = args.first()?;
                    let (v, _, _) = self.lower_moving(&arg.expr, Some(ok))?;
                    Some(v)
                };
                let val = self.emit_val(
                    res_ir,
                    IrInstKind::ResultOk {
                        result_id: rid,
                        val: payload,
                    },
                    span.clone(),
                );
                return Some((val, exp.clone(), res_ir));
            }
            let arg = args.first()?;
            let (err_val, _, _) = self.lower_moving(&arg.expr, Some(err))?;
            // บันทึกจุดกำเนิด Err ลง fixed stack ring buffer (ไม่เก็บ payload ตาม INH-002)
            self.emit_void(IrInstKind::ErrTraceClear, span.clone());
            self.emit_void(IrInstKind::ErrTracePush { is_origin: true }, span.clone());
            let val = self.emit_val(
                res_ir,
                IrInstKind::ResultErr {
                    result_id: rid,
                    val: Some(err_val),
                },
                span.clone(),
            );
            return Some((val, exp.clone(), res_ir));
        }

        // Explicit cast เช่น `u64(x)`
        if let Some(target_sema) = Type::from_primitive_name(name) {
            let arg_expr = &args.first()?.expr;
            let (val, src_sema, src_ir) = self.lower_expr(arg_expr, None)?;
            let to_ir = self.module.sema_to_ir(&target_sema, span)?;
            let res = self.emit_val(
                to_ir,
                IrInstKind::Cast {
                    from: src_ir,
                    to: to_ir,
                    val,
                    signed: src_sema.is_signed_int(),
                },
                span.clone(),
            );
            return Some((res, target_sema, to_ir));
        }

        let sig = self.module.ast_funcs.get(name)?.clone();
        let ret_ir = self.module.sema_to_ir(&sig.ret, span)?;

        if sig.is_extern {
            let extern_id = *self.module.extern_ids.get(name)?;
            let mut arg_vals = Vec::with_capacity(args.len());
            let mut borrowed = Vec::new();
            for (idx, arg) in args.iter().enumerate() {
                if let Some(expected_ty) = sig.params.get(idx) {
                    let is_c_str_bridge = matches!(arg.expr.kind, ExprKind::StrLit(_))
                        && matches!(expected_ty, Type::ConstPtr(inner) if **inner == Type::U8);
                    if is_c_str_bridge {
                        let (sval, _, _) = self.lower_expr(&arg.expr, None)?;
                        let ptr = self.emit_val(
                            IrType::Ptr,
                            IrInstKind::StrPtr { val: sval },
                            arg.expr.span.clone(),
                        );
                        arg_vals.push(ptr);
                    } else if let Some((v, ty, _)) = self.lower_moving(&arg.expr, Some(expected_ty))
                    {
                        borrowed.push((&arg.expr, v, ty));
                        arg_vals.push(v);
                    }
                } else if let Some((v, _, _)) = self.lower_expr(&arg.expr, None) {
                    arg_vals.push(v);
                }
            }
            for (expr, v, ty) in borrowed {
                self.hold_temp(expr, v, &ty);
            }
            let kind = IrInstKind::CallExtern {
                extern_id,
                args: arg_vals,
            };
            if ret_ir == IrType::Void {
                self.emit_void(kind, span.clone());
                None
            } else {
                let res = self.emit_val(ret_ir, kind, span.clone());
                Some((res, sig.ret, ret_ir))
            }
        } else {
            let func_id = *self.module.func_ids.get(name)?;
            let mut arg_vals = Vec::with_capacity(args.len());
            let mut borrowed = Vec::new();
            for (arg, (expected_ty, &mode)) in args
                .iter()
                .zip(sig.params.iter().zip(sig.param_modes.iter()))
            {
                if mode == ParamMode::Inout {
                    if let Some((ptr, _, _)) = self.lower_place_addr(&arg.expr) {
                        arg_vals.push(ptr);
                    }
                } else if let Some((v, ty, _)) = self.lower_moving(&arg.expr, Some(expected_ty)) {
                    if mode == ParamMode::Let {
                        borrowed.push((&arg.expr, v, ty));
                    }
                    arg_vals.push(v);
                }
            }
            // ปลดเจ้าของฝั่งผู้เรียกหลังคำนวณครบทุกอาร์กิวเมนต์ เพื่อให้ `?` ในตัวถัดไปยังคืนค่าก่อนหน้าได้
            // และตัวแปรใน `f(Ok(v), v.len())` ยังอ่านได้
            for (expr, v, ty) in borrowed {
                self.hold_temp(expr, v, &ty);
            }
            for (arg, &mode) in args.iter().zip(sig.param_modes.iter()) {
                if mode == ParamMode::Move {
                    self.mark_moved(&arg.expr, &arg.span);
                }
            }
            let kind = IrInstKind::Call {
                func_id,
                args: arg_vals,
            };
            if ret_ir == IrType::Void {
                self.emit_void(kind, span.clone());
                None
            } else {
                let res = self.emit_val(ret_ir, kind, span.clone());
                Some((res, sig.ret, ret_ir))
            }
        }
    }

    /// lower การสร้าง `Vec[T]` พร้อมส่งขนาดและ alignment ของ element
    fn lower_vec_new(
        &mut self,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<(ValueId, Type, IrType)> {
        let Some(exp @ Type::Vec(elem)) = expected else {
            return None;
        };
        let elem_ir = self.module.sema_to_ir(elem, span)?;
        let (elem_size, elem_align) = elem_ir.size_and_align_with(
            &self.module.structs,
            &self.module.results,
            &self.module.enums,
        );
        let (cap_val, _, _) = self.lower_expr(&args.first()?.expr, Some(&Type::Usize))?;
        let val = self.emit_val(
            IrType::Ptr,
            IrInstKind::VecNew {
                cap: cap_val,
                elem_size,
                elem_align,
            },
            span.clone(),
        );
        Some((val, exp.clone(), IrType::Ptr))
    }

    /// lower การสร้าง `Map[K, V]` พร้อมขนาดและ alignment ของ key/value
    fn lower_map_new(
        &mut self,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<(ValueId, Type, IrType)> {
        let Some(exp @ Type::Map { key, val }) = expected else {
            return None;
        };
        let key_ir = self.module.sema_to_ir(key, span)?;
        let val_ir = self.module.sema_to_ir(val, span)?;
        let (key_size, _) = key_ir.size_and_align_with(
            &self.module.structs,
            &self.module.results,
            &self.module.enums,
        );
        let (val_size, val_align) = val_ir.size_and_align_with(
            &self.module.structs,
            &self.module.results,
            &self.module.enums,
        );
        let (cap_val, _, _) = self.lower_expr(&args.first()?.expr, Some(&Type::Usize))?;
        let ptr = self.emit_val(
            IrType::Ptr,
            IrInstKind::MapNew {
                cap: cap_val,
                key_is_str: key_ir == IrType::Str,
                key_size,
                val_size,
                val_align,
            },
            span.clone(),
        );
        Some((ptr, exp.clone(), IrType::Ptr))
    }

    /// lower การสร้าง bounded `Channel[T]` พร้อมสังเคราะห์ `drop_elem_thunk` หาก `T` เป็นเจ้าของ container (`D-041`)
    fn lower_chan_new(
        &mut self,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<(ValueId, Type, IrType)> {
        let Some(exp @ Type::Channel(elem)) = expected else {
            return None;
        };
        let elem_ir = self.module.sema_to_ir(elem, span)?;
        let (elem_size, elem_align) = elem_ir.size_and_align_with(
            &self.module.structs,
            &self.module.results,
            &self.module.enums,
        );
        let (cap_val, _, _) = self.lower_expr(&args.first()?.expr, Some(&Type::Usize))?;
        let drop_elem_thunk = if self.owns_container(elem) && elem_size > 0 {
            let drop_id = self.module.alloc_thunk_func("__vex_chan_drop_thunk", span);
            let mut dl = FnLowerer {
                module: self.module,
                next_val: 1,
                slots: Vec::new(),
                blocks: Vec::new(),
                cur_bb: BlockId(0),
                scopes: Vec::new(),
                cleanup_scopes: Vec::new(),
                scope_handles: Vec::new(),
                arena_handles: Vec::new(),
                arena_zero_flags: Vec::new(),
                next_region_id: 0,
                loop_stack: Vec::new(),
                temps: Vec::new(),
                ret_sema: Type::Void,
                ret_ir: IrType::Void,
                ensures: Vec::new(),
            };
            let entry = dl.new_block();
            dl.cur_bb = entry;
            let ctx_val = ValueId(0);
            let elem_val = dl.emit_val(
                elem_ir,
                IrInstKind::Load {
                    ptr: ctx_val,
                    ty: elem_ir,
                },
                span.clone(),
            );
            dl.emit_live_transfer_value(elem_val, elem, true, span);
            dl.emit_drop_value(elem_val, elem, span);
            dl.terminate(IrTerminator::Ret {
                value: None,
                span: span.clone(),
            });
            let f = &mut dl.module.functions[drop_id.0 as usize];
            f.slots = dl.slots;
            f.blocks = dl.blocks;
            Some(drop_id)
        } else {
            None
        };
        let ptr = self.emit_val(
            IrType::Ptr,
            IrInstKind::ChanNew {
                cap: cap_val,
                elem_size,
                elem_align: elem_align.max(1),
                drop_elem_thunk,
            },
            span.clone(),
        );
        Some((ptr, exp.clone(), IrType::Ptr))
    }

    /// lower การเรียกฟังก์ชันใน `std/*` (`text`, `io`, `collections`, `os`, `clock`, `net`, `fs`)
    fn lower_std_call(
        &mut self,
        module: &str,
        func: &str,
        args: &[CallArg],
        expected: Option<&Type>,
        span: &Span,
    ) -> Option<(ValueId, Type, IrType)> {
        use crate::StdOp;
        if module == "collections" {
            return match func {
                "vec_new" => self.lower_vec_new(args, expected, span),
                "map_new" => self.lower_map_new(args, expected, span),
                _ => None,
            };
        }
        if module == "io" && matches!(func, "print" | "println" | "eprint") {
            self.lower_print(func, args, span)?;
            return None;
        }
        let (mut op, ret_sema, res_pair) = match (module, func) {
            ("text", "from_utf8") => (
                StdOp::TextFromUtf8,
                Type::Result {
                    ok: Box::new(Type::Str),
                    err: Box::new(Type::Str),
                },
                Some((IrType::Str, IrType::Str)),
            ),
            ("text", "utf8_byte_len") => (StdOp::TextUtf8ByteLen, Type::Usize, None),
            ("text", "utf8_codepoint_count") => (StdOp::TextUtf8CodepointCount, Type::Usize, None),
            ("text", "utf8_grapheme_count") => (StdOp::TextUtf8GraphemeCount, Type::Usize, None),
            ("text", "grapheme_next") => (StdOp::TextGraphemeNext, Type::Usize, None),
            ("text", "nfc") => (StdOp::TextNfc, Type::Str, None),
            ("text", "is_valid_utf8") => (StdOp::TextIsValidUtf8, Type::Bool, None),
            ("io", "read_line") => (
                StdOp::IoReadLine,
                Type::Result {
                    ok: Box::new(Type::Str),
                    err: Box::new(Type::Str),
                },
                Some((IrType::Str, IrType::Str)),
            ),
            ("os", "args") => (StdOp::OsArgs, Type::Slice(Box::new(Type::Str)), None),
            ("os", "getenv") => (
                StdOp::OsGetenv,
                Type::Result {
                    ok: Box::new(Type::Str),
                    err: Box::new(Type::Str),
                },
                Some((IrType::Str, IrType::Str)),
            ),
            ("os", "exit") => (StdOp::OsExit, Type::Void, None),
            ("clock", "now_ms") => (StdOp::ClockNowMs, Type::U64, None),
            ("net", "tcp_connect") => (
                StdOp::NetTcpConnect,
                Type::Result {
                    ok: Box::new(Type::I32),
                    err: Box::new(Type::Str),
                },
                Some((IrType::I32, IrType::Str)),
            ),
            ("fs", "rename") => (
                StdOp::FsRename,
                Type::Result {
                    ok: Box::new(Type::Void),
                    err: Box::new(Type::Str),
                },
                Some((IrType::Void, IrType::Str)),
            ),
            ("fs", "exists" | "is_dir" | "create_dir" | "remove_file" | "remove_dir") => (
                match func {
                    "is_dir" => StdOp::FsIsDir,
                    "create_dir" => StdOp::FsCreateDir,
                    "remove_file" => StdOp::FsRemoveFile,
                    "remove_dir" => StdOp::FsRemoveDir,
                    _ => StdOp::FsExists,
                },
                Type::Result {
                    ok: Box::new(Type::Bool),
                    err: Box::new(Type::Str),
                },
                Some((IrType::Bool, IrType::Str)),
            ),
            ("fs", "read_file" | "read_dir") => (
                if func == "read_dir" {
                    StdOp::FsReadDir
                } else {
                    StdOp::FsReadFile
                },
                Type::Result {
                    ok: Box::new(Type::Usize),
                    err: Box::new(Type::Str),
                },
                Some((IrType::Usize, IrType::Str)),
            ),
            ("fs", "read_to_vec") => (
                StdOp::FsReadToVec,
                Type::Result {
                    ok: Box::new(Type::Usize),
                    err: Box::new(Type::Str),
                },
                Some((IrType::Usize, IrType::Str)),
            ),
            ("fs", "write_file" | "append_file") => (
                StdOp::FsWriteFile {
                    text: false,
                    append: func == "append_file",
                },
                Type::Result {
                    ok: Box::new(Type::Usize),
                    err: Box::new(Type::Str),
                },
                Some((IrType::Usize, IrType::Str)),
            ),
            ("process", "run" | "run_in" | "capture" | "capture_in") => (
                match func {
                    "run_in" => StdOp::ProcessRunIn,
                    "capture" => StdOp::ProcessCapture,
                    "capture_in" => StdOp::ProcessCaptureIn,
                    _ => StdOp::ProcessRun,
                },
                Type::Result {
                    ok: Box::new(Type::I32),
                    err: Box::new(Type::Str),
                },
                Some((IrType::I32, IrType::Str)),
            ),
            ("fmt", "fixed" | "int" | "uint" | "hex") => {
                let kind = match func {
                    "fixed" => crate::FmtKind::Fixed,
                    "int" => crate::FmtKind::Int,
                    "uint" => crate::FmtKind::Uint,
                    _ => crate::FmtKind::Hex,
                };
                (StdOp::FmtAppend { kind }, Type::Void, None)
            }
            ("fmt", "fixed_str" | "int_str" | "uint_str" | "hex_str") => {
                let kind = match func {
                    "fixed_str" => crate::FmtKind::Fixed,
                    "int_str" => crate::FmtKind::Int,
                    "uint_str" => crate::FmtKind::Uint,
                    _ => crate::FmtKind::Hex,
                };
                (StdOp::FmtArena { kind }, Type::Str, None)
            }
            _ => return None,
        };
        let mut arg_vals = Vec::with_capacity(args.len() + 1);
        let mut vecs = Vec::new();
        if matches!(
            op,
            StdOp::TextFromUtf8 | StdOp::FsReadDir | StdOp::FmtArena { .. }
        ) {
            arg_vals.push(*self.arena_handles.last()?);
        }
        for a in args {
            // literal ไม่มีชนิดในตัว ต้องบอกชนิดของพารามิเตอร์ ไม่งั้นจะกลายเป็น `i64`
            let want = op
                .param_types()
                .get(arg_vals.len())
                .and_then(|ty| match ty {
                    IrType::Str => Some(Type::Str),
                    IrType::Usize => Some(Type::Usize),
                    IrType::I32 => Some(Type::I32),
                    IrType::I64 => Some(Type::I64),
                    IrType::U64 => Some(Type::U64),
                    IrType::F64 => Some(Type::F64),
                    _ => None,
                });
            let (v, sema_ty, ty) = self.lower_moving(&a.expr, want.as_ref())?;
            // `read_dir` และ `process.capture*` แก้ `Vec` เอง จึงต้องได้ตัวมัน ส่วน `args` เป็น `[]str`
            if matches!(sema_ty, Type::Vec(_))
                && matches!(op.param_types().get(arg_vals.len()), Some(IrType::Slice))
            {
                vecs.push((arg_vals.len(), &a.expr, sema_ty));
            }
            if let StdOp::FsWriteFile { text, .. } = &mut op
                && arg_vals.len() == 1
            {
                *text = ty == IrType::Str;
            }
            arg_vals.push(v);
        }
        // อาร์กิวเมนต์ตัวหลังอาจทำให้ `Vec` ย้ายที่เก็บ จึงอ่านที่อยู่เมื่อคำนวณครบทุกตัวแล้ว (`D-057`)
        for (at, expr, ty) in vecs {
            let vec = arg_vals[at];
            self.hold_temp(expr, vec, &ty);
            let kind = IrInstKind::VecBytes { vec };
            arg_vals[at] = self.emit_val(IrType::Slice, kind, expr.span.clone());
        }
        let result_id = res_pair.map(|(ok_ir, err_ir)| self.module.intern_result(ok_ir, err_ir));
        let ret_ir = match result_id {
            Some(rid) => IrType::Result(rid),
            None => self.module.sema_to_ir(&ret_sema, span)?,
        };
        let kind = IrInstKind::StdCall {
            op,
            args: arg_vals,
            result_id,
        };
        if ret_ir == IrType::Void {
            self.emit_void(kind, span.clone());
            None
        } else {
            let v = self.emit_val(ret_ir, kind, span.clone());
            Some((v, ret_sema, ret_ir))
        }
    }

    /// คำนวณค่าที่แปลงเป็นข้อความได้ โดยขยายจำนวนเต็มเป็น 64 บิต
    fn lower_text_value(&mut self, expr: &Expr) -> Option<(crate::TextKind, ValueId)> {
        use crate::TextKind;
        let (val, _, ty) = self.lower_expr(expr, None)?;
        match ty {
            IrType::Str => Some((TextKind::Str, val)),
            IrType::Bool => Some((TextKind::Bool, val)),
            IrType::F32 | IrType::F64 => {
                let single = ty == IrType::F32;
                Some((TextKind::Float { single }, val))
            }
            _ if ty.is_int() => {
                let signed = ty.is_signed_int();
                let kind = TextKind::Int { signed };
                let wide = kind.ir_type();
                let val = if ty == wide {
                    val
                } else {
                    self.emit_val(
                        wide,
                        IrInstKind::Cast {
                            from: ty,
                            to: wide,
                            val,
                            signed,
                        },
                        expr.span.clone(),
                    )
                };
                Some((kind, val))
            }
            _ => {
                self.module.emit(
                    &expr.span,
                    "internal: value without a text form reached IR lowering",
                    "ภายใน: พบค่าที่แปลงเป็นข้อความไม่ได้ในขั้นสร้าง IR",
                );
                None
            }
        }
    }

    /// `io.print`/`println`/`eprint`: คำนวณทุกค่าจากซ้ายไปขวาให้เสร็จก่อนพิมพ์ชิ้นแรก (`D-029`)
    fn lower_print(&mut self, func: &str, args: &[CallArg], span: &Span) -> Option<()> {
        use crate::{StdOp, TextKind};
        let stderr = func == "eprint";
        let print_str = if stderr {
            StdOp::IoEprint
        } else {
            StdOp::IoPrint
        };
        let mut parts = Vec::with_capacity(args.len() + 1);
        for a in args {
            let (kind, val) = self.lower_text_value(&a.expr)?;
            let op = match kind {
                TextKind::Str => print_str,
                TextKind::Bool => StdOp::IoPrintBool { stderr },
                TextKind::Int { signed } => StdOp::IoPrintInt { signed, stderr },
                TextKind::Float { single } => StdOp::IoPrintFloat { single, stderr },
            };
            parts.push((op, val));
        }
        if func == "println" {
            match parts.last_mut() {
                Some(last) if last.0 == StdOp::IoPrint => last.0 = StdOp::IoPrintln,
                _ => {
                    let string_id = self.module.intern_string("");
                    let empty = self.emit_val(
                        IrType::Str,
                        IrInstKind::ConstStr { string_id },
                        span.clone(),
                    );
                    parts.push((StdOp::IoPrintln, empty));
                }
            }
        }
        for (op, val) in parts {
            self.emit_void(
                IrInstKind::StdCall {
                    op,
                    args: vec![val],
                    result_id: None,
                },
                span.clone(),
            );
        }
        Some(())
    }

    /// ที่อยู่ของช่องหนึ่งใน payload ของ task
    fn payload_field(&mut self, base: ValueId, offset: u32, span: &Span) -> ValueId {
        if offset == 0 {
            return base;
        }
        let kind = IrInstKind::PtrOffset { base, offset };
        self.emit_val(IrType::Ptr, kind, span.clone())
    }

    /// lower `spawn f(args...)` เป็น `StackAlloc` payload + thunk + `TaskSpawn` (`D-041`)
    ///
    /// ค่าชั่วคราวที่ task ยืมอ่านต้องอยู่นานกว่าคำสั่งนี้ จึงส่งไปให้ thunk คืนหลังฟังก์ชันจบ (`BUG-073`)
    fn lower_spawn(&mut self, inner: &Expr, span: &Span) -> Option<(ValueId, Type, IrType)> {
        let Some(&scope_handle) = self.scope_handles.last() else {
            self.module.emit(
                span,
                "`spawn` lowered outside `@scope`",
                "พบ `spawn` นอกบล็อก `@scope` ระหว่าง IR lowering",
            );
            return None;
        };
        let ExprKind::Call { callee, args } = &inner.kind else {
            self.module.emit(
                span,
                "`spawn` requires a direct function call",
                "`spawn` ต้องเรียกฟังก์ชันโดยตรง",
            );
            return None;
        };
        let ExprKind::Ident(fn_name) = &callee.kind else {
            self.module.emit(
                span,
                "`spawn` requires a direct user function identifier",
                "`spawn` ต้องเรียกชื่อฟังก์ชันของผู้ใช้โดยตรง",
            );
            return None;
        };
        let (&callee_id, sig) = (
            self.module.func_ids.get(fn_name)?,
            self.module.ast_funcs.get(fn_name)?.clone(),
        );
        let ret_ir = self.module.sema_to_ir(&sig.ret, span)?;

        // คำนวณ layout ของ packed payload: [args..., kept..., result]
        let mut cursor = 0u32;
        let mut max_align = 8u32;
        let mut arg_layouts: Vec<(u32, IrType, Type, ParamMode, u32)> =
            Vec::with_capacity(sig.params.len());
        // `inout a[x:y]` เป็นค่าชั่วคราว จึงเก็บไว้ใน payload ของแต่ละ task แล้วชี้ที่นั่น
        // ถ้าพักใน slot ของผู้เรียก ทุกรอบของลูปจะเขียนทับช่องเดียวกัน (`D-047`)
        let is_held = |i: usize| {
            args.get(i).is_some_and(|a| {
                a.mode == ParamMode::Inout && matches!(a.expr.kind, ExprKind::Slice { .. })
            })
        };
        for (i, (p_sema, &mode)) in sig.params.iter().zip(sig.param_modes.iter()).enumerate() {
            let stored_ir = if mode == ParamMode::Inout && !is_held(i) {
                IrType::Ptr
            } else {
                self.module.sema_to_ir(p_sema, span)?
            };
            let (sz, al) = stored_ir.size_and_align_with(
                &self.module.structs,
                &self.module.results,
                &self.module.enums,
            );
            let align = al.max(1);
            max_align = max_align.max(align);
            let off = align_up(cursor, align);
            cursor = off.saturating_add(sz);
            arg_layouts.push((off, stored_ir, p_sema.clone(), mode, sz));
        }

        let mut arg_vals = Vec::with_capacity(args.len());
        let mut borrowed = Vec::new();
        for (i, (arg, (_, _, p_sema, mode, sz))) in args.iter().zip(&arg_layouts).enumerate() {
            if *sz == 0 {
                arg_vals.push(None);
            } else if *mode == ParamMode::Inout && !is_held(i) {
                arg_vals.push(Some(self.lower_place_addr(&arg.expr)?.0));
            } else {
                let first = self.temps.len();
                let (val, ty, _) = self.lower_moving(&arg.expr, Some(p_sema))?;
                if *mode == ParamMode::Let && self.owns_container(p_sema) {
                    borrowed.push((first..self.temps.len(), &arg.expr, val, ty));
                }
                arg_vals.push(Some(val));
            }
        }
        // โอนหลังคำนวณครบทุกอาร์กิวเมนต์ เพื่อให้ `?` ในตัวหลังยังคืนค่าก่อนหน้าได้
        let mut kept = Vec::new();
        for (range, expr, val, ty) in borrowed.into_iter().rev() {
            // รวมเจ้าของของฟิลด์ เช่น `make()` ใน `f(make().v)`
            kept.extend(self.temps.drain(range).filter(|t| !t.moving));
            let first = self.temps.len();
            self.hold_temp(expr, val, &ty);
            kept.extend(self.temps.drain(first..));
        }
        for ((arg, (_, _, p_sema, mode, _)), val) in args.iter().zip(&arg_layouts).zip(&arg_vals) {
            if let Some(val) = *val
                && *mode == ParamMode::Move
                && self.owns_container(p_sema)
            {
                self.mark_moved(&arg.expr, &arg.span);
                self.emit_live_transfer_value(val, p_sema, false, &arg.span);
            }
        }
        let mut kept_layouts: Vec<(u32, IrType, Type)> = Vec::with_capacity(kept.len());
        for Temp {
            val, ty, span: at, ..
        } in &kept
        {
            self.emit_live_transfer_value(*val, ty, false, at);
            let ir = self.module.sema_to_ir(ty, at)?;
            let (sz, al) = ir.size_and_align_with(
                &self.module.structs,
                &self.module.results,
                &self.module.enums,
            );
            max_align = max_align.max(al);
            let off = align_up(cursor, al.max(1));
            cursor = off.saturating_add(sz);
            kept_layouts.push((off, ir, ty.clone()));
        }

        let (res_sz, res_al) = ret_ir.size_and_align_with(
            &self.module.structs,
            &self.module.results,
            &self.module.enums,
        );
        let result_offset = if res_sz > 0 {
            let align = res_al.max(1);
            max_align = max_align.max(align);
            align_up(cursor, align)
        } else {
            cursor
        };
        let payload_len = align_up(result_offset.saturating_add(res_sz), 8).max(8);

        let payload_ptr = self.emit_val(
            IrType::Ptr,
            IrInstKind::StackAlloc {
                size: payload_len,
                align: max_align,
            },
            span.clone(),
        );

        let args_in = args.iter().zip(&arg_layouts).zip(&arg_vals);
        let args_in = args_in.filter_map(|((arg, (off, ir, ..)), val)| {
            val.map(|val| (*off, *ir, val, arg.span.clone()))
        });
        let kept_in = kept.iter().zip(&kept_layouts);
        let kept_in = kept_in.map(|(t, (off, ir, _))| (*off, *ir, t.val, t.span.clone()));
        for (offset, ty, val, at) in args_in.chain(kept_in) {
            let ptr = self.payload_field(payload_ptr, offset, &at);
            self.emit_void(IrInstKind::Store { ptr, val, ty }, at);
        }

        // สังเคราะห์ thunk `__vex_spawn_thunk_N(ctx: ptr) -> void`
        let thunk_id = self.module.alloc_thunk_func("__vex_spawn_thunk", span);
        {
            let mut tl = FnLowerer {
                module: self.module,
                next_val: 1,
                slots: Vec::new(),
                blocks: Vec::new(),
                cur_bb: BlockId(0),
                scopes: Vec::new(),
                cleanup_scopes: Vec::new(),
                scope_handles: Vec::new(),
                arena_handles: Vec::new(),
                arena_zero_flags: Vec::new(),
                next_region_id: 0,
                loop_stack: Vec::new(),
                temps: Vec::new(),
                ret_sema: Type::Void,
                ret_ir: IrType::Void,
                ensures: Vec::new(),
            };
            let entry = tl.new_block();
            tl.cur_bb = entry;
            let ctx_val = ValueId(0);
            let mut call_args = Vec::with_capacity(arg_layouts.len());
            for (i, (off, stored_ir, p_sema, mode, sz)) in arg_layouts.iter().enumerate() {
                let field_ptr = tl.payload_field(ctx_val, *off, span);
                let loaded = if *sz == 0 {
                    continue;
                } else if is_held(i) {
                    field_ptr
                } else {
                    tl.emit_val(
                        *stored_ir,
                        IrInstKind::Load {
                            ptr: field_ptr,
                            ty: *stored_ir,
                        },
                        span.clone(),
                    )
                };
                if *mode == ParamMode::Move && tl.owns_container(p_sema) {
                    tl.emit_live_transfer_value(loaded, p_sema, true, span);
                }
                call_args.push(loaded);
            }
            if ret_ir == IrType::Void {
                tl.emit_void(
                    IrInstKind::Call {
                        func_id: callee_id,
                        args: call_args,
                    },
                    span.clone(),
                );
            } else {
                let res = tl.emit_val(
                    ret_ir,
                    IrInstKind::Call {
                        func_id: callee_id,
                        args: call_args,
                    },
                    span.clone(),
                );
                if tl.owns_container(&sig.ret) {
                    tl.emit_live_transfer_value(res, &sig.ret, false, span);
                }
                if res_sz > 0 {
                    let res_ptr = tl.payload_field(ctx_val, result_offset, span);
                    tl.emit_void(
                        IrInstKind::Store {
                            ptr: res_ptr,
                            val: res,
                            ty: ret_ir,
                        },
                        span.clone(),
                    );
                }
            }
            for (off, ir, ty) in &kept_layouts {
                let ptr = tl.payload_field(ctx_val, *off, span);
                let load = IrInstKind::Load { ptr, ty: *ir };
                let val = tl.emit_val(*ir, load, span.clone());
                tl.emit_live_transfer_value(val, ty, true, span);
                tl.emit_drop_value(val, ty, span);
            }
            tl.terminate(IrTerminator::Ret {
                value: None,
                span: span.clone(),
            });
            let f = &mut tl.module.functions[thunk_id.0 as usize];
            f.slots = tl.slots;
            f.blocks = tl.blocks;
        }

        // ถ้าผลลัพธ์เป็น owned container ให้สร้าง `drop_thunk` สำหรับกรณีจบ `@scope` โดยไม่ได้เรียก `.join()`
        let drop_thunk_func = if self.owns_container(&sig.ret) && res_sz > 0 {
            let drop_id = self.module.alloc_thunk_func("__vex_drop_thunk", span);
            let mut dl = FnLowerer {
                module: self.module,
                next_val: 1,
                slots: Vec::new(),
                blocks: Vec::new(),
                cur_bb: BlockId(0),
                scopes: Vec::new(),
                cleanup_scopes: Vec::new(),
                scope_handles: Vec::new(),
                arena_handles: Vec::new(),
                arena_zero_flags: Vec::new(),
                next_region_id: 0,
                loop_stack: Vec::new(),
                temps: Vec::new(),
                ret_sema: Type::Void,
                ret_ir: IrType::Void,
                ensures: Vec::new(),
            };
            let entry = dl.new_block();
            dl.cur_bb = entry;
            let ctx_val = ValueId(0);
            let res_ptr = dl.payload_field(ctx_val, result_offset, span);
            let res_val = dl.emit_val(
                ret_ir,
                IrInstKind::Load {
                    ptr: res_ptr,
                    ty: ret_ir,
                },
                span.clone(),
            );
            dl.emit_live_transfer_value(res_val, &sig.ret, true, span);
            dl.emit_drop_value(res_val, &sig.ret, span);
            dl.terminate(IrTerminator::Ret {
                value: None,
                span: span.clone(),
            });
            let f = &mut dl.module.functions[drop_id.0 as usize];
            f.slots = dl.slots;
            f.blocks = dl.blocks;
            Some(drop_id)
        } else {
            None
        };

        let task_val = self.emit_val(
            IrType::Ptr,
            IrInstKind::TaskSpawn {
                scope: scope_handle,
                thunk_func: thunk_id,
                drop_thunk_func,
                payload_ptr,
                payload_len,
                result_offset,
                result_size: res_sz,
            },
            span.clone(),
        );
        Some((task_val, Type::Task(Box::new(sig.ret)), IrType::Ptr))
    }

    /// lower method call ของ `testing.T`, `SlotMap[T]`, `Vec[T]` และ `Map[K, V]`
    fn lower_slotmap_method(
        &mut self,
        base: &Expr,
        method: &str,
        args: &[CallArg],
        span: &Span,
    ) -> Option<(ValueId, Type, IrType)> {
        let (map_val, map_sema, _) = self.lower_expr(base, None)?;
        self.hold_temp(base, map_val, &map_sema);
        if let Type::Task(ref inner_sema) = map_sema
            && method == "join"
        {
            let inner_sema = (**inner_sema).clone();
            let inner_ir = self.module.sema_to_ir(&inner_sema, span)?;
            let (res_sz, res_al) = inner_ir.size_and_align_with(
                &self.module.structs,
                &self.module.results,
                &self.module.enums,
            );
            let out_buf = if res_sz > 0 {
                Some(self.emit_val(
                    IrType::Ptr,
                    IrInstKind::StackAlloc {
                        size: res_sz,
                        align: res_al.max(1),
                    },
                    span.clone(),
                ))
            } else {
                None
            };
            self.emit_void(
                IrInstKind::TaskJoin {
                    task: map_val,
                    result_ptr: out_buf,
                    result_size: res_sz,
                },
                span.clone(),
            );
            if res_sz == 0 || inner_ir == IrType::Void {
                return None;
            }
            let ptr = out_buf?;
            let val = self.emit_val(
                inner_ir,
                IrInstKind::Load { ptr, ty: inner_ir },
                span.clone(),
            );
            if self.owns_container(&inner_sema) {
                self.emit_live_transfer_value(val, &inner_sema, true, span);
            }
            return Some((val, inner_sema, inner_ir));
        }
        if map_sema == Type::CancelToken {
            return match method {
                "is_cancelled" => {
                    let val = self.emit_val(
                        IrType::Bool,
                        IrInstKind::ScopeIsCancelled { scope: map_val },
                        span.clone(),
                    );
                    Some((val, Type::Bool, IrType::Bool))
                }
                "cancel" => {
                    self.emit_void(IrInstKind::ScopeCancel { scope: map_val }, span.clone());
                    None
                }
                _ => None,
            };
        }
        if let Type::Channel(ref elem_sema) = map_sema {
            let elem_sema = (**elem_sema).clone();
            return match method {
                "close" => {
                    self.emit_void(IrInstKind::ChanClose { chan: map_val }, span.clone());
                    None
                }
                "send" => {
                    let elem_ir = self.module.sema_to_ir(&elem_sema, span)?;
                    let result_id = self.module.intern_result(IrType::Void, IrType::Str);
                    let arg_expr = &args.first()?.expr;
                    let val_opt = if elem_ir == IrType::Void {
                        None
                    } else {
                        let (v, _, _) = self.lower_expr(arg_expr, Some(&elem_sema))?;
                        Some(v)
                    };
                    self.mark_moved(arg_expr, span);
                    if let Some(v) = val_opt
                        && self.owns_container(&elem_sema)
                    {
                        self.emit_live_transfer_value(v, &elem_sema, false, span);
                    }
                    let res_val = self.emit_val(
                        IrType::Result(result_id),
                        IrInstKind::ChanSend {
                            chan: map_val,
                            val: val_opt,
                            elem_ty: elem_ir,
                            result_id,
                        },
                        span.clone(),
                    );
                    if let Some(v) = val_opt
                        && self.owns_container(&elem_sema)
                    {
                        let tag = self.emit_val(
                            IrType::U8,
                            IrInstKind::ResultTag {
                                val: res_val,
                                result_id,
                            },
                            span.clone(),
                        );
                        let is_err = self.emit_tag_eq(tag, IrType::U8, 1, span);
                        self.emit_when(is_err, span, |fl| {
                            fl.emit_live_transfer_value(v, &elem_sema, true, span);
                            fl.emit_drop_value(v, &elem_sema, span);
                        });
                    }
                    Some((
                        res_val,
                        Type::Result {
                            ok: Box::new(Type::Void),
                            err: Box::new(Type::Str),
                        },
                        IrType::Result(result_id),
                    ))
                }
                "recv" => {
                    let elem_ir = self.module.sema_to_ir(&elem_sema, span)?;
                    let result_id = self.module.intern_result(elem_ir, IrType::Str);
                    let res_val = self.emit_val(
                        IrType::Result(result_id),
                        IrInstKind::ChanRecv {
                            chan: map_val,
                            elem_ty: elem_ir,
                            result_id,
                        },
                        span.clone(),
                    );
                    if self.owns_container(&elem_sema) {
                        let tag = self.emit_val(
                            IrType::U8,
                            IrInstKind::ResultTag {
                                val: res_val,
                                result_id,
                            },
                            span.clone(),
                        );
                        let is_ok = self.emit_tag_eq(tag, IrType::U8, 0, span);
                        self.emit_when(is_ok, span, |fl| {
                            let ok_val = fl.emit_val(
                                elem_ir,
                                IrInstKind::ResultUnwrapOk {
                                    val: res_val,
                                    result_id,
                                },
                                span.clone(),
                            );
                            fl.emit_live_transfer_value(ok_val, &elem_sema, true, span);
                        });
                    }
                    Some((
                        res_val,
                        Type::Result {
                            ok: Box::new(elem_sema),
                            err: Box::new(Type::Str),
                        },
                        IrType::Result(result_id),
                    ))
                }
                _ => None,
            };
        }
        if map_sema == Type::TestingT {
            match method {
                "Fail" => {
                    let (msg, _, _) = self.lower_expr(&args.first()?.expr, Some(&Type::Str))?;
                    self.emit_void(IrInstKind::TestFail { msg }, span.clone());
                    return None;
                }
                "Assert" => {
                    let (cond, _, _) = self.lower_expr(&args.first()?.expr, Some(&Type::Bool))?;
                    let (msg, _, _) = self.lower_expr(&args.get(1)?.expr, Some(&Type::Str))?;
                    self.emit_void(IrInstKind::TestAssert { cond, msg }, span.clone());
                    return None;
                }
                "eq" => {
                    let (lhs, lhs_sema, lhs_ir) = self.lower_expr(&args.first()?.expr, None)?;
                    let (rhs, _, _) = self.lower_expr(&args.get(1)?.expr, Some(&lhs_sema))?;
                    let cond = self.lower_eq_values(lhs_ir, lhs, rhs, span);
                    let msg_id = self
                        .module
                        .intern_string("t.eq failed: values are not equal");
                    let msg = self.emit_val(
                        IrType::Str,
                        IrInstKind::ConstStr { string_id: msg_id },
                        span.clone(),
                    );
                    self.emit_void(IrInstKind::TestAssert { cond, msg }, span.clone());
                    return None;
                }
                "must" => {
                    let (res_val, res_sema, res_ir) = self.lower_expr(&args.first()?.expr, None)?;
                    let (IrType::Result(rid), Type::Result { ok, .. }) = (res_ir, res_sema) else {
                        return None;
                    };
                    self.mark_moved(&args.first()?.expr, span);
                    let tag = self.emit_val(
                        IrType::U8,
                        IrInstKind::ResultTag {
                            val: res_val,
                            result_id: rid,
                        },
                        span.clone(),
                    );
                    let zero = self.emit_val(
                        IrType::U8,
                        IrInstKind::ConstInt {
                            ty: IrType::U8,
                            bits: 0,
                        },
                        span.clone(),
                    );
                    let is_ok = self.emit_val(
                        IrType::Bool,
                        IrInstKind::Cmp {
                            op: CmpOp::Eq,
                            ty: IrType::U8,
                            lhs: tag,
                            rhs: zero,
                        },
                        span.clone(),
                    );
                    let msg_id = self.module.intern_string("t.must failed: received Err");
                    let msg = self.emit_val(
                        IrType::Str,
                        IrInstKind::ConstStr { string_id: msg_id },
                        span.clone(),
                    );
                    self.emit_void(IrInstKind::TestAssert { cond: is_ok, msg }, span.clone());
                    let ok_ir = self.module.sema_to_ir(&ok, span)?;
                    if ok_ir == IrType::Void {
                        return None;
                    }
                    let unwrapped = self.emit_val(
                        ok_ir,
                        IrInstKind::ResultUnwrapOk {
                            val: res_val,
                            result_id: rid,
                        },
                        span.clone(),
                    );
                    return Some((unwrapped, *ok, ok_ir));
                }
                _ => return None,
            }
        }
        if let Type::Vec(elem_sema) = map_sema {
            let elem_ir = self.module.sema_to_ir(&elem_sema, span)?;
            return match method {
                "append_str" => {
                    let mut parts = Vec::with_capacity(args.len());
                    for a in args {
                        parts.push(self.lower_text_value(&a.expr)?);
                    }
                    self.emit_void(
                        IrInstKind::VecAppendText {
                            vec: map_val,
                            parts,
                        },
                        span.clone(),
                    );
                    None
                }
                "push" => {
                    let (val, _, _) = self.lower_expr(&args.first()?.expr, Some(&elem_sema))?;
                    self.emit_void(
                        IrInstKind::VecPush {
                            vec: map_val,
                            val,
                            elem_ty: elem_ir,
                        },
                        span.clone(),
                    );
                    None
                }
                "len" => {
                    let n = self.emit_val(
                        IrType::Usize,
                        IrInstKind::VecLen { vec: map_val },
                        span.clone(),
                    );
                    Some((n, Type::Usize, IrType::Usize))
                }
                "pop" => {
                    let res_id = self.module.intern_result(elem_ir, IrType::Str);
                    let res_val = self.emit_val(
                        IrType::Result(res_id),
                        IrInstKind::VecPop {
                            vec: map_val,
                            result_id: res_id,
                            elem_ty: elem_ir,
                        },
                        span.clone(),
                    );
                    let res_sema = Type::Result {
                        ok: elem_sema,
                        err: Box::new(Type::Str),
                    };
                    Some((res_val, res_sema, IrType::Result(res_id)))
                }
                "get" => {
                    let (index, _, _) = self.lower_expr(&args.first()?.expr, Some(&Type::Usize))?;
                    let res_id = self.module.intern_result(elem_ir, IrType::Str);
                    let res_sema = Type::Result {
                        ok: elem_sema,
                        err: Box::new(Type::Str),
                    };
                    let res_val = self.emit_val(
                        IrType::Result(res_id),
                        IrInstKind::VecGet {
                            vec: map_val,
                            index,
                            result_id: res_id,
                            elem_ty: elem_ir,
                        },
                        span.clone(),
                    );
                    Some((res_val, res_sema, IrType::Result(res_id)))
                }
                _ => None,
            };
        }
        if let Type::Map { key, val } = map_sema {
            let key_ir = self.module.sema_to_ir(&key, span)?;
            let val_ir = self.module.sema_to_ir(&val, span)?;
            return match method {
                "insert" => {
                    let (k, _, _) = self.lower_expr(&args.first()?.expr, Some(&key))?;
                    let (v, _, _) = self.lower_expr(&args.get(1)?.expr, Some(&val))?;
                    self.emit_void(
                        IrInstKind::MapInsert {
                            map: map_val,
                            key: k,
                            val: v,
                            key_ty: key_ir,
                            val_ty: val_ir,
                        },
                        span.clone(),
                    );
                    None
                }
                "get" => {
                    let (k, _, _) = self.lower_expr(&args.first()?.expr, Some(&key))?;
                    let res_id = self.module.intern_result(val_ir, IrType::Str);
                    let res_sema = Type::Result {
                        ok: val,
                        err: Box::new(Type::Str),
                    };
                    let res_val = self.emit_val(
                        IrType::Result(res_id),
                        IrInstKind::MapGet {
                            map: map_val,
                            key: k,
                            result_id: res_id,
                            key_ty: key_ir,
                            val_ty: val_ir,
                        },
                        span.clone(),
                    );
                    Some((res_val, res_sema, IrType::Result(res_id)))
                }
                "len" => {
                    let n = self.emit_val(
                        IrType::Usize,
                        IrInstKind::MapLen { map: map_val },
                        span.clone(),
                    );
                    Some((n, Type::Usize, IrType::Usize))
                }
                _ => None,
            };
        }
        let Type::SlotMap(elem_sema) = map_sema else {
            return None;
        };
        let elem_ir = self.module.sema_to_ir(&elem_sema, span)?;
        match method {
            "Insert" => {
                let (val, _, _) = self.lower_expr(&args.first()?.expr, Some(&elem_sema))?;
                let h = self.emit_val(
                    IrType::U64,
                    IrInstKind::SlotMapInsert {
                        map: map_val,
                        val,
                        elem_ty: elem_ir,
                    },
                    span.clone(),
                );
                Some((h, Type::Handle(elem_sema), IrType::U64))
            }
            "Remove" => {
                let (h, _, _) =
                    self.lower_expr(&args.first()?.expr, Some(&Type::Handle(elem_sema)))?;
                let ok = self.emit_val(
                    IrType::Bool,
                    IrInstKind::SlotMapRemove {
                        map: map_val,
                        handle: h,
                    },
                    span.clone(),
                );
                Some((ok, Type::Bool, IrType::Bool))
            }
            "Get" => {
                let (h, _, _) =
                    self.lower_expr(&args.first()?.expr, Some(&Type::Handle(elem_sema.clone())))?;
                let rid = self.module.intern_result(elem_ir, IrType::Str);
                let res_ir = IrType::Result(rid);
                let res = self.emit_val(
                    res_ir,
                    IrInstKind::SlotMapGet {
                        map: map_val,
                        handle: h,
                        result_id: rid,
                        elem_ty: elem_ir,
                    },
                    span.clone(),
                );
                Some((
                    res,
                    Type::Result {
                        ok: elem_sema,
                        err: Box::new(Type::Str),
                    },
                    res_ir,
                ))
            }
            "Len" => {
                let len = self.emit_val(
                    IrType::Usize,
                    IrInstKind::SlotMapLen { map: map_val },
                    span.clone(),
                );
                Some((len, Type::Usize, IrType::Usize))
            }
            _ => None,
        }
    }
}

/// `Ok(...)` หรือ `Err(...)` ซึ่งห่อค่าโดยไม่สร้างเจ้าของใหม่
fn is_result_ctor(callee: &Expr) -> bool {
    matches!(&callee.kind, ExprKind::Ident(n) if matches!(n.as_str(), "Ok" | "Err"))
}

/// แปลงนิพจน์ `Expr` เป็นข้อความสั้นๆ สำหรับป้ายชื่อของ `dbg(...)`
fn format_expr_label(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::IntLit(v) => v.to_string(),
        ExprKind::UnitLit { value, unit } => {
            let mult = unit.multiplier();
            if mult > 0 && value % mult == 0 {
                format!("{}{}", value / mult, unit.as_str())
            } else {
                format!("{value}B")
            }
        }
        ExprKind::FloatLit(raw) => raw.clone(),
        ExprKind::StrLit(s) => format!("{s:?}"),
        ExprKind::ByteLit(b'"') => "'\"'".to_string(),
        ExprKind::ByteLit(b) => format!("'{}'", b.escape_ascii()),
        ExprKind::BoolLit(b) => b.to_string(),
        ExprKind::Ident(name) => name.clone(),
        ExprKind::Unary { op, operand } => {
            let prefix = match op {
                UnaryOp::Neg => "-",
                UnaryOp::Not => "!",
                UnaryOp::BitNot => "~",
                UnaryOp::Deref => "*",
                UnaryOp::AddrOf => "&",
            };
            format!("{prefix}{}", format_expr_label(operand))
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let op_str = match op {
                BinaryOp::Or => "||",
                BinaryOp::And => "&&",
                BinaryOp::Eq => "==",
                BinaryOp::Ne => "!=",
                BinaryOp::Lt => "<",
                BinaryOp::Le => "<=",
                BinaryOp::Gt => ">",
                BinaryOp::Ge => ">=",
                BinaryOp::Add => "+",
                BinaryOp::Sub => "-",
                BinaryOp::AddWrap => "+%",
                BinaryOp::SubWrap => "-%",
                BinaryOp::BitOr => "|",
                BinaryOp::BitXor => "^",
                BinaryOp::Mul => "*",
                BinaryOp::Div => "/",
                BinaryOp::Rem => "%",
                BinaryOp::MulWrap => "*%",
                BinaryOp::Shl => "<<",
                BinaryOp::Shr => ">>",
                BinaryOp::BitAnd => "&",
            };
            format!(
                "{} {op_str} {}",
                format_expr_label(lhs),
                format_expr_label(rhs)
            )
        }
        ExprKind::Call { callee, args } => {
            let arg_text = args
                .iter()
                .map(|arg| {
                    let prefix = match arg.mode {
                        ParamMode::Let => "",
                        ParamMode::Inout => "inout ",
                        ParamMode::Move => "move ",
                    };
                    format!("{prefix}{}", format_expr_label(&arg.expr))
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{}({arg_text})", format_expr_label(callee))
        }
        ExprKind::Dbg { expr: inner } => format!("dbg({})", format_expr_label(inner)),
        ExprKind::Spawn { expr: inner } => format!("spawn {}", format_expr_label(inner)),
        ExprKind::Field { base, name } => format!("{}.{name}", format_expr_label(base)),
        ExprKind::Try { expr: inner } => format!("{}?", format_expr_label(inner)),
        ExprKind::Slice { base, start, end } => {
            let bound = |e: &Option<Box<Expr>>| e.as_deref().map(format_expr_label);
            format!(
                "{}[{}:{}]",
                format_expr_label(base),
                bound(start).unwrap_or_default(),
                bound(end).unwrap_or_default()
            )
        }
        ExprKind::Index { base, index } => {
            format!("{}[{}]", format_expr_label(base), format_expr_label(index))
        }
        ExprKind::StructLit { name, .. } => format!("{name} {{ ... }}"),
        ExprKind::GenericStructLit {
            name, type_args, ..
        } => {
            let args = type_args
                .iter()
                .map(|t| format!("{t:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{name}[{args}] {{ ... }}")
        }
        ExprKind::EnumVariant {
            enum_name, variant, ..
        } => format!("{enum_name}.{variant}(...)"),
        ExprKind::PointerCast { .. } => "(*ptr)(...)".to_string(),
        ExprKind::UnsafeBlock(_) => "unsafe { ... }".to_string(),
    }
}
