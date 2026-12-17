#!/usr/bin/env bash
# Fourth app of Plan 5: koel (Laravel 13, Vue SPA over a JSON API, Sanctum tokens), pinned, on the
# shared PostgreSQL. MIT licence; cloned into apps/koel-legacy (ignored), patched with a seeder only.

set -euo pipefail

REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
APP_DIR="$REPO_ROOT/apps/koel-legacy"
KOEL_REPOSITORY=https://github.com/koel/koel.git
KOEL_COMMIT=b230470855604277d0e5262a66fe609c87078f1d
PATCH_FILE="$REPO_ROOT/patches/koel-futago-seed.patch"
DATABASE=koel
CONTAINER=futago-koel-legacy
PORT=${FUTAGO_KOEL_PORT:-8014}
NETWORK=futago_default
IMAGE=futago-koel
PNPM_VERSION=10.32.1

if ! command -v npm >/dev/null 2>&1 && [[ -r "$HOME/.nvm/nvm.sh" ]]; then
    # shellcheck disable=SC1091
    source "$HOME/.nvm/nvm.sh"
    nvm use --silent default >/dev/null
fi

for tool in docker git npx; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf 'Missing required command: %s\n' "$tool" >&2
        exit 1
    fi
done

cd "$REPO_ROOT"
docker compose --profile legacy build legacy
docker build --network host -t "$IMAGE" docker/koel
docker compose up -d --wait postgres
pg_user=$(docker compose exec -T postgres sh -c 'printf %s "$POSTGRES_USER"')
pg_password=$(docker compose exec -T postgres sh -c 'printf %s "$POSTGRES_PASSWORD"')

if [[ -d "$APP_DIR/.git" ]]; then
    origin=$(git -C "$APP_DIR" remote get-url origin)
    if [[ "$origin" != "$KOEL_REPOSITORY" ]]; then
        printf 'Refusing to use %s: unexpected origin %s\n' "$APP_DIR" "$origin" >&2
        exit 1
    fi
    git -C "$APP_DIR" fetch --no-tags origin "$KOEL_COMMIT"
elif [[ -e "$APP_DIR" ]]; then
    printf 'Refusing to clone into existing path: %s\n' "$APP_DIR" >&2
    exit 1
else
    git clone --no-checkout --filter=blob:none "$KOEL_REPOSITORY" "$APP_DIR"
fi
git -C "$APP_DIR" checkout --detach "$KOEL_COMMIT"

if ! git -C "$APP_DIR" apply --reverse --check "$PATCH_FILE" >/dev/null 2>&1; then
    git -C "$APP_DIR" apply --check "$PATCH_FILE"
    git -C "$APP_DIR" apply "$PATCH_FILE"
fi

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
# Error bodies without stack traces, so both apps can answer the same JSON.
set_env APP_DEBUG false
# No Redis, S3 or mail server here: jobs run inline, files stay on the local disk, mail goes to the log.
set_env QUEUE_CONNECTION sync
set_env CACHE_STORE file
set_env MAIL_MAILER log
set_env STORAGE_DRIVER local
set_env MEDIA_PATH /var/www/html/storage/media
set_env USE_MUSICBRAINZ false
mkdir -p "$APP_DIR/storage/media"

# `koel` for the apps, `koel_test` for the Rust tests `futago port` runs ([app] test_database).
for database in "$DATABASE" "${DATABASE}_test"; do
    if ! docker compose exec -T postgres psql -U "$pg_user" -d postgres -tAc \
        "SELECT 1 FROM pg_database WHERE datname = '$database'" | grep -q 1; then
        docker compose exec -T postgres createdb -U "$pg_user" "$database"
    fi
done

php() {
    docker run --rm --network "$NETWORK" --user "$(id -u):$(id -g)" \
        -e COMPOSER_HOME=/tmp/composer -e HOME=/tmp -v "$APP_DIR:/var/www/html" "$IMAGE" "$@"
}

php composer install --no-interaction --prefer-dist
if ! grep -q '^APP_KEY=.' "$APP_DIR/.env"; then
    php php artisan key:generate --force
fi
php php artisan migrate:fresh --seed --force

NEXT_DIR="$REPO_ROOT/apps/koel-next"
if [[ -d "$NEXT_DIR" && ! -f "$NEXT_DIR/.env" ]]; then
    {
        printf 'APP_ENV=local\n'
        grep '^APP_NAME=' "$APP_DIR/.env"
        grep '^APP_KEY=' "$APP_DIR/.env"
        printf 'DB_CONNECTION=pgsql\n'
    } >"$NEXT_DIR/.env"
fi

# The SPA shell (`GET /`) reads the Vite manifest.
(cd "$APP_DIR" && npx --yes "pnpm@$PNPM_VERSION" install --frozen-lockfile \
    && npx --yes "pnpm@$PNPM_VERSION" run build)
if [[ -d "$NEXT_DIR" ]]; then
    mkdir -p "$NEXT_DIR/public"
    ln -sfn "$APP_DIR/public/build" "$NEXT_DIR/public/build"
fi

docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
docker run -d --name "$CONTAINER" --network "$NETWORK" --user "$(id -u):$(id -g)" \
    -v "$APP_DIR:/var/www/html" -p "$PORT:8000" "$IMAGE" >/dev/null

printf 'koel is pinned to %s and serving on http://localhost:%s\n' "$KOEL_COMMIT" "$PORT"
