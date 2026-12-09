// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

pub const MAIN: u64 = 0;
pub const SHELL: u64 = 1;
pub const SQL_WRITER: u64 = 2;
pub const SQL_RECOVERY: u64 = 3;

/// Read-only inputs consumed by the shim before it starts userspace.
#[repr(C)]
#[derive(Default)]
pub struct Boot {
    pub image: [u64; 4], // PHDR, PHNUM, interpreter bias, program entry
    pub interpreter_entry: u64, // zero for a static image
    pub variant: u64,
    pub entropy: [u64; 2],
    pub paging: [usize; 2],
}

pub const INITIAL_SP: usize = 0x20_0000 - 8192;

impl Boot {
    pub fn first_pc(&self) -> Option<u64> {
        match (self.image[2], self.interpreter_entry) {
            (0, 0) if self.image[3] != 0 => Some(self.image[3]),
            (base, pc) if base != 0 && pc >= base && self.image[3] != 0 => Some(pc),
            _ => None,
        }
    }
}

#[cfg(test)]
#[test]
fn interpreter_runs_first_and_keeps_the_program_entry_for_auxv() {
    let mut boot = Boot { image: [0, 0, 0, 0x101000], ..Boot::default() };
    assert_eq!(boot.first_pc(), Some(0x101000));
    boot.image[2] = 0x500000;
    assert_eq!(boot.first_pc(), None);
    boot.interpreter_entry = 0x500180;
    assert_eq!(boot.first_pc(), Some(0x500180));
    assert_eq!(boot.image[3], 0x101000);
    boot.image[2] = 0;
    assert_eq!(boot.first_pc(), None);
}
