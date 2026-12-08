#![forbid(unsafe_code)]
// Immutable filesystem. Each open descriptor has an independent cursor.
const HELLO: &[u8] = include_bytes!("../linux/python/www/hello.txt");
#[cfg(not(test))]
use crate::link::LIBRARY;
#[cfg(test)]
static LIBRARY: [u8; include_bytes!(env!("PYTHON_ZIP")).len()] =
    *include_bytes!(env!("PYTHON_ZIP"));
pub const FILE_FD: u64 = 16;
const AT_FDCWD: u32 = (-100i32) as u32;
const AT_EMPTY_PATH: u64 = 0x1000;
#[derive(Clone, Copy, PartialEq)]
enum Node {
    Root,
    Www,
    Hello,
    Library,
    Executable,
    NginxConfig,
    Pid,
    Lib,
}
impl Node {
    fn lookup(path: &[u8]) -> Option<Self> {
        match path {
            b"/" => Some(Self::Root),
            b"/www" | b"/www/" => Some(Self::Www),
            b"/lib" | b"/lib/" if !LIBRARY.is_empty() => Some(Self::Lib),
            b"/lib/python312.zip" if !LIBRARY.is_empty() => Some(Self::Library),
            b"/node" if option_env!("LINUX_EXECUTABLE") == Some("node") => Some(Self::Executable),
            b"/nginx.conf" if option_env!("LINUX_EXECUTABLE") == Some("nginx") => {
                Some(Self::NginxConfig)
            }
            b"/nginx.pid" if option_env!("LINUX_EXECUTABLE") == Some("nginx") => Some(Self::Pid),
            b"/www/hello.txt" => Some(Self::Hello),
            _ => None,
        }
    }
    fn inode(self) -> u64 {
        match self {
            Self::Executable => 10,
            Self::NginxConfig => 11,
            Self::Pid => 12,
            Self::Root => 1,
            Self::Www => 2,
            Self::Hello => 3,
            Self::Library => 8,
            Self::Lib => 9,
        }
    }
    fn contents(self) -> Option<&'static [u8]> {
        match self {
            Self::Hello => Some(HELLO),
            Self::NginxConfig => Some(include_bytes!("../linux/cloud/nginx.conf")),
            Self::Library => Some(&LIBRARY),
            _ => None,
        }
    }
    fn mode(self) -> u32 {
        if self == Self::Pid {
            0o100600
        } else if self == Self::Executable {
            0o100555
        } else if self.contents().is_some() {
            0o100444
        } else {
            0o40555
        }
    }
}
#[derive(Clone, Copy)]
struct Open {
    node: Node,
    pos: usize,
    cloexec: bool,
    writable: bool,
}
pub struct Files {
    handles: [Option<Open>; 4],
    pid: [u8; 32],
    pid_len: usize,
}
impl Files {
    pub fn new() -> Self {
        Self {
            handles: [None; 4],
            pid: [0; 32],
            pid_len: 0,
        }
    }
    fn index(fd: u64) -> usize {
        fd.wrapping_sub(FILE_FD) as usize
    }
    pub fn open(&mut self, dir: u64, path: &[u8], flags: u64) -> i64 {
        if dir as u32 != AT_FDCWD {
            return -2;
        }
        let Some(node) = Node::lookup(path) else {
            return -2;
        };
        // Linux O_NONBLOCK, O_LARGEFILE, O_DIRECTORY, O_CLOEXEC.
        let writable = if node == Node::Pid {
            2 | 0x40 | 0x200
        } else {
            0
        };
        if flags & !(writable | 0x800 | 0x8000 | 0x10000 | 0x80000) != 0 {
            return -30;
        }
        if flags & 0x10000 != 0 && node.mode() & 0o170000 != 0o040000 {
            return -20;
        }
        let Some(i) = self.handles.iter().position(Option::is_none) else {
            return -24;
        };
        if node == Node::Pid && flags & 0x200 != 0 {
            self.pid_len = 0;
            self.pid.fill(0);
        }
        self.handles[i] = Some(Open {
            node,
            writable: flags & 3 == 2,
            pos: 0,
            cloexec: flags & 0x80000 != 0,
        });
        (FILE_FD + i as u64) as i64
    }
    pub fn close(&mut self, fd: u64) -> i64 {
        if self
            .handles
            .get_mut(Self::index(fd))
            .and_then(Option::take)
            .is_some()
        {
            0
        } else {
            -9
        }
    }
    fn handle(&mut self, fd: u64) -> Result<&mut Open, i64> {
        self.handles
            .get_mut(Self::index(fd))
            .and_then(Option::as_mut)
            .ok_or(-9)
    }
    pub fn cloexec(&mut self, fd: u64) -> Option<&mut bool> {
        Some(&mut self.handle(fd).ok()?.cloexec)
    }
    pub fn read(&mut self, fd: u64, out: &mut [u8]) -> Result<usize, i64> {
        let h = self.handle(fd)?;
        // pkg-fetch opens and closes its own executable during bootstrap.
        // The ELF bytes belong to the loader, outside the file server VM.
        if h.node == Node::Executable {
            return Err(-95);
        }
        let file = h.node.contents().ok_or(-21)?;
        let rest = file.get(h.pos..).unwrap_or_default();
        let n = rest.len().min(out.len());
        out[..n].copy_from_slice(&rest[..n]);
        h.pos += n;
        Ok(n)
    }
    pub fn pread(&mut self, fd: u64, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
        let node = self.handle(fd)?.node;
        if offset > i64::MAX as u64 {
            return Err(-22);
        }
        let bytes = if node == Node::Pid {
            &self.pid[..self.pid_len]
        } else {
            node.contents().ok_or(-22)?
        };
        let rest = bytes.get(offset as usize..).unwrap_or_default();
        let n = out.len().min(rest.len());
        out[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
    pub fn pwrite(&mut self, fd: u64, offset: u64, data: &[u8]) -> Result<usize, i64> {
        let h = self.handle(fd)?;
        if h.node != Node::Pid || !h.writable {
            return Err(-9);
        }
        let start = offset as usize;
        let end = start.checked_add(data.len()).ok_or(-27)?;
        self.pid
            .get_mut(start..end)
            .ok_or(-27)?
            .copy_from_slice(data);
        self.pid_len = self.pid_len.max(end);
        Ok(data.len())
    }
    pub fn mkdir(path: &[u8]) -> i64 {
        if Node::lookup(path).is_some() {
            -17
        } else {
            -30
        }
    }
    pub fn readlink(path: &[u8]) -> i64 {
        // This filesystem has no symlinks. The loader supplies /python as argv[0].
        if path == b"/python" || Node::lookup(path).is_some() {
            -22
        } else {
            -2
        }
    }
    pub fn seek(&mut self, fd: u64, offset: i64, whence: u64) -> i64 {
        let h = match self.handle(fd) {
            Ok(h) => h,
            Err(e) => return e,
        };
        let Some(file) = h.node.contents() else {
            return -22;
        };
        let base = match whence {
            0 => 0,
            1 => h.pos,
            2 => file.len(),
            _ => return -22,
        };
        let Some(pos) = (base as i64).checked_add(offset).filter(|p| *p >= 0) else {
            return -22;
        };
        h.pos = pos as usize;
        pos
    }
    pub fn entries(&mut self, fd: u64, out: &mut [u8]) -> Result<usize, i64> {
        let h = self.handle(fd)?;
        let children: &[(Node, &[u8])] = match h.node {
            Node::Lib => &[
                (Node::Lib, b"."),
                (Node::Root, b".."),
                (Node::Library, b"python312.zip"),
            ],
            Node::Root if option_env!("LINUX_EXECUTABLE") == Some("node") => &[
                (Node::Root, b"."),
                (Node::Root, b".."),
                (Node::Www, b"www"),
                (Node::Executable, b"node"),
            ],
            Node::Root if !LIBRARY.is_empty() => &[
                (Node::Root, b"."),
                (Node::Root, b".."),
                (Node::Www, b"www"),
                (Node::Lib, b"lib"),
            ],
            Node::Root => &[(Node::Root, b"."), (Node::Root, b".."), (Node::Www, b"www")],
            Node::Www => &[
                (Node::Www, b"."),
                (Node::Root, b".."),
                (Node::Hello, b"hello.txt"),
            ],
            Node::NginxConfig | Node::Pid | Node::Hello | Node::Library | Node::Executable => {
                return Err(-20)
            }
        };
        let mut used = 0;
        for &(node, name) in &children[h.pos..] {
            // linux_dirent64, including a NUL name and alignment padding.
            let n = (19 + name.len() + 1).next_multiple_of(8);
            let Some(entry) = out.get_mut(used..used + n) else {
                if used == 0 {
                    return Err(-22);
                } else {
                    break;
                }
            };
            entry.fill(0);
            entry[..8].copy_from_slice(&node.inode().to_ne_bytes());
            entry[8..16].copy_from_slice(&((h.pos + 1) as i64).to_ne_bytes());
            entry[16..18].copy_from_slice(&(n as u16).to_ne_bytes());
            entry[18] = if node.mode() & 0o170000 == 0o100000 {
                8
            } else {
                4
            };
            entry[19..19 + name.len()].copy_from_slice(name);
            used += n;
            h.pos += 1;
        }
        Ok(used)
    }
    pub fn stat(&self, dir: u64, path: &[u8], flags: u64, out: &mut [u8]) -> i64 {
        let (inode, mode, len) = if dir < 3 && path.is_empty() && flags == AT_EMPTY_PATH {
            (4 + dir, 0o10600, 0)
        } else {
            let node = if path.is_empty() && flags == AT_EMPTY_PATH {
                let Some(Some(h)) = self.handles.get(Self::index(dir)) else {
                    return -9;
                };
                h.node
            } else if dir as u32 == AT_FDCWD && flags == 0 {
                let Some(n) = Node::lookup(path) else {
                    return -2;
                };
                n
            } else {
                return -2;
            };
            (
                node.inode(),
                node.mode(),
                if node == Node::Executable {
                    option_env!("NODE_FILE_SIZE")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0)
                } else {
                    node.contents().map_or(0, |v| v.len() as u64)
                },
            )
        };
        out.fill(0);
        out[8..16].copy_from_slice(&inode.to_ne_bytes());
        out[16..24].copy_from_slice(&1u64.to_ne_bytes());
        out[24..28].copy_from_slice(&mode.to_ne_bytes());
        out[48..56].copy_from_slice(&len.to_ne_bytes());
        out[56..64].copy_from_slice(&4096u64.to_ne_bytes());
        0
    }
}
