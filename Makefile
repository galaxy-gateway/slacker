# Slacker — project task runner.
# `make` or `make help` lists targets, grouped by the `# ==== Category ====` headers below.
# Each `## ...` comment is the docstring shown by help.

# ---- config (override on the CLI, e.g. `make run WS_ADDR=127.0.0.1:9000`) ----
SERVER       := server
EXT          := extension
DB           ?= $(HOME)/.local/share/slacker/slacker.db
WS_ADDR      ?= 127.0.0.1:8765
RUST_LOG     ?= slacker=info
MCP_BIN      := $(abspath $(SERVER)/target/release/slacker-mcp)
DAEMON_BIN   := $(abspath $(SERVER)/target/release/slacker-daemon)
DAEMON_REL   := $(SERVER)/target/release/slacker-daemon
DAEMON_DBG   := $(SERVER)/target/debug/slacker-daemon
PREFIX       ?= $(HOME)/.local/bin
SCOPE        ?= user
VERSION      := $(shell grep -m1 '^version' $(SERVER)/Cargo.toml | cut -d'"' -f2)

export RUST_LOG
export SLACKER_DB    = $(DB)
export SLACKER_WS_ADDR = $(WS_ADDR)

.DEFAULT_GOAL := help

# ==== Meta ====
.PHONY: help
help: ## Show this help, grouped by category
	@echo "Slacker v$(VERSION) — targets:"
	@awk 'BEGIN{FS=":.*?## "} \
		/^# ==== .* ====/ { cat=$$0; sub(/^# ==== /,"",cat); sub(/ ====.*/,"",cat); \
			order[++n]=cat; next } \
		/^[a-zA-Z0-9_-]+:.*## / { \
			items[cat]=items[cat] sprintf("  \033[36m%-18s\033[0m %s\n", $$1, $$2) } \
		END { for(i=1;i<=n;i++){ c=order[i]; if(items[c]!=""){ \
			printf "\n\033[1m%s\033[0m\n", c; printf "%s", items[c] } } }' $(MAKEFILE_LIST)
	@echo ""
	@echo "Config: DB=$(DB)  WS_ADDR=$(WS_ADDR)"

.PHONY: version
version: ## Print the project version
	@echo $(VERSION)

# ==== Build ====
.PHONY: build
build: ## Build the server (debug)
	cd $(SERVER) && cargo build

.PHONY: release
release: ## Build the server (release, optimized)
	cd $(SERVER) && cargo build --release

.PHONY: clean
clean: ## Remove build artifacts and dist/
	cd $(SERVER) && cargo clean
	rm -rf dist

# ==== Run ====
.PHONY: run
run: build ## Run the daemon (debug) in the foreground
	./$(DAEMON_DBG)

.PHONY: run-debug
run-debug: build ## Run the daemon (debug) with frame tracing (logs every WS frame)
	RUST_LOG=slacker=debug,slacker_daemon=debug ./$(DAEMON_DBG)

.PHONY: serve
serve: release ## Run the daemon (release) in the foreground
	./$(DAEMON_REL)

.PHONY: serve-debug
serve-debug: release ## Run the daemon (release) with frame tracing (logs every WS frame)
	RUST_LOG=slacker=debug,slacker_daemon=debug ./$(DAEMON_REL)

.PHONY: mcp
mcp: build ## Run the stdio MCP server (for manual JSON-RPC testing)
	./$(SERVER)/target/debug/slacker-mcp

# ==== Quality & tests ====
.PHONY: fmt
fmt: ## Format Rust code
	cd $(SERVER) && cargo fmt

.PHONY: lint
lint: ## Run clippy with warnings denied
	cd $(SERVER) && cargo clippy --all-targets -- -D warnings

.PHONY: check
check: ## Type-check without producing binaries
	cd $(SERVER) && cargo check

.PHONY: test
test: ## Run cargo unit/integration tests
	cd $(SERVER) && cargo test

.PHONY: smoke
smoke: build ## End-to-end smoke test (daemon ingest + alert + MCP read) on a temp DB
	@./scripts/smoke.sh

