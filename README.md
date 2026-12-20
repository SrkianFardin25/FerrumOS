# FerrumOS

FerrumOS is "Linux 2": a Linux-like operating system kernel written in
Rust from scratch.

The goal is to convert Linux to Rust part by part. Each part is
converted, verified in QEMU, committed and pushed before the next part
starts. Nothing unverified is pushed.

## Current milestone

**Milestone 5: Syscalls + user program** (milestones 1-4 also verified)

The kernel boots on UEFI firmware, prints the FerrumOS banner, then
waits on keyboard and 100 ms timer events together in Rust. The QEMU
harness sends real keys and checks the serial log for the keys and
timer ticks before the kernel signals success.

## Build

```sh
scripts/build.sh
```

## Verify boot in QEMU

```sh
scripts/run-qemu.sh
```

The script boots the kernel with OVMF firmware, checks the serial log
for the boot banner, and fails unless the kernel signals success.

## Roadmap

See [docs/ROADMAP.md](docs/ROADMAP.md).
