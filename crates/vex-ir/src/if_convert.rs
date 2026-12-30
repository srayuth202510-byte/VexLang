//! แปลง `if`/`else` แบบ diamond ที่ไม่มีผลข้างเคียงเป็นคำสั่ง `Select` (`cmov`)
//!
//! ทำงานเฉพาะเมื่อทุกคำสั่งในทั้งสองแขนเป็นค่าบริสุทธิ์และแตะเฉพาะตัวแปร scalar ที่อยู่ใน register ได้

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::ir::{
    BinOpKind, BlockId, IrBlock, IrFunction, IrInst, IrInstKind, IrTerminator, IrType, SlotId,
    ValueId,
};

/// จำนวนคำสั่งสูงสุดรวมทั้งสองแขนที่จะแปลงเป็น `Select`
const MAX_ARM_INSTS: usize = 16;
/// จำนวนตัวแปรที่มีผลออกนอกแขนสูงสุด เพื่อไม่เพิ่มแรงกดดัน register
const MAX_LIVE_OUT_SLOTS: usize = 3;

/// คืน `true` เมื่อมีการแปลงอย่างน้อยหนึ่ง diamond
pub(crate) fn run(func: &mut IrFunction) -> bool {
    let max_iters = func.blocks.len().saturating_add(1);
    let mut any_changed = false;
    for _ in 0..max_iters {
        let simplified = simplify_cfg(func);
        any_changed |= simplified;
        if !convert_one(func) {
            break;
        }
        any_changed = true;
    }
    any_changed
}

/// ลบ block ว่างที่กระโดดต่อเฉยๆ และรวม block ที่มีทางเข้าเดียวเข้ากับผู้มาก่อน
fn simplify_cfg(func: &mut IrFunction) -> bool {
    let mut changed = false;

    // 1. Thread jumps past empty `Br`-only blocks (ยกเว้น entry block 0)
    let mut redirect: BTreeMap<BlockId, BlockId> = BTreeMap::new();
    for block in &func.blocks {
        if block.id != BlockId(0)
            && block.insts.is_empty()
            && let Some(IrTerminator::Br { target, .. }) = block.terminator
            && target != block.id
        {
            redirect.insert(block.id, target);
        }
    }
    if !redirect.is_empty() {
        let resolve = |mut id: BlockId| {
            let mut steps = 0usize;
            while let Some(&next) = redirect.get(&id) {
                id = next;
                steps += 1;
                if steps > redirect.len() {
                    break;
                }
            }
            id
        };
        for block in &mut func.blocks {
            match &mut block.terminator {
                Some(IrTerminator::Br { target, .. }) => {
                    let new_t = resolve(*target);
                    if new_t != *target {
                        *target = new_t;
                        changed = true;
                    }
                }
                Some(IrTerminator::CondBr {
                    then_bb, else_bb, ..
                }) => {
                    let new_t = resolve(*then_bb);
                    let new_e = resolve(*else_bb);
                    if new_t != *then_bb {
                        *then_bb = new_t;
                        changed = true;
                    }
                    if new_e != *else_bb {
                        *else_bb = new_e;
                        changed = true;
                    }
                }
                Some(IrTerminator::Ret { .. } | IrTerminator::Panic { .. }) | None => {}
            }
        }
    }

    // 2. Collapse linear `a -> b` edges where `b` has a single predecessor
    if changed {
        compact_blocks(func);
    }
    let preds = count_preds(func);
    let mut merged = false;
    for a_idx in 0..func.blocks.len() {
        if preds.get(a_idx).copied().unwrap_or(0) == 0 {
            continue;
        }
        let Some(IrTerminator::Br { target, .. }) = func.blocks[a_idx].terminator else {
            continue;
        };
        let b_idx = target.0 as usize;
        if b_idx == a_idx || b_idx == 0 || b_idx >= func.blocks.len() {
            continue;
        }
        if preds.get(b_idx).copied() != Some(1) {
            continue;
        }
        let mut b_insts = std::mem::take(&mut func.blocks[b_idx].insts);
        let b_term = func.blocks[b_idx].terminator.take();
        func.blocks[a_idx].insts.append(&mut b_insts);
        func.blocks[a_idx].terminator = b_term;
        merged = true;
        changed = true;
    }
    if merged {
        compact_blocks(func);
    }
    changed
}

