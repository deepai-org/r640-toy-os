// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

// The loader places the image facts, environment pointer (zero if absent),
// argument count and argument pointers in the private shim boot page.
pub const HEADER_WORDS: usize = 7;
pub const BOOT_WORDS: usize = 64;
pub const STACK_WORDS: usize = 48; // the random seed starts at byte 384

pub fn initialize(out: &mut [u64; STACK_WORDS], boot: &[u64; BOOT_WORDS]) -> Option<()> {
    let [phdr, phnum, interpreter, entry, random, env, argc] = *boot.first_chunk::<HEADER_WORDS>()?;
    let argc = usize::try_from(argc).ok()?;
    let args = boot.get(HEADER_WORDS..HEADER_WORDS.checked_add(argc)?)?;
    let env_slots = usize::from(env != 0);
    let vector = 3 + args.len() + env_slots;
    let user_id = u64::from(super::shim_syscalls::USER_ID);
    let aux = [
        [3, phdr], [4, 56], [5, phnum], [6, 4096], [7, interpreter],
        [9, entry], [25, random], [11, user_id], [12, user_id],
        [13, user_id], [14, user_id], [0, 0],
    ];
    if vector + aux.len() * 2 > out.len() { return None; }
    out[0] = argc as u64;
    for (slot, &arg) in out[1..].iter_mut().zip(args) { *slot = arg; }
    *out.get_mut(argc + 1)? = 0;
    if env != 0 { *out.get_mut(argc + 2)? = env; }
    *out.get_mut(vector - 1)? = 0;
    for (slot, pair) in out.get_mut(vector..)?.as_chunks_mut::<2>().0.iter_mut().zip(aux) {
        slot[0] = pair[0];
        slot[1] = pair[1];
    }
    Some(())
}

#[test]
fn full_stack_keeps_environment_and_auxiliary_vector_within_the_header() {
    let mut boot = [0; BOOT_WORDS];
    let mut out = [u64::MAX; STACK_WORDS];
    boot[5] = 0x1234;
    boot[6] = 20;
    boot[7..27].fill(0x9876);
    assert_eq!(initialize(&mut out, &boot), Some(()));
    assert_eq!(out[0], 20);
    assert_eq!(&out[21..24], &[0, 0x1234, 0]);
    assert_eq!(&out[46..], &[0, 0]);
    for count in [21, u64::MAX] {
        boot[6] = count;
        let original = out;
        assert_eq!(initialize(&mut out, &boot), None);
        assert_eq!(out, original);
    }
}
