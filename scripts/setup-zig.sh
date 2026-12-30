#!/usr/bin/env bash
# setup-zig.sh — ติดตั้ง Zig เวอร์ชันที่ตรึง sha256 ไว้ลงแคชของผู้ใช้ สำหรับคอมไพล์ runtime (D-039)
#
# โหมด:
#   (ไม่มี)       ดาวน์โหลด ตรวจ sha256 แล้วติดตั้ง; ไม่ทำอะไรเมื่อมีเวอร์ชันนี้อยู่แล้ว
#   --self-test   ฉีดไฟล์ที่เสียหรือผิดเวอร์ชันแล้วยืนยันว่าไม่ถูกติดตั้ง (P5)
set -euo pipefail

# เปลี่ยนเวอร์ชัน = แก้สองค่านี้พร้อมกับ ZIG_VERSION ใน crates/vex-backend-cranelift/build.rs
ZIG_VERSION="0.17.1"
ZIG_SHA256="3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a"
ZIG_URL="https://ziglang.org/download/$ZIG_VERSION/zig-x86_64-linux-$ZIG_VERSION.tar.xz"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
die() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

# install <url> <sha256> <เวอร์ชัน> <โฟลเดอร์แคช> <โปรโตคอลที่ยอมรับ>
install() {
    local got new="$4/.zig-new.$$" dest="$4/zig-$3"
    if [ -x "$dest/zig" ] && [ "$("$dest/zig" version)" = "$3" ]; then echo "[PASS] zig $3: $dest/zig"; return; fi
    curl -fsSL --proto "=$5" --max-redirs 5 --retry 3 -o "$TMP/zig.tar" "$1" || die "ดาวน์โหลด Zig ไม่สำเร็จ: $1"
    got="$(sha256sum "$TMP/zig.tar" | cut -d' ' -f1)"
    [ "$got" = "$2" ] || die "sha256 ของ Zig ไม่ตรง: ได้ $got"
    mkdir -p "$new"
    # แตกในที่พักก่อนแล้วค่อยย้าย เพื่อไม่ให้เหลือชุดที่แตกไม่ครบ
    if ! tar -xf "$TMP/zig.tar" -C "$new" --strip-components=1 || [ "$("$new/zig" version 2>/dev/null)" != "$3" ]; then
        rm -rf "$new"; die "ไฟล์ Zig ใช้ไม่ได้หรือไม่ใช่เวอร์ชัน $3"
    fi
    rm -rf "$dest"
    mv "$new" "$dest"
    echo "[PASS] ติดตั้ง zig $3: $dest/zig"
}

self_test() {
    grep -Fqx "const ZIG_VERSION: &str = \"$ZIG_VERSION\";" "$ROOT/crates/vex-backend-cranelift/build.rs" ||
        die "self-test: เวอร์ชันใน build.rs ไม่ตรงกับ $ZIG_VERSION"
    local good cache="$TMP/cache"
    mkdir -p "$TMP/pkg/zig-x"
    printf '#!/bin/sh\necho 9.9.9\n' >"$TMP/pkg/zig-x/zig"; chmod +x "$TMP/pkg/zig-x/zig"
    tar -cf "$TMP/asset" -C "$TMP/pkg" zig-x
    good="$(sha256sum "$TMP/asset" | cut -d' ' -f1)"
    reject() { # <เหตุผล> <อาร์กิวเมนต์ของ install>
        local why="$1"; shift
        if (install "$@") >/dev/null 2>&1; then die "self-test: ยอมรับ$why"; fi
        [ -z "$(ls -A "$cache" 2>/dev/null)" ] || die "self-test: $why แล้วยังมีไฟล์ค้าง"
    }
    reject " sha256 ที่ผิด" "file://$TMP/asset" "${good/[0-9a-f]/x}" 9.9.9 "$cache" file
    reject "เวอร์ชันที่ผิด" "file://$TMP/asset" "$good" 9.9.8 "$cache" file
    reject "ไฟล์ที่ไม่มีจริง" "file://$TMP/none" "$good" 9.9.9 "$cache" file
    reject "โปรโตคอลอื่นนอกจาก https" "file://$TMP/asset" "$good" 9.9.9 "$cache" https
    (install "file://$TMP/asset" "$good" 9.9.9 "$cache" file) >/dev/null || die "self-test: ไม่รับไฟล์ที่ถูกต้อง"
    [ "$("$cache/zig-9.9.9/zig" version)" = 9.9.9 ] || die "self-test: ติดตั้งแล้วเรียกไม่ได้"
    # มีอยู่แล้วต้องไม่ดาวน์โหลดซ้ำ
    (install "file://$TMP/none" "$good" 9.9.9 "$cache" file) >/dev/null || die "self-test: ดาวน์โหลดซ้ำทั้งที่มีแล้ว"
    echo "self-test: OK (setup-zig จับ sha256, เวอร์ชัน, ไฟล์ที่หาย และโปรโตคอลที่ผิดได้)"
}

case "${1:-}" in
    --self-test) self_test; exit 0 ;;
    "") ;;
    *) die "ไม่รู้จักตัวเลือก: $1" ;;
esac
[ "$(uname -sm)" = "Linux x86_64" ] || die "สคริปต์นี้รองรับเฉพาะ Linux x86_64; ให้ติดตั้ง Zig $ZIG_VERSION เองแล้วตั้งตัวแปร ZIG"
install "$ZIG_URL" "$ZIG_SHA256" "$ZIG_VERSION" "${XDG_CACHE_HOME:-$HOME/.cache}/vexlang" https