fn convert_one(func: &mut IrFunction) -> bool {
    let reg_slots = crate::register_slots(func);
    let reg_slot_ids: BTreeSet<SlotId> = reg_slots.values().copied().collect();
    let slot_types: BTreeMap<SlotId, IrType> = func.slots.iter().map(|s| (s.id, s.ty)).collect();
    let pred_count = count_preds(func);

    let Some(plan) = (0..func.blocks.len()).find_map(|head_idx| {
        if pred_count.get(head_idx).copied().unwrap_or(0) == 0 {
            return None;
        }
        try_match_diamond(
            func,
            head_idx,
            &pred_count,
            &reg_slots,
            &reg_slot_ids,
            &slot_types,
        )
    }) else {
        return false;
    };

    apply_diamond(func, plan, &reg_slots, &slot_types);
    compact_blocks(func);
    true
}

/// `(is_str_byte, slice_slot, index_slot, elem_ty)` ของการอ่าน slice/str ใน `head`
type SliceReadKey = (bool, SlotId, SlotId, IrType);

struct DiamondPlan {
    head_idx: usize,
    then_idx: Option<usize>,
    else_idx: Option<usize>,
    merge_idx: usize,
    merge_exclusive: bool,
    cond: ValueId,
    span: vex_diag::Span,
    needs_old: BTreeSet<SlotId>,
    live_out_writes: BTreeSet<SlotId>,
    then_reused: BTreeMap<ValueId, ValueId>,
    else_reused: BTreeMap<ValueId, ValueId>,
}

fn count_preds(func: &IrFunction) -> Vec<usize> {
    let mut preds = vec![0usize; func.blocks.len()];
    if let Some(entry) = preds.first_mut() {
        *entry = 1;
    }
    for block in &func.blocks {
        match &block.terminator {
            Some(IrTerminator::Br { target, .. }) => {
                if let Some(p) = preds.get_mut(target.0 as usize) {
                    *p += 1;
                }
            }
            Some(IrTerminator::CondBr {
                then_bb, else_bb, ..
            }) => {
                if let Some(p) = preds.get_mut(then_bb.0 as usize) {
                    *p += 1;
                }
                if let Some(p) = preds.get_mut(else_bb.0 as usize) {
                    *p += 1;
                }
            }
            Some(IrTerminator::Ret { .. } | IrTerminator::Panic { .. }) | None => {}
        }
    }
    preds
}

