#!/usr/bin/env bash
# auto-audit.sh — กฎตายตัวที่ตรวจโค้ดของ VexLang เอง (ดัดแปลงจาก TesWayAiHa)
#
# โหมด:
#   (ไม่มี)       ตรวจทั้ง repo พิมพ์ OK/FAIL ทุกกฎ, exit 1 ถ้ามี FAIL
#   --hook        ใช้เป็น PostToolUse hook: เงียบเมื่อผ่าน, exit 2 + stderr เมื่อตก
#   --self-test   ฉีดเคสเสียใน temp git repo และ non-git dir เพื่อยืนยันว่าทุกกฎจับได้จริง (P5 / INH-001)
#
# บรรทัดที่ตั้งใจให้ยกเว้นได้ ใส่ comment `vex-audit: allow` พร้อมเหตุผล
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEFAULT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
ROOT="${VEX_AUDIT_ROOT:-$DEFAULT_ROOT}"
REPORT=""
FAILURES=0
FILES_OK=0
FILE_LIST_PATH=""
SELF_TEST_TMP=""
NON_GIT_TMP=""

fail() { FAILURES=$((FAILURES + 1)); REPORT+="FAIL [$1] $2"$'\n'; }
ok()   { REPORT+="OK   [$1]"$'\n'; }

cleanup_temps() {
    [[ -n "$FILE_LIST_PATH" ]] && rm -f "$FILE_LIST_PATH"
    [[ -n "$SELF_TEST_TMP" ]] && rm -rf "$SELF_TEST_TMP"
    [[ -n "$NON_GIT_TMP" ]] && rm -rf "$NON_GIT_TMP"
    return 0
}
trap cleanup_temps EXIT

collect_files() {
    FILES_OK=0
    if [[ -n "$FILE_LIST_PATH" ]]; then
        rm -f "$FILE_LIST_PATH"
    fi
    FILE_LIST_PATH="$(mktemp)" || {
        fail git-files "สร้างไฟล์ชั่วคราวสำหรับรายการไฟล์ไม่สำเร็จ"
        return 1
    }

    if ! git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        fail git-files "$ROOT ไม่ใช่ git work tree — ปฏิเสธผลสแกนว่าง (D-054)"
        return 1
    fi

    if ! git -C "$ROOT" ls-files -z --cached --others --exclude-standard >"$FILE_LIST_PATH" 2>/dev/null; then
        fail git-files "git ls-files ล้มเหลว — ปฏิเสธผลสแกนว่าง (D-054)"
        return 1
    fi

    if [[ ! -s "$FILE_LIST_PATH" ]]; then
        fail git-files "git ls-files คืนรายการไฟล์ว่าง (D-054)"
        return 1
    fi

    FILES_OK=1
    ok git-files
    return 0
}

scan() {
    local re="$1" path_re="$2" hide="${3:-}"
    local f
    while IFS= read -r -d '' f; do
        [[ "$f" =~ $path_re ]] || continue
        [[ -f "$ROOT/$f" ]] || continue
        grep -nIE -- "$re" "$ROOT/$f" 2>/dev/null | grep -v 'vex-audit: allow' |
            if [[ -n "$hide" ]]; then cut -d: -f1 | sed "s|^|$f:|"; else sed "s|^|$f:|"; fi
    done <"$FILE_LIST_PATH"
}

check_lints() {
    if (( FILES_OK == 0 )); then
        fail lints "ตรวจไม่ได้เพราะ git ls-files ล้มเหลว (D-054)"
        return
    fi
    local bad="" f found=0
    while IFS= read -r -d '' f; do
        [[ "$f" =~ ^crates/[^/]+/Cargo\.toml$ ]] || continue
        found=1
        awk '/^\[lints\]/{s=1;next} /^\[/{s=0} s && /^[[:space:]]*workspace[[:space:]]*=[[:space:]]*true/{x=1} END{exit !x}' \
            "$ROOT/$f" || bad+="$f "
    done <"$FILE_LIST_PATH"
    if [[ "$found" -eq 0 ]]; then
        fail lints "ไม่พบ crates/*/Cargo.toml (D-054: ผลว่าง != ผ่าน)"
    elif [[ -n "$bad" ]]; then
        fail lints "ไม่มี [lints] workspace = true: $bad"
    else
        ok lints
    fi
}

