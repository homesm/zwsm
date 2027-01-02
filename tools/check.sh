#!/bin/sh
# The check every change must pass, run inside the builder image:
#   sh tools/cargo.sh sh tools/check.sh
set -eu
echo "== format"
cargo fmt --all -- --check
echo "== clippy"
cargo clippy --workspace --all-targets --locked --features homesm-module -- -D warnings
echo "== tests"
# A test that hangs ends the check instead of holding it for hours.
timeout 3600 cargo test --workspace --locked --features homesm-module -q
echo "== UI"
(cd ui && npm ci --no-audit --no-fund && npm run build)
echo "check passed"
