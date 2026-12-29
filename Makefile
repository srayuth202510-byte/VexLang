.PHONY: help toolchain-check toolchain-self-test fmt fmt-check lint check test audit audit-self-test install-hooks verify

help:
	@echo "VexLang Makefile targets:"
	@echo "  make verify          Run full local gate (toolchain, fmt, clippy, test, audit)"
	@echo "  make check           Run cargo check --workspace"
	@echo "  make test            Run cargo test --workspace"
	@echo "  make lint            Run cargo clippy --workspace --all-targets -- -D warnings"
	@echo "  make fmt             Format all Rust crates"
	@echo "  make fmt-check       Check Rust formatting"
	@echo "  make audit           Run scripts/auto-audit.sh"
	@echo "  make audit-self-test Run scripts/auto-audit.sh --self-test"
	@echo "  make install-hooks   Configure git core.hooksPath=.githooks"

toolchain-check:
	bash scripts/check-toolchain.sh

toolchain-self-test:
	bash scripts/check-toolchain.sh --self-test

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

lint:
	cargo clippy --workspace --all-targets -- -D warnings

check:
	cargo check --workspace

test:
	cargo test --workspace

audit:
	bash scripts/auto-audit.sh

audit-self-test:
	bash scripts/auto-audit.sh --self-test

install-hooks:
	git config core.hooksPath .githooks

verify: toolchain-self-test toolchain-check fmt-check lint test audit-self-test audit
