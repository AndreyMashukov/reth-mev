.PHONY: check fmt clippy test build build-docker fix

check:
	cargo check

fmt:
	cargo fmt --check

clippy:
	cargo clippy --all-targets -- -D warnings

test:
	RUST_BACKTRACE=1 cargo test --release -- --nocapture

build:
	cargo build --release

build-docker:
	docker build -t reth-mev:dev .

fix:
	cargo fix --bin reth-mev --allow-dirty
