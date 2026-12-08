#![no_std]
// A Linux program using the socket and I/O functions from static musl libc.
// This crate has no dependency on the VMM, guest IPC, or toy kernel.
use core::ffi::{c_int, c_void};
#[repr(C)]
struct SockAddrIn {
    family: u16,
    port: u16,
    address: u32,
    padding: [u8; 8],
}
extern "C" {
    fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn bind(fd: c_int, address: *const SockAddrIn, length: u32) -> c_int;
    fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn accept(fd: c_int, address: *mut c_void, length: *mut u32) -> c_int;
    fn read(fd: c_int, data: *mut u8, length: usize) -> isize;
    fn write(fd: c_int, data: *const u8, length: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn _exit(status: c_int) -> !;
}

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
pub extern "C" fn main() -> c_int {
    // Port 8080 also permits a Linux account with no bind-service capability.
    let address = SockAddrIn {
        family: 2,
        port: 8080u16.to_be(),
        address: 0,
        padding: [0; 8],
    };
    // SAFETY: Linux libc ABI, initialized sockaddr, live buffers of the supplied lengths.
    unsafe {
        let listener = socket(2, 1, 0);
        if listener < 0
            || bind(listener, &address, size_of::<SockAddrIn>() as u32) != 0
            || listen(listener, 1) != 0
        {
            return 1;
        }
        loop {
            let fd = accept(listener, core::ptr::null_mut(), core::ptr::null_mut());
            if fd < 0 {
                return 2;
            }
            let mut incoming = [0u8; 1024];
            let mut size = 0;
            while size < incoming.len() {
                let dst = &mut incoming[size..];
                let n = read(fd, dst.as_mut_ptr(), dst.len());
                if n <= 0 {
                    break;
                }
                size += n as usize;
                if incoming[..size].windows(4).any(|v| v == b"\r\n\r\n") {
                    let mut reply = [0u8; 256];
                    if let Some(n) = respond(&incoming[..size], &mut reply) {
                        let mut rest = &reply[..n];
                        while !rest.is_empty() {
                            let sent = write(fd, rest.as_ptr(), rest.len());
                            if sent <= 0 {
                                break;
                            }
                            rest = &rest[sent as usize..];
                        }
                    }
                    break;
                }
            }
            close(fd);
        }
    }
}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { _exit(127) }
}
