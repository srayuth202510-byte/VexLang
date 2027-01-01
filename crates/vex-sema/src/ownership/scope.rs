//! ตัวแปรของ lexical scope หนึ่งชั้น ที่คัดลอกและเทียบได้เร็วแม้มีตัวแปรมาก

use std::collections::BTreeMap;
use std::rc::Rc;

use super::OwnVar;

/// จำนวนตัวแปรต่อก้อน; ก้อนเล็กทำให้แก้ตัวแปรตัวเดียวคัดลอกน้อย
const CHUNK: usize = 16;

type Chunk = Vec<(Rc<str>, OwnVar)>;

/// ตัวแปรของ scope หนึ่งชั้น
///
/// ทุกทางแยกต้องจำสถานะไว้หลายชุด ชุดเหล่านั้นใช้ก้อนเดียวกันจนกว่าจะมีใครแก้ (`BUG-067`)
#[derive(Debug, Clone, Default)]
pub(super) struct Scope {
    /// ตำแหน่งใน `chunks` ของแต่ละชื่อ
    index: Rc<BTreeMap<Rc<str>, usize>>,
    /// เต็มทุกก้อนยกเว้นก้อนสุดท้าย
    chunks: Vec<Rc<Chunk>>,
}

impl Scope {
    pub(super) fn get(&self, name: &str) -> Option<&OwnVar> {
        let at = *self.index.get(name)?;
        let chunk = self.chunks.get(at / CHUNK)?;
        chunk.get(at % CHUNK).map(|(_, var)| var)
    }

    pub(super) fn get_mut(&mut self, name: &str) -> Option<&mut OwnVar> {
        let at = *self.index.get(name)?;
        let chunk = self.chunks.get_mut(at / CHUNK)?;
        let slot = Rc::make_mut(chunk).get_mut(at % CHUNK);
        slot.map(|(_, var)| var)
    }

    /// เพิ่มตัวแปร หรือแทนตัวเดิมที่ชื่อเดียวกัน
    pub(super) fn insert(&mut self, name: String, var: OwnVar) {
        if let Some(old) = self.get_mut(&name) {
            *old = var;
            return;
        }
        let name: Rc<str> = name.into();
        let at = self.index.len();
        Rc::make_mut(&mut self.index).insert(Rc::clone(&name), at);
        match self.chunks.last_mut().filter(|c| c.len() < CHUNK) {
            Some(chunk) => Rc::make_mut(chunk).push((name, var)),
            None => self.chunks.push(Rc::new(vec![(name, var)])),
        }
    }

    /// ตัวแปรทั้งหมดพร้อมชื่อ ตามลำดับที่ประกาศ
    pub(super) fn iter(&self) -> impl Iterator<Item = (&str, &OwnVar)> {
        let slots = self.chunks.iter().flat_map(|chunk| chunk.iter());
        slots.map(|(name, var)| (&**name, var))
    }

    /// แก้เฉพาะตัวแปรที่ `select` เลือก ก้อนที่ไม่มีตัวถูกเลือกยังใช้ร่วมกับชุดอื่นต่อ
    pub(super) fn update_where(
        &mut self,
        select: impl Fn(&OwnVar) -> bool,
        mut update: impl FnMut(&mut OwnVar),
    ) {
        for chunk in &mut self.chunks {
            if chunk.iter().any(|(_, var)| select(var)) {
                let slots = Rc::make_mut(chunk).iter_mut().map(|(_, var)| var);
                slots.filter(|var| select(var)).for_each(&mut update);
            }
        }
    }

    /// เรียก `merge` กับตัวแปรชื่อเดียวกันของสองชุด ข้ามก้อนที่ไม่มีใครแก้เลยตั้งแต่แยกกัน
    pub(super) fn merge_changed(
        &mut self,
        other: &Self,
        mut merge: impl FnMut(&mut OwnVar, &OwnVar),
    ) {
        if Rc::ptr_eq(&self.index, &other.index) {
            for (mine, theirs) in self.chunks.iter_mut().zip(&other.chunks) {
                if !Rc::ptr_eq(mine, theirs) {
                    for ((_, var), (_, new)) in Rc::make_mut(mine).iter_mut().zip(theirs.iter()) {
                        merge(var, new);
                    }
                }
            }
            return;
        }
        // คนละ block หรือมีการประกาศเพิ่มหลังแยกกัน ตำแหน่งจึงอาจไม่ตรง
        for chunk in &mut self.chunks {
            for (name, var) in Rc::make_mut(chunk) {
                if let Some(new) = other.get(name) {
                    merge(var, new);
                }
            }
        }
    }
}
