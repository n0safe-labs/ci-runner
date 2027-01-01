.PHONY: test python-test rust-test shell-check compile

test: python-test rust-test shell-check

python-test:
	python3 -m unittest discover -s ops/tests -v
	python3 router/ops/test_provider_health.py

rust-test:
	cargo test --locked --manifest-path router/Cargo.toml

shell-check:
	bash -n scripts/*.sh scripts/lib/*.sh

compile:
	python3 -m py_compile ops/providers/*.py ops/*.py router/ops/*.py
