---
name: vex
description: Guide for writing, checking, running, building, and testing VexLang (.vex) programs using the `vex` CLI (Go-style syntax, Thai/UTF-8 identifiers, generics, enum/match, local ownership/exclusivity, @arena/zero_on_free, SlotMap/Handle, Vec/Map, Result/?, defer, contracts, modules, and Positive Evidence testing).
---

# VexLang Authoring Skill

Use this skill when writing or repairing `.vex` source code or `*_test.vex` test files. (Compiler-internal contributor rules live separately in `AGENTS.md`.)

## CLI Commands (Agent-Friendly)

```bash
vex guide [topic] [--format=text|json] [--lang=en|th]
vex explain <code> [--format=text|json] [--lang=en|th]
vex check <file.vex> [--release] [--format=json] [--lang=en|th]
vex run <file.vex> [--release] [--trace] [--trace-arena]
vex build <file.vex> [-o <out>] [--release]
vex test [path] [-f <substring>] [--trace] [--trace-arena] [--format=json] [--lang=en|th]
vex fmt [file...] [--check | -w]
vex inspect <file.vex> [--unsafe] --json
vex graph [file|dir] --json
```

In a project (a folder with `vex.toml`), `check`, `run`, `build` and `test` also take `--locked`.

Built-in guide topics: `syntax`, `types`, `ownership`, `arena`, `errors`, `slotmap`, `modules`, `std`, `testing`.

## Recommended Edit-Check-Repair Loop

1. If unsure about a Vex rule, query `vex guide <topic> --format=json` (zero guesswork).
2. Run `vex check <file.vex> --format=json`.
3. On error, apply the returned `suggested_edits` (exact `file:line:col` + byte span) and query `vex explain <code> --format=json` when you need the rule and bad/good examples.
4. Run `vex test [path] --format=json` and verify `"ok": true` AND `"tests_ran" > 0`. (Note: `vex test` has `retries = 0` and fails closed with `E0920` when 0 tests ran.)

## Complete Example

```vex
package main

use std/io

type Shape enum {
    Empty
    Circle(i64)
    Rect(i64, i64)
}

func area(s Shape) Result[i64, str]
    requires s.tag < 3
{
    match s {
        Circle(r) { return Ok(3 * r * r) }
        Rect(w, h) { return Ok(w * h) }
        Empty { return Err("empty shape") }
    }
}

func main() Result[void, str] {
    io.println("area = ", area(Shape.Rect(6, 7))?)
    match area(Shape.Empty) {
        Ok(_) { return Err("expected a failure") }
        Err(msg) { io.println("error: ", msg) }
    }
    return Ok()
}
```

## Fast and Correct by Default

Use the standard library before writing your own version. It is tested and already fast.