fn try_match_diamond(
    func: &IrFunction,
    head_idx: usize,
    pred_count: &[usize],
    reg_slots: &BTreeMap<ValueId, SlotId>,
    reg_slot_ids: &BTreeSet<SlotId>,
    slot_types: &BTreeMap<SlotId, IrType>,
) -> Option<DiamondPlan> {
    let head = func.blocks.get(head_idx)?;
    let Some(IrTerminator::CondBr {
        cond,
        then_bb,
        else_bb,
        span,
    }) = &head.terminator
    else {
        return None;
    };

    let (then_raw, else_raw) = (then_bb.0 as usize, else_bb.0 as usize);
    if then_raw == else_raw || then_raw == head_idx || else_raw == head_idx {
        return None;
    }
    let then_block = func.blocks.get(then_raw)?;
    let else_block = func.blocks.get(else_raw)?;

    // รองรับทั้ง diamond (`head -> then, else -> merge`) และ triangle (`head -> arm -> merge`, `head -> merge`)
    let (then_idx, else_idx, merge_idx, expected_merge_preds) =
        match (&then_block.terminator, &else_block.terminator) {
            (
                Some(IrTerminator::Br {
                    target: t_merge, ..
                }),
                Some(IrTerminator::Br {
                    target: e_merge, ..
                }),
            ) if t_merge == e_merge
                && pred_count.get(then_raw).copied() == Some(1)
                && pred_count.get(else_raw).copied() == Some(1) =>
            {
                (Some(then_raw), Some(else_raw), t_merge.0 as usize, 2)
            }
            (
                Some(IrTerminator::Br {
                    target: t_merge, ..
                }),
                _,
            ) if t_merge.0 as usize == else_raw && pred_count.get(then_raw).copied() == Some(1) => {
                (Some(then_raw), None, else_raw, 2)
            }
            (
                _,
                Some(IrTerminator::Br {
                    target: e_merge, ..
                }),
            ) if e_merge.0 as usize == then_raw && pred_count.get(else_raw).copied() == Some(1) => {
                (None, Some(else_raw), then_raw, 2)
            }
            _ => return None,
        };
    if merge_idx == head_idx
        || Some(merge_idx) == then_idx
        || Some(merge_idx) == else_idx
        || merge_idx >= func.blocks.len()
    {
        return None;
    }
    let work_insts = |idx: Option<usize>| {
        idx.and_then(|i| func.blocks.get(i)).map_or(0, |b| {
            b.insts
                .iter()
                .filter(|i| !matches!(i.kind, IrInstKind::SlotAddr { .. }))
                .count()
        })
    };
    if work_insts(then_idx) + work_insts(else_idx) > MAX_ARM_INSTS {
        return None;
    }

    let (head_holds, head_reads) = collect_head_slice_reads(head, reg_slots);

    let check_arm = |idx: Option<usize>| match idx {
        None => Some(BTreeMap::new()),
        Some(i) => {
            let block = &func.blocks[i];
            if !keeps_values_inside(func, block) {
                return None;
            }
            match_pure_arm(
                block,
                reg_slots,
                reg_slot_ids,
                slot_types,
                &head_holds,
                &head_reads,
            )
        }
    };
    let then_reused = check_arm(then_idx)?;
    let else_reused = check_arm(else_idx)?;

    let (then_read_before_write, then_written) = then_idx.map_or_else(Default::default, |i| {
        analyze_arm_slots(&func.blocks[i], reg_slots)
    });
    let (else_read_before_write, else_written) = else_idx.map_or_else(Default::default, |i| {
        analyze_arm_slots(&func.blocks[i], reg_slots)
    });

    let all_written: BTreeSet<SlotId> = then_written.union(&else_written).copied().collect();
    let live_out_writes = find_live_out_writes(func, then_idx, else_idx, &all_written, reg_slots);
    if live_out_writes.len() > MAX_LIVE_OUT_SLOTS {
        return None;
    }

    let mut needs_old: BTreeSet<SlotId> = then_read_before_write
        .union(&else_read_before_write)
        .copied()
        .collect();
    for &slot in &live_out_writes {
        if !(then_written.contains(&slot) && else_written.contains(&slot)) {
            needs_old.insert(slot);
        }
    }

    if !needs_old.is_empty() {
        let stored_outside = slots_stored_outside(func, then_idx, else_idx, reg_slots);
        if needs_old.iter().any(|s| !stored_outside.contains(s)) {
            return None;
        }
    }

    let merge_exclusive =
        merge_idx != 0 && pred_count.get(merge_idx).copied() == Some(expected_merge_preds);

    Some(DiamondPlan {
        head_idx,
        then_idx,
        else_idx,
        merge_idx,
        merge_exclusive,
        cond: *cond,
        span: span.clone(),
        needs_old,
        live_out_writes,
        then_reused,
        else_reused,
    })
}

