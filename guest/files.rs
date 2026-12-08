#![forbid(unsafe_code)]
// Immutable files owned by the kernel guest. All offsets are private to it.
const HELLO: &[u8] = include_bytes!("../linux/python/www/hello.txt");
pub const FILE_FD: u64 = 16;
const AT_FDCWD: u32 = (-100i32) as u32;
const AT_EMPTY_PATH: u64 = 0x1000;

pub struct Files {
    offset: [Option<usize>; 4],
}
impl Files {
    pub fn new() -> Self {
        Self { offset: [None; 4] }
    }
    pub fn open(&mut self, dir: u64, path: &[u8], flags: u64) -> i64 {
        if dir as u32 != AT_FDCWD || path != b"/www/hello.txt" {
            return -2;
        }
        if flags & !0x80000 != 0 {
            return -30;
        } // EROFS
        let Some(i) = self.offset.iter().position(Option::is_none) else {
            return -24;
        };
        self.offset[i] = Some(0);
        (FILE_FD + i as u64) as i64
    }
    pub fn close(&mut self, fd: u64) -> i64 {
        if self
            .offset
            .get_mut(fd.wrapping_sub(FILE_FD) as usize)
            .and_then(Option::take)
            .is_some()
        {
            0
        } else {
            -9
        }
    }
    pub fn read(&mut self, fd: u64, out: &mut [u8]) -> Result<usize, i64> {
        let offset = self
            .offset
            .get_mut(fd.wrapping_sub(FILE_FD) as usize)
            .and_then(Option::as_mut)
            .ok_or(-9i64)?;
        let n = out.len().min(HELLO.len() - *offset);
        out[..n].copy_from_slice(&HELLO[*offset..*offset + n]);
        *offset += n;
        Ok(n)
    }
    // Linux x86-64 struct stat, with stable synthetic inode and permissions.
    pub fn stat(&self, dir: u64, path: &[u8], flags: u64, out: &mut [u8]) -> i64 {
        let (inode, mode, len): (u64, u32, u64) = match (dir as u32, path, flags) {
            (AT_FDCWD, b"/www/hello.txt", 0) => (2, 0o100444, HELLO.len() as u64),
            (AT_FDCWD, b"/www" | b"/", 0) => (1, 0o40555, 0),
            (0..=2, b"", AT_EMPTY_PATH) => (3 + dir, 0o10600, 0),
            (_, b"", AT_EMPTY_PATH)
                if self
                    .offset
                    .get(dir.wrapping_sub(FILE_FD) as usize)
                    .is_some_and(Option::is_some) =>
            {
                (2, 0o100444, HELLO.len() as u64)
            }
            (_, b"", AT_EMPTY_PATH) => return -9,
            _ => return -2,
        };
        out.fill(0);
        out[8..16].copy_from_slice(&inode.to_le_bytes());
        out[16..24].copy_from_slice(&1u64.to_le_bytes());
        out[24..28].copy_from_slice(&mode.to_le_bytes());
        out[48..56].copy_from_slice(&len.to_le_bytes());
        out[56..64].copy_from_slice(&4096u64.to_le_bytes());
        0
    }
}
