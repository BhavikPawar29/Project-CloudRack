
.PHONY: dev check up down logs

# Start infrastructure and run preflight checks
dev:
	@bash scripts/dev-check.sh

# Run Rust backend checks
check:
	cd backend && cargo fmt --check
	cd backend && cargo check
	cd backend && cargo test

# Start infrastructure
up:
	docker compose -f infra/compose.yaml up -d

# Stop infrastructure without deleting persistent data
down:
	docker compose -f infra/compose.yaml down

# Follow infrastructure logs
logs:
	docker compose -f infra/compose.yaml logs -f

