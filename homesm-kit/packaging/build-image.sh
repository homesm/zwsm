#!/bin/sh
# Builds the builder image used by every other script. Run it once, and again
# whenever packaging/Dockerfile.build changes.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
exec docker build -t homesm-build:4 -f "$here/Dockerfile.build" "$here"
