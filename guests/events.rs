#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
// Process-local descriptors for the Linux event loop. The bounded tables
// belong to the kernel sibling, which already owns file and socket state.
pub const BASE: u64 = 32;
const N: usize = 16;
const EDGE: u32 = 1 << 31;
const WATCHES: usize = 12;
const NONBLOCK: u64 = 0x800;
const CLOEXEC: u64 = 0x80000;
#[derive(Clone, Copy)]
struct Watch {
    fd: u64,
    mask: u32,
    delivered: u32,
    data: [u8; 8],
}
#[derive(Clone, Copy)]
enum Object {
    Epoll([Option<Watch>; WATCHES]),
    Counter(u64),
    Reader { buf: [u8; 64], len: usize, eof: bool },
    Writer(u64),
}
#[derive(Clone, Copy)]
struct Descriptor {
    object: Object,
    flags: u64,
    pipe_inode: Option<u64>,
    owners: u8,
    cloexec: u8,
}
pub struct Events {
    objects: [Option<Descriptor>; N],
    next_inode: u64,
    owner: u8,
}
impl Events {
    pub const fn new() -> Self {
        Self { objects: [None; N], next_inode: 1, owner: 1 }
    }
    pub fn select_process(&mut self, process: usize) -> Option<()> {
        self.owner = 1u8.checked_shl(process.try_into().ok()?)?;
        Some(())
    }
    pub fn inherit(&mut self, parent: usize, child: usize) -> Option<()> {
        let saved = self.owner;
        let parent = 1u8.checked_shl(parent.try_into().ok()?)?;
        self.select_process(child)?;
        for i in 0..N {
            let fd = BASE + i as u64;
            self.close(fd); // a reaped child may have left descriptors open
            if let Some(d) = self.objects[i].as_mut().filter(|d| d.owners & parent != 0) {
                d.owners |= self.owner;
                if d.cloexec & parent != 0 { d.cloexec |= self.owner; }
            }
        }
        self.owner = saved;
        Some(())
    }
    pub fn close_all(&mut self, process: usize) -> Option<()> {
        let saved = self.owner;
        self.select_process(process)?;
        for fd in BASE..BASE + N as u64 { self.close(fd); }
        self.owner = saved;
        Some(())
    }
    fn entry(&self, fd: u64) -> Option<&Descriptor> {
        self.objects.get(fd.checked_sub(BASE)? as usize)?.as_ref().filter(|d| d.owners & self.owner != 0)
    }
    fn entry_mut(&mut self, fd: u64) -> Option<&mut Descriptor> {
        self.objects.get_mut(fd.checked_sub(BASE)? as usize)?.as_mut().filter(|d| d.owners & self.owner != 0)
    }
    fn add(&mut self, object: Object, flags: u64) -> Result<u64, i64> {
        let i = self.objects.iter().position(Option::is_none).ok_or(-24i64)?;
        self.objects[i] = Some(Descriptor { object, flags: flags & !CLOEXEC, pipe_inode: None, owners: self.owner,
            cloexec: if flags & CLOEXEC != 0 { self.owner } else { 0 } });
        Ok(BASE + i as u64)
    }
    pub fn create(&mut self, flags: u64) -> i64 {
        if flags & !CLOEXEC != 0 {
            return -22;
        }
        self.add(Object::Epoll([None; WATCHES]), flags)
            .map_or_else(|e| e, |fd| fd as i64)
    }
    pub fn counter(&mut self, value: u64, flags: u64) -> i64 {
        if flags & !(CLOEXEC | NONBLOCK) != 0 {
            return -22;
        }
        self.add(Object::Counter(value as u32 as u64), flags)
            .map_or_else(|e| e, |fd| fd as i64)
    }
    pub fn pipe(&mut self, flags: u64) -> Result<[i32; 2], i64> {
        if flags & !(CLOEXEC | NONBLOCK) != 0 {
            return Err(-22);
        }
        let inode = self.next_inode;
        let next = inode.checked_add(1).ok_or(-75i64)?;
        let r = self.add(
            Object::Reader {
                buf: [0; 64],
                len: 0,
                eof: false,
            },
            flags,
        )?;
        let w = match self.add(Object::Writer(r), flags) {
            Ok(fd) => fd,
            Err(e) => {
                self.close(r);
                return Err(e);
            }
        };
        self.objects[(r - BASE) as usize].as_mut().unwrap().pipe_inode = Some(inode);
        self.objects[(w - BASE) as usize].as_mut().unwrap().pipe_inode = Some(inode);
        self.next_inode = next;
        Ok([r as i32, w as i32])
    }
    pub fn pipe_inode(&self, fd: u64) -> Option<u64> { self.entry(fd)?.pipe_inode }
    pub fn close(&mut self, fd: u64) -> i64 {
        let owner = self.owner;
        let Some(d) = self.entry_mut(fd) else { return -9; };
        d.owners &= !owner;
        d.cloexec &= !owner;
        if d.owners != 0 { return 0; }
        match d.object {
            Object::Writer(reader) => {
                if let Some(Descriptor { object: Object::Reader { eof, .. }, .. }) = self.objects.get_mut(reader.wrapping_sub(BASE) as usize).and_then(Option::as_mut) {
                    *eof = true;
                }
            }
            _ => {}
        }
        self.objects[(fd - BASE) as usize] = None;
        // Disassociate a surviving writer before the reader number can be reused.
        for d in self.objects.iter_mut().flatten() {
            if let Object::Writer(r) = &mut d.object {
                if *r == fd {
                    *r = u64::MAX;
                }
            }
        }
        self.forget(fd);
        0
    }
    pub fn forget(&mut self, fd: u64) {
        for d in self.objects.iter_mut().flatten() {
            if let Object::Epoll(w) = &mut d.object {
                for slot in w {
                    if slot.is_some_and(|v| v.fd == fd) {
                        *slot = None
                    }
                }
            }
        }
    }
    pub fn fcntl(&mut self, fd: u64, op: u64, value: u64) -> i64 {
        let owner = self.owner;
        let Some(d) = self.entry_mut(fd) else { return -9; };
        match op {
            1 => i64::from(d.cloexec & owner != 0),
            2 => {
                d.cloexec = (d.cloexec & !owner) | if value & 1 != 0 { owner } else { 0 };
                0
            }
            3 => {
                (d.flags & NONBLOCK) as i64
                    | match d.object {
                        Object::Writer(_) => 1,
                        Object::Reader { .. } => 0,
                        _ => 2,
                    }
            }
            4 => {
                d.flags = (d.flags & !NONBLOCK) | (value & NONBLOCK);
                0
            }
            _ => -22,
        }
    }
    pub fn read(&mut self, fd: u64, out: &mut [u8]) -> i64 {
        match self.entry_mut(fd).map(|d| &mut d.object) {
            Some(Object::Counter(n)) if out.len() >= 8 => {
                if *n == 0 {
                    return -11;
                };
                out[..8].copy_from_slice(&n.to_le_bytes());
                *n = 0;
                self.drained(fd, 1);
                8
            }
            Some(Object::Reader { buf, len, eof }) => {
                if *len == 0 && !*eof && !out.is_empty() {
                    return -11;
                };
                let n = (*len).min(out.len());
                out[..n].copy_from_slice(&buf[..n]);
                buf.copy_within(n..*len, 0);
                *len -= n;
                if *len == 0 {
                    self.drained(fd, 1);
                }
                n as i64
            }
            Some(_) => -22,
            None => -9,
        }
    }
    pub fn write(&mut self, fd: u64, input: &[u8]) -> i64 {
        let Some(d) = self.entry_mut(fd) else {
            return -9;
        };
        match &mut d.object {
            Object::Counter(n) => {
                let Ok(bytes) = input.try_into() else {
                    return -22;
                };
                let value = u64::from_le_bytes(bytes);
                if value == u64::MAX {
                    return -22;
                };
                let Some(sum) = n.checked_add(value).filter(|v| *v < u64::MAX) else {
                    return -11;
                };
                *n = sum;
                8
            }
            Object::Writer(r) => {
                let r = *r;
                let Some(Descriptor {
                    object: Object::Reader { buf, len, .. },
                    ..
                }) = self.objects.get_mut(r.wrapping_sub(BASE) as usize).and_then(Option::as_mut)
                else {
                    return -32;
                };
                if input.len() > buf.len() - *len {
                    return -11;
                };
                buf[*len..*len + input.len()].copy_from_slice(input);
                *len += input.len();
                input.len() as i64
            }
            _ => -22,
        }
    }
    pub fn readiness(&self, fd: u64) -> Option<u32> {
        Some(match &self.entry(fd)?.object {
            Object::Counter(v) => u32::from(*v != 0) | 4,
            Object::Reader { len, eof, .. } => u32::from(*len != 0) | (u32::from(*eof) << 4),
            Object::Writer(_) => 4,
            Object::Epoll(_) => 0,
        })
    }
    pub fn ctl(&mut self, ep: u64, op: u64, fd: u64, event: &[u8], socket: bool) -> i64 {
        if !socket && self.entry(fd).is_none() {
            return -9;
        }
        if fd == ep || matches!(self.entry(fd).map(|d| &d.object), Some(Object::Epoll(_))) {
            return -22;
        }
        let Some(Descriptor {
            object: Object::Epoll(w),
            ..
        }) = self.entry_mut(ep)
        else {
            return -9;
        };
        let old = w.iter().position(|s| s.is_some_and(|v| v.fd == fd));
        let slot = match (op, old) {
            (1, None) => match w.iter().position(Option::is_none) {
                Some(n) => n,
                None => return -28,
            },
            (1, Some(_)) => return -17,
            (2, Some(i)) => {
                w[i] = None;
                return 0;
            }
            (3, Some(i)) => i,
            (2 | 3, None) => return -2,
            _ => return -22,
        };
        let Ok(bytes) = <&[u8; 12]>::try_from(event) else {
            return -22;
        };
        let mask = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        if mask & !(EDGE | 1 | 2 | 4 | 8 | 16 | 0x2000) != 0 {
            return -22;
        }
        w[slot] = Some(Watch {
            fd,
            mask,
            delivered: 0,
            data: bytes[4..].try_into().unwrap(),
        });
        0
    }
    // An edge becomes eligible again when the underlying queue drains.
    pub fn drained(&mut self, fd: u64, bits: u32) {
        for descriptor in self.objects.iter_mut().flatten() {
            if let Object::Epoll(watches) = &mut descriptor.object {
                for watch in watches.iter_mut().flatten().filter(|w| w.fd == fd) {
                    watch.delivered &= !bits;
                }
            }
        }
    }
    pub fn wait(&mut self, ep: u64, out: &mut [u8], socket: impl Fn(u64) -> u32) -> i64 {
        let Some(Descriptor {
            object: Object::Epoll(w),
            ..
        }) = self.entry(ep)
        else {
            return -9;
        };
        let mut dest = out.chunks_exact_mut(12);
        let mut n = 0;
        let mut watches = *w;
        for watch in watches.iter_mut().flatten() {
            let ready = self.readiness(watch.fd).unwrap_or_else(|| socket(watch.fd)) & (watch.mask | 8 | 16);
            watch.delivered &= ready;
            let pending = if watch.mask & EDGE != 0 {
                ready & !watch.delivered
            } else {
                ready
            };
            if pending != 0 {
                let Some(entry) = dest.next() else { break };
                entry[..4].copy_from_slice(&pending.to_le_bytes());
                watch.delivered |= pending;
                entry[4..].copy_from_slice(&watch.data);
                n += 1;
            }
        }
        if let Some(Descriptor {
            object: Object::Epoll(w),
            ..
        }) = self.entry_mut(ep)
        {
            *w = watches;
        }
        n
    }
}

