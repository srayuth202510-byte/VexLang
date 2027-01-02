# `std/fs` โฟลเดอร์ ลบ เปลี่ยนชื่อ และเขียนต่อท้าย — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** โปรแกรม Vex สร้าง ไล่ดู ลบ เปลี่ยนชื่อ และเขียนต่อท้ายไฟล์ได้ด้วย `use std/fs` โดยไม่ต้องใช้ `ffi` หรือ `unsafe`

**Architecture:** เพิ่ม intrinsic เจ็ดตัวบนเส้นทางเดิมของ `D-056` (sema → `StdCall` → สอง backend → `vexrt.zig`) หกตัวใช้ `lower_fs_call` เดิมได้ทันที ส่วน `read_dir` จอง `@arena` เหมือน `text.from_utf8` และเก็บ `str` ลง `Vec` ของผู้เรียกเหมือน `push` จึงต้องใช้กฎ ownership ชุดเดียวกับ `push`

**Tech Stack:** Rust (`vex-sema`, `vex-ir`, สอง backend, `vex-cli`, `vex-diag`), Zig 0.17.1, Vex

**Spec:** `docs/vault/Decisions.md` `D-059` (ต่อจาก `D-056`)

## Global Constraints

- ลายเซ็นและข้อความ error ตรงกับตารางใน `D-059` และ `D-056` ทุกตัวอักษร; ข้อความใหม่คือ `"already exists"`, `"not a directory"`, `"directory not empty"`, `"different filesystem"`, `"invalid utf-8"`
- ไม่ใช้ `stat` เพราะ glibc รุ่นเก่าไม่มีสัญลักษณ์นี้
- runtime ไม่จอง heap เอง ยกเว้นการขยาย `Vec` ของผู้เรียก; ปิดไฟล์และโฟลเดอร์ทุกเส้นทาง
- ผลตรงกันทั้ง `vex run`, `vex build` และ `vex build --release`
- ไม่เพิ่ม dependency; comment เป็นภาษาไทย identifier เป็นภาษาอังกฤษ; diagnostic ใหม่ต้องมีทั้ง EN และ TH
- เทสต์ที่ต้องพึ่งสิทธิ์ไฟล์ใช้ `permissions_are_ignored()` เดิม ซึ่งพิมพ์ `SKIP` เมื่อเป็น root
- ทุก commit: รันเทสต์ของ task, `graphify update .`, commit แล้ว `make vac-check`; ปิดงานด้วย `make verify`
- commit ที่เพิ่มฟังก์ชัน runtime ต้องมี `Spec-Change:` ที่อ้าง `every_runtime_function_is_compared` ผลจึงเป็น `NEEDS_HUMAN` จนกว่าผู้ใช้อนุมัติก่อน merge

## Review Focus

1. `ENOTDIR` มีสองความหมาย: path นั้นเองเป็นไฟล์ หรือมีไฟล์อยู่กลางทาง (`a.txt/b`) ต้องได้ `not a directory` กับ "ไม่มีอยู่" ตามลำดับ (Task 2, 3)
2. symlink: `remove_file` ลบตัวลิงก์ไม่แตะปลายทาง, `remove_dir` บนลิงก์ไปโฟลเดอร์เป็น `not a directory`, ลิงก์ที่ปลายทางหายยังลบได้และ `create_dir` ทับได้ `already exists` (Task 2)
3. `read_dir` ล้มกลางทางเพราะชื่อไม่ใช่ UTF-8: `names` ต้องเท่าเดิม แม้ `Vec` ขยายไปแล้ว (Task 3)
4. ชื่อจาก `read_dir` หลุดจาก `@arena` ผ่าน `names.get(i)?` หรือผ่าน `names` ที่อยู่ชั้นนอก ต้องเป็น `E0209` (Task 3)
5. เขียนต่อท้ายจากหลายโปรแกรมพร้อมกัน: บรรทัดสั้นต้องครบทุกบรรทัด ไม่ทับกัน (Task 1)

## Interfaces ที่ใช้ร่วมกัน

