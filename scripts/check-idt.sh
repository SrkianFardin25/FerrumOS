#!/usr/bin/env bash
# Check the interrupt stubs in the built kernel image, mechanically.
#
# The exception path depends on one property that is easy to break and impossible to see by
# reading the source: for every vector, the stub the table points at must push that vector's
# number (and a dummy error code when the processor does not push one) before joining the
# common path. This reads the machine code, not the source: it disassembles each stub and
# fails loudly if a stub does not do what it claims.

set -uo pipefail
cd "$(dirname "$0")/.."

kernel=${1:-build/esp/EFI/BOOT/KERNEL.ELF}
if [ ! -f "$kernel" ]; then
    printf 'check-idt.sh: no kernel image at %s\n' "$kernel" >&2
    exit 2
fi

disassembly=$(objdump -d "$kernel")
if [ -z "$disassembly" ]; then
    printf 'check-idt.sh: cannot disassemble %s\n' "$kernel" >&2
    exit 2
fi

# objdump prints jump targets without leading zeros, so the symbol address is shortened the
# same way before comparing.
common=$(printf '%s\n' "$disassembly" | awk '$2=="<isr_common>:"{print $1}')
common=$(printf '%x' $((16#$common)))
if [ -z "$common" ]; then
    printf 'check-idt.sh: the kernel has no isr_common symbol\n' >&2
    exit 1
fi

# Vectors the processor pushes an error code for, so their stubs must not push a dummy.
error_vectors=" 8 10 11 12 13 14 17 21 29 30 "

fail=0
for vector in $(seq 0 31); do
    block=$(printf '%s\n' "$disassembly" | awk -v symbol="<isr$vector>:" '
        $2 == symbol { inside = 1; next }
        inside && /^[0-9a-f]+ </ { exit }
        inside { print }
    ')
    if [ -z "$block" ]; then
        printf 'check-idt.sh: FAIL  vector %s has no stub\n' "$vector" >&2
        fail=1
        continue
    fi

    pushes=$(printf '%s\n' "$block" | grep -c 'push')
    case "$error_vectors" in
    *" $vector "*) expected=1 ;;
    *) expected=2 ;;
    esac
    if [ "$pushes" -ne "$expected" ]; then
        printf 'check-idt.sh: FAIL  vector %s pushes %s values, expected %s\n' \
            "$vector" "$pushes" "$expected" >&2
        fail=1
    fi

    if ! printf '%s\n' "$block" | grep -q "push *\\\$0x$(printf '%x' "$vector")"; then
        printf 'check-idt.sh: FAIL  vector %s does not push its own number\n' "$vector" >&2
        fail=1
    fi

    if ! printf '%s\n' "$block" | grep -q "jmp *$common "; then
        printf 'check-idt.sh: FAIL  vector %s does not jump to isr_common\n' "$vector" >&2
        fail=1
    fi
done

if [ "$fail" -ne 0 ]; then
    exit 1
fi
printf 'check-idt.sh: PASS  all 32 stubs push their vector and join the common path\n'
