#!/usr/bin/env bash

set -euo pipefail

REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
LEGACY_DIR="$REPO_ROOT/apps/legacy"
PINGCRM_REPOSITORY=https://github.com/inertiajs/pingcrm.git
PINGCRM_COMMIT=59c77d0
PATCH_FILE="$REPO_ROOT/patches/pingcrm-futago-identity.patch"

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

export FUTAGO_UID FUTAGO_GID
FUTAGO_UID=$(id -u)
FUTAGO_GID=$(id -g)

compose=(docker compose --profile legacy)
"${compose[@]}" build legacy

if [[ -d "$LEGACY_DIR/.git" ]]; then
    origin=$(git -C "$LEGACY_DIR" remote get-url origin)
    if [[ "$origin" != "$PINGCRM_REPOSITORY" ]]; then
        printf 'Refusing to use %s: unexpected origin %s\n' "$LEGACY_DIR" "$origin" >&2
        exit 1
    fi
    git -C "$LEGACY_DIR" fetch --no-tags origin "$PINGCRM_COMMIT"
else
    mkdir -p "$LEGACY_DIR"
    shopt -s dotglob nullglob
    legacy_contents=("$LEGACY_DIR"/*)
    shopt -u dotglob nullglob
    if (( ${#legacy_contents[@]} > 0 )); then
        printf 'Refusing to clone into non-empty directory: %s\n' "$LEGACY_DIR" >&2
        exit 1
    fi

    if [[ ! -w "$LEGACY_DIR" ]]; then
        "${compose[@]}" run --rm --no-deps --user 0:0 legacy \
            chown "$FUTAGO_UID:$FUTAGO_GID" /var/www/html
    fi
    git clone --no-checkout "$PINGCRM_REPOSITORY" "$LEGACY_DIR"
fi

git -C "$LEGACY_DIR" checkout --detach "$PINGCRM_COMMIT"

if ! git -C "$LEGACY_DIR" apply --unidiff-zero --reverse --check "$PATCH_FILE" >/dev/null 2>&1; then
    git -C "$LEGACY_DIR" apply --unidiff-zero --check "$PATCH_FILE"
    git -C "$LEGACY_DIR" apply --unidiff-zero "$PATCH_FILE"
fi

if [[ ! -f "$LEGACY_DIR/.env" ]]; then
    if [[ ! -f "$LEGACY_DIR/.env.example" ]]; then
        printf 'Ping CRM checkout is missing .env.example\n' >&2
        exit 1
    fi
    cp "$LEGACY_DIR/.env.example" "$LEGACY_DIR/.env"
fi

set_env() {
    local key=$1
    local value=$2

    if awk -F= -v key="$key" '$1 == key { found = 1 } END { exit !found }' "$LEGACY_DIR/.env"; then
        sed -i "s|^${key}=.*|${key}=${value}|" "$LEGACY_DIR/.env"
    else
        printf '%s=%s\n' "$key" "$value" >>"$LEGACY_DIR/.env"
    fi
}

set_env DB_CONNECTION pgsql
set_env DB_HOST postgres
set_env DB_PORT 5432
set_env DB_DATABASE pingcrm
set_env DB_USERNAME pingcrm
set_env DB_PASSWORD pingcrm
set_env APP_URL http://localhost:8000
if ! grep -q '^FUTAGO_IDENTITY_SECRET=.' "$LEGACY_DIR/.env"; then
    set_env FUTAGO_IDENTITY_SECRET "$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')"
fi

"${compose[@]}" up -d postgres
"${compose[@]}" run --rm --no-deps legacy composer install --no-interaction --prefer-dist
"${compose[@]}" run --rm --no-deps legacy php artisan key:generate --force
"${compose[@]}" run --rm legacy php artisan migrate:fresh --seed --force

(
    cd "$LEGACY_DIR"
    npm ci
    npm run build
)

"${compose[@]}" up -d legacy

printf 'Ping CRM is pinned to %s and serving on http://localhost:8000\n' "$PINGCRM_COMMIT"