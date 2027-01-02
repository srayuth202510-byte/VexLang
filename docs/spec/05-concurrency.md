# Vex Language Specification — `05-concurrency` (Phase 4 Structured Concurrency)

> **สถานะ:** Accepted Spec v1.0 (สัญญาหลักสำหรับพัฒนา Structured Concurrency ใน Phase 4)
> **อ้างอิง:** [project_plan.md](../../project_plan.md) · [02-safety.md](02-safety.md) · [03-usability.md](03-usability.md) · [04-lifetimes.md](04-lifetimes.md) · [Decisions.md](../vault/Decisions.md) (`D-004`, `D-005`, `D-013`, `D-037`, `D-039`, `D-041`)
> **หลักการบังคับ:** Fail-Closed (`P1`), Evidence Spans (`P4`), Self-Test (`P5`), Type-State (`P8`), Positive Evidence (`INH-001`), Secret Redaction (`INH-002`), `D-054`

เอกสารนี้กำหนดโมเดล **Structured Concurrency** แบบ **Lexical Scoped OS Threads** ของภาษา Vex เพื่อเพิ่มความสามารถในการทำงานขนานที่ปลอดภัยจาก data race โดยไม่เพิ่ม Garbage Collector, ไม่เพิ่ม `async`/`await` (ไม่แบ่งสีฟังก์ชัน), ไม่เพิ่ม lifetime annotations และไม่ละเมิด Zero Hidden Allocation

---

## 1. ขอบเขต, Milestones (`M1`–`M2`) และ Non-Goals

| Milestone | ขอบเขตที่ส่งมอบ | เกณฑ์ปิดงานย่อย |
|---|---|---|
| **M1** | `@scope { ... }` / `@scope(tok) { ... }`, keyword `spawn`, `Task[T]` (`t.join()`), ตรวจ data-race ด้วย Law of Exclusivity แบบ $O(n)$, บูรณาการ `@arena`/`04-lifetimes.md` + แถวใหม่ใน `lifetime_matrix.rs`, ลำดับ cleanup LIFO (`defer` → `@arena` → `@scope`), การย้าย `Live` node ข้าม thread ใน `rt/vexrt.zig`, และ child-panic parity (JIT/AOT/`vex test`) | ผ่าน `compile_fail` data-race tests, `lifetime_matrix.rs` แถวใหม่, `INH-002` zero-wipe ตอนออกก่อนกำหนด, และ JIT/AOT parity ใน `runtime_parity_acceptance.rs` |
| **M2** | `CancelToken` (`tok.is_cancelled() bool`, `tok.cancel()`), bounded `Channel[T]` (`chan_new(cap)`, `ch.send(move v) Result[void, str]`, `ch.recv() Result[T, str]`, `ch.close()`), และกฎ interior-synchronized `let` sharing ของ `Channel[T]` | ทดสอบ cancellation ร่วมกับ `defer`/`@arena(..., zero_on_free)`, channel เต็ม/ปิดแบบ fail-closed, และการไม่ log payload ข้อมูลลับใน telemetry |

### Non-Goals สำหรับ v1
- ไม่มี M:N green-thread scheduler หรือ event loop ใน `rt/vexrt.zig` (รองรับงาน CPU-bound และ I/O หลักสิบ–หลักร้อย OS threads)
- ไม่มี `async`/`await` หรือฟังก์ชันสองสี
- ไม่มี detached / orphan thread (ทุก `spawn` ต้องจบก่อนออกจาก `@scope` ที่สร้าง)
- ไม่มี closure ที่จับ reference แล้วหลุดออกนอกขอบเขต (`spawn` รับเฉพาะการเรียกฟังก์ชันโดยตรง)
- ไม่มี `select` ข้ามหลาย channel ใน v1
- ไม่มี unbounded channel (รักษา Zero Hidden Allocation — ต้องระบุความจุ `cap > 0` ชัดเจน)
- ไม่มี `Mutex[T]` / `RwLock[T]` ใน safe Vex v1
- ไม่เพิ่ม capability ใหม่ใน `vex.toml` สำหรับงานคำนวณบริสุทธิ์ผ่าน `@scope` / `Channel` (คงขอบเขตสิทธิ์ `unsafe`/`ffi`/`os`/`net`/`clock` ตาม `D-019`)

---

## 2. ไวยากรณ์และการขยาย Lexer/Parser

