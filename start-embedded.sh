#!/usr/bin/env bash

set -euo pipefail

PROJECT_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$PROJECT_ROOT"

command -v pnpm >/dev/null 2>&1 || {
  echo "Error: pnpm is required to start alia-embedded." >&2
  exit 1
}

exec pnpm run embedded -- "$@"
