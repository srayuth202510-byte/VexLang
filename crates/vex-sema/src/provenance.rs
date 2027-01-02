//! ที่มาของค่าภายในฟังก์ชันเดียว: ชี้หน่วยความจำของใคร อยู่นานแค่ไหน และอยู่ลึกกี่ชั้น (`BUG-029`, `D-033`)
//!
//! ใช้ตอบสองคำถามตอน `b[0] = s`: หน่วยความจำที่เขียนลงไปอยู่นานแค่ไหนและเป็นของพารามิเตอร์ใด
//! และ `s` มาจากที่ใด

use std::collections::BTreeSet;

use crate::types::Type;

/// เกินจำนวนนี้ถือว่าไม่รู้ตำแหน่งแน่ชัด (กันชนิดที่อ้างถึงตัวเองทำให้เส้นทางยาวไม่จบในลูป)
const MAX_STEPS: usize = 6;
const MAX_SKIP: u8 = 6;

/// ค่าที่อาจเป็นส่วนใดก็ได้ของเส้นทาง จำแค่ช่วงต้นก็พอ
const MAX_VAGUE_STEPS: usize = 2;

/// `held` ที่ยาวกว่านี้ถือว่าไม่รู้ตำแหน่ง
const MAX_HELD: usize = 2;

/// จำนวนที่มาสูงสุดต่อรากเดียวกัน (แยกตาม `absent`, `skip` และ `reach`) ก่อนยุบเป็นสรุป (`BUG-039`)
///
/// แยกตาม `skip` เพื่อไม่ให้ `not_memory` หรือ `memory(false)` เสียความแม่นยำเมื่อยุบข้ามชั้น
const MAX_PER_ROOT: usize = 4;

/// อายุของหน่วยความจำ: `0` = ของผู้เรียกหรืออยู่ตลอดโปรแกรม, `d + 1` = หมดอายุเมื่อ scope ลำดับ `d` จบ
///
/// ค่าน้อยอยู่นานกว่า
pub(crate) type Reach = usize;

/// ไม่ได้ชี้หน่วยความจำใด
pub(crate) const REACH_NONE: Reach = usize::MAX;

/// รากของค่าที่ตามไม่ได้: เขียนลงไปถือว่าอยู่ตลอดโปรแกรม ส่วนการพาออกไปถือว่าหลุดเสมอ (`P1`)
pub(crate) const UNKNOWN: &str = "memory of unknown origin";

/// รากของ `os.args()` ซึ่งเป็นอาร์เรย์ชุดเดียวตลอดโปรแกรม
pub(crate) const OS_ARGS: &str = "os.args()";

/// หน้าชื่อรากของค่าที่ได้จาก `recv` ซึ่งเป็นของผู้รับคนเดียว (`D-046`)
pub(crate) const RECEIVED: &str = "@recv:";

/// ขั้นตอนการเดินเข้าสู่ตำแหน่งย่อยจากราก (`x[i]` / `*x` หรือ `x.field`)
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Step {
    /// ค่าที่อ่านออกมาจากหน่วยความจำ (`x[i]`, `*x`)
    Elem,
    Field(String),
}

