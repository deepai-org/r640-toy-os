// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

#[derive(Default)]
#[repr(C, align(16))]
pub struct ThreadContext {
    pub tid: u64,
    pub clear_tid: u64,
    pub signal_mask: u64,
    pub signal_set: u64,
}

// x86-64 kernel_sigaction: handler, flags, restorer, and one signal-mask word.
pub type SignalAction = [u8; 32];
pub const SIGNAL_COUNT: usize = 64;
pub fn action_offset(signal: u64, installing: bool) -> Option<usize> {
    if installing && matches!(signal, 9 | 19) { return None; }
    let index = usize::try_from(signal.checked_sub(1)?).ok()?;
    (index < SIGNAL_COUNT).then(|| index * size_of::<SignalAction>())
}

pub const USER_ID: u32 = 65534;
pub fn handles(nr: u64) -> bool { matches!(nr, 39 | 102 | 104 | 107 | 108 | 117 | 119 | 186 | 218) }

pub fn dispatch(arg: u64, effective: u32, saved: u32, nr: u64, thread: &mut ThreadContext) -> i64 {
    match nr {
        14 => {
            thread.signal_mask = match arg {
                0 => thread.signal_mask | thread.signal_set,
                1 => thread.signal_mask & !thread.signal_set,
                2 => thread.signal_set,
                _ => return -22,
            };
            0
        }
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
    let mut thread = ThreadContext { signal_mask: 3, signal_set: 6, ..Default::default() };
    for (how, result, mask) in [(0, 0, 7), (1, 0, 1), (2, 0, 6), (3, -22, 6)] {
        assert_eq!(dispatch(how, 0, 0, 14, &mut thread), result);
        assert_eq!(thread.signal_mask, mask);
    }
}
