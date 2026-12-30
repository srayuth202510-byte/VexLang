.PHONY: help setup-zig toolchain-check toolchain-self-test fmt fmt-check lint check test audit audit-self-test vac-check vex-vac-check bench-compile bench-runtime scripts-self-test install-hooks verify

VAC_CHECK ?= /home/akhlys/เอกสาร/TesWayAiHa/target/debug/vac-check
VAC_BASE ?= HEAD~1

help:
	@echo "VexLang Makefile targets:"
	@echo "  make verify          Run full local gate (toolchain, fmt, clippy, test, audit)"
	@echo "  make setup-zig       Install the pinned Zig used to build the runtime"
	@echo "  make check           Run cargo check --workspace"
	@echo "  make test            Run cargo test --workspace"
	@echo "  make lint            Run cargo clippy --workspace --all-targets -- -D warnings"
	@echo "  make fmt             Format all Rust crates"
	@echo "  make fmt-check       Check Rust formatting"
	@echo "  make audit           Run scripts/auto-audit.sh"
	@echo "  make audit-self-test Run scripts/auto-audit.sh --self-test"
	@echo "  make vac-check       Run Testimony vac-check --lang rust (VAC_BASE=HEAD~1)"
	@echo "  make vex-vac-check   Check readiness for vac-check --lang vex"
	@echo "  make bench-compile   Measure vex check throughput (LOC/sec)"
	@echo "  make bench-runtime   Measure dev vs release LLVM vs C -O3 runtime"
	@echo "  make install-hooks   Configure git core.hooksPath=.githooks"

setup-zig:
	bash scripts/setup-zig.sh

toolchain-check:
	bash scripts/check-toolchain.sh

toolchain-self-test:
	bash scripts/check-toolchain.sh --self-test

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

lint:
	cargo clippy --locked --workspace --all-targets -- -D warnings

check:
	cargo check --locked --workspace

test:
	cargo test --locked --workspace

audit:
	bash scripts/auto-audit.sh

audit-self-test:
	bash scripts/auto-audit.sh --self-test

vac-check:
	@[ -x "$(VAC_CHECK)" ] || { echo "FAIL: ไม่พบ vac-check ที่ $(VAC_CHECK) (D-054: fail-closed ไม่ข้ามเงียบ)" >&2; exit 1; }
	"$(VAC_CHECK)" --lang rust --base "$(VAC_BASE)" --head HEAD

scripts-self-test:
	bash scripts/vac-check-vex.sh --self-test
	bash scripts/bench-compile.sh --self-test
	bash scripts/bench-runtime.sh --self-test
	bash scripts/ci-vac-check.sh --self-test
	bash scripts/setup-zig.sh --self-test

vex-vac-check:
	cargo build --locked -p vex-cli
	VAC_CHECK="$(VAC_CHECK)" bash scripts/vac-check-vex.sh

bench-compile:
	cargo build --locked --release -p vex-cli
	bash scripts/bench-compile.sh

bench-runtime:
	cargo build --locked --release -p vex-cli
	bash scripts/bench-runtime.sh

install-hooks:
	git config core.hooksPath .githooks

verify: toolchain-self-test toolchain-check fmt-check lint test audit-self-test audit scripts-self-test vex-vac-check
