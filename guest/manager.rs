#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
#[path = "../monitor/manager_abi.rs"]
mod abi;
#[path = "policy.rs"]
mod policy;
use core::arch::x86_64::__cpuid_count;

pub fn run() -> ! {
    for (slot, &quantum) in policy::QUANTA.iter().enumerate() {
        let mask = match option_env!("SMP") {
            Some("pool") => policy::MASKS[slot],
            Some("1" | "cross") => [4, 2, 1, 8, 16][slot],
            _ => 1,
        };
        let capacity = __cpuid_count(abi::CAPACITY + slot as u32, 0).eax;
        let count = capacity.min(policy::VCPUS[slot]);
        for (op, value) in [(abi::SET_AFFINITY, mask), (abi::SET_QUANTUM, quantum), (abi::SET_COUNT, count)] {
            assert_eq!(__cpuid_count(op + slot as u32, value).eax, 0);
        }
    }
    __cpuid_count(abi::READY, 0);
    panic!()
}
