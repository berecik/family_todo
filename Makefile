# Family Todo. Targets run from the repository root; Django commands run in backend/.
# DEBUG=1 selects the development defaults (insecure SECRET_KEY, no HTTPS redirect); the
# tests need no environment.
BACKEND = cd backend && DEBUG=$${DEBUG:-1} uv run

.PHONY: up down migrate test-backend run-backend admin seed

up:
	docker compose up -d --wait db
	@echo "db is ready on 127.0.0.1:5455"

down:
	docker compose down

migrate:
	$(BACKEND) python manage.py migrate

test-backend:
	cd backend && uv run pytest -q -W error

run-backend:
	$(BACKEND) python manage.py runserver

admin:
	$(BACKEND) python manage.py createsuperuser

# Needs DEMO_PASSWORD in the environment: DEMO_PASSWORD=... make seed
seed:
	$(BACKEND) python manage.py seed_demo
