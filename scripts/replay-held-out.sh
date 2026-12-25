#!/usr/bin/env bash
# Held-out replay with writes on a fresh environment, then the score, with the release binary.
#   scripts/replay-held-out.sh [out-dir]
# FUTAGO_CONFIG picks the app (futago.toml by default); koel also needs
# FUTAGO_ENV_LEGACY_IMAGE=futago-koel. Writes env.log, replay.log and score.log to out-dir
# (.futago/replays/<time> by default) and takes the environment down at the end. $0: no LLM call.

set -uo pipefail

REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$REPO_ROOT" || exit 1
OUT=${1:-.futago/replays/$(date +%Y%m%d-%H%M%S)}
mkdir -p "$OUT" || exit 1
export LC_ALL=C
# Non-interactive shells may not have rustup's bin on PATH; futago port looks there too.
command -v cargo >/dev/null 2>&1 || export PATH=${CARGO_HOME:-$HOME/.cargo}/bin:$PATH

cargo build --release -q -p futago-cli || exit 1
FUTAGO=./target/release/futago
$FUTAGO env down > "$OUT/env.log" 2>&1
if ! $FUTAGO env up >> "$OUT/env.log" 2>&1; then
    tail -n 20 "$OUT/env.log" >&2
    exit 1
fi
$FUTAGO replay --split held-out --allow-writes > "$OUT/replay.log" 2>&1
replay_rc=$?
$FUTAGO score > "$OUT/score.log" 2>&1
score_rc=$?
$FUTAGO env down >> "$OUT/env.log" 2>&1

echo "replay (exit $replay_rc): $OUT/replay.log"
tail -n 5 "$OUT/replay.log"
echo "score (exit $score_rc): $OUT/score.log"
[[ $replay_rc -eq 0 && $score_rc -eq 0 ]]