- `std/slices`: `sort(inout a)`, `binary_search(a, x)`, `min(a)`, `max(a)`, `contains(a, x)`, `reverse(inout a)`. `sort` works in place, smallest first, and does not keep the order of equal values. `sort`, `binary_search`, `min` and `max` take numbers only. One NaN can leave a whole float slice unsorted, without an error: remove NaN (`x != x`) first.
- `std/math`: `min(a, b)`, `max(a, b)`, `clamp(x, lo, hi)`, `abs(x)` (one number type, `abs` signed only); `gcd(a, b)`, `isqrt(n)` on `u64`; `pow(base i64, exp u32)` returns a `Result`; `sqrt`, `floor`, `ceil`, `trunc`, `round` (halves away from zero), `is_nan`, `is_inf`, `pi()` on `f64`. `sin`, `cos` (radians), `exp`, `log` (natural) on `f64`, same digits on every machine. Do not call C `sqrt`: `vex` does not link libm.
- `std/strings`: `find(s, part)`, `contains(s, part)`, `starts_with(s, part)`, `ends_with(s, part)`, `trim(s)`, `split(s, sep, inout out)`, `parse_i64(s)`. Offsets are bytes and nothing is copied. `split` appends to a `Vec[str]` and returns the number of pieces. `parse_i64` rejects spaces, so `trim` first.
- `std/fs`: `read_file(path, inout buf)` fills a `[]u8` with the whole file and returns the byte count; `Err("file too large")` when it does not fit, so `buf` sets the limit. `read_to_vec(path, inout out, max_bytes)` appends the whole file to a growing `Vec[u8]` and checks `max_bytes` against new bytes only, restoring `out.len()` on any `Err` (`D-061`); keep secrets in `read_file` with `@arena(..., zero_on_free)`. `write_file(path, data)` takes `str`, `[]u8` or `Vec[u8]` and replaces the file; it is not atomic, so a failed write can leave part of it. `exists(path)` returns `Result[bool, str]`: an `Err` means it could not check. `append_file(path, data)` adds to the end and creates the file if needed. `read_dir(path, inout names)` appends the sorted names (no path, no `.` or `..`) to a `Vec[str]` and returns how many; the names live in the innermost `@arena`, so declare `names` in that block. `is_dir(path)`, `create_dir(path)` (one level), `remove_file(path)` and `remove_dir(path)` (empty directories only) return `Result[bool, str]`; `Ok(false)` from the last three means there was nothing to do. `rename(from, to)` returns `Result[void, str]` and replaces a file at `to`; write a new file and rename it over the old one to avoid a partial file. A project needs the capability `fs`, not `ffi` or `unsafe`.
- `std/process`: `run(args)`, `run_in(dir, args)`, `capture(args, inout out, inout err, max_bytes)` and `capture_in(dir, args, inout out, inout err, max_bytes)` run a program without a shell (`args` is `[]str` or `Vec[str]`) and return `Result[i32, str]` (`0..=255`, or `128 + signal`). `capture*` reads stdout and stderr together, connects stdin to `/dev/null`, kills the child and restores both `Vec[u8]` lengths on `Err("output too large")`. Secrets from `@arena(..., zero_on_free)` fail `E0221`. Needs capability `process` in a project (never bypassed by `--allow-process`) or `--allow-process` in single-file mode; `vex inspect --unsafe` reports `process_import` and `process_call` (`D-060`).
- `std/fmt`: format numbers with no capability needed (`D-062`). Appending to `inout out Vec[u8]`: `fixed(inout out, x, decimals)`, `int(inout out, n, width)`, `uint(inout out, n, width)`, `hex(inout out, n, width)`. Returning `str` in the innermost `@arena`: `fixed_str(x, decimals)`, `int_str(n, width)`, `uint_str(n, width)`, `hex_str(n, width)`. `fixed*` uses round half to even (`2.5` -> `2`, `3.5` -> `4`, `NaN`/`inf`/`-inf`/`-0.00`). `int*` counts `-` in `width`; `hex*` is lowercase.
- Build long text with `v.append_str(a, b, ...)` on a `Vec[u8]`: it takes the same values as `arena_str` and grows by itself. In a loop, `s = arena_str(s, x)` copies everything again each round and fills the arena. `append_str(65)` adds the text `65`; `push(65)` adds one byte, `A`. Then pass `v` to `fs.write_file(path, v)` or `text.from_utf8(v, 0, v.len())`. `append_str` needs no `@arena`.
- `find`, `binary_search`, `min`, `max`, `split` and `parse_i64` return a `Result` with a fixed message. There is no `-1`.

When speed matters (times measured with `--release`; your program will differ):

- Measure and ship with `--release`. Loops over slices and `Vec` ran 2 to 11 times faster than in a dev build.
- Call `slices.sort`. It sorted 2M random `i64` 3 times faster than a short hand-written quicksort.
- When the length is known, use `arena_alloc(n)` and index it. Filling and reading 100,000 numbers was 1.3 times faster than `push` and `get` on a `Vec`. Keep `Vec` for stacks and unknown lengths.
- When a function needs scratch memory many times, allocate it once in the caller and pass part of it: `work(inout buf[:n])`. This was 1.5 times faster than opening an `@arena` in every call. The memory is not cleared between calls.

