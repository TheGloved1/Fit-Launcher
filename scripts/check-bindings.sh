#!/usr/bin/env bash
set -euo pipefail

generated_path="$(mktemp --suffix=.ts)"
trap 'rm -f "$generated_path"' EXIT

bash scripts/generate-bindings.sh "$generated_path"
if ! cmp -s "$generated_path" src/bindings.ts; then
  echo "src/bindings.ts is out of date; run bun run bindings:generate" >&2
  diff -u src/bindings.ts "$generated_path" >&2 || true
  exit 1
fi