```zig
// คืน tag: 0 คือ Ok, 1 คือ Err; out ใช้ FsResult เดิม
export fn __vex_fs_append_file(path_p: ?[*]const u8, path_l: u64, data_p: ?[*]const u8, data_l: u64, out: *FsResult) u8
export fn __vex_fs_is_dir(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8
export fn __vex_fs_create_dir(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8
export fn __vex_fs_remove_file(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8
export fn __vex_fs_remove_dir(path_p: ?[*]const u8, path_l: u64, out: *FsResult) u8
export fn __vex_fs_rename(from_p: ?[*]const u8, from_l: u64, to_p: ?[*]const u8, to_l: u64, out: *FsResult) u8
// เพิ่ม 2 คือ arena เต็ม, 3 คือหน่วยความจำไม่พอ
export fn __vex_fs_read_dir(arena: ?*Bump, path_p: ?[*]const u8, path_l: u64, names: ?*Vec, file: ?[*]const u8, file_len: u64, line: u32, col: u32, out: *FsResult) u8
```

```rust
// vex-ir StdOp
FsWriteFile { text: bool, append: bool },                 // param_types เดิม
FsIsDir, FsCreateDir, FsRemoveFile, FsRemoveDir,          // [Str]
FsRename,                                                 // [Str, Str]
FsReadDir,                                                // [Ptr (arena), Str, Ptr (Vec)]
```

ทุก task แก้ไฟล์ชุดเดียวกัน เรียกว่า **ไฟล์ของ std**: `crates/vex-sema/src/{lib,modules,ownership}.rs`, `crates/vex-ir/src/{ir,lower,verify}.rs`, `crates/vex-backend-cranelift/{rt/vexrt.zig,src/runtime.rs,src/jit.rs,src/lower.rs}`, `crates/vex-backend-llvm/src/lower.rs` และเทสต์ `crates/vex-cli/tests/{std_fs_acceptance,runtime_parity_acceptance}.rs`

---

### Task 1: `fs.append_file`

**Files:** ไฟล์ของ std

**Interfaces:**
- Consumes: `openFile`, `FsResult`, `CPath`, `lower_fs_call`, `check_files`, `count_program`
- Produces: `StdOp::FsWriteFile { text, append }`, `__vex_fs_append_file`
- Produces (Zig): `fn writeAll(path_p, path_l, data_p, data_l, mode: enum { replace, append }, out) u8` ซึ่งเป็นตัวเดิมของ `__vex_fs_write_file` ทั้งสอง export เรียกตัวนี้

- [ ] **Step 1: เขียนเทสต์ที่ยังไม่ผ่าน**
  - `append_file_adds_to_the_end`: ไฟล์ `ab` ต่อ `"ไทย"` ได้ `9` และเนื้อหา `abไทย`; ไฟล์ที่ไม่มีได้ไฟล์ใหม่; ต่อ `""` กับไฟล์ที่ไม่มีได้ `0` และไฟล์ว่าง; ต่อ `[]u8` `{0, 255}` และ `Vec[u8]` ได้ไบต์ตรง; ต่อผ่าน symlink แล้วยังเป็น symlink
  - `append_file_reports_why_it_failed`: `dir` ได้ `is a directory`; `none/b` ได้ `not found`; `""` ได้ `invalid path`; ไฟล์ mode `0o444` ได้ `permission denied`
  - `programs_appending_together_keep_every_line`: build โปรแกรมเดียวที่ต่อบรรทัด 20 ไบต์ 500 ครั้ง แล้วรันพร้อมกัน 4 ตัว ไฟล์ต้องมี 2,000 บรรทัดที่ครบทุกไบต์
  - `append_file_rejects_other_types`: `fs.append_file("a", 5)` เป็น `E0202` และข้อความ EN มี `` `fs.append_file` writes ``
- [ ] **Step 2:** `cargo test -p vex-cli --test std_fs_acceptance append` ต้องตกด้วย ``has no function `append_file` ``
- [ ] **Step 3: runtime** ใช้ `O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC` แทน `O_TRUNC`
- [ ] **Step 4: compiler** ใช้แขน `write_file` เดิมใน sema, `std_call_type` และ IR ร่วมกัน โดยใส่ชื่อฟังก์ชันจริงในข้อความ error
- [ ] **Step 5:** เพิ่มกรณี parity `file_append` (`calls: &["fs_append_file"]`) แล้วรัน `cargo test -p vex-cli --test std_fs_acceptance --test runtime_parity_acceptance` ต้องผ่าน
- [ ] **Step 6: Commit** `feat(std): append to files with fs.append_file (D-059)`