# ==== Install & service ====
.PHONY: install
install: release ## Install slacker-daemon and slacker-mcp into PREFIX (default ~/.local/bin)
	@mkdir -p "$(PREFIX)"
	install -m 0755 "$(DAEMON_BIN)" "$(PREFIX)/slacker-daemon"
	install -m 0755 "$(MCP_BIN)" "$(PREFIX)/slacker-mcp"
	@echo "installed slacker-daemon and slacker-mcp -> $(PREFIX)"
	@case ":$$PATH:" in *":$(PREFIX):"*) ;; *) \
		echo "warning: $(PREFIX) is not on your PATH; add it to your shell profile" >&2 ;; esac

.PHONY: uninstall
uninstall: ## Remove installed binaries from PREFIX (default ~/.local/bin)
	rm -f "$(PREFIX)/slacker-daemon" "$(PREFIX)/slacker-mcp"
	@echo "removed slacker-daemon and slacker-mcp from $(PREFIX)"

LAUNCHD_LABEL := com.slacker.daemon
LAUNCHD_PLIST := $(HOME)/Library/LaunchAgents/$(LAUNCHD_LABEL).plist
LOG_DIR       := $(HOME)/Library/Logs

.PHONY: install-service
install-service: install ## Install + load a launchd agent so the daemon runs at login (macOS)
	@mkdir -p "$(dir $(LAUNCHD_PLIST))" "$(LOG_DIR)"
	@printf '%s\n' \
		'<?xml version="1.0" encoding="UTF-8"?>' \
		'<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">' \
		'<plist version="1.0">' \
		'<dict>' \
		'  <key>Label</key><string>$(LAUNCHD_LABEL)</string>' \
		'  <key>ProgramArguments</key>' \
		'  <array><string>$(PREFIX)/slacker-daemon</string></array>' \
		'  <key>EnvironmentVariables</key>' \
		'  <dict>' \
		'    <key>SLACKER_DB</key><string>$(DB)</string>' \
		'    <key>SLACKER_WS_ADDR</key><string>$(WS_ADDR)</string>' \
		'    <key>RUST_LOG</key><string>$(RUST_LOG)</string>' \
		'  </dict>' \
		'  <key>RunAtLoad</key><true/>' \
		'  <key>KeepAlive</key><true/>' \
		'  <key>StandardOutPath</key><string>$(LOG_DIR)/slacker-daemon.out.log</string>' \
		'  <key>StandardErrorPath</key><string>$(LOG_DIR)/slacker-daemon.err.log</string>' \
		'</dict>' \
		'</plist>' > "$(LAUNCHD_PLIST)"
	@launchctl unload "$(LAUNCHD_PLIST)" 2>/dev/null || true
	@launchctl load -w "$(LAUNCHD_PLIST)"
	@echo "loaded $(LAUNCHD_LABEL) -> slacker-daemon runs at login"
	@echo "logs: $(LOG_DIR)/slacker-daemon.{out,err}.log"

.PHONY: uninstall-service
uninstall-service: ## Unload + remove the launchd agent (macOS)
	@launchctl unload "$(LAUNCHD_PLIST)" 2>/dev/null || true
	@rm -f "$(LAUNCHD_PLIST)"
	@echo "removed launchd agent $(LAUNCHD_LABEL)"

.PHONY: service-restart
service-restart: ## Restart the launchd daemon (macOS)
	@if [ ! -f "$(LAUNCHD_PLIST)" ]; then \
		echo "no launchd agent installed (run make install-service)" >&2; exit 1; fi
	@launchctl kickstart -k "gui/$$(id -u)/$(LAUNCHD_LABEL)" 2>/dev/null \
		|| { launchctl unload "$(LAUNCHD_PLIST)" 2>/dev/null || true; \
		     launchctl load -w "$(LAUNCHD_PLIST)"; }
	@echo "restarted $(LAUNCHD_LABEL)"

.PHONY: service-stop
service-stop: ## Stop the launchd daemon without removing it (macOS)
	@if [ ! -f "$(LAUNCHD_PLIST)" ]; then \
		echo "no launchd agent installed (run make install-service)" >&2; exit 1; fi
	@launchctl unload "$(LAUNCHD_PLIST)" 2>/dev/null || true
	@echo "stopped $(LAUNCHD_LABEL) (run make service-restart to start again)"