### 2.1 Token & Keyword
- **Active keyword ใหม่ (+1 คำเท่านั้น):** `spawn`
- **`@scope` ใช้รูปแบบ directive เดียวกับ `@arena`:** ไม่ยึดคำว่า `scope` เป็น keyword จึงไม่กระทบโค้ดผู้ใช้ที่มีตัวแปรชื่อ `scope`
- **Contextual built-ins:** `Task`, `Channel`, `CancelToken`, `chan_new`

### 2.2 Formal EBNF Delta (ต่อจาก `02-safety.md` §2.2 และ `03-usability.md`)

```ebnf
ScopeBlock  := "@scope" ( "(" IDENT ")" )? Block

SpawnExpr   := "spawn" CallExpr                 (* ต้องเป็นการเรียกฟังก์ชันตรงๆ มิฉะนั้น E0252 *)

TypeExpr    := ...
             | "Task" "[" TypeExpr "]"          (* owned handle ของงานที่แตกออก *)
             | "Channel" "[" TypeExpr "]"       (* bounded interior-synchronized channel *)
             | "CancelToken"                    (* Copy handle สำหรับ cooperative cancellation *)
```

### 2.3 ตัวอย่างการใช้งาน

#### 2.3.1 อ่าน slice จาก `@arena` แบบขนานด้วย `@scope` + `spawn` + `Task[T]`

```vex
package main

use std/io

func sum_chunk(xs []i64) i64 {
    var acc i64 = 0
    for var i usize = 0; i < xs.len; i += 1 {
        acc += xs[i]
    }
    return acc
}

func main() i32 {
    @arena(1MB) {
        var data []i64 = arena_alloc(1000)
        var i usize = 0
        for i < data.len {
            data[i] = i64(i + 1)
            i += 1
        }

        var left i64 = 0
        var right i64 = 0
        @scope {
            t1 := spawn sum_chunk(data[0:500])
            t2 := spawn sum_chunk(data[500:])
            left = t1.join()
            right = t2.join()
        }
        // ทุก task จบและ join ครบ 100% ก่อนบรรทัดนี้ — data ยังมีชีวิตอยู่
        io.println(left + right)
    }
    return 0
}
```

#### 2.3.2 Cooperative Cancellation (`@scope(tok)` + `CancelToken`)

```vex
func worker(tok CancelToken, n i64) Result[i64, str] {
    var acc i64 = 0
    var i i64 = 0
    for i < n {
        if tok.is_cancelled() {
            return Err("cancelled")
        }
        acc += i
        i += 1
    }
    return Ok(acc)
}

func run_with_cancel() Result[i64, str] {
    @scope(tok) {
        t1 := spawn worker(tok, 100000)
        t2 := spawn worker(tok, 100000)
        a := t1.join()?   // หากคืน Err จะตั้ง cancel flag ให้ t2 และรอ t2 จบก่อนออก
        b := t2.join()?
        return Ok(a + b)
    }
}
```

#### 2.3.3 Bounded `Channel[T]` Pipeline

```vex
func producer(ch Channel[i64], count i64) Result[void, str] {
    defer ch.close()
    var i i64 = 0
    for i < count {
        val := i
        ch.send(move val)?
        i += 1
    }
    return Ok()
}

func consumer(ch Channel[i64]) i64 {
    var sum i64 = 0
    for {
        match ch.recv() {
            Ok(v) { sum += v }
            Err(_) { return sum }
        }
    }
    return sum
}
```

---

## 3. Data-Race Safety (ขยาย Law of Exclusivity แบบ $O(n)$, `D-004`)

คอมไพเลอร์ใช้โมเดล **conservative ระดับทั้ง `@scope`** โดยไม่ต้องทำ flow-sensitive join tracking และดูข้ามฟังก์ชันเฉพาะสรุปว่าฟังก์ชันเขียนพารามิเตอร์ใด (`D-045`):

> ทุก `spawn` ภายใน `@scope` และโค้ดของตัวแม่หลังจากจุด `spawn` ถูกถือว่า **ทำงานพร้อมกัน** จนกว่าจะจบ `}` ของ `@scope` นั้น

### 3.1 ตารางโหมดพารามิเตอร์ข้าม `spawn` และโค้ดตัวแม่

