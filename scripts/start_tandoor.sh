#!/usr/bin/env bash
# Start a throwaway Tandoor (plus its own Postgres) for integration and end-to-end tests,
# create a superuser with a space, and print an API token.
#
#   scripts/start_tandoor.sh [TANDOOR_TAG] [HOST_PORT]    # default: latest 8080
#   scripts/start_tandoor.sh --down                       # remove the containers again
#
# The last line of stdout is `TANDOOR_AUTH_TOKEN=tda_...`; progress goes to stderr. Typical use:
#
#   eval "$(scripts/start_tandoor.sh 2.7 8080 | tail -1)"
#   TANDOOR_BASE_URL=http://localhost:8080 TANDOOR_AUTH_TOKEN=$TANDOOR_AUTH_TOKEN \
#     cargo test -- --test-threads=1
#
# Container names default to tandoor-e2e / tandoor-e2e-db; set TANDOOR_CONTAINER to change them.
set -euo pipefail

NAME=${TANDOOR_CONTAINER:-tandoor-e2e}
NET="$NAME-net"
PYTHON=/opt/recipes/venv/bin/python
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)

log() { echo "$*" >&2; }

down() {
  docker rm -f "$NAME" "$NAME-db" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
}

if [ "${1:-}" = "--down" ]; then
  down
  log "Removed $NAME"
  exit 0
fi

TAG=${1:-latest}
PORT=${2:-8080}

dump_logs() {
  log "---- Tandoor logs (last 80 lines) ----"
  docker logs --tail 80 "$NAME" >&2 2>&1 || true
}

down
docker network create "$NET" >/dev/null

log "Starting Postgres"
docker pull -q postgres:16-alpine >/dev/null
docker run -d --name "$NAME-db" --network "$NET" \
  -e POSTGRES_DB=tandoor -e POSTGRES_USER=tandoor -e POSTGRES_PASSWORD=tandoor \
  postgres:16-alpine >/dev/null
for _ in $(seq 1 30); do
  docker exec "$NAME-db" pg_isready -U tandoor >/dev/null 2>&1 && break
  sleep 2
done

log "Starting Tandoor vabene1111/recipes:$TAG on port $PORT"
docker pull -q "vabene1111/recipes:$TAG" >/dev/null
docker run -d --name "$NAME" --network "$NET" -p "$PORT:8080" \
  -e DB_ENGINE=django.db.backends.postgresql \
  -e POSTGRES_HOST="$NAME-db" -e POSTGRES_PORT=5432 \
  -e POSTGRES_DB=tandoor -e POSTGRES_USER=tandoor -e POSTGRES_PASSWORD=tandoor \
  -e SECRET_KEY=e2e-test-secret-key -e TANDOOR_PORT=8080 -e ALLOWED_HOSTS='*' \
  "vabene1111/recipes:$TAG" >/dev/null

# Ready = Django answers. nginx in the image answers 502 until the app server is up and
# migrations are done; the API then says 401/403 to an anonymous request.
ready=""
for i in $(seq 1 60); do
  if [ "$(docker inspect --format '{{.State.Running}}' "$NAME" 2>/dev/null)" != "true" ]; then
    log "Tandoor exited during startup"
    dump_logs
    exit 1
  fi
  code=$(curl -s --max-time 3 -o /dev/null -w '%{http_code}' "http://localhost:$PORT/api/" || true)
  if [ "$code" = 200 ] || [ "$code" = 401 ] || [ "$code" = 403 ]; then
    ready=1
    break
  fi
  log "Waiting for Tandoor... ($i/60)"
  sleep 5
done
if [ -z "$ready" ]; then
  log "Tandoor never became ready"
  dump_logs
  exit 1
fi

VERSION=$(docker exec "$NAME" sed -n 's/^TANDOOR_VERSION *= *"\(.*\)"/\1/p' /opt/recipes/cookbook/version_info.py 2>/dev/null || true)
log "Tandoor is up (version ${VERSION:-unknown})"

# Space + token through Django: /api-token-auth/ redirects to the login page on current
# Tandoor, and a user without a space gets 403 from every endpoint
docker cp "$SCRIPT_DIR/ci_tandoor_setup.py" "$NAME:/tmp/ci_tandoor_setup.py"
TOKEN=$(docker exec "$NAME" $PYTHON /opt/recipes/manage.py shell \
  -c "exec(open('/tmp/ci_tandoor_setup.py').read())" 2>/dev/null | grep '^tda_' | tail -1 || true)
if [ -z "$TOKEN" ]; then
  log "Failed to create a Tandoor API token"
  dump_logs
  exit 1
fi

echo "TANDOOR_VERSION=${VERSION:-unknown}"
echo "TANDOOR_AUTH_TOKEN=$TOKEN"
