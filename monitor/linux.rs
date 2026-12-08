#![forbid(unsafe_code)]
use super::{
    memory::{socket_endpoint, Ram},
    socket_abi::*,
    vmx,
};

pub struct Process {
    // A blocked syscall yields to the other guests, including on one CPU.
    pending: Option<(usize, usize)>,
}
impl Process {
    pub const fn new() -> Self {
        Self { pending: None }
    }
    pub fn ready(&mut self, ram: &Ram, result: &mut u64) -> bool {
        let Some((dst, capacity)) = self.pending else {
            return true;
        };
        let mut response = [0; 8 + LIMIT];
        let Some(size) = socket_endpoint().receive(&mut response) else {
            return false;
        };
        self.pending = None;
        let ret = word(&response[..size], 0).unwrap_or((-5i64) as u64);
        let data = &response[8..size];
        if data.len() > capacity
            || (!data.is_empty()
                && (ret != data.len() as u64 || !ram.user_range(dst, data.len(), true)))
        {
            *result = (-5i64) as u64; // malformed peer reply: EIO
        } else {
            if !data.is_empty() {
                ram.write(dst, data);
            }
            *result = ret;
        }
        true
    }
    pub fn call(&mut self, ram: &Ram, gpr: &mut [u64; 15]) -> Option<bool> {
        let (nr, a, b, c) = (gpr[0], gpr[5], gpr[4], gpr[3]); // RAX, RDI, RSI, RDX
        let mut args = [nr, a, b, c];
        let mut packet = [0; HEADER + LIMIT];
        let mut size = HEADER;
        let mut dest = (0, 0);
        let error = match nr {
            // Native musl startup uses ARCH_SET_FS for its thread pointer.
            158 if a == 0x1002 && ram.user_range(b as usize, 1, true) => {
                vmx::linux_fs(b)?;
                gpr[0] = 0;
                return Some(true);
            }
            158 => Some(22),
            // One thread, no clone or futex waiters. 1 is its TID.
            218 => {
                gpr[0] = 1;
                return Some(true);
            }
            60 | 231 => return Some(false),
            SOCKET | LISTEN | CLOSE => None,
            ACCEPT if b == 0 && c == 0 => None,
            ACCEPT => Some(22),
            BIND if c != 16 => Some(22),
            BIND | READ | WRITE => {
                let count = usize::try_from(c.min(LIMIT as u64)).ok()?;
                if !ram.user_range(b as usize, count, nr == READ) {
                    Some(14)
                } else {
                    args[2] = 0;
                    args[3] = count as u64; // never forward a guest address
                    if nr == READ {
                        dest = (b as usize, count);
                    } else if count != 0 {
                        ram.read(b as usize, &mut packet[HEADER..HEADER + count]);
                        size += count;
                    }
                    None
                }
            }
            _ => Some(38), // ENOSYS
        };
        if let Some(errno) = error {
            gpr[0] = (-i64::from(errno)) as u64;
            return Some(true);
        }
        for (slot, arg) in packet[..HEADER].chunks_exact_mut(8).zip(args) {
            slot.copy_from_slice(&arg.to_le_bytes());
        }
        if socket_endpoint().send(&packet[..size]) {
            self.pending = Some(dest);
        } else {
            gpr[0] = (-11i64) as u64;
        }
        Some(true)
    }
}
