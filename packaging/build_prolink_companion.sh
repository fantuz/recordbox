#!/usr/bin/env bash
# Build a standalone prolink CLI from a pinned revision.
set -euo pipefail
version=0.8.3
revision=5bf59ade020f21931417005f2152b6fe65542e6e
url=https://github.com/fantuz/prolink.git
toolchain=1.100.0
if [[ $# == 1 && "$1" == --print-revision ]]; then
  printf '%s\n' "$revision"
  exit
fi
windows=false
if [[ "${1:-}" == --windows-wired ]]; then
  windows=true
  shift
fi
if [[ $# != 1 || -e "$1" || -L "$1" ]]; then
  echo "Usage: $0 [--windows-wired] NEW_OUTPUT_DIRECTORY" >&2
  exit 2
fi
output="$(cd -- "$(dirname -- "$1")" && pwd -P)/$(basename -- "$1")"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
git init -q "$tmp/git"
git -C "$tmp/git" fetch --quiet --no-tags --depth=1 "$url" "$revision"
test "$(git -C "$tmp/git" rev-parse FETCH_HEAD)" = "$revision"
test "$(git -C "$tmp/git" show "$revision:VERSION")" = "$version"
source="$tmp/prolink-source"
mkdir "$source"
binary=prolink
build=(--bin prolink)
if $windows; then
  binary=prolink-offline.exe
  build=(--no-default-features --bin prolink-offline)
fi
# Hardware captures and example database are not build inputs or needed for
# the synthetic plain-stick test. Do not redistribute that media/catalog.
git -C "$tmp/git" archive "$revision" -- . ':(exclude)captures' \
  ':(exclude)emu-captures' ':(exclude)deckA-usb.pdb' \
  ':(exclude)testdata/*.pdb' | tar -xf - -C "$source"
(
  cd "$source"
  export CARGO_TARGET_DIR="$source/target"
  if $windows; then
    export CARGO_TARGET_DIR="$(cygpath -m "$CARGO_TARGET_DIR")"
  fi
  mkdir -p .cargo
  # A movable source bundle: Cargo's generated config points to relative vendor/.
  cargo +"$toolchain" vendor --locked --versioned-dirs vendor > .cargo/config.toml
  cargo +"$toolchain" build --locked --offline --release -p prolink-cli "${build[@]}"
  if $windows; then
    cargo +"$toolchain" build --locked --offline --release -p prolink-cli --bin prolink
    cargo +"$toolchain" test --locked --offline -p prolink-win-net
    cargo +"$toolchain" test --locked --offline -p prolink-cli --no-default-features --test offline
    target/release/"$binary" pcap --help
    target/release/"$binary" doctor --help
  else
    cargo +"$toolchain" test --locked --offline -p prolink --test loopback \
      a_plain_stick_is_browsed_and_read_the_way_a_cdj_reads_one -- --exact | tee "$tmp/loopback.log"
    grep -F '1 passed; 0 failed' "$tmp/loopback.log"
    target/release/prolink serve --help | grep -F -- --usb
    target/release/prolink doctor --help
  fi
  target/release/prolink link-export --help | grep -F -- --stop-on-stdin-eof
)
# No binary, Cargo target cache, captures from test runs or Git metadata in source.
mkdir -p "$output"
install -m 0755 "$source/target/release/$binary" "$output/$binary"
if $windows; then
  install -m 0755 "$source/target/release/prolink.exe" "$output/prolink.exe"
fi
install -m 0644 "$source/LICENSE" "$output/COPYING"
tar -czf "$output/prolink-source.tar.gz" --exclude=prolink-source/target -C "$tmp" prolink-source
cat > "$output/README.txt" <<EOF
prolink CLI by usr-ein and contributors (standalone, GPL-3.0-only)
Version: $version
Source revision: $revision
Source fork: https://github.com/fantuz/prolink
Original upstream: https://github.com/usr-ein/prolink
This binary is not linked to Recordbox and is never started automatically.
For the experimental RX3 computer source use Recordbox's PRO DJ LINK panel.
It supervises the USB MIDI activation separately from the network helper.
Test only on a dedicated USB connection with a disposable classic export.
See COPYING and the licenses/notices in the corresponding source archive,
including vendored dependencies. To rebuild after extraction:
  cd prolink-source
  cargo +$toolchain build --locked --offline --release -p prolink-cli ${build[*]}
EOF
if $windows; then
  cat >> "$output/README.txt" <<'EOF'

Windows: prolink.exe interfaces lists eligible wired adapters. Use an explicit
--interface for passive devices or serve --usb on an isolated Ethernet LAN.
Use prolink-offline.exe for local pcap, tracks and doctor. To build the wired
CLI from the same corresponding source: cargo build --locked --offline
--release -p prolink-cli --bin prolink (use the pinned toolchain above).
EOF
else
  cat >> "$output/README.txt" <<'EOF'

Start with ./prolink serve --help. Serve only a disposable approved export on
an isolated wired DJ LAN. Serve advertises a virtual player's USB/SD media,
not a computer Link Export source. No physical CDJ was tested for this build.
EOF
fi
