//! แปลง `if`/`else` แบบ diamond ที่ไม่มีผลข้างเคียงเป็นคำสั่ง `Select` (`cmov`)
//!
//! ทำงานเฉพาะเมื่อทุกคำสั่งในทั้งสองแขนเป็นค่าบริสุทธิ์และแตะเฉพาะตัวแปร scalar ที่อยู่ใน register ได้

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::ir::{
    BinOpKind, BlockId, IrFunction, IrInst, IrInstKind, IrTerminator, IrType, SlotId, ValueId,
};

/// จำนวนคำสั่งสูงสุดรวมทั้งสองแขนที่จะแปลงเป็น `Select`
const MAX_ARM_INSTS: usize = 16;
/// จำนวนตัวแปรที่มีผลออกนอกแขนสูงสุด เพื่อไม่เพิ่มแรงกดดัน register
const MAX_LIVE_OUT_SLOTS: usize = 3;

/// คืน `true` เมื่อมีการแปลงอย่างน้อยหนึ่ง diamond
///
/// แต่ละรอบเดินผ่านทุก block ครั้งเดียว โดย [`Facts`] ถูกปรับเฉพาะส่วนที่เปลี่ยนหลังแปลงแต่ละจุด
/// รอบถัดไปมีไว้สำหรับ `if` ซ้อน ซึ่งชั้นนอกแปลงได้หลังชั้นในถูกแปลงแล้วเท่านั้น
pub(crate) fn run(func: &mut IrFunction) -> bool {
    // `simplify_cfg` รวมสายของ block ได้ทีละช่วง จึงให้ทำซ้ำได้ตามจำนวนที่แปลง
    // ไม่ทำจนสุดเสมอ เพราะ block ที่ยาวมากทำให้การพิสูจน์ขอบเขตใน backend ช้า (`BUG-057`)
    let mut rounds = 1;
    let mut any_changed = false;
    while rounds > 0 {
        for _ in 0..rounds {
            if !simplify_cfg(func) {
                break;
            }
            any_changed = true;
        }
        rounds = convert_pass(func);
        if rounds > 0 {
            compact_blocks(func);
            any_changed = true;
        }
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

/// แปลงทุก diamond ที่พบในการเดินผ่าน block หนึ่งเที่ยว คืนจำนวนที่แปลงโดยยังไม่ลบ block ที่ว่างลง
fn convert_pass(func: &mut IrFunction) -> usize {
    let mut facts = Facts::new(func);
    let mut converted = 0;
    for head_idx in 0..func.blocks.len() {
        // หลังรวม merge เข้ามา head เดิมอาจจบด้วย `if` ตัวถัดไป
        while facts.preds.get(head_idx).is_some_and(|&p| p > 0)
            && let Some(plan) = try_match_diamond(func, head_idx, &mut facts)
        {
            apply_diamond(func, plan, &mut facts);
            converted += 1;
        }
    }
    converted
}

/// จำนวนครั้งที่อ่านและเขียนตัวแปรที่อยู่ใน register ได้
#[derive(Default, Clone, Copy)]
struct SlotUses {
    /// นับทั้ง `SlotAddr` และ `Load`
    reads: usize,
    stores: usize,
}

/// ข้อมูลทั้งฟังก์ชันที่ใช้ตัดสินว่าแปลงได้หรือไม่
///
/// เก็บเป็นจำนวนนับเพื่อให้ตอบว่า "มีใช้นอกแขนไหม" ได้จากยอดรวมลบยอดในแขน โดยไม่ต้องอ่านทั้งฟังก์ชันใหม่
struct Facts {
    reg_slots: BTreeMap<ValueId, SlotId>,
    reg_slot_ids: BTreeSet<SlotId>,
    slot_types: BTreeMap<SlotId, IrType>,
    preds: Vec<usize>,
    value_uses: BTreeMap<ValueId, usize>,
    slot_uses: BTreeMap<SlotId, SlotUses>,
    head_reads: BTreeMap<usize, HeadReads>,
    next_value: u32,
}

impl Facts {
    fn new(func: &IrFunction) -> Self {
        let reg_slots = crate::register_slots(func);
        let mut facts = Self {
            reg_slot_ids: reg_slots.values().copied().collect(),
            reg_slots,
            slot_types: func.slots.iter().map(|s| (s.id, s.ty)).collect(),
            preds: count_preds(func),
            value_uses: BTreeMap::new(),
            slot_uses: BTreeMap::new(),
            head_reads: BTreeMap::new(),
            next_value: func.next_value(),
        };
        for block in &func.blocks {
            facts.add(&block.insts);
            match &block.terminator {
                Some(IrTerminator::CondBr { cond, .. }) => facts.add_use(*cond),
                Some(IrTerminator::Ret { value, .. }) => {
                    value.iter().for_each(|&val| facts.add_use(val));
                }
                Some(IrTerminator::Br { .. } | IrTerminator::Panic { .. }) | None => {}
            }
        }
        facts
    }

    fn fresh(&mut self) -> ValueId {
        let id = ValueId(self.next_value);
        self.next_value += 1;
        id
    }

    fn add_use(&mut self, val: ValueId) {
        *self.value_uses.entry(val).or_default() += 1;
    }

    fn add(&mut self, insts: &[IrInst]) {
        for inst in insts {
            inst.kind.for_each_operand(|val| self.add_use(val));
        }
        for (slot, uses) in count_slot_uses(insts, &self.reg_slots) {
            let total = self.slot_uses.entry(slot).or_default();
            total.reads += uses.reads;
            total.stores += uses.stores;
        }
    }

    fn remove(&mut self, insts: &[IrInst]) {
        for (val, uses) in count_value_uses(insts) {
            if let Some(total) = self.value_uses.get_mut(&val) {
                *total = total.saturating_sub(uses);
            }
        }
        for (slot, uses) in count_slot_uses(insts, &self.reg_slots) {
            if let Some(total) = self.slot_uses.get_mut(&slot) {
                total.reads = total.reads.saturating_sub(uses.reads);
                total.stores = total.stores.saturating_sub(uses.stores);
            }
        }
    }
}

fn count_value_uses(insts: &[IrInst]) -> BTreeMap<ValueId, usize> {
    let mut uses = BTreeMap::new();
    for inst in insts {
        inst.kind
            .for_each_operand(|val| *uses.entry(val).or_default() += 1);
    }
    uses
}

fn count_slot_uses(
    insts: &[IrInst],
    reg_slots: &BTreeMap<ValueId, SlotId>,
) -> BTreeMap<SlotId, SlotUses> {
    let mut uses: BTreeMap<SlotId, SlotUses> = BTreeMap::new();
    for inst in insts {
        match &inst.kind {
            IrInstKind::SlotAddr { slot } => uses.entry(*slot).or_default().reads += 1,
            IrInstKind::Load { ptr, .. } => {
                if let Some(&slot) = reg_slots.get(ptr) {
                    uses.entry(slot).or_default().reads += 1;
                }
            }
            IrInstKind::Store { ptr, .. } => {
                if let Some(&slot) = reg_slots.get(ptr) {
                    uses.entry(slot).or_default().stores += 1;
                }
            }
            _ => {}
        }
    }
    uses
}

/// `(is_str_byte, slice_slot, index_slot, elem_ty)` ของการอ่าน slice/str ใน `head`
type SliceReadKey = (bool, SlotId, SlotId, IrType);

/// การอ่าน slice/str ใน `head` ที่ยังใช้ค่าเดิมแทนได้ ณ ท้าย block
///
/// block ที่เป็น `head` มีแต่คำสั่งต่อท้ายเพิ่ม จึงอ่านต่อจากที่ค้างไว้ได้
/// ค่าที่โหลดจากตัวแปรใช้ได้เมื่อ `versions` ของตัวแปรนั้นยังเท่าเดิม คือยังไม่ถูกเขียนทับ
#[derive(Default)]
struct HeadReads {
    scanned: usize,
    versions: BTreeMap<SlotId, usize>,
    holds: BTreeMap<ValueId, (SlotId, usize)>,
    reads: BTreeMap<SliceReadKey, (usize, usize, ValueId)>,
}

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

fn try_match_diamond(func: &IrFunction, head_idx: usize, facts: &mut Facts) -> Option<DiamondPlan> {
    let pred_count = &facts.preds;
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

    let merge_exclusive =
        merge_idx != 0 && pred_count.get(merge_idx).copied() == Some(expected_merge_preds);

    let arm_insts = |idx: Option<usize>| idx.map_or(&[][..], |i| func.blocks[i].insts.as_slice());
    let (then_insts, else_insts) = (arm_insts(then_idx), arm_insts(else_idx));
    if !keeps_values_inside(then_insts, facts) || !keeps_values_inside(else_insts, facts) {
        return None;
    }

    let mut head_reads = facts.head_reads.remove(&head_idx).unwrap_or_default();
    if then_insts.iter().chain(else_insts).any(|i| {
        matches!(
            i.kind,
            IrInstKind::SliceIndex { .. } | IrInstKind::StrByteAt { .. }
        )
    }) {
        head_reads.scan(&head.insts, &facts.reg_slots);
    }
    let reused = match_pure_arm(then_insts, facts, &head_reads)
        .and_then(|then| Some((then, match_pure_arm(else_insts, facts, &head_reads)?)));
    facts.head_reads.insert(head_idx, head_reads);
    let (then_reused, else_reused) = reused?;

    let (then_read_before_write, then_written) = analyze_arm_slots(then_insts, &facts.reg_slots);
    let (else_read_before_write, else_written) = analyze_arm_slots(else_insts, &facts.reg_slots);

    let then_uses = count_slot_uses(then_insts, &facts.reg_slots);
    let else_uses = count_slot_uses(else_insts, &facts.reg_slots);
    let uses_outside = |slot: &SlotId| {
        let get = |uses: &BTreeMap<SlotId, SlotUses>| uses.get(slot).copied().unwrap_or_default();
        let (all, then, els) = (get(&facts.slot_uses), get(&then_uses), get(&else_uses));
        SlotUses {
            reads: all.reads.saturating_sub(then.reads + els.reads),
            stores: all.stores.saturating_sub(then.stores + els.stores),
        }
    };
    let live_out_writes: BTreeSet<SlotId> = then_written
        .union(&else_written)
        .copied()
        .filter(|slot| uses_outside(slot).reads > 0)
        .collect();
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

    if needs_old.iter().any(|slot| uses_outside(slot).stores == 0) {
        return None;
    }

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

impl HeadReads {
    fn version(&self, slot: SlotId) -> usize {
        self.versions.get(&slot).copied().unwrap_or(0)
    }

    /// ตัวแปรที่ `val` ถูกโหลดมา ถ้าตัวแปรนั้นยังไม่ถูกเขียนทับหลังจากนั้น
    fn held(&self, val: &ValueId) -> Option<SlotId> {
        let &(slot, version) = self.holds.get(val)?;
        (self.version(slot) == version).then_some(slot)
    }

    /// ผลของการอ่านแบบ `key` ที่ยังใช้แทนได้
    fn read(&self, key: &SliceReadKey) -> Option<ValueId> {
        let &(slice, index, res) = self.reads.get(key)?;
        (self.version(key.1) == slice && self.version(key.2) == index).then_some(res)
    }

    fn record(&mut self, is_str: bool, slice: &ValueId, index: &ValueId, ty: IrType, res: ValueId) {
        if let (Some(ss), Some(is)) = (self.held(slice), self.held(index)) {
            let entry = (self.version(ss), self.version(is), res);
            self.reads.insert((is_str, ss, is, ty), entry);
        }
    }

    fn scan(&mut self, insts: &[IrInst], reg_slots: &BTreeMap<ValueId, SlotId>) {
        for inst in insts.iter().skip(self.scanned) {
            match (&inst.kind, inst.result) {
                (IrInstKind::Load { ptr, .. }, Some(res)) => {
                    if let Some(&slot) = reg_slots.get(ptr) {
                        self.holds.insert(res, (slot, self.version(slot)));
                    } else {
                        self.reads.clear();
                    }
                }
                (IrInstKind::Store { ptr, .. }, _) => {
                    if let Some(&slot) = reg_slots.get(ptr) {
                        *self.versions.entry(slot).or_default() += 1;
                    } else {
                        self.reads.clear();
                    }
                }
                (
                    IrInstKind::SliceIndex {
                        slice,
                        index,
                        elem_ty,
                    },
                    Some(res),
                ) => self.record(false, slice, index, *elem_ty, res),
                (IrInstKind::StrByteAt { val, index }, Some(res)) => {
                    self.record(true, val, index, IrType::U8, res);
                }
                (
                    IrInstKind::ConstInt { .. }
                    | IrInstKind::ConstFloat { .. }
                    | IrInstKind::ConstBool(_)
                    | IrInstKind::ConstStr { .. }
                    | IrInstKind::SlotAddr { .. }
                    | IrInstKind::UnaryNeg { .. }
                    | IrInstKind::FloatUnary { .. }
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
                (IrInstKind::BinOp { op, .. }, _)
                    if !matches!(op, BinOpKind::Div | BinOpKind::Rem) => {}
                _ => self.reads.clear(),
            }
        }
        self.scanned = insts.len();
    }
}

fn match_pure_arm(
    insts: &[IrInst],
    facts: &Facts,
    head: &HeadReads,
) -> Option<BTreeMap<ValueId, ValueId>> {
    let reg_slots = &facts.reg_slots;
    let mut arm_modified: BTreeSet<SlotId> = BTreeSet::new();
    let mut arm_holds: BTreeMap<ValueId, SlotId> = BTreeMap::new();
    let mut reused: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut non_scalar_loads: BTreeSet<ValueId> = BTreeSet::new();

    for inst in insts {
        match (&inst.kind, inst.result) {
            (
                IrInstKind::ConstInt { .. }
                | IrInstKind::ConstFloat { .. }
                | IrInstKind::ConstBool(_)
                | IrInstKind::ConstStr { .. }
                | IrInstKind::UnaryNeg { .. }
                | IrInstKind::FloatUnary { .. }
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
                if !facts.reg_slot_ids.contains(slot) {
                    return None;
                }
                let ty = facts.slot_types.get(slot)?;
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
                let ss = arm_holds.get(slice).copied().or_else(|| head.held(slice))?;
                let is = arm_holds.get(index).copied().or_else(|| head.held(index))?;
                if arm_modified.contains(&ss) || arm_modified.contains(&is) {
                    return None;
                }
                let prev = head.read(&(false, ss, is, *elem_ty))?;
                reused.insert(res, prev);
            }
            (IrInstKind::StrByteAt { val, index }, Some(res)) => {
                let ss = arm_holds.get(val).copied().or_else(|| head.held(val))?;
                let is = arm_holds.get(index).copied().or_else(|| head.held(index))?;
                if arm_modified.contains(&ss) || arm_modified.contains(&is) {
                    return None;
                }
                let prev = head.read(&(true, ss, is, IrType::U8))?;
                reused.insert(res, prev);
            }
            (IrInstKind::Cmp { ty, .. }, _) if *ty != IrType::Str => {}
            (IrInstKind::BinOp { op, .. }, _) if !matches!(op, BinOpKind::Div | BinOpKind::Rem) => {
            }
            _ => return None,
        }
    }

    if !non_scalar_loads.is_empty() {
        for inst in insts {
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

/// ทุกค่าที่สร้างใน `arm` ถูกใช้ภายใน `arm` เท่านั้น
fn keeps_values_inside(arm: &[IrInst], facts: &Facts) -> bool {
    let inside = count_value_uses(arm);
    arm.iter()
        .filter_map(|inst| inst.result)
        .all(|val| facts.value_uses.get(&val).unwrap_or(&0) == inside.get(&val).unwrap_or(&0))
}

fn analyze_arm_slots(
    arm: &[IrInst],
    reg_slots: &BTreeMap<ValueId, SlotId>,
) -> (BTreeSet<SlotId>, BTreeSet<SlotId>) {
    let mut read_before_write = BTreeSet::new();
    let mut written = BTreeSet::new();
    for inst in arm {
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

fn apply_diamond(func: &mut IrFunction, plan: DiamondPlan, facts: &mut Facts) {
    // แขนทั้งสองมีทางเข้าเดียวคือ `head` จึงหายไปจากฟังก์ชันหลังแปลง
    let mut take_arm = |idx: Option<usize>| {
        idx.map_or_else(Vec::new, |i| {
            let arm = &mut func.blocks[i];
            arm.terminator = None;
            facts.preds[i] = 0;
            let insts = std::mem::take(&mut arm.insts);
            facts.remove(&insts);
            insts
        })
    };
    let then_insts = take_arm(plan.then_idx);
    let else_insts = take_arm(plan.else_idx);

    let mut added: Vec<IrInst> = Vec::new();
    let push = |insts: &mut Vec<IrInst>, result: Option<ValueId>, result_ty, kind| {
        insts.push(IrInst {
            result,
            result_ty,
            kind,
            span: plan.span.clone(),
        });
    };

    let mut then_env: BTreeMap<SlotId, ValueId> = BTreeMap::new();
    let mut else_env: BTreeMap<SlotId, ValueId> = BTreeMap::new();

    for &slot in &plan.needs_old {
        let Some(&ty) = facts.slot_types.get(&slot) else {
            continue;
        };
        let (addr, old) = (facts.fresh(), facts.fresh());
        facts.reg_slots.insert(addr, slot);
        let addr_kind = IrInstKind::SlotAddr { slot };
        push(&mut added, Some(addr), IrType::Ptr, addr_kind);
        push(
            &mut added,
            Some(old),
            ty,
            IrInstKind::Load { ptr: addr, ty },
        );
        then_env.insert(slot, old);
        else_env.insert(slot, old);
    }

    for (insts, reused, env) in [
        (then_insts, plan.then_reused, &mut then_env),
        (else_insts, plan.else_reused, &mut else_env),
    ] {
        replay_arm(insts, &facts.reg_slots, reused, env, &mut added);
    }

    for &slot in &plan.live_out_writes {
        let (Some(&ty), Some(&then_val), Some(&else_val)) = (
            facts.slot_types.get(&slot),
            then_env.get(&slot),
            else_env.get(&slot),
        ) else {
            continue;
        };
        let (sel, addr) = (facts.fresh(), facts.fresh());
        facts.reg_slots.insert(addr, slot);
        let select = IrInstKind::Select {
            ty,
            cond: plan.cond,
            then_val,
            else_val,
        };
        let store = IrInstKind::Store {
            ptr: addr,
            val: sel,
            ty,
        };
        push(&mut added, Some(sel), ty, select);
        let addr_kind = IrInstKind::SlotAddr { slot };
        push(&mut added, Some(addr), IrType::Ptr, addr_kind);
        push(&mut added, None, IrType::Void, store);
    }

    facts.add(&added);
    // `CondBr` ของ `head` หายไป
    if let Some(total) = facts.value_uses.get_mut(&plan.cond) {
        *total = total.saturating_sub(1);
    }
    func.blocks[plan.head_idx].insts.append(&mut added);

    if plan.merge_exclusive {
        let merge = &mut func.blocks[plan.merge_idx];
        let mut merge_insts = std::mem::take(&mut merge.insts);
        let merge_term = merge.terminator.take();
        facts.preds[plan.merge_idx] = 0;
        func.blocks[plan.head_idx].insts.append(&mut merge_insts);
        func.blocks[plan.head_idx].terminator = merge_term;
    } else {
        // เดิมมีสองทางเข้าจาก diamond นี้ ตอนนี้เหลือทางเดียว
        facts.preds[plan.merge_idx] = facts.preds[plan.merge_idx].saturating_sub(1);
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