fn collect_head_slice_reads(
    head: &IrBlock,
    reg_slots: &BTreeMap<ValueId, SlotId>,
) -> (BTreeMap<ValueId, SlotId>, BTreeMap<SliceReadKey, ValueId>) {
    let mut head_holds: BTreeMap<ValueId, SlotId> = BTreeMap::new();
    let mut head_reads: BTreeMap<SliceReadKey, ValueId> = BTreeMap::new();
    for inst in &head.insts {
        match (&inst.kind, inst.result) {
            (IrInstKind::Load { ptr, .. }, Some(res)) => {
                if let Some(&slot) = reg_slots.get(ptr) {
                    head_holds.insert(res, slot);
                } else {
                    head_reads.clear();
                }
            }
            (IrInstKind::Store { ptr, .. }, _) => {
                if let Some(&slot) = reg_slots.get(ptr) {
                    head_holds.retain(|_, held| *held != slot);
                    head_reads.retain(|k, _| k.1 != slot && k.2 != slot);
                } else {
                    head_reads.clear();
                }
            }
            (
                IrInstKind::SliceIndex {
                    slice,
                    index,
                    elem_ty,
                },
                Some(res),
            ) => {
                if let (Some(&ss), Some(&is)) = (head_holds.get(slice), head_holds.get(index)) {
                    head_reads.insert((false, ss, is, *elem_ty), res);
                }
            }
            (IrInstKind::StrByteAt { val, index }, Some(res)) => {
                if let (Some(&ss), Some(&is)) = (head_holds.get(val), head_holds.get(index)) {
                    head_reads.insert((true, ss, is, IrType::U8), res);
                }
            }
            (
                IrInstKind::ConstInt { .. }
                | IrInstKind::ConstFloat { .. }
                | IrInstKind::ConstBool(_)
                | IrInstKind::ConstStr { .. }
                | IrInstKind::SlotAddr { .. }
                | IrInstKind::UnaryNeg { .. }
                | IrInstKind::UnaryNot { .. }
                | IrInstKind::Cast { .. }
                | IrInstKind::Select { .. }
                | IrInstKind::StrLen { .. }
                | IrInstKind::StrPtr { .. }
                | IrInstKind::SliceLen { .. }
                | IrInstKind::SlicePtr { .. },
                _,
            ) => {}
            (IrInstKind::Cmp { ty, .. }, _) if *ty != IrType::Str => {}
            (IrInstKind::BinOp { op, .. }, _) if !matches!(op, BinOpKind::Div | BinOpKind::Rem) => {
            }
            _ => head_reads.clear(),
        }
    }
    (head_holds, head_reads)
}

