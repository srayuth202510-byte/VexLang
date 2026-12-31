//! แทนการเรียกฟังก์ชันเล็กด้วยเนื้อของมัน เพื่อตัดค่าเรียกฟังก์ชันในลูป
//!
//! ตำแหน่งในซอร์สของทุกคำสั่งคงเดิม panic จึงยังชี้บรรทัดเดิม

use std::collections::BTreeMap;

use crate::ir::{
    BlockId, FuncId, IrBlock, IrFunction, IrInst, IrInstKind, IrLocalSlot, IrTerminator, IrType,
    SlotId, ValueId,
};

/// จำนวนคำสั่ง IR สูงสุดของฟังก์ชันที่จะนำไปแทน
const MAX_CALLEE_INSTS: usize = 40;
/// จำนวนคำสั่งที่ฟังก์ชันหนึ่งโตขึ้นได้ กันโค้ดและเวลาคอมไพล์บวม
const MAX_GROWTH: usize = 2000;

/// จำนวนรอบสูงสุดที่แทนฟังก์ชัน เพื่อให้ฟังก์ชันเล็กที่เรียกฟังก์ชันเล็กอีกชั้นถูกแทนครบ
const MAX_INLINE_ROUNDS: usize = 3;

/// คืน `true` เมื่อมีการแทนอย่างน้อยหนึ่งจุด
pub(crate) fn run(functions: &mut [IrFunction]) -> bool {
    let mut any_changed = false;
    for _ in 0..MAX_INLINE_ROUNDS {
        let small: BTreeMap<FuncId, IrFunction> = functions
            .iter()
            .filter(|f| is_small_leaf(f))
            .map(|f| (f.id, f.clone()))
            .collect();
        let mut changed = false;
        for func in functions.iter_mut() {
            changed |= inline_calls(func, &small);
        }
        any_changed |= changed;
        if !changed {
            break;
        }
    }
    any_changed
}

fn size(func: &IrFunction) -> usize {
    func.blocks
        .iter()
        .map(|b| {
            b.insts
                .iter()
                .filter(|i| !matches!(i.kind, IrInstKind::SlotAddr { .. }))
                .count()
                + 1
        })
        .sum()
}

/// ฟังก์ชันที่ไม่เรียกฟังก์ชัน Vex อื่นจึงไม่มีทางเรียกตัวเองวน
fn is_small_leaf(func: &IrFunction) -> bool {
    size(func) <= MAX_CALLEE_INSTS
        && !func.blocks.iter().flat_map(|b| &b.insts).any(|inst| {
            matches!(
                inst.kind,
                IrInstKind::Call { .. }
                    | IrInstKind::ArenaEnter { .. }
                    | IrInstKind::TraceEvent { .. }
                    | IrInstKind::ScopeEnter
                    | IrInstKind::ScopeExit { .. }
                    | IrInstKind::TaskSpawn { .. }
                    | IrInstKind::TaskJoin { .. }
                    | IrInstKind::LiveTransfer { .. }
                    | IrInstKind::ScopeIsCancelled { .. }
                    | IrInstKind::ScopeCancel { .. }
                    | IrInstKind::ChanNew { .. }
                    | IrInstKind::ChanSend { .. }
                    | IrInstKind::ChanRecv { .. }
                    | IrInstKind::ChanClose { .. }
                    | IrInstKind::ChanFree { .. }
                    | IrInstKind::StackAlloc { .. }
            )
        })
}

fn inline_calls(func: &mut IrFunction, small: &BTreeMap<FuncId, IrFunction>) -> bool {
    // ตารางบรรทัดของ DWARF เก็บไฟล์เดียวต่อฟังก์ชัน จึงแทนเฉพาะฟังก์ชันจากไฟล์เดียวกัน
    let target = |inst: &IrInst| match &inst.kind {
        IrInstKind::Call { func_id, .. } => small
            .get(func_id)
            .filter(|callee| callee.span.file == func.span.file),
        _ => None,
    };
    if !func
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .any(|i| target(i).is_some())
    {
        return false;
    }

    let mut out = Rewriter {
        blocks: Vec::with_capacity(func.blocks.len()),
        slots: std::mem::take(&mut func.slots),
        next_value: func.next_value(),
    };
    // block ใหม่แทรกอยู่ตรงที่เรียก เพราะ backend ต้องเห็นนิยามก่อนจุดใช้ตามลำดับ block
    let mut starts: Vec<BlockId> = Vec::with_capacity(func.blocks.len());
    let mut ends: Vec<usize> = Vec::with_capacity(func.blocks.len());
    let mut growth = 0;
    for block in std::mem::take(&mut func.blocks) {
        starts.push(out.open_block());
        for inst in block.insts {
            match target(&inst) {
                Some(callee) if growth + size(callee) <= MAX_GROWTH => {
                    growth += size(callee);
                    out.inline(callee, inst);
                }
                _ => out.push(inst),
            }
        }
        ends.push(out.blocks.len() - 1);
        out.close_block(block.terminator);
    }
    // terminator เดิมยังอ้างเลข block ก่อนแทรก
    for end in ends {
        if let Some(term) = &mut out.blocks[end].terminator {
            retarget(term, |id| starts[id.0 as usize]);
        }
    }
    func.blocks = out.blocks;
    func.slots = out.slots;
    true
}

