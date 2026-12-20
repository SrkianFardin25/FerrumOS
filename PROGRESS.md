# PROGRESS

STATUS: IN PROGRESS

## Next

- unit-009 — ExitBootServices + own IDT: FerrumOS leaves UEFI boot services and handles a breakpoint interrupt with its own interrupt table
- unit-010 — PIT timer IRQ driver: hardware timer interrupts counted by FerrumOS
- unit-011 — PS/2 keyboard IRQ driver: key presses arrive as interrupts, no UEFI input
- unit-012 — heap allocator: GlobalAlloc over a FerrumOS-managed heap
- unit-013 — paging: FerrumOS builds and loads its own page tables
- unit-014 — preemptive scheduler: timer IRQ switches tasks
- unit-015 — disk driver (virtio-blk): read and write disk sectors
- unit-016 — disk filesystem: files persist on disk across reboot
- unit-017 — NIC driver (virtio-net): real packets leave and arrive
- unit-018 — TCP stack: connection, data, close
- unit-019 — window manager + apps: movable windows, first apps
- unit-020 — Linux syscall ABI expansion: more Linux-numbered syscalls
- unit-021 — coreutils in Rust: ls, cat, echo, cp, rm

## Done

| unit | commit | gates |
|---|---|---|
| unit-000 boot kernel | 54ae5e4 | G1-G5 |
| unit-001 keyboard + timer | b0a1747 | G1-G5 |
| unit-002 memory allocation | bcd4526 | G1-G5 |
| unit-003 round-robin scheduler | 3c47734 | G1-G5 |
| unit-004 syscall + user program | 401f6cf | G1-G5 |
| unit-005 ramfs filesystem | 46d0a42 | G1-G5 |
| unit-006 shell + tools | 450195d | G1-G5 |
| unit-007 network stack core | 87856f9 | G1-G5 |
| unit-008 desktop on framebuffer | 810f75c | G1-G5 |

## Parked

| unit | reason | what would unblock it |
|---|---|---|

## Needs decision

- none

## Log

- 2026-12-20 unit-000..unit-008 done, each verified twice in QEMU and pushed
- 2026-12-20 AGENTS.md contract and this PROGRESS.md adopted; loop follows them
