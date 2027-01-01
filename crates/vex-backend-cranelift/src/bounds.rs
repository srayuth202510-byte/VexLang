//! หา bounds check ที่พิสูจน์ได้ว่าผ่านแน่ เพื่อไม่ต้องตรวจซ้ำในลูป
//!
//! ตามเฉพาะตัวแปรที่ไม่มีใครถือที่อยู่ ค่าอื่นรู้เท่าที่อยู่ใน block เดียวกัน สิ่งที่ไม่แน่ใจต้องตรวจตามเดิม

use std::collections::{BTreeMap, BTreeSet};

use vex_ir::{
    BinOpKind, BlockId, CmpOp, IrBlock, IrFunction, IrInstKind, IrTerminator, IrType, SlotId,
    ValueId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    /// สิ่งที่ตัวแปรเก็บอยู่ตอนนี้
    Slot(SlotId),
    Value(ValueId),
}

/// จำนวนคู่ `a <= b` ที่จำได้ก่อนเลิกสืบต่อผ่านตัวแปรอื่น
///
/// ตัวแปรที่เท่ากันและยังใช้อยู่พร้อมกัน `n` ตัวมี `n * n` คู่ เกินนี้แล้วตรวจขอบเขตตามเดิมคุ้มกว่า
const MAX_ORDER_PAIRS: usize = 4096;

/// สิ่งที่รู้แน่ ณ จุดหนึ่งของโปรแกรม; ตัวหลังของคู่ใน `below`/`is_len`/`plus_one` คือ slice หรือ `str`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Facts {
    /// จำนวนน้อยกว่าความยาว
    below: BTreeSet<(Key, Key)>,
    /// จำนวนเท่ากับความยาว
    is_len: BTreeSet<(Key, Key)>,
    /// จำนวนน้อยกว่าหรือเท่ากับความยาว (`x <= slice.len`)
    le_len: BTreeSet<(Key, Key)>,
    /// `slice.len == n +% 1` (ยังไม่รู้ว่า `n + 1` ไม่ล้น จนกว่า `min_len[slice] >= 1`)
    plus_one: BTreeSet<(Key, Key)>,
    /// `a < b` (unsigned `usize`)
    lt: BTreeSet<(Key, Key)>,
    /// `a <= b` (unsigned `usize`)
    le: BTreeSet<(Key, Key)>,
    /// `x < u64::MAX` จึงบวก 1 แล้วไม่ล้น
    not_max: BTreeSet<Key>,
    /// ความยาวอย่างน้อยเท่านี้
    min_len: BTreeMap<Key, u64>,
    /// ค่า `usize` อย่างน้อยเท่านี้ (เก็บเฉพาะค่า >= 1)
    min_val: BTreeMap<Key, u64>,
    /// ค่า `usize` น้อยกว่าขอบบนนี้อย่างเคร่งครัด (`x < bound`)
    upper: BTreeMap<Key, u64>,
}

impl Facts {
    fn retain(&mut self, keep: impl Fn(Key) -> bool) {
        self.below.retain(|(a, b)| keep(*a) && keep(*b));
        self.is_len.retain(|(a, b)| keep(*a) && keep(*b));
        self.le_len.retain(|(a, b)| keep(*a) && keep(*b));
        self.plus_one.retain(|(a, b)| keep(*a) && keep(*b));
        self.lt.retain(|(a, b)| keep(*a) && keep(*b));
        self.le.retain(|(a, b)| keep(*a) && keep(*b));
        self.not_max.retain(|k| keep(*k));
        self.min_len.retain(|k, _| keep(*k));
        self.min_val.retain(|k, _| keep(*k));
        self.upper.retain(|k, _| keep(*k));
    }

    fn has_order_room(&self) -> bool {
        self.le.len().max(self.lt.len()) < MAX_ORDER_PAIRS
    }

    /// `to` มีค่าเท่ากับ `from` แล้ว
    fn copy(&mut self, from: Key, to: Key) {
        let room = self.has_order_room();
        let order = [&mut self.lt, &mut self.le].into_iter().filter(|_| room);
        for pairs in [
            &mut self.below,
            &mut self.is_len,
            &mut self.le_len,
            &mut self.plus_one,
        ]
        .into_iter()
        .chain(order)
        {
            let copied: Vec<(Key, Key)> = pairs
                .iter()
                .filter(|(a, b)| *a == from || *b == from)
                .map(|&(a, b)| if a == from { (to, b) } else { (a, to) })
                .collect();
            pairs.extend(copied);
        }
        if self.not_max.contains(&from) {
            self.not_max.insert(to);
        }
        if let Some(&min) = self.min_len.get(&from) {
            self.min_len.insert(to, min);
        }
        if let Some(&min) = self.min_val.get(&from) {
            self.min_val.insert(to, min);
        }
        if let Some(&up) = self.upper.get(&from) {
            self.upper.insert(to, up);
        }
    }

    /// ทิ้ง `dead` ที่ไม่มีใครใช้ต่อ โดยส่งต่อสิ่งที่ `needed` รู้ผ่าน `dead` ไว้ก่อน
    fn forget(&mut self, dead: Key, needed: impl Fn(Key) -> bool) {
        // `true` คือน้อยกว่าอย่างเคร่งครัด
        let mut smaller: BTreeMap<Key, bool> = BTreeMap::new();
        let mut bigger: BTreeMap<Key, bool> = BTreeMap::new();
        for (pairs, strict) in [(&self.le, false), (&self.lt, true)] {
            for &(a, b) in pairs {
                if b == dead && a != dead && needed(a) {
                    smaller.insert(a, strict);
                } else if a == dead && b != dead && needed(b) {
                    bigger.insert(b, strict);
                }
            }
        }
        let slices = |pairs: &BTreeSet<(Key, Key)>| -> Vec<Key> {
            let of_dead = pairs.iter().filter(|(n, s)| *n == dead && *s != dead);
            of_dead.map(|&(_, s)| s).filter(|s| needed(*s)).collect()
        };
        let below = slices(&self.below);
        let mut within = slices(&self.le_len);
        within.extend(slices(&self.is_len));
        let room = self.has_order_room();
        for (&a, &a_strict) in &smaller {
            for (&b, &b_strict) in bigger.iter().filter(|(b, _)| room && **b != a) {
                self.le.insert((a, b));
                if a_strict || b_strict {
                    self.lt.insert((a, b));
                }
            }
            self.below.extend(below.iter().map(|&s| (a, s)));
            self.le_len.extend(within.iter().map(|&s| (a, s)));
            if a_strict {
                self.below.extend(within.iter().map(|&s| (a, s)));
            }
        }
        self.retain(|key| key != dead);
    }

    fn at_least_len(&mut self, slice: Key, len: u64) {
        if len == 0 {
            return;
        }
        let min = self.min_len.entry(slice).or_default();
        *min = len.max(*min);
        if *min >= 1 {
            let ready: Vec<Key> = self
                .plus_one
                .iter()
                .filter(|(_, s)| *s == slice)
                .map(|&(n, _)| n)
                .collect();
            for n in ready {
                self.below.insert((n, slice));
                if self.not_max.insert(n) {
                    self.propagate_not_max(n);
                }
            }
        }
    }