/// แหล่งที่มาหนึ่งรายการของค่า พร้อมความลึก `skip`, เส้นทาง `path`, และอายุ `reach`
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Source {
    /// ต้องอ่านผ่านหน่วยความจำอีกกี่ชั้นจึงจะถึงค่านี้ (`n[0] = b` ทำให้ `n` มี `b` ที่ชั้น 1)
    skip: u8,
    /// ชื่อพารามิเตอร์, `OS_ARGS`, `UNKNOWN`, `#ตำแหน่ง` ของการจอง หรือ `&ตัวแปร` (ดู `address_of`)
    pub(crate) root: String,
    path: Vec<Step>,
    /// ค่าอาจเป็นส่วนใดก็ได้ของ `path`
    vague: bool,
    /// ค่านี้ชี้หน่วยความจำที่เก็บค่าซึ่งมีอายุได้ เช่น `[]str` แต่ไม่ใช่ `str`
    memory: bool,
    /// อายุของหน่วยความจำนั้น; สิ่งที่อ่านออกมาอยู่นานอย่างน้อยเท่ากัน
    pub(crate) reach: Reach,
    /// ชนิดของค่า ใช้แยกฟิลด์ของ struct ออกจาก struct ที่ห่อค่านี้อยู่ (`None` = ไม่รู้)
    ty: Option<Type>,
    /// ชนิดจริงของการจองซึ่ง `ty` ลืมไปแล้วเพราะไม่รู้ความลึก (`None` = ไม่รู้)
    ///
    /// ทุกอย่างที่เก็บลงการจองมีรายการของตัวเอง ค่าที่ชนิดถือการจองนี้ไม่ได้จึงไม่มีที่มานี้
    allocated: Option<Type>,
    /// ต้องเดินผ่านขั้นใดจากค่านี้จึงจะเจอ เช่น `C { xs: a }` มี `a` ที่ `[Field("xs")]` (ว่าง = ไม่รู้)
    ///
    /// ใช้เฉพาะการตรวจ data race (`D-045`) กฎอายุไม่ดูค่านี้
    held: Vec<Step>,
    /// พิสูจน์แล้วว่าค่านี้ไม่มีที่มานี้ เก็บไว้ให้กฎอายุซึ่งตรวจหยาบกว่าใช้ต่อ (`D-045`)
    absent: bool,
    /// เคยยุบที่มาของรากนี้เป็นสรุปแล้ว กันไม่ให้ลูป fixpoint สลับกลับไปมาระหว่างสรุปกับรายละเอียด (`BUG-039`)
    summary: bool,
}

/// เซตของที่มาที่เป็นไปได้ทั้งหมดของค่าหนึ่งค่า เก็บเรียงตาม `Ord` และไม่ซ้ำกัน
/// (เซตเล็กๆ จำนวนมากจึงใช้ `Vec` แทน `BTreeSet` เพื่อลดค่าใช้จ่ายใน dev build)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sources(Vec<Source>);

impl Sources {
    /// สร้างเซตจากรายการที่ยังไม่เรียงและอาจซ้ำ
    fn sorted(mut items: Vec<Source>) -> Self {
        items.sort();
        items.dedup();
        Self(items)
    }

    /// แทรกที่มาใหม่ตามลำดับ คืน `true` เมื่อไม่ซ้ำ
    fn insert(&mut self, s: Source) -> bool {
        match self.0.binary_search(&s) {
            Ok(_) => false,
            Err(at) => {
                self.0.insert(at, s);
                true
            }
        }
    }

    /// สร้างเซตที่มีรากเดียวตามชื่อ ชนิด สถานะความเป็นหน่วยความจำ และอายุ `reach`
    pub(crate) fn root(name: &str, ty: Option<Type>, memory: bool, reach: Reach) -> Self {
        Self(vec![Source {
            skip: 0,
            root: name.to_string(),
            path: Vec::new(),
            vague: false,
            memory,
            reach,
            ty,
            allocated: None,
            held: Vec::new(),
            absent: false,
            summary: false,
        }])
    }

    /// ที่มาแบบไม่รู้แหล่งกำเนิด (fail-closed: ถือว่าอยู่ตลอดโปรแกรมตาม `P1`)
    pub(crate) fn unknown() -> Self {
        Self::root(UNKNOWN, None, true, 0)
    }

    /// `&name` ของตัวแปรใน scope ลำดับ `depth`
    pub(crate) fn address_of(name: &str, depth: usize, ty: Option<Type>) -> Self {
        Self::root(&format!("&{depth}:{name}"), ty, true, depth + 1)
    }

