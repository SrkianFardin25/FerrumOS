#!/usr/bin/env python3
"""Boot FerrumOS in QEMU, send keyboard input, and verify the serial log.

The kernel signals QEMU's isa-debug-exit device with code 0x10 on
success, so QEMU exits with status (0x10 << 1) | 1 = 33. The harness
also checks the serial log for the milestone markers.
"""
import os
import shutil
import socket
import subprocess
import sys
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EFI_IMAGE = os.path.join(ROOT, "target/x86_64-unknown-uefi/release/ferrumos.efi")
OVMF_CODE = os.environ.get("OVMF_CODE", "/usr/share/OVMF/OVMF_CODE_4M.fd")
OVMF_VARS = os.environ.get("OVMF_VARS", "/usr/share/OVMF/OVMF_VARS_4M.fd")
ESP_DIR = os.path.join(ROOT, "target/esp")
SERIAL_LOG = os.path.join(ROOT, "target/serial.log")
MONITOR_SOCK = os.path.join(ROOT, "target/monitor.sock")

EXPECTED = [
    "FerrumOS: kernel booted",
    "FerrumOS - Linux 2, written in Rust",
    "milestone 1 verified",
    "FerrumOS: key pressed: a",
    "FerrumOS: key pressed: b",
    "FerrumOS: keyboard OK",
    "milestone 2 verified",
    "FerrumOS: pool 65536 bytes pattern OK",
    "FerrumOS: pages 16 x 4096 pattern OK",
    "milestone 3 verified",
    "FerrumOS: task alpha step 5",
    "FerrumOS: task beta step 3",
    "FerrumOS: task gamma step 4",
    "milestone 4 verified",
    "Hello from user program via syscall",
    "FerrumOS: user program exit code 0",
    "milestone 5 verified",
    "FerrumOS: ramfs files: hello.txt notes.txt",
    "FerrumOS: read hello.txt OK",
    "FerrumOS: delete notes.txt OK",
    "milestone 6 verified",
    "FerrumOS: milestone 7 - shell ready",
    "ferrum$ ls",
    "ferrum$ echo ferrum",
    "FerrumOS 0.1.0",
    "milestone 7 verified",
    "IP checksum OK",
    "FerrumOS: UDP 12345 -> 53 payload OK",
    "milestone 8 verified",
    "FerrumOS: desktop drawn",
    "milestone 9 verified",
    "FerrumOS: boot services exited, kernel owns the machine",
    "FerrumOS: breakpoint interrupt handled by FerrumOS IDT",
    "unit-009 verified",
    "FerrumOS: PIT timer IRQ ticks",
    "unit-010 verified",
    "FerrumOS: keyboard IRQ waiting",
    "FerrumOS: keyboard IRQ scancodes x y",
    "unit-011 verified",
    "FerrumOS: heap allocator Box Vec String OK",
    "FerrumOS: heap free-list reuse OK",
    "FerrumOS: heap oversized alloc null OK",
    "unit-012 verified",
    "FerrumOS: paging own page tables loaded",
    "FerrumOS: paging identity map OK",
    "FerrumOS: paging alias mapping OK",
    "FerrumOS: paging page fault CR2 OK",
    "unit-013 verified",
    "FerrumOS: preemptive scheduler switches OK",
    "FerrumOS: preemptive round-robin order OK",
    "FerrumOS: preemptive tasks both progressed OK",
    "FerrumOS: preemptive scheduler stopped cleanly OK",
    "unit-014 verified",
    "FerrumOS: virtio-blk found at PCI",
    "FerrumOS: virtio-blk MMIO identity mapped OK",
    "FerrumOS: virtio-blk capacity 8192 sectors",
    "FerrumOS: virtio-blk write sector 100 OK",
    "FerrumOS: virtio-blk read sector 100 OK",
    "FerrumOS: virtio-blk sector addressing OK",
    "unit-015 verified",
    "FerrumOS: diskfs mounted OK",
    "FerrumOS: diskfs files: persist.txt boot.txt",
    "FerrumOS: diskfs read persist.txt OK",
    "FerrumOS: diskfs checksum OK",
    "unit-016 verified",
    "FerrumOS: virtio-net found at PCI",
    "FerrumOS: virtio-net MMIO identity mapped OK",
    "FerrumOS: virtio-net MAC 52:54:00:12:34:56 OK",
    "FerrumOS: virtio-net link up OK",
    "FerrumOS: virtio-net ARP request sent OK",
    "FerrumOS: virtio-net ARP reply 10.0.2.2 OK",
    "FerrumOS: virtio-net ICMP echo request sent OK",
    "FerrumOS: virtio-net ICMP echo reply OK",
    "unit-017 verified",
    "FerrumOS: TCP SYN sent OK",
    "FerrumOS: TCP SYN-ACK received OK",
    "FerrumOS: TCP connection established OK",
    "FerrumOS: TCP data sent OK",
    "FerrumOS: TCP data reply OK",
    "FerrumOS: TCP FIN sent OK",
    "FerrumOS: TCP close complete OK",
    "unit-018 verified",
    "FerrumOS: wm windows terminal files clock OK",
    "FerrumOS: wm focus and raise OK",
    "FerrumOS: wm move clamped OK",
    "FerrumOS: wm repaint after move OK",
    "FerrumOS: wm close and reveal OK",
    "FerrumOS: wm reopen OK",
    "FerrumOS: wm desktop drawn",
    "unit-019 verified",
    "FerrumOS: syscall open write read lseek OK",
    "FerrumOS: syscall dup shared offset append OK",
    "FerrumOS: syscall stat fstat getdents64 OK",
    "FerrumOS: syscall uname brk clock identity OK",
    "FerrumOS: syscall errno semantics OK",
    "FerrumOS: syscall unlink open file OK",
    "unit-020 verified",
    "FerrumOS: coreutils echo OK",
    "FerrumOS: coreutils ls OK",
    "FerrumOS: coreutils cat OK",
    "FerrumOS: coreutils cp OK",
    "FerrumOS: coreutils rm OK",
    "unit-021 verified",
    "FerrumOS: GDT TSS syscall MSRs OK",
    "FerrumOS: ELF loader rejects invalid images OK",
    "FerrumOS: ELF page permissions W^X OK",
    "Hello from ring 3 ELF via syscall",
    "FerrumOS: ELF ring3 hello exit 7 OK",
    "FerrumOS: ELF ET_DYN load bias OK",
    "FerrumOS: ring3 write to RX text SIGSEGV OK",
    "FerrumOS: ring3 read kernel page SIGSEGV OK",
    "FerrumOS: ring3 privileged instruction #GP OK",
    "unit-022 verified",
    "Hello from execve child",
    "FerrumOS: fork execve wait exit 42 OK",
    "FerrumOS: execve failure preserves caller OK",
    "FerrumOS: wait signal status SIGSEGV OK",
    "FerrumOS: wait WNOHANG ECHILD rusage OK",
    "FerrumOS: process table clean OK",
    "unit-023 verified",
    "FerrumOS: signal handler mask ignore OK",
    "FerrumOS: signal pause SIGCHLD OK",
    "FerrumOS: signal EINTR stop continue terminate OK",
    "FerrumOS: signal execve reset preserve OK",
    "FerrumOS: signal SIGSEGV SIGKILL group OK",
    "unit-024 verified",
    "FerrumOS: pipe basic nonblock packet OK",
    "FerrumOS: pipe fork blocking read EOF OK",
    "FerrumOS: pipe blocking write atomic OK",
    "FerrumOS: pipe large write partial OK",
    "FerrumOS: pipe nonblock full EAGAIN OK",
    "FerrumOS: pipe SIGPIPE EPIPE OK",
    "FerrumOS: pipe signal EINTR restart OK",
    "FerrumOS: pipe cloexec exec OK",
    "FerrumOS: pipe EMFILE recovery OK",
    "unit-025 verified",
    "FerrumOS: poll select immediate OK",
    "FerrumOS: poll select timeout OK",
    "FerrumOS: readiness direct validation OK",
    "FerrumOS: poll blocking wake OK",
    "FerrumOS: select blocking wake OK",
    "FerrumOS: poll signal EINTR restart OK",
    "FerrumOS: ppoll sigmask EINTR OK",
    "FerrumOS: pselect sigmask timeout OK",
    "FerrumOS: poll full pipe OK",
    "FerrumOS: readiness validation OK",
    "unit-026 verified",
    "FerrumOS: epoll create ctl errors OK",
    "FerrumOS: epoll level edge oneshot OK",
    "FerrumOS: epoll wait validation OK",
    "FerrumOS: epoll nested exclusive dup close OK",
    "FerrumOS: epoll blocking wake OK",
    "FerrumOS: epoll fork shared instance OK",
    "FerrumOS: epoll signal EINTR restart OK",
    "FerrumOS: epoll pwait sigmask EINTR OK",
    "FerrumOS: epoll timeout validation OK",
    "unit-027 verified",
    "FerrumOS: pipe capacity resize rounding OK",
    "FerrumOS: pipe capacity errors OK",
    "FerrumOS: pipe capacity data preserved OK",
    "FerrumOS: pipe capacity default 65536 OK",
    "unit-028 verified",
    "FerrumOS: eventfd create counter OK",
    "FerrumOS: eventfd semaphore overflow OK",
    "FerrumOS: eventfd poll epoll OK",
    "FerrumOS: eventfd ring3 blocking OK",
    "unit-029 verified",
    "FerrumOS: timerfd create settime gettime OK",
    "FerrumOS: timerfd expiration periodic abstime OK",
    "FerrumOS: timerfd poll epoll OK",
    "FerrumOS: timerfd ring3 blocking OK",
    "unit-030 verified",
    "FerrumOS: signalfd create mask OK",
    "FerrumOS: signalfd descriptor poll OK",
    "FerrumOS: signalfd ring3 signals OK",
    "unit-031 verified",
    "FerrumOS: inotify create watch OK",
    "FerrumOS: inotify events overflow OK",
    "FerrumOS: inotify ring3 filesystem OK",
    "unit-032 verified",
    "FerrumOS: memfd create seals OK",
    "FerrumOS: memfd read write truncate OK",
    "FerrumOS: memfd ring3 anonymous file OK",
    "unit-033 verified",
    "FerrumOS: pidfd open send OK",
    "FerrumOS: pidfd descriptor waitid OK",
    "FerrumOS: pidfd ring3 process OK",
    "unit-034 verified",
]