    fn propagate_not_max(&mut self, val: Key) {
        let ready: Vec<Key> = self
            .plus_one
            .iter()
            .filter(|(n, _)| *n == val)
            .map(|&(_, s)| s)
            .collect();
        for s in ready {
            self.below.insert((val, s));
            let min = self.min_len.entry(s).or_default();
            *min = (*min).max(1);
        }
    }

    fn mark_not_max(&mut self, val: Key) {
        if self.not_max.insert(val) {
            self.propagate_not_max(val);
        }
    }

    fn add_plus_one(&mut self, n: Key, slice: Key) {
        self.plus_one.insert((n, slice));
        if self.min_len.get(&slice).is_some_and(|&m| m >= 1) || self.is_not_max(n) {
            self.below.insert((n, slice));
            let min = self.min_len.entry(slice).or_default();
            *min = (*min).max(1);
            self.mark_not_max(n);
        }
    }

    fn at_least_val(&mut self, val: Key, bound: u64) {
        if bound == 0 {
            return;
        }
        let min = self.min_val.entry(val).or_default();
        *min = bound.max(*min);
        // ถ้าเป็นความยาวของ slice ให้ดัน `min_len` เพื่อปลด `plus_one` ด้วย
        let slices: Vec<Key> = self
            .is_len
            .iter()
            .filter(|(n, _)| *n == val)
            .map(|&(_, s)| s)
            .collect();
        for s in slices {
            self.at_least_len(s, bound);
        }
    }

    fn below_const(&mut self, val: Key, bound: u64) {
        self.mark_not_max(val);
        let entry = self.upper.entry(val).or_insert(bound);
        *entry = bound.min(*entry);
    }

    fn is_not_max(&self, val: Key) -> bool {
        self.not_max.contains(&val) || self.upper.contains_key(&val)
    }

    fn is_nonzero(&self, val: Key) -> bool {
        self.min_val.get(&val).is_some_and(|&m| m >= 1)
    }

    fn is_le(&self, a: Key, b: Key) -> bool {
        a == b || self.le.contains(&(a, b)) || self.lt.contains(&(a, b))
    }

    fn slices_with_len(&self, len: Key) -> Vec<Key> {
        self.is_len
            .iter()
            .filter(|(n, _)| *n == len)
            .map(|&(_, s)| s)
            .collect()
    }

    /// slice ที่ `x <= b` โดยที่ `b` เป็นหรือ `<=` ความยาวของ slice
    fn slices_bounded_by(&self, x: Key) -> Vec<Key> {
        let mut out: Vec<Key> = self
            .is_len
            .iter()
            .chain(self.le_len.iter())
            .filter(|(len, _)| self.is_le(x, *len))
            .map(|&(_, s)| s)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn is_below_slice(&self, x: Key, slice: Key) -> bool {
        if self.below.contains(&(x, slice)) {
            return true;
        }
        if let Some(&up) = self.upper.get(&x)
            && self.min_len.get(&slice).is_some_and(|&len| up <= len)
        {
            return true;
        }
        if self
            .below
            .iter()
            .any(|&(y, s)| s == slice && self.is_le(x, y))
        {
            return true;
        }
        if self.min_len.get(&slice).is_some_and(|&len| len >= 1)
            && self
                .plus_one
                .iter()
                .any(|&(n, s)| s == slice && self.is_le(x, n))
        {
            return true;
        }
        false
    }

    fn mark_below(&mut self, small: Key, slice: Key) {
        self.below.insert((small, slice));
        self.le_len.insert((small, slice));
        self.mark_not_max(small);
        self.at_least_len(slice, 1);
    }

    /// เก็บเฉพาะสิ่งที่จริงทั้งสองทาง
    fn meet(&mut self, other: &Self) {
        self.below.retain(|pair| other.below.contains(pair));
        self.is_len.retain(|pair| other.is_len.contains(pair));
        self.le_len.retain(|pair| other.le_len.contains(pair));
        self.plus_one.retain(|pair| other.plus_one.contains(pair));
        self.lt.retain(|pair| other.lt.contains(pair));
        self.le.retain(|pair| other.le.contains(pair));
        self.not_max.retain(|k| other.not_max.contains(k));
        self.min_len.retain(|key, min| {
            other.min_len.get(key).is_some_and(|other| {
                *min = (*min).min(*other);
                true
            })
        });
        self.min_val.retain(|key, min| {
            other.min_val.get(key).is_some_and(|other| {
                *min = (*min).min(*other);
                true
            })
        });
        self.upper.retain(|key, up| {
            other.upper.get(key).is_some_and(|other| {
                *up = (*up).max(*other);
                true
            })
        });
    }
}

/// คืนตำแหน่ง (block, ลำดับคำสั่ง) ของการอ้างสมาชิกที่ไม่ต้องตรวจขอบเขต
///
/// `slots` คือที่อยู่ของตัวแปรที่ไม่มีใครถือที่อยู่ ซึ่งเปลี่ยนได้ด้วย `Store` เท่านั้น
pub(crate) fn proven_checks(
    func: &IrFunction,
    slots: &BTreeMap<ValueId, SlotId>,
) -> BTreeSet<(BlockId, usize)> {
    let consts = func.blocks.iter().flat_map(|b| &b.insts);
    let consts = consts
        .filter_map(|inst| match (&inst.kind, inst.result) {
            (IrInstKind::ConstInt { ty, bits }, Some(val)) if *ty == IrType::Usize => {
                Some((val, *bits))
            }
            _ => None,
        })
        .collect();
    let live = live_slots(func, slots);
    let ends = func.blocks.iter().map(|b| Ends::new(b, slots, &live));
    let mut walk = Walk {
        slots,
        ends: ends.collect(),
        usizes: func
            .slots
            .iter()
            .filter(|s| s.ty == IrType::Usize)
            .map(|s| s.id)
            .collect(),
        consts,
        holds: BTreeMap::new(),
        val_plus_one: BTreeMap::new(),
        val_diff: BTreeMap::new(),
        val_shrunk_diff: BTreeMap::new(),
        facts: Facts::default(),
        proven: Vec::new(),
    };

    // `None` คือยังไม่มีทางไหนมาถึง
    let mut entry: Vec<Option<Facts>> = vec![None; func.blocks.len()];
    let mut work: BTreeSet<usize> = BTreeSet::new();
    if let Some(first) = entry.first_mut() {
        *first = Some(Facts::default());
        work.insert(0);
    }
    while let Some(at) = work.pop_first() {
        let Some(facts) = entry[at].clone() else {
            continue;
        };
        let block = &func.blocks[at];
        walk.block(block, facts);
        for (target, facts) in walk.exits(block, &live) {
            let known = &mut entry[target.0 as usize];
            let mut met = known.clone().unwrap_or_else(|| facts.clone());
            met.meet(&facts);
            if known.as_ref() != Some(&met) {
                *known = Some(met);
                work.insert(target.0 as usize);
            }
        }
    }

    // สิ่งที่รู้ระหว่างทางอาจถูกถอนภายหลัง จึงเชื่อเฉพาะรอบสุดท้าย
    let mut proven = BTreeSet::new();
    for (block, facts) in func.blocks.iter().zip(entry) {
        if let Some(facts) = facts {
            walk.block(block, facts);
            proven.extend(walk.proven.iter().map(|&at| (block.id, at)));
        }
    }
    proven
}

/// ตัวแปรที่ยังมีคนอ่านต่อ ณ ต้นของแต่ละ block
///
/// การแทนฟังก์ชันเล็กเพิ่มตัวแปรชั่วคราวจำนวนมาก ถ้าจำเรื่องของตัวที่เลิกใช้แล้วไว้
/// คู่ที่เท่ากันจะเพิ่มเป็นกำลังสองและถูกคัดลอกทุก block (`BUG-057`)
fn live_slots(func: &IrFunction, slots: &BTreeMap<ValueId, SlotId>) -> Vec<BTreeSet<SlotId>> {
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); func.blocks.len()];
    for (at, block) in func.blocks.iter().enumerate() {
        match &block.terminator {
            Some(IrTerminator::Br { target, .. }) => preds[target.0 as usize].push(at),
            Some(IrTerminator::CondBr {
                then_bb, else_bb, ..
            }) => {
                preds[then_bb.0 as usize].push(at);
                preds[else_bb.0 as usize].push(at);
            }
            Some(IrTerminator::Ret { .. } | IrTerminator::Panic { .. }) | None => {}
        }
    }
    let mut live: Vec<BTreeSet<SlotId>> = vec![BTreeSet::new(); func.blocks.len()];
    let mut live_out = live.clone();
    let mut work: BTreeSet<usize> = (0..func.blocks.len()).collect();
    while let Some(at) = work.pop_last() {
        let mut now = live_out[at].clone();
        for inst in func.blocks[at].insts.iter().rev() {
            match &inst.kind {
                IrInstKind::Load { ptr, .. } => now.extend(slots.get(ptr)),
                IrInstKind::Store { ptr, .. } => {
                    if let Some(slot) = slots.get(ptr) {
                        now.remove(slot);
                    }
                }
                _ => {}
            }
        }
        if now != live[at] {
            for &pred in &preds[at] {
                live_out[pred].extend(&now);
                work.insert(pred);
            }
            live[at] = now;
        }
    }
    live
}

