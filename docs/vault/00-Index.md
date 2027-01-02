# VexLang — Knowledge Vault

แหล่งรวมการตัดสินใจเชิงสถาปัตยกรรมและบทเรียนจากบั๊กของโปรเจกต์ **VexLang**

| ไฟล์ | ใช้เมื่อ |
|---|---|
| [Decisions.md](Decisions.md) | ก่อนเสนอเปลี่ยนสถาปัตยกรรม, syntax, backend หรือขอบเขต (`D-001`–`D-052`, `D-054`–`D-057`) |
| [Bug-Playbook.md](Bug-Playbook.md) | ก่อนแก้โค้ด และเมื่อเจอบั๊กที่เกิดซ้ำได้ (`INH-001`–`INH-003`, `BUG-001`–`BUG-074`) |
| [Known-Limitations.md](Known-Limitations.md) | ข้อจำกัดที่รับรู้แล้ว (`KL-001`–`KL-010`) |
| [project_plan.md](../../project_plan.md) | ภาพรวม Vision, Pillars, Taste of Vex และ Roadmap Phase 1–4 |
| [01-mvp.md](../spec/01-mvp.md) | สเปก Phase 1 MVP (Lexer, EBNF, Type/Numeric rules, Diagnostics JSON, Minimal IR) |
| [02-safety.md](../spec/02-safety.md) | สเปก Phase 2 Safety & Memory Model (Ownership, Exclusivity, `@arena`, `defer`, `SlotMap`, `vex test`) |
| [03-usability.md](../spec/03-usability.md) | สเปก Phase 3 Usability & Core Stdlib (Generics, Enum, Module, Manifest, Tooling, Stdlib, Trace) |
| [04-lifetimes.md](../spec/04-lifetimes.md) | กฎอายุหน่วยความจำฉบับเดียว: อะไรอยู่ถึงเมื่อไร ออกทางไหนได้ และแก้ `E0209` อย่างไร (`D-037`) |
| [05-concurrency.md](../spec/05-concurrency.md) | สเปก Phase 4 Structured Concurrency: `@scope`, `spawn`, `Task[T]`, `CancelToken`, bounded `Channel[T]` (`D-041`) |
| [phase3.md](../benchmarks/phase3.md) | Baseline compile throughput ของ Phase 3 (`make bench-compile`) |
| [phase4.md](../benchmarks/phase4.md) | Baseline runtime performance ของ Phase 4 (`make bench-runtime`: dev vs LLVM `-O3` vs C `-O3`) |
| [AGENTS.md](../../AGENTS.md) | กฎการทำงานสำหรับ AI Agent ใน repo นี้ |

## ค้นเร็ว

```bash
rg -n "^## (D|BUG|INH)-" docs/vault/
```
