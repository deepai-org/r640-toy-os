# R640 network toy

A freestanding x86-64 C program for UEFI IPv4 PXE. It takes over after
the firmware loads it, keeps the firmware network driver running, and
answers the four bytes `ping` with `pong` on UDP port 6400. It has no
disk, Linux kernel, libc, shell, scheduler or independent device drivers.
It stays in UEFI boot services for its entire lifetime.

Build with Docker from this directory:

    docker buildx build --output type=local,dest=out .

Test on an isolated network on a Linux host with Python 3, QEMU x86 and
OVMF installed:

    python3 smoke.py out/toy.efi

For hardware testing, serve the EFI file directly as the UEFI IPv4 PXE
boot filename for one selected NIC MAC in a maintenance window. Keep the
router's DHCP lease/reservation. The loader uses the already-started PXE
protocol on the device that loaded it. A USB boot or an iPXE chainload
can expose a different device handle. This unsigned image needs firmware
that permits it. Restore that NIC's usual PXE selection before
resetting the test machine. The program never writes disks or boot variables.

From a machine that can reach the guest's LAN address:

    python3 -c 'import socket,sys; s=socket.socket(type=socket.SOCK_DGRAM); s.settimeout(2); s.connect((sys.argv[1],6400)); s.send(b"ping"); print(s.recv(4))' SERVER_LAN_IP

Expected reply: `b'pong'`. This is an application-level UDP probe.

Verified on a physical Dell PowerEdge R640 and under QEMU/OVMF. The
image tested on hardware was 2,560 bytes.