/// จุดที่ค่าและตัวแปรใน block หนึ่งถูกใช้เป็นครั้งสุดท้าย
///
/// ใช้ทิ้งเรื่องของตัวแปรที่เลิกใช้แล้วระหว่าง block ไม่เช่นนั้นการคัดลอกตัวแปรต่อกันยาว
/// จะเพิ่มคู่ที่เท่ากันเป็นกำลังสอง (`BUG-059`)
struct Ends {
    /// ค่าที่ใช้คำนวณค่าอื่นนับว่าใช้อยู่จนค่านั้นเลิกใช้ เพราะ [`Walk`] สืบย้อนไปหาตัวตั้งต้น
    values: BTreeMap<ValueId, usize>,
    /// ตัวแปรที่เลิกใช้หลังคำสั่งลำดับนั้น จนกว่าจะเก็บค่าใหม่
    slots: BTreeMap<usize, Vec<SlotId>>,
    /// ค่าที่เลิกใช้หลังคำสั่งลำดับนั้น; `true` คือค่าที่อ่านจากตัวแปร
    dead: BTreeMap<usize, Vec<(ValueId, bool)>>,
}

impl Ends {
    fn new(block: &IrBlock, addrs: &BTreeMap<ValueId, SlotId>, live: &[BTreeSet<SlotId>]) -> Self {
        // ตัวแปรที่จะถูกอ่านต่อ กับจุดสุดท้ายที่ใช้
        let mut reads: BTreeMap<SlotId, usize> = BTreeMap::new();
        let mut leave = |target: &BlockId| {
            reads.extend(live[target.0 as usize].iter().map(|&s| (s, usize::MAX)));
        };
        let mut values: BTreeMap<ValueId, usize> = BTreeMap::new();
        match &block.terminator {
            Some(IrTerminator::Br { target, .. }) => leave(target),
            Some(IrTerminator::CondBr {
                cond,
                then_bb,
                else_bb,
                ..
            }) => {
                leave(then_bb);
                leave(else_bb);
                values.insert(*cond, usize::MAX);
            }
            Some(IrTerminator::Ret { .. } | IrTerminator::Panic { .. }) | None => {}
        }

        let mut slots: BTreeMap<usize, Vec<SlotId>> = BTreeMap::new();
        let mut dead: BTreeMap<usize, Vec<(ValueId, bool)>> = BTreeMap::new();
        // การเก็บค่าใหม่ทิ้งเรื่องของค่าเก่าอยู่แล้ว ถ้าทิ้งซ้ำหลังจากนั้นจะเสียเรื่องของค่าใหม่
        let mut stored: BTreeMap<SlotId, usize> = BTreeMap::new();
        let mut end_slot = |slot: SlotId, last: usize, next: Option<usize>| {
            if next.is_none_or(|next| last < next) {
                slots.entry(last).or_default().push(slot);
            }
        };
        for (at, inst) in block.insts.iter().enumerate().rev() {
            // ไล่จากท้าย block จึงเห็นการใช้ค่านี้ครบแล้ว
            if let Some(val) = inst.result
                && may_have_facts(&inst.kind)
            {
                let last = values.get(&val).copied().unwrap_or(at);
                let loaded = matches!(inst.kind, IrInstKind::Load { .. });
                dead.entry(last).or_default().push((val, loaded));
            }
            let end = match &inst.kind {
                IrInstKind::BinOp { .. } | IrInstKind::Cmp { .. } => {
                    let result = inst.result.and_then(|val| values.get(&val));
                    result.copied().unwrap_or(at).max(at)
                }
                _ => at,
            };
            inst.kind.for_each_operand(|val| {
                let last = values.entry(val).or_insert(end);
                *last = end.max(*last);
            });
            match &inst.kind {
                IrInstKind::Load { ptr, .. } => {
                    if let Some(&slot) = addrs.get(ptr) {
                        let used = inst.result.and_then(|val| values.get(&val));
                        let used = used.copied().unwrap_or(at);
                        let last = reads.entry(slot).or_insert(used);
                        *last = used.max(*last);
                    }
                }
                IrInstKind::Store { ptr, val, .. } => {
                    if let Some(&slot) = addrs.get(ptr) {
                        // ค่าที่เพิ่งเก็บถูกเรียกด้วยชื่อตัวแปรนี้ต่อจากจุดนี้
                        let used = values.get(val).copied().unwrap_or(at);
                        let last = reads.remove(&slot).unwrap_or(at).max(used);
                        end_slot(slot, last, stored.insert(slot, at));
                    }
                }
                _ => {}
            }
        }
        // ช่วงแรกของตัวแปรที่ถือค่ามาจากก่อน block
        for (slot, last) in reads {
            end_slot(slot, last, stored.get(&slot).copied());
        }
        Self {
            values,
            slots,
            dead,
        }
    }
}

