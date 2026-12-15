# Family Todo. Targets run from the repository root; Django commands run in backend/.
# DEBUG=1 selects the development defaults (insecure SECRET_KEY, no HTTPS redirect); the
# tests need no environment.
BACKEND = cd backend && DEBUG=$${DEBUG:-1} uv run

.PHONY: up down migrate test test-backend test-api clean-test-dbs run-backend run-api admin seed purge-tokens bridge bridge-check demo demo-reset demo-check destroy-database-of-every-checkout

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

# The Rust service on http://127.0.0.1:8088 (BIND), on the database Django migrated.
run-api:
	cd api && cargo run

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

# Exit 1 when the committed files are not what the models give.
bridge-check: migrate
	$(BRIDGE) export --output ../contract/models.json --check
	$(BRIDGE) generate --target rust --out ../models_rs --check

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
