#![forbid(unsafe_code)]
use super::{
    channel::Received,
    memory::{socket_endpoint, Ram},
    socket_abi::*,
    vmx,
};

#[derive(Clone, Copy)]
enum Reply {
    Scalar,
    Write { capacity: usize },
    Read { dst: usize, capacity: usize },
}
pub struct Process {
    // A blocked syscall yields to the other guests, including on one CPU.
    pending: Option<Reply>,
}
impl Process {
    pub const fn new() -> Self {
        Self { pending: None }
    }
    pub fn ready(&mut self, ram: &Ram, result: &mut u64) -> bool {
        if self.pending.is_none() {
            return true;
        }
        let mut response = [0; 8 + LIMIT];
        let received = socket_endpoint().receive(&mut response);
        self.complete(ram, result, received, &response)
    }

    fn complete(&mut self, ram: &Ram, result: &mut u64, received: Received, buffer: &[u8]) -> bool {
        if received == Received::Empty {
            return false;
        }
        let Some(expected) = self.pending.take() else {
            return true;
        };
        *result = (-5i64) as u64; // EIO unless the complete reply validates.
        let Received::Message(size) = received else {
            return true;
        };
        let Some(bytes) = buffer.get(..size) else {
            return true;
        };
        let Some(ret) = word(bytes, 0).map(|v| v as i64) else {
            return true;
        };
        let data = &bytes[8..];
        let valid = if ret < 0 {
            ret >= -4095 && data.is_empty()
        } else {
            match expected {
                Reply::Read { dst, capacity } => {
                    if data.len() != ret as usize
                        || data.len() > capacity
                        || !ram.user_range(dst, data.len(), true)
                    {
                        return true;
                    }
                    if !data.is_empty() {
                        ram.write(dst, data);
                    }
                    true
                }
                Reply::Write { capacity } => data.is_empty() && ret as usize <= capacity,
                Reply::Scalar => data.is_empty(),
            }
        };
        if valid {
            *result = ret as u64;
        }
        true
    }
    pub fn call(&mut self, ram: &Ram, gpr: &mut [u64; 15]) -> Option<bool> {
        let (nr, a, b, c) = (gpr[0], gpr[5], gpr[4], gpr[3]); // RAX, RDI, RSI, RDX
        let mut args = [nr, a, b, c];
        let mut packet = [0; HEADER + LIMIT];
        let mut size = HEADER;
        let mut expected = Reply::Scalar;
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
                        expected = Reply::Read {
                            dst: b as usize,
                            capacity: count,
                        };
                    } else {
                        if nr == WRITE {
                            expected = Reply::Write { capacity: count };
                        }
                        if count != 0 {
                            ram.read(b as usize, &mut packet[HEADER..HEADER + count]);
                            size += count;
                        }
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
            self.pending = Some(expected);
        } else {
            gpr[0] = (-11i64) as u64;
        }
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static RAM: Ram = Ram::new();

    #[test]
    fn pending_syscall_waits_only_for_an_empty_mailbox() {
        let mut process = Process {
            pending: Some(Reply::Scalar),
        };
        let mut result = 17;
        assert!(!process.complete(&RAM, &mut result, Received::Empty, &[]));
        assert!(process.pending.is_some());
        assert_eq!(result, 17);
        assert!(process.complete(&RAM, &mut result, Received::Invalid, &[]));
        assert!(process.pending.is_none());
        assert_eq!(result as i64, -5);
        assert!(process.ready(&RAM, &mut result));
    }

    #[test]
    fn syscall_reply_must_match_the_pending_operation() {
        let read = Reply::Read {
            dst: 0,
            capacity: 4,
        };
        for (expected, ret, bytes, want) in [
            (read, 500i64, 0, -5),
            (read, 1, 0, -5),
            (read, 1, 2, -5),
            (read, 5, 5, -5),
            (read, 0, 0, 0),
            (read, -9, 0, -9),
            (read, -9, 1, -5),
            (read, -4096, 0, -5),
            (
                Reply::Read {
                    dst: usize::MAX,
                    capacity: 0,
                },
                1,
                0,
                -5,
            ),
            (Reply::Scalar, 3, 0, 3),
            (Reply::Scalar, 1, 1, -5),
            (Reply::Write { capacity: 2 }, 2, 0, 2),
            (Reply::Write { capacity: 2 }, 3, 0, -5),
        ] {
            let mut process = Process {
                pending: Some(expected),
            };
            let mut packet = [0; 16];
            packet[..8].copy_from_slice(&ret.to_le_bytes());
            let mut result = 0;
            assert!(process.complete(&RAM, &mut result, Received::Message(8 + bytes), &packet));
            assert!(process.pending.is_none());
            assert_eq!(result as i64, want);
        }
    }

    #[test]
    fn only_allowlisted_syscall_numbers_reach_ipc_or_local_handlers() {
        use super::super::channel::{Direction, Endpoint};
        use super::super::{
            channel::Role,
            memory::{Ept, STACK_TOP},
        };
        static MAPPED: Ram = Ram::new();
        Ept::new()
            .init(&MAPPED, Role::Linux, include_bytes!(env!("LINUX_HTTPD")))
            .unwrap();
        let dst = STACK_TOP - 512;
        let endpoint = socket_endpoint();
        let kernel = Endpoint {
            outbound: Direction::SocketReturn,
            own: endpoint.peer,
            peer: endpoint.own,
        };
        for nr in (0..=1024).chain([0x4000_0000, u64::MAX]) {
            let mut process = Process::new();
            let mut regs = [0; 15];
            regs[0] = nr;
            if nr == 49 {
                regs[4] = dst as u64;
                regs[3] = 16;
            }
            if nr == 158 {
                regs[5] = 0x1002;
                regs[4] = dst as u64;
            }
            if nr == 0 {
                regs[4] = dst as u64;
                regs[3] = 4;
            }
            let alive = process.call(&MAPPED, &mut regs).unwrap();
            let mut wire = [0; HEADER + 16];
            let received = kernel.receive(&mut wire);
            // Use independent x86-64 ABI numbers as the allowlist oracle.
            match nr {
                0 | 1 | 3 | 41 | 43 | 49 | 50 => {
                    assert!(alive && process.pending.is_some());
                    assert_eq!(
                        received,
                        Received::Message(if nr == 49 { HEADER + 16 } else { HEADER })
                    );
                    assert_eq!(word(&wire, 0), Some(nr));
                    if nr == 0 {
                        assert!(!process.ready(&MAPPED, &mut regs[0]));
                        let mut reply = [0; 10];
                        reply[..8].copy_from_slice(&2u64.to_le_bytes());
                        reply[8..].copy_from_slice(b"ok");
                        assert!(kernel.send(&reply));
                        assert!(process.ready(&MAPPED, &mut regs[0]));
                        assert_eq!(regs[0], 2);
                        let mut bytes = [0; 4];
                        MAPPED.read(dst, &mut bytes);
                        assert_eq!(&bytes, b"ok\0\0");
                    }
                }
                _ => {
                    assert_eq!(received, Received::Empty);
                    assert!(process.pending.is_none());
                    match nr {
                        158 => assert!(alive && regs[0] == 0),
                        218 => assert!(alive && regs[0] == 1),
                        60 | 231 => assert!(!alive),
                        _ => assert!(alive && regs[0] as i64 == -38, "syscall {nr}"),
                    }
                }
            }
        }
    }
}
