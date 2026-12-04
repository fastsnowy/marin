#!/usr/bin/env bash
# Copies a fixture TS with one ARIB TOT per second added. START_JST is when the first video picture is shown.
set -euo pipefail
in="${1:-fixtures/sample.ts}"
out="${2:-fixtures/sample_tot.ts}"
start="${3:-2026-12-05T21:00:00.25}"
cargo run -q -p marin-ts --example inject_tot -- "$in" "$out" "$start"