fn match_pure_arm(
    block: &IrBlock,
    reg_slots: &BTreeMap<ValueId, SlotId>,
    reg_slot_ids: &BTreeSet<SlotId>,
    slot_types: &BTreeMap<SlotId, IrType>,
    head_holds: &BTreeMap<ValueId, SlotId>,
    head_reads: &BTreeMap<SliceReadKey, ValueId>,
) -> Option<BTreeMap<ValueId, ValueId>> {
    let mut arm_modified: BTreeSet<SlotId> = BTreeSet::new();
    let mut arm_holds: BTreeMap<ValueId, SlotId> = BTreeMap::new();
    let mut reused: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut non_scalar_loads: BTreeSet<ValueId> = BTreeSet::new();

    for inst in &block.insts {
        match (&inst.kind, inst.result) {
            (
                IrInstKind::ConstInt { .. }
                | IrInstKind::ConstFloat { .. }
                | IrInstKind::ConstBool(_)
                | IrInstKind::ConstStr { .. }
                | IrInstKind::UnaryNeg { .. }
                | IrInstKind::UnaryNot { .. }
                | IrInstKind::Cast { .. }
                | IrInstKind::Select { .. }
                | IrInstKind::StrLen { .. }
                | IrInstKind::StrPtr { .. }
                | IrInstKind::SliceLen { .. }
                | IrInstKind::SlicePtr { .. },
                _,
            ) => {}
            (IrInstKind::SlotAddr { slot }, _) => {
                if !reg_slot_ids.contains(slot) {
                    return None;
                }
                let ty = slot_types.get(slot)?;
                if !(ty.is_selectable_scalar() || matches!(ty, IrType::Slice | IrType::Str)) {
                    return None;
                }
            }
            (IrInstKind::Load { ptr, ty }, res) => {
                let &slot = reg_slots.get(ptr)?;
                if ty.is_selectable_scalar() {
                    if !arm_modified.contains(&slot)
                        && let Some(res) = res
                    {
                        arm_holds.insert(res, slot);
                    }
                } else if matches!(ty, IrType::Slice | IrType::Str) {
                    if arm_modified.contains(&slot) {
                        return None;
                    }
                    if let Some(res) = res {
                        arm_holds.insert(res, slot);
                        non_scalar_loads.insert(res);
                    }
                } else {
                    return None;
                }
            }
            (IrInstKind::Store { ptr, ty, .. }, _) => {
                let &slot = reg_slots.get(ptr)?;
                if !ty.is_selectable_scalar() {
                    return None;
                }
                arm_modified.insert(slot);
            }
            (
                IrInstKind::SliceIndex {
                    slice,
                    index,
                    elem_ty,
                },
                Some(res),
            ) => {
                let &ss = arm_holds.get(slice).or_else(|| head_holds.get(slice))?;
                let &is = arm_holds.get(index).or_else(|| head_holds.get(index))?;
                if arm_modified.contains(&ss) || arm_modified.contains(&is) {
                    return None;
                }
                let &prev = head_reads.get(&(false, ss, is, *elem_ty))?;
                reused.insert(res, prev);
            }
            (IrInstKind::StrByteAt { val, index }, Some(res)) => {
                let &ss = arm_holds.get(val).or_else(|| head_holds.get(val))?;
                let &is = arm_holds.get(index).or_else(|| head_holds.get(index))?;
                if arm_modified.contains(&ss) || arm_modified.contains(&is) {
                    return None;
                }
                let &prev = head_reads.get(&(true, ss, is, IrType::U8))?;
                reused.insert(res, prev);
            }
            (IrInstKind::Cmp { ty, .. }, _) if *ty != IrType::Str => {}
            (IrInstKind::BinOp { op, .. }, _) if !matches!(op, BinOpKind::Div | BinOpKind::Rem) => {
            }
            _ => return None,
        }
    }

    if !non_scalar_loads.is_empty() {
        for inst in &block.insts {
            if inst.result.is_some_and(|r| reused.contains_key(&r)) {
                continue;
            }
            let mut leaked = false;
            inst.kind.for_each_operand(|val| {
                leaked |= non_scalar_loads.contains(&val);
            });
            if leaked {
                return None;
            }
        }
    }
    Some(reused)
}

fn keeps_values_inside(func: &IrFunction, arm: &IrBlock) -> bool {
    let defined: BTreeSet<ValueId> = arm.insts.iter().filter_map(|i| i.result).collect();
    if defined.is_empty() {
        return true;
    }
    let mut inside = true;
    for block in func.blocks.iter().filter(|b| b.id != arm.id) {
        let mut check = |val: ValueId| inside &= !defined.contains(&val);
        for inst in &block.insts {
            inst.kind.for_each_operand(&mut check);
        }
        match &block.terminator {
            Some(IrTerminator::CondBr { cond, .. }) => check(*cond),
            Some(IrTerminator::Ret { value, .. }) => value.iter().copied().for_each(check),
            Some(IrTerminator::Br { .. } | IrTerminator::Panic { .. }) | None => {}
        }
    }
    inside
}

fn analyze_arm_slots(
    arm: &IrBlock,
    reg_slots: &BTreeMap<ValueId, SlotId>,
) -> (BTreeSet<SlotId>, BTreeSet<SlotId>) {
    let mut read_before_write = BTreeSet::new();
    let mut written = BTreeSet::new();
    for inst in &arm.insts {
        match &inst.kind {
            IrInstKind::Load { ptr, ty } => {
                if ty.is_selectable_scalar()
                    && let Some(&slot) = reg_slots.get(ptr)
                    && !written.contains(&slot)
                {
                    read_before_write.insert(slot);
                }
            }
            IrInstKind::Store { ptr, .. } => {
                if let Some(&slot) = reg_slots.get(ptr) {
                    written.insert(slot);
                }
            }
            _ => {}
        }
    }
    (read_before_write, written)
}

