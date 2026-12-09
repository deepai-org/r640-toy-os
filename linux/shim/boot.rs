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
    pub variant: u64,
    pub entropy: [u64; 2],
    pub paging: [usize; 2],
}