### Task 2: `is_dir`, `create_dir`, `remove_file`, `remove_dir`, `rename`

**Files:** ไฟล์ของ std, `docs/vault/Decisions.md`

**Interfaces:**
- Consumes: `FsResult`, `CPath`, `lower_fs_call`, `check_files`
- Produces (Zig): `fn isDir(path: [*:0]const u8) bool` และ `fn present(path: [*:0]const u8) bool` (มีอยู่จริง รวม symlink ที่ปลายทางหาย)
- Produces (เทสต์): `fn path_program(calls: &[&str]) -> String` ที่แต่ละ call พิมพ์ `ok true`, `ok false`, `ok` (ของ `rename`) หรือ `err <ข้อความ>` หนึ่งบรรทัด

- [ ] **Step 1: เขียนเทสต์ที่ยังไม่ผ่าน** โดย `setup` สร้าง `a.txt`, `dir`, `full/x`, `ld` → `dir`, `lf` → `a.txt`, `dang` → `gone` และ `verify` ตรวจสิ่งที่เหลือบนดิสก์จริง

  | เทสต์ | การเรียก | ผล |
  |---|---|---|
  | `is_dir_follows_links` | `dir`, `ld`, `.`, `/` | `ok true` |
  | | `a.txt`, `lf`, `dang`, `none`, `a.txt/b` | `ok false` |
  | | โฟลเดอร์ mode `0o000` | `ok true` |
  | | ของในโฟลเดอร์ mode `0o000` | `err permission denied` |
  | `create_dir_says_whether_it_created` | `new`, `ไทย` | `ok true` และเป็นโฟลเดอร์ |
  | | `dir`, `ld` | `ok false` |
  | | `a.txt`, `dang` | `err already exists` |
  | | `none/b`, `a.txt/b` | `err not found` |
  | `remove_file_removes_only_files_and_links` | `a.txt`, `lf`, `ld`, `dang` | `ok true`; `dir` กับของที่ `lf` ชี้ยังอยู่ (ลบ `lf` ก่อน `a.txt`) |
  | | `none`, `none/b`, `a.txt/b` | `ok false` |
  | | `dir`, `ld/` | `err is a directory` |
  | `remove_dir_removes_only_empty_directories` | `dir` | `ok true` |
  | | `none`, `a.txt/b` | `ok false` |
  | | `full` | `err directory not empty` และ `full/x` ยังอยู่ |
  | | `a.txt`, `ld`, `dang` | `err not a directory` |
  | `rename_replaces_in_one_step` | `a.txt` → `b.txt` ที่มีของเดิม, `dir` → `dir2`, `a` → `a` | `ok` และเนื้อหาเป็นของต้นทาง |
  | | `none` → `z`, `a.txt/b` → `z`, `a.txt` → `none/z` | `err not found` |
  | | `a.txt` → `dir` | `err is a directory` |
  | | `dir` → `a.txt` | `err not a directory` |
  | | `dir` → `full` | `err directory not empty` |
  | `path_functions_reject_bad_paths` | ทั้งห้าตัวกับ `""`, `"a\0b"`, ยาว 5,000; `rename` ลองทั้งสองตำแหน่ง | `err invalid path` |
  | `path_functions_report_missing_permission` | สี่ตัวที่แก้ไขในโฟลเดอร์ mode `0o555` | `err permission denied` |
  | `rename_reports_another_filesystem` | จากโฟลเดอร์เทสต์ไป `/dev/shm/vex_fs_<pid>`; `SKIP` เมื่อไม่มีหรือ `st_dev` เท่ากัน | `err different filesystem` และต้นทางยังอยู่ |

