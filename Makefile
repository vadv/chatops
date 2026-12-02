# The chat service: build, run, test. `make` or `make help` lists the targets.
#
# Everything the service keeps lives in one directory — DATA_DIR — and moves between
# machines with it (see README "Run").

DATA_DIR ?= data
BIN := target/release/chat
# Extra access keys, comma-separated. The key in $(DATA_DIR)/keys works without them.
KEYS ?=
LISTEN ?= 127.0.0.1:7878
LOG ?= chat.log
PID := $(DATA_DIR)/.chat.pid

KEYS_FLAG := $(if $(KEYS),--keys $(KEYS),)

.PHONY: help check build web run start stop restart dev test test-web test-engine fmt fmt-check fmt-web fmt-web-check clippy lint-web typecheck-web clean

help:
	@echo "make build        the web bundle, then the release binary (it embeds web/dist)"
	@echo "make run          run it in the foreground: ./$(BIN) --data-dir $(DATA_DIR)"
	@echo "make start        build, then run in the background, logging to $(LOG)"
	@echo "make stop         stop what make start started"
	@echo "make restart      stop, then start (a running turn is cut: no graceful stop)"
	@echo "make dev          the debug binary on 7878 and vite on 5173 (proxies /api to it)"
	@echo "make check        the gate before a commit, Rust and web: formats, lints, tests"
	@echo "make test         cargo test"
	@echo "make test-web     the web front end, with vitest"
	@echo "make test-engine  and the hands against the real Docker engine on this machine"
	@echo "make fmt          rustfmt, all of it"
	@echo "make fmt-check    fail if anything is not as rustfmt would have it"
	@echo "make clippy       cargo clippy over every target, warnings are errors"
	@echo "make lint-web     oxlint over the front end"
	@echo "make typecheck-web  tsc over the front end"
	@echo "make fmt-web      prettier over the front end; fmt-web-check only looks"
	@echo "make clean        target/ and web/dist"
	@echo
	@echo "variables: DATA_DIR=$(DATA_DIR) LISTEN=$(LISTEN) KEYS=$(if $(KEYS),set,unset) LOG=$(LOG)"

# The web bundle is rebuilt only when its sources change: a fresh bundle every time
# would also force the Rust rebuild below — build.rs watches web/dist/index.html, and
# the release profile (thin LTO, one codegen unit) makes that rebuild a slow one.
WEB_SRC := $(shell find web/src web/index.html web/vite.config.ts web/tsconfig.json web/package.json -type f 2>/dev/null)
WEB_STAMP := target/web-dist.stamp

$(WEB_STAMP): $(WEB_SRC)
	@mkdir -p target
	cd web && npm run build
	touch $(WEB_STAMP)

web: $(WEB_STAMP)

build: $(WEB_STAMP)
	cargo build --release

# cargo run reads web/dist from disk: the bundle has to exist for the debug build too.
dev: $(WEB_STAMP)
	cd web && npx vite --port 5173 --strictPort & \
	trap 'kill %1 2>/dev/null' EXIT INT TERM; \
	cargo run -- --data-dir $(DATA_DIR) $(KEYS_FLAG) --listen $(LISTEN)

# Through build, so `make run` never starts a stale binary; when nothing changed,
# the build is a no-op.
run: build
	$(BIN) --data-dir $(DATA_DIR) $(KEYS_FLAG) --listen $(LISTEN)

# One shell for the whole recipe: $$! only exists where the background job was started.
start: build
	@if [ -f $(PID) ] && kill -0 $$(cat $(PID)) 2>/dev/null; then \
		echo "already running: $$(cat $(PID)) — make stop first"; exit 1; \
	fi
	@mkdir -p $(DATA_DIR); \
	nohup $(BIN) --data-dir $(DATA_DIR) $(KEYS_FLAG) --listen $(LISTEN) >> $(LOG) 2>&1 & \
	echo $$! > $(PID); \
	echo "started $$!, logging to $(LOG); data in $(DATA_DIR)"

# The pid file when it is right; the binary's name otherwise — however it was started.
stop:
	@if [ -f $(PID) ] && kill -0 $$(cat $(PID)) 2>/dev/null; then \
		kill $$(cat $(PID)) && echo "stopped $$(cat $(PID))"; \
	else \
		pkill -f '[t]arget/release/chat' && echo "stopped by name" || echo "not running"; \
	fi
	@rm -f $(PID)

restart: stop start

test:
	cargo test

test-engine:
	CHAT_DOCKER_TEST=1 cargo test

# Rust first, then the web: formats, lints, tests — in that order, each.
check: fmt-check clippy test fmt-web-check typecheck-web lint-web test-web

fmt:
	cargo fmt

fmt-check:
	cargo fmt --all --check

clippy:
	cargo clippy --all-targets -- -D warnings

lint-web:
	cd web && npm run lint

typecheck-web:
	cd web && npm run typecheck

fmt-web:
	cd web && npm run format

fmt-web-check:
	cd web && npm run format:check

test-web:
	cd web && npm run test

clean:
	cargo clean
	rm -rf web/dist
