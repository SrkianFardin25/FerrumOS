#!/bin/sh
# Boot FerrumOS in QEMU with UEFI firmware and verify the boot banner.
#
# The kernel writes its boot log to the serial port and signals QEMU's
# isa-debug-exit device with code 0x10 on success. QEMU then exits with
# status (0x10 << 1) | 1 = 33. Any other result is a failure.
set -eu
cd "$(dirname "$0")/.."

EFI_IMAGE="target/x86_64-unknown-uefi/release/ferrumos.efi"
OVMF_CODE="${OVMF_CODE:-/usr/share/OVMF/OVMF_CODE_4M.fd}"
OVMF_VARS="${OVMF_VARS:-/usr/share/OVMF/OVMF_VARS_4M.fd}"
ESP_DIR="target/esp"
SERIAL_LOG="target/serial.log"

if [ ! -f "$EFI_IMAGE" ]; then
    echo "Kernel image not found. Run scripts/build.sh first." >&2
    exit 1
fi
if [ ! -f "$OVMF_CODE" ]; then
    echo "OVMF firmware not found at $OVMF_CODE" >&2
    exit 1
fi

mkdir -p "$ESP_DIR/EFI/BOOT"
cp "$EFI_IMAGE" "$ESP_DIR/EFI/BOOT/BOOTX64.EFI"
cp "$OVMF_VARS" target/OVMF_VARS.fd

set +e
timeout 30 qemu-system-x86_64 \
    -machine q35 \
    -m 256M \
    -drive "if=pflash,format=raw,readonly=on,file=$OVMF_CODE" \
    -drive "if=pflash,format=raw,file=target/OVMF_VARS.fd" \
    -drive "format=raw,file=fat:rw:$ESP_DIR" \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -serial "file:$SERIAL_LOG" \
    -display none
QEMU_STATUS=$?
set -e

echo "--- Serial log ---"
cat "$SERIAL_LOG"
echo "------------------"
echo "QEMU exit status: $QEMU_STATUS"

if [ "$QEMU_STATUS" -ne 33 ]; then
    echo "FAIL: kernel did not signal successful boot" >&2
    exit 1
fi
grep -q "milestone 1 verified" "$SERIAL_LOG" || {
    echo "FAIL: boot banner not found in serial log" >&2
    exit 1
}
echo "PASS: FerrumOS booted and printed its banner"
