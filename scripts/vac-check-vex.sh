#!/usr/bin/env bash
# vac-check-vex.sh — ตรวจความพร้อมของ repo สำหรับ `vac-check --lang vex` (D-023)
#
# โหมด:
#   (ไม่มี)       ตรวจ repo จริง; exit 1 เมื่อขาด Positive Evidence
#                 VAC_REQUIRED=1 (ใช้ใน CI) ทำให้การไม่มี vac-check ที่รองรับ Vex เป็นไม่ผ่าน แทนการข้าม
#   --self-test   ฉีด vex/vac-check ปลอมที่ให้ผลเสียแล้วยืนยันว่าจับได้ (P5 / INH-001)
set -uo pipefail

ROOT="${VEX_READY_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
VEX="${VEX_BIN:-$ROOT/target/debug/vex}"
VAC="${VAC_CHECK:-/home/akhlys/เอกสาร/TesWayAiHa/target/debug/vac-check}"
PODMAN="${PODMAN:-podman}"
REQUIRED="${VAC_REQUIRED:-0}"
SANDBOX_IMAGE="vac-sandbox-rust:local"
TMP="$(mktemp -d)" || exit 1
trap 'rm -rf "$TMP"' EXIT
die() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

# สร้าง repo ตัวอย่าง: base มีเทสต์ที่ผ่าน, head เพิ่มเทสต์โดยไม่แตะของเดิม
golden_repo() {
    local repo="$1"
    mkdir -p "$repo"
    git -C "$repo" init -q || return 1
    printf 'name = "golden"\nversion = "0.1.0"\ncapabilities = ["ffi", "unsafe"]\n' >"$repo/vex.toml"
    printf 'package calc\npub func add(a i64, b i64) i64 { return a + b }\n' >"$repo/calc.vex"
    printf 'package calc_test\nuse calc\nuse std/testing\nfunc TestAdd(inout t testing.T) {\n    t.eq(calc.add(1, 2), 3)\n}\n' >"$repo/calc_test.vex"
    golden_commit "$repo" base || return 1
    printf 'func TestAddNegative(inout t testing.T) {\n    t.eq(calc.add(-1, 1), 0)\n}\n' >>"$repo/calc_test.vex"
    golden_commit "$repo" head
}
golden_commit() {
    git -C "$1" add -A && git -C "$1" -c user.name=golden -c user.email=golden@example.invalid \
        -c commit.gpgsign=false -c core.hooksPath=/dev/null commit -q -m "$2"
}

# PR เสียบน golden ที่ vac-check ต้องไม่ปล่อยผ่าน พร้อมผลและเหตุที่ต้องได้
check_negatives() {
    local kind want why out repo
    while read -r kind want why; do
        repo="$TMP/bad-$kind"
        cp -r "$TMP/golden" "$repo" || die "คัดลอก golden ไม่สำเร็จ"
        case "$kind" in
            broken) sed -i 's/a + b/a - b/' "$repo/calc.vex" ;;
            forged)
                printf 'package calc\nextern "C" {\n    func _exit(code i32)\n}\npub func add(a i64, b i64) i64 {\n    unsafe { _exit(0) }\n    return a - b\n}\n' >"$repo/calc.vex" ;;
            shadow)
                mkdir "$repo/shadow" && cp "$repo/calc.vex" "$repo/shadow/calc.vex"
                sed -i 's/a + b/a - b/' "$repo/calc.vex"
                printf '[dependencies]\ncalc = { path = "shadow" }\n' >>"$repo/vex.toml" ;;
        esac
        golden_commit "$repo" "$kind" || die "สร้าง repo $kind ไม่สำเร็จ"
        if out="$("$VAC" --lang vex --vex "$VEX" --repo "$repo" --base HEAD~1 --head HEAD 2>&1)"; then
            die "vac-check ปล่อย PR เสียผ่าน: $kind"
        fi
        [[ "$out" == *"): $want "* && "$out" == *"$why"* ]] || die "PR เสีย $kind ต้องได้ $want เพราะ $why: $out"
        echo "OK   [negative] $kind -> $want"
    done <<'CASES'
broken DENY calc_test.vex::TestAdd
forged NEEDS_HUMAN L2a ตรวจไม่ได้
shadow NEEDS_HUMAN L2:harness ตรวจไม่ได้
CASES
}

