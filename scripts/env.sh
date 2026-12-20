# Resolve the external programs the build and the tests need, or stop with a message that
# names exactly what is missing and how to get it. Sourced by verify.sh; not run directly.

missing() {
    printf 'verify.sh: missing dependency: %s\n' "$1" >&2
    printf 'verify.sh: %s\n' "$2" >&2
    exit 2
}

# --- rustup / cargo -------------------------------------------------------------------
if ! command -v cargo >/dev/null 2>&1; then
    if [ -x "$HOME/.cargo/bin/cargo" ]; then
        PATH="$HOME/.cargo/bin:$PATH"
        export PATH
    else
        missing cargo "install Rust from https://rustup.rs (rustup reads rust-toolchain.toml and fetches the toolchain and targets itself)"
    fi
fi

# --- QEMU -----------------------------------------------------------------------------
if [ -n "${QEMU_SYSTEM_X86_64:-}" ]; then
    QEMU="$QEMU_SYSTEM_X86_64"
elif command -v qemu-system-x86_64 >/dev/null 2>&1; then
    QEMU=$(command -v qemu-system-x86_64)
elif [ -x "$HOME/qemu-root/usr/bin/qemu-system-x86_64" ]; then
    # A QEMU unpacked into a private prefix (no root): its shared libraries, its loadable
    # modules and its firmware blobs all live under that prefix, so point QEMU at them.
    QEMU="$HOME/qemu-root/usr/bin/qemu-system-x86_64"
    LD_LIBRARY_PATH="$HOME/qemu-root/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    export LD_LIBRARY_PATH
    QEMU_MODULE_DIR="$HOME/qemu-root/usr/lib/x86_64-linux-gnu/qemu"
    export QEMU_MODULE_DIR
    data="$HOME/qemu-root/share-all"
    if [ ! -d "$data" ]; then
        mkdir -p "$data"
        for d in qemu seabios ipxe ovmf ../lib/ipxe/qemu; do
            if [ -d "$HOME/qemu-root/usr/share/$d" ]; then
                for f in "$HOME/qemu-root/usr/share/$d"/*; do
                    [ -e "$f" ] && ln -sf "$f" "$data/$(basename "$f")"
                done
            fi
        done
    fi
    QEMU_DATA_DIR="$data"
    export QEMU_DATA_DIR
else
    missing qemu-system-x86_64 "install QEMU (Debian/Ubuntu: apt install qemu-system-x86) or set QEMU_SYSTEM_X86_64 to the binary"
fi

# --- OVMF firmware --------------------------------------------------------------------
find_firmware() {
    # $1 = CODE or VARS; prints the first existing candidate
    for candidate in \
        ${OVMF_DIR:+"$OVMF_DIR/OVMF_$1_4M.fd"} \
        ${OVMF_DIR:+"$OVMF_DIR/OVMF_$1.fd"} \
        "/usr/share/OVMF/OVMF_$1_4M.fd" \
        "/usr/share/OVMF/OVMF_$1.fd" \
        "/usr/share/edk2/ovmf/OVMF_$1.fd" \
        "/usr/share/edk2/x64/OVMF_$1.4m.fd" \
        "$HOME/qemu-root/usr/share/OVMF/OVMF_$1_4M.fd" \
        "$HOME/qemu-root/usr/share/OVMF/OVMF_$1.fd" \
        "$HOME/qemu-root/usr/share/qemu/OVMF$1.fd"
    do
        if [ -f "$candidate" ]; then
            printf '%s\n' "$candidate"
            return 0
        fi
    done
    return 1
}

if [ -n "${OVMF_CODE:-}" ] && [ -n "${OVMF_VARS:-}" ]; then
    :
else
    OVMF_CODE=${OVMF_CODE:-$(find_firmware CODE)} || missing OVMF "install the OVMF UEFI firmware (Debian/Ubuntu: apt install ovmf) or set OVMF_CODE and OVMF_VARS"
    OVMF_VARS=${OVMF_VARS:-$(find_firmware VARS)} || missing OVMF "install the OVMF UEFI firmware (Debian/Ubuntu: apt install ovmf) or set OVMF_CODE and OVMF_VARS"
fi
export QEMU OVMF_CODE OVMF_VARS
