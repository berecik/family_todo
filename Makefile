# Family Todo. Targets run from the repository root; Django commands run in backend/.
# DEBUG=1 selects the development defaults (insecure SECRET_KEY, no HTTPS redirect); the
# tests need no environment.
BACKEND = cd backend && DEBUG=$${DEBUG:-1} uv run

.PHONY: up down migrate test test-backend test-api clean-test-dbs run-backend run-api admin seed purge-tokens bridge bridge-check demo demo-reset demo-check destroy-database-of-every-checkout \
	front-provider front-provider-check front-bindings \
	front-wasm front-web front-web-build front-mobile front-mobile-bindings front-test front-provider-targets \
	front-test-stack front-e2e front-mobile-e2e

up:
	docker compose up -d --wait db
	@echo "db is ready on 127.0.0.1:5455"

# Stops the database container; its data stays. The compose project is shared by every checkout
# (`name: family_todo`): this stops the database of the other checkouts too.
down:
	docker compose stop db

# Removes the database container AND its data, for every checkout of the repository (they share
# the container): every database on it is gone, the demo's, the tests' templates, yours.
destroy-database-of-every-checkout:
	docker compose down --volumes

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

# The Rust service on http://127.0.0.1:8088 (BIND), on the database Django migrated. As a
# development service (DEBUG=1 PASSWORD_LOGIN=all): the seeded demo users log in with their
# password. A deployment sets neither: only staff then log in with a password.
run-api:
	cd api && DEBUG=$${DEBUG:-1} PASSWORD_LOGIN=$${PASSWORD_LOGIN:-all} cargo run

run-backend:
	$(BACKEND) python manage.py runserver

admin:
	$(BACKEND) python manage.py createsuperuser

# The demo data (DEMO ONLY, DEBUG on): with DEMO_PASSWORD, that password; without it, a generated
# one written to .demo/credentials.json.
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

# Exit 1 when the committed files are not what the models give (the fronts' too).
bridge-check: migrate
	$(BRIDGE) export --output ../contract/models.json --check
	$(BRIDGE) generate --target rust --out ../models_rs --check
	$(FRONT_DART) --check
	$(FRONT_TS) --check

# --- The front layer (front/): one Rust provider, the React app (WebAssembly), the Flutter app.
# Needs Node, wasm-pack, Flutter and flutter_rust_bridge_codegen 2.11.1 (README, "The front layer").
WEB = cd front/web &&
MOBILE = cd front/mobile &&
# Runs a command against a throw-away stack of its own: a database on the server of `make up`,
# migrated and seeded by Django, and the Rust service on it (front/scripts/with-stack.sh).
STACK = front/scripts/with-stack.sh

# The fronts' generated code, from the same description as models_rs/ (after `make bridge`), in
# the order flutter_rust_bridge needs: 1. the provider's src/generated/ (src/custom/ is created
# once, then Family Todo's) with the Dart over it (front/mobile/lib/generated/), 2. the same
# provider with the TypeScript over it (front/web/src/generated/, typed against the wasm-pack
# build `npm run wasm` makes), 3. the bindings: flutter_rust_bridge_codegen reads the provider's
# src/generated/data.rs and src/custom/app.rs and writes front/mobile/lib/src/rust/ and
# front/provider/src/frb_generated.rs, 4. the WebAssembly build. All of it is committed but the
# WebAssembly (front/web/src/wasm/), and `make front-provider-check` (in `bridge-check`) fails on
# a drift of 1 and 2. Needs flutter_rust_bridge_codegen 2.11.1 with rustfmt, and wasm-pack.
FRONT_DART = $(BRIDGE) generate --target dart --provider ../front/provider \
	--out ../front/mobile/lib/generated
FRONT_TS = $(BRIDGE) generate --target typescript --provider ../front/provider \
	--out ../front/web/src/generated --wasm-module ../wasm/family_todo_front

front-provider: migrate
	$(FRONT_DART)
	$(FRONT_TS)

front-provider-check: migrate
	$(FRONT_DART) --check
	$(FRONT_TS) --check

# 1 to 4, after a model, a listed member or an own function of the provider changed.
front-bindings: front-provider
	$(MAKE) front-mobile-bindings
	$(MAKE) front-wasm

# The provider as WebAssembly, with its TypeScript types: the page's build into
# front/web/src/wasm/, and the nodejs build the unit tests run on into front/web/src/wasm-node/.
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

# 3 alone: the Dart bindings and front/provider/src/frb_generated.rs, after an own function of the
# provider (src/custom/app.rs) changed; after a model changed, `make front-bindings`.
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
	python3 -m unittest front/scripts/test_link_files.py

# The provider checked for the host, wasm32, iOS and Android (what is not installed is named).
front-provider-targets:
	front/scripts/check-targets.sh

# Against the real stack (needs `make up`): the provider with its real transport, then its one
# test of an idle data connection on a stack of its own that closes one after 1 second (alone, so
# that no other test races a close), then the web app in a headless Chromium
# (`npm run e2e:install` in front/web once).
front-test-stack:
	$(STACK) sh -c 'cd front/provider && cargo test --test stack -- --include-ignored --skip closed_as_idle'
	DATA_IDLE_TIMEOUT_SECS=1 $(STACK) sh -c 'cd front/provider && cargo test --test stack closed_as_idle -- --include-ignored'
	$(MAKE) front-e2e

# The browser runs a TEST build of the web app (front/web/dist-test, never deployed): it has the
# test identity provider of the stack, which a normal build has not.
front-e2e: front-wasm
	$(STACK) sh -c 'cd front/web && VITE_TEST_IDP_URL=$$TEST_IDP_URL npm run build:test && npm run e2e'

# The Flutter app with the real provider on a simulator or an emulator, against the real stack:
# make front-mobile-e2e DEVICE=<id of `flutter devices`>. An Android emulator reaches its host
# at 10.0.2.2: add HOST=10.0.2.2.
front-mobile-e2e:
	@test -n "$(DEVICE)" || { echo "usage: make front-mobile-e2e DEVICE=<id of flutter devices>"; exit 2; }
	$(STACK) front/scripts/mobile-e2e.sh $(DEVICE) $(or $(HOST),127.0.0.1)

# The demo database family_todo_demo (made when missing), migrations, the demo data (once), the
# Django admin on :8000 and the API on :8088; prints the URLs, the logins and where the password
# is (after checking that it logs in), never the password. Ctrl-C stops the servers.
demo:
	cd backend && uv run python ../scripts/demo.py run

# Drops the demo database (only the one make demo made: it carries its marker), creates, migrates
# and seeds it again, with a new .demo/credentials.json.
demo-reset:
	cd backend && uv run python ../scripts/demo.py reset

# The same stack on a database of its own per run (family_todo_demo_check_<run id>, dropped after
# a run that passed) and ports of its own (8010, 8098); compares Django, the generated Rust models
# (both stores) and the API on the same rows, one line per check; exits 1 on any failure.
demo-check:
	cd backend && uv run python ../scripts/demo.py check