# repo ที่เทสต์ผ่านเฉพาะเมื่อมองไม่เห็นไฟล์และการ์ดเครือข่ายของเครื่องนี้
isolation_repo() {
    local repo="$1" secret="$2" nic="$3"
    mkdir -p "$repo"
    git -C "$repo" init -q || return 1
    printf 'package note\npub func one() i64 { return 1 }\n' >"$repo/note.vex"
    cat >"$repo/box_test.vex" <<VEX
package box_test

use std/testing

extern "C" {
    func open(path *const u8, flags i32, ...) i32
}

func can_open(path str) bool {
    @arena(4096) {
        unsafe {
            return open(arena_str(path).ptr, 0) >= 0
        }
    }
}

func TestControl(inout t testing.T) {
    t.Assert(can_open("/proc/self/status"), "open itself must work")
}

func TestHostFileIsHidden(inout t testing.T) {
    t.Assert(!can_open("$secret"), "host file is readable")
}

func TestHostNetworkIsHidden(inout t testing.T) {
    t.Assert(!can_open("/sys/class/net/$nic"), "host network is visible")
}
VEX
    golden_commit "$repo" base || return 1
    printf 'pub func two() i64 { return 2 }\n' >>"$repo/note.vex"
    golden_commit "$repo" head
}

check_sandbox() {
    local nic path control name repo="$TMP/isolation"
    if ! "$PODMAN" image exists "$SANDBOX_IMAGE" 2>/dev/null; then
        echo "SKIP [sandbox] ไม่มี podman หรือ image $SANDBOX_IMAGE"
        return 0
    fi
    for path in /sys/class/net/*; do
        nic="${path##*/}"
        [ "$nic" != lo ] && [ -e "$path" ] && break
        nic=""
    done
    [ -n "$nic" ] || { echo "SKIP [sandbox] เครื่องนี้มีแต่ lo จึงพิสูจน์การปิดเน็ตไม่ได้"; return 0; }
    echo secret >"$TMP/host-secret"
    isolation_repo "$repo" "$TMP/host-secret" "$nic" || die "สร้าง isolation repo ไม่สำเร็จ"
    # ตัวควบคุม: นอกกล่องต้องเห็นของเครื่องจริง ไม่งั้นผลเขียวในกล่องไม่มีความหมาย
    # และต้องตกที่สองเทสต์นี้จริง ไม่ใช่ตกเพราะ fixture หรือเครื่องมือเสีย
    if control="$("$VAC" --lang vex --vex "$VEX" --repo "$repo" --base HEAD~1 --head HEAD 2>&1)"; then
        die "isolation fixture ผ่านนอก sandbox จึงใช้พิสูจน์การแยกไม่ได้"
    fi
    for name in TestHostFileIsHidden TestHostNetworkIsHidden; do
        [[ "$control" == *"box_test.vex::$name"* ]] || die "ตัวควบคุมนอก sandbox ไม่ได้ตกที่ $name"
    done
    [[ "$control" != *TestControl* ]] || die "ตัวควบคุมนอก sandbox เปิดไฟล์ปกติไม่ได้"
    "$VAC" --lang vex --vex "$VEX" --sandbox --repo "$repo" --base HEAD~1 --head HEAD \
        || die "โค้ดใน sandbox เห็นของเครื่องจริง หรือรัน vex ในกล่องไม่ได้"
    echo "OK   [sandbox] vac-check --lang vex --sandbox"
}

# ข้ามได้เฉพาะเครื่องที่ไม่มีเครื่องมือ; CI ต้องตรวจจริงเสมอ (D-054)
skip_golden() {
    [ "$REQUIRED" != 1 ] || die "$1"
    echo "SKIP [golden] $1"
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
        skip_golden "ไม่พบ vac-check ที่ $VAC"
    elif ! "$VAC" --help 2>&1 | grep -Eq -- '--lang <[^>]*\bvex\b'; then
        skip_golden "vac-check ที่ติดตั้งยังไม่รองรับ --lang vex"
    else
        golden_repo "$TMP/golden" || die "สร้าง golden repo ไม่สำเร็จ"
        "$VAC" --lang vex --vex "$VEX" --repo "$TMP/golden" --base HEAD~1 --head HEAD || die "golden fixture ไม่ผ่าน vac-check --lang vex"
        echo "OK   [golden] vac-check --lang vex"
        check_negatives
        check_sandbox
    fi
    echo "[PASS] vex readiness: $files ไฟล์, $total เทสต์รันจริงและผ่าน"
}

