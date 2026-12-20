# FerrumOS progress

Status of the real work, kept honest: a line is only here once a script in this repository
proves it. Anything not yet proven says so.

Last updated: 2026-12-20 (cycle 3).

Commits are authored and committed by the repository owner, `Shaikh Fardin
<152140625+SrkianFardin25@users.noreply.github.com>`.

## Milestone M1: prove the machine runs our own code

Goal: `./verify.sh` from a fresh clone builds the kernel, boots it headless in QEMU, the
kernel loads a statically linked x86_64 Linux ELF from a disk image (not from the kernel
image), runs it in ring 3, and its output diffs clean against the same binary run on host
Linux, with 20 consecutive boots producing identical output.

### Done and proven

- Repository rules written down (`AGENTS.md`), including the two things that are off
  limits: the parked `pre-cleanup-2026-12-20` tag and the other agent's branch.
- Build from source with nothing but rustup: the UEFI loader builds for
  `x86_64-unknown-uefi` (toolchain and targets pinned in `rust-toolchain.toml`).
- Firmware entry: OVMF loads `\EFI\BOOT\BOOTX64.EFI` from the boot disk and our code runs.
  Proven by `verify.sh`, which boots the machine headless and finds our marker on the
  serial port.
- Our own console: the loader programs COM1 itself and writes to it directly, so output
  does not depend on the firmware's console.
- Deterministic harness: the machine runs with no display and no monitor, and a finished
  run exits through the emulator's debug-exit port instead of being killed by a timeout.
  Five consecutive boots produce identical output (the harness compares only what our own
  code prints, and the guest's exit status is checked, not assumed).
- Kernel handoff: the loader finds the kernel on the boot disk through the firmware's file
  system, reads it, places its segments at the link address, builds the handoff structure
  from the firmware's memory map, leaves boot services and jumps into the kernel with the
  structure in the first argument register.
- Kernel entry: the kernel starts on its own stack, checks the handoff magic, and reports
  its own image size and the machine's usable memory. Proven by `verify.sh`.

- Kernel CPU setup: own GDT (kernel and ring-3 segments) and task state segment loaded, own
  interrupt descriptor table loaded with a stub per vector, physical frame allocator built
  from the memory map, own page tables built and loaded (identity map of the first 4 GiB plus
  a higher-half heap region), and a working heap allocator: allocation, free, splitting and
  merging, proven by allocating a thousand values, checking their sum, freeing them and
  allocating again.

### In progress

- The exception handlers: the table and the stubs exist and a breakpoint is delivered to our
  handler, but the return path faults (general protection) before the handler's message
  appears. Interrupts are masked and the boot path does not depend on this yet.

### Not started
- Disk driver (virtio-blk), read-only filesystem, ELF64 loader, ring 3 entry, system calls.
- User mode and the Linux-binary proof itself: a static test binary built in this repo, run on host Linux
  and inside FerrumOS, outputs diffed.
- The 20-boot determinism check over the full kernel run.
- Measurement baseline: boot time and syscall latency, so "better than Linux" is a number.

### Known limits of what is proven now

The kernel that runs today sets up its own descriptor tables, page tables and heap and then
stops. Its exception path is known broken (see above): a breakpoint is delivered but the
handler never reports back, so no fault can be diagnosed yet. The kernel still runs on the
firmware's ring-0 code segment: our own code selector is not loaded until the kernel first
enters ring 3. There are no device drivers, no filesystem and no user mode: no Linux binary
has run yet, and the disk the OS will use does not exist. The
`isa-debug-exit` port used to end a test run is QEMU test scaffolding, not part of the OS.
The firmware's memory map changes between boots, so the kernel reports memory totals rather
than region counts; nothing about the boot output is allowed to depend on it.

## Dependencies

None. No third-party crates are used anywhere in this repository.

Build and test dependencies, all resolved by `scripts/env.sh` with a clear error if
missing: rustup (toolchain from `rust-toolchain.toml`), QEMU (`qemu-system-x86_64`) and
the OVMF UEFI firmware.

## How to check this file

    ./verify.sh

It prints one PASS or FAIL line per claim above, with the evidence for each.
