// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
core::arch::global_asm!(include_str!("entry.S"), options(att_syntax));

mod stack;
mod launch;

#[no_mangle]
pub extern "C" fn initial_stack(out: &mut [u64; stack::STACK_WORDS], boot: &[u64; 6], strings: &mut [u8; 7680]) -> bool {
    launch::prepare(boot, out.as_ptr() as usize, strings, out).is_some()
}
