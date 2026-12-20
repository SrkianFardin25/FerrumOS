# PROGRESS

STATUS: IN PROGRESS

FerrumOS — Linux 7.3.10 converted to Rust, folder by folder, file by file.
Exact copy of the Linux architecture tree: every folder and every file at
its exact Linux relative path, written in Rust and verified.
Reference: Linux 7.3.10 (96,006 files, 1.8 GB).
Branch: exact-linux-tree. The old 35-unit work stays on main, untouched.

## Rules

- Read the Linux file first, then convert it to Rust at the exact same path.
- One folder at a time, one file at a time. No shortcuts, no single file.
- Every file verified before it is called done: build, clippy, QEMU test.
- One unit = one commit. Commit and push after every unit.
- Update this file after every unit: move it to Done with the commit hash.
- Never call incomplete work done. Admit mistakes first.

## Next

- arch/x86/boot/ — boot code, the first folder. Computer on, FerrumOS wakes.

## Order of work

| order | folder | files in Linux 7.3.10 | what it is |
|---|---|---|---|
| 1 | arch/x86/boot/ | part of arch/ | boot, first code that runs |
| 2 | arch/x86/kernel/ | part of arch/ | CPU core, interrupts, IDT, timer |
| 3 | init/ | 17 | start_kernel, joins everything |
| 4 | kernel/ | 746 | scheduler, process, signals |
| 5 | mm/ | 206 | memory management |
| 6 | fs/ | 2,354 | filesystems |
| 7 | drivers/ | 37,991 | hardware drivers, one by one |
| 8 | net/ | 1,907 | network stack |
| 9 | arch/ (rest) | 18,683 total | other CPU architectures |
| 10 | include/ | 6,730 | header files |
| 11 | lib/ | 914 | library code |
| 12 | block/ | 103 | block layer |
| 13 | crypto/ | 184 | cryptography |
| 14 | security/ | 314 | security |
| 15 | sound/ | 2,996 | sound |
| 16 | ipc/ | 13 | inter-process communication |
| 17 | io_uring/ | 89 | io_uring |
| 18 | certs/ | 12 | certificates |
| 19 | virt/ | 21 | virtualization |
| 20 | usr/ | 23 | initramfs |
| 21 | rust/ | 596 | Rust code already in Linux |
| 22 | scripts/ | 707 | build scripts |
| 23 | tools/ | 9,628 | tools |
| 24 | samples/ | 293 | sample code |
| 25 | Documentation/ | 11,439 | documentation |
| 26 | LICENSES/ | 23 | licenses |

Total: 96,006 files.

## Done

| unit | commit | gates |
|---|---|---|

## Parked

| unit | reason | what would unblock it |
|---|---|---|

## Needs decision

- none

## Log

- 2026-12-20 branch exact-linux-tree created, all old files deleted (2a05100), fresh start
- 2026-12-20 PROGRESS.md created for the folder-by-folder conversion
