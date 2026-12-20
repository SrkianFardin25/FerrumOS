# PROGRESS

STATUS: IN PROGRESS

## Next

- unit-035 — process groups and sessions (setpgid, getpgid, setsid, getsid, group signal and wait semantics)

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
| unit-009 ExitBootServices + own IDT | 1246537 | G1-G5 |
| unit-010 PIT timer IRQ driver | eb68d02 | G1-G5 |
| unit-011 PS/2 keyboard IRQ driver | 0d7320f | G1-G5 |
| unit-012 heap allocator | 1ca1533 | G1-G5 |
| unit-013 paging | 0a85a6a | G1-G5 |
| unit-014 preemptive scheduler | ae24092 | G1-G5 |
| unit-015 disk driver (virtio-blk) | f364c1e | G1-G5 |
| unit-016 disk filesystem | baecc20 | G1-G5 |
| unit-017 NIC driver (virtio-net) | 57f80bc | G1-G5 |
| unit-018 TCP stack | 1cffdec | G1-G5 |
| unit-019 window manager + apps | fbd1e62 | G1-G5 |
| unit-020 Linux syscall ABI expansion | cf556c8 | G1-G5 |
| unit-021 coreutils (ls, cat, echo, cp, rm) | b377998 | G1-G5 |
| unit-022 ELF loader + ring 3 user programs | f53c4cb | G1-G5 |
| unit-023 fork, execve and wait process model | 7a08da2 | G1-G5 |
| unit-024 signals (kill, sigaction, signal delivery) | bcf08c7 | G1-G5 |
| unit-025 pipes (pipe, pipe2, blocking read/write, EOF, SIGPIPE) | e7d76df | G1-G5 |
| unit-026 readiness (poll, ppoll, select, pselect6) | b2391bb | G1-G5 |
| unit-027 epoll (epoll_create1, epoll_ctl, epoll_wait, epoll_pwait) | 4c42470 | G1-G5 |
| unit-028 pipe capacity (Linux default 64 KiB, F_GETPIPE_SZ/F_SETPIPE_SZ) | 2b50b2c | G1-G5 |
| unit-029 eventfd (eventfd/eventfd2, counter, semaphore mode, poll/epoll readiness) | 199b13d | G1-G5 |
| unit-030 timerfd (timerfd_create, timerfd_settime, timerfd_gettime, expiration read, poll/epoll readiness) | 52ab65e | G1-G5 |
| unit-031 signalfd (signalfd/signalfd4, signal mask, signalfd_siginfo read, poll/epoll readiness) | b4998aa | G1-G5 |
| unit-032 inotify (inotify_init/init1, inotify_add_watch, inotify_rm_watch, filesystem events, poll/epoll readiness) | 1d61a2b | G1-G5 |
| unit-033 memfd_create (memfd_create, ftruncate, sealing fcntl, anonymous file read/write, poll/epoll readiness) | a007250 | G1-G5 |
| unit-034 pidfd (pidfd_open, pidfd_send_signal, pidfd_getfd, waitid, process exit readiness, poll/epoll readiness) | 7e60f47 | G1-G5 |

## Parked

| unit | reason | what would unblock it |
|---|---|---|

## Needs decision

- none

## Log

- 2026-12-20 unit-000..unit-008 done, each verified twice in QEMU and pushed
- 2026-12-20 AGENTS.md contract and this PROGRESS.md adopted; loop follows them
- 2026-12-20 unit-009 done, G1-G5 pass, commit 1246537
- 2026-12-20 unit-010 done, G1-G5 pass, commit eb68d02
- 2026-12-20 unit-011 done, G1-G5 pass, commit 0d7320f
- 2026-12-20 unit-012 done, G1-G5 pass, commit 1ca1533
- 2026-12-20 unit-013 done, G1-G5 pass, commit 0a85a6a
- 2026-12-20 unit-014 done, G1-G5 pass, commit ae24092
- 2026-12-20 unit-015 done, G1-G5 pass, commit f364c1e
- 2026-12-20 unit-016 done, G1-G5 pass, commit baecc20
- 2026-12-20 unit-017 done, G1-G5 pass, commit 57f80bc
- 2026-12-20 unit-018 done, G1-G5 pass, commit 1cffdec
- 2026-12-20 unit-019 done, G1-G5 pass, commit fbd1e62
- 2026-12-20 unit-020 done, G1-G5 pass, commit cf556c8
- 2026-12-20 unit-021 done, G1-G5 pass, commit b377998
- 2026-12-20 unit-022 done, G1-G5 pass, commit f53c4cb
- 2026-12-20 unit-023 done, G1-G5 pass, commit 7a08da2
- 2026-12-20 unit-024 done, G1-G5 pass, commit bcf08c7
- 2026-12-20 unit-025 done, G1-G5 pass, commit e7d76df
- 2026-12-20 unit-026 done, G1-G5 pass, commit b2391bb
- 2026-12-20 unit-028 done, G1-G5 pass, commit 2b50b2c
- 2026-12-20 unit-027 done, G1-G5 pass, commit 4c42470
- 2026-12-20 unit-029 done, G1-G5 pass, commit 199b13d
- 2026-12-20 unit-030 done, G1-G5 pass, commit 52ab65e
- 2026-12-20 unit-031 done, G1-G5 pass, commit b4998aa
- 2026-12-20 unit-032 done, G1-G5 pass, commit 1d61a2b
- 2026-12-20 unit-033 done, G1-G5 pass, commit a007250
- 2026-12-20 unit-034 done, G1-G5 pass, commit 7e60f47
