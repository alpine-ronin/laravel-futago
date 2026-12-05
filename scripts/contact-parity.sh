#!/usr/bin/env bash

set -euo pipefail

root_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root_dir"

legacy_url=${FUTAGO_ENV_LEGACY_URL:-http://127.0.0.1:8001}
next_url=${FUTAGO_ENV_NEXT_URL:-http://127.0.0.1:8002}
legacy_url=${legacy_url%/}
next_url=${next_url%/}

for command in curl docker python3; do
    if ! command -v "$command" >/dev/null 2>&1; then
        printf 'Missing required command: %s\n' "$command" >&2
        exit 1
    fi
done

identity_secret=$(sed -n 's/^FUTAGO_IDENTITY_SECRET=//p' apps/legacy/.env | tail -n 1)
if [[ -z "$identity_secret" ]]; then
    printf 'FUTAGO_IDENTITY_SECRET is missing from apps/legacy/.env\n' >&2
    exit 1
fi

temp_dir=$(mktemp -d)
trap 'rm -rf "$temp_dir"' EXIT
failures=0

db_query() {
    local database=$1
    local query=$2

    docker compose exec -T postgres sh -c \
        'psql -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$1" -Atqc "$2"' sh "$database" "$query"
}

contact_count() {
    db_query "$1" 'SELECT count(*) FROM contacts'
}

identity_for() {
    local user_id=$1
    local issued_at
    issued_at=$(date +%s)

    FUTAGO_IDENTITY_SECRET="$identity_secret" python3 - "$user_id" "$issued_at" <<'PY'
import hashlib
import hmac
import os
import sys

payload = f"v1.{sys.argv[1]}.{sys.argv[2]}"
signature = hmac.new(
    os.environ["FUTAGO_IDENTITY_SECRET"].encode(), payload.encode(), hashlib.sha256
).hexdigest()
print(f"{payload}.{signature}")
PY
}

read_xsrf() {
    local encoded
    encoded=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$1")
    if [[ -z "$encoded" ]]; then
        printf 'No XSRF-TOKEN cookie in %s\n' "$1" >&2
        return 1
    fi
    printf '%b' "${encoded//%/\\x}"
}

login_php() {
    local user_id=$1
    local email=$2
    local password=$3
    local jar="$temp_dir/php-$user_id.cookies"
    local xsrf
    local status

    curl --silent --show-error --fail --cookie-jar "$jar" "$legacy_url/login" >/dev/null
    xsrf=$(read_xsrf "$jar")
    status=$(curl --silent --show-error --connect-timeout 2 --max-time 10 \
        --output "$temp_dir/login-$user_id.body" --write-out '%{http_code}' \
        --cookie "$jar" --cookie-jar "$jar" \
        --header "X-XSRF-TOKEN: $xsrf" \
        --data-urlencode "email=$email" \
        --data-urlencode "password=$password" \
        "$legacy_url/login")
    if [[ "$status" != 302 ]]; then
        printf 'PHP login for user %s returned HTTP %s\n' "$user_id" "$status" >&2
        return 1
    fi
    printf 'PHP login: user %s, HTTP %s\n' "$user_id" "$status"
}

start_rust_session() {
    local user_id=$1
    local jar="$temp_dir/rust-$user_id.cookies"
    local identity
    local status

    identity=$(identity_for "$user_id")
    status=$(curl --silent --show-error --connect-timeout 2 --max-time 10 \
        --output /dev/null --write-out '%{http_code}' --cookie-jar "$jar" \
        --header "X-Futago-Identity: $identity" "$next_url/")
    if [[ "$status" != 200 ]]; then
        printf 'Rust session setup for user %s returned HTTP %s\n' "$user_id" "$status" >&2
        return 1
    fi
}

read_php_version() {
    local jar=$1
    local page
    local version_pattern='&quot;version&quot;:&quot;([[:xdigit:]]+)&quot;'

    page=$(curl --silent --show-error --fail --connect-timeout 2 --max-time 10 \
        --cookie "$jar" --cookie-jar "$jar" --header 'Accept: text/html' "$legacy_url/")
    if [[ "$page" =~ $version_pattern ]]; then
        printf '%s' "${BASH_REMATCH[1]}"
    else
        printf 'Could not find the Inertia version in the PHP dashboard response\n' >&2
        return 1
    fi
}

post_contact() {
    local app=$1
    local user_id=$2
    local jar=$3
    local prefix=$4
    local first_name=$5
    local last_name=$6
    local email=$7
    local organization_id=$8
    local base=$legacy_url
    local -a args
    local xsrf
    local status
    local location

    if [[ "$app" == rust ]]; then
        base=$next_url
    fi
    xsrf=$(read_xsrf "$jar")
    args=(--silent --show-error --connect-timeout 2 --max-time 10 \
        --output "$prefix.body" --dump-header "$prefix.headers" \
        --write-out '%{http_code}' --cookie "$jar" --cookie-jar "$jar" \
        --header "X-XSRF-TOKEN: $xsrf" --header 'Sec-Fetch-Site: same-origin' \
        --header 'Accept: text/html' --header "Referer: $base/contacts/create")
    if [[ "$app" == rust ]]; then
        args+=(--header "X-Futago-Identity: $(identity_for "$user_id")")
    fi
    args+=(--data-urlencode "first_name=$first_name" \
        --data-urlencode "last_name=$last_name" \
        --data-urlencode "email=$email" \
        --data-urlencode "organization_id=$organization_id" \
        --data-urlencode 'phone=555-0101' \
        --data-urlencode 'address=1 Parity Way' \
        --data-urlencode 'city=Montreal' \
        --data-urlencode 'region=QC' \
        --data-urlencode 'country=CA' \
        --data-urlencode 'postal_code=H0H0H0')
    status=$(curl "${args[@]}" "$base/contacts")
    location=$(awk 'tolower($1) == "location:" { gsub("\r", "", $2); print $2; exit }' "$prefix.headers")
    last_status=$status
    if [[ -n "$location" ]]; then
        last_location=$(python3 -c 'from urllib.parse import urlparse; import sys; print(urlparse(sys.argv[1]).path)' "$location")
    else
        last_location='<none>'
    fi
}

post_without_csrf() {
    local app=$1
    local user_id=$2
    local jar=$3
    local prefix=$4
    local base=$legacy_url
    local -a args
    local status

    if [[ "$app" == rust ]]; then
        base=$next_url
    fi
    args=(--silent --show-error --connect-timeout 2 --max-time 10 \
        --output "$prefix.body" --write-out '%{http_code}' \
        --cookie "$jar" --cookie-jar "$jar" \
        --header 'Origin: https://attacker.invalid' \
        --header 'Referer: https://attacker.invalid/contacts/create' \
        --header 'Sec-Fetch-Site: cross-site' \
        --data-urlencode 'first_name=Futago' \
        --data-urlencode 'last_name=Parity' \
        --data-urlencode 'email=csrf@example.com')
    if [[ "$app" == rust ]]; then
        args+=(--header "X-Futago-Identity: $(identity_for "$user_id")")
    fi
    status=$(curl "${args[@]}" "$base/contacts")
    last_status=$status
}

inertia_response() {
    local app=$1
    local user_id=$2
    local jar=$3
    local output=$4
    local base=$legacy_url
    local -a args
    local status

    if [[ "$app" == rust ]]; then
        base=$next_url
    fi
    args=(--silent --show-error --connect-timeout 2 --max-time 10 \
        --output "$output" --write-out '%{http_code}' --cookie "$jar" --cookie-jar "$jar" \
        --header 'X-Inertia: true' --header "X-Inertia-Version: $inertia_version" \
        --header 'X-Requested-With: XMLHttpRequest' --header 'Accept: application/json')
    if [[ "$app" == rust ]]; then
        args+=(--header "X-Futago-Identity: $(identity_for "$user_id")")
    fi
    status=$(curl "${args[@]}" "$base/")
    if [[ "$status" != 200 ]]; then
        printf '%s Inertia GET / for user %s returned HTTP %s\n' "$app" "$user_id" "$status" >&2
        return 1
    fi
}

json_prop() {
    python3 - "$1" "$2" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as response:
    props = json.load(response)["props"]
print(json.dumps(props.get(sys.argv[2]), sort_keys=True, separators=(",", ":")))
PY
}

compare_values() {
    local label=$1
    local legacy=$2
    local rust=$3

    if [[ "$legacy" == "$rust" ]]; then
        printf 'MATCH %s\n' "$label"
    else
        printf 'MISMATCH %s\n  PHP:  %s\n  Rust: %s\n' "$label" "$legacy" "$rust"
        failures=$((failures + 1))
    fi
}

expect_value() {
    local label=$1
    local expected=$2
    local actual=$3

    if [[ "$actual" == "$expected" ]]; then
        printf 'PASS %s (%s)\n' "$label" "$actual"
    else
        printf 'FAIL %s: expected %s, got %s\n' "$label" "$expected" "$actual"
        failures=$((failures + 1))
    fi
}

expect_error_fields() {
    local label=$1
    local errors=$2

    for field in first_name email organization_id; do
        if [[ "$errors" == *"\"$field\":"* ]]; then
            continue
        fi
        printf 'FAIL %s: missing validation field %s in %s\n' "$label" "$field" "$errors"
        failures=$((failures + 1))
    done
}

expect_success_flash() {
    local label=$1
    local flash=$2

    if [[ "$flash" == *'"success":'* && "$flash" != *'"success":null'* ]]; then
        printf 'PASS %s\n' "$label"
    else
        printf 'FAIL %s: missing success flash in %s\n' "$label" "$flash"
        failures=$((failures + 1))
    fi
}

second_email=$(db_query pingcrm_legacy 'SELECT email FROM users WHERE id = 2' | tr -d '\r\n')
if [[ -z "$second_email" ]]; then
    printf 'Could not find seeded user 2 in pingcrm_legacy\n' >&2
    exit 1
fi
invalid_organization_id=$(db_query pingcrm_legacy 'SELECT COALESCE(MAX(id), 0) + 1 FROM organizations')

login_php 1 'johndoe@example.com' 'secret'
login_php 2 "$second_email" 'password'
start_rust_session 1
start_rust_session 2
inertia_version=$(read_php_version "$temp_dir/php-1.cookies")
inertia_version=$(printf '%s' "$inertia_version")

legacy_initial=$(contact_count pingcrm_legacy)
next_initial=$(contact_count pingcrm_next)
compare_values 'fresh contact counts' "$legacy_initial" "$next_initial"
printf 'Fresh contacts: PHP=%s Rust=%s\n' "$legacy_initial" "$next_initial"

for user_id in 1 2; do
    php_jar="$temp_dir/php-$user_id.cookies"
    rust_jar="$temp_dir/rust-$user_id.cookies"
    account_id=$(db_query pingcrm_legacy "SELECT account_id FROM users WHERE id = $user_id")
    organization_id=$(db_query pingcrm_legacy \
        "SELECT id FROM organizations WHERE account_id = $account_id ORDER BY id LIMIT 1")
    if [[ -z "$organization_id" ]]; then
        printf 'No seeded organization for user %s account %s\n' "$user_id" "$account_id" >&2
        exit 1
    fi
    before_legacy=$(contact_count pingcrm_legacy)
    before_next=$(contact_count pingcrm_next)

    post_without_csrf php "$user_id" "$php_jar" "$temp_dir/csrf-$user_id-php"
    csrf_php_status=$last_status
    post_without_csrf rust "$user_id" "$rust_jar" "$temp_dir/csrf-$user_id-rust"
    csrf_rust_status=$last_status
    compare_values "user $user_id cross-site CSRF status" "$csrf_php_status" "$csrf_rust_status"
    expect_value "user $user_id CSRF rejection status" 419 "$csrf_php_status"
    csrf_after_legacy=$(contact_count pingcrm_legacy)
    csrf_after_next=$(contact_count pingcrm_next)
    compare_values "user $user_id CSRF PHP rows unchanged" "$before_legacy" "$csrf_after_legacy"
    compare_values "user $user_id CSRF Rust rows unchanged" "$before_next" "$csrf_after_next"

    post_contact php "$user_id" "$php_jar" "$temp_dir/invalid-$user_id-php" \
        '' 'Parity' 'not-an-email' "$invalid_organization_id"
    invalid_php_status=$last_status
    invalid_php_location=$last_location
    post_contact rust "$user_id" "$rust_jar" "$temp_dir/invalid-$user_id-rust" \
        '' 'Parity' 'not-an-email' "$invalid_organization_id"
    invalid_rust_status=$last_status
    invalid_rust_location=$last_location
    compare_values "user $user_id invalid status" "$invalid_php_status" "$invalid_rust_status"
    compare_values "user $user_id invalid redirect" "$invalid_php_location" "$invalid_rust_location"
    expect_value "user $user_id invalid status" 302 "$invalid_php_status"
    expect_value "user $user_id invalid redirect" /contacts/create "$invalid_php_location"

    inertia_response php "$user_id" "$php_jar" "$temp_dir/invalid-$user_id-php.json"
    inertia_response rust "$user_id" "$rust_jar" "$temp_dir/invalid-$user_id-rust.json"
    php_errors=$(json_prop "$temp_dir/invalid-$user_id-php.json" errors)
    rust_errors=$(json_prop "$temp_dir/invalid-$user_id-rust.json" errors)
    compare_values "user $user_id validation errors" "$php_errors" "$rust_errors"
    expect_error_fields "user $user_id validation errors" "$php_errors"

    after_legacy=$(contact_count pingcrm_legacy)
    after_next=$(contact_count pingcrm_next)
    compare_values "user $user_id invalid PHP rows unchanged" "$before_legacy" "$after_legacy"
    compare_values "user $user_id invalid Rust rows unchanged" "$before_next" "$after_next"
    printf 'User %s invalid counts: PHP=%s->%s Rust=%s->%s\n' \
        "$user_id" "$before_legacy" "$after_legacy" "$before_next" "$after_next"

    run_id="$(date +%s)-$$"
    contact_email="futago.${run_id}.u${user_id}@example.com"
    last_name="Parity${run_id}U${user_id}"

    before_legacy=$(contact_count pingcrm_legacy)
    before_next=$(contact_count pingcrm_next)
    post_contact php "$user_id" "$php_jar" "$temp_dir/valid-$user_id-php" \
        'Futago' "$last_name" "$contact_email" "$organization_id"
    valid_php_status=$last_status
    valid_php_location=$last_location
    post_contact rust "$user_id" "$rust_jar" "$temp_dir/valid-$user_id-rust" \
        'Futago' "$last_name" "$contact_email" "$organization_id"
    valid_rust_status=$last_status
    valid_rust_location=$last_location
    compare_values "user $user_id valid status" "$valid_php_status" "$valid_rust_status"
    compare_values "user $user_id valid redirect" "$valid_php_location" "$valid_rust_location"
    expect_value "user $user_id valid status" 302 "$valid_php_status"
    expect_value "user $user_id valid redirect" /contacts "$valid_php_location"

    inertia_response php "$user_id" "$php_jar" "$temp_dir/valid-$user_id-php.json"
    inertia_response rust "$user_id" "$rust_jar" "$temp_dir/valid-$user_id-rust.json"
    php_flash=$(json_prop "$temp_dir/valid-$user_id-php.json" flash)
    rust_flash=$(json_prop "$temp_dir/valid-$user_id-rust.json" flash)
    compare_values "user $user_id success flash" "$php_flash" "$rust_flash"
    expect_success_flash "user $user_id success flash" "$php_flash"

    after_legacy=$(contact_count pingcrm_legacy)
    after_next=$(contact_count pingcrm_next)
    compare_values "user $user_id valid PHP row count" "$((before_legacy + 1))" "$after_legacy"
    compare_values "user $user_id valid Rust row count" "$((before_next + 1))" "$after_next"
    printf 'User %s valid counts: PHP=%s->%s Rust=%s->%s\n' \
        "$user_id" "$before_legacy" "$after_legacy" "$before_next" "$after_next"

    row_query="SELECT jsonb_build_object('id', id, 'account_id', account_id, 'organization_id', organization_id, 'first_name', first_name, 'last_name', last_name, 'email', email, 'phone', phone, 'address', address, 'city', city, 'region', region, 'country', country, 'postal_code', postal_code, 'deleted_at', deleted_at)::text FROM contacts WHERE email = '$contact_email'"
    php_row=$(db_query pingcrm_legacy "$row_query")
    rust_row=$(db_query pingcrm_next "$row_query")
    compare_values "user $user_id inserted row (timestamps excluded)" "$php_row" "$rust_row"
done

if (( failures > 0 )); then
    printf '\nContact parity found %s mismatch(es).\n' "$failures" >&2
    exit 1
fi

printf '\nContact parity passed for valid and invalid requests from users 1 and 2.\n'