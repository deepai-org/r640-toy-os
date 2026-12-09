#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
use super::memory::{workload::FILES, Ram};
use super::socket_abi::{PREAD, READ};
use super::channel::PackageSlots;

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

pub fn syscall(ram: &Ram, slots: &PackageSlots, nr: u64, args: [u64; 6]) -> Option<Result<usize, i32>> {
    if FILES.is_empty() || !matches!(nr, READ | PREAD | 9) {
        return None;
    }
    let [a, b, c, d, e, f] = args;
    let fd = if nr == 9 { e } else { a };
    let (index, pos) = slots.lookup(fd)?;
    let data = FILES.get(index)?.1;
    Some(match nr {
        READ | PREAD => {
            let offset = if nr == READ { pos as usize } else { d as usize };
            let bytes = data.get(offset..).unwrap_or(&[]);
            let n = bytes.len().min(c as usize);
            if !ram.user_range(b as usize, n, true) {
                Err(14)
            } else if nr == READ && slots.advance(fd, index, pos, n).is_none() {
                Err(11)
            } else {
                ram.write(b as usize, &bytes[..n]);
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
    fn close_and_reuse_reset_the_cursor_and_reject_stale_updates() {
        let slots = PackageSlots::new();
        let fd = slots.open(2).unwrap();
        assert_eq!(slots.advance(fd, 2, 0, 19), Some(()));
        assert_eq!(slots.lookup(fd), Some((2, 19)));
        assert!(slots.close(fd));
        assert!(!slots.close(fd));
        assert_eq!(slots.open(3), Some(fd));
        assert_eq!(slots.advance(fd, 2, 19, 1), None);
        assert_eq!(slots.lookup(fd), Some((3, 0)));
    }

    #[test]
    fn simultaneous_opens_get_distinct_descriptors() {
        let table = PackageSlots::new();
        std::thread::scope(|scope| {
            let shared = &table;
            let workers: Vec<_> = (0..8)
                .map(|index| scope.spawn(move || shared.open(index as u64).unwrap()))
                .collect();
            let mut used = [false; 8];
            for (index, worker) in workers.into_iter().enumerate() {
                let slot = (worker.join().unwrap() - super::super::channel::PACKAGE_FD) as usize;
                assert!(!used[slot]);
                used[slot] = true;
                assert_eq!(table.lookup(super::super::channel::PACKAGE_FD + slot as u64), Some((index, 0)));
            }
            assert_eq!(table.open(0), None);
        });
    }
}