/// `false` คือผลของคำสั่งนี้ไม่ใช่ทั้งจำนวน `usize` และ slice แน่ๆ
fn may_have_facts(kind: &IrInstKind) -> bool {
    match kind {
        IrInstKind::Cmp { .. } => false,
        IrInstKind::ConstInt { ty, .. } | IrInstKind::BinOp { ty, .. } => *ty == IrType::Usize,
        _ => true,
    }
}

struct Walk<'a> {
    slots: &'a BTreeMap<ValueId, SlotId>,
    /// เรียงตามลำดับ block
    ends: Vec<Ends>,
    /// ตัวแปรชนิด `usize` ซึ่งเป็นชนิดเดียวที่ใช้เป็น index ได้
    usizes: BTreeSet<SlotId>,
    consts: BTreeMap<ValueId, u64>,
    /// ตัวแปรที่ยังเก็บค่านี้อยู่
    holds: BTreeMap<ValueId, SlotId>,
    /// ค่า `x +% 1` ภายใน block ปัจจุบัน
    val_plus_one: BTreeMap<ValueId, Key>,
    /// ค่า `hi - lo` ภายใน block ปัจจุบันเมื่อรู้ว่า `lo < hi`
    val_diff: BTreeMap<ValueId, (Key, Key)>,
    /// ค่า `(hi - lo) / k` (`k >= 2`) หรือ `(hi - lo) >> k` (`1 <= k < 64`) เมื่อรู้ว่า `lo < hi`
    val_shrunk_diff: BTreeMap<ValueId, (Key, Key)>,
    facts: Facts,
    proven: Vec<usize>,
}

