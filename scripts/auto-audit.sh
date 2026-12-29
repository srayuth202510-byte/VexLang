#!/usr/bin/env bash
# auto-audit.sh — กฎตายตัวที่ตรวจโค้ดของ VexLang เอง (ดัดแปลงจาก TesWayAiHa)
#
# โหมด:
#   (ไม่มี)       ตรวจทั้ง repo พิมพ์ OK/FAIL ทุกกฎ, exit 1 ถ้ามี FAIL
#   --hook        ใช้เป็น PostToolUse hook: เงียบเมื่อผ่าน, exit 2 + stderr เมื่อตก
#   --self-test   ฉีดเคสเสียใน temp git repo เพื่อยืนยันว่าทุกกฎจับได้จริง (P5 / INH-001)
#
# บรรทัดที่ตั้งใจให้ยกเว้นได้ ใส่ comment `vex-audit: allow` พร้อมเหตุผล
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEFAULT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
ROOT="${VEX_AUDIT_ROOT:-$DEFAULT_ROOT}"
REPORT=""
FAILURES=0

fail() { FAILURES=$((FAILURES + 1)); REPORT+="FAIL [$1] $2"$'\n'; }
ok()   { REPORT+="OK   [$1]"$'\n'; }

list_files() {
    git -C "$ROOT" ls-files -z --cached --others --exclude-standard 2>/dev/null
}

scan() {
    local re="$1" path_re="$2" hide="${3:-}"
    while IFS= read -r -d '' f; do
        [[ "$f" =~ $path_re ]] || continue
        [[ -f "$ROOT/$f" ]] || continue
        grep -nIE -- "$re" "$ROOT/$f" 2>/dev/null | grep -v 'vex-audit: allow' |
            if [[ -n "$hide" ]]; then cut -d: -f1 | sed "s|^|$f:|"; else sed "s|^|$f:|"; fi
    done < <(list_files)
}

check_lints() {
    local bad="" f found=0
    while IFS= read -r -d '' f; do
        [[ "$f" =~ ^crates/[^/]+/Cargo\.toml$ ]] || continue
        found=1
        awk '/^\[lints\]/{s=1;next} /^\[/{s=0} s && /^[[:space:]]*workspace[[:space:]]*=[[:space:]]*true/{x=1} END{exit !x}' \
            "$ROOT/$f" || bad+="$f "
    done < <(list_files)
    if [[ "$found" -eq 0 ]]; then
        fail lints "ไม่พบ crates/*/Cargo.toml (D-054: ผลว่าง != ผ่าน)"
    elif [[ -n "$bad" ]]; then
        fail lints "ไม่มี [lints] workspace = true: $bad"
    else
        ok lints
    fi
}

check_default_allow() {
    local hits
    hits="$(scan 'unwrap_or\(\s*(true|[A-Za-z_:]*::(Pass|Passed|Allow|Allowed|Clean))\s*\)' '\.rs$')"
    if [[ -n "$hits" ]]; then fail default-allow "default-allow (P1):"$'\n'"$hits"; else ok default-allow; fi
}

check_bare_ignore() {
    local hits
    hits="$(scan '#\[ignore\]' '\.rs$')"
    if [[ -n "$hits" ]]; then fail bare-ignore "#[ignore] ไม่มีเหตุผล ใช้ #[ignore = \"...\"]:"$'\n'"$hits"; else ok bare-ignore; fi
}

check_retries() {
    local f="$ROOT/.config/nextest.toml" bad
    if [[ ! -f "$f" ]]; then fail retries ".config/nextest.toml หายไป"; return; fi
    bad="$(grep -nE '^[[:space:]]*retries[[:space:]]*=' "$f" | grep -vE '=[[:space:]]*0[[:space:]]*(#.*)?$')"
    if [[ -n "$bad" ]]; then fail retries "nextest ต้อง retries = 0:"$'\n'"$bad"; else ok retries; fi
}

check_secrets() {
    local re hits
    # ประกอบคำด้วย string concat เพื่อไม่ให้ self-match กับไฟล์สคริปต์นี้เอง
    re='-----BEGIN ([A-Z]+ )*PRIVATE KEY-----|gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{40,}'
    re+='|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,}|sk-ant-[A-Za-z0-9_-]{20,}|glpat-[A-Za-z0-9_-]{20}'
    hits="$(scan "$re" '.' hide)"
    if [[ -n "$hits" ]]; then fail secrets "พบสิ่งที่ดูเหมือน secret (INH-002):"$'\n'"$hits"; else ok secrets; fi
}