| การใช้งานคู่กันบน access path ที่ซ้อนทับ | ผลลัพธ์ | รหัส error |
|---|---|---|
| `let` + `let` | **อนุญาต** (shared immutable read) | — |
| `inout` + (`let` / `inout` / `move` / assign `=`) | **ปฏิเสธ** | `E0204` |
| `let` ของค่าล้วน แล้วแก้ต้นฉบับหรือส่งเป็น `inout` (`spawn f(i)`; `i += 1`) | **อนุญาต** (task ได้สำเนาแล้ว, `D-048`) | — |
| `let` ของค่าที่มี slice แล้วให้ตัวแปรชี้ที่อื่น (`spawn f(a)`; `a = c`) | **อนุญาต** ส่วน `a[0] = 1` ยังตัดสินตาม §3.2 | — |
| `move` + ใช้งานซ้ำใน sibling หรือตัวแม่ | **ปฏิเสธ** (`Moved` ทันทีที่ `spawn`) | `E0208` |
| ฟิลด์คนละตัวที่ไม่ซ้อนทับ (`a.x` กับ `a.y`) | **อนุญาต** | — |
| ช่วง slice ของตัวแปรเดียวกันที่พิสูจน์ได้ว่าไม่ทับกัน (`data[:n]` กับ `data[n:]`, §3.4) | **อนุญาต** | — |
| ช่วง slice ที่ทับกันหรือพิสูจน์ไม่ได้ (`data[0:500]` กับ `data[250:750]`) เมื่อมีฝ่ายเขียน | **ปฏิเสธ** | `E0204` |
| raw pointer (`*const T`, `*mut T`) ข้าม `spawn` นอก `unsafe` | **ปฏิเสธ** (`P1`) | `E0251` |
| `Channel[T]` ส่งเป็น `let` เข้าหลาย `spawn` เพื่อเรียก `send`/`recv`/`close` | **อนุญาต** (interior-synchronized built-in เดียวของ v1) | — |

**ค่าที่ถูกคัดลอกเข้า task (`D-048`)**
- **ค่าล้วน** คือชนิดที่ไม่มี slice, pointer, container, `Channel` หรือ `Task` ข้างใน เช่น ตัวเลข, `bool`, `str` และ struct/enum ของสิ่งเหล่านี้ ดูจากชนิดของอาร์กิวเมนต์ทั้งตัว จึงรวม `a[0]` และ `i64(a.len)`
- task เห็นค่า ณ จุด `spawn` แม้ตัวแม่แก้ต้นฉบับก่อน task เริ่มทำงาน
- การอ่านเพื่อคัดลอกเกิดในตัวแม่ จึงยังชนกับ task ก่อนหน้าที่แก้ช่องนั้นอยู่ → `E0204` รวมถึง task ของรอบก่อนในลูป
- container และ `Channel` ไม่ใช่สำเนา task ถือตัวจริง

**สิ่งที่นับเป็นการเขียนของตัวแม่ (`BUG-036`)**
- `push`, `pop`, `insert`, `Insert`, `Remove` และการย้าย container (`w := v`) นับเหมือนการกำหนดค่า รวมถึงที่อยู่ในอาร์กิวเมนต์ของ `spawn` เพราะตัวแม่เป็นผู้คำนวณ
- การเขียนที่อยู่ก่อน `spawn` ในลูปเดียวกันภายใน `@scope` ชนกับ task ของรอบก่อน → `E0204`; ค่าที่ถูกคัดลอกเข้า task แล้ว เช่น จำนวนเต็ม ไม่นับ
- `defer` ของบล็อกข้างใน `@scope` ทำงานก่อนรอ task จึงนับด้วย ส่วน `defer` ของ `@scope` เองทำงานหลังรอ task จึงไม่นับหากอยู่ก่อน `spawn`
- ค่าชั่วคราวในอาร์กิวเมนต์ เช่น `spawn f(make())` และ `spawn f(make().v)` เป็นของ task และถูกคืนเมื่อฟังก์ชันจบ (`BUG-073`)
- container หรือ `@arena` ที่ประกาศในบล็อกข้างใน `@scope` ถูกคืนก่อนรอ task จึงให้ `spawn` ยืมไม่ได้ → `E0209`; ให้ส่งแบบ `move` ประกาศในชั้นนอกสุดของ `@scope` หรือครอบด้วย `@scope` ข้างใน

