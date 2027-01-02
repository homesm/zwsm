#!/bin/sh
# Builds the module HomeSM ships from the checkout of a subsystem (zeesm, zwsm, mtsm, thsm or
# tssm). It is part of the folder homesm-kit/ there (HomeSM's tools/module-kit.mjs puts it there)
# and builds the checkout it lies in. Run on the host (Git Bash or a Linux shell), after
# build-image.sh beside it:
#   sh homesm-kit/packaging/module.sh <folder> [<target> ...]
# The folder gets a program for each target, or for every machine module-targets.sh names;
# <name>.licences, the licence texts of its libraries, the same whatever is built; SHA256SUMS; and
# SOURCE, which says what was built. HomeSM's packages take them from HomeSM's out/<name>/.
#
#   MODULE_VERSION   the number of the release; else the version in Cargo.toml
#   MODULE_PROFILE   the Cargo profile; packages people install take `module`, the default
#   MODULE_CACHE     the Docker volume with the build's cache; else <name>-target-module
#
# A subsystem whose module is more than its feature `homesm-module`, or holds data made from other
# projects' files, says so in tools/module.conf, which is read here:
#   MODULE_FEATURES  the features, separated by commas
#   MODULE_ALSO      a line for each text: "<name>, <licence>=<file>" (licences.py, --also)
set -eu
tools=$(cd "$(dirname "$0")" && pwd)
. "$tools/module-targets.sh"
if [ $# -eq 0 ]; then
    echo "module.sh: name the folder the programs go to" >&2
    exit 2
fi
mkdir -p "$1"
out=$(cd "$1" && pwd -W 2>/dev/null || pwd)
shift
src=$(cd "$tools/../.." && pwd -W 2>/dev/null || pwd)
name=$(sed -n 's/^name = "\(.*\)"/\1/p' "$src/Cargo.toml" | head -n 1)
profile="${MODULE_PROFILE:-module}"
MODULE_FEATURES=homesm-module
MODULE_ALSO=""
[ ! -f "$src/tools/module.conf" ] || . "$src/tools/module.conf"

builder() {
    MSYS_NO_PATHCONV=1 docker run --rm --label "$name.ephemeral=1" \
        -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-24}" -e MODULE_VERSION="${MODULE_VERSION:-}" \
        -v "$src:/src" -v "$out:/out" -v "${MODULE_CACHE:-$name-target-module}:/target" \
        -v homesm-cargo-registry:/usr/local/cargo/registry homesm-build:4 "$@"
}

# An earlier build's programs and records go first: what is there afterwards is this build's alone.
rm -f "$out/$name".* "$out/SHA256SUMS" "$out/SOURCE"
[ $# -gt 0 ] || set -- $MODULE_TARGETS
for target in "$@"; do
    echo "== $name module for $target from $src"
    program=$(module_program "$name" "$target")
    builder $(module_cargo "$target") --locked --profile "$profile" --target "$target" \
        --no-default-features --features "$MODULE_FEATURES" --bin "$name" --target-dir /target
    module_tidy "$src"
    builder cp "/target/$target/$profile/$(module_bin "$name" "$target")" "/out/$program"
done

set --
while IFS= read -r text; do
    [ -z "$text" ] || set -- "$@" --also "$text"
done <<END
$MODULE_ALSO
END
builder python3 -B homesm-kit/packaging/licences.py collect --title "$name" --package "$name" \
    --targets "$MODULE_TARGETS" --no-default-features --features "$MODULE_FEATURES" "$@" --out "/out/$name.licences"
(cd "$out" && sha256sum "$name".* > SHA256SUMS)
{ git -C "$src" log -1 --format="$name %H %cs %s"; echo "profile $profile"; } > "$out/SOURCE"
ls -l "$out"
