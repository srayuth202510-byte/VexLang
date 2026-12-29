# VexLang — Knowledge Vault

แหล่งรวมการตัดสินใจเชิงสถาปัตยกรรมและบทเรียนจากบั๊กของโปรเจกต์ **VexLang**

| ไฟล์ | ใช้เมื่อ |
|---|---|
| [Decisions.md](Decisions.md) | ก่อนเสนอเปลี่ยนสถาปัตยกรรม, syntax, backend หรือขอบเขต (`D-001`–`D-024`) |
| [Bug-Playbook.md](Bug-Playbook.md) | ก่อนแก้โค้ด และเมื่อเจอบั๊กที่เกิดซ้ำได้ (`INH-001`–`INH-003`, `BUG-001`–`BUG-006`) |
| [Known-Limitations.md](Known-Limitations.md) | ข้อจำกัดที่รับรู้แล้ว (`KL-001`–`KL-005`) |
| [project_plan.md](../../project_plan.md) | ภาพรวม Vision, Pillars, Taste of Vex และ Roadmap Phase 1–4 |
| [01-mvp.md](../spec/01-mvp.md) | สเปก Phase 1 MVP (Lexer, EBNF, Type/Numeric rules, Diagnostics JSON, Minimal IR) |
| [02-safety.md](../spec/02-safety.md) | สเปก Phase 2 Safety & Memory Model (Ownership, Exclusivity, `@arena`, `defer`, `SlotMap`, `vex test`) |
| [03-usability.md](../spec/03-usability.md) | สเปก Phase 3 Usability & Core Stdlib (Generics, Enum, Module, Manifest, Tooling, Stdlib, Trace) |
| [AGENTS.md](../../AGENTS.md) | กฎการทำงานสำหรับ AI Agent ใน repo นี้ |

## ค้นเร็ว

```bash
rg -n "^## (D|BUG|INH)-" docs/vault/
```
