#!/usr/bin/env bash
# bench-runtime.sh — วัด runtime performance จริงเทียบ dev (Cranelift) vs release (LLVM -O3) vs C (clang -O3)
#
# โหมด:
#   (ไม่มี)       build + รัน 3 workload, ตรวจ checksum ทุกตัว แล้วพิมพ์ตาราง markdown (P4)
#   --self-test   ยืนยันว่า vex ปลอม/ตก/ผลผิดทำให้การวัดล้มเหลว (P5 / INH-001)
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VEX="${VEX_BIN:-$ROOT/target/release/vex}"
CLANG="${VEX_CLANG:-clang}"
RUNS="${BENCH_RUNS:-7}"
TMP="$(mktemp -d)" || exit 1
trap 'rm -rf "$TMP"' EXIT

die() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

median() {
    sort -n | awk '{ a[NR] = $1 } END { if (NR == 0) exit 1; print a[int((NR + 1) / 2)] }'
}

# สร้างซอร์ส Vex และ C ที่คำนวณ checksum เดียวกันเป๊ะ
write_workloads() {
    local dir="$1"
    local n_slice="${2:-65536}"
    local reps_slice="${3:-1000}"
    local n_branch="${4:-20000000}"
    local n_map="${5:-50000}"

    cat >"$dir/sum_slice.vex" <<EOF
package main
use std/io
func main() i32 {
    @arena(1MB) {
        var xs []i64 = arena_alloc($n_slice)
        var i usize = 0
        for i < $n_slice {
            xs[i] = i64(i) *% 3 +% 7
            i += 1
        }
        var total i64 = 0
        var r i64 = 0
        for r < $reps_slice {
            var j usize = 0
            for j < $n_slice {
                total = total +% (xs[j] *% 3) +% i64(j & 7)
                j += 1
            }
            r += 1
        }
        io.println(total)
    }
    return 0
}
EOF

    cat >"$dir/sum_slice.c" <<EOF
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
int main(void) {
    size_t n = $n_slice;
    int64_t *xs = (int64_t *)malloc(n * sizeof(int64_t));
    if (!xs) return 1;
    for (size_t i = 0; i < n; i++) {
        xs[i] = (int64_t)((uint64_t)i * 3ULL + 7ULL);
    }
    uint64_t total = 0;
    for (int64_t r = 0; r < $reps_slice; r++) {
        for (size_t j = 0; j < n; j++) {
            total += (uint64_t)xs[j] * 3ULL + (uint64_t)(j & 7);
        }
    }
    printf("%lld\n", (long long)(int64_t)total);
    free(xs);
    return 0;
}
EOF

    cat >"$dir/branch_compute.vex" <<EOF
package main
use std/io
func step(x i64, k i64) i64 {
    if (x & 1) == 0 {
        return (x +% k) ^ (k << 1)
    }
    return (x -% (k >> 1)) +% (k & 15)
}
func main() i32 {
    var acc i64 = 1234567
    var i i64 = 0
    for i < $n_branch {
        acc = step(acc, i)
        i += 1
    }
    io.println(acc)
    return 0
}
EOF

    cat >"$dir/branch_compute.c" <<EOF
#include <stdint.h>
#include <stdio.h>
static inline int64_t step(int64_t x, int64_t k) {
    uint64_t ux = (uint64_t)x;
    uint64_t uk = (uint64_t)k;
    if ((ux & 1ULL) == 0ULL) {
        return (int64_t)((ux + uk) ^ (uk << 1));
    }
    return (int64_t)((ux - (uk >> 1)) + (uk & 15ULL));
}
int main(void) {
    int64_t acc = 1234567;
    for (int64_t i = 0; i < $n_branch; i++) {
        acc = step(acc, i);
    }
    printf("%lld\n", (long long)acc);
    return 0;
}
EOF

    cat >"$dir/map_workload.vex" <<EOF
package main
use std/io
use std/collections
func main() i32 {
    var m Map[i64, i64] = map_new($n_map)
    var i i64 = 0
    for i < $n_map {
        m.insert(i, i *% 7 +% 3)
        i += 1
    }
    var sum i64 = 0
    var r i64 = 0
    for r < 4 {
        var j i64 = 0
        for j < $n_map {
            match m.get(j) {
                Ok(v) { sum = sum +% v }
                Err(_) { return 1 }
            }
            j += 1
        }
        r += 1
    }
    io.println(sum)
    return 0
}
EOF
}

