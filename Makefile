# Family Todo. Targets run from the repository root; Django commands run in backend/.
# DEBUG=1 selects the development defaults (insecure SECRET_KEY, no HTTPS redirect); the
# tests need no environment.
BACKEND = cd backend && DEBUG=$${DEBUG:-1} uv run

.PHONY: up down migrate test test-backend test-api clean-test-dbs run-backend run-api admin seed purge-tokens bridge bridge-check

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