### 3.2 ตัดสินจากหน่วยความจำ ไม่ใช่จากชื่อ (`D-045`)
- ชื่ออื่นของข้อมูลเดิม (ตัวแปรที่สอง, ช่วง, ฟิลด์, `rows[i]`, `&a[0]`, ค่าคืนของฟังก์ชัน) นับเป็นข้อมูลเดียวกัน → `E0204`
- ฟังก์ชันที่แก้ slice โดยไม่ประกาศ `inout` นับเป็นการเขียน ทั้งใน `spawn` และเมื่อตัวแม่เรียก รวมถึงที่เขียนผ่านฟังก์ชันอื่น
- ฟังก์ชันที่ใช้สองพารามิเตอร์คนละ task รับข้อมูลก้อนเดียวกันเป็นทั้งสองตัวไม่ได้ ตรวจที่จุดเรียก
- slice ที่จองในรอบของลูปและไม่ได้เก็บไว้นอกลูป เป็นคนละก้อนในแต่ละรอบ จึงใช้แบบหนึ่ง task ต่อหนึ่ง slice ได้
- **ส่งเข้า `Channel` คือยกให้ผู้รับ (`D-046`):** หลัง `ch.send(move a)` การใช้ข้อมูลเดิมผ่านชื่ออื่นเป็น `E0204` จนกว่าทั้งบล็อกที่ประกาศ `ch` และ `@scope` ที่ครอบอยู่จะจบ (ถ้า `ch` เป็นพารามิเตอร์คือจนจบฟังก์ชัน) ส่งข้อมูลของพารามิเตอร์ได้เมื่อประกาศ `move` เท่านั้น และค่าจาก `recv` เป็นของผู้รับคนเดียว
- **หยาบโดยตั้งใจ:** `rows[0]` กับ `rows[1]` ที่เป็น slice ถือเป็นก้อนเดียวกัน

### 3.3 ข้อห้ามเชิงตำแหน่ง
- `spawn` นอกบล็อก `@scope` → **`E0250`** (`spawn_outside_scope`)
- `spawn` ภายในบล็อก `defer { ... }` → **`E0213`** (`invalid_control_flow_in_defer`)
- `spawn` ที่ operand ไม่ใช่การเรียกฟังก์ชันโดยตรง (เช่น expression อื่นหรือ method call ที่ไม่ได้รองรับ) → **`E0252`** (`invalid_spawn_target`)

### 3.4 แบ่ง slice ก้อนเดียวให้หลาย task (`D-047`)
สองช่วงของ slice ตัวเดียวกันใช้พร้อมกันได้เมื่อพิสูจน์ได้ว่าจุดจบของช่วงหนึ่งไม่เกินจุดเริ่มของอีกช่วง ใช้กับ `spawn`, การอ่านเขียนของตัวแม่, `send` และพารามิเตอร์ที่ต้องแยกกันตาม §3.2

```vex
k := usize(100)
full := a.len / k * k
@scope {
    for var i usize = 0; i + k <= full; i += k {
        spawn fill(a[i:i+k])
    }
    spawn fill(a[full:])
}
```

- **ขอบ:** ตัวเลขคงที่, ชื่อที่ประกาศด้วย `:=` หรือพารามิเตอร์ `let`, การคำนวณจากสองอย่างนี้, `a.len` และขอบที่เว้นไว้; `a[n]` คือช่วง `a[n:n+1]` ขอบที่เป็น `var` ใช้ไม่ได้ ยกเว้นเมื่อเทียบสองอาร์กิวเมนต์ของการเรียกเดียวกัน (`D-051`, [02-safety.md](02-safety.md) §4.3)
- **ลำดับของขอบ:** รู้จากตัวเลข, นิพจน์ที่เหมือนกัน, `n` กับ `n + ตัวเลข` และช่วงที่ตัดไปแล้วในบล็อกเดียวกันหรือบล็อกที่ครอบอยู่ เช่น หลัง `a[q:2*q]` รู้ว่า `q <= 2*q`
- **ลูป:** `i += k` คู่กับ `a[i:i+k]` ได้คนละช่วงทุกรอบ เมื่อ body ไม่แก้ `i` และตัดช่วงที่ชั้นนอกสุดของ body โดยไม่มี `continue` ก่อนหน้า
- **slice เดียวกัน:** ต้องตัดจากตัวแปรหรือฟิลด์ชื่อเดียวกันที่ไม่ได้รับค่าใหม่ใน `@scope`; `l := a[:n]` จำช่วงไว้ แต่ช่วงของช่วงไม่จำ
- **สมาชิก** ต้องไม่มี slice หรือ pointer ข้างใน
- **`inout` ในลูป:** `spawn f(inout a[i:i+k])` และ `spawn f(inout a[i])` ใช้กฎเดียวกัน แต่ละ task มีช่วงของตัวเอง

