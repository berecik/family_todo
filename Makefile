# Family Todo. Targets run from the repository root; Django commands run in backend/.
# DEBUG=1 selects the development defaults (insecure SECRET_KEY, no HTTPS redirect); the
# tests need no environment.
BACKEND = cd backend && DEBUG=$${DEBUG:-1} uv run

.PHONY: up down migrate test test-backend test-api clean-test-dbs run-backend run-api admin seed purge-tokens bridge bridge-check \
	front-wasm front-web front-web-build front-mobile front-mobile-bindings front-test front-provider-targets \
	front-test-stack front-e2e front-mobile-e2e

up:
	docker compose up -d --wait db
	@echo "db is ready on 127.0.0.1:5455"

down:
	docker compose down

migrate:
	$(BACKEND) python manage.py migrate

test: test-backend test-api

test-backend:
	cd backend && uv run pytest -q -W error

# Needs `make up`: every test copies a database Django migrated (the template is made once).
test-api:
	cd api && cargo test

# Drops the API tests' databases on the throw-away server (`make up`): the template, and copies
# or half-made templates a killed run left. Only names with the test helper's prefixes.
clean-test-dbs:
	docker compose exec -T db psql -U postgres -d postgres -v ON_ERROR_STOP=1 -c \
	  "SELECT format('DROP DATABASE %I WITH (FORCE);', datname) FROM pg_database \
	   WHERE datname LIKE 'family\_todo\_template\_%' OR datname LIKE 'family\_todo\_build\_%' \
	   OR datname LIKE 'family\_todo\_test\_%'" -At | \
	  docker compose exec -T db psql -U postgres -d postgres -v ON_ERROR_STOP=1

# The Rust service on http://127.0.0.1:8088 (BIND), on the database Django migrated.
run-api:
	cd api && cargo run

run-backend:
	$(BACKEND) python manage.py runserver

admin:
	$(BACKEND) python manage.py createsuperuser

# Needs DEMO_PASSWORD in the environment: DEMO_PASSWORD=... make seed
seed:
	$(BACKEND) python manage.py seed_demo

# Deletes expired login tokens (run it daily in a deployment, from cron or a scheduled job).
purge-tokens:
	$(BACKEND) python manage.py purge_expired_tokens

# The Rust models (models_rs/) and the description (contract/models.json), generated from the
# Django models by django_orm_bridge. Both need the throw-away database migrated.
BRIDGE = $(BACKEND) python manage.py orm_bridge

bridge: migrate
	$(BRIDGE) export --output ../contract/models.json
	$(BRIDGE) generate --target rust --out ../models_rs --crate-name family-todo-models

# Exit 1 when the committed files are not what the models give.
bridge-check: migrate
	$(BRIDGE) export --output ../contract/models.json --check
	$(BRIDGE) generate --target rust --out ../models_rs --check

# --- The front layer (front/): one Rust provider, the React app (WebAssembly), the Flutter app.
# Needs Node, wasm-pack, Flutter and flutter_rust_bridge_codegen 2.11.1 (README, "The front layer").
WEB = cd front/web &&
MOBILE = cd front/mobile &&
# Runs a command against a throw-away stack of its own: a database on the server of `make up`,
# migrated and seeded by Django, and the Rust service on it (front/scripts/with-stack.sh).
STACK = front/scripts/with-stack.sh

# The provider as WebAssembly, with its TypeScript types, into front/web/src/wasm/.
front-wasm:
	$(WEB) npm install && npm run wasm

# The web app on http://127.0.0.1:5173, on the service of `make run-api` (API_TARGET for another).
front-web: front-wasm
	$(WEB) npm run dev

front-web-build: front-wasm
	$(WEB) npm run build

# The Flutter app on a simulator or a device (DEVICE=<id of `flutter devices`>), on the service
# of `make run-api` (API_URL=https://... for another).
front-mobile:
	$(MOBILE) flutter run $(if $(DEVICE),-d $(DEVICE)) $(if $(API_URL),--dart-define=API_URL=$(API_URL))

# The Dart bindings and front/provider/src/frb_generated.rs, after the provider's API changed.
front-mobile-bindings:
	$(MOBILE) flutter_rust_bridge_codegen generate

# Every test that needs no service: the provider (also linted for wasm32), the web app's types
# and unit tests, the Flutter app's analysis and widget tests.
front-test:
	cd front/provider && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
	cd front/provider && cargo clippy --target wasm32-unknown-unknown -- -D warnings
	$(MAKE) front-wasm
	$(WEB) npm run typecheck && npm test
	$(MOBILE) flutter pub get && flutter analyze && flutter test

# The provider checked for the host, wasm32, iOS and Android (what is not installed is named).
front-provider-targets:
	front/scripts/check-targets.sh

# Against the real stack (needs `make up`): the provider with its real transport, then the web
# app in a headless Chromium (`npm run e2e:install` in front/web once).
front-test-stack:
	$(STACK) sh -c 'cd front/provider && cargo test --test stack -- --include-ignored'
	$(MAKE) front-e2e

front-e2e: front-web-build
	$(STACK) sh -c 'cd front/web && npm run e2e'

# The Flutter app with the real provider on a simulator or an emulator, against the real stack:
# make front-mobile-e2e DEVICE=<id of `flutter devices`>. An Android emulator reaches its host
# at 10.0.2.2: add HOST=10.0.2.2.
front-mobile-e2e:
	@test -n "$(DEVICE)" || { echo "usage: make front-mobile-e2e DEVICE=<id of flutter devices>"; exit 2; }
	$(STACK) front/scripts/mobile-e2e.sh $(DEVICE) $(or $(HOST),127.0.0.1)
