// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
core::arch::global_asm!(include_str!("entry.S"), options(att_syntax));

mod stack;

#[no_mangle]
pub extern "C" fn initial_stack(out: &mut [u64; stack::STACK_WORDS], boot: &[u64; stack::BOOT_WORDS]) -> bool {
    stack::initialize(out, boot).is_some()
}