check_default_allow() {
    if (( FILES_OK == 0 )); then
        fail default-allow "ตรวจไม่ได้เพราะ git ls-files ล้มเหลว (D-054)"
        return
    fi
    local re hits derive_hits="" f hit
    re='unwrap_or\(\s*(true|[A-Za-z_:]*::(Pass|Passed|Allow|Allowed|Clean))\s*\)'
    re+='|unwrap_or_else\(\s*\|[^|]*\|\s*\{?\s*(true|[A-Za-z_:]*::(Pass|Passed|Allow|Allowed|Clean))\s*\}?\s*\)'
    hits="$(scan "$re" '\.rs$')"

    while IFS= read -r -d '' f; do
        [[ "$f" =~ \.rs$ ]] || continue
        [[ -f "$ROOT/$f" ]] || continue
        hit="$(awk '
            /vex-audit: allow/ { next }
            in_derive {
                if ($0 ~ /(^|[^A-Za-z0-9_])Default([^A-Za-z0-9_]|$)/) {
                    has_default_derive = 1
                    derive_line = NR
                }
                if ($0 ~ /\)\]/) { in_derive = 0 }
                next
            }
            /#\[derive\(/ {
                if ($0 ~ /(^|[^A-Za-z0-9_])Default([^A-Za-z0-9_]|$)/) {
                    has_default_derive = 1
                    derive_line = NR
                }
                if ($0 !~ /\)\]/) { in_derive = 1 }
                next
            }
            has_default_derive {
                if ($0 ~ /^[[:space:]]*$/ || $0 ~ /^[[:space:]]*\/\// || $0 ~ /^[[:space:]]*#\[/) {
                    next
                }
                if ($0 ~ /(pub(\([^)]*\))?[[:space:]]+)?(struct|enum)[[:space:]]+(DiagnosticsReport|Verdict)([^A-Za-z0-9_]|$)/) {
                    print FILENAME ":" derive_line ": " $0
                }
                has_default_derive = 0
            }
        ' "$ROOT/$f")"
        [[ -n "$hit" ]] && derive_hits+="$hit"$'\n'
    done <"$FILE_LIST_PATH"

    if [[ -n "$hits" || -n "$derive_hits" ]]; then
        fail default-allow "default-allow (P1):"$'\n'"${hits}${derive_hits}"
    else
        ok default-allow
    fi
}

check_bare_ignore() {
    if (( FILES_OK == 0 )); then
        fail bare-ignore "ตรวจไม่ได้เพราะ git ls-files ล้มเหลว (D-054)"
        return
    fi
    local hits
    hits="$(scan '#\[ignore(\s*=\s*"\s*")?\]' '\.rs$')"
    if [[ -n "$hits" ]]; then fail bare-ignore "#[ignore] ไม่มีเหตุผลหรือเหตุผลว่าง ใช้ #[ignore = \"...\"]:"$'\n'"$hits"; else ok bare-ignore; fi
}