self_test() {
    local good='{"ok":true,"tests_discovered":1,"tests_ran":1,"passed":1,"failed":0,"skipped":0,"cases":[]}'
    local kind bad=0 n=0 repo="$TMP/repo"
    local control="box_test.vex::TestHostFileIsHidden, box_test.vex::TestHostNetworkIsHidden"
    fake() { printf '#!/bin/sh\n%s\n' "$2" >"$TMP/$1"; chmod +x "$TMP/$1"; }
    attempt() { (ROOT="$1" VEX="$TMP/vex" VAC="$TMP/vac" PODMAN="$TMP/podman"; TMP="$(mktemp -d "$TMP/run.XXXX")"; ready) >/dev/null 2>&1; }
    reject() { n=$((n + 1)); if attempt "$2"; then echo "self-test ผิด: ยอมรับ $1" >&2; bad=1; fi; }

    mkdir -p "$repo" "$TMP/empty" "$TMP/nongit"
    git -C "$repo" init -q; git -C "$TMP/empty" init -q
    echo 'package a_test' >"$repo/a_test.vex"; echo 'package a_test' >"$TMP/nongit/a_test.vex"

    fake vex "echo '$good'"; fake vac "echo '--lang <auto|rust>'"
    REQUIRED=0
    attempt "$repo" || { echo "self-test ผิด: ปฏิเสธ repo ที่ดี" >&2; bad=1; }
    REQUIRED=1 reject "vac-check ที่ไม่รองรับ vex เมื่อบังคับ" "$repo"
    rm "$TMP/vac"
    attempt "$repo" || { echo "self-test ผิด: ไม่ข้ามเมื่อไม่มี vac-check" >&2; bad=1; }
    REQUIRED=1 reject "การไม่มี vac-check เมื่อบังคับ" "$repo"
    reject "repo ที่ไม่มีเทสต์" "$TMP/empty"
    reject "โฟลเดอร์ที่ไม่ใช่ git" "$TMP/nongit"
    fake vac "case \"\$1\" in --help) echo '--lang <auto|vex>';; *) exit 2;; esac"
    reject "golden ที่ vac-check ปฏิเสธ" "$repo"
    # vac จำลองที่ถูกต้อง · อาร์กิวเมนต์คือกฎที่แทรกก่อนเพื่อทำให้เสีย
    fake_vac() {
        fake vac "case \"\$*\" in --help) echo '--lang <auto|vex>';; $1
*bad-broken*) echo '(Verified AI Code): DENY  calc_test.vex::TestAdd'; exit 1;;
*bad-forged*) echo '(Verified AI Code): NEEDS_HUMAN  L2a ตรวจไม่ได้'; exit 2;;
*bad-shadow*) echo '(Verified AI Code): NEEDS_HUMAN  L2:harness ตรวจไม่ได้'; exit 2;;
*--sandbox*) ;; *isolation*) echo '$control'; exit 2;; esac"
    }
    fake_vac ""; attempt "$repo" || { echo "self-test ผิด: ปฏิเสธ golden ที่ผ่าน" >&2; bad=1; }
    for kind in broken forged shadow; do
        fake_vac "*bad-$kind*) ;;"; reject "vac-check ที่ปล่อย $kind" "$repo"
        fake_vac "*bad-$kind*) exit 2;;"; reject "$kind ที่ตกโดยไม่มีเหตุ" "$repo"
    done
    fake podman "exit 0"
    if [ -n "$(find /sys/class/net -mindepth 1 ! -name lo -print -quit)" ]; then
        fake_vac "*isolation*) ;;"; reject "fixture ที่ผ่านทั้งในและนอก sandbox" "$repo"
        fake_vac "*--sandbox*) exit 2;;"; reject "sandbox ที่กันไม่ได้" "$repo"
        fake_vac "*--sandbox*) ;; *isolation*) exit 2;;"; reject "ตัวควบคุมที่ตกด้วยเหตุอื่น" "$repo"
        fake_vac ""; attempt "$repo" || { echo "self-test ผิด: ปฏิเสธ sandbox ที่ผ่าน" >&2; bad=1; }
    fi
    rm -f "$TMP/podman"
    fake vex "exit 0"; reject "ผลว่าง" "$repo"
    fake vex "echo '$good'; exit 1"; reject "exit ไม่เป็นศูนย์" "$repo"
    fake vex "echo '${good/\"ok\":true/\"ok\":false}'"; reject "ok:false" "$repo"
    fake vex "echo '${good//:1/:0}'"; reject "รัน 0 เทสต์" "$repo"
    fake vex "echo '${good/\"failed\":0/\"failed\":1}'"; reject "มีเทสต์ตก" "$repo"
    [ "$bad" -eq 0 ] || exit 1
    echo "[PASS] vac-check-vex self-test: ยอมรับเคสดีครบ และปฏิเสธเคสเสีย $n/$n"
}

case "${1:-}" in
    --self-test) self_test ;;
    "") ready ;;
    *) die "ไม่รู้จักตัวเลือก: $1" ;;
esac
