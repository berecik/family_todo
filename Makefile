# Family Todo. Targets run from the repository root; Django commands run in backend/.
# DEBUG=1 selects the development defaults (insecure SECRET_KEY, no HTTPS redirect).
BACKEND = cd backend && DEBUG=$${DEBUG:-1} uv run

.PHONY: up down migrate test-backend run-backend admin seed

up:
	docker compose up -d db
	@until docker compose exec -T db pg_isready -U postgres -d family_todo >/dev/null 2>&1; do sleep 1; done
	@echo "db is ready on 127.0.0.1:5455"

down:
	docker compose down

migrate:
	$(BACKEND) python manage.py migrate

test-backend:
	$(BACKEND) pytest -q -W error

run-backend:
	$(BACKEND) python manage.py runserver

admin:
	$(BACKEND) python manage.py createsuperuser

# Needs DEMO_PASSWORD in the environment: DEMO_PASSWORD=... make seed
seed:
	$(BACKEND) python manage.py seed_demo
