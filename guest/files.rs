#![forbid(unsafe_code)]
// Immutable filesystem. Each open descriptor has an independent cursor.
const HELLO: &[u8] = include_bytes!("../linux/python/www/hello.txt");
pub const FILE_FD: u64 = 16;
const AT_FDCWD: u32 = (-100i32) as u32;
const AT_EMPTY_PATH: u64 = 0x1000;
#[derive(Clone, Copy, PartialEq)]
enum Node {
    Root,
    Www,
    Hello,
}
impl Node {
    fn lookup(path: &[u8]) -> Option<Self> {
        match path {
            b"/" => Some(Self::Root),
            b"/www" | b"/www/" => Some(Self::Www),
            b"/www/hello.txt" => Some(Self::Hello),
            _ => None,
        }
    }
    fn inode(self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Www => 2,
            Self::Hello => 3,
        }
    }
    fn mode(self) -> u32 {
        if self == Self::Hello {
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
}
pub struct Files {
    handles: [Option<Open>; 4],
}
impl Files {
    pub fn new() -> Self {
        Self { handles: [None; 4] }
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
        if flags & !(0x800 | 0x8000 | 0x10000 | 0x80000) != 0 {
            return -30;
        }
        if flags & 0x10000 != 0 && node == Node::Hello {
            return -20;
        }
        let Some(i) = self.handles.iter().position(Option::is_none) else {
            return -24;
        };
        self.handles[i] = Some(Open {
            node,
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
        if h.node != Node::Hello {
            return Err(-21);
        }
        let n = out.len().min(HELLO.len() - h.pos);
        out[..n].copy_from_slice(&HELLO[h.pos..h.pos + n]);
        h.pos += n;
        Ok(n)
    }
    pub fn entries(&mut self, fd: u64, out: &mut [u8]) -> Result<usize, i64> {
        let h = self.handle(fd)?;
        let children: &[(Node, &[u8])] = match h.node {
            Node::Root => &[(Node::Root, b"."), (Node::Root, b".."), (Node::Www, b"www")],
            Node::Www => &[
                (Node::Www, b"."),
                (Node::Root, b".."),
                (Node::Hello, b"hello.txt"),
            ],
            Node::Hello => return Err(-20),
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
            entry[18] = if node == Node::Hello { 8 } else { 4 };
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
                if node == Node::Hello {
                    HELLO.len() as u64
                } else {
                    0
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
