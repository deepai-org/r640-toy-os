#![forbid(unsafe_code)]
// Order matches the five VM image slots. Linux threads inherit one VM policy.
pub const CORES: usize = match option_env!("SMP") {
    Some(mode) if matches!(mode.as_bytes(), b"pool") => {
        settings(option_env!("SMP_CORES"), [5])[0] as usize
    }
    Some(mode) if matches!(mode.as_bytes(), b"0") => 1,
    _ => 5,
};
const _: () = assert!(CORES > 0 && CORES <= 32);
const ALL: u32 = u32::MAX >> (32 - CORES);
pub const MASKS: [u32; 5] = settings(option_env!("VM_CPU_MASKS"), [ALL, ALL, 1, ALL, ALL]);
pub const QUANTA: [u32; 5] = settings(option_env!("VM_QUANTA"), [64000; 5]);
const _: () = {
    let mut i = 0;
    while i < 5 {
        assert!(MASKS[i] > 0 && MASKS[i] <= ALL && QUANTA[i] > 0);
        i += 1;
    }
    assert!(MASKS[2] == 1); // NIC MMIO handle belongs to the boot core.
};

const fn settings<const N: usize>(text: Option<&str>, default: [u32; N]) -> [u32; N] {
    let Some(text) = text else {
        return default;
    };
    if text.is_empty() {
        return default;
    }
    let bytes = text.as_bytes();
    let mut result = [0u32; N];
    let (mut i, mut slot, mut digits) = (0, 0, false);
    while i < bytes.len() {
        let b = bytes[i];
        if b == b',' {
            assert!(digits && slot + 1 < N);
            slot += 1;
            digits = false;
        } else {
            assert!(b.is_ascii_digit());
            let Some(n) = result[slot].checked_mul(10) else {
                panic!("scheduling value too large");
            };
            let Some(n) = n.checked_add((b - b'0') as u32) else {
                panic!("scheduling value too large");
            };
            result[slot] = n;
            digits = true;
        }
        i += 1;
    }
    assert!(digits && slot + 1 == N);
    result
}
