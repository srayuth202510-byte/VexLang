#!/usr/bin/env bash
# check-toolchain.sh — ป้องกันการใช้ cargo เก่าจาก apt ที่ไม่รองรับ resolver=3 / edition 2024
# อ่าน MSRV (rust-version) จาก Cargo.toml เป็นแหล่งความจริงเดียว
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
die() { printf '%s\n' "$*" >&2; exit 1; }

check() {
    local version="$1" want="$2" major minor rest wmajor wminor
    [ -n "$version" ] || die "อ่านเวอร์ชัน cargo ไม่ได้ — ตรวจ PATH หรือ rustup"
    [ -n "$want" ] || die "อ่าน rust-version จาก Cargo.toml ไม่ได้"
    case "$version" in *[!0-9.]*|.*|*.) die "รูปแบบเวอร์ชัน cargo ผิด: '$version'" ;; esac
    case "$want" in *[!0-9.]*|.*|*.) die "รูปแบบ rust-version ผิด: '$want'" ;; esac

    major="${version%%.*}"
    rest="${version#*.}"
    [ "$rest" != "$version" ] || die "เวอร์ชัน cargo ต้องมี major.minor: '$version'"
    minor="${rest%%.*}"
    wmajor="${want%%.*}"
    rest="${want#*.}"
    [ "$rest" != "$want" ] || die "rust-version ต้องมี major.minor: '$want'"
    wminor="${rest%%.*}"
    case "$major$minor$wmajor$wminor" in *[!0-9]*) die "เวอร์ชันมีตัวที่ไม่ใช่ตัวเลข" ;; esac

    if [ "$major" -lt "$wmajor" ] || { [ "$major" -eq "$wmajor" ] && [ "$minor" -lt "$wminor" ]; }; then
        die "cargo $version เก่ากว่า MSRV $want — resolver=3/edition 2024 จะไม่ทำงาน"
    fi
}

want="$(sed -n 's/^rust-version[[:space:]]*=[[:space:]]*"\([0-9][0-9.]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -1)"

if [ "${1:-}" = "--self-test" ]; then
    check "$want" "$want" || die "self-test: ไม่ยอมรับเวอร์ชันที่ตรง MSRV"
    bad=0
    if ( check "1.63.0" "$want" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับ cargo เก่า" >&2; bad=1; fi
    if ( check "garbage" "$want" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับเวอร์ชันเสีย" >&2; bad=1; fi
    if ( check "" "$want" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับเมื่อไม่มี cargo" >&2; bad=1; fi
    if ( check "$want" "" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับเมื่ออ่าน MSRV ไม่ได้" >&2; bad=1; fi
    [ "$bad" -eq 0 ] || exit 1
    echo "[PASS] toolchain self-test: ปฏิเสธ cargo เก่า/เวอร์ชันเสีย/ไม่มี cargo/MSRV หาย (MSRV=$want)"
    exit 0
fi

current="${VEX_TOOLCHAIN_VERSION:-$(command -v cargo >/dev/null 2>&1 && cargo --version 2>/dev/null | awk '{print $2}')}"
check "$current" "$want"
echo "[PASS] toolchain: cargo $current >= MSRV $want"
