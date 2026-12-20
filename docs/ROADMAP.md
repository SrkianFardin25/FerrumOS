# FerrumOS Roadmap

FerrumOS is "Linux 2": a Linux-like operating system converted to Rust,
part by part. Each part is converted, verified, committed and pushed
before the next part starts. Nothing unverified is pushed.

## Milestones

1. **Setup + boot kernel** - UEFI boot, banner on console and serial,
   verified in QEMU.
2. **Keyboard + timer** - interrupt handling.
3. **Memory** - paging and heap allocation.
4. **Scheduler** - multiple tasks running together.
5. **Syscalls + user program** - a program running on top of the kernel.
6. **Filesystem + disk** - files saved and read back.
7. **Shell + tools** - terminal and commands in Rust.
8. **Network** - TCP/IP stack.
9. **Desktop + apps** - GUI and applications in Rust.

## What cannot be converted to Rust

- The first boot code and context-switch/interrupt entry need a small
  amount of assembly. The CPU does not understand Rust at power-on.
- Firmware inside hardware (GPU, WiFi) is closed vendor code. Its source
  is not available, so it cannot be converted.
- BIOS/UEFI is motherboard vendor code, not part of Linux.

Everything else is converted to Rust, one verified part at a time.