    /// จำกัดจำนวนที่มาของแต่ละราก (`BUG-039`): ถ้าเกิน `MAX_PER_ROOT` หรือเคยยุบแล้ว
    /// ให้รวมเป็นสรุป `vague` ที่ขอบเขตหน่วยความจำกว้างสุด เพื่อไม่ให้กฎอายุหรือ data race หลุด (`P1`)
    ///
    /// ไม่ยุบข้าม `reach` เพราะข้อความจากทุก `@arena` ใช้ราก `#` ร่วมกัน: เก็บอายุสั้นไว้ทำให้การเขียนหลุด
    /// เก็บอายุยืนไว้ทำให้การพาออกหลุด
    ///
    /// สถานะ `summary` ติดอยู่ถาวรและค่าทุกช่องยุบไปทางเดียว จึง monotone ภายใต้ `absorb`
    /// และลูป fixpoint ของลูป `for` จบเสมอ
    fn compact_set(items: Vec<Source>) -> Self {
        let base = Self::sorted(items);
        if base.0.len() <= MAX_PER_ROOT && !base.0.iter().any(|s| s.summary) {
            return base;
        }
        // เรียงตามกุญแจกลุ่ม `(root, absent, skip, reach)` แล้วรวมทีละกลุ่มติดกัน ไม่ต้องสร้าง BTreeMap
        let mut items = base.0;
        let key = |s: &Source| (s.absent, s.skip, s.reach);
        items.sort_by(|a, b| (&a.root, key(a)).cmp(&(&b.root, key(b))));
        let mut out = Vec::with_capacity(items.len());
        let mut iter = items.into_iter().peekable();
        while let Some(first) = iter.next() {
            let root = first.root.clone();
            let (absent, skip, reach) = key(&first);
            let mut group = vec![first];
            while iter
                .peek()
                .is_some_and(|s| s.root == root && key(s) == (absent, skip, reach))
            {
                if let Some(s) = iter.next() {
                    group.push(s);
                }
            }
            if group.len() <= MAX_PER_ROOT && !group.iter().any(|s| s.summary) {
                out.extend(group);
                continue;
            }
            let common = |pick: fn(&Source) -> Option<&Type>| {
                let same = group.iter().map(pick);
                same.reduce(|a, b| if a == b { a } else { None })
                    .flatten()
                    .cloned()
            };
            let ty = common(|s| s.ty.as_ref());
            let allocated = common(|s| s.allocated.as_ref());
            out.push(Source {
                skip,
                root,
                path: Vec::new(),
                vague: true,
                memory: group.iter().any(|s| s.memory),
                reach,
                ty,
                allocated,
                held: Vec::new(),
                absent,
                summary: true,
            });
        }
        Self::sorted(out)
    }

    /// แปลงทุกรายการ `Source` ในเซตด้วยฟังก์ชัน `f`
    fn map(self, mut f: impl FnMut(Source) -> Source) -> Self {
        Self::compact_set(self.0.into_iter().map(|s| f(s).compact()).collect())
    }

    /// คืน iterator ไล่ดูทุกรายการ `Source` ในเซต
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Source> {
        self.0.iter()
    }

    /// คืน `true` เมื่อมีข้อมูลใหม่
    pub(crate) fn absorb(&mut self, other: &Self) -> bool {
        if self.0.len() <= MAX_PER_ROOT && other.0.iter().all(|s| self.0.binary_search(s).is_ok()) {
            return false;
        }
        let before = self.0.clone();
        for s in &other.0 {
            let _ = self.insert(s.clone());
        }
        *self = Self::compact_set(std::mem::take(&mut self.0));
        self.0 != before
    }

    /// `x[i]`, `*x` เมื่อ `x` มีชนิด `from` และผลมีชนิด `to`
    pub(crate) fn element(self, from: Option<&Type>, to: Option<&Type>) -> Self {
        let read = |mut s: Source| {
            match s.held.first() {
                Some(Step::Elem) => drop(s.held.remove(0)),
                _ => s.held.clear(),
            }
            if s.skip > 0 {
                s.skip -= 1;
                return Some(s);
            }
            let known = !s.vague && from.is_some() && s.ty.as_ref() == from;
            // ทุกอย่างที่เก็บลงการจองของฟังก์ชันนี้มีรายการของตัวเองที่ `skip` ลึกกว่าอยู่แล้ว
            if known && s.is_allocation() {
                return None;
            }
            s.vague |= !known;
            Some(s.push(Step::Elem, to))
        };
        Self::compact_set(
            self.0
                .into_iter()
                .filter_map(read)
                .map(Source::compact)
                .collect(),
        )
    }