.PHONY: service-status
service-status: ## Show launchd agent + daemon status (macOS)
	@if [ -f "$(LAUNCHD_PLIST)" ]; then echo "plist:   $(LAUNCHD_PLIST)"; \
		else echo "plist:   not installed (run make install-service)"; fi
	@info=$$(launchctl list "$(LAUNCHD_LABEL)" 2>/dev/null); \
	if [ -n "$$info" ]; then \
		pid=$$(echo "$$info" | awk -F'= ' '/\"PID\"/{gsub(/[^0-9]/,"",$$2);print $$2}'); \
		exit=$$(echo "$$info" | awk -F'= ' '/LastExitStatus/{gsub(/[^0-9-]/,"",$$2);print $$2}'); \
		if [ -n "$$pid" ]; then echo "loaded:  yes (running, pid $$pid)"; \
			else echo "loaded:  yes (not running, last exit $$exit)"; fi; \
	else echo "loaded:  no"; fi
	@if nc -z $${SLACKER_WS_ADDR%%:*} $${SLACKER_WS_ADDR##*:} 2>/dev/null; then \
		echo "ws:      listening on $(WS_ADDR)"; \
		else echo "ws:      not listening on $(WS_ADDR)"; fi
	@echo "logs:    $(LOG_DIR)/slacker-daemon.{out,err}.log"

# ==== Agent (MCP) ====
.PHONY: mcp-register
mcp-register: release ## Register MCP with Claude Code and/or opencode (SCOPE=user|project)
	@./scripts/mcp-register.sh $(SCOPE) $(MCP_BIN)
	@echo "tip: SLACKER_AGENT_NAME=<name> make mcp-register  # audit attribution (#88)"
	@echo "tip: make mcp-register SCOPE=project  # register for this project only"

.PHONY: mcp-unregister
mcp-unregister: ## Remove the MCP registration from Claude Code and/or opencode (SCOPE=user|project)
	@./scripts/mcp-unregister.sh $(SCOPE)

# ==== Database ====
.PHONY: db-path
db-path: ## Print the SQLite database path
	@echo $(DB)

.PHONY: db-stats
db-stats: ## Show row counts and key stats in the database
	@sqlite3 "$(DB)" \
		"select 'channels', count(*) from channels; \
		 select 'messages', count(*) from messages; \
		 select 'messages (empty text)', count(*) from messages where text = ''; \
		 select 'reactions', count(*) from reactions; \
		 select 'threads', count(*) from threads; \
		 select 'threads (subscribed)', count(*) from threads where subscribed = 1; \
		 select 'alert_rules', count(*) from alert_rules; \
		 select 'alert_rules (enabled)', count(*) from alert_rules where enabled = 1; \
		 select 'alerts', count(*) from alerts; \
		 select 'alerts (unacked)', count(*) from alerts where acknowledged = 0; \
		 select 'outbound_actions', count(*) from outbound_actions; \
		 select 'outbound ' || status, count(*) from outbound_actions group by status; \
		 select 'oldest msg', coalesce(datetime(min(ingested_at), 'unixepoch'), '-') from messages; \
		 select 'newest msg', coalesce(datetime(max(ingested_at), 'unixepoch'), '-') from messages;" \
		2>/dev/null || echo "no db yet at $(DB)"

.PHONY: db-reset
db-reset: ## Delete the database (and WAL/SHM sidecars)
	rm -f "$(DB)" "$(DB)-wal" "$(DB)-shm" && echo "removed $(DB)"

TOKEN := $(dir $(DB))token
.PHONY: token
token: ## Print the daemon auth token (paste into the extension popup); start the daemon once to mint it
	@if [ -f "$(TOKEN)" ]; then cat "$(TOKEN)"; echo; else \
		echo "no token yet at $(TOKEN) — start the daemon once (make serve) to mint it" >&2; exit 1; fi

# ==== Packaging ====
.PHONY: package
package: ## Zip the extension for distribution into dist/
	@mkdir -p dist
	cd $(EXT) && zip -r -q ../dist/slacker-extension-v$(VERSION).zip . -x '*.DS_Store'
	@echo "wrote dist/slacker-extension-v$(VERSION).zip"