impl Walk<'_> {
    fn key(&self, val: ValueId) -> Key {
        self.holds
            .get(&val)
            .map_or(Key::Value(val), |slot| Key::Slot(*slot))
    }

    fn seed_const(&mut self, key: Key, bits: u64) {
        if bits >= 1 {
            self.facts.at_least_val(key, bits);
        }
        if bits < u64::MAX {
            self.facts.below_const(key, bits + 1);
        }
    }

    fn block(&mut self, block: &IrBlock, facts: Facts) {
        self.holds.clear();
        self.val_plus_one.clear();
        self.val_diff.clear();
        self.val_shrunk_diff.clear();
        self.proven.clear();
        self.facts = facts;
        for (at, inst) in block.insts.iter().enumerate() {
            match (&inst.kind, inst.result) {
                (IrInstKind::ConstInt { ty, bits }, Some(val)) if *ty == IrType::Usize => {
                    self.seed_const(Key::Value(val), *bits);
                }
                (IrInstKind::Load { ptr, .. }, Some(val)) => {
                    if let Some(slot) = self.slots.get(ptr) {
                        self.holds.insert(val, *slot);
                    }
                }
                (IrInstKind::Store { ptr, val, .. }, _) => {
                    if let Some(slot) = self.slots.get(ptr) {
                        self.store(*slot, *val);
                    }
                }
                (
                    IrInstKind::Select {
                        ty,
                        then_val,
                        else_val,
                        ..
                    },
                    Some(val),
                ) if *ty == IrType::Usize => {
                    let (t, e, res) = (self.key(*then_val), self.key(*else_val), Key::Value(val));
                    let le_slices: Vec<Key> = self
                        .facts
                        .le_len
                        .iter()
                        .filter(|(k, s)| *k == t && self.facts.le_len.contains(&(e, *s)))
                        .map(|&(_, s)| s)
                        .collect();
                    for s in le_slices {
                        self.facts.le_len.insert((res, s));
                    }
                    let below_slices: Vec<Key> = self
                        .facts
                        .below
                        .iter()
                        .filter(|(k, s)| *k == t && self.facts.below.contains(&(e, *s)))
                        .map(|&(_, s)| s)
                        .collect();
                    for s in below_slices {
                        self.facts.mark_below(res, s);
                    }
                    if self.facts.is_not_max(t) && self.facts.is_not_max(e) {
                        self.facts.mark_not_max(res);
                    }
                }
                (IrInstKind::Cast { from, to, .. }, Some(val)) if *to == IrType::Usize => {
                    let bound = match from {
                        IrType::Bool => Some(2),
                        IrType::U8 => Some(256),
                        IrType::U16 => Some(65_536),
                        IrType::U32 => Some(1u64 << 32),
                        _ => None,
                    };
                    if let Some(bound) = bound {
                        self.facts.below_const(Key::Value(val), bound);
                    }
                }
                (
                    IrInstKind::BinOp {
                        op: BinOpKind::BitAnd,
                        ty,
                        lhs,
                        rhs,
                        ..
                    },
                    Some(val),
                ) if *ty == IrType::Usize => {
                    let mask = self.consts.get(lhs).or_else(|| self.consts.get(rhs));
                    if let Some(&m) = mask
                        && m < u64::MAX
                    {
                        self.facts.below_const(Key::Value(val), m + 1);
                    }
                }
                (
                    IrInstKind::BinOp {
                        op: BinOpKind::Rem,
                        ty,
                        rhs,
                        ..
                    },
                    Some(val),
                ) if *ty == IrType::Usize => {
                    let res = Key::Value(val);
                    if let Some(&k) = self.consts.get(rhs)
                        && k > 0
                    {
                        self.facts.below_const(res, k);
                    }
                    let rhs_key = self.key(*rhs);
                    for slice in self.facts.slices_with_len(rhs_key) {
                        self.facts.mark_below(res, slice);
                    }
                }
                (
                    IrInstKind::BinOp {
                        op: BinOpKind::Div,
                        ty,
                        lhs,
                        rhs,
                        ..
                    },
                    Some(val),
                ) if *ty == IrType::Usize => {
                    let x = self.key(*lhs);
                    let res = Key::Value(val);
                    self.propagate_shrunk(x, res);
                    if let Some(&k) = self.consts.get(rhs)
                        && k >= 2
                    {
                        if let Some(&pair) = self.val_diff.get(lhs) {
                            self.val_shrunk_diff.insert(val, pair);
                        }
                        self.propagate_strictly_shrunk(x, res);
                    }
                }
                (
                    IrInstKind::BinOp {
                        op: BinOpKind::Shr,
                        ty,
                        lhs,
                        rhs,
                        ..
                    },
                    Some(val),
                ) if *ty == IrType::Usize => {
                    let x = self.key(*lhs);
                    let res = Key::Value(val);
                    self.propagate_shrunk(x, res);
                    if let Some(&k) = self.consts.get(rhs)
                        && (1..64).contains(&k)
                    {
                        if let Some(&pair) = self.val_diff.get(lhs) {
                            self.val_shrunk_diff.insert(val, pair);
                        }
                        self.propagate_strictly_shrunk(x, res);
                    }
                }
                (
                    IrInstKind::BinOp {
                        op: BinOpKind::Add,
                        ty,
                        lhs,
                        rhs,
                        ..
                    },
                    Some(val),
                ) if *ty == IrType::Usize => {
                    let res = Key::Value(val);
                    let base = if self.consts.get(rhs) == Some(&1) {
                        Some(self.key(*lhs))
                    } else if self.consts.get(lhs) == Some(&1) {
                        Some(self.key(*rhs))
                    } else {
                        None
                    };
                    if let Some(x) = base {
                        self.val_plus_one.insert(val, x);
                        if self.facts.is_not_max(x) {
                            let min = self
                                .facts
                                .min_val
                                .get(&x)
                                .copied()
                                .unwrap_or(0)
                                .saturating_add(1);
                            self.facts.at_least_val(res, min);
                            self.facts.lt.insert((x, res));
                            self.facts.le.insert((x, res));
                            let lower: Vec<Key> = self
                                .facts
                                .le
                                .iter()
                                .filter(|(_, b)| *b == x)
                                .map(|&(a, _)| a)
                                .chain(
                                    self.facts
                                        .lt
                                        .iter()
                                        .filter(|(_, b)| *b == x)
                                        .map(|&(a, _)| a),
                                )
                                .collect();
                            for c in lower {
                                self.facts.le.insert((c, res));
                            }
                        }
                    } else {
                        // `lo + (hi - lo) / k` (`k >= 2`, `lo < hi`) => `lo <= mid < hi` ไม่ล้น
                        let mid = self
                            .val_shrunk_diff
                            .get(rhs)
                            .filter(|(lo, _)| *lo == self.key(*lhs))
                            .or_else(|| {
                                self.val_shrunk_diff
                                    .get(lhs)
                                    .filter(|(lo, _)| *lo == self.key(*rhs))
                            })
                            .copied();
                        if let Some((lo, hi)) = mid {
                            self.facts.lt.insert((res, hi));
                            self.facts.le.insert((res, hi));
                            self.facts.le.insert((lo, res));
                            self.facts.mark_not_max(res);
                            let below_slices: Vec<Key> = self
                                .facts
                                .below
                                .iter()
                                .filter(|(k, _)| *k == hi)
                                .map(|&(_, s)| s)
                                .collect();
                            for s in below_slices {
                                self.facts.mark_below(res, s);
                            }
                            for s in self.facts.slices_bounded_by(hi) {
                                self.facts.mark_below(res, s);
                            }
                        }
                    }
                }
                (
                    IrInstKind::BinOp {
                        op: BinOpKind::Sub,
                        ty,
                        lhs,
                        rhs,
                        ..
                    },
                    Some(val),
                ) if *ty == IrType::Usize => {
                    let x = self.key(*lhs);
                    let res = Key::Value(val);
                    if self.consts.get(rhs) == Some(&1) {
                        if self.facts.is_nonzero(x) {
                            self.facts.mark_not_max(res);
                            self.facts.lt.insert((res, x));
                            self.facts.le.insert((res, x));
                            let below_slices: Vec<Key> = self
                                .facts
                                .below
                                .iter()
                                .filter(|(k, _)| *k == x)
                                .map(|&(_, s)| s)
                                .collect();
                            for s in below_slices {
                                self.facts.mark_below(res, s);
                            }
                            for s in self.facts.slices_bounded_by(x) {
                                self.facts.mark_below(res, s);
                            }
                        }
                        for s in self.facts.slices_with_len(x) {
                            if self.facts.min_len.get(&s).is_some_and(|&m| m >= 1) {
                                self.facts.mark_below(res, s);
                            }
                        }
                    } else {
                        let y = self.key(*rhs);
                        if self.facts.lt.contains(&(y, x)) {
                            self.val_diff.insert(val, (y, x));
                            self.facts.at_least_val(res, 1);
                        }
                        if self.facts.is_le(y, x) {
                            self.facts.le.insert((res, x));
                            let below_slices: Vec<Key> = self
                                .facts
                                .below
                                .iter()
                                .filter(|(k, _)| *k == x)
                                .map(|&(_, s)| s)
                                .collect();
                            for s in below_slices {
                                self.facts.mark_below(res, s);
                            }
                            if self.facts.is_nonzero(y) {
                                for s in self.facts.slices_bounded_by(x) {
                                    self.facts.mark_below(res, s);
                                }
                            }
                        }
                    }
                }
                (IrInstKind::SliceLen { val } | IrInstKind::StrLen { val }, Some(len)) => {
                    let slice = self.key(*val);
                    let len_key = Key::Value(len);
                    self.facts.is_len.insert((len_key, slice));
                    self.facts.le_len.insert((len_key, slice));
                    if let Some(&min) = self.facts.min_len.get(&slice) {
                        self.facts.at_least_val(len_key, min);
                    }
                }
                (IrInstKind::ArenaAlloc { len, .. }, Some(val)) => {
                    let slice = Key::Value(val);
                    match self.consts.get(len) {
                        Some(&len) => self.facts.at_least_len(slice, len),
                        None => {
                            let len_key = self.key(*len);
                            self.facts.is_len.insert((len_key, slice));
                            self.facts.le_len.insert((len_key, slice));
                            if let Some(&n) = self.val_plus_one.get(len) {
                                self.facts.add_plus_one(n, slice);
                            }
                        }
                    }
                }
                (
                    IrInstKind::SliceIndex { slice, index, .. }
                    | IrInstKind::SliceIndexAddr { slice, index, .. }
                    | IrInstKind::SliceIndexStore { slice, index, .. }
                    | IrInstKind::StrByteAt { val: slice, index },
                    _,
                ) => {
                    let known = self.check(*slice, *index);
                    self.proven.extend(known.then_some(at));
                }
                _ => {}
            }
            self.forget_ended(block.id, at);
        }
    }

    /// ทิ้งตัวแปรและค่าที่คำสั่งลำดับ `at` ใช้เป็นครั้งสุดท้าย
    fn forget_ended(&mut self, block: BlockId, at: usize) {
        let Some(ends) = self.ends.get(block.0 as usize) else {
            return;
        };
        let needed = |key| match key {
            Key::Slot(_) => true,
            Key::Value(val) => ends.values.get(&val).is_some_and(|&last| last > at),
        };
        for &slot in ends.slots.get(&at).into_iter().flatten() {
            self.facts.forget(Key::Slot(slot), needed);
        }
        for &(val, loaded) in ends.dead.get(&at).into_iter().flatten() {
            let held = self.holds.remove(&val).is_some();
            self.val_plus_one.remove(&val);
            self.val_diff.remove(&val);
            self.val_shrunk_diff.remove(&val);
            // ค่าที่อ่านมาและตัวแปรยังไม่เปลี่ยน ถูกจำด้วยชื่อตัวแปรมาตลอด
            if !(loaded && held) {
                self.facts.forget(Key::Value(val), needed);
            }
        }
    }

    /// `res <= x` เช่น `x / rhs` หรือ `x >> rhs`
    fn propagate_shrunk(&mut self, x: Key, res: Key) {
        self.facts.le.insert((res, x));
        if self.facts.is_not_max(x) {
            self.facts.mark_not_max(res);
        }
        if let Some(&u) = self.facts.upper.get(&x) {
            self.facts.below_const(res, u);
        }
        let below_slices: Vec<Key> = self
            .facts
            .below
            .iter()
            .filter(|(k, _)| *k == x)
            .map(|&(_, s)| s)
            .collect();
        for s in below_slices {
            self.facts.mark_below(res, s);
        }
    }

    /// `res < x` เมื่อ `x > 0` และหารด้วยค่าคงที่ `>= 2` หรือ shift ขวา `1..64`
    fn propagate_strictly_shrunk(&mut self, x: Key, res: Key) {
        if self.facts.is_nonzero(x) {
            self.facts.lt.insert((res, x));
            self.facts.mark_not_max(res);
            for s in self.facts.slices_bounded_by(x) {
                self.facts.mark_below(res, s);
            }
        }
    }

    fn store(&mut self, slot: SlotId, val: ValueId) {
        let (from, to) = (self.key(val), Key::Slot(slot));
        if from == to {
            return;
        }
        self.facts.retain(|key| key != to);
        self.holds.retain(|_, held| *held != slot);
        self.val_plus_one.retain(|_, base| *base != to);
        self.val_diff.retain(|_, (lo, hi)| *lo != to && *hi != to);
        self.val_shrunk_diff
            .retain(|_, (lo, hi)| *lo != to && *hi != to);
        self.facts.copy(from, to);
        if matches!(from, Key::Slot(_)) && self.usizes.contains(&slot) {
            self.facts.le.insert((from, to));
            self.facts.le.insert((to, from));
        }
        self.holds.entry(val).or_insert(slot);
    }

    /// คืน `true` เมื่อรู้อยู่แล้วว่าผ่าน; หลังจุดนี้รู้แน่ว่าผ่านเสมอ เพราะถ้าไม่ผ่านจะ panic ไปแล้ว
    fn check(&mut self, slice: ValueId, index: ValueId) -> bool {
        let slice = self.key(slice);
        if let Some(&index) = self.consts.get(&index) {
            let known = self
                .facts
                .min_len
                .get(&slice)
                .is_some_and(|len| index < *len);
            self.facts.at_least_len(slice, index.saturating_add(1));
            return known;
        }
        let index = self.key(index);
        let known = self.facts.is_below_slice(index, slice);
        self.facts.mark_below(index, slice);
        known
    }

    /// สิ่งที่รู้เมื่อออกไปแต่ละทาง; ค่าที่ไม่ได้อยู่ในตัวแปรและตัวแปรที่เลิกใช้แล้วไม่ข้าม block
    fn exits(&self, block: &IrBlock, live: &[BTreeSet<SlotId>]) -> Vec<(BlockId, Facts)> {
        let leave = |target: BlockId, mut facts: Facts| {
            let live = &live[target.0 as usize];
            facts.retain(|key| matches!(key, Key::Slot(slot) if live.contains(&slot)));
            (target, facts)
        };
        match &block.terminator {
            Some(IrTerminator::Br { target, .. }) => vec![leave(*target, self.facts.clone())],
            Some(IrTerminator::CondBr {
                cond,
                then_bb,
                else_bb,
                ..
            }) => {
                let mut then_facts = self.facts.clone();
                let mut else_facts = self.facts.clone();
                let mut take_then = true;
                let mut take_else = true;
                let cmp = block.insts.iter().find(|inst| inst.result == Some(*cond));
                if let Some(IrInstKind::Cmp { op, ty, lhs, rhs }) = cmp.map(|inst| &inst.kind)
                    && *ty == IrType::Usize
                {
                    let lc = self.consts.get(lhs).copied();
                    let rc = self.consts.get(rhs).copied();
                    if let (Some(l), Some(r)) = (lc, rc) {
                        let res = match op {
                            CmpOp::Eq => l == r,
                            CmpOp::Ne => l != r,
                            CmpOp::Lt => l < r,
                            CmpOp::Le => l <= r,
                            CmpOp::Gt => l > r,
                            CmpOp::Ge => l >= r,
                        };
                        take_then = res;
                        take_else = !res;
                    } else if (matches!(op, CmpOp::Lt) && rc == Some(0))
                        || (matches!(op, CmpOp::Gt) && lc == Some(0))
                    {
                        take_then = false;
                    } else if (matches!(op, CmpOp::Le) && lc == Some(0))
                        || (matches!(op, CmpOp::Ge) && rc == Some(0))
                    {
                        take_else = false;
                    }

                    let (lk, rk) = (self.key(*lhs), self.key(*rhs));
                    if take_then {
                        apply_cmp(&mut then_facts, *op, lk, lc, rk, rc);
                    }
                    if take_else {
                        let inv = match op {
                            CmpOp::Eq => CmpOp::Ne,
                            CmpOp::Ne => CmpOp::Eq,
                            CmpOp::Lt => CmpOp::Ge,
                            CmpOp::Le => CmpOp::Gt,
                            CmpOp::Gt => CmpOp::Le,
                            CmpOp::Ge => CmpOp::Lt,
                        };
                        apply_cmp(&mut else_facts, inv, lk, lc, rk, rc);
                    }
                }
                let mut out = Vec::with_capacity(2);
                if take_then {
                    out.push(leave(*then_bb, then_facts));
                }
                if take_else {
                    out.push(leave(*else_bb, else_facts));
                }
                out
            }
            Some(IrTerminator::Ret { .. } | IrTerminator::Panic { .. }) | None => Vec::new(),
        }
    }
}

