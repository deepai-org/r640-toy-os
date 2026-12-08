"""Collect guest-clock IPC round trips from an IPC_BENCH image."""
import socket
import struct
import sys

with socket.socket(type=socket.SOCK_DGRAM) as sock:
    sock.connect((sys.argv[1], 6400))
    sock.settimeout(20)
    sock.send(b"cpus" + bytes(36))
    placement = sock.recv(128)
    assert len(placement) == 40 and placement[:4] == b"cpus"
    print("APIC IDs (application, kernel, NIC):", *struct.unpack_from("<3I", placement, 4), file=sys.stderr)
    print("method,round,min_ticks,median_ticks,p99_ticks,max_ticks", flush=True)
    for run in range(6):
        for method in ((run + i) % 4 for i in range(4)):
            request = b"bipc" + bytes((method, run)) + bytes(34)
            sock.send(request)
            reply = sock.recv(128)
            if len(reply) != 40 or reply[:8] != b"done" + request[4:8]:
                raise RuntimeError("incorrect benchmark reply")
            print(("copy", "register", "shared-pause", "shared-poll")[method], run, *struct.unpack("<4Q", reply[8:]), sep=",", flush=True)
