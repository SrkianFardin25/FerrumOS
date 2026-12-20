# FerrumOS progress

> **Paused.** This project is paused by the owner's decision on 2026-12-20, with no further work
> scheduled. Next step when it resumes: the exception return path. The kernel still runs on the
> code selector the firmware gave it (0x38), which is not an entry in our own GDT, so an `iretq`
> back to it cannot load a valid descriptor; reload CS to our own selector and retest a handler
> that resumes the interrupted code.

Status of the real work, kept honest: a line is only here once a script in this repository
proves it. Anything not yet proven says so.

Last updated: 2026-12-20 (cycle 4).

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
  20 consecutive boots produce identical output (the harness compares only what our own
  code prints, and the guest's exit status is checked, not assumed). That is the number CI
  runs on `main`; a pull request gets 2 so the review loop stays quick.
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

- Fault reporting: a fault no longer goes through the formatting path. Faults are written with
  direct serial writes only (no formatting, no allocation, no locks), because printing through
  the ordinary path from inside a fault handler was itself faulting. The handler prints the
  vector, its name, the error code and the instruction pointer.

### In progress

- The return path from an exception handler. A breakpoint is delivered, the handler runs and
  prints, but the `iretq` lands back on the `int3` instead of the instruction after it, so the
  frame is not yet being restored exactly. Interrupts are masked and nothing in the boot path
  depends on this. The stubs themselves are no longer a suspect: `scripts/check-idt.sh`
  disassembles the built kernel and confirms each of the 32 stubs pushes its own vector number
  and joins the common path, and `verify.sh` runs it on every build.

### Not started
- Disk driver (virtio-blk), read-only filesystem, ELF64 loader, ring 3 entry, system calls.
- User mode and the Linux-binary proof itself: a static test binary built in this repo, run on host Linux
  and inside FerrumOS, outputs diffed.
- The 20-boot determinism check over the full kernel run.
- Measurement baseline: boot time and syscall latency, so "better than Linux" is a number.

### Known limits of what is proven now

The kernel that runs today sets up its own descriptor tables, page tables and heap and then
stops. Its exception path is half working (see above): faults are reported, but returning from a
handler is not yet correct, so a fault that a handler continues from is still a fault. The kernel still runs on the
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

CI runs the same script from a fresh clone on a GitHub runner for every push to `main` and
every pull request: `.github/workflows/verify.yml`. That log is the proof nobody has to take
this machine's word for.