fn apply_cmp(
    facts: &mut Facts,
    op: CmpOp,
    lhs: Key,
    lhs_const: Option<u64>,
    rhs: Key,
    rhs_const: Option<u64>,
) {
    match op {
        CmpOp::Lt => apply_lt(facts, lhs, rhs, rhs_const),
        CmpOp::Gt => apply_lt(facts, rhs, lhs, lhs_const),
        CmpOp::Le => apply_le(facts, lhs, rhs, rhs_const),
        CmpOp::Ge => apply_le(facts, rhs, lhs, lhs_const),
        CmpOp::Eq => {
            facts.le.insert((lhs, rhs));
            facts.le.insert((rhs, lhs));
            if let Some(c) = rhs_const {
                if c >= 1 {
                    facts.at_least_val(lhs, c);
                }
                if c < u64::MAX {
                    facts.below_const(lhs, c + 1);
                }
            }
            if let Some(c) = lhs_const {
                if c >= 1 {
                    facts.at_least_val(rhs, c);
                }
                if c < u64::MAX {
                    facts.below_const(rhs, c + 1);
                }
            }
        }
        CmpOp::Ne => {
            if rhs_const == Some(0) {
                facts.at_least_val(lhs, 1);
            }
            if lhs_const == Some(0) {
                facts.at_least_val(rhs, 1);
            }
        }
    }
}

fn apply_lt(facts: &mut Facts, small: Key, big: Key, big_const: Option<u64>) {
    facts.lt.insert((small, big));
    facts.le.insert((small, big));
    facts.mark_not_max(small);
    let min = facts
        .min_val
        .get(&small)
        .copied()
        .unwrap_or(0)
        .saturating_add(1);
    facts.at_least_val(big, min);
    if let Some(k) = big_const {
        facts.below_const(small, k);
    }
    for slice in facts.slices_with_len(big) {
        facts.mark_below(small, slice);
    }
    let below_slices: Vec<Key> = facts
        .below
        .iter()
        .filter(|(k, _)| *k == big)
        .map(|&(_, s)| s)
        .collect();
    for slice in below_slices {
        facts.mark_below(small, slice);
    }
}

