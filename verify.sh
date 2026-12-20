#!/usr/bin/env bash
# FerrumOS verification.
#
# This is the only thing that may be trusted about the state of this project: it builds
# everything from source and checks the claims in PROGRESS.md by running the machine. It
# needs nothing but rustup, QEMU and OVMF, and it says exactly what is missing if one of
# them is absent.

set -uo pipefail
cd "$(dirname "$0")"
. scripts/env.sh

BUILD_DIR=build
export BUILD_DIR
BOOTS=${BOOTS:-1}

rm -rf "$BUILD_DIR"
mkdir -p "$BUILD_DIR/esp/EFI/BOOT"

passed=0
failed=0

ok() {
    printf 'verify.sh: PASS  %s\n' "$1"
    passed=$((passed + 1))
}

bad() {
    printf 'verify.sh: FAIL  %s\n' "$1"
    failed=$((failed + 1))
}

echo "== FerrumOS verification"
echo "-- toolchain: $(cargo --version 2>/dev/null || echo unknown), rustc $(rustc --version 2>/dev/null | cut -d' ' -f2)"
echo "-- qemu:      $QEMU"
echo "-- firmware:  $OVMF_CODE"

# --- 1. everything builds -------------------------------------------------------------
echo
echo "== build"
if cargo build --release --target x86_64-unknown-uefi -p ferrumos-boot; then
    ok "the UEFI loader builds"
else
    bad "the UEFI loader does not build"
fi

cp -f target/x86_64-unknown-uefi/release/BOOTX64.efi "$BUILD_DIR/esp/EFI/BOOT/BOOTX64.EFI"

# --- 2. the firmware reaches our loader ----------------------------------------------
echo
echo "== boot (UEFI entry)"
scripts/run-qemu.sh "$BUILD_DIR/boot-1.log"

if grep -q "FerrumOS loader: UEFI entry reached" "$BUILD_DIR/boot-1.log"; then
    ok "the firmware starts our loader (marker found on the serial port)"
else
    bad "the firmware never reached our loader"
    echo "---- serial output ----"
    cat "$BUILD_DIR/boot-1.log"
    echo "-----------------------"
fi

if grep -q "FerrumOS loader: stage 1 ok" "$BUILD_DIR/boot-1.log"; then
    ok "the loader reaches its end of stage 1"
else
    bad "the loader did not reach the end of stage 1"
fi

# --- 3. boots are deterministic -------------------------------------------------------
if [ "$BOOTS" -gt 1 ]; then
    echo
    echo "== determinism ($BOOTS boots)"
    same=1
    for i in $(seq 2 "$BOOTS"); do
        scripts/run-qemu.sh "$BUILD_DIR/boot-$i.log"
        if ! cmp -s "$BUILD_DIR/boot-1.log" "$BUILD_DIR/boot-$i.log"; then
            same=0
            bad "boot $i differs from boot 1"
            diff -u "$BUILD_DIR/boot-1.log" "$BUILD_DIR/boot-$i.log" | head -40
        fi
    done
    if [ "$same" -eq 1 ]; then
        ok "$BOOTS boots produced identical output"
    fi
fi

# --- summary --------------------------------------------------------------------------
echo
echo "== summary: $passed passed, $failed failed"
if [ "$failed" -ne 0 ]; then
    exit 1
fi
exit 0
