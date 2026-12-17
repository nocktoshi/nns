PREFIX ?= $(HOME)/.local
BINDIR := $(PREFIX)/bin
JOCK ?= $(HOME)/jock
JONK ?= $(shell \
	if command -v jonk >/dev/null 2>&1; then command -v jonk; \
	elif [ -x "$(HOME)/.local/bin/jonk" ]; then printf '%s\n' "$(HOME)/.local/bin/jonk"; \
	elif [ -x "$(JOCK)/crates/jonk/target/release/jonk" ]; then printf '%s\n' "$(JOCK)/crates/jonk/target/release/jonk"; \
	else printf '%s\n' jonk; fi)

.PHONY: build test install uninstall kernel

# jock/kernel.jam is jonk's sealed kernel. jock/jets.jam is the compiler's
# hoon jet fixture, copied from the same checkout. Neither is committed.
kernel: jock/kernel.jam jock/jets.jam

jock/kernel.jam: jock/kernel.jock jock/name.jock jock/registry.jock
	$(JONK) kernel jock/kernel.jock jock/kernel.jam --lib name=jock/name.jock --lib registry=jock/registry.jock

jock/jets.jam: $(JOCK)/crates/jonk/fixtures/jets.jam
	cp $< $@

build: kernel
	cargo build --release

test: kernel
	cargo test

install: build
	install -d "$(BINDIR)"
	install -m 755 target/release/nns "$(BINDIR)/nns"

uninstall:
	rm -f "$(BINDIR)/nns"