- [ ] **Step 2:** `cargo test -p vex-cli --test std_fs_acceptance` ต้องตกเฉพาะเทสต์ใหม่ด้วย `has no function`
- [ ] **Step 3: runtime**
  - `isDir`: `access(path ++ "/", F_OK) == 0` (ลองบน Linux แล้ว: ได้จริงแม้โฟลเดอร์ mode `0o000`, ไฟล์ได้ `ENOTDIR`); buffer ต้องเผื่อหนึ่งไบต์สำหรับ `/`
  - `present`: `access` สำเร็จ หรือ `readlink` สำเร็จ
  - แปลง errno ต่อฟังก์ชัน ที่เหลือใช้ `FsResult.fail`:

    | ฟังก์ชัน | errno | ผล |
    |---|---|---|
    | `is_dir` | `ENOENT`, `ENOTDIR` | `Ok(false)` |
    | `create_dir` | `EEXIST`, `EISDIR` | `isDir` → `Ok(false)` ไม่งั้น `already exists` |
    | `remove_file` | `ENOENT` | `Ok(false)` |
    | | `EISDIR`, `EPERM`, `ENOTDIR` เมื่อ `isDir` | `is a directory` (macOS คืน `EPERM`) |
    | | `ENOTDIR` ที่เหลือ | `Ok(false)` |
    | `remove_dir` | `ENOENT` | `Ok(false)` |
    | | `ENOTDIR` | `present` → `not a directory` ไม่งั้น `Ok(false)` |
    | | `ENOTEMPTY`, `EEXIST` | `directory not empty` |
    | `rename` | `EXDEV` | `different filesystem` |
    | | `ENOTEMPTY`, `EEXIST` | `directory not empty` |
    | | `ENOTDIR` เมื่อ `isDir(from)` และ `present(to)` | `not a directory` |

- [ ] **Step 4: compiler** สี่ตัวแรกใช้แขน `exists` ร่วมกัน คืน `Result[bool, str]`; `rename` คืน `Result[void, str]` ใช้ `intern_result(IrType::Void, IrType::Str)` เหมือน `Channel.send`
- [ ] **Step 5:** เพิ่มกรณี parity `directories` และ `file_rename` แล้วรันเทสต์สองไฟล์ต้องผ่าน
- [ ] **Step 6:** แก้แถว `"not a directory"` ในตาราง `D-059` ให้รวม `rename` โฟลเดอร์ไปทับไฟล์ ซึ่งร่างเดิมไม่ได้พูดถึง
- [ ] **Step 7: Commit** `feat(std): create, remove and rename paths in std/fs (D-059)`

### Task 3: `fs.read_dir`

**Files:** ไฟล์ของ std, `crates/vex-sema/tests/lifetime_matrix.rs`

**Interfaces:**
- Consumes: `isDir`, `present`, `check_files`, `check_rejected`, `__vex_arena_copy_str`, `__vex_vec_push`
- Produces: `StdOp::FsReadDir`, `__vex_fs_read_dir`
- Produces (ownership): `fn store_in_container(&mut self, base: &Expr, values: &Sources, tainted: bool, span: &Span)` แยกจากแขน `Insert | push | insert` ของ `check_call` โดยไม่เปลี่ยนพฤติกรรม แล้วใช้ร่วมกับ `read_dir`

- [ ] **Step 1: เขียนเทสต์การทำงานที่ยังไม่ผ่าน**
  - `read_dir_lists_names_in_byte_order`: โฟลเดอร์ที่มี `b`, `a`, `B`, `ไทย`, `.hidden` และโฟลเดอร์ `sub` ได้ `6` และลำดับ `.hidden B a b sub ไทย`; โฟลเดอร์ว่างได้ `0`; ผ่าน symlink ได้เหมือนกัน
  - `read_dir_keeps_earlier_names`: `names` มี `"z"` อยู่แล้ว เรียกสองโฟลเดอร์ต่อกัน ได้ `z` ตามด้วยสองชุดที่เรียงแยกกัน
  - `read_dir_reports_why_it_failed`: `none` และ `a.txt/b` ได้ `not found`; `a.txt` ได้ `not a directory`; `""` ได้ `invalid path`; mode `0o000` ได้ `permission denied`; `names.len()` เท่าเดิมทุกกรณี
  - `read_dir_rejects_names_that_are_not_utf8` (`#[cfg(target_os = "linux")]`): 20 ชื่อปกติกับชื่อไบต์ `0xff` หนึ่งชื่อ และ `vec_new(1)` ที่มี `"z"`: ได้ `invalid utf-8`, `len()` เป็น `1` และสมาชิกยังเป็น `z`
  - `read_dir_handles_ten_thousand_files`: ได้ `10000` ชื่อแรก `f00000` ชื่อท้าย `f09999`
  - `read_dir_stops_when_the_arena_is_full`: `@arena(8)` กับชื่อยาว 20 ไบต์หยุดด้วย `E0910` ข้อความ `arena capacity exceeded` ที่บรรทัดของการเรียก