```vex
package main

use std/collections
use std/io
use std/slices
use std/strings

func median(line str) Result[i64, str] {
    var parts Vec[str] = collections.vec_new(8)
    n := strings.split(line, ",", inout parts)?
    @arena(4KB) {
        var nums []i64 = arena_alloc(n)
        for var i usize = 0; i < n; i += 1 {
            nums[i] = strings.parse_i64(strings.trim(parts.get(i)?))?
        }
        slices.sort(inout nums)
        return Ok(nums[n / 2])
    }
}

func main() Result[void, str] {
    io.println("median = ", median("30, 4, 12")?)
    return Ok()
}
```

Build a report and write it to a file:

```vex
package main

use std/collections
use std/fs
use std/io

func main() i32 {
    var out Vec[u8] = collections.vec_new(1024)
    for var i i64 = 1; i <= 1000; i += 1 {
        out.append_str("row ", i, "\n")
    }
    match fs.write_file("/tmp/report.txt", out) {
        Ok(n) { io.println("wrote ", n, " bytes") }
        Err(e) {
            io.eprint("cannot write: ", e, "\n")
            return 1
        }
    }
    return 0
}
```

Read a file as text. `read_file` does not check UTF-8; `text.from_utf8` does, and copies into the `@arena`:

```vex
package main

use std/fs
use std/io
use std/text

func main() Result[void, str] {
    @arena(128KB) {
        var buf []u8 = arena_alloc(60000)
        _ = fs.write_file("/tmp/notes.txt", "first line\n")?
        used := fs.read_file("/tmp/notes.txt", inout buf)?
        match text.from_utf8(buf, 0, used) {
            Ok(notes) { io.print(notes) }
            Err(_) { return Err("notes.txt is not UTF-8") }
        }
    }
    return Ok()
}
```

Delete the `.tmp` files in a directory, then replace a file without ever leaving half of it:

```vex
package main

use std/collections
use std/fs
use std/io
use std/strings

func main() Result[void, str] {
    @arena(64KB) {
        _ = fs.create_dir("/tmp/vex_logs")?
        _ = fs.write_file("/tmp/vex_logs/a.tmp", "old")?
        var names Vec[str] = collections.vec_new(16)
        _ = fs.read_dir("/tmp/vex_logs", inout names)?
        for var i usize = 0; i < names.len(); i += 1 {
            name := names.get(i)?
            if strings.ends_with(name, ".tmp") && fs.remove_file(arena_str("/tmp/vex_logs/", name))? {
                io.println("removed ", name)
            }
        }
        _ = fs.write_file("/tmp/vex_logs/config.new", "level=1\n")?
        fs.rename("/tmp/vex_logs/config.new", "/tmp/vex_logs/config")?
    }
    return Ok()
}
```

## Core Language Rules

