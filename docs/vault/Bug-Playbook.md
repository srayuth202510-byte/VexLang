# VexLang — Bug Playbook

บันทึกบทเรียนที่สืบทอดมาจาก `TesWayAiHa` (`INH-*`) และบั๊กที่พบจริงระหว่างพัฒนา VexLang (`BUG-*`)

## INH-001 — ตัววัดพังหน้าตาเหมือนผ่าน (Self-Test Mandatory)
- **อาการ:** สคริปต์ตรวจสอบหรือเทสต์คืน `exit 0` ทั้งที่ไม่ได้ตรวจอะไรเลย หรือเปิด retry จนกลบผลตก
- **แนวทางป้องกัน:**
  - สคริปต์ audit / toolchain ทุกตัวต้องมี `--self-test` ที่ฉีดเคสเสียจริงและบังคับให้จับได้
  - `.config/nextest.toml` ล็อก `retries = 0` เสมอ (ตรวจโดย `scripts/auto-audit.sh`)
  - ใน `vex test --format=json` ให้ถือว่า `0 tests ran` ไม่เท่ากับ `passed`

## INH-002 — ห้าม Log ค่า Secret แบบ Verbatim
- **อาการ:** ค่าลับ/token หลุดออก log หรือรายงาน audit
- **แนวทางป้องกัน:**
  - `scripts/auto-audit.sh` รายงานเฉพาะ `path:line` เมื่อเจอ pattern ที่คล้าย secret
  - ในภาษา Vex เตรียม `@arena(size, zero_on_free)` สำหรับข้อมูลลับในหน่วยความจำ

## INH-003 — Fail-Closed on Untrusted Input
- **อาการ:** parse error, IO error, หรือข้อมูลไม่ครบถูกแปลเป็นค่าเริ่มต้นที่ "ผ่าน"
- **แนวทางป้องกัน:**
  - ห้ามใช้ `unwrap_or(true)` หรือ `unwrap_or(...::Pass|Passed|Allow|Allowed|Clean)`
  - `DiagnosticsReport` ไม่ derive `Default` และต้องมี `ok = false` ทันทีที่มี `Severity::Error`