- [ ] **Step 2: เขียนเทสต์ ownership ที่ยังไม่ผ่าน** แต่ละข้อรัน `vex check`

  | เทสต์ | โค้ด | ผล |
  |---|---|---|
  | `names_must_be_a_mutable_vec_of_str` | `Vec[u8]` / `:=` และพารามิเตอร์ `let` / ไม่ใส่ `inout` | `E0202` / `E0205` / `E0204` |
  | `read_dir_needs_an_arena` | เรียกนอก `@arena` | `E0202` |
  | `names_cannot_outlive_the_arena` | `names` ประกาศนอก `@arena` / พารามิเตอร์ `inout` / คืน `names.get(0)?` จากฟังก์ชัน | `E0209` |
  | | `names` และ path จาก `arena_str` อยู่ใน `@arena` เดียวกัน | ผ่าน |
  | | `names` ชั้นใน, path จาก `@arena` ชั้นนอก | ผ่าน |
  | `tasks_cannot_list_into_one_vec` | `spawn` ที่อ่าน `names` แล้ว parent เรียก `read_dir(.., inout names)` ใน `@scope` เดียวกัน | error เดียวกับ `names.push("x")` |
  | `names_from_a_zeroed_arena_are_secret` | `@arena(1024, zero_on_free)` แล้ว `io.println(names.get(0)?)` | `E0221` เหมือน `text.from_utf8` |

  ใน `lifetime_matrix.rs` เพิ่ม `read_dir_stores_arena_text`: ตารางจุดเก็บ `{Vec ในตัวแปร, ฟิลด์ V.v}` × `{@arena เดียวกัน, ชั้นนอก}` × `{ใช้ข้างใน, เก็บลงตัวแปรชั้นนอก}` โดยมีคู่ปลอดภัยทุกแถว
- [ ] **Step 3:** รันสองไฟล์เทสต์ ต้องตกเฉพาะเทสต์ใหม่
- [ ] **Step 4: runtime**
  - `opendir` แล้ววน `readdir` โดยตั้ง `errno = 0` ก่อนทุกครั้ง เพราะ `null` แปลว่าจบหรือล้มก็ได้; บน macOS x86_64 ใช้สัญลักษณ์ `opendir$INODE64` และ `readdir$INODE64`; `defer closedir`
  - ข้าม `.` กับ `..` ตรวจ UTF-8 คัดลอกด้วย `__vex_arena_copy_str` แล้ว `__vex_vec_push`
  - จำ `len` เดิมไว้ และคืนค่านั้นทุกครั้งที่ไม่ใช่ `Ok`; พื้นที่ arena ที่ใช้ไปแล้วไม่คืน เพราะโค้ดที่คอมไพล์ถือว่าพื้นที่ใหม่เป็นศูนย์
  - เรียงเฉพาะช่วงที่ต่อใหม่ด้วย `std.mem.sortUnstable` และ `std.mem.lessThan(u8, ..)`
  - `ENOTDIR` เป็น `not a directory` เมื่อ `present(path)` ไม่งั้น `not found`
  - `names` เป็น `null` (ยังไม่ถูกสร้าง) ไม่ต่ออะไรและได้ `Ok(0)` ให้ตรงกับ `push`