#[test]
fn both_pipe_ends_identify_the_same_inode_across_descriptor_reuse() {
    let mut events = Events::new();
    let [r, w] = events.pipe(CLOEXEC).unwrap().map(|n| n as u64);
    let inode = events.pipe_inode(w).unwrap();
    assert_eq!(events.pipe_inode(r), Some(inode));
    assert_eq!(events.close(r), 0);
    assert_eq!(events.pipe_inode(r), None);
    let [next, _] = events.pipe(0).unwrap();
    assert_eq!(next as u64, r);
    assert_ne!(events.pipe_inode(r), Some(inode));
    assert_eq!(events.pipe_inode(w), Some(inode));
}


#[test]
fn capture_pipe_drains_bytes_before_eof_and_reports_hangup() {
    let mut events = Events::new();
    let [r, w] = events.pipe(CLOEXEC).unwrap().map(|fd| fd as u64);
    let mut buf = [0; 2];
    assert_eq!(events.read(r, &mut buf), -11);
    assert_eq!(events.write(w, b"ok"), 2);
    assert_eq!(events.close(w), 0);
    assert_eq!(events.readiness(r), Some(17));
    assert_eq!(events.read(r, &mut buf), 2);
    assert_eq!(&buf, b"ok");
    assert_eq!(events.readiness(r), Some(16));
    assert_eq!(events.read(r, &mut buf), 0);
}

#[test]
fn captured_output_survives_parent_close_until_child_closes_writer() {
    let mut events = Events::new();
    let [reader, writer] = events.pipe(CLOEXEC).unwrap().map(|v| v as u64);
    events.inherit(0, 1).unwrap();
    assert_eq!(events.close(writer), 0);
    assert_eq!(events.write(writer, b"x"), -9);
    assert_eq!(events.read(reader, &mut [0]), -11);
    events.select_process(1).unwrap();
    assert_eq!(events.fcntl(reader, 2, 0), 0);
    assert_eq!(events.close(reader), 0);
    assert_eq!(events.write(writer, b"x"), 1);
    assert_eq!(events.close(writer), 0);
    events.select_process(0).unwrap();
    assert_eq!(events.fcntl(reader, 1, 0), 1);
    let mut byte = [0];
    assert_eq!(events.read(reader, &mut byte), 1);
    assert_eq!(&byte, b"x");
    assert_eq!(events.read(reader, &mut byte), 0);
}
