# VexLang — กฎการทำงานของ AI Agent

แผนหลักอยู่ใน [project_plan.md](project_plan.md) และการตัดสินใจที่ตกลงแล้วอยู่ใน [docs/vault/Decisions.md](docs/vault/Decisions.md)
**ห้ามรื้อการตัดสินใจที่บันทึกไว้แล้ว** หากเห็นว่าควรเปลี่ยน ให้เสนอเป็น decision ใหม่

## ลำดับการทำงาน

1. **อ่านก่อนแก้:** `docs/vault/00-Index.md` → `docs/vault/Decisions.md` → `docs/vault/Bug-Playbook.md`
2. **แก้แบบเล็กและชัด:** ระหว่างพัฒนาใช้ `make check` / `make test`
3. **ปิดงาน:** `make verify` ต้องเขียวทั้งหมดก่อนรายงานว่าเสร็จ และหลัง commit แต่ละชิ้นงานต้องรัน `make vac-check` (หรือ `make vac-check VAC_BASE=<commit>`) เพื่อยืนยัน `PASS` จาก `vac-check --lang rust` (`D-011`)
4. **เจอบั๊กใหม่ที่เกิดซ้ำได้:** บันทึกเป็น `BUG-NNN` ใน `docs/vault/Bug-Playbook.md`

ครั้งแรกบนเครื่องใหม่ให้รัน `make setup-zig` ก่อน เพราะ runtime เขียนด้วย Zig (`D-039`)

## หลักการที่ห้ามละเมิด

- **P1 Fail-Closed:** parse/sema/IR/IO error ใดๆ ต้องคืน *ไม่ผ่าน* (`Err` / `Severity::Error`) ห้ามมี default-allow, ห้าม `unwrap_or(true)`, ห้าม `#[derive(Default)]` ที่ค่าเริ่มต้นเป็นผ่าน
- **P4 หลักฐาน:** ทุก diagnostic ต้องชี้ `file:line:col` + byte span ชัดเจน และตัวเลข benchmark/test ต้องมาจากการรันจริง
- **P5 Self-Test:** สคริปต์ตรวจ/audit (`scripts/*.sh`) ต้องมี `--self-test` ที่ฉีดเคสเสียแล้วจับได้จริง
- **P8 Type-State:** บังคับลำดับคอมไพเลอร์ด้วย type system (`Ast<Unchecked>` → `Ast<Typed>` → `IrModule<Verified>`)
- **D-054 กันการเดาแทนความจริง:** ผูกกับแหล่งความจริงที่ตัวรันใช้จริง, สงสัยผลเขียว/ว่าง/`0`, และคุมทั้งเซตไม่ใช่เฉพาะเคสที่เพิ่งเจ็บ

## กฎโค้ด Rust & ความซื่อตรงของเทสต์

- ทุก crate ใน `crates/*` ต้องใส่ `[lints] workspace = true` (ห้าม `unsafe_code`, `unwrap_used`/`expect_used`/`dbg_macro`/`todo` เป็น warning ในโค้ดจริง)
- `#[ignore]` ต้องมีเหตุผลเสมอ เช่น `#[ignore = "ต้องใช้ LLVM"]`
- ห้ามเปิด retry ของเทสต์ (`.config/nextest.toml` ล็อก `retries = 0`)
- ห้ามลบ/ลดความเข้มของ assert หรือแก้ค่าคาดหวังให้ตรงกับผลที่ผิด หากเทสต์ตกให้รายงานตรงๆ
- Comment อธิบายเจตนาเป็นภาษาไทยได้ ชื่อ identifier ในโค้ดคอมไพเลอร์ใช้ภาษาอังกฤษ
