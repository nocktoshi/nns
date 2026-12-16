PREFIX ?= $(HOME)/.local
BINDIR := $(PREFIX)/bin

.PHONY: build test install uninstall

build:
	cargo build --release

test:
	cargo test

install: build
	install -d "$(BINDIR)"
	install -m 755 target/release/nns "$(BINDIR)/nns"

uninstall:
	rm -f "$(BINDIR)/nns"
