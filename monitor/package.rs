#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
use super::memory::{workload::FILES, Ram};
use super::socket_abi::{CLOSE, OPENAT, PREAD, READ};
use core::sync::atomic::{AtomicUsize, Ordering::{Acquire, AcqRel, Relaxed, Release}};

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

    fn open(&self, index: usize) -> Result<usize, i32> {
        // Reserve before initializing the cursor. Readers cannot resolve the
        // reserved sentinel to a package entry.
        let i = self.files.iter().position(|fd|
            fd.compare_exchange(0, usize::MAX, AcqRel, Relaxed).is_ok()
        ).ok_or(24)?;
        self.offsets[i].store(0, Relaxed);
        self.files[i].store(index + 1, Release);
        Ok(FIRST + i)
    }
}

pub(super) fn name_at(ram: &Ram, ptr: usize, out: &mut [u8]) -> Option<usize> {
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

pub(super) fn descriptor(ram: &Ram, fd: u64) -> Option<(usize, usize)> {
    let i = (fd as usize).checked_sub(FIRST)?;
    let index = ram.6.files.get(i)?.load(Acquire).checked_sub(1)?;
    FILES.get(index)?;
    Some((i, index))
}

pub fn syscall(ram: &Ram, nr: u64, args: [u64; 6]) -> Option<Result<usize, i32>> {
    if FILES.is_empty() || !matches!(nr, OPENAT | CLOSE | READ | PREAD | 9) {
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
        return Some(table.open(index));
    }
    let fd = if nr == 9 { e } else { a };
    let (i, index) = descriptor(ram, fd)?;
    let entry = &table.files[i];
    let data = FILES.get(index)?.1;
    Some(match nr {
        CLOSE => {
            entry.store(0, Release);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_opens_get_distinct_descriptors() {
        let table = Descriptors::new();
        std::thread::scope(|scope| {
            let shared = &table;
            let workers: Vec<_> = (0..table.files.len())
                .map(|index| scope.spawn(move || shared.open(index).unwrap()))
                .collect();
            let mut used = [false; 8];
            for (index, worker) in workers.into_iter().enumerate() {
                let slot = worker.join().unwrap() - FIRST;
                assert!(!used[slot]);
                used[slot] = true;
                assert_eq!(table.files[slot].load(Acquire), index + 1);
            }
            assert_eq!(table.open(0), Err(24));
        });
    }
}
