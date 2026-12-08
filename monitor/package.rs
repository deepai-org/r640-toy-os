#![forbid(unsafe_code)]
use super::memory::{workload::FILES, Ram};
use super::socket_abi::{CLOSE, NEWFSTATAT, OPENAT, PREAD, READ, STAT_BYTES};
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

// This range sits between the sibling filesystem and epoll descriptor ranges.
const FIRST: usize = 24;
pub struct Descriptors {
    files: [AtomicUsize; 8],
    offsets: [AtomicUsize; 8],
}
impl Descriptors {
    pub const fn new() -> Self {
        Self {
            files: [const { AtomicUsize::new(0) }; 8],
            offsets: [const { AtomicUsize::new(0) }; 8],
        }
    }
}

fn name_at(ram: &Ram, ptr: usize, out: &mut [u8]) -> Option<usize> {
    for i in 0..out.len() {
        let address = ptr.checked_add(i)?;
        if !ram.user_range(address, 1, false) || !ram.read(address, &mut out[i..=i]) {
            return None;
        }
        if out[i] == 0 {
            return Some(i);
        }
    }
    None
}

pub fn syscall(ram: &Ram, nr: u64, args: [u64; 6]) -> Option<Result<usize, i32>> {
    if FILES.is_empty() {
        return None;
    }
    let [a, b, c, d, e, f] = args;
    let table = &ram.6;
    if nr == OPENAT && a as i32 == -100 {
        let mut path = [0; 256];
        let n = name_at(ram, b as usize, &mut path)?;
        let index = FILES
            .iter()
            .position(|(name, _)| name.as_bytes() == &path[..n])?;
        if c & !(0x80000 | 0x8000) != 0 {
            return Some(Err(13));
        }
        let Some(i) = table.files.iter().position(|fd| fd.load(Relaxed) == 0) else {
            return Some(Err(24));
        };
        table.offsets[i].store(0, Relaxed);
        table.files[i].store(index + 1, Relaxed);
        return Some(Ok(FIRST + i));
    }
    let fd = if nr == 9 { e } else { a };
    let i = (fd as usize).checked_sub(FIRST)?;
    let entry = table.files.get(i)?;
    let index = entry.load(Relaxed).checked_sub(1)?;
    let data = FILES.get(index)?.1;
    Some(match nr {
        CLOSE => {
            entry.store(0, Relaxed);
            Ok(0)
        }
        READ | PREAD => {
            let offset = if nr == READ {
                table.offsets[i].load(Relaxed)
            } else {
                d as usize
            };
            let bytes = data.get(offset..).unwrap_or(&[]);
            let n = bytes.len().min(c as usize);
            if !ram.user_range(b as usize, n, true) {
                Err(14)
            } else {
                ram.write(b as usize, &bytes[..n]);
                if nr == READ {
                    table.offsets[i].store(offset.saturating_add(n), Relaxed);
                }
                Ok(n)
            }
        }
        5 | NEWFSTATAT => {
            let ptr = if nr == 5 { b } else { c } as usize;
            if nr == NEWFSTATAT && (d != 0x1000 || name_at(ram, b as usize, &mut [0]) != Some(0)) {
                Err(22)
            } else if !ram.user_range(ptr, STAT_BYTES, true) {
                Err(14)
            } else {
                let mut stat = [0u8; STAT_BYTES];
                stat[..8].copy_from_slice(&2u64.to_le_bytes());
                stat[8..16].copy_from_slice(&(index as u64 + 1).to_le_bytes());
                stat[16..24].copy_from_slice(&1u64.to_le_bytes());
                stat[24..28].copy_from_slice(&0o100444u32.to_le_bytes());
                stat[48..56].copy_from_slice(&(data.len() as u64).to_le_bytes());
                stat[56..64].copy_from_slice(&4096u64.to_le_bytes());
                ram.write(ptr, &stat);
                Ok(0)
            }
        }
        9 if d & !(0x10 | 0x800) == 2 && matches!(c, 1 | 3 | 5) => ram.map_file(
            data,
            f as usize,
            a as usize,
            b as usize,
            c as u8,
            d & 0x10 != 0,
        ),
        9 => Err(22),
        _ => return None,
    })
}
