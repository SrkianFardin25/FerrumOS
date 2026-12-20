# FerrumOS

An operating system kernel written from scratch in Rust.

FerrumOS aims to be a real, runnable OS: it boots on UEFI, runs on bare metal and in QEMU, loads
and executes statically linked Linux binaries in ring 3, and eventually provides a shell, processes,
signals, pipes, a writable filesystem and networking. The language is the point: memory safety in
the kernel, no undefined behaviour by construction, measured against Linux on boot time and
syscall latency rather than described with adjectives.

## Build and verify

    git clone https://github.com/SrkianFardin25/FerrumOS
    cd FerrumOS
    ./verify.sh

`verify.sh` builds everything from source and proves the claims in `PROGRESS.md`. It needs `rustup`,
QEMU (`qemu-system-x86_64`) and OVMF firmware; it says exactly what is missing if anything is.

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