- **Bindings & Syntax:** Every file starts with `package <name>`. Use `pub` to export, `x := expr` for immutable, `var x [T] = expr` for mutable (must initialize, `E0206`). Thai/UTF-8 identifiers (`UAX #31` + NFC) are first-class; NFC/NFD collisions fail `E0201`. Only `for` loops exist (`for {}`, `for cond {}`, `for init; cond; post {}`); one with no condition and no `break` of its own needs no `return` after it if it contains a `return` or `?`.
- **Types & Math:** No implicit numeric conversions (`E0202`); cast explicitly with `T(expr)`. `+`, `-`, `*` trap overflow in dev (`E0910`); use `+%`, `-%`, `*%` for wrapping. Update in place with `x += y` (any arithmetic or bit operator, e.g. `<<=`, `+%=`); there is no `i++`. `~x` flips the bits of an integer (`flags & ~mask`); `bool` uses `!`. `==` compares numbers, `bool`, `str`, pointers and handles; for a struct or enum compare its fields or use `match` (`E0202`). `'a'` is one ASCII byte of type `u8`, so `s[i] == '-'` works; octal is `0o755`, and a leading zero (`0755`) is `E0104`. Built-in parameterized types: `Result[T, E]`, `[]T`, `SlotMap[T]`, `Handle[T]`, `Vec[T]`, `Map[K, V]`.
- **Generics & Enums:** `type Box[T] struct { val T }`, `type Maybe[T] enum { None; Some(T) }`, `func id[T](x T) T`. Function type arguments are always inferred (`id(1)`, never `id[i64](1)`; `E0212` if impossible); generic struct literals name them (`Box[i64] { val: 1 }`). Build variants with `Shape.Circle(7)`, `Maybe.Some(8)`, or `var m Maybe[i64] = Maybe.None`; `.tag` is `u32`.
- **Ownership & Exclusivity:** Parameters default to immutable `let`. Write `inout` (mutable place required, `E0205`) or `move` at **both** declaration and call site (`E0204`). Overlapping paths with `inout`/`move` fail `E0204`; disjoint struct fields (`p.x`, `p.y`) are allowed, and so is a slice or `str` length (`f(inout a, a.len)`), except in `spawn`. Provably disjoint parts of one slice may share a call: `f(inout a[:n], inout a[n:])`, `swap(inout a[i], inout a[i + 1])`, not `swap(inout a[i], inout a[k])`. In `@scope`, tasks and parent code may not reach the same memory when one writes, even via an alias or a function that writes a slice without `inout` (`E0204`); allocate one slice per task, or give tasks provably disjoint ranges of one: `a[:n]`/`a[n:]` with `n :=`, or `a[i:i+k]` in a loop stepping `i += k` (`var` bounds are rejected). Plain values (numbers, `bool`, `str`, structs of them) are copied at `spawn`, so `spawn f(i)` in a loop is fine. After `ch.send(move a)` other names of that memory are unusable too; sending parameter memory needs `move x`. Use-after-move / `MaybeMoved` / move-in-loop fail `E0208`. Returning `&local` / `&inout` or storing `&inout` in a struct fails `E0209`. `Vec`/`Map`/`SlotMap` and values holding them move implicitly on `:=`, `=`, `return` and `?` (`E0208` on reuse) and cannot be stored in another container or be slice elements (`[]Vec[i64]`, or `[]S` when `S` holds a `Vec`, fails `E0204`): keep all data in one `Vec` and store structs of `{ start, len }`.
- **Errors & `defer`:** `Ok(...)` / `Err(...)` use contextual `Result[T, E]`; postfix `?` requires exact error type `E`, and like `return` it fails `E0209` when the error may point into the current `@arena`, as in `parse(arena_str(..))?`: use `match` and return a literal, or open the `@arena` in the caller (`D-036`). `defer` runs LIFO before `SlotMapFree` and `@arena` exit; `return`/`?`/`break`/`continue` cannot escape `defer` (`E0213`). Read payloads with `match r { Ok(n) { ... } Err(msg) { ... } }` (also on `enum`; bare variant names, `_` skips a field, `else` takes the rest and comes last). Every case must be handled (`E0215`); bound names are immutable, containers inside them are read-only (`E0204`), and `match` is a statement, not a value (`D-028`). Error Return Trace is a zero-alloc 16-frame ring buffer storing only `(file, line, col)` (never payload).
- **Contracts:** `requires <bool>` / `ensures <bool>` lines go between the return type and `{` and see only parameters. Violations panic with `E0214` in dev builds; `--release` skips them.
- **Modules & Projects:** `use std/io`, `use calc` (loads `calc.vex` next to the file), `use lib/math`: one per line after `package`, no quotes, no `.vex` (`E0151`). Call through the last part, `calc.add(1, 2)`; only `pub` names are visible; cycles fail `E0230`. `vex.toml` needs `name` and `version`; in a project `unsafe`, `extern "C"`, `std/os`, `std/net`, `std/clock`, `std/fs`, `std/process` need the capabilities `unsafe`, `ffi`, `os`, `net`, `clock`, `fs`, `process` (`E0242`). Single-file mode denies `std/process` unless `--allow-process` is passed.
- **Arenas & Secrets (`INH-002`):** Use `@arena(size)` or `@arena(size, zero_on_free)` with `arena_alloc(len)` (contextual `[]T`) and `arena_str(a, b, ...)`, which joins `str`, numbers and `bool` into one `str`: `arena_str("target/", name)`. Arena values cannot escape the block (`E0209`); Copy scalars like `.len` or `buf[0]` may escape. `dbg(...)` on any data derived from `@arena(..., zero_on_free)` is forbidden (`E0221`). Pass `--trace-arena` (JIT) or `VEX_TRACE_ARENA=1` (AOT) for metadata-only JSON events.
- **`SlotMap[T]` & `Handle[T]`:** Create with `var m SlotMap[T] = slotmap_new(cap)` (or `slotmap_new(cap, zero_on_free)`). Methods: `m.Insert(val)`, `m.Remove(h)` (mutable receiver required, `E0205`), `m.Get(h)` (`Result[T, str]`), `m.Len()`. Handle fields: `h.index`, `h.generation` (`u32`). Stale handles report `E0911` with `created_at`/`removed_at` origin in dev (no payload) and `Err("stale handle")` in `--release`.
- **Storing Parameters (`D-033`):** A function that stores a `str`, slice or pointer from one parameter in another must take the target as `inout`: `func put(inout b []str, s str) { b[0] = s }`, called as `put(inout words, s)` or `put(inout words[0:2], s)`; otherwise `E0209`. The same holds for `*mut T` parameters (`D-034`). Numbers, literals and moves inside `b` need no `inout`.
- **Slicing (`D-032`):** `x[a:b]`, `x[a:]`, `x[:b]` on `str` (byte offsets) and `[]T` share memory with `x` and copy nothing. A range that is out of bounds or splits a UTF-8 character panics (`E0910`). A `str` slice has no trailing NUL: pass `arena_str(part).ptr` to C.
- **Printing & Bytes:** `io.print`/`io.println`/`io.eprint` (`use std/io`) take one or more `str`, number or `bool` values and add no spaces: `io.println("n = ", n)`. Floats print the shortest text that reads back exactly: `1.0`, `0.1`, `1e+16` (`D-031`). `text.from_utf8(buf, start, end)` (`use std/text`, inside `@arena` only) copies checked bytes of a `[]u8` and returns `Result[str, str]` (`D-029`). Its error is fixed text, so `?` may forward it.
- **Collections & OS:** `var v Vec[i64] = collections.vec_new(4)` (`push`, `pop`, `get`, `len`), `var m Map[str, i64] = collections.map_new(4)` (`insert`, `get`, `len`) with `use std/collections`; `get` and `pop` (removes the last element) return `Result[T, str]`. `os.args()`, `os.getenv(name)`, `os.exit(code)` with `use std/os` (under `vex run`, `os.args()` includes the `vex run <file>` arguments); `clock.now_ms()` with `use std/clock`.
- **Testing & Safety:** Put tests in `*_test.vex` as `func Test<Name>(inout t testing.T)` (optionally returning `Result[void, E]`) using `t.Assert(cond, msg)`, `t.Fail(msg)`, `t.eq(a, b)` and `t.must(result)`. `vex build` rejects `*_test.vex` (exit `64`, `E0001`). Wrap raw pointer dereferences and `extern "C"` calls in `unsafe { ... }` (`E0210`). `dbg(expr)` is forbidden in `--release` (`E0220`).

## Not Implemented Yet (Do Not Emit)

- `interface`, `switch`, `case`, `default`, `range`: reserved words (`E0106`). Use `match` and `for`.
- `import "path"`: replaced by `use path` (`E0151`).
- `match` on numbers, `str` or `bool`, guards, nested patterns, or `match` as a value.
- `str` concatenation with `+` (use `arena_str(a, b)`), replacing text, format strings, choosing the number of decimals, exponent literals such as `1e9` (`E0104`).
- Sorting `str` or structs (`<` takes numbers only), and passing a function as a value.
- Reading a file in pieces, appending to, deleting or renaming one, and making or listing directories.
- Global variables and network access (`net.tcp_connect` always returns `Err`).
