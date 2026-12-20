#!/bin/sh
# Boot FerrumOS in QEMU and verify boot, keyboard and timer.
set -eu
cd "$(dirname "$0")/.."
exec python3 scripts/test-qemu.py