# รันไบนารี 1 รอบ ตรวจ exit 0 + stdout ตรง expected แล้วพิมพ์เวลา (µs)
time_once() {
    local bin="$1" expected="$2" start end out
    [ -x "$bin" ] || return 1
    start="${EPOCHREALTIME/[.,]/}"
    out="$("$bin" 2>/dev/null)" || return 1
    end="${EPOCHREALTIME/[.,]/}"
    [ -n "$out" ] || return 1
    [ "$out" = "$expected" ] || {
        printf 'checksum mismatch for %s: got `%s`, expected `%s`\n' "$bin" "$out" "$expected" >&2
        return 1
    }
    echo $((end - start))
}

measure_median() {
    local bin="$1" expected="$2" label="$3"
    local samples="$TMP/samples_${label}"
    local i t
    : >"$samples"
    # warm-up 1 รอบ (ตรวจความถูกต้องด้วย)
    time_once "$bin" "$expected" >/dev/null || die "warm-up ล้มเหลว: $label"
    for ((i = 0; i < RUNS; i++)); do
        t="$(time_once "$bin" "$expected")" || die "รัน benchmark ล้มเหลว: $label (รอบ $((i + 1)))"
        echo "$t" >>"$samples"
    done
    median <"$samples" || die "คำนวณ median ไม่สำเร็จ: $label"
}

fmt_ms() {
    local us="$1"
    printf '%d.%03d' $((us / 1000)) $((us % 1000))
}

fmt_ratio() {
    local a="$1" b="$2"
    awk -v a="$a" -v b="$b" 'BEGIN { if (b == 0) { print "n/a" } else { printf "%.2fx", a / b } }'
}

