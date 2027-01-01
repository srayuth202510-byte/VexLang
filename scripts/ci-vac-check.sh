#!/usr/bin/env bash
# ci-vac-check.sh — ดาวน์โหลด vac-check ที่ตรึง sha256 ไว้แล้วรันใน CI (D-030, D-035)
#
# โหมด:
#   (ไม่มี)       อ่าน EVENT/REF/BEFORE จาก workflow; ผ่านเมื่อได้ PASS หรือเมื่อเป็นการเปลี่ยนสเปก
#                 ที่ผ่านทุกชั้นและมีคนรออนุมัติอยู่ (เขียน result ลง GITHUB_OUTPUT)
#   --self-test   ฉีดไฟล์, ประวัติ git, ผลตรวจ และการตั้งค่าที่ผิดแล้วยืนยันว่าถูกปฏิเสธ (P5)
set -euo pipefail

# เปลี่ยนเวอร์ชัน = แก้สองค่านี้พร้อมกัน; ชื่อ tag คือ commit ของ TesWayAiHa ที่ใช้ build
VAC_TAG="vac-check-9276efb"
VAC_SHA256="dd33a44b1976e14621fe6868b65006aec2c8bdb43a4b66b755dad6cd6bd57e7e"
VAC_URL="https://github.com/srayuth202510-byte/VexLang/releases/download/$VAC_TAG/vac-check-x86_64-unknown-linux-musl"

ENV_URL="https://api.github.com/repos/srayuth202510-byte/VexLang/environments/spec-change"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
die() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

# fetch <url> <sha256> <ปลายทาง> <โปรโตคอลที่ยอมรับ>: ไฟล์จะรันได้ก็ต่อเมื่อ sha256 ตรงเท่านั้น
fetch() {
    local got
    curl -fsSL --proto "=$4" --max-redirs 5 --retry 3 -o "$3" "$1" || die "ดาวน์โหลด vac-check ไม่สำเร็จ: $1"
    got="$(sha256sum "$3" | cut -d' ' -f1)"
    [ "$got" = "$2" ] || { rm -f "$3"; die "sha256 ของ vac-check ไม่ตรง: ได้ $got"; }
    chmod 0755 "$3"
}

# resolve_base <repo> <event> <ref> <before>: พิมพ์ commit ที่ใช้เทียบ หรือไม่ผ่านเมื่อหาไม่ได้
resolve_base() {
    local repo="$1" event="$2" ref="$3" before="$4" base
    if [ "$event" = pull_request ]; then
        # checkout ของ PR เป็น merge commit: parent แรกคือ base ที่ใช้ merge จริง
        git -C "$repo" rev-parse -q --verify 'HEAD^2^{commit}' >/dev/null || die "HEAD ของ PR ไม่ใช่ merge commit"
        base="$(git -C "$repo" rev-parse 'HEAD^1')"
    elif [ "$event" = push ] && [ "$ref" = refs/heads/main ]; then
        base="$(git -C "$repo" rev-parse -q --verify "$before^{commit}")" || die "ไม่พบ commit ของ main ก่อน push: '$before'"
        git -C "$repo" merge-base --is-ancestor "$base" HEAD || die "main ถูกเขียนทับ (force push) จึงเทียบไม่ได้"
    elif [ "$event" = push ]; then
        base="$(git -C "$repo" merge-base origin/main HEAD)" || die "ไม่พบจุดที่แยกจาก main"
    else
        die "ไม่รู้จัก event: '$event'"
    fi
    printf '%s\n' "$base"
}

# classify <exit code> <log>: พิมพ์ PASS หรือ NEEDS_HUMAN; ผลอื่นทั้งหมดคือไม่ผ่าน
# NEEDS_HUMAN ที่ตรวจไม่ครบไม่ใช่เรื่องที่กดอนุมัติแทนได้ จึงรับเฉพาะการเปลี่ยนสเปกที่ผ่านทุกชั้น
classify() {
    local head
    if [ "$1" = 0 ]; then echo PASS; return; fi
    [ "$1" = 2 ] || die "vac-check ไม่ผ่าน (exit $1)"
    head="$(head -n 2 "$2")"
    case "$head" in
        *": NEEDS_HUMAN  (ระบอบ spec-change "*$'\n'"  พิสูจน์ได้: ผ่านทุกชั้นที่บล็อกได้") echo NEEDS_HUMAN ;;
        *) die "vac-check ตรวจไม่ครบ จึงให้คนอนุมัติแทนไม่ได้" ;;
    esac
}

