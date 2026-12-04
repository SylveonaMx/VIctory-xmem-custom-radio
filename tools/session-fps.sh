#!/bin/bash
# Summarise in-world frame statistics from a VIctory run log.
# Usage: tools/session-fps.sh [LOG] [MIN_DRAWS]
# The stats: frame lines are 5 s averages. Menus and loading are left out by
# the draws threshold; use 0 to include every sample.
set -euo pipefail
root=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)
log=${1:-$root/local/run/last.log}
min=${2:-2000}
if [ ! -f "$log" ]; then
  echo "no log: $log" >&2
  exit 1
fi
sed -r 's/\x1B\[[0-9;]*[mK]//g' "$log" | awk -v min="$min" '
/stats: frame/ {
  fps = ms = prep = copy = draws = 0
  for (i = 1; i <= NF; i++) {
    split($i, kv, "=")
    if (kv[1] == "fps") fps = kv[2] + 0
    else if (kv[1] == "frame_ms") ms = kv[2] + 0
    else if (kv[1] == "preparing_ms") prep = kv[2] + 0
    else if (kv[1] == "copy_ms") copy = kv[2] + 0
    else if (kv[1] == "draws") draws = kv[2] + 0
  }
  if (draws < min) next
  n++
  sum_fps += fps
  sum_ms += ms
  sum_prep += prep
  sum_copy += copy
  values[n] = fps
  if (n == 1 || fps < low) low = fps
  if (fps > high) high = fps
}
END {
  if (!n) {
    print "no samples with draws >= " min > "/dev/stderr"
    exit 1
  }
  for (i = 1; i <= n; i++)
    for (j = i + 1; j <= n; j++)
      if (values[j] < values[i]) {
        t = values[i]; values[i] = values[j]; values[j] = t
      }
  median = (n % 2) ? values[(n + 1) / 2] : (values[n / 2] + values[n / 2 + 1]) / 2
  printf "samples=%d avg_fps=%.1f median_fps=%.1f avg_frame_ms=%.1f min_fps=%.1f max_fps=%.1f avg_preparing_ms=%.1f avg_copy_ms=%.1f\n", \
    n, sum_fps / n, median, sum_ms / n, low, high, sum_prep / n, sum_copy / n
}'
