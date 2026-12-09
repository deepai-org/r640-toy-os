// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

pub const USER_ID: u32 = 65534;
pub fn handles(nr: u64) -> bool { matches!(nr, 39 | 102 | 104 | 107 | 108 | 117 | 119 | 186) }

pub fn dispatch(real: u32, effective: u32, saved: u32, nr: u64, tid: u32) -> i64 {
    match nr {
        39 => 1,
        186 => i64::from(tid),
        102 | 104 | 107 | 108 => i64::from(USER_ID),
        117 | 119 if [real, effective, saved].iter().all(|&id| matches!(id, USER_ID | u32::MAX)) => 0,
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
            assert_eq!(dispatch(real, effective, saved, nr, 1), expected);
        }
    }
}

#[cfg(test)]
#[test]
fn sibling_threads_report_their_own_tid_and_the_same_pid() {
    for tid in [1, 2, 37] {
        assert!(handles(186));
        assert_eq!(dispatch(0, 0, 0, 186, tid), i64::from(tid));
        assert_eq!(dispatch(0, 0, 0, 39, tid), 1);
    }
}
