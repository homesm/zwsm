#!/bin/sh
# Runs a command inside the builder image (Rust 1.99.1, musl and Windows targets, zig, Node),
# which `sh homesm-kit/packaging/build-image.sh` makes once, with this repository at /src/zwsm.
# The target directory lives in the Docker volume `zwsm-target` (or ZWSM_TARGET), the cargo
# registry in the volume HomeSM's builds use.
# Usage: tools/cargo.sh <command> [arguments], e.g. tools/cargo.sh cargo test --workspace
set -eu
here=$(cd "$(dirname "$0")/.." && pwd -W 2>/dev/null || pwd)
cache="${ZWSM_TARGET:-zwsm-target}"
tty=""
[ -t 0 ] && tty="-it"
MSYS_NO_PATHCONV=1 exec docker run --rm $tty --label zwsm.ephemeral=1 \
  -v "$here:/src/zwsm" \
  -v homesm-cargo-registry:/usr/local/cargo/registry \
  -v "$cache:/target" \
  -v zwsm-ui-modules:/src/zwsm/ui/node_modules \
  -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-12}" \
  -e CARGO_TARGET_DIR=/target \
  -w /src/zwsm \
  homesm-build:4 "$@"
