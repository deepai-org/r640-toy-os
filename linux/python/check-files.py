"""Check the static file handler and optionally exercise simultaneous clients."""
import argparse
import http.client
import socket

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("address")
parser.add_argument("--overlap", action="store_true")
args = parser.parse_args()


def check(path, status, expected=None):
    conn = http.client.HTTPConnection(args.address, 8080, timeout=5)
    try:
        conn.request("GET", path)
        reply = conn.getresponse()
        body = reply.read()
        assert reply.status == status, (path, reply.status)
        if expected is not None:
            assert body == expected, (path, body)
    finally:
        conn.close()


expected = b"Hello from the R640 Python server.\n"
check("/hello.txt", 200, expected)
check("/missing.txt", 404)
if args.overlap:
    # Hold the first handler in header parsing while a second request completes.
    with socket.create_connection((args.address, 8080), timeout=5) as first:
        first.sendall(b"GET /hello.txt HTTP/1.0\r\n")
        check("/hello.txt", 200, expected)
        first.sendall(b"\r\n")
        reply = http.client.HTTPResponse(first)
        reply.begin()
        assert (reply.status, reply.read()) == (200, expected)
print("File and 404 checks passed" + (" with overlapping requests" if args.overlap else ""))