---

## 4. `@arena`, อายุหน่วยความจำ และ `INH-002` (`04-lifetimes.md`, `D-037`)

1. **อ่าน `@arena` ชั้นนอกได้แบบ zero-copy:** child task อ่านค่า `let` จาก `@arena` ที่ครอบ `@scope` ได้โดยไม่ต้องคัดลอก เพราะ `@scope` บังคับ join ทุก task ให้จบก่อน `@arena` ชั้นนอกจะออกเสมอ
2. **ห้ามจองจาก `@arena` ชั้นนอกภายใน child task:** bump pointer ของแต่ละ `@arena` เป็น `threadlocal` เพื่อเลี่ยง lock บน hot path — หาก child task ต้องการจอง memory ต้องเปิด `@arena(...)` ของตัวเองข้างใน
3. **`Task[T]`:**
   - เป็น owned handle ที่ผูกอายุกับ `@scope` ที่สร้าง
   - ห้าม `return`, `?`, assign ออกนอก `@scope`, หรือส่งเข้า `Channel[T]` → **`E0209`**
   - เรียก `.join()` ได้ครั้งเดียว (consume `Task[T]`) เรียกซ้ำ → **`E0208`**
   - หากไม่ได้เรียก `.join()` ก่อนจบ `@scope` คอมไพเลอร์ยังคง join task นั้นให้จบเสมอ (ละทิ้งผลลัพธ์อย่างปลอดภัยโดยคืน owned value ถ้ามี)
4. **`CancelToken`:**
   - เป็น Copy handle ที่ผูกอายุกับ `@scope` ที่สร้าง ห้ามหลุดออกนอก `@scope` → **`E0209`**
5. **อายุของค่าคืนจาก `t.join()`:** ใช้กฎเดียวกับการเรียกฟังก์ชันปกติใน [04-lifetimes.md](04-lifetimes.md) §3 (สืบทอด `Sources` จากอาร์กิวเมนต์ของ `spawn` ที่มีชนิดถือหน่วยความจำร่วมกับผลลัพธ์)
6. **Taint ของ `@arena(..., zero_on_free)` (`INH-002`):** ส่งต่อข้าม `spawn`, `t.join()`, และ `Channel[T]` เหมือนการเรียกฟังก์ชันปกติ — ห้าม `dbg(...)` หรือ log payload ที่ติด taint (`E0221`)

### 4.1 แถวบังคับใน `lifetime_matrix.rs` (ตาม `04-lifetimes.md` §5)
ก่อน merge โค้ด **M1** และ **M2** ต้องเพิ่มแถวต่อไปนี้ใน [lifetime_matrix.rs](../../crates/vex-sema/tests/lifetime_matrix.rs) โดยทุกแถวต้องมีคู่ปลอดภัยที่ต่างกันเฉพาะอายุเริ่มต้น:
- `Task[T]` หลุดออกนอก `@scope` (`return`, assign ออกนอก, ส่งเข้า `Channel`) → `E0209`
- `CancelToken` หลุดออกนอก `@scope` (`return`, assign ออกนอก) → `E0209`
- `t.join()` คืนค่าที่อ้างอิงอาร์กิวเมนต์จาก `@arena` ชั้นในหรือ `&local` → `E0209`
- `ch.send(move v)` เมื่อ `v` มีอายุผูกกับ `@arena` ชั้นในหรือ `&local` ที่สั้นกว่า `ch` → `E0209`

---

## 5. ลำดับ Cleanup (`defer × @arena × @scope × ?`), Cancellation และ Panic

### 5.1 ลำดับการออกจาก `@scope` (ทุกเส้นทาง: จบปกติ, `return`, `?`, `break`, `continue`)
1. ตั้ง **atomic cancel flag** ของ `@scope` (เมื่อออกก่อนกำหนดหรือมี child panic)
2. **รอ join ทุก child task ที่ยังไม่จบให้ครบ** — child แต่ละตัวต้องรัน `defer` → `@arena` (รวม `volatile` wipe ของ `zero_on_free`) ของตัวเองให้จบสมบูรณ์ **ห้ามบังคับ kill thread กลางคัน**
3. รัน `defer` และคืน `@arena` ที่อยู่ในขอบเขต `@scope` / ชั้นนอกตามลำดับ LIFO เดิม (`D-013`)

