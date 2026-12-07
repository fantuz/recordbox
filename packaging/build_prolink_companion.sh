#!/usr/bin/env bash
# Build an unmodified, separately distributed prolink-cli from a pinned revision.
set -euo pipefail
revision=ae895adc0a97fe2c791ed3bec0d5bcfd446b3fed
url=https://github.com/usr-ein/prolink.git
toolchain=1.100.0
if [[ $# == 1 && "$1" == --print-revision ]]; then
  printf '%s\n' "$revision"
  exit
fi
if [[ $# != 1 || -e "$1" || -L "$1" ]]; then
  echo "Usage: $0 NEW_OUTPUT_DIRECTORY" >&2
  exit 2
fi
output=$(realpath -m -- "$1")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
git init -q "$tmp/git"
git -C "$tmp/git" fetch --quiet --no-tags --depth=1 "$url" "$revision"
test "$(git -C "$tmp/git" rev-parse FETCH_HEAD)" = "$revision"
source="$tmp/prolink-source"
mkdir "$source"
# Hardware captures and example database are not build inputs or needed for
# the synthetic plain-stick test. Do not redistribute that media/catalog.
git -C "$tmp/git" archive "$revision" -- . ':(exclude)captures' \
  ':(exclude)emu-captures' ':(exclude)deckA-usb.pdb' \
  ':(exclude)testdata/*.pdb' | tar -xf - -C "$source"
(
  cd "$source"
  export CARGO_TARGET_DIR="$source/target"
  mkdir -p .cargo
  # A movable source bundle: Cargo's generated config points to relative vendor/.
  cargo +"$toolchain" vendor --locked --versioned-dirs vendor > .cargo/config.toml
  cargo +"$toolchain" build --locked --offline --release -p prolink-cli
  cargo +"$toolchain" test --locked --offline -p prolink --test loopback \
    a_plain_stick_is_browsed_and_read_the_way_a_cdj_reads_one -- --exact | tee "$tmp/loopback.log"
  grep -F '1 passed; 0 failed' "$tmp/loopback.log"
  target/release/prolink serve --help | grep -F -- --usb
)
# No binary, Cargo target cache, captures from test runs or Git metadata in source.
mkdir -p "$output"
install -m 0755 "$source/target/release/prolink" "$output/prolink"
install -m 0644 "$source/LICENSE" "$output/COPYING"
tar -czf "$output/prolink-source.tar.gz" --exclude=prolink-source/target -C "$tmp" prolink-source
cat > "$output/README.txt" <<EOF
prolink CLI by usr-ein and contributors (standalone, GPL-3.0-only)
Source revision: $revision
Upstream: https://github.com/usr-ein/prolink
This binary is not linked to Recordbox and is never launched by Recordbox.
See COPYING and the licenses/notices in the corresponding source archive,
including vendored dependencies. To rebuild after extraction:
  cd prolink-source
  cargo +$toolchain build --locked --offline --release -p prolink-cli

Start with ./prolink serve --help. Serve only a disposable approved export on
an isolated wired DJ LAN. Serve advertises a virtual player's USB/SD media,
not a computer Link Export source. No physical CDJ was tested for this build.
EOF