fn retarget(term: &mut IrTerminator, map: impl Fn(BlockId) -> BlockId) {
    match term {
        IrTerminator::Br { target, .. } => *target = map(*target),
        IrTerminator::CondBr {
            then_bb, else_bb, ..
        } => {
            *then_bb = map(*then_bb);
            *else_bb = map(*else_bb);
        }
        IrTerminator::Ret { .. } | IrTerminator::Panic { .. } => {}
    }
}

/// สร้าง block ใหม่ตามลำดับ โดย block สุดท้ายคือตัวที่กำลังเขียน
struct Rewriter {
    blocks: Vec<IrBlock>,
    slots: Vec<IrLocalSlot>,
    next_value: u32,
}

impl Rewriter {
    fn block_id(&self, ahead: usize) -> BlockId {
        BlockId((self.blocks.len() + ahead) as u32)
    }

    fn open_block(&mut self) -> BlockId {
        let id = self.block_id(0);
        self.blocks.push(IrBlock {
            id,
            insts: Vec::new(),
            terminator: None,
        });
        id
    }

    fn push(&mut self, inst: IrInst) {
        if let Some(block) = self.blocks.last_mut() {
            block.insts.push(inst);
        }
    }

    fn close_block(&mut self, term: Option<IrTerminator>) {
        if let Some(block) = self.blocks.last_mut() {
            block.terminator = term;
        }
    }

    fn value(&mut self) -> ValueId {
        let id = ValueId(self.next_value);
        self.next_value += 1;
        id
    }

    /// แทน `call` ด้วยเนื้อของ `callee` แล้วเปิด block ใหม่สำหรับคำสั่งถัดไป
    fn inline(&mut self, callee: &IrFunction, call: IrInst) {
        let IrInstKind::Call { args, .. } = call.kind else {
            return self.push(call);
        };
        // พารามิเตอร์คือค่าที่ส่งมา ส่วนค่าอื่นได้เลขใหม่
        let mut values: BTreeMap<ValueId, ValueId> =
            callee.params.iter().map(|p| p.val).zip(args).collect();
        for inst in callee.blocks.iter().flat_map(|b| &b.insts) {
            if let Some(old) = inst.result {
                let new = self.value();
                values.insert(old, new);
            }
        }
        // ค่าที่ไม่รู้จักคงเลขเดิมไว้ให้ verifier ปฏิเสธ
        let value = |old: ValueId| values.get(&old).copied().unwrap_or(old);

        let first_slot = self.slots.len() as u32;
        self.slots
            .extend(callee.slots.iter().map(|slot| IrLocalSlot {
                id: SlotId(first_slot + slot.id.0),
                ..slot.clone()
            }));
        // ทุก `return` เขียนลง slot เดียวกัน แล้วอ่านกลับหลังจุดเรียก
        let ret_slot = (callee.ret != IrType::Void).then(|| {
            let id = SlotId(self.slots.len() as u32);
            self.slots.push(IrLocalSlot {
                id,
                name: format!("{}.return", callee.name),
                ty: callee.ret,
                span: call.span.clone(),
            });
            id
        });

        let first = self.block_id(0);
        let after = self.block_id(callee.blocks.len());
        self.close_block(Some(IrTerminator::Br {
            target: first,
            span: call.span.clone(),
        }));
        for block in &callee.blocks {
            self.open_block();
            for inst in &block.insts {
                let mut inst = inst.clone();
                inst.result = inst.result.map(value);
                inst.kind.for_each_operand_mut(|val| *val = value(*val));
                if let IrInstKind::SlotAddr { slot } = &mut inst.kind {
                    slot.0 += first_slot;
                }
                self.push(inst);
            }
            let mut term = block.terminator.clone();
            match &mut term {
                Some(IrTerminator::Ret { value: ret, span }) => {
                    if let (Some(slot), Some(ret)) = (ret_slot, *ret) {
                        let ptr = self.slot_addr(slot, span);
                        self.push(IrInst {
                            result: None,
                            result_ty: IrType::Void,
                            kind: IrInstKind::Store {
                                ptr,
                                val: value(ret),
                                ty: callee.ret,
                            },
                            span: span.clone(),
                        });
                    }
                    term = Some(IrTerminator::Br {
                        target: after,
                        span: span.clone(),
                    });
                }
                Some(term) => {
                    if let IrTerminator::CondBr { cond, .. } = term {
                        *cond = value(*cond);
                    }
                    retarget(term, |id| BlockId(first.0 + id.0));
                }
                None => {}
            }
            self.close_block(term);
        }
        self.open_block();
        if let (Some(slot), Some(result)) = (ret_slot, call.result) {
            let ptr = self.slot_addr(slot, &call.span);
            self.push(IrInst {
                result: Some(result),
                result_ty: callee.ret,
                kind: IrInstKind::Load {
                    ptr,
                    ty: callee.ret,
                },
                span: call.span,
            });
        }
    }

    fn slot_addr(&mut self, slot: SlotId, span: &vex_diag::Span) -> ValueId {
        let ptr = self.value();
        self.push(IrInst {
            result: Some(ptr),
            result_ty: IrType::Ptr,
            kind: IrInstKind::SlotAddr { slot },
            span: span.clone(),
        });
        ptr
    }
}
