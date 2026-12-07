"""PXE boot via virtio, then probe the kernel's separate 82576 NIC on an isolated L2 link."""

from pathlib import Path
import secrets
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time

image = Path(sys.argv[1]).resolve(strict=True)
firmware = Path("/usr/share/OVMF")
host = bytes.fromhex("020000000001")
host_ip = socket.inet_aton("10.0.2.2")
guest_ip = socket.inet_aton("10.0.2.15")


def checksum(data):
    data += bytes(len(data) % 2)
    n = sum(struct.unpack(f"!{len(data)//2}H", data))
    while n >> 16:
        n = (n >> 16) + (n & 65535)
    return 65535 - n


def send_packet(link, data):
    # QEMU's socket backend frames each Ethernet packet with a 4-byte length.
    data = data.ljust(60, b"\0")
    link.sendall(struct.pack("!I", len(data)) + data)


def receive(link, n):
    data = bytearray()
    while len(data) < n:
        chunk = link.recv(n - len(data))
        if not chunk:
            raise EOFError("QEMU network disconnected")
        data.extend(chunk)
    return bytes(data)


def frame(link):
    (n,) = struct.unpack("!I", receive(link, 4))
    return receive(link, n)


def resolve_guest_mac(link):
    arp = (
        b"\xff" * 6
        + host
        + struct.pack("!HHHBBH", 0x0806, 1, 0x0800, len(host), len(host_ip), 1)
        # EtherType ARP, Ethernet hardware, IPv4, address sizes, request.
        + host
        + host_ip
        + bytes(6)
        + guest_ip
    )
    deadline = time.monotonic() + 90
    while time.monotonic() < deadline:
        send_packet(link, arp)
        try:
            packet = frame(link)
        except socket.timeout:
            continue
        if (
            packet[12:14] == b"\x08\x06"
            and packet[20:22] == b"\0\2"
            and packet[28:32] == guest_ip
        ):
            return packet[22:28]
    raise RuntimeError("no ARP reply")


def check_udp_reply(link, guest):
    nonce = secrets.token_bytes(16)
    payload = b"ping" + nonce
    udp = struct.pack("!HHHH", 12345, 6400, 8 + len(payload), 0) + payload
    ip = struct.pack(
        "!BBHHHBBH4s4s", 0x45, 0, 20 + len(udp), 1, 0, 64, 17, 0, host_ip, guest_ip
    )
    ip = ip[:10] + struct.pack("!H", checksum(ip)) + ip[12:]
    send_packet(link, guest + host + b"\x08\0" + ip + udp)
    packet = frame(link)
    assert packet[:12] == host + guest and packet[42 : 42 + len(payload)] == b"bare" + nonce


with tempfile.TemporaryDirectory() as temp, socket.socket() as listener:
    root = Path(temp)
    shutil.copy(image, root / "toy.efi")
    variables = root / "vars.fd"
    shutil.copy(firmware / "OVMF_VARS_4M.fd", variables)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    listener.settimeout(10)
    port = listener.getsockname()[1]
    vm = subprocess.Popen(
        [
            "qemu-system-x86_64",
            "-machine",
            "q35",
            "-m",
            "256",
            "-nodefaults",
            "-display",
            "none",
            "-serial",
            f"file:{root}/console.log",
            "-boot",
            "order=n",
            "-drive",
            f"if=pflash,format=raw,readonly=on,file={firmware}/OVMF_CODE_4M.fd",
            "-drive",
            f"if=pflash,format=raw,file={variables}",
            "-device",
            "virtio-net-pci,netdev=boot,romfile=",
            "-netdev",
            f"user,id=boot,tftp={root},bootfile=toy.efi",
            "-device",
            "igb,netdev=test,romfile=",
            "-netdev",
            f"socket,id=test,connect=127.0.0.1:{port}",
        ]
    )
    try:
        link, _ = listener.accept()
        with link:
            link.settimeout(0.5)
            guest = resolve_guest_mac(link)
            check_udp_reply(link, guest)
            print(
                "Verified PXE boot, native ARP, and UDP challenge on separate Intel NIC."
            )
    except Exception:
        print(
            (root / "console.log").read_text(errors="replace")[-1000:], file=sys.stderr
        )
        raise
    finally:
        vm.terminate()
        vm.wait()
