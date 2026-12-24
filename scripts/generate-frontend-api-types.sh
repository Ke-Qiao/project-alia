#!/usr/bin/env bash
# Export the alia-server OpenAPI document and regenerate the frontend API types.
#
#   bash scripts/generate-frontend-api-types.sh          # write openapi.json + schema.ts
#   bash scripts/generate-frontend-api-types.sh --check  # fail when either file is stale
#
# The export runs the `export_openapi` example of alia-server: it serializes the
# same ApiDoc served at /scalar and does not start the server or touch the database.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
generated="$root/packages/alia-frontend/lib/api/generated"
generator="$root/packages/alia-frontend/scripts/generate-api-types.mjs"

mode="write"
case "${1:-}" in
  "") ;;
  --check) mode="check" ;;
  *)
    echo "usage: $0 [--check]" >&2
    exit 2
    ;;
esac

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

(cd "$root" && cargo run --quiet -p alia-server --example export_openapi -- "$tmp/openapi.json")

if [[ "$mode" == "check" ]]; then
  if ! cmp -s "$tmp/openapi.json" "$generated/openapi.json"; then
    echo "packages/alia-frontend/lib/api/generated/openapi.json is stale." >&2
    echo "Run: bash scripts/generate-frontend-api-types.sh" >&2
    exit 1
  fi
  node "$generator" --input "$tmp/openapi.json" --output "$generated/schema.ts" --check
  echo "Frontend API types are up to date."
else
  mkdir -p "$generated"
  cp "$tmp/openapi.json" "$generated/openapi.json"
  node "$generator" --input "$generated/openapi.json" --output "$generated/schema.ts"
fi
