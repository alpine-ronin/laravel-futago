#!/usr/bin/env bash
# Second app of Plan 2 Step 7: the RealWorld (Conduit) JSON API, pinned, on the shared PostgreSQL.

set -euo pipefail

REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
APP_DIR="$REPO_ROOT/apps/realworld-legacy"
REALWORLD_REPOSITORY=https://github.com/f1amy/laravel-realworld-example-app.git
REALWORLD_COMMIT=c14fb8370b71a42a3a74b8ea936a1f96b2af9d69
DATABASE=realworld
CONTAINER=futago-realworld-legacy
PORT=${FUTAGO_REALWORLD_PORT:-8010}
NETWORK=futago_default
IMAGE=futago-legacy

for tool in docker git; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf 'Missing required command: %s\n' "$tool" >&2
        exit 1
    fi
done

cd "$REPO_ROOT"
docker compose --profile legacy build legacy
docker compose up -d --wait postgres
pg_user=$(docker compose exec -T postgres sh -c 'printf %s "$POSTGRES_USER"')
pg_password=$(docker compose exec -T postgres sh -c 'printf %s "$POSTGRES_PASSWORD"')

if [[ -d "$APP_DIR/.git" ]]; then
    origin=$(git -C "$APP_DIR" remote get-url origin)
    if [[ "$origin" != "$REALWORLD_REPOSITORY" ]]; then
        printf 'Refusing to use %s: unexpected origin %s\n' "$APP_DIR" "$origin" >&2
        exit 1
    fi
    git -C "$APP_DIR" fetch --no-tags origin "$REALWORLD_COMMIT"
elif [[ -e "$APP_DIR" ]]; then
    printf 'Refusing to clone into existing path: %s\n' "$APP_DIR" >&2
    exit 1
else
    git clone --no-checkout "$REALWORLD_REPOSITORY" "$APP_DIR"
fi
git -C "$APP_DIR" checkout --detach "$REALWORLD_COMMIT"

if [[ ! -f "$APP_DIR/.env" ]]; then
    cp "$APP_DIR/.env.example" "$APP_DIR/.env"
fi

set_env() {
    local key=$1
    local value=$2

    if awk -F= -v key="$key" '$1 == key { found = 1 } END { exit !found }' "$APP_DIR/.env"; then
        sed -i "s|^${key}=.*|${key}=${value}|" "$APP_DIR/.env"
    else
        printf '%s=%s\n' "$key" "$value" >>"$APP_DIR/.env"
    fi
}

set_env DB_CONNECTION pgsql
set_env DB_HOST postgres
set_env DB_PORT 5432
set_env DB_DATABASE "$DATABASE"
set_env DB_USERNAME "$pg_user"
set_env DB_PASSWORD "$pg_password"
set_env APP_URL "http://localhost:$PORT"

if ! docker compose exec -T postgres psql -U "$pg_user" -d postgres -tAc \
    "SELECT 1 FROM pg_database WHERE datname = '$DATABASE'" | grep -q 1; then
    docker compose exec -T postgres createdb -U "$pg_user" "$DATABASE"
fi

php() {
    docker run --rm --network "$NETWORK" --user "$(id -u):$(id -g)" \
        -e COMPOSER_HOME=/tmp/composer -v "$APP_DIR:/var/www/html" "$IMAGE" "$@"
}

php composer install --no-interaction --prefer-dist
# The locked Carbon 2.58 breaks on PHP 8.2+ (DateTime::getLastErrors() returns false); 2.73 keeps Laravel 9's range.
php composer update --no-interaction --with nesbot/carbon:2.73.0 nesbot/carbon
if ! grep -q '^APP_KEY=.' "$APP_DIR/.env"; then
    php php artisan key:generate --force
fi
php php artisan migrate:fresh --seed --force

docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
docker run -d --name "$CONTAINER" --network "$NETWORK" --user "$(id -u):$(id -g)" \
    -v "$APP_DIR:/var/www/html" -p "$PORT:8000" "$IMAGE" >/dev/null

printf 'RealWorld is pinned to %s and serving on http://localhost:%s\n' "$REALWORLD_COMMIT" "$PORT"
