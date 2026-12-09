// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
mod boot;
mod identity;
core::arch::global_asm!(include_str!("entry.S"), process_root = const paging::PROCESS_ROOT, user_sp = const boot::INITIAL_SP, shape = const core::mem::offset_of!(boot::Boot, paging), options(att_syntax));

mod paging;
mod stack;

#[no_mangle]
pub extern "C" fn initial_address_space(root: &mut paging::Directories, shape: &[usize; 4]) -> usize {
    let physical = root.as_ptr() as usize; // The bootstrap page table identity-maps the directories.
    paging::initialize(root, physical, shape).unwrap_or(0)
}
mod launch;

#[no_mangle]
pub extern "C" fn initial_stack(out: &mut launch::InitialStack, boot: &boot::Boot) -> u64 {
    out.initialize(boot).and_then(|()| boot.first_pc()).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn identity_syscall(arg: u64, effective: u32, saved: u32, nr: u64, thread: &mut identity::ThreadContext) -> i64 {
    identity::dispatch(arg, effective, saved, nr, thread)
}
