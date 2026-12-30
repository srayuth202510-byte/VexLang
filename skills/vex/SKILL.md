---
name: vex
description: Guide for writing, checking, running, building, and testing VexLang (.vex) programs using the `vex` CLI (Go-style syntax, Thai/UTF-8 identifiers, local ownership/exclusivity, @arena/zero_on_free, SlotMap/Handle, Result/?, defer, and Positive Evidence testing).
---

# VexLang Authoring Skill (Phase 1–2)

Use this skill when writing or repairing `.vex` source code or `*_test.vex` test files. (Compiler-internal contributor rules live separately in `AGENTS.md`.)

## CLI Commands (Agent-Friendly)

```bash
vex guide [topic] [--format=text|json] [--lang=en|th]
vex explain <code> [--format=text|json] [--lang=en|th]
vex check <file.vex> [--release] [--format=json] [--lang=en|th]
vex run <file.vex> [--release] [--trace-arena]
vex build <file.vex> [-o <out>] [--release]
vex test [path] [-f <substring>] [--trace-arena] [--format=json] [--lang=en|th]
```

Built-in guide topics: `syntax`, `types`, `ownership`, `arena`, `errors`, `slotmap`, `testing`.

## Recommended Edit-Check-Repair Loop

1. If unsure about a Vex rule, query `vex guide <topic> --format=json` (zero guesswork).
2. Run `vex check <file.vex> --format=json`.
3. On error, apply the returned `suggested_edits` (exact `file:line:col` + byte span) and query `vex explain <code> --format=json` when you need the rule and bad/good examples.
4. Run `vex test [path] --format=json` and verify `"ok": true` AND `"tests_ran" > 0`. (Note: `vex test` has `retries = 0` and fails closed with `E0920` when 0 tests ran.)

## Core Language Rules (Shipped in Phase 1–2)

- **Bindings & Syntax:** Every file starts with `package <name>`. Use `pub` to export, `x := expr` for immutable, `var x [T] = expr` for mutable (must initialize, `E0206`). Thai/UTF-8 identifiers (`UAX #31` + NFC) are first-class; NFC/NFD collisions fail `E0201`. Only `for` loops exist (`for {}`, `for cond {}`, `for init; cond; post {}`).
- **Types & Math:** No implicit numeric conversions (`E0202`); cast explicitly with `T(expr)`. `+`, `-`, `*` trap overflow in dev (`E0910`); use `+%`, `-%`, `*%` for wrapping. Built-in parameterized types: `Result[T, E]`, `[]T`, `SlotMap[T]`, `Handle[T]`.
- **Ownership & Exclusivity:** Parameters default to immutable `let`. Write `inout` (mutable place required, `E0205`) or `move` at **both** declaration and call site (`E0204`). Overlapping paths with `inout`/`move` fail `E0204`; disjoint struct fields (`p.x`, `p.y`) are allowed. Use-after-move / `MaybeMoved` / move-in-loop fail `E0208`. Returning `&local` / `&inout` or storing `&inout` in a struct fails `E0209`.
- **Errors & `defer`:** `Ok(...)` / `Err(...)` use contextual `Result[T, E]`; postfix `?` requires exact error type `E`. `defer` runs LIFO before `SlotMapFree` and `@arena` exit; `return`/`?`/`break`/`continue` cannot escape `defer` (`E0213`). Read payloads with `match r { Ok(n) { ... } Err(msg) { ... } }` (also on `enum`; bare variant names, `_` skips a field, `else` takes the rest and comes last). Every case must be handled (`E0215`); bound names are immutable, containers inside them are read-only (`E0204`), and `match` is a statement, not a value (`D-028`). Error Return Trace is a zero-alloc 16-frame ring buffer storing only `(file, line, col)` (never payload).
- **Arenas & Secrets (`INH-002`):** Use `@arena(size)` or `@arena(size, zero_on_free)` with `arena_alloc(len)` (contextual `[]T`) and `arena_str(s)`. Arena values cannot escape the block (`E0209`); Copy scalars like `.len` or `buf[0]` may escape. `dbg(...)` on any data derived from `@arena(..., zero_on_free)` is forbidden (`E0221`). Pass `--trace-arena` (JIT) or `VEX_TRACE_ARENA=1` (AOT) for metadata-only JSON events.
- **`SlotMap[T]` & `Handle[T]`:** Create with `var m SlotMap[T] = slotmap_new(cap)`. Methods: `m.Insert(val)`, `m.Remove(h)` (mutable receiver required, `E0205`), `m.Get(h)` (`Result[T, str]`), `m.Len()`. Handle fields: `h.index`, `h.generation` (`u32`). Stale handles report `E0911` with `created_at`/`removed_at` origin in dev (no payload) and `Err("stale handle")` in `--release`.
- **Printing & Bytes:** `io.print`/`io.println`/`io.eprint` (`use std/io`) take one or more `str`, integer or `bool` values and add no spaces: `io.println("n = ", n)`. Floats are rejected (`E0202`). `text.from_utf8(buf, start, end)` (`use std/text`, inside `@arena` only) copies checked bytes of a `[]u8` and returns `Result[str, str]` (`D-029`).
- **Testing & Safety:** Put tests in `*_test.vex` as `func Test<Name>(inout t testing.T)` (optionally returning `Result[void, E]`) using `t.Assert(cond, msg)` and `t.Fail(msg)`. `vex build` rejects `*_test.vex` (exit `64`, `E0001`). Wrap raw pointer dereferences and `extern "C"` calls in `unsafe { ... }` (`E0210`). `dbg(expr)` is forbidden in `--release` (`E0220`).

## Not Implemented Yet (Deferred to Phase 3–4 — Do Not Emit)

- User-defined generics (`type Box[T] struct`, `func id[T](...)` — rejected with `E0212`)
- `interface`, `switch`, `case`, `default`, `range` (reserved keywords — `E0106`; use `match` instead of `switch`)
- `vex fmt`, `vex inspect`, `vex graph` (return `E0900`)
- `vex.toml` / `vex.lock`, function contracts (`requires`/`ensures`), LLVM backend
