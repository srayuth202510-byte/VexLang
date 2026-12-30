# Phase 4 — Runtime Benchmark Baseline (`D-040`)

วัดด้วย `make bench-runtime` (`scripts/bench-runtime.sh`) เมื่อ 2026-12-31

- **สิ่งที่วัด:** เวลาทั้งโปรเซสของไบนารีที่คอมไพล์แล้ว (warm-up 1 รอบ, median จาก 7 รอบ) เทียบ `vex build` (Cranelift dev), `vex build --release` (LLVM `-O3`) และ C (`clang -O3`) พร้อมตรวจ checksum ทุกตัว
- **เครื่อง:** AMD Ryzen 5 5625U with Radeon Graphics, Linux 7.4.0-6-cachyos x86_64, `clang version 23.1.7`, Zig `0.17.1`

| Workload | Checksum | dev (Cranelift) ms | release (LLVM -O3) ms | C (clang -O3) ms | dev/release | release/C |
|---|---|---:|---:|---:|---:|---:|
| `sum_slice` (65536 × 1000) | `19328663552000` | 59.703 | 18.396 | 15.637 | 3.25x | 1.18x |
| `branch_compute` (20M iters) | `50000241943559` | 34.579 | 10.341 | 10.415 | 3.34x | 0.99x |
| `map_workload` (50k × 4 lookups) | `34999900000` | 6.467 | 6.354 | — | 1.02x | — |

## หมายเหตุการตีความ

- `sum_slice` และ `branch_compute` ใช้ wrapping arithmetic (`+%`, `-%`, `*%`) เพื่อให้คำนวณ checksum เดียวกันทั้ง dev (checked overflow), release และ C
- `branch_compute` และ `sum_slice` ของ `--release` (LLVM `-O3`) เร็วขึ้น **3.25x–3.34x** จาก dev (Cranelift) และอยู่ในช่วง **0.99x–1.18x** ของ `clang -O3`
- `map_workload` ใช้เวลาส่วนใหญ่อยู่ใน hash table ของ Zig runtime (`libvexrt.a`, `ReleaseSafe`) ซึ่งใช้ชุดเดียวกันทั้ง dev และ release จึงต่างกันเล็กน้อย (`1.02x`)
- Workload เป็นโค้ดสังเคราะห์สำหรับเทียบแนวโน้มระหว่าง backend และเวอร์ชันบนเครื่องเดียวกัน
