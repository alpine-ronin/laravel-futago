#!/usr/bin/env bash
# Spend cap for a `futago port` batch. scripts/port-batch.sh puts it first on PATH as `claude`: each
# call gets the money left in the batch as --max-budget-usd and adds its cost to the ledger.
#   FUTAGO_CAP_USD      batch cap in dollars
#   FUTAGO_LEDGER       file with one cost per line
#   FUTAGO_REAL_CLAUDE  the real claude binary

set -uo pipefail
# The locale may print decimal commas, which --max-budget-usd rejects.
export LC_ALL=C

: "${FUTAGO_CAP_USD:?}" "${FUTAGO_LEDGER:?}" "${FUTAGO_REAL_CLAUDE:?}"

spent=$(awk '{s += $1} END {printf "%.6f", s + 0}' "$FUTAGO_LEDGER" 2>/dev/null || echo 0)
left=$(awk -v c="$FUTAGO_CAP_USD" -v s="$spent" 'BEGIN {printf "%.2f", c - s}')
if awk -v l="$left" 'BEGIN {exit !(l < 0.20)}'; then
    echo '{"type":"result","is_error":true,"result":"futago batch spend cap reached","total_cost_usd":0}'
    exit 1
fi

out=$("$FUTAGO_REAL_CLAUDE" "$@" --max-budget-usd "$left")
rc=$?
cost=$(printf '%s' "$out" | python3 -I -c 'import json, sys
try:
    print(json.load(sys.stdin).get("total_cost_usd", 0))
except Exception:
    print(0)')
echo "$cost" >> "$FUTAGO_LEDGER"
printf '%s' "$out"
exit "$rc"
