# Phase 3 — Compile-Throughput Baseline (`D-023`)

วัดด้วย `make bench-compile` (`scripts/bench-compile.sh`) เมื่อ 2026-12-30

- **สิ่งที่วัด:** เวลาทั้งโปรเซสของ `vex check` (lexer → parser → sema → ownership → IR + verifier) จาก release build; ไม่รวม codegen และ link
- **เครื่อง:** AMD Ryzen 5 5625U with Radeon Graphics, Linux 7.4.0-6-cachyos, rustc 1.100.1

| ค่า | ผล |
|---|---|
| Fixture | 20005 LOC (ไม่นับบรรทัดว่าง), 459308 ไบต์ |
| จำนวนรอบ | 11 |
| `vex check` median | 125.677 ms |
| ต่ำสุด / สูงสุด | 122407 / 128029 µs |
| ไฟล์ 2 บรรทัด median (ต้นทุนเปิดโปรเซส) | 1785 µs |
| Throughput | 159177 LOC/sec |

เป้าหมายใน `project_plan.md` §5 คือ `> 50k LOC/sec` ต่อ core สำหรับ **dev build** ตัวเลขนี้เทียบตรงๆ ไม่ได้ เพราะยังไม่รวม codegen/link

Fixture เป็นโค้ดสังเคราะห์ที่โครงสร้างซ้ำกัน จึงใช้เทียบแนวโน้มระหว่างเวอร์ชันบนเครื่องเดียวกัน ไม่ใช่ตัวแทนของโปรเจกต์จริง
