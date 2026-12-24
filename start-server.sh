#!/usr/bin/env bash

set -euo pipefail

PROJECT_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$PROJECT_ROOT"

command -v docker >/dev/null 2>&1 || {
  echo "Error: Docker is required to start PostgreSQL." >&2
  exit 1
}
command -v pnpm >/dev/null 2>&1 || {
  echo "Error: pnpm is required to start alia-server." >&2
  exit 1
}

echo "Starting PostgreSQL..."
pnpm run db

echo "Waiting for PostgreSQL to become ready..."
for attempt in {1..60}; do
  if docker compose exec -T postgres pg_isready -U alia -d alia >/dev/null 2>&1; then
    echo "PostgreSQL is ready."
    exec pnpm run server -- "$@"
  fi

  if (( attempt == 60 )); then
    echo "Error: PostgreSQL did not become ready within 60 seconds." >&2
    exit 1
  fi

  sleep 1
done
