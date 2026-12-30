#!/usr/bin/env python3
"""GDB pretty-printers for VexLang types (`D-021`).

Usage inside GDB:
    source scripts/pretty/vex_gdb.py

Self-test (P5):
    python3 scripts/pretty/vex_gdb.py --self-test
"""

from __future__ import annotations

import sys

try:
    import gdb  # type: ignore
except ImportError:
    gdb = None


def _read_bytes_gdb(ptr_val, length: int) -> bytes:
    if length < 0:
        raise ValueError("negative length")
    if length == 0:
        return b""
    addr = int(ptr_val)
    if addr == 0:
        raise ValueError("null pointer with non-zero length")
    inferior = gdb.selected_inferior()
    return bytes(inferior.read_memory(addr, length))


def format_vex_str(ptr_addr: int, length: int, raw_bytes: bytes | None) -> str:
    if length < 0:
        return f"<invalid-str len={length}>"
    if length == 0:
        return '""'
    if ptr_addr == 0 or raw_bytes is None:
        return f"<null-str len={length}>"
    try:
        decoded = raw_bytes.decode("utf-8")
    except UnicodeDecodeError:
        return f"<invalid-utf8 len={length}>"
    escaped = decoded.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")
    return f'"{escaped}"'


def format_vex_slice(ptr_addr: int, length: int) -> str:
    if length < 0:
        return f"<invalid-slice len={length}>"
    return f"[]T {{ ptr=0x{ptr_addr:x}, len={length} }}"


def format_vex_result(tag: int, payload: str) -> str:
    if tag == 0:
        return f"Ok({payload})"
    if tag == 1:
        return f"Err({payload})"
    return f"<invalid-result-tag={tag}>"


def format_vex_slotmap(length: int, cap: int, zero_on_free: bool) -> str:
    # INH-002: แสดงเฉพาะ metadata เท่านั้น ห้าม dereference หรือพิมพ์ payload ภายใน SlotMap
    z = "true" if zero_on_free else "false"
    return f"SlotMap {{ len={length}, cap={cap}, zero_on_free={z} }}"


class VexStrPrinter:
    def __init__(self, val):
        self.val = val

    def to_string(self) -> str:
        try:
            ptr = int(self.val["ptr"])
            length = int(self.val["len"])
            raw = _read_bytes_gdb(ptr, length) if gdb is not None else self.val.get("_raw")
            return format_vex_str(ptr, length, raw)
        except Exception as exc:
            return f"<malformed-str: {exc}>"


class VexSlicePrinter:
    def __init__(self, val):
        self.val = val

    def to_string(self) -> str:
        try:
            ptr = int(self.val["ptr"])
            length = int(self.val["len"])
            return format_vex_slice(ptr, length)
        except Exception as exc:
            return f"<malformed-slice: {exc}>"


class VexResultPrinter:
    def __init__(self, val):
        self.val = val

    def to_string(self) -> str:
        try:
            tag = int(self.val["tag"])
            payload = str(self.val["payload"])
            return format_vex_result(tag, payload)
        except Exception as exc:
            return f"<malformed-result: {exc}>"


class VexSlotMapPrinter:
    def __init__(self, val):
        self.val = val

    def to_string(self) -> str:
        try:
            length = int(self.val["len"])
            cap = int(self.val["cap"])
            zero_on_free = bool(int(self.val["zero_on_free"]))
            return format_vex_slotmap(length, cap, zero_on_free)
        except Exception as exc:
            return f"<malformed-slotmap: {exc}>"


def _lookup(val):
    name = str(val.type.strip_typedefs())
    if name in ("vex_str", "str"):
        return VexStrPrinter(val)
    if name.startswith("vex_slice") or name.startswith("[]"):
        return VexSlicePrinter(val)
    if name.startswith("vex_result") or name.startswith("Result["):
        return VexResultPrinter(val)
    if name.startswith("vex_slotmap") or name.startswith("SlotMap["):
        return VexSlotMapPrinter(val)
    return None


if gdb is not None:
    gdb.pretty_printers.append(_lookup)


def _self_test() -> int:
    # 1. Thai UTF-8 str
    thai = "สวัสดีไทย".encode("utf-8")
    out = VexStrPrinter({"ptr": 0x1000, "len": len(thai), "_raw": thai}).to_string()
    assert out == '"สวัสดีไทย"', f"unexpected str output: {out}"

    # 2. Malformed str cases
    bad_utf8 = VexStrPrinter({"ptr": 0x1000, "len": 2, "_raw": b"\xff\xfe"}).to_string()
    assert bad_utf8 == "<invalid-utf8 len=2>", f"unexpected bad_utf8: {bad_utf8}"
    null_nz = VexStrPrinter({"ptr": 0, "len": 4, "_raw": b"abcd"}).to_string()
    assert null_nz == "<null-str len=4>", f"unexpected null_nz: {null_nz}"
    neg_len = VexStrPrinter({"ptr": 0x1000, "len": -1, "_raw": b""}).to_string()
    assert neg_len == "<invalid-str len=-1>", f"unexpected neg_len: {neg_len}"
    missing_str = VexStrPrinter({}).to_string()
    assert missing_str.startswith("<malformed-str:"), f"unexpected missing_str: {missing_str}"

    # 3. Slice metadata
    sl = VexSlicePrinter({"ptr": 0x2000, "len": 8}).to_string()
    assert sl == "[]T { ptr=0x2000, len=8 }", f"unexpected slice: {sl}"

    # 4. Result Ok / Err / invalid tag
    assert VexResultPrinter({"tag": 0, "payload": "42"}).to_string() == "Ok(42)"
    assert VexResultPrinter({"tag": 1, "payload": '"boom"'}).to_string() == 'Err("boom")'
    assert VexResultPrinter({"tag": 99, "payload": "0"}).to_string() == "<invalid-result-tag=99>"

    # 5. SlotMap metadata ONLY — INH-002 sentinel must NEVER leak
    sentinel = "SENSITIVE_SLOTMAP_VALUE_42"
    sm = VexSlotMapPrinter(
        {"len": 3, "cap": 8, "zero_on_free": 1, "data": sentinel}
    ).to_string()
    assert sm == "SlotMap { len=3, cap=8, zero_on_free=true }", f"unexpected slotmap: {sm}"
    assert sentinel not in sm, "INH-002 violation: SlotMap printer leaked payload!"

    print("[PASS] vex_gdb.py self-test")
    return 0


if __name__ == "__main__":
    if "--self-test" in sys.argv:
        raise SystemExit(_self_test())
    print("Load inside GDB with: source scripts/pretty/vex_gdb.py")
