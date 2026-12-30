# VexLang Standard Library (`std/*`) — Phase 3 (`D-022`)

โมดูลมาตรฐานทั้ง 7 ตัวถูกติดตั้งในตัวคอมไพเลอร์ (`vex-sema` → `vex-ir` → `vex-backend-cranelift`)
โดยยังคงหลักการ **Zero Hidden Allocation**, **Explicit Capabilities (`D-019`)**, และ **Fail-Closed (`P1`)**

| โมดูล | Import | Capability | API หลัก |
|---|---|---|---|
| Text & Thai UTF-8 | `import "std/text"` | — | `utf8_byte_len(str) usize`, `utf8_codepoint_count(str) usize`, `utf8_grapheme_count(str) usize`, `grapheme_next(str, usize) usize`, `nfc(str) str`, `is_valid_utf8(str) bool` |
| I/O | `import "std/io"` | — | `print(str)`, `println(str)`, `eprint(str)`, `read_line() Result[str, str]` |
| Collections | `import "std/collections"` | — | `Vec[T]` (`vec_new(cap)`, `push`, `get`, `len`), `Map[K, V]` (`map_new(cap)`, `insert`, `get`, `len`) |
| Testing | `import "std/testing"` | — | `testing.T` (`Fail(str)`, `Assert(bool, str)`, `eq(a, b)`, `must(Result[T, E]) T`) |
| OS | `import "std/os"` | `os` (`E0242`) | `args() []str`, `getenv(str) Result[str, str]`, `exit(i32)` |
| Clock | `import "std/clock"` | `clock` (`E0242`) | `now_ms() u64` (deterministic `0, 1, 2, ...` ใน `vex test`) |
| Net | `import "std/net"` | `net` (`E0242`) | `tcp_connect(str) Result[i32, str]` (fail-closed ใน Phase 3) |

หมายเหตุ: `testing.T` ใช้งานได้ทั้งแบบระบุ `import "std/testing"` และใน `*_test.vex` เดิมของ Phase 2
