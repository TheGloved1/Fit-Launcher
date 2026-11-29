#!/usr/bin/env bash
set -euo pipefail

output_path="${1:-$PWD/src/bindings.ts}"

FIT_LAUNCHER_EXPORT_BINDINGS=1 \
FIT_LAUNCHER_BINDINGS_PATH="$output_path" \
cargo run --manifest-path src-tauri/Cargo.toml --quiet
bun scripts/normalize-bindings.ts "$output_path"
