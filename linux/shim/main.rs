// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
mod boot;
core::arch::global_asm!(include_str!("entry.S"), process_root = const paging::PROCESS_ROOT, user_sp = const boot::INITIAL_SP, shape = const core::mem::offset_of!(boot::Boot, paging), options(att_syntax));

mod paging;
mod stack;

#[no_mangle]
pub extern "C" fn initial_address_space(root: &mut paging::Directories, shape: &[usize; 2]) -> bool {
    paging::initialize(root, shape[0], shape[1]).is_some()
}
mod launch;

#[no_mangle]
pub extern "C" fn initial_stack(out: &mut launch::InitialStack, boot: &boot::Boot) -> u64 {
    out.initialize(boot).and_then(|()| boot.first_pc()).unwrap_or(0)
}