run_all_checks() {
    REPORT=""
    FAILURES=0
    check_lints
    check_default_allow
    check_bare_ignore
    check_retries
    check_secrets
}

SELF_TEST_TMP=""
cleanup_self_test() {
    [[ -n "$SELF_TEST_TMP" ]] && rm -rf "$SELF_TEST_TMP"
}

self_test() {
    local tmp
    tmp="$(mktemp -d)" || { echo "self-test: mktemp failed" >&2; exit 1; }
    SELF_TEST_TMP="$tmp"
    trap cleanup_self_test EXIT

    git -C "$tmp" init -q
    mkdir -p "$tmp/crates/demo/src" "$tmp/.config"
    cat >"$tmp/crates/demo/Cargo.toml" <<'EOF'
[package]
name = "demo"
version = "0.1.0"
edition = "2024"

[lints]
workspace = true
EOF
    printf 'fn ok() -> bool { false }\n' >"$tmp/crates/demo/src/lib.rs"
    printf '[profile.default]\nretries = 0\n' >"$tmp/.config/nextest.toml"

    # 1) repo สะอาดต้องผ่าน
    ROOT="$tmp" run_all_checks
    if (( FAILURES != 0 )); then
        echo "self-test FAIL: clean repo should pass:" >&2
        printf '%s' "$REPORT" >&2
        exit 1
    fi

    # 2) lints: ลบ [lints] workspace = true
    cat >"$tmp/crates/demo/Cargo.toml" <<'EOF'
[package]
name = "demo"
version = "0.1.0"
edition = "2024"
EOF
    ROOT="$tmp" run_all_checks
    [[ "$REPORT" == *"FAIL [lints]"* ]] || { echo "self-test FAIL: lints did not catch missing workspace lints" >&2; exit 1; }
    cat >"$tmp/crates/demo/Cargo.toml" <<'EOF'
[package]
name = "demo"
version = "0.1.0"
edition = "2024"

[lints]
workspace = true
EOF

    # 3) default-allow
    printf 'fn bad(v: Option<bool>) -> bool { v.unwrap_or(true) }\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    [[ "$REPORT" == *"FAIL [default-allow]"* ]] || { echo "self-test FAIL: default-allow did not catch unwrap_or(true)" >&2; exit 1; }

    # 4) bare-ignore
    printf '#[ignore]\n#[test]\nfn skipped() {}\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    [[ "$REPORT" == *"FAIL [bare-ignore]"* ]] || { echo "self-test FAIL: bare-ignore did not catch #[ignore]" >&2; exit 1; }
    printf 'fn ok() -> bool { false }\n' >"$tmp/crates/demo/src/lib.rs"

    # 5) retries != 0
    printf '[profile.default]\nretries = 2\n' >"$tmp/.config/nextest.toml"
    ROOT="$tmp" run_all_checks
    [[ "$REPORT" == *"FAIL [retries]"* ]] || { echo "self-test FAIL: retries did not catch retries = 2" >&2; exit 1; }
    printf '[profile.default]\nretries = 0\n' >"$tmp/.config/nextest.toml"

    # 6) secrets (ประกอบ string ตอน runtime เพื่อไม่ให้สแกนเจอในไฟล์นี้)
    local fake_tok="ghp_"
    fake_tok+="0123456789abcdefghijklmnopqrstuvwxyz"
    printf 'TOKEN=%s\n' "$fake_tok" >"$tmp/leak.txt"
    ROOT="$tmp" run_all_checks
    [[ "$REPORT" == *"FAIL [secrets]"* ]] || { echo "self-test FAIL: secrets did not catch synthetic token" >&2; exit 1; }
    [[ "$REPORT" != *"$fake_tok"* ]] || { echo "self-test FAIL: secrets leaked token value (INH-002)" >&2; exit 1; }

    echo "[PASS] auto-audit self-test: clean pass + 5/5 injected violations caught without leaking secret"
}

case "${1:-}" in
    --self-test)
        self_test
        ;;
    --hook)
        run_all_checks
        if (( FAILURES > 0 )); then
            printf '%s' "$REPORT" | grep -v '^OK' >&2
            exit 2
        fi
        ;;
    "")
        run_all_checks
        printf '%s' "$REPORT"
        (( FAILURES == 0 )) || exit 1
        ;;
    *)
        echo "usage: auto-audit.sh [--hook|--self-test]" >&2
        exit 64
        ;;
esac
