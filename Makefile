# Kura developer tasks. Run `make help` for the list.

DATA_DIR  ?= .kura-dev
PORT      ?= 4649
PG_PORT   ?= 15432
MY_PORT   ?= 13306
DB_PASS   ?= kura-dev
DB_NAME   ?= shop
PG_IMAGE  ?= postgres:17
MY_IMAGE  ?= mysql:8.4
PG_NAME   ?= kura-dev-pg
MY_NAME   ?= kura-dev-my
API_PORT  ?= 4799

BIN := ./target/debug/kura

.DEFAULT_GOAL := help
.PHONY: help build release test lint check install uninstall web web-demo tui tui-demo \
        db-up db-wait db-seed db-down db-status db-logs psql mysql \
        dev-connections dev clean-data

help: ## Show this list
	@grep -E '^[a-zA-Z_-]+:.*## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*## "}; {printf "  \033[36m%-16s\033[0m %s\n", $$1, $$2}'

# ---------------------------------------------------------------- build & checks

build: ## Debug build
	cargo build

release: ## Optimised build
	cargo build --release

test: ## Run the test suite
	cargo test

lint: ## Clippy with warnings as errors
	cargo clippy --all-targets -- -D warnings

check: lint test ## Lint and test

# ---------------------------------------------------------------- install

install: ## Install `kura` into ~/.cargo/bin so it runs from anywhere (`kura update` later)
	cargo install --locked --force --path .
	@command -v kura >/dev/null && echo "Installed: $$(kura --version) at $$(command -v kura)" || \
		echo "Installed into ~/.cargo/bin, which is not on your PATH yet: add it to your shell profile."

uninstall: ## Remove the installed `kura`
	cargo uninstall kura

# ---------------------------------------------------------------- run

web: build ## Web UI on 127.0.0.1 (PORT=4649) using DATA_DIR
	$(BIN) --port $(PORT) --data-dir $(DATA_DIR)

web-demo: build ## Web UI with the sample SQLite database
	$(BIN) --port $(PORT) --data-dir $(DATA_DIR) --demo

tui: build ## Terminal UI using DATA_DIR (default .kura-dev)
	$(BIN) tui --data-dir $(DATA_DIR)

tui-demo: build ## Terminal UI with the sample SQLite database
	$(BIN) tui --data-dir $(DATA_DIR) --demo

# ---------------------------------------------------------------- test databases (Docker, 127.0.0.1 only)

db-up: ## Start Postgres and MySQL test containers and seed them
	@docker inspect $(PG_NAME) >/dev/null 2>&1 || docker run -d --name $(PG_NAME) \
		-e POSTGRES_PASSWORD=$(DB_PASS) -e POSTGRES_DB=$(DB_NAME) \
		-p 127.0.0.1:$(PG_PORT):5432 $(PG_IMAGE) >/dev/null
	@docker inspect $(MY_NAME) >/dev/null 2>&1 || docker run -d --name $(MY_NAME) \
		-e MYSQL_ROOT_PASSWORD=$(DB_PASS) -e MYSQL_DATABASE=$(DB_NAME) \
		-p 127.0.0.1:$(MY_PORT):3306 $(MY_IMAGE) >/dev/null
	@docker start $(PG_NAME) $(MY_NAME) >/dev/null
	@$(MAKE) --no-print-directory db-wait db-seed
	@echo "Postgres: 127.0.0.1:$(PG_PORT)  user postgres  db $(DB_NAME)"
	@echo "MySQL:    127.0.0.1:$(MY_PORT)  user root      db $(DB_NAME)"
	@echo "Password: $(DB_PASS)"

db-wait:
	@printf "Waiting for Postgres"; ok=0; for i in $$(seq 1 60); do \
		docker exec $(PG_NAME) pg_isready -U postgres -d $(DB_NAME) >/dev/null 2>&1 && ok=1 && break; printf .; sleep 1; done; \
		[ $$ok = 1 ] && echo " ready" || { echo " timed out"; exit 1; }
	@printf "Waiting for MySQL"; ok=0; for i in $$(seq 1 90); do \
		docker exec $(MY_NAME) mysql -uroot -p$(DB_PASS) -e 'SELECT 1' $(DB_NAME) >/dev/null 2>&1 && ok=1 && break; printf .; sleep 1; done; \
		[ $$ok = 1 ] && echo " ready" || { echo " timed out"; exit 1; }

db-seed: ## Create the sample tables (safe to run again)
	@docker exec -i $(PG_NAME) psql -q -o /dev/null -v ON_ERROR_STOP=1 -U postgres -d $(DB_NAME) < scripts/seed-postgres.sql
	@docker exec -i $(MY_NAME) mysql -uroot -p$(DB_PASS) $(DB_NAME) < scripts/seed-mysql.sql 2>&1 | grep -v 'Using a password' || true
	@echo "Seeded customers, orders and files in both databases"

db-down: ## Stop and remove the test containers (data is lost)
	-@docker rm -f $(PG_NAME) $(MY_NAME) >/dev/null 2>&1; echo "Removed $(PG_NAME) and $(MY_NAME)"

db-status: ## Show the test containers
	@docker ps -a --filter name=kura-dev- --format 'table {{.Names}}\t{{.Status}}\t{{.Ports}}'

db-logs: ## Tail the test containers' logs
	docker logs --tail 30 $(PG_NAME); docker logs --tail 30 $(MY_NAME)

psql: ## Open psql in the Postgres container
	docker exec -it $(PG_NAME) psql -U postgres -d $(DB_NAME)

mysql: ## Open the mysql client in the MySQL container
	docker exec -it $(MY_NAME) mysql -uroot -p$(DB_PASS) $(DB_NAME)

dev-connections: build ## Save the Docker Postgres and MySQL connections into DATA_DIR
	@$(BIN) --no-open --port $(API_PORT) --data-dir $(DATA_DIR) >/dev/null 2>&1 & pid=$$!; \
	ok=0; for i in $$(seq 1 50); do nc -z 127.0.0.1 $(API_PORT) 2>/dev/null && ok=1 && break; sleep 0.2; done; \
	if [ $$ok = 1 ]; then \
	  existing=$$(curl -s http://127.0.0.1:$(API_PORT)/api/connections); \
	  for spec in "Docker Postgres|postgres|$(PG_PORT)|postgres" "Docker MySQL|mysql|$(MY_PORT)|root"; do \
	    name=$${spec%%|*}; rest=$${spec#*|}; drv=$${rest%%|*}; rest=$${rest#*|}; port=$${rest%%|*}; user=$${rest#*|}; \
	    if echo "$$existing" | grep -q "\"name\":\"$$name\""; then echo "Already saved: $$name"; else \
	      curl -s -o /dev/null -w "Saved $$name (%{http_code})\n" -X POST http://127.0.0.1:$(API_PORT)/api/connections \
	        -H 'content-type: application/json' \
	        -d "{\"name\":\"$$name\",\"driver\":\"$$drv\",\"host\":\"127.0.0.1\",\"port\":$$port,\"user\":\"$$user\",\"password\":\"$(DB_PASS)\",\"database\":\"$(DB_NAME)\",\"tag\":\"development\"}"; \
	    fi; \
	  done; \
	else echo "Kura did not start on port $(API_PORT)"; fi; \
	kill $$pid 2>/dev/null; wait $$pid 2>/dev/null; [ $$ok = 1 ]

dev: db-up dev-connections ## Databases up and saved in DATA_DIR, ready for `make tui` or `make web`

clean-data: ## Delete the local DATA_DIR folder
	rm -rf $(DATA_DIR)
