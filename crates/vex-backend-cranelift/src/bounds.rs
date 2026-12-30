//! หา bounds check ที่พิสูจน์ได้ว่าผ่านแน่ เพื่อไม่ต้องตรวจซ้ำในลูป
//!
//! ตามเฉพาะตัวแปรที่ไม่มีใครถือที่อยู่ ค่าอื่นรู้เท่าที่อยู่ใน block เดียวกัน สิ่งที่ไม่แน่ใจต้องตรวจตามเดิม

use std::collections::{BTreeMap, BTreeSet};

use vex_ir::{
    BlockId, CmpOp, IrBlock, IrFunction, IrInstKind, IrTerminator, IrType, SlotId, ValueId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    /// สิ่งที่ตัวแปรเก็บอยู่ตอนนี้
    Slot(SlotId),
    Value(ValueId),
}

/// สิ่งที่รู้แน่ ณ จุดหนึ่งของโปรแกรม; ตัวหลังของคู่คือ slice หรือ `str`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Facts {
    /// จำนวนน้อยกว่าความยาว
    below: BTreeSet<(Key, Key)>,
    /// จำนวนเท่ากับความยาว
    is_len: BTreeSet<(Key, Key)>,
    /// ความยาวอย่างน้อยเท่านี้
    min_len: BTreeMap<Key, u64>,
}

impl Facts {
    fn retain(&mut self, keep: impl Fn(Key) -> bool) {
        self.below.retain(|(a, b)| keep(*a) && keep(*b));
        self.is_len.retain(|(a, b)| keep(*a) && keep(*b));
        self.min_len.retain(|k, _| keep(*k));
    }

    /// `to` มีค่าเท่ากับ `from` แล้ว
    fn copy(&mut self, from: Key, to: Key) {
        for pairs in [&mut self.below, &mut self.is_len] {
            let copied: Vec<(Key, Key)> = pairs
                .iter()
                .filter(|(a, b)| *a == from || *b == from)
                .map(|&(a, b)| if a == from { (to, b) } else { (a, to) })
                .collect();
            pairs.extend(copied);
        }
        if let Some(&min) = self.min_len.get(&from) {
            self.min_len.insert(to, min);
        }
    }

    fn at_least(&mut self, slice: Key, len: u64) {
        let min = self.min_len.entry(slice).or_default();
        *min = len.max(*min);
    }

    /// เก็บเฉพาะสิ่งที่จริงทั้งสองทาง
    fn meet(&mut self, other: &Self) {
        self.below.retain(|pair| other.below.contains(pair));
        self.is_len.retain(|pair| other.is_len.contains(pair));
        self.min_len.retain(|key, min| {
            other.min_len.get(key).is_some_and(|other| {
                *min = (*min).min(*other);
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
    let mut walk = Walk {
        slots,
        consts,
        holds: BTreeMap::new(),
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
        for (target, facts) in walk.exits(block) {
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

struct Walk<'a> {
    slots: &'a BTreeMap<ValueId, SlotId>,
    consts: BTreeMap<ValueId, u64>,
    /// ตัวแปรที่ยังเก็บค่านี้อยู่
    holds: BTreeMap<ValueId, SlotId>,
    facts: Facts,
    proven: Vec<usize>,
}

impl Walk<'_> {
    fn key(&self, val: ValueId) -> Key {
        self.holds
            .get(&val)
            .map_or(Key::Value(val), |slot| Key::Slot(*slot))
    }

    fn block(&mut self, block: &IrBlock, facts: Facts) {
        self.holds.clear();
        self.proven.clear();
        self.facts = facts;
        for (at, inst) in block.insts.iter().enumerate() {
            match (&inst.kind, inst.result) {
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
                (IrInstKind::SliceLen { val } | IrInstKind::StrLen { val }, Some(len)) => {
                    let slice = self.key(*val);
                    self.facts.is_len.insert((Key::Value(len), slice));
                }
                (IrInstKind::ArenaAlloc { len, .. }, Some(val)) => {
                    let slice = Key::Value(val);
                    match self.consts.get(len) {
                        Some(&len) => self.facts.at_least(slice, len),
                        None => {
                            let len = self.key(*len);
                            self.facts.is_len.insert((len, slice));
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
        }
    }

    fn store(&mut self, slot: SlotId, val: ValueId) {
        let (from, to) = (self.key(val), Key::Slot(slot));
        if from == to {
            return;
        }
        self.facts.retain(|key| key != to);
        self.holds.retain(|_, held| *held != slot);
        self.facts.copy(from, to);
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
            self.facts.at_least(slice, index.saturating_add(1));
            return known;
        }
        let index = self.key(index);
        !self.facts.below.insert((index, slice))
    }

    /// สิ่งที่รู้เมื่อออกไปแต่ละทาง; ค่าที่ไม่ได้อยู่ในตัวแปรไม่ข้าม block
    fn exits(&self, block: &IrBlock) -> Vec<(BlockId, Facts)> {
        let leave = |mut facts: Facts| {
            facts.retain(|key| matches!(key, Key::Slot(_)));
            facts
        };
        match &block.terminator {
            Some(IrTerminator::Br { target, .. }) => vec![(*target, leave(self.facts.clone()))],
            Some(IrTerminator::CondBr {
                cond,
                then_bb,
                else_bb,
                ..
            }) => {
                let mut then_facts = self.facts.clone();
                let mut else_facts = self.facts.clone();
                let cmp = block.insts.iter().find(|inst| inst.result == Some(*cond));
                if let Some(IrInstKind::Cmp { op, ty, lhs, rhs }) = cmp.map(|inst| &inst.kind)
                    && *ty == IrType::Usize
                {
                    let (lhs, rhs) = (self.key(*lhs), self.key(*rhs));
                    let (facts, small, len) = match op {
                        CmpOp::Lt => (&mut then_facts, lhs, rhs),
                        CmpOp::Ge => (&mut else_facts, lhs, rhs),
                        CmpOp::Gt => (&mut then_facts, rhs, lhs),
                        CmpOp::Le => (&mut else_facts, rhs, lhs),
                        CmpOp::Eq | CmpOp::Ne => {
                            return vec![
                                (*then_bb, leave(then_facts)),
                                (*else_bb, leave(else_facts)),
                            ];
                        }
                    };
                    let slices = facts.is_len.iter().filter(|(n, _)| *n == len);
                    let below: Vec<_> = slices.map(|(_, slice)| (small, *slice)).collect();
                    facts.below.extend(below);
                }
                vec![(*then_bb, leave(then_facts)), (*else_bb, leave(else_facts))]
            }
            Some(IrTerminator::Ret { .. } | IrTerminator::Panic { .. }) | None => Vec::new(),
        }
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
        let proven = proven_checks(func, &crate::lower::register_slots(func));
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
        let cases: [(&str, &[u32]); 8] = [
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
        ];
        for (body, lines) in cases {
            assert_eq!(checked_lines(body), lines, "{body}");
        }
    }

    #[test]
    fn keeps_checks_that_might_fail() {
        let cases: [(&str, &[u32]); 11] = [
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
        ];
        for (body, lines) in cases {
            assert_eq!(checked_lines(body), lines, "{body}");
        }
    }
}
