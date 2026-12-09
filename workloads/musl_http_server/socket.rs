// SPDX-License-Identifier: GPL-2.0-only
// Linux x86-64 musl socket ABI. Only this module owns raw descriptors.
use core::ffi::c_int;

#[repr(C)]
struct SockAddrIn {
    family: u16,
    port: u16,
    address: u32,
    padding: [u8; 8],
}
const AF_INET: c_int = 2;
const SOCK_STREAM: c_int = 1;
const _: () = assert!(size_of::<SockAddrIn>() == 16);

unsafe extern "C" {
    safe fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn bind(fd: c_int, address: *const SockAddrIn, length: u32) -> c_int;
    safe fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn accept(fd: c_int, address: *mut SockAddrIn, length: *mut u32) -> c_int;
    fn read(fd: c_int, data: *mut u8, length: usize) -> isize;
    fn write(fd: c_int, data: *const u8, length: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    pub(super) safe fn _exit(status: c_int) -> !;
}

pub(super) struct Socket(c_int);

impl Socket {
    fn from_result(fd: c_int) -> Option<Self> {
        (fd >= 0).then(|| Self(fd))
    }

    pub(super) fn listener(port: u16) -> Option<Self> {
        let sock = Self::from_result(socket(AF_INET, SOCK_STREAM, 0))?;
        let address = SockAddrIn {
            family: AF_INET as u16,
            port: port.to_be(),
            address: 0,
            padding: [0; 8],
        };
        // SAFETY: address is an initialized IPv4 sockaddr, live for this call.
        let bound = unsafe { bind(sock.0, &address, size_of::<SockAddrIn>() as u32) };
        (bound == 0 && listen(sock.0, 1) == 0).then_some(sock)
    }

    pub(super) fn accept(&self) -> Option<Self> {
        // SAFETY: a null pair requests no peer address from accept.
        Self::from_result(unsafe { accept(self.0, core::ptr::null_mut(), core::ptr::null_mut()) })
    }

    pub(super) fn read(&self, dst: &mut [u8]) -> Option<usize> {
        // SAFETY: dst is exclusively writable for this many bytes during read.
        let n = unsafe { read(self.0, dst.as_mut_ptr(), dst.len()) };
        progress(n, dst.len())
    }

    pub(super) fn write(&self, src: &[u8]) -> Option<usize> {
        // SAFETY: src is readable for this many bytes during write.
        let n = unsafe { write(self.0, src.as_ptr(), src.len()) };
        progress(n, src.len())
    }
}

fn progress(n: isize, capacity: usize) -> Option<usize> {
    let n = usize::try_from(n).ok()?;
    (n > 0 && n <= capacity).then_some(n)
}

impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: each successful socket or accept creates one owner.
        unsafe { close(self.0) };
    }
}
