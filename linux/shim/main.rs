// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
core::arch::global_asm!(include_str!("entry.S"), options(att_syntax));

// The monitor supplies the mapped ELF layout and a 24-word writable range on
// this process's initial stack. The entry stub passes disjoint references.
#[no_mangle]
pub extern "C" fn write_auxv(out: &mut [[u64; 2]; 12], image: &[u64; 5]) {
    let &[phdr, phnum, interpreter, entry, random] = image;
    const NOBODY: u64 = 65534;
    *out = [
        [3, phdr], [4, 56], [5, phnum], [6, 4096], [7, interpreter],
        [9, entry], [25, random], [11, NOBODY], [12, NOBODY],
        [13, NOBODY], [14, NOBODY], [0, 0],
    ];
}