fn find_live_out_writes(
    func: &IrFunction,
    then_idx: Option<usize>,
    else_idx: Option<usize>,
    written: &BTreeSet<SlotId>,
    reg_slots: &BTreeMap<ValueId, SlotId>,
) -> BTreeSet<SlotId> {
    if written.is_empty() {
        return BTreeSet::new();
    }
    let mut live_out = BTreeSet::new();
    for (idx, block) in func.blocks.iter().enumerate() {
        if Some(idx) == then_idx || Some(idx) == else_idx {
            continue;
        }
        for inst in &block.insts {
            match &inst.kind {
                IrInstKind::SlotAddr { slot } if written.contains(slot) => {
                    live_out.insert(*slot);
                }
                IrInstKind::Load { ptr, .. } => {
                    if let Some(slot) = reg_slots.get(ptr)
                        && written.contains(slot)
                    {
                        live_out.insert(*slot);
                    }
                }
                _ => {}
            }
        }
    }
    live_out
}

fn slots_stored_outside(
    func: &IrFunction,
    then_idx: Option<usize>,
    else_idx: Option<usize>,
    reg_slots: &BTreeMap<ValueId, SlotId>,
) -> BTreeSet<SlotId> {
    let mut stored = BTreeSet::new();
    for (idx, block) in func.blocks.iter().enumerate() {
        if Some(idx) == then_idx || Some(idx) == else_idx {
            continue;
        }
        for inst in &block.insts {
            if let IrInstKind::Store { ptr, .. } = &inst.kind
                && let Some(&slot) = reg_slots.get(ptr)
            {
                stored.insert(slot);
            }
        }
    }
    stored
}

fn apply_diamond(
    func: &mut IrFunction,
    plan: DiamondPlan,
    reg_slots: &BTreeMap<ValueId, SlotId>,
    slot_types: &BTreeMap<SlotId, IrType>,
) {
    let mut next_value = func.next_value();
    let mut fresh = || {
        let id = ValueId(next_value);
        next_value += 1;
        id
    };

    let then_insts = plan
        .then_idx
        .map_or_else(Vec::new, |i| func.blocks[i].insts.clone());
    let else_insts = plan
        .else_idx
        .map_or_else(Vec::new, |i| func.blocks[i].insts.clone());
    let head_insts = &mut func.blocks[plan.head_idx].insts;

    let mut then_env: BTreeMap<SlotId, ValueId> = BTreeMap::new();
    let mut else_env: BTreeMap<SlotId, ValueId> = BTreeMap::new();

    for &slot in &plan.needs_old {
        let Some(&ty) = slot_types.get(&slot) else {
            continue;
        };
        let addr = fresh();
        head_insts.push(IrInst {
            result: Some(addr),
            result_ty: IrType::Ptr,
            kind: IrInstKind::SlotAddr { slot },
            span: plan.span.clone(),
        });
        let old = fresh();
        head_insts.push(IrInst {
            result: Some(old),
            result_ty: ty,
            kind: IrInstKind::Load { ptr: addr, ty },
            span: plan.span.clone(),
        });
        then_env.insert(slot, old);
        else_env.insert(slot, old);
    }

    replay_arm(
        then_insts,
        reg_slots,
        plan.then_reused,
        &mut then_env,
        head_insts,
    );
    replay_arm(
        else_insts,
        reg_slots,
        plan.else_reused,
        &mut else_env,
        head_insts,
    );

    for &slot in &plan.live_out_writes {
        let (Some(&ty), Some(&then_val), Some(&else_val)) = (
            slot_types.get(&slot),
            then_env.get(&slot),
            else_env.get(&slot),
        ) else {
            continue;
        };
        let sel = fresh();
        head_insts.push(IrInst {
            result: Some(sel),
            result_ty: ty,
            kind: IrInstKind::Select {
                ty,
                cond: plan.cond,
                then_val,
                else_val,
            },
            span: plan.span.clone(),
        });
        let addr = fresh();
        head_insts.push(IrInst {
            result: Some(addr),
            result_ty: IrType::Ptr,
            kind: IrInstKind::SlotAddr { slot },
            span: plan.span.clone(),
        });
        head_insts.push(IrInst {
            result: None,
            result_ty: IrType::Void,
            kind: IrInstKind::Store {
                ptr: addr,
                val: sel,
                ty,
            },
            span: plan.span.clone(),
        });
    }

    if plan.merge_exclusive {
        let mut merge_insts = std::mem::take(&mut func.blocks[plan.merge_idx].insts);
        let merge_term = func.blocks[plan.merge_idx].terminator.take();
        func.blocks[plan.head_idx].insts.append(&mut merge_insts);
        func.blocks[plan.head_idx].terminator = merge_term;
    } else {
        func.blocks[plan.head_idx].terminator = Some(IrTerminator::Br {
            target: BlockId(plan.merge_idx as u32),
            span: plan.span,
        });
    }
}

