#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
#[path = "../monitor/topology.rs"]
mod topology;
use topology::{settings, CORES};
const ALL: u32 = u32::MAX >> (32 - CORES);
pub const MASKS: [u32; 5] = settings(option_env!("VM_CPU_MASKS"), [ALL, ALL, 1, ALL, ALL]);
// Requests apply to advertised capacity; the monitor enforces each grant's bound.
pub const VCPUS: [u32; 5] = settings(option_env!("VM_VCPUS"), [u32::MAX; 5]);
pub const QUANTA: [u32; 5] = settings(option_env!("VM_QUANTA"), [64000; 5]);
const _: () = {
    let mut i = 0;
    while i < 5 {
        assert!(VCPUS[i] > 0 && MASKS[i] > 0 && MASKS[i] <= ALL && QUANTA[i] > 0);
        i += 1;
    }
    assert!(MASKS[2] == 1); // NIC MMIO handle belongs to the boot core.
};