    /// `x.name` เมื่อ `x` มีชนิด `from` และผลมีชนิด `to`
    pub(crate) fn field(self, name: &str, from: Option<&Type>, to: Option<&Type>) -> Self {
        // `a.ptr` ชี้หน่วยความจำก้อนเดียวกับ `a`
        let is_ptr = name == "ptr" && matches!(from, Some(Type::Slice(_) | Type::Str));
        self.map(|mut s| {
            s.enter_field(name);
            // ค่าที่ชนิดไม่ตรงกับ `x` คือสิ่งที่เก็บไว้ใน `x` จึงยังเป็นค่าเดิมหลังอ่านฟิลด์
            if s.skip > 0 || s.ty.is_some() && from.is_some() && s.ty.as_ref() != from {
                return s;
            }
            s.vague |= s.ty.is_none() || from.is_none();
            if is_ptr {
                s.ty = to.cloned();
                return s;
            }
            s.push(Step::Field(name.to_string()), to)
        })
    }

    /// แปลงชนิด pointer: ชนิดเดิมใช้ตามต่อไม่ได้
    pub(crate) fn untyped(self) -> Self {
        self.map(|mut s| {
            s.held.clear();
            s.allocated = None;
            if s.skip == 0 {
                s.ty = None;
                s.vague = true;
            }
            s
        })
    }

    /// เติมชนิดที่รู้จากการประกาศตัวแปรให้การจองที่ชนิดขึ้นกับบริบท
    pub(crate) fn typed(self, ty: Option<&Type>) -> Self {
        self.map(|mut s| {
            if s.skip == 0 && !s.vague && s.ty.is_none() {
                s.ty = ty.cloned();
            }
            s
        })
    }

    /// ค่าที่เก็บอยู่ลึกลงไปอีก `levels` ชั้น (`&x`, `v.push(x)`)
    pub(crate) fn nested(self, levels: usize) -> Self {
        self.map(|mut s| {
            let skip = usize::from(s.skip) + levels;
            s.vague |= skip > usize::from(MAX_SKIP);
            s.skip = u8::try_from(skip).map_or(MAX_SKIP, |n| n.min(MAX_SKIP));
            if !s.held.is_empty() {
                for _ in 0..levels {
                    s.hold(Step::Elem);
                }
            }
            s
        })
    }

    /// ค่าที่ใส่ไว้ในฟิลด์ `name` ของ struct ที่กำลังสร้าง
    pub(crate) fn in_field(self, name: &str) -> Self {
        self.map(|mut s| {
            s.hold(Step::Field(name.to_string()));
            s
        })
    }

    /// ค่าที่ถูกเก็บลงในที่ซึ่งไม่ได้จดว่าเป็นฟิลด์ใด
    pub(crate) fn unplaced(self) -> Self {
        self.map(|mut s| {
            s.held.clear();
            s
        })
    }

    /// ค่าที่ `recv` คืน: การตรวจ data race เห็นเป็นก้อนใหม่ ส่วนกฎอายุยังเห็นที่มาเดิม
    pub(crate) fn received(self, at: usize, ty: Option<Type>) -> Self {
        let mut out = self.absent();
        out.absorb(&Self::root(&format!("{RECEIVED}{at}"), ty, false, 0));
        out
    }

    /// คงไว้ให้กฎอายุใช้ แต่ไม่นับว่าชี้หน่วยความจำนี้ตอนตรวจ data race
    pub(crate) fn absent(self) -> Self {
        self.map(|mut s| {
            s.absent = true;
            s.held.clear();
            s
        })
    }

    /// ค่าที่ฟังก์ชันอาจคืนเมื่อรับค่านี้ไป; `plain` คือรู้ว่ามีหน่วยความจำชั้นเดียว
    /// `typed` คือไม่มี raw pointer เกี่ยวข้อง ชนิดของการจองจึงเชื่อได้ต่อ
    /// `fits` บอกว่าปลายทางรับการจองชนิดนั้นได้หรือไม่ และ `exact` บอกว่าชนิดนั้นอยู่ได้ชั้นเดียวในปลายทาง
    pub(crate) fn returned(
        self,
        plain: bool,
        typed: bool,
        fits: impl Fn(&Type) -> bool,
        exact: impl Fn(&Type) -> bool,
    ) -> Self {
        let mut out = Self::default();
        for s in self.0 {
            let allocation = s.ty.as_ref().filter(|_| s.is_allocation() && !s.vague);
            if allocation.is_some_and(|t| !fits(t)) {
                continue;
            }
            let keep_type = plain || allocation.is_some_and(&exact);
            // สิ่งที่อยู่ลึกกว่าอาจถูกหยิบขึ้นมาที่ชั้นใดก็ได้
            for skip in 0..=s.skip {
                let mut found = s.clone();
                found.skip = skip;
                found.held.clear();
                if !keep_type {
                    let known = allocation.cloned().or(found.allocated);
                    found.allocated = known.filter(|_| typed);
                    found.vague = true;
                    found.ty = None;
                }
                let _ = out.insert(found.compact());
            }
        }
        Self::compact_set(out.0)
    }

