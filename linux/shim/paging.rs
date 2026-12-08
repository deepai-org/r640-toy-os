// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

// Guest physical address. Each workload EPT backs this page with its own RAM.
pub const PROCESS_ROOT: usize = 0x85000;

pub const DIRECTORY_PAGES: usize = 3;
const PAGE: usize = 4096;
pub type Directories = [[u64; 512]; DIRECTORY_PAGES];

// The bootstrap identity map covers one PDPT slot. Keep the leaf-table
// links (including JIT aliases) and give each upper level private backing.
pub fn initialize(process: &mut Directories, bootstrap: &Directories) {
    let [pml4, pdpt, directory] = process;
    directory.copy_from_slice(&bootstrap[2]);
    const TABLE_FLAGS: u64 = 0x27; // present, writable, user, accessed
    pdpt[0] = (PROCESS_ROOT + 2 * PAGE) as u64 | TABLE_FLAGS;
    pml4[0] = (PROCESS_ROOT + PAGE) as u64 | TABLE_FLAGS;
}
