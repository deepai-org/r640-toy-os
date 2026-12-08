// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

// Guest physical address. Each workload EPT backs this page with its own RAM.
pub const PROCESS_ROOT: usize = 0x85000;

pub const DIRECTORY_PAGES: usize = 3;
const PAGE: usize = 4096;
pub type Directories = [[u64; 512]; DIRECTORY_PAGES];

// Each ordinary leaf table covers 2 MiB. The optional JIT slot uses a
// separate leaf table. All of these addresses are guest physical.
pub fn initialize(process: &mut Directories, banks: usize, jit_slot: usize) -> Option<()> {
    let [pml4, pdpt, directory] = process;
    const FLAGS: u64 = 0x27;
    const FIRST_LEAF: usize = 0x6000;
    const JIT_LEAF: usize = 0x50000;
    if banks == 0 || banks > (JIT_LEAF - FIRST_LEAF) / PAGE
        || jit_slot != 0 && !(banks..directory.len()).contains(&jit_slot) {
        return None;
    }
    let ordinary = directory.get_mut(..banks)?;
    for (i, pde) in ordinary.iter_mut().enumerate() {
        *pde = (FIRST_LEAF + i * PAGE) as u64 | FLAGS;
    }
    if jit_slot != 0 {
        *directory.get_mut(jit_slot)? = JIT_LEAF as u64 | FLAGS;
    }
    pdpt[0] = (PROCESS_ROOT + 2 * PAGE) as u64 | FLAGS;
    pml4[0] = (PROCESS_ROOT + PAGE) as u64 | FLAGS;
    Some(())
}

#[test]
fn invalid_layout_keeps_root_unpublished() {
    for (banks, slot) in [(0, 0), (usize::MAX, 0), (64, 63), (64, 512)] {
        let mut dirs = [[0; 512]; DIRECTORY_PAGES];
        assert_eq!(initialize(&mut dirs, banks, slot), None);
        assert!(dirs.iter().flatten().all(|&e| e == 0));
    }
}
