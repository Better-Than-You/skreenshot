PREFIX ?= $(HOME)/.local
BIN = $(DESTDIR)$(PREFIX)/bin
SHARE = $(DESTDIR)$(PREFIX)/share

all:
	cargo build --release

install:
	install -Dm755 target/release/skreenshot $(BIN)/skreenshot
	install -Dm644 assets/matugen/skreenshot.json $(SHARE)/skreenshot/matugen/skreenshot.json
	install -Dm644 LICENSE $(SHARE)/licenses/skreenshot/LICENSE

uninstall:
	rm -f $(BIN)/skreenshot $(SHARE)/skreenshot/matugen/skreenshot.json $(SHARE)/licenses/skreenshot/LICENSE

.PHONY: all install uninstall