# First boot on a fresh disk: the filesystem is formatted.
EXPECTED_BOOT1 = [
    "FerrumOS: diskfs formatted OK",
    "FerrumOS: diskfs write persist.txt OK",
    "FerrumOS: diskfs first boot files written OK",
]

# Second boot on the same disk image: files written by the first
# boot must still be there, and the persistent boot counter moves.
EXPECTED_BOOT2 = [
    "FerrumOS: diskfs persist across reboot OK",
    "FerrumOS: diskfs boot count 2 OK",
]


TCP_PORT = 18018
TCP_REQUEST = b"FerrumOS TCP hello\n"
TCP_REPLY = b"FerrumOS TCP reply\n"


def tcp_server():
    """Real TCP peer for unit-018, on the host side of the wire.

    The guest connects to 10.0.2.2:18018, which QEMU user networking
    delivers to this server. It answers only the exact request, then
    waits for the guest's FIN (EOF) before closing its side, so the
    guest must complete a genuine handshake, data exchange and close
    against the host TCP stack. Serves both boots.
    """
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("0.0.0.0", TCP_PORT))
        listener.listen(4)
        listener.settimeout(120)
        while True:
            try:
                conn, _addr = listener.accept()
            except (OSError, socket.timeout):
                return
            with conn:
                conn.settimeout(30)
                try:
                    data = b""
                    while not data.endswith(b"\n"):
                        chunk = conn.recv(4096)
                        if not chunk:
                            break
                        data += chunk
                    if data != TCP_REQUEST:
                        print(f"TCP server: unexpected request {data!r}")
                        continue
                    conn.sendall(TCP_REPLY)
                    # Wait for the guest FIN: recv returns b"" at EOF.
                    while conn.recv(4096):
                        pass
                    print("TCP server: request answered, guest FIN seen")
                except OSError as exc:
                    print(f"TCP server: connection error {exc}")


