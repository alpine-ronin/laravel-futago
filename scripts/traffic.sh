#!/usr/bin/env bash

set -euo pipefail

usage() {
    printf 'Usage: %s [proxy-base-url] [email:password ...]\n' "${0##*/}"
    printf 'Defaults: http://127.0.0.1:8081, johndoe@example.com:secret and the seeded user 2 with password `password`.\n'
    printf 'Each account logs in through the proxy; the proxy signs its session user for both apps.\n'
    printf 'FUTAGO_LEGACY_URL selects the PHP base URL used to read the current Inertia asset version.\n'
}

if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    usage
    exit 0
fi

if ! command -v curl >/dev/null 2>&1; then
    printf 'Missing required command: curl\n' >&2
    exit 1
fi

proxy_url=${1:-${FUTAGO_PROXY_URL:-http://127.0.0.1:8081}}
legacy_url=${FUTAGO_LEGACY_URL:-http://127.0.0.1:8000}
if (( $# > 0 )); then
    shift
fi

case "$proxy_url" in
    http://* | https://*) ;;
    *)
        printf 'Proxy URL must start with http:// or https://\n' >&2
        exit 2
        ;;
esac
while [[ "$proxy_url" == */ ]]; do
    proxy_url=${proxy_url%/}
done
while [[ "$legacy_url" == */ ]]; do
    legacy_url=${legacy_url%/}
done

if (( $# > 0 )); then
    accounts=("$@")
else
    script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
    second_email=$(docker compose --project-directory "$script_dir/.." exec -T postgres \
        sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -tAc "select email from users where id = 2"')
    accounts=("johndoe@example.com:secret" "$second_email:password")
fi

for account in "${accounts[@]}"; do
    if [[ ! "$account" =~ ^[^:]+@[^:]+:.+$ ]]; then
        printf 'Invalid account `%s`: expected email:password\n' "$account" >&2
        exit 2
    fi
done

jar_dir=$(mktemp -d)
trap 'rm -rf "$jar_dir"' EXIT

curl_args=(--silent --show-error --output /dev/null --write-out '%{http_code}' --connect-timeout 2 --max-time 10)

if ! health_status=$(curl "${curl_args[@]}" "$proxy_url/_futago/health"); then
    printf 'Could not reach Futago proxy health endpoint at %s\n' "$proxy_url" >&2
    exit 1
fi
if [[ "$health_status" != 200 ]]; then
    printf 'Futago proxy health check returned HTTP %s\n' "$health_status" >&2
    exit 1
fi
printf 'Proxy health: HTTP %s\n' "$health_status"

login() {
    local index=$1
    local email=${accounts[$index]%%:*}
    local password=${accounts[$index]#*:}
    local jar="$jar_dir/$index"
    local xsrf
    local status

    curl --silent --show-error --fail --output /dev/null --cookie-jar "$jar" "$proxy_url/login"
    xsrf=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$jar")
    xsrf=$(printf '%b' "${xsrf//%/\\x}")
    if ! status=$(curl "${curl_args[@]}" --cookie "$jar" --cookie-jar "$jar" \
        --header "X-XSRF-TOKEN: $xsrf" \
        --data-urlencode "email=$email" \
        --data-urlencode "password=$password" \
        "$proxy_url/login"); then
        printf 'Login failed for %s\n' "$email" >&2
        return 1
    fi
    if [[ "$status" != 302 ]]; then
        printf 'Login returned HTTP %s for %s\n' "$status" "$email" >&2
        return 1
    fi
    printf 'POST %-44s user=%-6s HTTP %s\n' '/login' "$index" "$status"
}

read_inertia_version() {
    local page
    local version_pattern='&quot;version&quot;:&quot;([[:xdigit:]]+)&quot;'

    if ! page=$(curl --silent --show-error --fail --connect-timeout 2 --max-time 10 \
        --cookie "$jar_dir/0" --cookie-jar "$jar_dir/0" \
        --header 'Accept: text/html' \
        "$legacy_url/"); then
        printf 'Could not read the PHP Inertia page version from %s\n' "$legacy_url" >&2
        return 1
    fi
    if [[ "$page" =~ $version_pattern ]]; then
        printf '%s' "${BASH_REMATCH[1]}"
    else
        printf 'Could not find an Inertia asset version in the PHP dashboard response\n' >&2
        return 1
    fi
}

for index in "${!accounts[@]}"; do
    login "$index"
done

inertia_version=$(read_inertia_version)
printf 'PHP Inertia version: %s\n' "$inertia_version"

request_get() {
    local user_id=$1
    local path=$2
    local status

    if ! status=$(curl "${curl_args[@]}" \
        --cookie "$jar_dir/$user_id" --cookie-jar "$jar_dir/$user_id" \
        --header 'Accept: text/html' \
        "$proxy_url$path"); then
        printf 'GET %s failed for user %s\n' "$path" "$user_id" >&2
        return 1
    fi
    if [[ ! "$status" =~ ^2[0-9][0-9]$ ]]; then
        printf 'GET %s returned HTTP %s for user %s\n' "$path" "$status" "$user_id" >&2
        return 1
    fi
    printf 'GET  %-44s user=%-6s HTTP %s\n' "$path" "$user_id" "$status"
}

request_head() {
    local user_id=$1
    local path=$2
    local status

    if ! status=$(curl "${curl_args[@]}" --head \
        --cookie "$jar_dir/$user_id" --cookie-jar "$jar_dir/$user_id" \
        "$proxy_url$path"); then
        printf 'HEAD %s failed for user %s\n' "$path" "$user_id" >&2
        return 1
    fi
    if [[ ! "$status" =~ ^2[0-9][0-9]$ ]]; then
        printf 'HEAD %s returned HTTP %s for user %s\n' "$path" "$status" "$user_id" >&2
        return 1
    fi
    printf 'HEAD %-43s user=%-6s HTTP %s\n' "$path" "$user_id" "$status"
}

request_inertia_dashboard() {
    local user_id=$1
    local path=${2:-/}
    local status

    if ! status=$(curl "${curl_args[@]}" \
        --cookie "$jar_dir/$user_id" --cookie-jar "$jar_dir/$user_id" \
        --header 'X-Inertia: true' \
        --header "X-Inertia-Version: $inertia_version" \
        --header 'X-Requested-With: XMLHttpRequest' \
        --header 'Accept: application/json' \
        "$proxy_url$path"); then
        printf 'Inertia GET %s failed for user %s\n' "$path" "$user_id" >&2
        return 1
    fi
    if [[ ! "$status" =~ ^2[0-9][0-9]$ ]]; then
        printf 'Inertia GET %s returned HTTP %s for user %s\n' "$path" "$status" "$user_id" >&2
        return 1
    fi
    printf 'GET  %-44s user=%-6s HTTP %s\n' "$path (Inertia)" "$user_id" "$status"
}

for user_id in "${!accounts[@]}"; do
    request_inertia_dashboard "$user_id"
    request_inertia_dashboard "$user_id" "/?futago_readiness=1"
    request_get "$user_id" "/contacts"
    request_get "$user_id" "/contacts?search=a&trashed=with&page=2"
    request_get "$user_id" "/contacts/1/edit"
    request_get "$user_id" "/organizations?search=a&trashed=with&page=2"
    request_get "$user_id" "/organizations/1/edit"
    request_get "$user_id" "/users?search=john&role=owner"
    request_get "$user_id" "/users?role=user&trashed=with"
    request_get "$user_id" "/users/1/edit"
done

request_get 0 "/"
request_head 0 "/"