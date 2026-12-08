// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

// Guest physical address. Each workload EPT backs this page with its own RAM.
pub const PROCESS_ROOT: usize = 0x85000;

pub fn initialize(root: &mut [u64; 512], bootstrap: &[u64; 512]) {
    root.copy_from_slice(bootstrap);
}
