"""Probe the native monitor's three-guest packet path from a different machine."""
import argparse
import ipaddress
import secrets
import socket
import subprocess


def check(address, fault_test=False, ept_test=False):
    subprocess.run(["ping", "-n", "-c", "3", "-W", "2", str(address)], check=True)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        sock.settimeout(2)
        sock.connect((str(address), 6400))
        for size in [0, 1, 31, 1400] + [16] * 64:
            nonce = secrets.token_bytes(size)
            sock.send(b"ping" + nonce)
            response = sock.recv(2048)
            if response != (b"bare" + nonce if nonce else b"pong"):
                raise RuntimeError(f"incorrect response for {size}-byte nonce")
        sock.send(b"drop")
        try:
            sock.recv(2048)
        except socket.timeout:
            pass
        else:
            raise RuntimeError("unexpected reply to unsupported application request")
        if fault_test or ept_test:
            if ept_test:
                sock.send(b"stat")
                if sock.recv(128) != b"none":
                    raise RuntimeError("unexpected initial EPT verdict")
            sock.send(b"ept!" if ept_test else b"test")
            sock.send(b"ping")
            try:
                sock.recv(128)
            except socket.timeout:
                pass
            else:
                raise RuntimeError("application still answering after its fault")
            subprocess.run(["ping", "-n", "-c", "4", "-W", "2", str(address)], check=True)
            if ept_test:
                sock.send(b"stat")
                if sock.recv(128) != b"deny":
                    raise RuntimeError("VMM did not confirm the expected EPT write denial")
                print("VMM confirmed CPL3 write denial at the read-only peer page")
            # Issue a second, fresh request after ICMP has established liveness.
            sock.send(b"ping" + secrets.token_bytes(16))
            try:
                sock.recv(128)
            except socket.timeout:
                print("Application stopped while kernel and driver continued answering ICMP")
            else:
                raise RuntimeError("unexpected UDP reply after app termination")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("server", type=ipaddress.IPv4Address)
    diagnostics = parser.add_mutually_exclusive_group()
    diagnostics.add_argument("--ept-test", action="store_true", help="verify the hardware EPT write denial")
    diagnostics.add_argument("--fault-test", action="store_true", help="fault the application in a diagnostic image")
    args = parser.parse_args()
    check(args.server, args.fault_test, args.ept_test)
    print("ICMP, UDP ping/pong, 67 fresh nonce echoes and invalid-prefix rejection passed")
