PREFIX ?= $(HOME)/.local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
DESTDIR ?=
MUSL_TARGET := x86_64-unknown-linux-musl
MUSL_DIR := target/$(MUSL_TARGET)/release

.DEFAULT_GOAL := help

.PHONY: help build build-musl test lint fmt check install uninstall clean

help:
	@echo "runix make targets:"
	@echo "  build       Build release binaries with cargo"
	@echo "  build-musl  Build static musl binaries via scripts/build-musl.sh"
	@echo "  test        Run workspace unit and integration tests"
	@echo "  lint        Run clippy with -D warnings"
	@echo "  fmt         Check formatting with cargo fmt"
	@echo "  check       Run full local CI (scripts/ci.sh)"
	@echo "  install     Install static musl binaries, man pages, and completions"
	@echo "  uninstall   Remove installed binaries, man pages, and completions"
	@echo "  clean       Remove cargo build artifacts"
	@echo ""
	@echo "Variables: PREFIX=$(PREFIX) BINDIR=$(BINDIR) DATADIR=$(DATADIR) DESTDIR=$(DESTDIR)"

build:
	cargo build --workspace --release

build-musl:
	./scripts/build-musl.sh

test:
	cargo test --workspace

lint:
	cargo clippy --workspace --all-targets -- -D warnings

fmt:
	cargo fmt --all -- --check

check:
	./scripts/ci.sh

install: build-musl
	install -Dm0755 $(MUSL_DIR)/runix $(DESTDIR)$(BINDIR)/runix
	install -Dm0755 $(MUSL_DIR)/runixctl $(DESTDIR)$(BINDIR)/runixctl
	install -Dm0644 man/runix.8 $(DESTDIR)$(DATADIR)/man/man8/runix.8
	install -Dm0644 man/runixctl.1 $(DESTDIR)$(DATADIR)/man/man1/runixctl.1
	install -Dm0644 man/runix.service.5 $(DESTDIR)$(DATADIR)/man/man5/runix.service.5
	install -Dm0644 completions/bash/runix $(DESTDIR)$(DATADIR)/bash-completion/completions/runix
	install -Dm0644 completions/bash/runixctl $(DESTDIR)$(DATADIR)/bash-completion/completions/runixctl
	install -Dm0644 completions/zsh/_runix $(DESTDIR)$(DATADIR)/zsh/site-functions/_runix
	install -Dm0644 completions/zsh/_runixctl $(DESTDIR)$(DATADIR)/zsh/site-functions/_runixctl
	install -Dm0644 completions/fish/runix.fish $(DESTDIR)$(DATADIR)/fish/vendor_completions.d/runix.fish
	install -Dm0644 completions/fish/runixctl.fish $(DESTDIR)$(DATADIR)/fish/vendor_completions.d/runixctl.fish
	install -Dm0644 completions/nushell/runix.nu $(DESTDIR)$(DATADIR)/runix/completions/nushell/runix.nu
	install -Dm0644 completions/nushell/runixctl.nu $(DESTDIR)$(DATADIR)/runix/completions/nushell/runixctl.nu

uninstall:
	rm -f $(DESTDIR)$(BINDIR)/runix $(DESTDIR)$(BINDIR)/runixctl
	rm -f $(DESTDIR)$(DATADIR)/man/man8/runix.8
	rm -f $(DESTDIR)$(DATADIR)/man/man1/runixctl.1
	rm -f $(DESTDIR)$(DATADIR)/man/man5/runix.service.5
	rm -f $(DESTDIR)$(DATADIR)/bash-completion/completions/runix
	rm -f $(DESTDIR)$(DATADIR)/bash-completion/completions/runixctl
	rm -f $(DESTDIR)$(DATADIR)/zsh/site-functions/_runix
	rm -f $(DESTDIR)$(DATADIR)/zsh/site-functions/_runixctl
	rm -f $(DESTDIR)$(DATADIR)/fish/vendor_completions.d/runix.fish
	rm -f $(DESTDIR)$(DATADIR)/fish/vendor_completions.d/runixctl.fish
	rm -f $(DESTDIR)$(DATADIR)/runix/completions/nushell/runix.nu
	rm -f $(DESTDIR)$(DATADIR)/runix/completions/nushell/runixctl.nu

clean:
	cargo clean
