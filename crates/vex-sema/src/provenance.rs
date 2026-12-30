//! ที่มาของค่าภายในฟังก์ชันเดียว: ค่ามาจากพารามิเตอร์หรือการจองครั้งไหน และอยู่ลึกกี่ชั้น (`D-033`)
//!
//! ใช้ตอบสองคำถามตอน `b[0] = s`: หน่วยความจำที่เขียนลงไปเป็นของพารามิเตอร์ใด และ `s` มาจากที่ใด

use std::collections::BTreeSet;

/// เกินจำนวนนี้ถือว่าไม่รู้ตำแหน่งแน่ชัด (กันชนิดที่อ้างถึงตัวเองทำให้เส้นทางยาวไม่จบในลูป)
const MAX_STEPS: usize = 6;
const MAX_SKIP: u8 = 6;

/// รากของ `os.args()` ซึ่งเป็นอาร์เรย์ชุดเดียวตลอดโปรแกรม
pub(crate) const OS_ARGS: &str = "os.args()";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Step {
    /// ค่าที่อ่านออกมาจากหน่วยความจำ (`x[i]`, `*x`)
    Elem,
    Field(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Source {
    /// ต้องอ่านผ่านหน่วยความจำอีกกี่ชั้นจึงจะถึงค่านี้ (`n[0] = b` ทำให้ `n` มี `b` ที่ชั้น 1)
    skip: u8,
    /// ชื่อพารามิเตอร์, `OS_ARGS` หรือ `#ตำแหน่ง` ของการจองในฟังก์ชัน
    pub(crate) root: String,
    path: Vec<Step>,
    /// ค่าอาจเป็นส่วนใดก็ได้ของ `path`
    vague: bool,
    /// ค่านี้ชี้หน่วยความจำที่เก็บค่าซึ่งมีอายุได้ เช่น `[]str` แต่ไม่ใช่ `str`
    memory: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sources(BTreeSet<Source>);

impl Sources {
    pub(crate) fn root(name: &str, memory: bool) -> Self {
        Self(BTreeSet::from([Source {
            skip: 0,
            root: name.to_string(),
            path: Vec::new(),
            vague: false,
            memory,
        }]))
    }

    fn map(self, f: impl FnMut(Source) -> Source) -> Self {
        Self(self.0.into_iter().map(f).collect())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Source> {
        self.0.iter()
    }

    /// คืน `true` เมื่อมีข้อมูลใหม่
    pub(crate) fn absorb(&mut self, other: &Self) -> bool {
        let before = self.0.len();
        self.0.extend(other.0.iter().cloned());
        self.0.len() != before
    }

    /// `x[i]`, `*x`
    pub(crate) fn element(self) -> Self {
        self.map(|s| s.step(Step::Elem))
    }

    /// `x.name`
    pub(crate) fn field(self, name: &str) -> Self {
        self.map(|s| {
            if s.skip == 0 {
                s.step(Step::Field(name.to_string()))
            } else {
                s
            }
        })
    }

    /// ค่าที่เก็บอยู่ลึกลงไปอีก `levels` ชั้น (`&x`, `v.push(x)`)
    pub(crate) fn nested(self, levels: usize) -> Self {
        self.map(|mut s| {
            let skip = usize::from(s.skip) + levels;
            s.vague |= skip > usize::from(MAX_SKIP);
            s.skip = u8::try_from(skip).map_or(MAX_SKIP, |n| n.min(MAX_SKIP));
            s
        })
    }

    /// ค่าที่ฟังก์ชันอาจคืนเมื่อรับค่านี้ไป; `plain` คือรู้ว่ามีหน่วยความจำชั้นเดียว
    pub(crate) fn returned(self, plain: bool) -> Self {
        let mut out = self.clone().map(|mut s| {
            s.skip = 0;
            s.vague |= !plain;
            s
        });
        out.absorb(&self);
        out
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
        Self(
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

    /// `values` ถูกเขียนลงใน `memory` แล้ว: ถ้าค่านี้มองเห็นหน่วยความจำนั้น คืนสิ่งที่อ่านเจอเพิ่ม
    pub(crate) fn after_store(&self, memory: &Self, values: &Self) -> Self {
        let mut out = Self::default();
        for seen in &self.0 {
            for target in &memory.0 {
                if let Some(levels) = seen.levels_to(target) {
                    out.absorb(&values.clone().nested(levels));
                }
            }
        }
        out
    }
}

impl Source {
    fn step(mut self, step: Step) -> Self {
        if step == Step::Elem && self.skip > 0 {
            self.skip -= 1;
        } else if self.path.len() < MAX_STEPS {
            self.path.push(step);
        } else {
            self.vague = true;
        }
        self
    }

    /// ค่าที่อ่านเจอหลังเขียนลง `target` อยู่ลึกกี่ชั้นเมื่อเริ่มจากค่านี้
    fn levels_to(&self, target: &Self) -> Option<usize> {
        if self.root != target.root {
            return None;
        }
        let base = usize::from(self.skip) + 1;
        match target.path.strip_prefix(self.path.as_slice()) {
            Some(rest) => Some(base + rest.iter().filter(|s| **s == Step::Elem).count()),
            None if self.vague || target.vague => Some(base),
            None => None,
        }
    }

    /// เก็บ `value` ลงในหน่วยความจำนี้ได้เสมอ เพราะ `value` อยู่ในนี้หรืออ่านออกมาจากที่นี่อยู่แล้ว
    ///
    /// หน่วยความจำที่อ่านออกมาอีกชั้น (`n[i]`) มีได้หลายก้อนที่อายุต่างกัน จึงยืนยันไม่ได้
    pub(crate) fn already_holds(&self, value: &Self) -> bool {
        !self.vague
            && !value.vague
            && !self.path.contains(&Step::Elem)
            && self.root == value.root
            && value
                .path
                .strip_prefix(self.path.as_slice())
                .is_some_and(|rest| matches!(rest.first(), None | Some(Step::Elem)))
    }
}
