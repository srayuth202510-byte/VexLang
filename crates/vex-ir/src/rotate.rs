//! ย้ายการตรวจเงื่อนไขไปท้ายลูป เพื่อให้แต่ละรอบกระโดดครั้งเดียวแทนที่จะย้อนไปหัวลูปก่อน
//!
//! หัวลูปเดิมเหลือไว้ตรวจรอบแรก ลำดับและจำนวนครั้งที่คำสั่งทำงานจึงเท่าเดิมทุกอย่าง

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{BlockId, IrBlock, IrFunction, IrTerminator, ValueId};

/// จำนวนคำสั่ง IR สูงสุดของหัวลูปที่จะคัดลอก เพราะ `continue` ทุกจุดได้สำเนาของตัวเอง
const MAX_HEADER_INSTS: usize = 12;

/// คืน `true` เมื่อเปลี่ยนอย่างน้อยหนึ่งลูป
pub(crate) fn run(func: &mut IrFunction) -> bool {
    let headers: BTreeMap<BlockId, IrBlock> = back_edges(func)
        .map(|(_, header)| header)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|id| func.blocks.get(id.0 as usize))
        .filter(|block| {
            block.insts.len() <= MAX_HEADER_INSTS
                && matches!(block.terminator, Some(IrTerminator::CondBr { .. }))
                && keeps_values_inside(func, block)
        })
        .map(|block| (block.id, block.clone()))
        .collect();
    let edges: Vec<(usize, BlockId)> = back_edges(func)
        .filter(|(_, header)| headers.contains_key(header))
        .collect();

    let mut next_value = func.next_value();
    for &(end, header) in &edges {
        let mut copy = headers[&header].clone();
        let mut renamed: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        for inst in &mut copy.insts {
            inst.kind.for_each_operand_mut(|val| {
                *val = renamed.get(val).copied().unwrap_or(*val);
            });
            if let Some(result) = &mut inst.result {
                renamed.insert(*result, ValueId(next_value));
                *result = ValueId(next_value);
                next_value += 1;
            }
        }
        if let Some(IrTerminator::CondBr { cond, .. }) = &mut copy.terminator {
            *cond = renamed.get(cond).copied().unwrap_or(*cond);
        }
        func.blocks[end].insts.append(&mut copy.insts);
        func.blocks[end].terminator = copy.terminator;
    }
    !edges.is_empty()
}

/// คู่ของ block ท้ายลูปกับหัวลูปที่มันกระโดดกลับไป
fn back_edges(func: &IrFunction) -> impl Iterator<Item = (usize, BlockId)> {
    let blocks = func.blocks.iter().enumerate();
    blocks.filter_map(|(at, block)| match &block.terminator {
        Some(IrTerminator::Br { target, .. }) if target.0 as usize <= at => Some((at, *target)),
        _ => None,
    })
}

/// ค่าที่ block อื่นใช้ต้องมีนิยามเดียว จึงคัดลอกไม่ได้
fn keeps_values_inside(func: &IrFunction, header: &IrBlock) -> bool {
    let defined: BTreeSet<ValueId> = header.insts.iter().filter_map(|i| i.result).collect();
    let mut inside = true;
    for block in func.blocks.iter().filter(|b| b.id != header.id) {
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
