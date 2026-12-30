#!/usr/bin/env python3
"""LLDB type summary providers for VexLang types (`D-021`).

Usage inside LLDB:
    command script import scripts/pretty/vex_lldb.py

Self-test (P5):
    python3 scripts/pretty/vex_lldb.py --self-test
"""

from __future__ import annotations

import sys


def _child_int(valobj, name: str) -> int:
    if isinstance(valobj, dict):
        return int(valobj[name])
    return int(valobj.GetChildMemberWithName(name).GetValueAsSigned(0))


def _child_unsigned(valobj, name: str) -> int:
    if isinstance(valobj, dict):
        return int(valobj[name])
    return int(valobj.GetChildMemberWithName(name).GetValueAsUnsigned(0))


def _read_str_bytes(valobj, ptr_addr: int, length: int) -> bytes | None:
    if isinstance(valobj, dict):
        return valobj.get("_raw")
    if length <= 0 or ptr_addr == 0:
        return b"" if length == 0 else None
    process = valobj.GetProcess()
    error = None
    try:
        import lldb  # type: ignore

        error = lldb.SBError()
        data = process.ReadMemory(ptr_addr, length, error)
        if error.Fail():
            return None
        return bytes(data)
    except Exception:
        return None


def vex_str_summary(valobj, _internal_dict=None) -> str:
    try:
        ptr = _child_unsigned(valobj, "ptr")
        length = _child_int(valobj, "len")
        if length < 0:
            return f"<invalid-str len={length}>"
        if length == 0:
            return '""'
        raw = _read_str_bytes(valobj, ptr, length)
        if ptr == 0 or raw is None:
            return f"<null-str len={length}>"
        try:
            decoded = raw.decode("utf-8")
        except UnicodeDecodeError:
            return f"<invalid-utf8 len={length}>"
        escaped = decoded.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")
        return f'"{escaped}"'
    except Exception as exc:
        return f"<malformed-str: {exc}>"


def vex_slice_summary(valobj, _internal_dict=None) -> str:
    try:
        ptr = _child_unsigned(valobj, "ptr")
        length = _child_int(valobj, "len")
        if length < 0:
            return f"<invalid-slice len={length}>"
        return f"[]T {{ ptr=0x{ptr:x}, len={length} }}"
    except Exception as exc:
        return f"<malformed-slice: {exc}>"


def vex_result_summary(valobj, _internal_dict=None) -> str:
    try:
        tag = _child_int(valobj, "tag")
        payload = (
            str(valobj["payload"])
            if isinstance(valobj, dict)
            else str(valobj.GetChildMemberWithName("payload").GetValue())
        )
        if tag == 0:
            return f"Ok({payload})"
        if tag == 1:
            return f"Err({payload})"
        return f"<invalid-result-tag={tag}>"
    except Exception as exc:
        return f"<malformed-result: {exc}>"


def vex_slotmap_summary(valobj, _internal_dict=None) -> str:
    # INH-002: แสดงเฉพาะ metadata เท่านั้น ห้าม dereference หรือพิมพ์ payload ภายใน SlotMap
    try:
        length = _child_int(valobj, "len")
        cap = _child_int(valobj, "cap")
        zero_on_free = bool(_child_int(valobj, "zero_on_free"))
        z = "true" if zero_on_free else "false"
        return f"SlotMap {{ len={length}, cap={cap}, zero_on_free={z} }}"
    except Exception as exc:
        return f"<malformed-slotmap: {exc}>"


def __lldb_init_module(debugger, _internal_dict) -> None:
    debugger.HandleCommand(
        "type summary add -F vex_lldb.vex_str_summary vex_str str"
    )
    debugger.HandleCommand(
        "type summary add -x '^vex_slice' -F vex_lldb.vex_slice_summary"
    )
    debugger.HandleCommand(
        "type summary add -x '^vex_result' -F vex_lldb.vex_result_summary"
    )
    debugger.HandleCommand(
        "type summary add -x '^vex_slotmap' -F vex_lldb.vex_slotmap_summary"
    )


def _self_test() -> int:
    # 1. Thai UTF-8 str
    thai = "สวัสดีไทย".encode("utf-8")
    out = vex_str_summary({"ptr": 0x1000, "len": len(thai), "_raw": thai})
    assert out == '"สวัสดีไทย"', f"unexpected str output: {out}"

    # 2. Malformed str cases
    bad_utf8 = vex_str_summary({"ptr": 0x1000, "len": 2, "_raw": b"\xff\xfe"})
    assert bad_utf8 == "<invalid-utf8 len=2>", f"unexpected bad_utf8: {bad_utf8}"
    null_nz = vex_str_summary({"ptr": 0, "len": 4, "_raw": b"abcd"})
    assert null_nz == "<null-str len=4>", f"unexpected null_nz: {null_nz}"
    neg_len = vex_str_summary({"ptr": 0x1000, "len": -1, "_raw": b""})
    assert neg_len == "<invalid-str len=-1>", f"unexpected neg_len: {neg_len}"
    missing_str = vex_str_summary({})
    assert missing_str.startswith("<malformed-str:"), f"unexpected missing_str: {missing_str}"

    # 3. Slice metadata
    sl = vex_slice_summary({"ptr": 0x2000, "len": 8})
    assert sl == "[]T { ptr=0x2000, len=8 }", f"unexpected slice: {sl}"

    # 4. Result Ok / Err / invalid tag
    assert vex_result_summary({"tag": 0, "payload": "42"}) == "Ok(42)"
    assert vex_result_summary({"tag": 1, "payload": '"boom"'}) == 'Err("boom")'
    assert vex_result_summary({"tag": 99, "payload": "0"}) == "<invalid-result-tag=99>"

    # 5. SlotMap metadata ONLY — INH-002 sentinel must NEVER leak
    sentinel = "SENSITIVE_SLOTMAP_VALUE_42"
    sm = vex_slotmap_summary({"len": 3, "cap": 8, "zero_on_free": 1, "data": sentinel})
    assert sm == "SlotMap { len=3, cap=8, zero_on_free=true }", f"unexpected slotmap: {sm}"
    assert sentinel not in sm, "INH-002 violation: SlotMap printer leaked payload!"

    print("[PASS] vex_lldb.py self-test")
    return 0


if __name__ == "__main__":
    if "--self-test" in sys.argv:
        raise SystemExit(_self_test())
    print("Load inside LLDB with: command script import scripts/pretty/vex_lldb.py")
