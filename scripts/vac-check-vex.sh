#!/usr/bin/env bash
# vac-check-vex.sh — ตรวจความพร้อมของ repo สำหรับ `vac-check --lang vex` (D-023)
#
# โหมด:
#   (ไม่มี)       ตรวจ repo จริง; exit 1 เมื่อขาด Positive Evidence
#   --self-test   ฉีด vex/vac-check ปลอมที่ให้ผลเสียแล้วยืนยันว่าจับได้ (P5 / INH-001)
set -uo pipefail

ROOT="${VEX_READY_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
VEX="${VEX_BIN:-$ROOT/target/debug/vex}"
VAC="${VAC_CHECK:-/home/akhlys/เอกสาร/TesWayAiHa/target/debug/vac-check}"
TMP="$(mktemp -d)" || exit 1
trap 'rm -rf "$TMP"' EXIT
die() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

# สร้าง repo ตัวอย่าง: base มีเทสต์ที่ผ่าน, head เพิ่มเทสต์โดยไม่แตะของเดิม
golden_repo() {
    local repo="$1"
    mkdir -p "$repo"
    git -C "$repo" init -q || return 1
    printf 'name = "golden"\nversion = "0.1.0"\n' >"$repo/vex.toml"
    printf 'package calc\npub func add(a i64, b i64) i64 { return a + b }\n' >"$repo/calc.vex"
    printf 'package calc_test\nimport "calc"\nimport "std/testing"\nfunc TestAdd(inout t testing.T) {\n    t.eq(calc.add(1, 2), 3)\n}\n' >"$repo/calc_test.vex"
    golden_commit "$repo" base || return 1
    printf 'func TestAddNegative(inout t testing.T) {\n    t.eq(calc.add(-1, 1), 0)\n}\n' >>"$repo/calc_test.vex"
    golden_commit "$repo" head
}
golden_commit() {
    git -C "$1" add -A && git -C "$1" -c user.name=golden -c user.email=golden@example.invalid \
        -c commit.gpgsign=false -c core.hooksPath=/dev/null commit -q -m "$2"
}

ready() {
    [ -x "$VEX" ] || die "ไม่พบ vex ที่ $VEX"
    local list="$TMP/files" file out ran total=0 files=0
    git -C "$ROOT" ls-files -z --cached --others --exclude-standard -- '*_test.vex' >"$list" \
        || die "git ls-files ล้มเหลว"
    while IFS= read -r -d '' file; do
        out="$("$VEX" test "$ROOT/$file" --format=json 2>/dev/null)" || die "vex test ตก: $file"
        # ผูกกับหัว schema ที่ล็อกไว้ใน D-013: ทุกฟิลด์ต้องสอดคล้องกันจึงนับเป็นหลักฐาน
        [[ "$out" =~ ^\{\"ok\":true,\"tests_discovered\":([0-9]+),\"tests_ran\":([0-9]+),\"passed\":([0-9]+),\"failed\":0, ]] \
            || die "ไม่มี Positive Evidence: $file"
        ran="${BASH_REMATCH[2]}"
        { [ "$ran" -gt 0 ] && [ "$ran" = "${BASH_REMATCH[3]}" ]; } || die "ไม่มีเทสต์ที่รันจริงและผ่าน: $file"
        total=$((total + ran)); files=$((files + 1))
        echo "OK   [vex-test] $file ($ran ran)"
    done <"$list"
    [ "$files" -gt 0 ] || die "ไม่พบไฟล์ *_test.vex"

    if [ ! -x "$VAC" ]; then
        echo "SKIP [golden] ไม่พบ vac-check ที่ $VAC"
    elif ! "$VAC" --help 2>&1 | grep -Eq -- '--lang <[^>]*\bvex\b'; then
        echo "SKIP [golden] vac-check ที่ติดตั้งยังไม่รองรับ --lang vex"
    else
        golden_repo "$TMP/golden" || die "สร้าง golden repo ไม่สำเร็จ"
        "$VAC" --lang vex --vex "$VEX" --repo "$TMP/golden" --base HEAD~1 --head HEAD || die "golden fixture ไม่ผ่าน vac-check --lang vex"
        echo "OK   [golden] vac-check --lang vex"
    fi
    echo "[PASS] vex readiness: $files ไฟล์, $total เทสต์รันจริงและผ่าน"
}

self_test() {
    local good='{"ok":true,"tests_discovered":1,"tests_ran":1,"passed":1,"failed":0,"skipped":0,"cases":[]}'
    local bad=0 n=0 repo="$TMP/repo"
    fake() { printf '#!/bin/sh\n%s\n' "$2" >"$TMP/$1"; chmod +x "$TMP/$1"; }
    attempt() { (ROOT="$1" VEX="$TMP/vex" VAC="$TMP/vac"; TMP="$(mktemp -d "$TMP/run.XXXX")"; ready) >/dev/null 2>&1; }
    reject() { n=$((n + 1)); if attempt "$2"; then echo "self-test ผิด: ยอมรับ $1" >&2; bad=1; fi; }

    mkdir -p "$repo" "$TMP/empty" "$TMP/nongit"
    git -C "$repo" init -q; git -C "$TMP/empty" init -q
    echo 'package a_test' >"$repo/a_test.vex"; echo 'package a_test' >"$TMP/nongit/a_test.vex"

    fake vex "echo '$good'"; fake vac "echo '--lang <auto|rust>'"
    attempt "$repo" || { echo "self-test ผิด: ปฏิเสธ repo ที่ดี" >&2; bad=1; }
    reject "repo ที่ไม่มีเทสต์" "$TMP/empty"
    reject "โฟลเดอร์ที่ไม่ใช่ git" "$TMP/nongit"
    fake vac "case \"\$1\" in --help) echo '--lang <auto|vex>';; *) exit 2;; esac"
    reject "golden ที่ vac-check ปฏิเสธ" "$repo"
    fake vac "echo '--lang <auto|vex>'"
    attempt "$repo" || { echo "self-test ผิด: ปฏิเสธ golden ที่ผ่าน" >&2; bad=1; }
    fake vex "exit 0"; reject "ผลว่าง" "$repo"
    fake vex "echo '$good'; exit 1"; reject "exit ไม่เป็นศูนย์" "$repo"
    fake vex "echo '${good/\"ok\":true/\"ok\":false}'"; reject "ok:false" "$repo"
    fake vex "echo '${good//:1/:0}'"; reject "รัน 0 เทสต์" "$repo"
    fake vex "echo '${good/\"failed\":0/\"failed\":1}'"; reject "มีเทสต์ตก" "$repo"
    [ "$bad" -eq 0 ] || exit 1
    echo "[PASS] vac-check-vex self-test: ยอมรับเคสดี 2/2 และปฏิเสธเคสเสีย $n/$n"
}

case "${1:-}" in
    --self-test) self_test ;;
    "") ready ;;
    *) die "ไม่รู้จักตัวเลือก: $1" ;;
esac
