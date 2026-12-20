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
# How many consecutive boots must produce identical output. The default is the number the
# project commits to; CI runs 20 on main and 2 on pull requests.
BOOTS=${BOOTS:-20}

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
if scripts/build.sh; then
    ok "the loader and the kernel build from source"
else
    bad "the build failed"
    echo "== summary: $passed passed, $failed failed"
    exit 1
fi

# --- 1b. the interrupt stubs are what the table expects -------------------------------
echo
echo "== interrupt stubs"
if scripts/check-idt.sh "$BUILD_DIR/esp/EFI/BOOT/KERNEL.ELF"; then
    ok "every interrupt stub pushes its own vector and joins the common path"
else
    bad "an interrupt stub does not match what the table expects"
fi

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

if grep -q "FerrumOS loader: kernel image .* bytes read from the boot disk" "$BUILD_DIR/boot-1.log"; then
    ok "the loader reads the kernel image from the boot disk"
else
    bad "the loader did not read the kernel image from the boot disk"
fi

if grep -q "FerrumOS kernel: entered" "$BUILD_DIR/boot-1.log"; then
    ok "the kernel runs: the loader handed it the machine"
else
    bad "the kernel never ran"
    echo "---- serial output ----"
    cat "$BUILD_DIR/boot-1.log"
    echo "-----------------------"
fi

if [ "$(cat "$BUILD_DIR/boot-1.log.status" 2>/dev/null)" = "33" ]; then
    ok "the run ended the way the kernel meant it to (clean exit from the guest)"
else
    bad "the run did not end cleanly (status $(cat "$BUILD_DIR/boot-1.log.status" 2>/dev/null))"
fi

if grep -q "FerrumOS kernel: own page tables in use" "$BUILD_DIR/boot-1.log"; then
    ok "the kernel builds and loads its own page tables"
else
    bad "the kernel did not get to its own page tables"
fi

if grep -q "FerrumOS kernel: heap check: vec 1000 items (sum 1498500)" "$BUILD_DIR/boot-1.log"; then
    ok "the heap allocates, frees and reuses memory (values checked, not just a pointer)"
else
    bad "the heap check did not pass"
fi

if grep -q "FerrumOS kernel: stage 3 ok" "$BUILD_DIR/boot-1.log"; then
    ok "the kernel finishes its startup"
else
    bad "the kernel did not finish its startup"
    echo "---- serial output ----"
    cat "$BUILD_DIR/boot-1.log"
    echo "-----------------------"
fi

# --- 3. boots are deterministic -------------------------------------------------------
if [ "$BOOTS" -gt 1 ]; then
    echo
    echo "== determinism ($BOOTS boots)"
    same=1
    # Only what our own code prints is compared: the firmware's messages before our first
    # marker are not ours to keep stable.
    ours() { awk '/FerrumOS loader: UEFI entry reached/,0' "$1"; }
    ours "$BUILD_DIR/boot-1.log" >"$BUILD_DIR/boot-1.ours"
    for i in $(seq 2 "$BOOTS"); do
        scripts/run-qemu.sh "$BUILD_DIR/boot-$i.log"
        ours "$BUILD_DIR/boot-$i.log" >"$BUILD_DIR/boot-$i.ours"
        if ! cmp -s "$BUILD_DIR/boot-1.ours" "$BUILD_DIR/boot-$i.ours"; then
            same=0
            bad "boot $i differs from boot 1"
            diff -u "$BUILD_DIR/boot-1.ours" "$BUILD_DIR/boot-$i.ours" | head -40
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
