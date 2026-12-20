# FerrumOS

[![verify](https://github.com/SrkianFardin25/FerrumOS/actions/workflows/verify.yml/badge.svg)](https://github.com/SrkianFardin25/FerrumOS/actions/workflows/verify.yml)

FerrumOS is an operating system written from scratch in Rust, built to boot on UEFI hardware and
in QEMU and to run statically linked Linux binaries in ring 3. The goal is to be measured against
Linux on boot time and syscall latency, and to keep the kernel memory-safe by construction rather
than by discipline.

It is **not** a rewrite of Linux and not a Linux distribution. The Linux source is used only as a
reference for interfaces and ABI details, so that a real Linux binary runs on our kernel; no Linux
code is copied, translated or linked into this repository.

## Status

What works today, proven on every build by `./verify.sh`:

- A UEFI loader that reads the kernel image from the boot disk, builds the memory map, exits boot
  services and hands the machine to the kernel.
- The kernel's own GDT, TSS and IDT, its own page tables, and a working first-fit heap used as the
  global allocator.
- Fault reporting over the serial port with no allocation and no formatting, so a fault cannot turn
  into an unexplained triple fault.

What is not built yet: the disk driver, the filesystem, the ELF loader, user mode, system calls,
processes. No Linux binary has run yet.

Known broken: the return path out of an exception handler. A breakpoint is delivered and the
handler runs and reports, but restoring the interrupted context is not correct yet, so a handler
cannot resume what it interrupted. `PROGRESS.md` says this in the same words, and it is the current
piece of work.

`PROGRESS.md` is the honest record: what is done, what proves it, and what is only planned.

## Build, test, run

Needs `rustup` (the toolchain file pins the version), QEMU (`qemu-system-x86_64`) and OVMF
firmware. `scripts/env.sh` names anything missing and how to install it; nothing is downloaded
silently.

    git clone https://github.com/SrkianFardin25/FerrumOS
    cd FerrumOS
    ./x build      # build the loader and the kernel, and lay out the boot disk
    ./x test       # build, then prove it by booting the machine (runs ./verify.sh)
    ./x run        # boot in QEMU with the serial console on this terminal
    ./x fmt        # format; ./x fmt --check only checks
    ./x clippy     # lint both crates for both targets, warnings are errors

## What the proof is

`./verify.sh` builds everything from source in a clean tree and then checks, with QEMU and no
human in the loop:

- both crates build, and every interrupt stub pushes its own vector and joins the common path;
- the firmware starts our loader, and the loader reads the kernel image off the boot disk;
- the kernel runs, builds and loads its own page tables, allocates, frees and reuses heap memory
  with the values checked, finishes its startup, and ends the run the way it meant to;
- 20 consecutive boots produce byte-identical output.

Every check prints a PASS line with what it proves, and the script fails loudly if a dependency is
missing rather than skipping a check. CI (`.github/workflows/verify.yml`) runs the same script from
a fresh clone on every pull request and every push to `main`, with 2 boots on a pull request and 20
on `main`. A green run on the commit in question is what "done" means here.

## Rules of the project

`AGENTS.md` holds them: how a change lands, what counts as proof, the commit identity, the lint
gate, and the rule that `PROGRESS.md` never claims more than CI has shown.

## Roadmap

In order, each step proven before the next one starts:

1. **Boot and describe the machine.** Loader, kernel handoff, own descriptor tables, paging, heap,
   fault reporting. (Done.)
2. **Exception return.** Handlers that can resume the interrupted code. (In progress.)
3. **Storage.** A virtio-blk driver and a read-only filesystem, so the kernel can read a program
   from the OS's own disk.
4. **Programs.** An ELF64 loader, ring 3 entry, and the first system calls.
5. **The Linux-binary proof.** A static test binary built in this repository, run on host Linux and
   inside FerrumOS, with the two outputs diffed.
6. **Measurements.** Boot time and syscall latency against Linux, published as numbers.
7. **A usable system.** Shell, processes, signals, pipes, a writable filesystem, networking.

## Layout

    boot/       UEFI loader: firmware entry, memory map, loads the kernel from disk, hands off
    kernel/     the kernel: CPU setup, paging, heap, drivers, filesystem, ELF loader, user mode
    tests/      programs used as proof (run both in FerrumOS and on host Linux)
    tools/      host-side tools: disk image builders
    scripts/    dependency checks and QEMU runners used by verify.sh
    AGENTS.md   how this project is worked on
    PROGRESS.md what is actually done, and what proves it

## License

MIT. See `LICENSE`. Anything added to this repository has to be compatible with it.
