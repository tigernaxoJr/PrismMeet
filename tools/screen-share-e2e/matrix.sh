#!/usr/bin/env bash
# 3 repetitions x {static, scroll, motion} x {native, system}; path order alternates per repetition.
EXE="$1"; SECS="${2:-60}"; WARM="${3:-10}"
cd "$(dirname "$0")"
for rep in 1 2 3; do
  for content in static scroll motion; do
    if [ $((rep % 2)) -eq 1 ]; then order="native system"; else order="system native"; fi
    for p in $order; do
      echo "rep=$rep content=$content path=$p $(date +%T)"
      timeout 600 node bench.mjs "$EXE" "$p" "$content" "$SECS" "$WARM" > /dev/null 2>&1
      sleep 5
    done
  done
done
echo done