    /// มีการจองที่รู้แค่ชนิดหรือไม่ (ให้ผู้เรียกข้าม `holding` ที่ไม่มีผล)
    pub(crate) fn has_allocated(&self) -> bool {
        self.0.iter().any(|s| s.allocated.is_some())
    }

    /// ตัดการจองที่ค่าชนิดนี้ถือไม่ได้ เช่น `str` ที่อ่านจาก `[]K` ไม่ใช่ตัว `[]K` เอง
    pub(crate) fn holding(mut self, can_hold: impl Fn(&Type) -> bool) -> Self {
        self.0
            .retain(|s| s.allocated.as_ref().is_none_or(&can_hold));
        self
    }

    /// ชนิดของค่าบอกว่าไม่ได้ชี้หน่วยความจำที่เก็บค่าซึ่งมีอายุได้
    pub(crate) fn not_memory(self) -> Self {
        self.map(|mut s| {
            s.memory &= s.skip > 0;
            s
        })
    }

    /// หน่วยความจำที่เขียนถึงได้ผ่านค่านี้; `deep` รวมชั้นที่ลึกกว่าด้วย
    pub(crate) fn memory(&self, deep: bool) -> Self {
        Self::compact_set(
            self.0
                .iter()
                .filter(|s| s.memory && (deep || s.skip == 0))
                .cloned()
                .map(|mut s| {
                    s.vague |= deep;
                    s
                })
                .collect(),
        )
    }

    /// สิ่งที่หมดอายุก่อน `target` จึงเก็บไว้ที่นั่นไม่ได้
    pub(crate) fn escaping(&self, target: Reach) -> impl Iterator<Item = &Source> {
        self.0
            .iter()
            .filter(move |s| s.has_reach() && (s.reach > target || s.root == UNKNOWN))
    }

    /// อายุที่ยืนที่สุดในบรรดาหน่วยความจำเหล่านี้
    pub(crate) fn reach(&self) -> Option<Reach> {
        self.0
            .iter()
            .filter(|s| s.has_reach())
            .map(|s| s.reach)
            .min()
    }

    /// `values` ถูกเขียนลงใน `memory` แล้ว: ค่านี้มองเห็น `values` ที่ความลึกใดบ้าง
    ///
    /// คืนแค่ความลึก เพราะมีได้ไม่กี่ค่า แม้ที่มาและสิ่งที่เก็บจะมีเป็นร้อย
    pub(crate) fn levels_to(&self, memory: &Self) -> BTreeSet<usize> {
        self.0
            .iter()
            .flat_map(|seen| memory.0.iter().filter_map(|m| seen.levels_to(m)))
            .flatten()
            .collect()
    }
}

impl Source {
    /// การจองของฟังก์ชันนี้เอง จึงรู้ทุกอย่างที่ถูกเก็บลงไป
    fn is_allocation(&self) -> bool {
        self.root.starts_with('#')
    }

    /// ทิ้งเส้นทางที่ไม่ได้บอกอะไรแล้ว ไม่เช่นนั้นลูปที่สลับ struct กับ slice ทำให้เซตโตเป็นเท่าตัวทุกชั้น
    ///
    /// ของที่ฟังก์ชันนี้จองเองแยกด้วยรากก็พอเมื่อไม่รู้ตำแหน่งแน่ชัด และทุกชั้นที่เก็บลงไปมีรายการของตัวเอง
    fn compact(mut self) -> Self {
        if self.vague {
            let keep = if self.is_allocation() {
                0
            } else {
                MAX_VAGUE_STEPS
            };
            self.path.truncate(keep);
        }
        self
    }

