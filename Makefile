.PHONY: test compile

test:
	python3 -m unittest discover -s ops/tests -v

compile:
	python3 -m py_compile ops/providers/*.py ops/*.py