def run_boot(label, disk_img):
    """Boot once against disk_img; return (exit status, serial log, screenshot ok)."""

    os.makedirs(os.path.join(ESP_DIR, "EFI/BOOT"), exist_ok=True)
    shutil.copy(EFI_IMAGE, os.path.join(ESP_DIR, "EFI/BOOT/BOOTX64.EFI"))
    shutil.copy(OVMF_VARS, os.path.join(ROOT, "target/OVMF_VARS.fd"))
    if os.path.exists(MONITOR_SOCK):
        os.unlink(MONITOR_SOCK)
    if os.path.exists(SERIAL_LOG):
        os.unlink(SERIAL_LOG)

    proc = subprocess.Popen([
        "qemu-system-x86_64",
        "-machine", "q35",
        "-m", "256M",
        "-drive", f"if=pflash,format=raw,readonly=on,file={OVMF_CODE}",
        "-drive", f"if=pflash,format=raw,file={ROOT}/target/OVMF_VARS.fd",
        "-drive", f"format=raw,file=fat:rw:{ESP_DIR}",
        "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04",
        "-serial", f"file:{SERIAL_LOG}",
        "-monitor", f"unix:{MONITOR_SOCK},server,nowait",
        "-drive", f"if=none,id=ferrumdisk,format=raw,file={disk_img}",
        "-device", "virtio-blk-pci,drive=ferrumdisk,disable-legacy=on",
        # User networking acts as a small LAN: gateway 10.0.2.2
        # answers ARP and ICMP echo for the guest at 10.0.2.15, so
        # unit-017 proves real packets leave and arrive.
        "-netdev", "user,id=ferrumnet",
        "-device",
        "virtio-net-pci,netdev=ferrumnet,disable-legacy=on,"
        "mac=52:54:00:12:34:56",
        "-device", "VGA,vgamem_mb=16",
        "-display", "vnc=:99",
    ])

    deadline = time.time() + 40
    sent_keys = False
    sent_shell = False
    took_screenshot = False
    took_wm_screenshot = False
    sent_irq_keys = False
    try:
        while time.time() < deadline:
            if proc.poll() is not None:
                break
            log = ""
            if os.path.exists(SERIAL_LOG):
                with open(SERIAL_LOG, errors="replace") as f:
                    log = f.read()
            if not sent_keys and "keyboard and timer waiting" in log and os.path.exists(MONITOR_SOCK):
                try:
                    with socket.socket(socket.AF_UNIX) as mon:
                        mon.settimeout(2)
                        mon.connect(MONITOR_SOCK)
                        mon.recv(4096)
                        for key in ("a", "b"):
                            mon.sendall(f"sendkey {key}\n".encode())
                            time.sleep(0.3)
                    sent_keys = True
                except OSError:
                    pass
                time.sleep(1)
            elif not sent_shell and "shell ready" in log and os.path.exists(MONITOR_SOCK):
                try:
                    with socket.socket(socket.AF_UNIX) as mon:
                        mon.settimeout(2)
                        mon.connect(MONITOR_SOCK)
                        mon.recv(4096)
                        for command in ("ls", "echo ferrum", "version", "exit"):
                            for ch in command:
                                key = "spc" if ch == " " else ch
                                mon.sendall(f"sendkey {key}\n".encode())
                                time.sleep(0.05)
                            mon.sendall(b"sendkey ret\n")
                            time.sleep(0.5)
                    sent_shell = True
                except OSError:
                    pass
                time.sleep(1)
            elif not took_screenshot and "desktop drawn" in log and os.path.exists(MONITOR_SOCK):
                try:
                    with socket.socket(socket.AF_UNIX) as mon:
                        mon.settimeout(2)
                        mon.connect(MONITOR_SOCK)
                        mon.recv(4096)
                        shot = os.path.join(ROOT, "target/desktop.ppm")
                        mon.sendall(f"screendump {shot}\n".encode())
                        time.sleep(0.5)
                    took_screenshot = True
                except OSError:
                    pass
                time.sleep(0.5)
            elif not took_wm_screenshot and "wm desktop drawn" in log and os.path.exists(MONITOR_SOCK):
                try:
                    with socket.socket(socket.AF_UNIX) as mon:
                        mon.settimeout(2)
                        mon.connect(MONITOR_SOCK)
                        mon.recv(4096)
                        shot = os.path.join(ROOT, "target/wm.ppm")
                        mon.sendall(f"screendump {shot}\n".encode())
                        time.sleep(0.5)
                    took_wm_screenshot = True
                except OSError:
                    pass
                time.sleep(0.5)
            elif not sent_irq_keys and "keyboard IRQ waiting" in log and os.path.exists(MONITOR_SOCK):
                try:
                    with socket.socket(socket.AF_UNIX) as mon:
                        mon.settimeout(2)
                        mon.connect(MONITOR_SOCK)
                        mon.recv(4096)
                        for key in ("x", "y"):
                            mon.sendall(f"sendkey {key}\n".encode())
                            time.sleep(0.5)
                    sent_irq_keys = True
                except OSError:
                    pass
                time.sleep(0.5)
            else:
                time.sleep(0.2)
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.wait()

    print(f"--- Serial log ({label}) ---")
    log = ""
    if os.path.exists(SERIAL_LOG):
        with open(SERIAL_LOG, errors="replace") as f:
            log = f.read()
    print(log)
    print("------------------")
    print(f"QEMU exit status: {proc.returncode}")
    print(f"Keys sent by harness: {sent_keys}")

    shot = os.path.join(ROOT, "target/desktop.ppm")
    screenshot_ok = (
        took_screenshot and os.path.isfile(shot) and os.path.getsize(shot) >= 10000)
    if screenshot_ok:
        print(f"Desktop screenshot: {shot} ({os.path.getsize(shot)} bytes)")

    # Unit-019: the window-manager screenshot must show the final
    # stacked desktop, pixel for pixel at the checked points
    # (focused Clock title orange, unfocused Terminal title grey,
    # Files body cream, Clock body blue, desktop background green).
    wm_shot = os.path.join(ROOT, "target/wm.ppm")
    wm_ok = took_wm_screenshot and os.path.isfile(wm_shot)
    if wm_ok:
        with open(wm_shot, "rb") as f:
            data = f.read()
        header, _, pixels = data.partition(b"255\n")
        wm_ok = header.startswith(b"P6\n1280 800\n") and len(pixels) >= 1280 * 800 * 3
        if wm_ok:
            def px(x, y):
                off = (y * 1280 + x) * 3
                return tuple(pixels[off:off + 3])
            wm_ok = (
                px(780, 100) == (224, 128, 32)
                and px(160, 130) == (96, 96, 96)
                and px(900, 450) == (246, 240, 224)
                and px(900, 300) == (32, 96, 128)
                and px(20, 700) == (32, 64, 48)
            )
        print(f"WM screenshot: {wm_shot} ({os.path.getsize(wm_shot)} bytes) ok={wm_ok}")
    return proc.returncode, log, screenshot_ok and wm_ok