fn apply_le(facts: &mut Facts, small: Key, big: Key, big_const: Option<u64>) {
    facts.le.insert((small, big));
    if let Some(k) = big_const
        && k < u64::MAX
    {
        facts.below_const(small, k + 1);
    }
    if facts.is_not_max(big) {
        facts.mark_not_max(small);
    }
    let below_slices: Vec<Key> = facts
        .below
        .iter()
        .filter(|(k, _)| *k == big)
        .map(|&(_, s)| s)
        .collect();
    for slice in below_slices {
        facts.mark_below(small, slice);
    }
    let plus_one_slices: Vec<Key> = facts
        .plus_one
        .iter()
        .filter(|(n, s)| *n == big && facts.min_len.get(s).is_some_and(|&m| m >= 1))
        .map(|&(_, s)| s)
        .collect();
    for slice in plus_one_slices {
        facts.mark_not_max(big);
        facts.mark_below(small, slice);
    }
}

#[cfg(test)]
mod tests {
    use vex_ir::lower;
    use vex_lexer::tokenize;
    use vex_parser::parse;
    use vex_sema::{CheckOptions, check_with_options};

    use super::*;

    /// บรรทัดใน `body` ที่ยังต้องตรวจ (บรรทัดแรกคือ 1)
    fn checked_lines(body: &str) -> Vec<u32> {
        let src = format!(
            "package main\nfunc touch(inout a []i64) {{ a[0] = 1 }}\nfunc set(inout i usize) {{ i = 9 }}\nfunc f(p []i64, q []i64, n usize) i64 {{\n{body}\nreturn 0\n}}\nfunc main() i32 {{ return 0 }}\n"
        );
        let ast = parse("t.vex", &tokenize("t.vex", &src).unwrap()).unwrap();
        let ir = lower(check_with_options(ast, CheckOptions::release()).unwrap()).unwrap();
        let func = ir.functions().iter().find(|f| f.name == "f").unwrap();
        let proven = proven_checks(func, &vex_ir::register_slots(func));
        let mut lines = Vec::new();
        for block in &func.blocks {
            for (at, inst) in block.insts.iter().enumerate() {
                let access = matches!(
                    inst.kind,
                    IrInstKind::SliceIndex { .. }
                        | IrInstKind::SliceIndexAddr { .. }
                        | IrInstKind::SliceIndexStore { .. }
                        | IrInstKind::StrByteAt { .. }
                );
                if access && !proven.contains(&(block.id, at)) {
                    lines.push(inst.span.line - 4);
                }
            }
        }
        lines.sort_unstable();
        lines
    }

    #[test]
    fn drops_checks_that_already_passed() {
        let cases: [(&str, &[u32]); 17] = [
            ("var i usize = n\np[i] = 1\np[i] = 2", &[2]),
            ("p[3] = 1\np[2] = 1\np[4] = 1", &[1, 3]),
            ("for var i usize = 0; i < p.len; i += 1 {\np[i] = 1\n}", &[]),
            (
                "m := p.len\nfor var i usize = 0; i < m; i += 1 {\np[i] = 1\n}",
                &[],
            ),
            ("if n >= p.len { return 0 }\np[n] = 1", &[]),
            ("if p.len > n {\np[n] = 1\n} else {\np[n] = 1\n}", &[4]),
            (
                "@arena(1KB) {\nvar a []i64 = arena_alloc(4)\na[3] = 1\na[4] = 1\n}",
                &[4],
            ),
            (
                "var a []i64 = p\na[n] = 1\nvar b []i64 = a\nj := n\nb[j] = 1",
                &[2],
            ),
            // u8 -> usize (< 256) เข้า slice ขนาด 256
            (
                "@arena(4KB) {\nvar last []i64 = arena_alloc(256)\nvar b u8 = u8(n)\nlast[usize(b)] = 1\n}",
                &[],
            ),
            // bitwise mask และ modulo ด้วย len
            (
                "@arena(4KB) {\nvar last []i64 = arena_alloc(256)\nlast[n & 255] = 1\n}",
                &[],
            ),
            ("if p.len > 0 {\np[n % p.len] = 1\n}", &[]),
            // two-pointer (Trapping Rain Water)
            (
                "if p.len == 0 { return 0 }\nvar l usize = 0\nvar r usize = p.len - 1\nfor l < r {\n_ = p[l] + p[r]\nif l < 3 { l += 1 } else { r -= 1 }\n}",
                &[],
            ),
            // Coin Change: arena_alloc(amount + 1) + dp[0] + dp[a - c]
            (
                "@arena(4KB) {\nvar dp []i64 = arena_alloc(n + 1)\ndp[0] = 0\nc := usize(q[0])\nfor var a usize = c; a <= n; a += 1 {\ndp[a] = dp[a - c] + 1\n}\n}",
                &[3, 4],
            ),
            // Edit Distance: prev/cur swap และ j - 1; หลังจบ `j <= n` รู้ว่า `n < j` จึง `n < usize::MAX`
            // ทำให้ `cur[0]` และทุกการเข้าถึงในลูปในไม่ต้องตรวจ เหลือเฉพาะ `prev[j]` รอบแรก
            (
                "@arena(4KB) {\nvar prev []i64 = arena_alloc(n + 1)\nvar cur []i64 = arena_alloc(n + 1)\nfor var j usize = 0; j <= n; j += 1 {\nprev[j] = i64(j)\n}\nfor var i usize = 1; i <= p.len; i += 1 {\ncur[0] = i64(i)\nfor var j usize = 1; j <= n; j += 1 {\ncur[j] = prev[j - 1] + prev[j] + cur[j - 1]\n}\ntmp := prev\nprev = cur\ncur = tmp\n}\n}",
                &[5],
            ),
            // Counting Bits: `dp[i / 2]` ในลูป `1..=n`
            (
                "@arena(4KB) {\nvar dp []i64 = arena_alloc(n + 1)\ndp[0] = 0\nfor var i usize = 1; i <= n; i += 1 {\ndp[i] = dp[i / 2] + 1\n}\n}",
                &[3],
            ),
            // Counting Bits แบบ shift: `dp[i >> 1]` ในลูป `1..=n`
            (
                "@arena(4KB) {\nvar dp []i64 = arena_alloc(n + 1)\ndp[0] = 0\nfor var i usize = 1; i <= n; i += 1 {\ndp[i] = dp[i >> 1] + 1\n}\n}",
                &[3],
            ),
            // Binary Search: `mid = lo + (hi - lo) / 2` เมื่อ `lo < hi <= p.len`
            (
                "var lo usize = 0\nvar hi usize = p.len\nfor lo < hi {\nmid := lo + (hi - lo) / 2\nif p[mid] < 5 { lo = mid + 1 } else { hi = mid }\n}",
                &[],
            ),
        ];
        for (body, lines) in cases {
            assert_eq!(checked_lines(body), lines, "{body}");
        }
    }