check_retries() {
    local f="$ROOT/.config/nextest.toml" out
    if [[ ! -f "$f" ]]; then fail retries ".config/nextest.toml หายไป"; return; fi
    if ! out="$(awk '
        /^\[profile\.default\][[:space:]]*(#.*)?$/ { sec="default"; seen_default=1; next }
        /^\[profile\.ci\][[:space:]]*(#.*)?$/      { sec="ci"; seen_ci=1; next }
        /^\[/                                      { sec=""; next }
        /^[[:space:]]*retries[[:space:]]*=/ {
            val=$0
            sub(/^[[:space:]]*retries[[:space:]]*=[[:space:]]*/, "", val)
            sub(/[[:space:]]*(#.*)?$/, "", val)
            if (val != "0") {
                print "line " NR ": retries = " val
                bad=1
            } else {
                if (sec == "default") default_zero=1
                if (sec == "ci") ci_zero=1
            }
        }
        END {
            if (!seen_default) { print "missing [profile.default]"; bad=1 }
            else if (!default_zero) { print "[profile.default] missing explicit retries = 0"; bad=1 }
            if (!seen_ci) { print "missing [profile.ci]"; bad=1 }
            else if (!ci_zero) { print "[profile.ci] missing explicit retries = 0"; bad=1 }
            exit bad ? 1 : 0
        }
    ' "$f")"; then
        fail retries "nextest retries policy ผิด (INH-001):"$'\n'"$out"
    else
        ok retries
    fi
}

check_secrets() {
    if (( FILES_OK == 0 )); then
        fail secrets "ตรวจไม่ได้เพราะ git ls-files ล้มเหลว (D-054)"
        return
    fi
    local re hits
    # ใช้ regex pattern แทนค่า token จริง จึงไม่ self-match กับไฟล์สคริปต์นี้เอง
    re='-----BEGIN ([A-Z]+ )*PRIVATE KEY-----|gh[pousr]_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{40,}'
    re+='|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,}|sk-ant-[A-Za-z0-9_-]{20,}|glpat-[A-Za-z0-9_-]{20}'
    hits="$(scan "$re" '.' hide)"
    if [[ -n "$hits" ]]; then fail secrets "พบสิ่งที่ดูเหมือน secret (INH-002):"$'\n'"$hits"; else ok secrets; fi
}

check_supply_chain() {
    if (( FILES_OK == 0 )); then
        fail supply-chain "ตรวจไม่ได้เพราะ git ls-files ล้มเหลว (D-054)"
        return
    fi
    local bad="" f build_hits="" proc_hits="" mk_out=""
    while IFS= read -r -d '' f; do
        # ข้อยกเว้นเดียวที่อนุมัติแล้ว: คอมไพล์ runtime ภาษา Zig (D-039)
        if [[ "$f" =~ ^crates/.*/build\.rs$ && "$f" != crates/vex-backend-cranelift/build.rs ]]; then
            build_hits+="$f"$'\n'
        fi
    done <"$FILE_LIST_PATH"

    proc_hits="$(scan '^[[:space:]]*proc-macro[[:space:]]*=[[:space:]]*true([^A-Za-z0-9_]|$)' '^crates/[^/]+/Cargo\.toml$')"

    if [[ ! -f "$ROOT/Makefile" ]]; then
        bad+="Makefile หายไป (ต้องบังคับ --locked ตาม D-014)"$'\n'
    elif ! mk_out="$(awk '
        /^[[:space:]]*cargo[[:space:]]+(check|test|clippy)([^A-Za-z0-9_-]|$)/ {
            seen=1
            if ($0 !~ /(^|[^A-Za-z0-9_-])--locked([^A-Za-z0-9_-]|$)/) {
                print "line " NR ": missing --locked: " $0
                bad=1
            }
        }
        END {
            if (!seen) { print "missing cargo check/test/clippy --locked recipe (D-054)"; bad=1 }
            exit bad ? 1 : 0
        }
    ' "$ROOT/Makefile")"; then
        bad+="$mk_out"$'\n'
    fi

    if [[ -n "$build_hits" ]]; then
        bad+="พบ build.rs ที่ยังไม่ได้รับอนุมัติ (D-014):"$'\n'"$build_hits"
    fi
    if [[ -n "$proc_hits" ]]; then
        bad+="พบ proc-macro = true ที่ยังไม่ได้รับอนุมัติ (D-014):"$'\n'"$proc_hits"$'\n'
    fi

    if [[ -n "$bad" ]]; then
        fail supply-chain "supply-chain policy ผิด (D-014):"$'\n'"$bad"
    else
        ok supply-chain
    fi
}

run_all_checks() {
    REPORT=""
    FAILURES=0
    collect_files
    check_lints
    check_default_allow
    check_bare_ignore
    check_retries
    check_secrets
    check_supply_chain
    if [[ -n "$FILE_LIST_PATH" ]]; then
        rm -f "$FILE_LIST_PATH"
        FILE_LIST_PATH=""
    fi
}

write_clean_makefile() {
    local target="$1"
    cat >"$target" <<'EOF'
check:
	cargo check --locked --workspace

test:
	cargo test --locked --workspace

lint:
	cargo clippy --locked --workspace --all-targets -- -D warnings
EOF
}

write_clean_nextest() {
    local target="$1"
    cat >"$target" <<'EOF'
[profile.default]
retries = 0

[profile.ci]
retries = 0
EOF
}

assert_fail() {
    local rule="$1" label="$2"
    if [[ "$REPORT" != *"FAIL [$rule]"* ]]; then
        echo "self-test FAIL: [$rule] did not fail for case: $label" >&2
        printf '%s' "$REPORT" >&2
        exit 1
    fi
}

self_test() {
    SELF_TEST_TMP="$(mktemp -d)" || { echo "self-test: mktemp failed" >&2; exit 1; }
    NON_GIT_TMP="$(mktemp -d)" || { echo "self-test: mktemp failed" >&2; exit 1; }
    local tmp="$SELF_TEST_TMP"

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
    write_clean_nextest "$tmp/.config/nextest.toml"
    write_clean_makefile "$tmp/Makefile"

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
    assert_fail lints "missing [lints] workspace = true"
    cat >"$tmp/crates/demo/Cargo.toml" <<'EOF'
[package]
name = "demo"
version = "0.1.0"
edition = "2024"

[lints]
workspace = true
EOF

    # 3) default-allow: unwrap_or(true)
    printf 'fn bad(v: Option<bool>) -> bool { v.unwrap_or(true) }\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    assert_fail default-allow "unwrap_or(true)"

    # 4) default-allow: unwrap_or_else(|| true) และรูปแบบ block { true }
    printf 'fn bad(v: Option<bool>) -> bool { v.unwrap_or_else(|| true) }\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    assert_fail default-allow "unwrap_or_else(|| true)"
    printf 'fn bad(v: Option<bool>) -> bool { v.unwrap_or_else(|| { true }) }\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    assert_fail default-allow "unwrap_or_else(|| { true })"

    # 5) default-allow: #[derive(Default)] on DiagnosticsReport
    printf '#[derive(Default)]\nstruct DiagnosticsReport { ok: bool }\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    assert_fail default-allow "derive(Default) on DiagnosticsReport"

    # 6) default-allow: multi-line #[derive(..., Default)] followed by 5 lines of comments/attrs
    cat >"$tmp/crates/demo/src/lib.rs" <<'EOF'
#[derive(
    Debug,
    Default,
)]
/// line 1
/// line 2
/// line 3
#[allow(dead_code)]
// line 5
pub struct DiagnosticsReport { ok: bool }
EOF
    ROOT="$tmp" run_all_checks
    assert_fail default-allow "multi-line derive(Default) separated by 5 lines"

    # 7) bare-ignore: #[ignore], #[ignore = ""], #[ignore = "   "]
    printf '#[ignore]\n#[test]\nfn skipped() {}\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    assert_fail bare-ignore "bare #[ignore]"
    printf '#[ignore = ""]\n#[test]\nfn skipped() {}\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    assert_fail bare-ignore "empty #[ignore = \"\"]"
    printf '#[ignore = "   "]\n#[test]\nfn skipped() {}\n' >"$tmp/crates/demo/src/lib.rs"
    ROOT="$tmp" run_all_checks
    assert_fail bare-ignore "whitespace #[ignore = \"   \"]"
    printf 'fn ok() -> bool { false }\n' >"$tmp/crates/demo/src/lib.rs"

    # 8) retries != 0
    cat >"$tmp/.config/nextest.toml" <<'EOF'
[profile.default]
retries = 2

[profile.ci]
retries = 0
EOF
    ROOT="$tmp" run_all_checks
    assert_fail retries "retries = 2"

    # 9) deleted retries = 0 inside [profile.default]
    cat >"$tmp/.config/nextest.toml" <<'EOF'
[profile.default]
fail-fast = true

[profile.ci]
retries = 0
EOF
    ROOT="$tmp" run_all_checks
    assert_fail retries "deleted retries = 0 in default profile"

    # 10) missing [profile.ci]
    cat >"$tmp/.config/nextest.toml" <<'EOF'
[profile.default]
retries = 0
EOF
    ROOT="$tmp" run_all_checks
    assert_fail retries "missing [profile.ci]"
    write_clean_nextest "$tmp/.config/nextest.toml"

    # 11) secrets in git repo (must fail without leaking token)
    local fake_tok="ghp_"
    fake_tok+="0123456789abcdefghijklmnopqrstuvwxyz"
    printf 'TOKEN=%s\n' "$fake_tok" >"$tmp/leak.txt"
    ROOT="$tmp" run_all_checks
    assert_fail secrets "synthetic token in git repo"
    [[ "$REPORT" != *"$fake_tok"* ]] || { echo "self-test FAIL: secrets leaked token value (INH-002)" >&2; exit 1; }
    rm -f "$tmp/leak.txt"

    # 12) supply-chain: build.rs in crates/*
    printf 'fn main() {}\n' >"$tmp/crates/demo/build.rs"
    ROOT="$tmp" run_all_checks
    assert_fail supply-chain "build.rs in crates/*"
    rm -f "$tmp/crates/demo/build.rs"

    # 12b) ข้อยกเว้นของ D-039 ต้องเป็น path เดียวเท่านั้น
    mkdir -p "$tmp/crates/vex-backend-cranelift/sub"
    printf 'fn main() {}\n' >"$tmp/crates/vex-backend-cranelift/sub/build.rs"
    ROOT="$tmp" run_all_checks
    assert_fail supply-chain "build.rs in a subfolder of the approved crate"
    rm -rf "$tmp/crates/vex-backend-cranelift"

    # 13) supply-chain: proc-macro = true in crates/*/Cargo.toml
    cat >"$tmp/crates/demo/Cargo.toml" <<'EOF'
[package]
name = "demo"
version = "0.1.0"
edition = "2024"

[lib]
proc-macro = true

[lints]
workspace = true
EOF
    ROOT="$tmp" run_all_checks
    assert_fail supply-chain "proc-macro = true"
    cat >"$tmp/crates/demo/Cargo.toml" <<'EOF'
[package]
name = "demo"
version = "0.1.0"
edition = "2024"

[lints]
workspace = true
EOF

    # 14) supply-chain: cargo test without --locked in Makefile
    cat >"$tmp/Makefile" <<'EOF'
check:
	cargo check --locked --workspace

test:
	cargo test --workspace

lint:
	cargo clippy --locked --workspace --all-targets -- -D warnings
EOF
    ROOT="$tmp" run_all_checks
    assert_fail supply-chain "cargo test without --locked"
    write_clean_makefile "$tmp/Makefile"

    # 15) non-git directory with synthetic secret (must fail git-files, secrets, and supply-chain, never OK)
    printf 'TOKEN=%s\n' "$fake_tok" >"$NON_GIT_TMP/leak.txt"
    ROOT="$NON_GIT_TMP" run_all_checks
    assert_fail git-files "non-git directory"
    assert_fail secrets "non-git directory must fail secrets check"
    assert_fail lints "non-git directory must fail lints check"
    assert_fail default-allow "non-git directory must fail default-allow check"
    assert_fail bare-ignore "non-git directory must fail bare-ignore check"
    assert_fail supply-chain "non-git directory must fail supply-chain check"

    echo "[PASS] auto-audit self-test: clean pass + 18/18 injected violations caught without leaking secret"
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