fn replay_arm(
    arm_insts: Vec<IrInst>,
    reg_slots: &BTreeMap<ValueId, SlotId>,
    mut val_map: BTreeMap<ValueId, ValueId>,
    env: &mut BTreeMap<SlotId, ValueId>,
    out: &mut Vec<IrInst>,
) {
    for mut inst in arm_insts {
        if inst.result.is_some_and(|r| val_map.contains_key(&r)) {
            continue;
        }
        match &inst.kind {
            IrInstKind::SlotAddr { .. } => continue,
            IrInstKind::Load { ptr, ty } => {
                if ty.is_selectable_scalar()
                    && let Some(slot) = reg_slots.get(ptr)
                    && let Some(&mapped) = env.get(slot)
                    && let Some(res) = inst.result
                {
                    val_map.insert(res, mapped);
                }
                continue;
            }
            IrInstKind::Store { ptr, val, .. } => {
                if let Some(slot) = reg_slots.get(ptr) {
                    let mapped_val = val_map.get(val).copied().unwrap_or(*val);
                    env.insert(*slot, mapped_val);
                }
                continue;
            }
            _ => {}
        }
        inst.kind.for_each_operand_mut(|val| {
            *val = val_map.get(val).copied().unwrap_or(*val);
        });
        out.push(inst);
    }
}

fn compact_blocks(func: &mut IrFunction) {
    if func.blocks.is_empty() {
        return;
    }
    let mut reachable = vec![false; func.blocks.len()];
    let mut queue = VecDeque::new();
    reachable[0] = true;
    queue.push_back(0usize);
    while let Some(idx) = queue.pop_front() {
        let Some(block) = func.blocks.get(idx) else {
            continue;
        };
        let targets: [Option<BlockId>; 2] = match &block.terminator {
            Some(IrTerminator::Br { target, .. }) => [Some(*target), None],
            Some(IrTerminator::CondBr {
                then_bb, else_bb, ..
            }) => [Some(*then_bb), Some(*else_bb)],
            Some(IrTerminator::Ret { .. } | IrTerminator::Panic { .. }) | None => [None, None],
        };
        for target in targets.into_iter().flatten() {
            let t_idx = target.0 as usize;
            if t_idx < reachable.len() && !reachable[t_idx] {
                reachable[t_idx] = true;
                queue.push_back(t_idx);
            }
        }
    }

    let mut remap: BTreeMap<BlockId, BlockId> = BTreeMap::new();
    let mut kept = Vec::new();
    for (old_idx, block) in std::mem::take(&mut func.blocks).into_iter().enumerate() {
        if reachable[old_idx] {
            let new_id = BlockId(kept.len() as u32);
            remap.insert(block.id, new_id);
            kept.push(block);
        }
    }
    for (idx, block) in kept.iter_mut().enumerate() {
        block.id = BlockId(idx as u32);
        match &mut block.terminator {
            Some(IrTerminator::Br { target, .. }) => {
                if let Some(&new_t) = remap.get(target) {
                    *target = new_t;
                }
            }
            Some(IrTerminator::CondBr {
                then_bb, else_bb, ..
            }) => {
                if let Some(&new_t) = remap.get(then_bb) {
                    *then_bb = new_t;
                }
                if let Some(&new_e) = remap.get(else_bb) {
                    *else_bb = new_e;
                }
            }
            Some(IrTerminator::Ret { .. } | IrTerminator::Panic { .. }) | None => {}
        }
    }
    func.blocks = kept;
}
