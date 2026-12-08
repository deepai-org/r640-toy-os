// This file is included only in the opt-in benchmark image.
use core::arch::x86_64::__cpuid_count;
#[path = "../monitor/abi.rs"]
#[allow(dead_code)]
mod abi;

use core::sync::atomic::{
    AtomicU32,
    Ordering::{Acquire, Release},
};
fn shared(address: usize) -> &'static AtomicU32 {
    // Dedicated, aligned benchmark page. The EPT enforces one writer per word.
    unsafe { &*(address as *const AtomicU32) }
}
#[cfg(role = "app")]
pub fn serve(method: u8, kernel: &mut crate::link::Link) {
    if method >= 2 {
        shared(abi::REPLY_WORD).store(0, Release);
    }
    while !kernel.send(&[0; 12]) {}
    if method == 0 {
        return;
    }
    for expected in 1..=288 {
        if method == 1 {
            while __cpuid_count(abi::WORD_RECEIVE, 0).eax != expected {}
            while __cpuid_count(abi::WORD_SEND, expected).eax == 0 {}
        } else {
            while shared(abi::REQUEST_WORD).load(Acquire) != expected {
                if method == 2 {
                    core::hint::spin_loop();
                }
            }
            shared(abi::REPLY_WORD).store(expected, Release);
        }
    }
}

#[cfg(role = "kernel")]
fn time() -> u64 {
    use core::arch::x86_64::{_mm_lfence, _rdtsc};
    // Both timestamps are taken on the kernel vCPU. Serialize local execution.
    unsafe {
        _mm_lfence();
        let t = _rdtsc();
        _mm_lfence();
        t
    }
}

#[cfg(role = "kernel")]
pub fn measure(packet: &mut [u8], app: &mut crate::link::Link) -> bool {
    if &packet[..4] == b"cpus" {
        for i in 0..3 {
            packet[4 + 4 * i..8 + 4 * i]
                .copy_from_slice(&__cpuid_count(abi::PLACEMENT, i as u32).eax.to_le_bytes());
        }
        return true;
    }
    if &packet[..4] != b"bipc" || packet[4] > 3 {
        return false;
    }
    let method = packet[4];
    let mut mode = [0; 14];
    mode[8] = method;
    mode[10..].copy_from_slice(b"mode");
    if method >= 2 {
        shared(abi::REQUEST_WORD).store(0, Release);
    }
    while !app.send(&mode) {}
    while app.receive() != Some(&[0; 12][..]) {}
    let mut samples = [0u64; 256];
    let mut request = [0u8; 14];
    request[8..10].copy_from_slice(&4u16.to_le_bytes());
    request[10..].copy_from_slice(b"ping");
    for seq in 1..=288u32 {
        request[..4].copy_from_slice(&seq.to_le_bytes());
        let start = time();
        if method >= 2 {
            shared(abi::REQUEST_WORD).store(seq, Release);
            while shared(abi::REPLY_WORD).load(Acquire) != seq {
                if method == 2 {
                    core::hint::spin_loop();
                }
            }
        } else if method == 1 {
            while __cpuid_count(abi::WORD_SEND, seq).eax == 0 {}
            while __cpuid_count(abi::WORD_RECEIVE, 0).eax != seq {}
        } else {
            while !app.send(&request) {}
            loop {
                if let Some(reply) = app.receive() {
                    if reply.len() == 12 && reply[..8] == request[..8] && &reply[8..] == b"pong" {
                        break;
                    }
                }
            }
        }
        let elapsed = time().wrapping_sub(start);
        if seq > 32 {
            samples[(seq - 33) as usize] = elapsed;
        }
    }
    samples.sort_unstable();
    packet[..4].copy_from_slice(b"done");
    for (out, index) in packet[8..].chunks_exact_mut(8).zip([0, 127, 253, 255]) {
        out.copy_from_slice(&samples[index].to_le_bytes());
    }
    true
}
