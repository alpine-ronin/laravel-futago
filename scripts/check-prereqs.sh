#!/usr/bin/env bash

set -o pipefail

if [[ -r "$HOME/.cargo/env" ]]; then
    # shellcheck disable=SC1091
    source "$HOME/.cargo/env"
fi

if [[ -r "$HOME/.config/laravel-cli/env.sh" ]]; then
    # shellcheck disable=SC1091
    source "$HOME/.config/laravel-cli/env.sh"
fi

if [[ -r "$HOME/.nvm/nvm.sh" ]]; then
    # shellcheck disable=SC1091
    source "$HOME/.nvm/nvm.sh"
    nvm use --silent default >/dev/null 2>&1 || true
fi

set -u

failures=0

fail() {
    printf 'MANQUANT/INVALIDE : %s\n' "$1" >&2
    failures=$((failures + 1))
}

check_command() {
    local label=$1
    shift

    if ! command -v "$1" >/dev/null 2>&1; then
        fail "$label (commande introuvable : $1)"
        return
    fi

    local output
    if ! output=$("$@" 2>&1); then
        fail "$label (échec de la commande : $output)"
        return
    fi

    printf 'OK : %-24s %s\n' "$label" "$output"
}

version_at_least() {
    local actual=$1
    local minimum=$2
    local lowest

    lowest=$(printf '%s\n%s\n' "$actual" "$minimum" | sort -V | head -n 1)
    [[ "$lowest" == "$minimum" ]]
}

check_rust() {
    if ! command -v rustc >/dev/null 2>&1; then
        fail 'Rust (rustc introuvable; version minimale : 1.99.0)'
        return
    fi

    local output
    local version
    output=$(rustc --version 2>&1) || {
        fail "Rust (échec de rustc --version : $output)"
        return
    }
    version=${output#rustc }
    version=${version%% *}

    if version_at_least "$version" 1.99.0; then
        printf 'OK : %-24s %s\n' 'Rust' "$output"
    else
        fail "Rust $version détecté; version minimale : 1.99.0"
    fi
}

check_node() {
    if ! command -v node >/dev/null 2>&1; then
        fail 'Node.js (commande node introuvable; une version LTS est requise)'
        return
    fi

    local version
    local lts
    version=$(node --version 2>&1) || {
        fail "Node.js (échec de node --version : $version)"
        return
    }
    lts=$(node -p 'process.release.lts || ""' 2>&1) || lts=''

    if [[ -z "$lts" ]]; then
        fail "Node.js $version n'est pas une version LTS"
    else
        printf 'OK : %-24s %s (LTS : %s)\n' 'Node.js' "$version" "$lts"
    fi
}

check_php_container() {
    if ! command -v docker >/dev/null 2>&1 || ! docker compose version >/dev/null 2>&1; then
        fail 'PHP 8.3/Composer/pgsql dans Docker (Docker Compose indisponible)'
        return
    fi

    local output
    if output=$(docker compose --profile legacy run --rm --no-deps -T legacy sh -c '
        php -r '\''if (PHP_VERSION_ID < 80300) { fwrite(STDERR, "PHP >= 8.3 requis\n"); exit(1); } printf("PHP %s\n", PHP_VERSION);'\'' \
        && composer --version --no-ansi \
        && php -r '\''if (!extension_loaded("pdo_pgsql")) { fwrite(STDERR, "pdo_pgsql absent\n"); exit(1); } echo "pdo_pgsql chargé\n";'\''
    ' 2>&1); then
        printf 'OK : PHP dans le conteneur legacy\n%s\n' "$output"
    else
        fail "PHP dans le conteneur legacy; construisez d'abord l'image avec docker compose --profile legacy build legacy. Détail : $output"
    fi
}

check_rust
check_command 'Cargo' cargo --version
check_command 'Clippy' cargo clippy --version
check_command 'rustfmt' rustfmt --version
check_command 'Docker' docker --version
check_command 'Docker Compose' docker compose version
check_command 'Git' git --version
check_command 'Laravel CLI' laravel --version
check_node
check_command 'npm' npm --version
check_command 'phpgraph' phpgraph --version
check_command 'Kekkai' kekkai --version
check_command 'bento-mcp' bento-mcp --version
check_command 'oha' oha --version
check_command 'k6' k6 version
check_php_container

if (( failures > 0 )); then
    printf '\nÉchec : %d prérequis manquant(s) ou invalide(s).\n' "$failures" >&2
    exit 1
fi

printf '\nTous les prérequis de la Phase 0 sont satisfaits.\n'