### 5.2 Cooperative Cancellation (`CancelToken`)
- `tok.is_cancelled() bool` อ่าน atomic flag แบบ relaxed/acquire โดยไม่บล็อก
- `tok.cancel()` ตั้ง flag เป็น `true` ให้ sibling ทุกตัวใน `@scope` เดียวกันเห็นได้ทันที
- ไม่มี async exception และไม่มี hidden cancellation point นอกเหนือจากการเช็กของโปรแกรมและการปิด/คืน error ของ `Channel`

### 5.3 Panic (`E0910`) ใน Child Task
- เมื่อ child task เกิด runtime panic (`E0910`/`E0911` หรือ `t.Fail` ใน `vex test`):
  1. บันทึกรายงาน panic ลง slot เฉพาะของ child task (ไม่เขียนแทรกกันบน `stderr`)
  2. ตั้ง cancel flag ของ `@scope` เพื่อแจ้ง sibling ตัวอื่น
  3. Parent รอ join ทุก sibling ให้จบอย่างสะอาด (cleanup `defer` และ `zero_on_free` ครบ)
  4. Parent ส่งต่อรายงาน panic ตัวแรกออกสู่ runtime (ทำให้พฤติกรรมตรงกันทุกโหมด: `vex run` JIT, `vex test` และ `vex build` AOT ตาม `D-039`)

---

## 6. สัญญาระดับ Runtime (`rt/vexrt.zig`, `D-039`)

เขียนเพียงชุดเดียวใน [vexrt.zig](../../crates/vex-backend-cranelift/rt/vexrt.zig) ด้วย POSIX threads (`pthread_create`, `pthread_join`, `pthread_exit`) และ `std.atomic.Value`; ล็อกและการหลับรอของ `Channel` ใช้ futex บน Linux และ `pthread_mutex_t`/`pthread_cond_t` บน macOS:

1. **Invariant การโอน `Live` list ข้าม thread (สำคัญมาก):**
   - เมื่อ `move` owned container (`Vec`/`Map`/`SlotMap` รวมถึงที่ซ้อนอยู่ใน `struct`/`enum`/`Result`) ข้าม `spawn` หรือ `Channel.send`:
     - **ฝั่งผู้ส่ง:** ต้อง detach node ออกจาก `threadlocal var live` ของ thread ผู้ส่งก่อนส่งมอบ
     - **ฝั่งผู้รับ:** ต้อง reattach node เข้า `threadlocal var live` ของ thread ผู้รับเมื่อเริ่ม task หรือรับจาก channel
   - ป้องกันการแก้ linked list `live` พร้อมกันจากหลาย thread และป้องกัน use-after-free ตอน `__vex_rt_cleanup`
2. **สแตกของ task:** 2 MB ทุกระบบ ไม่ขึ้นกับ `ulimit -s` (thread หลักใช้ค่าของระบบตามเดิม) การเรียกซ้อนที่ลึกเกินสแตกหยุดโปรแกรมด้วย `SIGSEGV` เหมือน thread หลัก ใน dev build ฟังก์ชันเล็กเรียกซ้อนได้เกิน 10,000 ชั้น
3. **Thread-local isolation บน hot path:**
   - `kept`, `err_trace`, `exec_trace`, และ arena bump pointers ยังคงเป็น `threadlocal` ไม่มี lock บน hot path ของโค้ดปกติ
   - เมื่อเริ่ม child thread ให้ลงทะเบียน panic receiver ภายใน thread นั้น และเมื่อจบ child thread ให้คืน `kept` ของ child นั้นทันที
