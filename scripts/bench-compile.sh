#!/usr/bin/env bash
# bench-compile.sh — วัด compile throughput (LOC/sec) ของ `vex check` จริงกับ fixture ขนาดคงที่ (D-023)
#
# โหมด:
#   (ไม่มี)       วัดแล้วพิมพ์ตาราง markdown
#   --self-test   ยืนยันว่า vex ที่ตก/ไม่ได้ตรวจจริงทำให้การวัดล้มเหลว ไม่ใช่ได้ตัวเลขสวย (P5 / INH-001)
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VEX="${VEX_BIN:-$ROOT/target/release/vex}"
RUNS="${BENCH_RUNS:-11}"
UNITS="${BENCH_UNITS:-1000}"
TMP="$(mktemp -d)" || exit 1
trap 'rm -rf "$TMP"' EXIT
die() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

# แต่ละ unit มี struct, control flow, Result/`?` และชื่อภาษาไทย (20 บรรทัดที่ไม่ว่าง)
generate() {
    awk -v units="$1" 'BEGIN {
        print "package main"
        for (i = 0; i < units; i++) {
            printf "type Item%d struct {\n    price i64\n    qty i64\n}\n", i
            printf "func รวม%d(a Item%d, n i64) i64 {\n    var sum i64 = 0\n", i, i
            printf "    for var i i64 = 0; i < n; i = i + 1 {\n        if i %% 3 == 0 {\n            sum = sum + a.price * a.qty\n        } else {\n            sum = sum - i\n        }\n    }\n    return sum\n}\n"
            printf "func run%d(n i64) Result[i64, str] {\n    if n < 0 { return Err(\"neg\") }\n", i
            printf "    prev := %s\n", (i == 0 ? "n" : "run" (i - 1) "(n)?")
            printf "    return Ok(prev + รวม%d(Item%d { price: n, qty: 2 }, 3))\n}\n", i, i
        }
        print "pub func main() i32 {\n    if run" (units - 1) "(1).is_err { return 1 }\n    return 0\n}"
    }'
}

# พิมพ์เวลา (ไมโครวินาที) ของการรันหนึ่งครั้ง; ตกทันทีถ้า vex ไม่ยืนยันผลเป็น JSON ที่ผ่าน
measure_once() {
    local start end out
    start="${EPOCHREALTIME/[.,]/}"
    out="$("$VEX" check "$1" --format=json 2>/dev/null)" || return 1
    end="${EPOCHREALTIME/[.,]/}"
    [ "$out" = '{"ok":true,"diagnostics":[]}' ] || return 1
    echo $((end - start))
}

median() { sort -n | awk '{ a[NR] = $1 } END { if (NR == 0) exit 1; print a[int((NR + 1) / 2)] }'; }

bench() {
    [ -x "$VEX" ] || die "ไม่พบ vex ที่ $VEX"
    local src="$TMP/bench.vex" tiny="$TMP/tiny.vex" loc i us
    generate "$UNITS" >"$src"
    printf 'package main\npub func main() i32 { return 0 }\n' >"$tiny"
    loc="$(grep -c '[^[:space:]]' "$src")"

    # ยืนยันก่อนวัดว่า vex ตรวจเนื้อไฟล์ทั้งไฟล์จริง: ข้อผิดพลาดบรรทัดท้ายสุดต้องถูกจับ
    { cat "$src"; echo 'func broken() i32 { return "x" }'; } >"$TMP/bad.vex"
    if measure_once "$TMP/bad.vex" >/dev/null; then die "vex ยอมรับ fixture ที่ผิด"; fi

    : >"$TMP/big"; : >"$TMP/small"
    for ((i = 0; i < RUNS; i++)); do
        measure_once "$src" >>"$TMP/big" || die "vex check ไม่ผ่านบน fixture"
        measure_once "$tiny" >>"$TMP/small" || die "vex check ไม่ผ่านบนไฟล์เล็ก"
    done
    us="$(median <"$TMP/big")" || die "ไม่มีผลวัด"
    echo "| ค่า | ผล |"
    echo "|---|---|"
    echo "| Fixture | $loc LOC (ไม่นับบรรทัดว่าง), $(wc -c <"$src") ไบต์ |"
    echo "| จำนวนรอบ | $RUNS |"
    echo "| \`vex check\` median | $((us / 1000)).$(printf '%03d' $((us % 1000))) ms |"
    echo "| ต่ำสุด / สูงสุด | $(sort -n "$TMP/big" | head -1) / $(sort -n "$TMP/big" | tail -1) µs |"
    echo "| ไฟล์ 2 บรรทัด median (ต้นทุนเปิดโปรเซส) | $(median <"$TMP/small") µs |"
    echo "| Throughput | $((loc * 1000000 / us)) LOC/sec |"
}

self_test() {
    local bad=0 name body
    RUNS=1 UNITS=3
    while IFS='|' read -r name body; do
        printf '#!/bin/sh\n%s\n' "$body" >"$TMP/fake"; chmod +x "$TMP/fake"
        if (VEX="$TMP/fake"; bench) >/dev/null 2>&1; then
            echo "self-test ผิด: ยอมรับ vex ปลอมแบบ $name" >&2; bad=1
        fi
    done <<'CASES'
exit-nonzero|exit 1
silent-success|exit 0
always-ok|echo '{"ok":true,"diagnostics":[]}'
ok-false|echo '{"ok":false,"diagnostics":[]}'
CASES
    if (VEX="$TMP/missing"; bench) >/dev/null 2>&1; then echo "self-test ผิด: ยอมรับเมื่อไม่มี vex" >&2; bad=1; fi
    [ "$bad" -eq 0 ] || exit 1
    echo "[PASS] bench-compile self-test: 5/5 เคสเสียถูกปฏิเสธ"
}

case "${1:-}" in
    --self-test) self_test ;;
    "") bench ;;
    *) die "ไม่รู้จักตัวเลือก: $1" ;;
esac
