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

## BUG-001 — `auto-audit.sh` False-Green เมื่อลบ `retries = 0` หรือ `git ls-files` พัง
- **อาการ:**
  1. `check_retries` ตรวจเฉพาะบรรทัด `retries != 0` ดังนั้นถ้าลบบรรทัด `retries = 0` ทิ้งทั้งหมด ผลกลับเป็น `OK [retries]`
  2. `scan` และ `check_lints` ใช้ process substitution `< <(list_files)` ทำให้ bash กลืน exit status ของ `git ls-files` ส่งผลให้โฟลเดอร์ที่ไม่ใช่ git repo (แม้มี secret จริง) ได้ `OK` ทุกกฎสแกน
  3. Regex `default-allow` จับเฉพาะ `unwrap_or(...)` ยังไม่จับ `unwrap_or_else(|| true)` หรือ `#[derive(Default)]` บน `DiagnosticsReport`/`Verdict`
- **สาเหตุ:** ขาด Positive Evidence on Green และไม่แยกสถานะ "ตรวจไม่ได้" ออกจาก "สะอาด" (`D-054` / `INH-001`)
- **การแก้ไข:**
  - `collect_files()` เช็ก `git rev-parse --is-inside-work-tree`, exit code ของ `git ls-files` และความไม่ว่างของไฟล์รายการก่อนทุกกฎ; หากล้มเหลวทุกกฎสแกนต้องรายงาน `FAIL`
  - `check_retries()` ใช้ `awk` บังคับว่าทั้ง `[profile.default]` และ `[profile.ci]` ต้องมี `retries = 0` ชัดเจน และห้ามมีค่าอื่น
  - ขยาย `check_default_allow()` ให้จับ `unwrap_or_else` และ `#[derive(...Default...)]` บน `DiagnosticsReport`/`Verdict` พร้อมเพิ่ม `--self-test` ครบทั้ง 10 เคสเสีย (รวม non-git dir ที่มี secret)