    /// ตัวแปรกลางที่เลิกใช้แล้วต้องไม่ทำให้เสียสิ่งที่พิสูจน์ได้ผ่านมัน
    #[test]
    fn keeps_what_was_learned_through_dead_variables() {
        let cases: [(&str, &[u32]); 4] = [
            ("j := n\np[j] = 1\np[n] = 1", &[2]),
            (
                "j := n\nk := j\np[k] = 1\nvar z usize = 1\nz = 2\np[n] = 1",
                &[3],
            ),
            (
                "if n == 0 { return 0 }\nj := n\nk := j - 1\np[j] = 1\nvar z usize = 1\nz = 2\np[k] = 1",
                &[4],
            ),
            ("m := p.len\nk := m\nif n >= k { return 0 }\np[n] = 1", &[]),
        ];
        for (body, lines) in cases {
            assert_eq!(checked_lines(body), lines, "{body}");
        }
    }

    /// ค่าชั่วคราวที่เลิกใช้แล้วต้องไม่ทำให้เสียสิ่งที่พิสูจน์ได้ผ่านมัน
    #[test]
    fn keeps_what_was_learned_through_dead_values() {
        let cases: [(&str, &[u32]); 4] = [
            ("j := n % p.len\nk := j / 2\np[j] = 1\np[k] = 1", &[]),
            ("if n >= p.len { return 0 }\nk := n / 2 / 2\np[k] = 1", &[]),
            ("j := n / 2\nk := j / 2\np[n] = 1\np[j] = 1\np[k] = 1", &[3]),
            (
                "var j usize = n % p.len\nk := j\nj = 7\np[k] = 1\np[j] = 1",
                &[5],
            ),
        ];
        for (body, lines) in cases {
            assert_eq!(checked_lines(body), lines, "{body}");
        }
    }

    /// ค่าชั่วคราวใน block ยาวต้องไม่สะสมจนทุกคำสั่งช้าลงเรื่อยๆ (`BUG-066`)
    #[test]
    fn long_block_of_temporaries_is_checked_quickly() {
        let lines = |i| format!("t{i} := j\ns += p[t{i}]\nj = (t{i} + 1) % p.len\n");
        let body: String = (0..1600).map(lines).collect();
        let start = std::time::Instant::now();
        let checked = checked_lines(&format!("var s i64 = 0\nvar j usize = n\n{body}"));
        let took = start.elapsed();
        assert_eq!(checked, [4]);
        assert!(took.as_secs() < 5, "{took:?}");
    }

    /// ค่าใหม่ของตัวแปรที่เคยเลิกใช้ต้องไม่ได้สิ่งที่รู้จากค่าเก่า
    #[test]
    fn reused_variable_does_not_keep_old_facts() {
        let cases: [(&str, &[u32]); 3] = [
            ("var j usize = n\np[j] = 1\nj = q.len\np[j] = 1", &[2, 4]),
            (
                "var j usize = n\np[j] = 1\nk := j\nj = k + 1\np[j] = 1",
                &[2, 5],
            ),
            (
                "var a []i64 = p\na[n] = 1\na = q\nvar z usize = n\na[z] = 1",
                &[2, 5],
            ),
        ];
        for (body, lines) in cases {
            assert_eq!(checked_lines(body), lines, "{body}");
        }
    }

    #[test]
    fn keeps_checks_that_might_fail() {
        let cases: [(&str, &[u32]); 20] = [
            ("var i usize = n\np[i] = 1\ni += 1\np[i] = 1", &[2, 4]),
            ("var a []i64 = p\na[n] = 1\na = q\na[n] = 1", &[2, 4]),
            ("p[n] = 1\nq[n] = 1", &[1, 2]),
            (
                "for var i usize = 0; i <= p.len; i += 1 {\np[i] = 1\n}",
                &[2],
            ),
            (
                "for var i usize = 0; i < q.len; i += 1 {\np[i] = 1\n}",
                &[2],
            ),
            (
                "for var i usize = 0; i < p.len; i += 1 {\ni += 1\np[i] = 1\n}",
                &[3],
            ),
            // รู้เพียงทางเดียวที่มาถึง
            ("if n > 5 {\np[n] = 1\n}\np[n] = 1", &[2, 4]),
            // รอบที่สองมาถึงด้วยค่าใหม่
            (
                "var i usize = 0\np[i] = 1\nfor n > 0 {\np[i] = 1\ni += 1\n}",
                &[2, 4],
            ),
            ("var m usize = p.len\nm += 1\nif n < m {\np[n] = 1\n}", &[4]),
            // มีคนอื่นถือที่อยู่ของตัวแปร
            ("var i usize = n\np[i] = 1\nset(inout i)\np[i] = 1", &[2, 4]),
            (
                "var a []i64 = p\na[0] = 1\ntouch(inout a)\na[0] = 1",
                &[2, 4],
            ),
            // ยังไม่รู้ว่า `n + 1` ไม่ล้นเพราะยังไม่เคยยืนยัน `dp.len >= 1`
            (
                "@arena(4KB) {\nvar dp []i64 = arena_alloc(n + 1)\ndp[n] = 1\n}",
                &[3],
            ),
            // `b.len` อาจเป็น `usize::MAX` จึงพิสูจน์ `j <= b.len` ไม่ได้
            (
                "for var j usize = 1; j <= p.len; j += 1 {\n_ = p[j - 1]\n}",
                &[2],
            ),
            // ไม่ได้ตรวจ `p.len > 0` ก่อน `r = p.len - 1`
            ("var r usize = p.len - 1\n_ = p[r]", &[2]),
            // `a` เริ่มที่ 0 จึง `a - c` อาจ wrap
            (
                "@arena(4KB) {\nvar dp []i64 = arena_alloc(n + 1)\ndp[0] = 0\nc := usize(q[0])\nfor var a usize = 0; a <= n; a += 1 {\ndp[a] = dp[a - c]\n}\n}",
                &[3, 4, 6],
            ),
            // u8 มีค่าได้ถึง 255 จึงเกิน slice ขนาด 255
            (
                "@arena(4KB) {\nvar last []i64 = arena_alloc(255)\nvar b u8 = u8(n)\nlast[usize(b)] = 1\n}",
                &[4],
            ),
            // `r -= 1` ภายใต้ `l <= r` อาจทำให้ `r == 0` ถูก wrap เป็น `usize::MAX`
            (
                "if p.len == 0 { return 0 }\nvar l usize = 0\nvar r usize = p.len - 1\nfor l <= r {\n_ = p[r]\nr -= 1\n}",
                &[5],
            ),
            // ไม่รู้ช่วงของ `n` จึงตัด `p[n / 2]` ไม่ได้
            ("_ = p[n / 2]", &[1]),
            // `lo <= hi` อาจเท่ากับ `p.len` เมื่อ `lo == hi == p.len`
            (
                "var lo usize = 0\nvar hi usize = p.len\nfor lo <= hi {\nmid := lo + (hi - lo) / 2\n_ = p[mid]\n}",
                &[5],
            ),
            // ไม่ได้หารด้วยค่าคงที่ `>= 2` จึง `lo + (hi - lo) == hi` อาจเท่ากับ `p.len`
            (
                "var lo usize = 0\nvar hi usize = p.len\nfor lo < hi {\nmid := lo + (hi - lo)\n_ = p[mid]\n}",
                &[5],
            ),
        ];
        for (body, lines) in cases {
            assert_eq!(checked_lines(body), lines, "{body}");
        }
    }
}
