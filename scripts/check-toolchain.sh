#!/usr/bin/env bash
# check-toolchain.sh — ตรวจทั้ง MSRV (Cargo.toml) และเวอร์ชันที่ pin (rust-toolchain.toml)
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
die() { printf '%s\n' "$*" >&2; exit 1; }

validate_version() {
    local label="$1" version="$2"
    [ -n "$version" ] || die "อ่าน${label}ไม่ได้"
    case "$version" in *[!0-9.]*|.*|*.) die "รูปแบบ${label}ผิด: '$version'" ;; esac
    case "$version" in *.*) ;; *) die "${label}ต้องมี major.minor: '$version'" ;; esac
}

check() {
    local version="$1" msrv="$2" pinned="${3:-}" major minor rest wmajor wminor
    validate_version "เวอร์ชัน cargo" "$version"
    validate_version " rust-version ใน Cargo.toml" "$msrv"

    major="${version%%.*}"
    rest="${version#*.}"
    minor="${rest%%.*}"
    wmajor="${msrv%%.*}"
    rest="${msrv#*.}"
    wminor="${rest%%.*}"
    case "$major$minor$wmajor$wminor" in *[!0-9]*) die "เวอร์ชันมีตัวที่ไม่ใช่ตัวเลข" ;; esac

    if [ "$major" -lt "$wmajor" ] || { [ "$major" -eq "$wmajor" ] && [ "$minor" -lt "$wminor" ]; }; then
        die "cargo $version เก่ากว่า MSRV $msrv — resolver=3/edition 2024 จะไม่ทำงาน"
    fi

    if [ -n "$pinned" ]; then
        validate_version " channel ใน rust-toolchain.toml" "$pinned"
        if [ "$version" != "$pinned" ]; then
            die "cargo $version ไม่ตรงกับ rust-toolchain.toml (channel = \"$pinned\")"
        fi
    fi
}

msrv="$(sed -n 's/^rust-version[[:space:]]*=[[:space:]]*"\([0-9][0-9.]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -1)"
pinned="$(sed -n 's/^channel[[:space:]]*=[[:space:]]*"\([0-9][0-9.]*\)".*/\1/p' "$ROOT/rust-toolchain.toml" 2>/dev/null | head -1)"

if [ "${1:-}" = "--self-test" ]; then
    target="${pinned:-$msrv}"
    check "$target" "$msrv" "$pinned" || die "self-test: ไม่ยอมรับเวอร์ชันที่ตรง pin"
    bad=0
    if ( check "1.63.0" "$msrv" "$pinned" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับ cargo เก่า" >&2; bad=1; fi
    if ( check "1.90.0" "1.85" "1.100.1" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับ cargo ที่ไม่ตรง pin" >&2; bad=1; fi
    if ( check "garbage" "$msrv" "$pinned" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับเวอร์ชันเสีย" >&2; bad=1; fi
    if ( check "" "$msrv" "$pinned" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับเมื่อไม่มี cargo" >&2; bad=1; fi
    if ( check "$target" "" "$pinned" ) 2>/dev/null; then echo "self-test ผิด: ยอมรับเมื่ออ่าน MSRV ไม่ได้" >&2; bad=1; fi
    [ "$bad" -eq 0 ] || exit 1
    echo "[PASS] toolchain self-test: ปฏิเสธ cargo เก่า/ไม่ตรง pin/เวอร์ชันเสีย/ไม่มี cargo/MSRV หาย (MSRV=$msrv, pin=${pinned:-none})"
    exit 0
fi

current="${VEX_TOOLCHAIN_VERSION:-$(command -v cargo >/dev/null 2>&1 && cargo --version 2>/dev/null | awk '{print $2}')}"
check "$current" "$msrv" "$pinned"
echo "[PASS] toolchain: cargo $current >= MSRV $msrv (pin=${pinned:-none})"