bench() {
    [ -x "$VEX" ] || die "ไม่พบ vex ที่ $VEX"
    command -v "$CLANG" >/dev/null 2>&1 || die "ไม่พบ clang ($CLANG)"

    local wdir="$TMP/work"
    mkdir -p "$wdir"
    write_workloads "$wdir"

    local s_dev="$wdir/sum_dev" s_rel="$wdir/sum_rel" s_c="$wdir/sum_c"
    local b_dev="$wdir/br_dev" b_rel="$wdir/br_rel" b_c="$wdir/br_c"
    local m_dev="$wdir/map_dev" m_rel="$wdir/map_rel"

    "$VEX" build "$wdir/sum_slice.vex" -o "$s_dev" || die "build dev sum_slice ไม่สำเร็จ"
    "$VEX" build --release "$wdir/sum_slice.vex" -o "$s_rel" || die "build release sum_slice ไม่สำเร็จ"
    "$CLANG" -O3 "$wdir/sum_slice.c" -o "$s_c" || die "build C sum_slice ไม่สำเร็จ"

    "$VEX" build "$wdir/branch_compute.vex" -o "$b_dev" || die "build dev branch_compute ไม่สำเร็จ"
    "$VEX" build --release "$wdir/branch_compute.vex" -o "$b_rel" || die "build release branch_compute ไม่สำเร็จ"
    "$CLANG" -O3 "$wdir/branch_compute.c" -o "$b_c" || die "build C branch_compute ไม่สำเร็จ"

    "$VEX" build "$wdir/map_workload.vex" -o "$m_dev" || die "build dev map_workload ไม่สำเร็จ"
    "$VEX" build --release "$wdir/map_workload.vex" -o "$m_rel" || die "build release map_workload ไม่สำเร็จ"

    # ใช้ผลลัพธ์ของ C -O3 เป็น checksum อ้างอิง (และสูตรปิดสำหรับ map_workload)
    local sum_exp br_exp map_exp
    sum_exp="$("$s_c")" || die "คำนวณ checksum ของ sum_slice ไม่สำเร็จ"
    br_exp="$("$b_c")" || die "คำนวณ checksum ของ branch_compute ไม่สำเร็จ"
    map_exp="$(awk 'BEGIN { n = 50000; s = 0; for (i = 0; i < n; i++) s += i * 7 + 3; printf "%d", s * 4 }')"

    local sd sr sc bd br bc md mr
    sd="$(measure_median "$s_dev" "$sum_exp" sum_dev)" || exit 1
    sr="$(measure_median "$s_rel" "$sum_exp" sum_rel)" || exit 1
    sc="$(measure_median "$s_c" "$sum_exp" sum_c)" || exit 1

    bd="$(measure_median "$b_dev" "$br_exp" br_dev)" || exit 1
    br="$(measure_median "$b_rel" "$br_exp" br_rel)" || exit 1
    bc="$(measure_median "$b_c" "$br_exp" br_c)" || exit 1

    md="$(measure_median "$m_dev" "$map_exp" map_dev)" || exit 1
    mr="$(measure_median "$m_rel" "$map_exp" map_rel)" || exit 1

    # ปฏิเสธผลลัพธ์ว่างหรือ 0 ที่ไม่น่าเชื่อถือ (D-054)
    local v
    for v in "$sd" "$sr" "$sc" "$bd" "$br" "$bc" "$md" "$mr"; do
        [[ "$v" =~ ^[0-9]+$ ]] && [ "$v" -gt 0 ] || die "ค่าเวลาวัดไม่ถูกต้อง: '$v'"
    done

    echo "| Workload | Checksum | dev (Cranelift) ms | release (LLVM -O3) ms | C (clang -O3) ms | dev/release | release/C |"
    echo "|---|---|---:|---:|---:|---:|---:|"
    echo "| \`sum_slice\` (65536 × 1000) | \`$sum_exp\` | $(fmt_ms "$sd") | $(fmt_ms "$sr") | $(fmt_ms "$sc") | $(fmt_ratio "$sd" "$sr") | $(fmt_ratio "$sr" "$sc") |"
    echo "| \`branch_compute\` (20M iters) | \`$br_exp\` | $(fmt_ms "$bd") | $(fmt_ms "$br") | $(fmt_ms "$bc") | $(fmt_ratio "$bd" "$br") | $(fmt_ratio "$br" "$bc") |"
    echo "| \`map_workload\` (50k × 4 lookups) | \`$map_exp\` | $(fmt_ms "$md") | $(fmt_ms "$mr") | — | $(fmt_ratio "$md" "$mr") | — |"
}

self_test() {
    local bad=0 name body
    # 1) Missing vex binary
    if (VEX="$TMP/missing"; bench) >/dev/null 2>&1; then
        echo "self-test FAIL: accepted missing vex binary" >&2
        bad=1
    fi
    # 2) Broken fake binaries for time_once
    while IFS='|' read -r name body; do
        printf '#!/bin/sh\n%s\n' "$body" >"$TMP/fake_bin"
        chmod +x "$TMP/fake_bin"
        if time_once "$TMP/fake_bin" "42" >/dev/null 2>&1; then
            echo "self-test FAIL: accepted fake binary ($name)" >&2
            bad=1
        fi
    done <<'CASES'
exit-nonzero|exit 1
silent-exit0|exit 0
wrong-checksum|echo 99
CASES
    # 3) Missing executable
    if time_once "$TMP/nonexistent" "42" >/dev/null 2>&1; then
        echo "self-test FAIL: accepted missing executable" >&2
        bad=1
    fi
    # 4) Positive control: matching checksum passes
    printf '#!/bin/sh\necho 42\n' >"$TMP/good_bin"
    chmod +x "$TMP/good_bin"
    if ! time_once "$TMP/good_bin" "42" >/dev/null 2>&1; then
        echo "self-test FAIL: rejected valid binary" >&2
        bad=1
    fi
    [ "$bad" -eq 0 ] || exit 1
    echo "[PASS] bench-runtime self-test: 5/5 เคสเสียถูกปฏิเสธ และเคสผ่านทำงานจริง"
}

case "${1:-}" in
    --self-test) self_test ;;
    "") bench ;;
    *) die "ไม่รู้จักตัวเลือก: $1" ;;
esac
