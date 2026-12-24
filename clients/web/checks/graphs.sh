#!/usr/bin/env bash
# From the workspace root, after the production build. Only local services and
# an empty disposable database are used. Supply an installed Chromium/Playwright.
set -euo pipefail
cd "$(dirname "$0")/../../.."
unset ALIA_CONFIG_PATH ALIA_TEST_DATABASE_URL DATABASE_URL ALIA_P2_API ALIA_P2_TOKEN ALIA_JWT_SECRET
export NEXT_TELEMETRY_DISABLED=1 NEXT_PUBLIC_ALIA_MOCK=0
export ALIA_P5_EVIDENCE="$(mktemp -d "${TMPDIR:-/tmp}/alia-graphs.XXXXXX")"
echo "Browser evidence in $ALIA_P5_EVIDENCE"
instance=""
web=""
finish() {
  if [[ -n "$web" ]]; then
    kill "$web" 2>/dev/null || true
    wait "$web" || true
  fi
  if [[ -n "$instance" ]]; then docker stop -t 2 "$instance" >/dev/null; fi
}
trap finish EXIT
export POSTGRES_PASSWORD="$(openssl rand -hex 24)"
instance=$(docker run --pull=never --detach --rm --label alia.task=graph-browser \
    --publish 127.0.0.1::5432 --env POSTGRES_PASSWORD --env POSTGRES_DB=graphs pgvector/pgvector:pg17)
for ((attempt=0; attempt<40; attempt++)); do
  if docker exec "$instance" pg_isready -h 127.0.0.1 -U postgres -d graphs >/dev/null 2>&1; then break; fi
  sleep 1
done
export ALIA_TEST_DATABASE_URL="postgresql://postgres:${POSTGRES_PASSWORD}@$(docker port "$instance" 5432/tcp)/graphs"
unset POSTGRES_PASSWORD
export ALIA_P2_WEB=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
(cd clients/web && exec node node_modules/next/dist/bin/next start -H 127.0.0.1 -p "$ALIA_P2_WEB") >"$ALIA_P5_EVIDENCE/server.log" 2>&1 &
web=$!
for ((attempt=0; attempt<25; attempt++)); do
  if curl -fsS "http://127.0.0.1:$ALIA_P2_WEB/login" >/dev/null 2>&1; then break; fi
  sleep 1
done
kill -0 "$web"
if [[ $# == 0 ]]; then
  set -- workbench::p5_03 workbench::p5_04 p2_01_02_interleaved_files_disconnect_and_concurrent_keys
fi
cargo +1.96.0 test --offline --locked -p alia-server --test server_runtime -- \
   "$@" --nocapture --test-threads=1
