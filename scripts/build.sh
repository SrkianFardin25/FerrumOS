#!/usr/bin/env bash
# Build everything and lay out the boot disk. verify.sh calls this; it is also what a person
# runs while working. Fails on the first error, loudly.

set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/env.sh

BUILD_DIR=${BUILD_DIR:-build}
mkdir -p "$BUILD_DIR/esp/EFI/BOOT"

echo "-- building the UEFI loader"
cargo build --release --target x86_64-unknown-uefi -p ferrumos-boot

echo "-- building the kernel"
# The kernel is linked at a fixed address, so it is built with its own linker script. The
# path is absolute because the linker runs with its own working directory.
# relocation-model=static: the kernel is linked at a fixed address and is not a PIE, so the
# image must come out as an executable the loader can place without relocating it.
cargo rustc --release --target x86_64-unknown-none -p ferrumos-kernel -- \
    -C relocation-model=static \
    -C "link-arg=-T$PWD/kernel/kernel.ld"

echo "-- assembling the boot disk"
cp -f target/x86_64-unknown-uefi/release/BOOTX64.efi "$BUILD_DIR/esp/EFI/BOOT/BOOTX64.EFI"
cp -f target/x86_64-unknown-none/release/ferrumos-kernel "$BUILD_DIR/esp/EFI/BOOT/KERNEL.ELF"
