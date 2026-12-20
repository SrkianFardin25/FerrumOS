#!/bin/sh
# Build the FerrumOS kernel image (UEFI executable).
set -eu
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release
echo "Built: target/x86_64-unknown-uefi/release/ferrumos.efi"