4. **Bounded `Channel[T]`:**
   - `chan_new(cap)` จอง ring buffer ขนาดคงที่ `cap * sizeof(T)` เพียงครั้งเดียว (`cap == 0`, multiplication overflow, หรือจองไม่พอ → panic **`E0910`** แบบ fail-closed)
   - ห้ามขยาย buffer หรือจอง heap เพิ่มระหว่าง `ch.send(...)`
   - `ch.send(move v)`: บล็อกเมื่อ buffer เต็ม; คืน `Err("channel closed")` หากปิดแล้ว
   - `ch.recv()`: บล็อกเมื่อ buffer ว่าง; คืน `Ok(v)` เมื่อมีค่า หรือ `Err("channel closed")` เมื่อปิดแล้วและไม่มีค่าเหลือค้าง
   - `ch.close()`: ตั้งสถานะปิดและ wake thread ที่รอทั้งหมด (เรียกซ้ำได้แบบ idempotent)
   - หาก `@scope` ที่ถือ channel เกิด panic/cancel กลางคัน ให้ปลุก thread ที่ค้างใน `send`/`recv` ด้วย error **`E0253`** / `"cancelled"` เพื่อไม่ให้ deadlock ระหว่างรอ join

---

## 7. ตาราง Error Codes

### รหัสเดิมที่นำกลับมาใช้ซ้ำ
| Code | กรณี |
|---|---|
| `E0204` | Data-race / exclusivity violation ข้าม `spawn` หรือตัวแม่ภายใน `@scope` |
| `E0208` | ใช้ตัวแปรหลัง `move` เข้า `spawn` / `Channel.send` หรือเรียก `t.join()` ซ้ำ |
| `E0209` | `Task[T]`, `CancelToken`, ค่าที่คืนจาก `t.join()`, หรือค่าใน `Channel.send` หลุดอายุที่ปลอดภัย |
| `E0213` | ใช้ `spawn` ภายในบล็อก `defer { ... }` |
| `E0221` | `dbg(...)` หรือ log ค่าที่ติด taint `@arena(..., zero_on_free)` ซึ่งส่งผ่าน `spawn`/`t.join()`/`Channel` (`INH-002`) |
| `E0910` | `chan_new(0)` / overflow / OOM หรือ runtime panic ที่ส่งต่อจาก child task |

### รหัสใหม่สำหรับ Concurrency (ต้องเพิ่ม EN/TH ใน `vex explain` ตอนลงมือทำ M1–M2)
| Code | Kind | ความหมาย |
|---|---|---|
| `E0250` | `spawn_outside_scope` | เรียก `spawn` นอกบล็อก `@scope` |
| `E0251` | `raw_pointer_crosses_spawn` | ส่ง raw pointer (`*const T`, `*mut T`) ข้าม `spawn` นอก `unsafe` (`P1`) |
| `E0252` | `invalid_spawn_target` | operand ของ `spawn` ไม่ใช่การเรียกฟังก์ชันโดยตรง |
| `E0253` | `channel_cancelled` | การรอ `send`/`recv` บน `Channel[T]` ถูกยกเลิกเพราะ `@scope` ออกก่อนกำหนดหรือเกิด panic |

---

## 8. เกณฑ์การยอมรับ (Acceptance Checklist)

### M1
- [x] Lexer/Parser รองรับ `@scope`, `@scope(tok)`, `spawn`, `Task[T]` พร้อม `E0250`–`E0252` และ `E0213`
- [x] `compile_fail` tests จับ data race (`inout`+`let`, `inout`+`inout`, slice root overlap, use-after-move, raw pointer นอก `unsafe`) พร้อม `suggested_edits`
- [x] แถวใหม่ของ `Task[T]`, `t.join()` ใน `lifetime_matrix.rs` พร้อมคู่ปลอดภัยผ่านครบ
- [x] ทดสอบ `Live` list transfer เมื่อ `move` `Vec`/`Map`/`SlotMap` ข้าม `spawn` และคืนหน่วยความจำครั้งเดียวไม่เกิด race/double-free
- [x] ทดสอบ child panic และ `@arena(..., zero_on_free)` wipe ครบก่อน parent ออก ทั้ง `vex run` (JIT), `vex test`, และ `vex build` (AOT)

### M2
- [x] `CancelToken` (`tok.is_cancelled()`, `tok.cancel()`) และแถว `CancelToken` ใน `lifetime_matrix.rs` ผ่านครบ
- [x] Bounded `Channel[T]` (`chan_new`, `send`, `recv`, `close`) ผ่าน producer/consumer stress test, closed/full/cancel และ `chan_new(0)` fail-closed (`E0910`)
- [x] `INH-002`: ค่าที่ติด taint `zero_on_free` ไม่รั่วผ่าน `dbg`/trace ทั้งข้าม `spawn` และ `Channel`
- [ ] `make verify` + `make vac-check` PASS
