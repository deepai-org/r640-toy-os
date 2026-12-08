"""Read the Linux task report from a LINUX_DIAGNOSTIC=1 toy image."""
import argparse
import socket
import struct

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("address")
args = parser.parse_args()
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
    client.settimeout(3)
    client.connect((args.address, 6400))
    client.send(b"linux-status-v01")
    report = client.recv(17)
    client.send(b"linux-detail-v02")
    try:
        rip, interrupt = struct.unpack("<QQ", client.recv(17))
        if rip:
            client.send(b"linux-fault-v01".ljust(64, b"\0"))
            try:
                words = struct.unpack("<8Q", client.recv(65))
                print("qualification rsp rdi rsi rdx rcx stack[0] stack[1]:", *(hex(v) for v in words))
            except socket.timeout:
                pass
            print(f"last fault at guest RIP {rip:#x}, interruption info {interrupt:#x}")
    except socket.timeout:
        pass
    for stream in (b"stdout", b"stderr"):
        client.send(stream.ljust(256, b"\0"))
        try:
            data = client.recv(257).rstrip(b"\0")
        except socket.timeout:
            continue
        print(stream.decode() + ":", repr(data))
seen, syscall, result, exited, status, reason = struct.unpack("<BIiBIH", report)
print("first unsupported syscall:", (syscall, result) if seen else "none recorded")
print("process exit:", status if exited else "none recorded")
if reason:
    print("unhandled VM exit reason:", reason)