def main():
    if not os.path.isfile(EFI_IMAGE):
        print("Kernel image not found. Run scripts/build.sh first.", file=sys.stderr)
        return 1
    if not os.path.isfile(OVMF_CODE):
        print(f"OVMF firmware not found at {OVMF_CODE}", file=sys.stderr)
        return 1

    # Fresh 4 MiB raw disk for the virtio-blk driver (8192 sectors).
    # Boot 1 formats the disk filesystem on it; boot 2 reuses the
    # exact same image, so unit-016 persistence is proven for real.
    threading.Thread(target=tcp_server, daemon=True).start()
    time.sleep(0.5)

    disk_img = os.path.join(ROOT, "target/disk.img")
    with open(disk_img, "wb") as f:
        f.truncate(4 * 1024 * 1024)

    for label, extra in (("boot1", EXPECTED_BOOT1), ("boot2", EXPECTED_BOOT2)):
        returncode, log, screenshot_ok = run_boot(label, disk_img)
        if returncode != 33:
            print(f"FAIL ({label}): kernel did not signal success", file=sys.stderr)
            return 1
        for marker in EXPECTED + extra:
            if marker not in log:
                print(f"FAIL ({label}): marker not in serial log: {marker}",
                      file=sys.stderr)
                return 1
        if label == "boot2" and "diskfs formatted" in log:
            print("FAIL (boot2): filesystem was reformatted, not persisted",
                  file=sys.stderr)
            return 1
        if not screenshot_ok:
            print(f"FAIL ({label}): desktop screenshot missing or too small",
                  file=sys.stderr)
            return 1
    print("PASS: FerrumOS milestones verified")
    return 0


if __name__ == "__main__":
    sys.exit(main())
