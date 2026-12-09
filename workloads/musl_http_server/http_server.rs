#![no_std]
// SPDX-License-Identifier: GPL-2.0-only
#![deny(unsafe_op_in_unsafe_fn)]
// A Linux program using the socket and I/O functions from static musl libc.
// This crate has no dependency on the VMM, guest IPC, or toy kernel.
mod socket;
use core::ffi::{c_char, c_int};
use socket::Socket;

#[forbid(unsafe_code)]
fn respond(request: &[u8], out: &mut [u8]) -> Option<usize> {
    let line = request.split(|&c| c == b'\r').next()?;
    let mut parts = line.split(|&c| c == b' ');
    let method = parts.next();
    let path = parts.next().unwrap_or_default();
    let valid = matches!(parts.next(), Some(b"HTTP/1.0" | b"HTTP/1.1")) && parts.next().is_none();
    let (status, body): (&[u8], &[u8]) = if !valid {
        (b"400 Bad Request", b"Bad request\n")
    } else if method != Some(b"GET") {
        (b"405 Method Not Allowed", b"GET only\n")
    } else if path == b"/" {
        (b"200 OK", b"Hello from the static Linux HTTP server.\n")
    } else if let Some(token) = path
        .strip_prefix(b"/echo/")
        .filter(|v| !v.is_empty() && v.len() <= 64 && v.iter().all(u8::is_ascii_alphanumeric))
    {
        (b"200 OK", token)
    } else {
        (b"404 Not Found", b"Not found\n")
    };
    let mut digits = [0u8; 3];
    let mut n = body.len();
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let mut used = 0;
    for part in [
        b"HTTP/1.1 ".as_slice(),
        status,
        if status.starts_with(b"405") {
            b"\r\nAllow: GET"
        } else {
            b""
        },
        b"\r\nConnection: close\r\nContent-Type: text/plain\r\nContent-Length: ",
        &digits[i..],
        b"\r\n\r\n",
        body,
    ] {
        out.get_mut(used..used + part.len())?.copy_from_slice(part);
        used += part.len();
    }
    Some(used)
}

#[no_mangle]
pub extern "C" fn main(_: c_int, _: *mut *mut c_char, _: *mut *mut c_char) -> c_int {
    serve()
}

#[forbid(unsafe_code)]
fn serve() -> c_int {
    let Some(listener) = Socket::listener(8080) else {
        return 1;
    };
    loop {
        let Some(client) = listener.accept() else {
            return 2;
        };
        let mut incoming = [0u8; 1024];
        let mut size = 0;
        while size < incoming.len() {
            let dst = &mut incoming[size..];
            let Some(n) = client.read(dst) else { break };
            size += n;
            if incoming[..size].windows(4).any(|v| v == b"\r\n\r\n") {
                let mut reply = [0u8; 256];
                if let Some(n) = respond(&incoming[..size], &mut reply) {
                    let mut rest = &reply[..n];
                    while !rest.is_empty() {
                        let Some(sent) = client.write(rest) else {
                            break;
                        };
                        rest = &rest[sent..];
                    }
                }
                break;
            }
        }
    }
}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    socket::_exit(127)
}
