# SPDX-License-Identifier: GPL-2.0-only
"""Serve the existing Linux HTTP smoke suite using only the socket module."""
import socket


def response(request):
    line = request.partition(b"\r\n")[0].split(b" ")
    if len(line) != 3 or line[2] not in (b"HTTP/1.0", b"HTTP/1.1"):
        return b"400 Bad Request", b"Bad request\n"
    method, path, _ = line
    if method != b"GET":
        return b"405 Method Not Allowed", b"GET only\n"
    if path == b"/":
        return b"200 OK", b"Hello from the static Linux HTTP server.\n"
    if path.startswith(b"/echo/"):
        token = path[6:]
        if len(token) <= 64 and token.isalnum():
            return b"200 OK", token
    return b"404 Not Found", b"Not found\n"


with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
    listener.bind(("0.0.0.0", 8080))
    listener.listen(1)
    while True:
        conn, _ = listener.accept()
        with conn:
            request = bytearray()
            while len(request) < 1024:
                part = conn.recv(1024 - len(request))
                if not part:
                    break
                request.extend(part)
                if b"\r\n\r\n" in request:
                    status, body = response(bytes(request))
                    conn.sendall(b"HTTP/1.1 " + status + b"\r\nConnection: close\r\n"
                                 + b"Content-Length: " + str(len(body)).encode()
                                 + b"\r\n\r\n" + body)
                    break