# require_reviewer <ไฟล์ JSON ของ environment>
# environment ที่ไม่ได้ตั้งผู้อนุมัติจะถูก GitHub สร้างให้และปล่อยผ่านทันที
require_reviewer() {
    grep -Eq '"type": ?"required_reviewers"' "$1" ||
        die "environment 'spec-change' ยังไม่ได้ตั้ง Required reviewers จึงรออนุมัติไม่ได้"
}

self_test() {
    local good repo a b c zero=0000000000000000000000000000000000000000
    printf 'tool\n' >"$TMP/asset"
    good="$(sha256sum "$TMP/asset" | cut -d' ' -f1)"
    fetch "file://$TMP/asset" "$good" "$TMP/ok" file
    [ -x "$TMP/ok" ] || die "self-test: ไฟล์ที่ sha256 ตรงต้องรันได้"
    if (fetch "file://$TMP/asset" "${good/[0-9a-f]/x}" "$TMP/bad" file) 2>/dev/null; then die "self-test: ยอมรับ sha256 ที่ผิด"; fi
    [ ! -e "$TMP/bad" ] || die "self-test: ไฟล์ที่ sha256 ผิดยังค้างอยู่"
    if (fetch "file://$TMP/none" "$good" "$TMP/none.out" file) 2>/dev/null; then die "self-test: ยอมรับไฟล์ที่ไม่มีจริง"; fi
    if (fetch "file://$TMP/asset" "$good" "$TMP/proto" https) 2>/dev/null; then die "self-test: ยอมรับโปรโตคอลอื่นนอกจาก https"; fi

    # a --- b (origin/main)
    #  \--- c (branch) ; m = merge ของ b กับ c
    repo="$TMP/repo"
    git init -q -b main "$repo"
    commit() {
        git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false \
            -c core.hooksPath=/dev/null "$@"
    }
    commit commit -q --allow-empty -m a; a="$(git -C "$repo" rev-parse HEAD)"
    commit commit -q --allow-empty -m b; b="$(git -C "$repo" rev-parse HEAD)"
    git -C "$repo" update-ref refs/remotes/origin/main "$b"
    expect() { # <ต้องได้ หรือ FAIL> <event> <ref> <before>
        local want="$1" got; shift
        got="$(resolve_base "$repo" "$@" 2>/dev/null)" || got=FAIL
        [ "$got" = "$want" ] || die "self-test: base ของ '$*' ต้องได้ $want แต่ได้ $got"
    }
    expect "$a" push refs/heads/main "$a"
    expect FAIL push refs/heads/main "$zero"
    expect FAIL push refs/heads/main ""
    expect FAIL pull_request refs/pull/1/merge ""
    expect FAIL schedule refs/heads/main "$a"
    git -C "$repo" checkout -q -b work "$a"
    commit commit -q --allow-empty -m c; c="$(git -C "$repo" rev-parse HEAD)"
    expect "$a" push refs/heads/work "$zero"
    expect FAIL push refs/heads/main "$b"
    git -C "$repo" checkout -q --detach "$b"
    commit merge -q --no-ff -m m "$c"
    expect "$b" pull_request refs/pull/1/merge ""
    git -C "$repo" update-ref -d refs/remotes/origin/main
    expect FAIL push refs/heads/work "$zero"

    local title='🛡️ Testimony (Verified AI Code)' proven='  พิสูจน์ได้: ผ่านทุกชั้นที่บล็อกได้'
    result() { # <ต้องได้ หรือ FAIL> <exit code> <บรรทัดแรก> <บรรทัดสอง>
        local want="$1" got
        printf '%s\n%s\n' "$3" "$4" >"$TMP/log"
        got="$(classify "$2" "$TMP/log" 2>/dev/null)" || got=FAIL
        [ "$got" = "$want" ] || die "self-test: ผล exit $2 '$3' ต้องเป็น $want แต่ได้ $got"
    }
    result PASS 0 "$title: PASS  (ระบอบ bugfix · ระดับ V0)" "$proven"
    result NEEDS_HUMAN 2 "$title: NEEDS_HUMAN  (ระบอบ spec-change · ระดับ V0)" "$proven"
    result FAIL 1 "$title: DENY  (ระบอบ spec-change · ระดับ V0)" "$proven"
    result FAIL 2 "$title: NEEDS_HUMAN  (ระบอบ bugfix · ระดับ V0)" "$proven"
    result FAIL 2 "$title: NEEDS_HUMAN  (ระบอบ spec-change · ระดับ V0)" "  พิสูจน์ได้: ยังพิสูจน์ไม่ได้"
    result FAIL 2 "make: error" ""
    result FAIL 70 "$title: NEEDS_HUMAN  (ระบอบ spec-change · ระดับ V0)" "$proven"
    printf '{"name":"spec-change","protection_rules":[{"id":1,"type":"required_reviewers"}]}' >"$TMP/env.json"
    (require_reviewer "$TMP/env.json") || die "self-test: ไม่รับ environment ที่มีผู้อนุมัติ"
    printf '{"name":"spec-change","protection_rules":[{"id":1,"type":"wait_timer"}]}' >"$TMP/env.json"
    if (require_reviewer "$TMP/env.json") 2>/dev/null; then die "self-test: ยอมรับ environment ที่ไม่มีผู้อนุมัติ"; fi
    echo "self-test: OK (ci-vac-check จับ sha256, base, ผลตรวจ และ environment ที่ผิดได้)"
}

