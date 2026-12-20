#!/usr/bin/env bash
# The task runner for this repository: one short word per job, no dependencies.
#
#   ./x build    build the loader and the kernel, and lay out the boot disk
#   ./x test     build everything and prove it by booting the machine (verify.sh)
#   ./x run      boot the machine in QEMU with the serial port on this terminal
#   ./x fmt      format every crate (./x fmt --check to only check)
#   ./x clippy   lint every crate for both targets, warnings are errors
#
# Anything else the build needs is resolved by scripts/env.sh, which names what is missing.

set -euo pipefail
cd "$(dirname "$0")"

export PATH="$HOME/.cargo/bin:$PATH"

usage() {
    sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
}

case "${1:-}" in
build)
    ./scripts/build.sh
    ;;
test)
    ./verify.sh
    ;;
run)
    . scripts/env.sh
    ./scripts/build.sh
    printf 'Booting FerrumOS. The serial console is this terminal; Ctrl-A then X quits QEMU.\n'
    exec "$QEMU" \
        -machine q35 \
        -accel tcg \
        ${QEMU_DATA_DIR:+-L "$QEMU_DATA_DIR"} \
        -cpu qemu64 \
        -m 512M \
        -display none \
        -serial mon:stdio \
        -no-reboot \
        -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
        -drive if=pflash,format=raw,file="build/OVMF_VARS.fd" \
        -drive if=none,id=bootdisk,format=raw,file="fat:rw:build/esp" \
        -device virtio-blk-pci,drive=bootdisk
    ;;
fmt)
    if [ "${2:-}" = "--check" ]; then
        cargo fmt --all -- --check
    else
        cargo fmt --all
    fi
    ;;
clippy)
    cargo clippy --release --target x86_64-unknown-uefi -p ferrumos-boot -- -D warnings
    cargo clippy --release --target x86_64-unknown-none -p ferrumos-kernel -- -D warnings
    ;;
*)
    usage
    ;;
esac
