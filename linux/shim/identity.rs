// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

#[derive(Default)]
#[repr(C, align(16))]
pub struct ThreadContext {
    pub tid: u64,
    pub clear_tid: u64,
    pub signal_mask: u64,
}

// x86-64 kernel_sigaction: handler, flags, restorer, and one signal-mask word.
pub type SignalAction = [u8; 32];
pub const SIGNAL_COUNT: usize = 64;
// Supervisor-only guest address, privately backed for each Linux VM.
pub const SIGNAL_ACTIONS: usize = 0x91000;
pub type Dispositions = [SignalAction; SIGNAL_COUNT];
pub fn action_offset(signal: u64, installing: bool) -> Option<usize> {
    if installing && matches!(signal, 9 | 19) { return None; }
    let index = usize::try_from(signal.checked_sub(1)?).ok()?;
    (index < SIGNAL_COUNT).then(|| index * size_of::<SignalAction>())
}

// Shim-only hypercall: copy in one optional user word, then copy out another.
pub const EXCHANGE_RECORD: u32 = 0x4000_a200;
pub const WRITE_PAIR: u32 = 0x4000_a400;
// ECX selects realtime (0) or elapsed (1). EDX:EAX returns seconds and EBX
// nanoseconds from the same sample. All-ones seconds indicates no sample.
pub const CLOCK_SAMPLE: u32 = 0x4000_a300;
pub const CLOCK_GETTIME: u64 = 228;
pub const TIME: u64 = 201;
pub fn clock_gettime(id: u64, dst: u64, sample: impl FnOnce(u32) -> (u64, u32),
    write: impl FnOnce(u64, u64, u64) -> bool) -> i64 {
    let source = match id { 0 => 0, 1 | 6 => 1, _ => return -22 };
    let (seconds, nanos) = sample(source);
    if seconds == u64::MAX { return -22; }
    if write(dst, seconds, u64::from(nanos)) { 0 } else { -14 }
}

#[test]
fn clock_ids_select_a_single_sample_and_propagate_copy_failures() {
    assert!(handles(CLOCK_GETTIME));
    for (id, source) in [(0, 0), (1, 1), (6, 1)] {
        assert_eq!(clock_gettime(id, 42, |s| { assert_eq!(s, source); (9, 17) },
            |dst, s, ns| (dst, s, ns) == (42, 9, 17)), 0);
    }
    assert_eq!(clock_gettime(1 << 32, 0, |_| panic!(), |_, _, _| panic!()), -22);
    assert_eq!(clock_gettime(0, 0, |_| (u64::MAX, 0), |_, _, _| panic!()), -22);
    assert_eq!(clock_gettime(1, 0, |_| (1, 0), |_, _, _| false), -14);
}

pub fn time(dst: u64, seconds: u64, write: impl FnOnce(u64, u64) -> bool) -> i64 {
    if seconds == u64::MAX { return -22; }
    if dst != 0 && !write(dst, seconds) { return -14; }
    seconds as i64
}

#[test]
fn time_optionally_copies_the_same_epoch_it_returns() {
    assert!(handles(TIME));
    assert_eq!(time(0, 1, |_, _| panic!()), 1);
    assert_eq!(time(42, 1, |dst, sec| (dst, sec) == (42, 1)), 1);
    for dst in [0x200000 - 4, u64::MAX] {
        assert_eq!(time(dst, 1, |_, _| false), -14);
    }
    assert_eq!(time(42, u64::MAX, |_, _| panic!()), -22);
}

pub const EXCHANGE_WORD: u32 = 0x4000_a100;

pub fn signal_mask(how: u64, input: u64, output: u64, size: u64, thread: &mut ThreadContext,
    exchange: impl FnOnce(u64, u64, u64) -> Option<u64>) -> i64 {
    if size != 8 { return -38; }
    if input != 0 && how > 2 { return -22; }
    let old = thread.signal_mask;
    let Some(set) = exchange(input, output, old) else { return -14 };
    if input != 0 {
        thread.signal_mask = match how { 0 => old | set, 1 => old & !set, _ => set };
    }
    0
}

pub const USER_ID: u32 = 65534;
pub fn handles(nr: u64) -> bool { matches!(nr, CLOCK_GETTIME | TIME | 13 | 14 | 39 | 102 | 104 | 107 | 108 | 117 | 119 | 186 | 218) }

pub fn dispatch(arg: u64, effective: u32, saved: u32, nr: u64, thread: &mut ThreadContext) -> i64 {
    match nr {
        39 => 1,
        186 => thread.tid as i64,
        218 => {
            thread.clear_tid = arg;
            thread.tid as i64
        }
        102 | 104 | 107 | 108 => i64::from(USER_ID),
        117 | 119 if [arg as u32, effective, saved].iter().all(|&id| matches!(id, USER_ID | u32::MAX)) => 0,
        117 | 119 => -1, // EPERM
        _ => -38,
    }
}

#[cfg(test)]
#[test]
fn changing_credentials_preserves_the_only_guest_identity() {
    for nr in [117, 119] {
        for ([real, effective, saved], expected) in [
            ([u32::MAX, USER_ID, u32::MAX], 0),
            ([USER_ID; 3], 0),
            ([0, USER_ID, USER_ID], -1),
            ([USER_ID, 0, USER_ID], -1),
            ([USER_ID, USER_ID, 0], -1),
        ] {
            assert!(handles(nr));
            assert_eq!(dispatch(u64::from(real), effective, saved, nr, &mut ThreadContext { tid: 1, ..ThreadContext::default() }), expected);
        }
    }
}

#[cfg(test)]
#[test]
fn sibling_threads_report_their_own_tid_and_the_same_pid() {
    for tid in [1, 2, 37] {
        let mut thread = ThreadContext { tid, ..ThreadContext::default() };
        assert!(handles(218));
        assert_eq!(dispatch(0x123456789, 0, 0, 218, &mut thread), tid as i64);
        assert_eq!(thread.clear_tid, 0x123456789);
        assert!(handles(186));
        assert_eq!(dispatch(0, 0, 0, 186, &mut thread), tid as i64);
        assert_eq!(dispatch(0, 0, 0, 39, &mut thread), 1);
    }
}


#[test]
fn signal_mask_updates_are_local_to_the_calling_thread() {
    let mut thread = ThreadContext { signal_mask: 3, ..Default::default() };
    for (how, result, mask) in [(0, 0, 7), (1, 0, 1), (2, 0, 6), (3, -22, 6)] {
        assert_eq!(signal_mask(how, 1, 2, 8, &mut thread, |_, _, _| Some(6)), result);
        assert_eq!(thread.signal_mask, mask);
    }
    assert_eq!(signal_mask(2, 1, 2, 8, &mut thread, |_, _, _| None), -14);
    assert_eq!(thread.signal_mask, 6);
    assert_eq!(signal_mask(99, 0, 2, 8, &mut thread, |_, _, old| Some(old)), 0);
}
