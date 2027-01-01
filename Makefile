.PHONY: test python-test rust-test rust-lint shell-check compile

test: python-test rust-test rust-lint shell-check

python-test:
	python3 -m unittest discover -s ops/tests -v
	python3 router/ops/test_provider_health.py

rust-test:
	cargo test --locked --manifest-path router/Cargo.toml

rust-lint:
	cargo fmt --manifest-path router/Cargo.toml -- --check
	cargo clippy --locked --all-targets --manifest-path router/Cargo.toml -- -D warnings

shell-check:
	bash -n scripts/*.sh scripts/lib/*.sh router/ops/*.sh
	shellcheck -x scripts/*.sh scripts/lib/*.sh router/ops/*.sh

compile:
	python3 -m py_compile ops/providers/*.py ops/*.py router/ops/*.py
