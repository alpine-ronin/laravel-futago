#!/usr/bin/env bash
# Runs `futago port` on a list of routes under one spend cap, with the release binary.
#   scripts/port-batch.sh <routes-file> <cap-usd> [label]
# FUTAGO_CONFIG picks the app (futago.toml by default). One route per line in <routes-file>.
# A ready route is committed ("<label>: port <route> (generated, unedited)"); a failed one is
# reset. The batch stops on the cap, a Claude usage limit, a `blocked` result that cost $0, a full
# disk, or less than FUTAGO_BATCH_MIN_FREE_GB (25 by default) free. Paid: ask before running it.
# Results, logs and the ledger go to FUTAGO_BATCH_DIR (.futago/batches/<time> by default).

set -uo pipefail

if [[ $# -lt 2 || $# -gt 3 ]]; then
    echo "usage: $0 <routes-file> <cap-usd> [label]" >&2
    exit 2
fi
ROUTES=$(realpath -- "$1")
CAP=$2
LABEL=${3:-port batch}
REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
CONFIG=${FUTAGO_CONFIG:-futago.toml}
MIN_FREE_GB=${FUTAGO_BATCH_MIN_FREE_GB:-25}
export LC_ALL=C
# Non-interactive shells may not have rustup's bin on PATH; futago port looks there too.
command -v cargo >/dev/null 2>&1 || export PATH=${CARGO_HOME:-$HOME/.cargo}/bin:$PATH

if ! awk -v c="$CAP" 'BEGIN {exit !(c + 0 > 0)}'; then
    echo "cap must be a positive number of dollars: $CAP" >&2
    exit 2
fi
cd "$REPO_ROOT" || exit 1
if [[ -n $(git status --porcelain) ]]; then
    echo "the working tree is not clean: commit or stash first" >&2
    exit 1
fi
NEXT=$(awk -F'"' '/^\[/ {app = ($0 == "[app]")} app && /^next *=/ {print $2; exit}' "$CONFIG")
if [[ -z $NEXT || ! -d $NEXT ]]; then
    echo "no [app] next directory found in $CONFIG" >&2
    exit 1
fi
REAL_CLAUDE=$(command -v claude) || { echo "claude not found on PATH" >&2; exit 1; }

OUT=${FUTAGO_BATCH_DIR:-.futago/batches/$(date +%Y%m%d-%H%M%S)}
mkdir -p "$OUT/logs" "$OUT/shim" || exit 1
OUT=$(realpath -- "$OUT")
ln -sf "$REPO_ROOT/scripts/claude-cap.sh" "$OUT/shim/claude"
touch "$OUT/ledger"
RESULTS=$OUT/results.tsv

cargo build --release -q -p futago-cli || exit 1
export FUTAGO_CONFIG=$CONFIG FUTAGO_CAP_USD=$CAP FUTAGO_LEDGER=$OUT/ledger FUTAGO_REAL_CLAUDE=$REAL_CLAUDE
export PATH=$OUT/shim:$PATH

spent() { awk '{s += $1} END {printf "%.2f", s + 0}' "$OUT/ledger"; }
stop() { echo -e "STOP\t$1" >> "$RESULTS"; echo "stopped: $1" >&2; }

i=0
while IFS= read -r route || [[ -n $route ]]; do
    [[ -z ${route// } || $route == \#* ]] && continue
    i=$((i + 1))
    before=$(spent)
    if awk -v s="$before" -v c="$CAP" 'BEGIN {exit !(s >= c - 0.20)}'; then
        stop "cap \$$CAP reached before $route (\$$before)"; break
    fi
    free=$(df --output=avail -BG / | tail -1 | tr -dc 0-9)
    if [[ $free -lt $MIN_FREE_GB ]]; then
        stop "${free} GB free before $route"; break
    fi

    log=$OUT/logs/$i.log
    ./target/release/futago port "$route" > "$log" 2>&1
    rc=$?
    after=$(spent)
    report=$(grep -o 'Report: [^ ]*\.json\|report: [^ ]*\.json' "$log" | tail -1 | cut -d' ' -f2)
    status=failed
    cost=?
    if [[ -n $report && -f $report ]]; then
        read -r status cost < <(python3 -I -c 'import json, sys
r = json.load(open(sys.argv[1]))
cost = r.get("total_cost_usd")
print(r.get("status", "unknown"), "?" if cost is None else "%.6f" % cost)' "$report")
    fi

    if [[ $rc -eq 0 ]]; then
        git add -A && git commit -q -m "$LABEL: port $route (generated, unedited)" || exit 1
        echo -e "$i\t$route\tready\t$(git rev-parse --short HEAD)\t$cost\t$before->$after" >> "$RESULTS"
        continue
    fi
    git diff > "$OUT/logs/$i.diff"
    git checkout -q -- . && git clean -fdq -- "$NEXT"
    echo -e "$i\t$route\t$status rc=$rc\t-\t$cost\t$before->$after\t$(tail -c 300 "$log" | tr '\n' ' ')" >> "$RESULTS"
    if grep -q "No space left" "$log"; then stop "disk full on $route"; break; fi
    if grep -qi "usage limit reached" "$log" || [[ $status == usage_limit ]]; then
        stop "Claude usage limit on $route: rerun from it after the reset"; break
    fi
    if [[ $status == blocked && $cost == 0.000000 ]]; then
        stop "$route blocked at \$0 (likely a usage limit or a setup error): read $log"; break
    fi
done < "$ROUTES"

echo -e "DONE\tspent \$$(spent) of \$$CAP" >> "$RESULTS"
cat "$RESULTS"