    /// `x.name` ของค่าที่จดตำแหน่งไว้
    fn enter_field(&mut self, name: &str) {
        // payload ของ `match` และ `?` เช่น `Ok.0` ไม่มีตำแหน่งจดไว้
        if name.contains('.') {
            return;
        }
        match self.held.first() {
            Some(Step::Field(at)) if at == name => drop(self.held.remove(0)),
            Some(Step::Field(_)) => {
                self.absent = true;
                self.held.clear();
            }
            _ => self.held.clear(),
        }
    }

    /// ค่านี้ไปอยู่ใต้ `step`
    fn hold(&mut self, step: Step) {
        if self.absent {
            return;
        }
        if self.held.len() < MAX_HELD {
            self.held.insert(0, step);
        } else {
            self.held.clear();
        }
    }

    /// รากของค่าจาก `recv` มีไว้ตรวจ data race เท่านั้น อายุดูจากที่มาเดิมซึ่งอยู่ในเซตเดียวกัน
    fn has_reach(&self) -> bool {
        !self.root.starts_with(RECEIVED)
    }

    pub(crate) fn is_absent(&self) -> bool {
        self.absent
    }

    /// ค่านี้เองหรือสิ่งที่ต้องอ่านผ่านหน่วยความจำอีกชั้น
    pub(crate) fn is_direct(&self) -> bool {
        self.skip == 0
    }

    pub(crate) fn is_vague(&self) -> bool {
        self.vague
    }

    pub(crate) fn path(&self) -> &[Step] {
        &self.path
    }

    pub(crate) fn ty(&self) -> Option<&Type> {
        self.ty.as_ref()
    }

    /// ต่อ `step` เข้ากับเส้นทาง (หากยาวถึง `MAX_STEPS` จะตั้ง `vague = true` เพื่อให้จบในลูป)
    fn push(mut self, step: Step, ty: Option<&Type>) -> Self {
        self.ty = ty.cloned();
        if self.path.len() < MAX_STEPS {
            self.path.push(step);
        } else {
            self.vague = true;
        }
        self
    }

    /// ตัวแปรที่หน่วยความจำนี้เป็นที่เก็บของมันเอง (`p := &x`) คืนลำดับ scope และชื่อ
    pub(crate) fn variable(&self) -> Option<(usize, &str)> {
        let (depth, name) = self.root.strip_prefix('&')?.split_once(':')?;
        Some((depth.parse().ok()?, name))
    }

    /// ค่าที่อ่านเจอหลังเขียนลง `target` อยู่ลึกกี่ชั้นเมื่อเริ่มจากค่านี้
    ///
    /// ค่าที่ `vague` อาจอยู่ลึกกว่า `path` ที่จดไว้ จึงอาจเป็น `target` เอง ต้องนับชั้นแรกด้วย
    /// มิฉะนั้น race หลุดเมื่อเส้นทางถูกตัดหรือยุบ (`BUG-039`)
    fn levels_to(&self, target: &Self) -> Option<[usize; 2]> {
        if self.root != target.root {
            return None;
        }
        let base = usize::from(self.skip) + 1;
        match target.path.strip_prefix(self.path.as_slice()) {
            Some(rest) => {
                let exact = base + rest.iter().filter(|s| **s == Step::Elem).count();
                Some([if self.vague { base } else { exact }, exact])
            }
            None if self.vague || target.vague => Some([base; 2]),
            None => None,
        }
    }

    /// เก็บ `value` ลงในหน่วยความจำนี้ได้เสมอ เพราะ `value` อยู่ในนี้หรืออ่านออกมาจากที่นี่อยู่แล้ว
    ///
    /// หน่วยความจำที่อ่านออกมาอีกชั้น (`n[i]`) มีได้หลายก้อนที่อายุต่างกัน จึงยืนยันไม่ได้
    pub(crate) fn already_holds(&self, value: &Self) -> bool {
        !self.vague
            && !self.path.contains(&Step::Elem)
            && self.root == value.root
            && value
                .path
                .strip_prefix(self.path.as_slice())
                .is_some_and(|rest| match rest.first() {
                    None => !value.vague,
                    Some(step) => *step == Step::Elem,
                })
    }
}
