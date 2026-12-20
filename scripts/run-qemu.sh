#!/usr/bin/env bash
# Boot the built image in QEMU, headless, and capture everything the machine writes to the
# serial port. Usage: scripts/run-qemu.sh <log-file> [extra qemu arguments...]
#
# The machine is a Q35 with UEFI firmware, one disk holding the boot files, and a second
# disk that is the operating system's own storage. No display: the serial port is the only
# channel, which keeps the output identical from run to run.

set -uo pipefail
cd "$(dirname "$0")/.."
. scripts/env.sh

log=$1
shift || true

build=${BUILD_DIR:-build}
vars=$build/OVMF_VARS.fd
cp -f "$OVMF_VARS" "$vars"
: >"$log"

# -no-reboot: a triple fault must end the run, not restart the machine forever.
# -monitor none and -display none: nothing may depend on a human or a graphics console.
extra=()
if [ -n "${QEMU_DATA_DIR:-}" ]; then
    extra+=(-L "$QEMU_DATA_DIR")
fi

timeout -k 5 "${BOOT_TIMEOUT:-25}" "$QEMU" \
    -machine q35 \
    -accel tcg \
    "${extra[@]}" \
    -cpu qemu64 \
    -m "${MEMORY:-512M}" \
    -smp "${CPUS:-1}" \
    -display none \
    -monitor none \
    -no-reboot \
    -serial "file:$log" \
    -drive if=pflash,format=raw,readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format=raw,file="$vars" \
    -drive if=none,id=bootdisk,format=raw,file="fat:rw:$build/esp" \
    -device virtio-blk-pci,drive=bootdisk \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    "$@" \
    >"$log.qemu" 2>&1
status=$?
# The guest ends a run by writing to the debug-exit port: the emulator exits with
# (code << 1) | 1. Code 0x10 is "finished, all good" and 0x11/0x12 are failures the guest
# reported itself. Status 124 means the harness had to kill a machine that never finished,
# which is a failure of the boot, not of the harness. The status is recorded next to the log
# so the caller can tell these apart.
printf '%s\n' "$status" >"$log.status"
case "$status" in
    0 | 33 | 124) ;;
    *)
        printf 'run-qemu.sh: qemu exited with status %s\n' "$status" >&2
        head -20 "$log.qemu" >&2
        ;;
esac
exit 0