- [ ] **Step 5: sema** `require_arena("fs.read_dir", span)`; `std_param_modes` คืน `[Let, Inout]`; ตรวจ `names` ด้วย `check_inout_arg` ต้องเป็น `Vec[str]`
- [ ] **Step 6: ownership** ในแขน `std_module_alias` ของ `check_call` ถ้าเป็น `fs.read_dir` ให้เรียก `store_in_container` ด้วย `self.allocation(call, Some(Type::Str))` และ taint ตาม `zero_on_free` ของ region ชั้นใน ไม่ส่งที่มาของ path เพราะไม่ได้เก็บ path; แก้ comment ที่บอกว่า std ไม่เก็บอะไรลง `inout`
- [ ] **Step 7: IR และ backend** ใส่ arena handle ตัวแรกเหมือน `TextFromUtf8`; ส่ง handle ของ `Vec` ตรงๆ ไม่แปลงเป็น `VecBytes`; tag 2 ใช้ `emit_check` `arena capacity exceeded` และ tag 3 ใช้ `out of memory` เหมือน `VecPush`
- [ ] **Step 8:** เพิ่มกรณี parity `directory_list` แล้ว `cargo test -p vex-sema -p vex-ir -p vex-cli` ต้องไม่มีตัวใดตก
- [ ] **Step 9: Commit** `feat(std): list directories with fs.read_dir (D-059)`

### Task 4: `vexctl` ใช้ `fs.create_dir`

**Files:**
- Modify: `tools/vexctl/main.vex`
- Test: `crates/vex-cli/tests/phase3_closeout_acceptance.rs` (`vexctl_drives_a_real_project`)

**Interfaces:**
- Consumes: `fs.create_dir`

- [ ] **Step 1: เพิ่มเทสต์ที่ยังไม่ผ่าน:** โปรเจกต์ที่ `target` เป็นไฟล์ `vexctl build` ต้องได้ stderr `vexctl: cannot create target: already exists\n` และ exit 1; โปรเจกต์ที่มี `target/` อยู่แล้ว build ได้
- [ ] **Step 2:** `cargo test -p vex-cli --test phase3_closeout_acceptance vexctl` ต้องตกที่ stderr
- [ ] **Step 3:** ลบ `mkdir` จาก `extern "C"` แล้วให้ `build` เรียก `fs.create_dir("target")`; `Err(why)` เรียก `fail(arena_str("cannot create target: ", why))` แล้วคืน `1`
- [ ] **Step 4:** `vex fmt --check tools/vexctl/main.vex`, `vex build --locked` ของ `vexctl` (manifest ไม่เปลี่ยน จึงไม่ต้องแก้ `vex.lock`) และคำสั่งใน Step 2 ต้องผ่าน
- [ ] **Step 5: Commit** `refactor(vexctl): create target with std/fs (D-059)`

### Task 5: เอกสารและคู่มือ AI

**Files:**
- Modify: `crates/vex-diag/src/guide.rs` (ราวบรรทัด 420 และ 432), `skills/vex/SKILL.md`, `std/README.md`, `docs/spec/03-usability.md` §2 และ §4, `docs/vault/Decisions.md` (ผลหลังทำจริงใน `D-059`)
- Test: `crates/vex-cli/tests/guide_and_skill_acceptance.rs`

- [ ] **Step 1: เพิ่มเทสต์ที่ยังไม่ผ่าน** ใน `guide_and_skill_teach_std_fs`: บรรทัด `` `std/fs`: `` ทั้งสามที่ต้องมี `` `append_file( ``, `` `read_dir( ``, `` `is_dir( ``, `` `create_dir( ``, `` `remove_file( ``, `` `remove_dir( ``, `` `rename( `` และ `` `Ok(false)` ``
- [ ] **Step 2:** `cargo test -p vex-cli --test guide_and_skill_acceptance` ต้องตกที่เทสต์นี้
- [ ] **Step 3:** เขียนเอกสาร ทุกที่ต้องบอกสี่เรื่อง: `Ok(false)` แปลว่าไม่มีอะไรต้องทำ, ชื่อจาก `read_dir` อยู่ใน `@arena`, `remove_dir` ลบเฉพาะโฟลเดอร์ว่าง และ `rename` แทนที่ปลายทาง; skill ใส่ตัวอย่างไล่ลบ `.tmp` กับเขียนแล้ว `rename` จาก `D-059` และต้องรันผ่านจริง
- [ ] **Step 4:** คำสั่งใน Step 2 ต้องผ่าน แล้ว `make verify` ต้องเขียวทั้งหมด
- [ ] **Step 5: Commit** `docs(std): teach folders, delete, rename and append in std/fs (D-059)` แล้ว `make vac-check VAC_BASE=<commit ก่อน Task 1>`
