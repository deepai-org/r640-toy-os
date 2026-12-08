#![forbid(unsafe_code)]
#[path = "../monitor/socket_abi.rs"]
mod abi;
use super::{link::Link, tcp::Server};
use abi::*;

// One listener and one accepted connection. Descriptors and the bind policy
// belong to the kernel VM; the Linux binary receives only syscall results.
pub struct Sockets {
    #[cfg(linux_diagnostic)]
    console: [[u8; 256]; 2],
    #[cfg(linux_diagnostic)]
    console_len: [usize; 2],
    files: crate::files::Files,
    listener: Listener,
    client: Option<u64>,
    tcp: Server,
    link: Link,
    call: [u8; HEADER + LIMIT],
    call_len: usize,
    reply: [u8; 8 + LIMIT],
    reply_len: usize,
    output: [u8; crate::link::channel::WEB_LIMIT],
    written: usize,
}
#[derive(Clone, Copy, PartialEq)]
enum Listener {
    Closed,
    Created,
    Bound,
    Listening,
}
const LISTENER: u64 = 3;
const CLIENT: u64 = 4;
impl Sockets {
    pub fn new() -> Self {
        Self {
            #[cfg(linux_diagnostic)]
            console: [[0; 256]; 2],
            #[cfg(linux_diagnostic)]
            console_len: [0; 2],
            files: crate::files::Files::new(),
            listener: Listener::Closed,
            client: None,
            tcp: Server::new(8080),
            link: Link::sockets(),
            call: [0; HEADER + LIMIT],
            call_len: 0,
            reply: [0; 8 + LIMIT],
            reply_len: 0,
            output: [0; crate::link::channel::WEB_LIMIT],
            written: 0,
        }
    }
    #[cfg(linux_diagnostic)]
    pub fn console(&self, request: &mut [u8]) -> bool {
        if request.len() != 256 {
            return false;
        }
        let stream = match request.get(..6) {
            Some(b"stdout") => 0,
            Some(b"stderr") => 1,
            _ => return false,
        };
        request.copy_from_slice(&self.console[stream]);
        true
    }
    pub fn receive(&mut self, frame: &[u8], mac: &[u8; 6], out: &mut [u8]) -> Option<usize> {
        if self.listener != Listener::Listening {
            return None;
        }
        self.tcp.receive(frame, mac, out)
    }
    pub fn poll(&mut self, out: &mut [u8]) -> Option<usize> {
        if self.reply_len != 0 {
            if self.link.send(&self.reply[..self.reply_len]) {
                self.reply_len = 0;
            }
            return None;
        }
        if self.call_len == 0 {
            let msg = self.link.receive()?;
            if msg.len() > self.call.len() {
                return None;
            }
            self.call[..msg.len()].copy_from_slice(msg);
            self.call_len = msg.len();
        }
        let p = &self.call[..self.call_len];
        let (nr, fd, b, c) = (word(p, 0)?, word(p, 1)?, word(p, 2)?, word(p, 3)?);
        let body = &p[HEADER..];
        let mut frame = None;
        let mut copied = 0;
        let result: i64 = match nr {
            POLL if fd == LISTENER && self.listener == Listener::Listening => {
                i64::from(self.client.is_none() && self.tcp.stream_id().is_some())
            }
            POLL if (fd as i64) < 0 => 0,
            POLL => 32, // POLLNVAL
            SETSOCKOPT
                if fd == LISTENER
                    && self.listener != Listener::Closed
                    && b == 1
                    && c == 2
                    && body.len() == 4 =>
            {
                0
            } // SO_REUSEADDR on the sole listener
            SETSOCKOPT => -9,
            OPENAT => self.files.open(fd, body, c),
            NEWFSTATAT => {
                let ret = self
                    .files
                    .stat(fd, body, c, &mut self.reply[8..8 + STAT_BYTES]);
                if ret == 0 {
                    copied = STAT_BYTES;
                }
                ret
            }
            CLOSE if fd == crate::files::FILE_FD => self.files.close(),
            READ if fd == crate::files::FILE_FD => {
                match self
                    .files
                    .read(&mut self.reply[8..8 + (c as usize).min(LIMIT)])
                {
                    Ok(n) => {
                        copied = n;
                        n as i64
                    }
                    Err(e) => e,
                }
            }
            WRITE if matches!(fd, 1 | 2) && body.len() as u64 == c => {
                #[cfg(linux_diagnostic)]
                {
                    let stream = (fd - 1) as usize;
                    for &byte in body {
                        if self.console_len[stream] == 256 {
                            self.console[stream].copy_within(1.., 0);
                            self.console_len[stream] -= 1;
                        }
                        self.console[stream][self.console_len[stream]] = byte;
                        self.console_len[stream] += 1;
                    }
                }
                body.len() as i64
            }
            SOCKET if fd != 2 || b & !SOCK_CLOEXEC != 1 || c != 0 => -97,
            SOCKET if self.listener != Listener::Closed => -24,
            SOCKET => {
                self.listener = Listener::Created;
                LISTENER as i64
            }
            BIND | LISTEN | ACCEPT if fd != LISTENER || self.listener == Listener::Closed => -9,
            BIND if self.listener != Listener::Created || c != 16 || body.len() != 16 => -22,
            BIND if body[..4] != [2, 0, 0x1f, 0x90]
                || !(body[4..8] == [0; 4] || body[4..8] == crate::net::ADDRESS) =>
            {
                -99
            }
            BIND => {
                self.listener = Listener::Bound;
                0
            }
            LISTEN if self.listener != Listener::Bound => -22,
            LISTEN => {
                self.listener = Listener::Listening;
                0
            }
            ACCEPT if self.listener != Listener::Listening || self.client.is_some() => -22,
            ACCEPT => {
                self.client = Some(self.tcp.stream_id()?);
                self.written = 0;
                if b == 1 {
                    copied = SOCKADDR_BYTES;
                    self.reply[8..8 + copied].copy_from_slice(&self.tcp.address(true));
                }
                CLIENT as i64
            }
            GETSOCKNAME
                if (fd == LISTENER && self.listener != Listener::Closed)
                    || (fd == CLIENT && self.client.is_some()) =>
            {
                copied = SOCKADDR_BYTES;
                self.reply[8..8 + copied].copy_from_slice(&self.tcp.address(false));
                0
            }
            GETSOCKNAME => -9,
            CLOSE if fd == LISTENER && self.listener != Listener::Closed => {
                self.listener = Listener::Closed;
                0
            }
            READ | WRITE | CLOSE if fd != CLIENT || self.client.is_none() => -9,
            CLOSE => {
                if self.client == self.tcp.stream_id() {
                    frame = self.tcp.stream_close(&self.output[..self.written], out);
                }
                self.client = None;
                0
            }
            READ | WRITE if self.client != self.tcp.stream_id() => -104,
            READ => {
                let max = usize::try_from(c).ok()?.min(LIMIT);
                copied = self.tcp.stream_read(&mut self.reply[8..8 + max])?;
                copied as i64
            }
            WRITE if body.len() as u64 != c => -22,
            WRITE => {
                let n = body.len().min(self.output.len() - self.written);
                if n == 0 && !body.is_empty() {
                    -90
                } else {
                    self.output[self.written..self.written + n].copy_from_slice(&body[..n]);
                    self.written += n;
                    n as i64
                }
            }
            _ => -38,
        };
        self.reply[..8].copy_from_slice(&result.to_le_bytes());
        self.reply_len = 8 + copied;
        self.call_len = 0;
        frame
    }
}
