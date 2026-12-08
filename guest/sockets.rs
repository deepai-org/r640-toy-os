#![forbid(unsafe_code)]
#[path = "../monitor/socket_abi.rs"]
mod abi;
use super::{link::Link, tcp::Server};
use abi::*;

// One listener and a bounded set of independent accepted streams. Descriptors and the bind policy
// belong to the kernel VM; the Linux binary receives only syscall results.
pub struct Sockets {
    #[cfg(linux_diagnostic)]
    console: [[u8; 256]; 2],
    #[cfg(linux_diagnostic)]
    console_len: [usize; 2],
    #[cfg(linux_diagnostic)]
    last_file: [u8; 128],
    files: crate::files::Files,
    listener: Listener,
    listener_cloexec: bool,
    streams: [Stream; 2],
    link: Link,
    call: [u8; HEADER + LIMIT],
    call_len: usize,
    reply: [u8; 8 + LIMIT],
    reply_len: usize,
}
struct Stream {
    client: Option<u64>,
    cloexec: bool,
    tcp: Server,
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
            #[cfg(linux_diagnostic)]
            last_file: [0; 128],
            files: crate::files::Files::new(),
            listener: Listener::Closed,
            listener_cloexec: false,
            streams: core::array::from_fn(|_| Stream {
                client: None,
                cloexec: false,
                tcp: Server::new(8080),
                output: [0; crate::link::channel::WEB_LIMIT],
                written: 0,
            }),
            link: Link::sockets(),
            call: [0; HEADER + LIMIT],
            call_len: 0,
            reply: [0; 8 + LIMIT],
            reply_len: 0,
        }
    }
    #[cfg(linux_diagnostic)]
    pub fn console(&self, request: &mut [u8]) -> bool {
        if request.len() == 128 && request.starts_with(b"last-file") {
            request.copy_from_slice(&self.last_file);
            return true;
        }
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
        let i = self
            .streams
            .iter()
            .position(|s| s.tcp.matches_peer(frame))
            .or_else(|| {
                self.streams
                    .iter()
                    .position(|s| s.client.is_none() && s.tcp.reusable())
            })?;
        self.streams[i].tcp.receive(frame, mac, out)
    }
    fn again(&mut self) -> Option<usize> {
        self.reply[..8].copy_from_slice(&(-11i64).to_le_bytes());
        self.reply_len = 8;
        self.call_len = 0;
        None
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
        let available = self
            .streams
            .iter()
            .position(|s| s.client.is_none() && s.tcp.stream_id().is_some());
        let index = fd.wrapping_sub(CLIENT) as usize;
        let result: i64 = match nr {
            POLL if fd == LISTENER && self.listener == Listener::Listening => {
                i64::from(available.is_some())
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
            GETDENTS64 => {
                match self
                    .files
                    .entries(fd, &mut self.reply[8..8 + (c as usize).min(LIMIT)])
                {
                    Ok(n) => {
                        copied = n;
                        n as i64
                    }
                    Err(e) => e,
                }
            }
            FCNTL => {
                let flag = if fd >= crate::files::FILE_FD {
                    self.files.cloexec(fd)
                } else if fd == LISTENER && self.listener != Listener::Closed {
                    Some(&mut self.listener_cloexec)
                } else {
                    self.streams
                        .get_mut(index)
                        .filter(|s| s.client.is_some())
                        .map(|s| &mut s.cloexec)
                };
                match (flag, b) {
                    (Some(flag), 1) => i64::from(*flag),
                    (Some(flag), 2) => {
                        *flag = c & 1 != 0;
                        0
                    }
                    (None, _) => -9,
                    _ => -22,
                }
            }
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
            CLOSE if fd >= crate::files::FILE_FD => self.files.close(fd),
            READ if fd >= crate::files::FILE_FD => {
                match self
                    .files
                    .read(fd, &mut self.reply[8..8 + (c as usize).min(LIMIT)])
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
                self.listener_cloexec = b & SOCK_CLOEXEC != 0;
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
            ACCEPT if self.listener != Listener::Listening => -22,
            ACCEPT => {
                let Some(i) = available else {
                    return self.again();
                };
                let stream = &mut self.streams[i];
                stream.client = stream.tcp.stream_id();
                stream.cloexec = c & SOCK_CLOEXEC != 0;
                stream.written = 0;
                if b == 1 {
                    copied = SOCKADDR_BYTES;
                    self.reply[8..8 + copied].copy_from_slice(&stream.tcp.address(true));
                }
                (CLIENT + i as u64) as i64
            }
            GETSOCKNAME if fd == LISTENER && self.listener != Listener::Closed => {
                copied = SOCKADDR_BYTES;
                self.reply[8..8 + copied].copy_from_slice(&self.streams[0].tcp.address(false));
                0
            }
            CLOSE if fd == LISTENER && self.listener != Listener::Closed => {
                self.listener = Listener::Closed;
                0
            }
            GETSOCKNAME | CLOSE | READ | WRITE
                if self.streams.get(index).is_none_or(|s| s.client.is_none()) =>
            {
                -9
            }
            GETSOCKNAME => {
                copied = SOCKADDR_BYTES;
                self.reply[8..8 + copied].copy_from_slice(&self.streams[index].tcp.address(false));
                0
            }
            CLOSE => {
                let s = &mut self.streams[index];
                if s.client == s.tcp.stream_id() {
                    frame = s.tcp.stream_close(&s.output[..s.written], out);
                }
                s.client = None;
                0
            }
            READ | WRITE if self.streams[index].client != self.streams[index].tcp.stream_id() => {
                -104
            }
            READ => {
                let max = (c as usize).min(LIMIT);
                let Some(n) = self.streams[index]
                    .tcp
                    .stream_read(&mut self.reply[8..8 + max])
                else {
                    return self.again();
                };
                copied = n;
                copied as i64
            }
            WRITE if body.len() as u64 != c => -22,
            WRITE => {
                let s = &mut self.streams[index];
                let n = body.len().min(s.output.len() - s.written);
                if n == 0 && !body.is_empty() {
                    -90
                } else {
                    s.output[s.written..s.written + n].copy_from_slice(&body[..n]);
                    s.written += n;
                    n as i64
                }
            }
            _ => -38,
        };
        #[cfg(linux_diagnostic)]
        if matches!(nr, OPENAT | NEWFSTATAT) {
            let base = if nr == OPENAT { 0 } else { 64 };
            let row = &mut self.last_file[base..base + 64];
            row.fill(0);
            for (dst, arg) in row[..24].chunks_exact_mut(8).zip([fd, c, result as u64]) {
                dst.copy_from_slice(&arg.to_le_bytes());
            }
            let n = body.len().min(40);
            row[24..24 + n].copy_from_slice(&body[..n]);
        }
        self.reply[..8].copy_from_slice(&result.to_le_bytes());
        self.reply_len = 8 + copied;
        self.call_len = 0;
        frame
    }
}
