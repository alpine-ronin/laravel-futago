#!/usr/bin/env bash
# Third app of Plan 4: Chirper (Laravel 12, Blade, Breeze auth), pinned, on the shared PostgreSQL.
# The repository has no licence: it is cloned for local use only, never redistributed.

set -euo pipefail

REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
APP_DIR="$REPO_ROOT/apps/chirper-legacy"
CHIRPER_REPOSITORY=https://github.com/nikfedorov/chirper-tdd.git
CHIRPER_COMMIT=15276787f7c8c80e04accc8a64b49a4017d5f4dd
PATCH_FILE="$REPO_ROOT/patches/chirper-futago-identity.patch"
DATABASE=chirper
CONTAINER=futago-chirper-legacy
PORT=${FUTAGO_CHIRPER_PORT:-8012}
NETWORK=futago_default
IMAGE=futago-legacy

if ! command -v npm >/dev/null 2>&1 && [[ -r "$HOME/.nvm/nvm.sh" ]]; then
    # shellcheck disable=SC1091
    source "$HOME/.nvm/nvm.sh"
    nvm use --silent default >/dev/null
fi

for tool in docker git npm; do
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
    if [[ "$origin" != "$CHIRPER_REPOSITORY" ]]; then
        printf 'Refusing to use %s: unexpected origin %s\n' "$APP_DIR" "$origin" >&2
        exit 1
    fi
    git -C "$APP_DIR" fetch --no-tags origin "$CHIRPER_COMMIT"
elif [[ -e "$APP_DIR" ]]; then
    printf 'Refusing to clone into existing path: %s\n' "$APP_DIR" >&2
    exit 1
else
    git clone --no-checkout "$CHIRPER_REPOSITORY" "$APP_DIR"
fi
git -C "$APP_DIR" checkout --detach "$CHIRPER_COMMIT"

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
# No Redis or Mailpit here: the Laravel Rust side reads PHP's file sessions, notifications run inline
# and mail goes to the log.
set_env SESSION_DRIVER file
set_env QUEUE_CONNECTION sync
set_env CACHE_STORE file
set_env MAIL_MAILER log
if ! grep -q '^FUTAGO_IDENTITY_SECRET=.' "$APP_DIR/.env"; then
    set_env FUTAGO_IDENTITY_SECRET "$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')"
fi

# `chirper` for the apps, `chirper_test` for the Rust tests `futago port` runs ([app] test_database).
for database in "$DATABASE" "${DATABASE}_test"; do
    if ! docker compose exec -T postgres psql -U "$pg_user" -d postgres -tAc \
        "SELECT 1 FROM pg_database WHERE datname = '$database'" | grep -q 1; then
        docker compose exec -T postgres createdb -U "$pg_user" "$database"
    fi
done

php() {
    docker run --rm --network "$NETWORK" --user "$(id -u):$(id -g)" \
        -e COMPOSER_HOME=/tmp/composer -v "$APP_DIR:/var/www/html" "$IMAGE" "$@"
}

php composer install --no-interaction --prefer-dist
if ! grep -q '^APP_KEY=.' "$APP_DIR/.env"; then
    php php artisan key:generate --force
fi
php php artisan migrate:fresh --seed --force

# The Laravel Rust app (scaffolded by `futago scaffold chirper-next`) refuses requests without
# APP_KEY; it shares PHP's, like RealWorld, so either side can read the other's encrypted cookies.
NEXT_DIR="$REPO_ROOT/apps/chirper-next"
if [[ -d "$NEXT_DIR" && ! -f "$NEXT_DIR/.env" ]]; then
    {
        printf 'APP_ENV=local\n'
        grep '^APP_KEY=' "$APP_DIR/.env"
        printf 'DB_CONNECTION=pgsql\n'
    } >"$NEXT_DIR/.env"
fi

(cd "$APP_DIR" && npm ci && npm run build)

# Blade pages print APP_NAME in <title> and the Vite tags read the build manifest: the Rust app
# takes both from PHP so its HTML is the same.
if [[ -d "$NEXT_DIR" ]]; then
    sed -i '/^APP_NAME=/d' "$NEXT_DIR/.env"
    { grep '^APP_NAME=' "$APP_DIR/.env"; cat "$NEXT_DIR/.env"; } >"$NEXT_DIR/.env.tmp"
    mv "$NEXT_DIR/.env.tmp" "$NEXT_DIR/.env"
    # Same APP_NAME and APP_KEY would give both apps one session cookie name, and PHP's key would
    # decrypt the Rust session's cookie as a PHP session that does not exist.
    sed -i '/^SESSION_COOKIE=/d' "$NEXT_DIR/.env"
    printf 'SESSION_COOKIE=chirper_next_session\n' >>"$NEXT_DIR/.env"
    mkdir -p "$NEXT_DIR/public"
    ln -sfn "$APP_DIR/public/build" "$NEXT_DIR/public/build"
fi

docker rm -f "$CONTAINER" >/dev/null 2>&1 || true
docker run -d --name "$CONTAINER" --network "$NETWORK" --user "$(id -u):$(id -g)" \
    -v "$APP_DIR:/var/www/html" -p "$PORT:8000" "$IMAGE" >/dev/null

printf 'Chirper is pinned to %s and serving on http://localhost:%s\n' "$CHIRPER_COMMIT" "$PORT"
