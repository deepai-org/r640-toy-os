// SPDX-License-Identifier: GPL-2.0-only
#![no_std]
mod boot;
mod identity;
core::arch::global_asm!(include_str!("entry.S"), signal_actions = const identity::SIGNAL_ACTIONS, exchange_record = const identity::EXCHANGE_RECORD, write_pair = const identity::WRITE_PAIR, exchange_word = const identity::EXCHANGE_WORD, process_root = const paging::PROCESS_ROOT, user_sp = const boot::INITIAL_SP, first_table = const paging::FIRST_USER_TABLE, shape = const core::mem::offset_of!(boot::Boot, paging), options(att_syntax));

mod paging;
mod stack;

#[no_mangle]
pub extern "C" fn initial_address_space(root: &mut paging::Directories, shape: &[usize; 4]) -> usize {
    let physical = root.as_ptr() as usize; // The bootstrap page table identity-maps the directories.
    if shape[0] != paging::FIRST_USER_TABLE { return 0; }
    paging::initialize(root, physical, shape).unwrap_or(0)
}
mod launch;

#[no_mangle]
pub extern "C" fn startup_stack_writable(table: &paging::LeafTable) -> bool {
    paging::writable_identity_range(table, boot::INITIAL_SP, core::mem::size_of::<launch::InitialStack>())
}

#[no_mangle]
pub extern "C" fn initial_stack(out: &mut launch::InitialStack, boot: &boot::Boot, dispositions: &mut identity::Dispositions, first: &mut identity::ThreadContext) -> u64 {
    *first = identity::ThreadContext { tid: 1, ..Default::default() };
    dispositions.fill(identity::SignalAction::default());
    out.initialize(boot).and_then(|()| boot.first_pc()).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn dispatch_shim_syscall(arg: u64, second: u64, third: u64, nr: u64, thread: &mut identity::ThreadContext, fourth: u64) -> i64 {
    if nr == identity::RT_SIGACTION {
        if fourth != 8 { return -22; }
        let Some(offset) = identity::action_offset(arg, second != 0) else { return -22 };
        unsafe extern "C" { fn exchange_record(input: u64, output: u64, offset: usize) -> u64; }
        // SAFETY: the assembly follows SysV and passes integer operands to the
        // monitor, which checks both user buffers and the private record offset.
        return if unsafe { exchange_record(second, third, offset) } == 0 { 0 } else { -14 };
    }
    if nr == identity::RT_SIGPROCMASK {
        return identity::signal_mask(arg, second, third, fourth, thread, exchange_user_word);
    }
    if nr == identity::TIME {
        let (seconds, _) = clock_sample(0);
        return identity::time(arg, seconds, |dst, value| exchange_user_word(0, dst, value).is_some());
    }
    if nr == identity::CLOCK_GETTIME {
        return identity::clock_gettime(arg, second, clock_sample, |dst, first, second| {
            unsafe extern "C" { fn write_pair(dst: u64, first: u64, second: u64) -> u64; }
            // SAFETY: the assembly accepts integer operands under SysV. The monitor
            // checks the entire destination in this VM before writing either word.
            unsafe { write_pair(dst, first, second) == 0 }
        });
    }
    identity::process_identity(arg, second as u32, third as u32, nr, thread)
}

fn exchange_user_word(input: u64, output: u64, old: u64) -> Option<u64> {
    unsafe extern "C" { fn exchange_word(input: u64, output: u64, old: u64, result: &mut u64) -> u64; }
    let mut result = 0;
    // SAFETY: the assembly follows SysV, writing one word to result. Only the
    // monitor interprets input/output as addresses, after checking guest access.
    (unsafe { exchange_word(input, output, old, &mut result) } == 0).then_some(result)
}

fn clock_sample(source: u32) -> (u64, u32) {
    let tick = core::arch::x86_64::__cpuid_count(identity::CLOCK_SAMPLE, source);
    (u64::from(tick.edx) << 32 | u64::from(tick.eax), tick.ebx)
}
