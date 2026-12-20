# FerrumOS progress

Status of the real work, kept honest: a line is only here once a script in this repository
proves it. Anything not yet proven says so.

Last updated: 2026-12-20 (cycle 1).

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

### In progress

- Kernel handoff: loading the kernel image off the boot disk through the firmware's file
  protocol, building the handoff structure (memory map, framebuffer, kernel entry), leaving
  boot services and jumping into the kernel.

### Not started

- Kernel proper: own GDT, IDT, exception handling, higher-half paging, physical frame
  allocator, kernel heap.
- Disk driver (virtio-blk), read-only filesystem, ELF64 loader, ring 3 entry, system calls.
- The Linux-binary proof itself: a static test binary built in this repo, run on host Linux
  and inside FerrumOS, outputs diffed.
- The 20-boot determinism check over the full kernel run.
- Measurement baseline: boot time and syscall latency, so "better than Linux" is a number.

### Known limits of what is proven now

The boot path proven today stops inside the loader: the firmware starts our code and our
code prints and exits. No kernel exists yet, nothing is loaded from the disk, and no
Linux binary has run. The `isa-debug-exit` port used to end a test run is QEMU test
scaffolding, not part of the OS.

## Dependencies

None. No third-party crates are used anywhere in this repository.

Build and test dependencies, all resolved by `scripts/env.sh` with a clear error if
missing: rustup (toolchain from `rust-toolchain.toml`), QEMU (`qemu-system-x86_64`) and
the OVMF UEFI firmware.

## How to check this file

    ./verify.sh

It prints one PASS or FAIL line per claim above, with the evidence for each.
