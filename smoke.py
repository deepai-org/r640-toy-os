"""Boot an EFI image over an isolated PXE LAN and query it from the host."""
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time

image = Path(sys.argv[1]).resolve(strict=True)
firmware = Path("/usr/share/OVMF")
with tempfile.TemporaryDirectory() as temp:
    root = Path(temp)
    shutil.copy(image, root / "toy.efi")
    variables = root / "vars.fd"
    shutil.copy(firmware / "OVMF_VARS_4M.fd", variables)
    with socket.socket(type=socket.SOCK_DGRAM) as client:
        client.bind(("127.0.0.1", 0))
        with socket.socket(type=socket.SOCK_DGRAM) as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        client.settimeout(1)
        serial = root / "console.log"
        vm = subprocess.Popen([
            "qemu-system-x86_64", "-machine", "q35", "-m", "256", "-nodefaults",
            "-display", "none", "-serial", f"file:{serial}", "-boot", "order=n",
            "-drive", f"if=pflash,format=raw,readonly=on,file={firmware}/OVMF_CODE_4M.fd",
            "-drive", f"if=pflash,format=raw,file={variables}",
            "-device", "virtio-net-pci,netdev=lan,romfile=",
            "-netdev", f"user,id=lan,tftp={root},bootfile=toy.efi,hostfwd=udp:127.0.0.1:{port}-:6400"
        ])
        try:
            deadline = time.monotonic() + 120
            while time.monotonic() < deadline and vm.poll() is None:
                client.sendto(b"ping", ("127.0.0.1", port))
                try:
                    reply, peer = client.recvfrom(64)
                except socket.timeout:
                    continue
                if reply == b"pong" and peer == ("127.0.0.1", port):
                    print("PXE boot succeeded; UDP ping returned pong.")
                    break
            else:
                raise SystemExit(serial.read_text(errors="replace")[-4000:] or "No guest response")
        finally:
            if vm.poll() is None:
                vm.terminate()
            vm.wait()