case "${1:-}" in
    --self-test) self_test; exit 0 ;;
    "") ;;
    *) die "ไม่รู้จักตัวเลือก: $1" ;;
esac

base="$(resolve_base "$ROOT" "${EVENT:-}" "${REF:-}" "${BEFORE:-}")"
if [ "$base" = "$(git -C "$ROOT" rev-parse HEAD)" ]; then
    echo "OK: ไม่มี commit ใหม่เทียบกับ main ($base) จึงไม่มีอะไรให้ตรวจ"
    exit 0
fi
fetch "$VAC_URL" "$VAC_SHA256" "$TMP/vac-check" https
# vac-check รัน cargo แบบออฟไลน์ แต่ runner ใหม่ยังไม่มี dependency จึงดึงของทั้งสองฝั่งตาม Cargo.lock ไว้ก่อน
mkdir "$TMP/base"
git -C "$ROOT" archive "$base" | tar -x -C "$TMP/base"
for dir in "$TMP/base" "$ROOT"; do
    (cd "$dir" && cargo fetch --locked) || die "ดึง dependency ตาม Cargo.lock ไม่สำเร็จ: $dir"
done
# เรียกตรงแทน `make vac-check` เพราะ make แปลง exit code ทุกแบบเป็น 2
code=0
(cd "$ROOT" && "$TMP/vac-check" --lang rust --base "$base" --head HEAD) >"$TMP/result.log" || code=$?
cat "$TMP/result.log"
result="$(classify "$code" "$TMP/result.log")"
if [ "$result" = NEEDS_HUMAN ]; then
    curl -fsSL --proto '=https' --retry 3 -H "Authorization: Bearer ${GH_TOKEN:-}" -o "$TMP/env.json" "$ENV_URL" ||
        die "ไม่พบ environment 'spec-change' (Settings > Environments) จึงรออนุมัติไม่ได้"
    require_reviewer "$TMP/env.json"
    # ข้อความมาจาก commit และชื่อเทสต์ จึงย่อหน้าเป็นโค้ดไม่ให้ตีความเป็น Markdown
    { echo "### รอคนอนุมัติการเปลี่ยนสเปก"; echo; sed 's/^/    /' "$TMP/result.log"; } >>"${GITHUB_STEP_SUMMARY:-/dev/null}"
fi
# `make verify` ข้ามส่วนนี้เมื่อไม่มี vac-check จึงต้องบังคับที่นี่ ไม่งั้น CI ไม่เคยตรวจ --lang vex (D-054)
(cd "$ROOT" && VAC_REQUIRED=1 VAC_CHECK="$TMP/vac-check" make vex-vac-check) || die "vac-check --lang vex ไม่ผ่าน"
echo "result=$result" >>"${GITHUB_OUTPUT:-/dev/null}"
