#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
#[path = "../monitor/manager_abi.rs"]
mod abi;
#[path = "policy.rs"]
mod policy;
#[allow(dead_code)]
#[path = "../linux/shim/boot.rs"]
mod boot;
use core::arch::x86_64::__cpuid_count;

fn grant_reply(mailbox: u32, vm: u32, slot: u32) {
    let binding = (abi::MAILBOX_BASE + mailbox) << 8 | slot;
    assert_eq!(__cpuid_count(abi::BIND_REPLY + vm, binding).eax, 0);
    let destination = crate::link::channel::SOCKET_BELL_BASE + mailbox;
    let grant = (abi::REPLY_BASE + mailbox) << 8 | destination;
    assert_eq!(__cpuid_count(abi::GRANT + abi::NAMESPACE_BASE + 1, grant).eax, 0);
}

fn create_suspended(vm: u32) {
    let create = abi::CREATE_VM + abi::NAMESPACE_BASE + vm;
    assert_eq!(__cpuid_count(abi::REMAINING_COUNT + vm, 0).eax, 0);
    assert_eq!(__cpuid_count(create, vm).eax, 0);
    #[cfg(linux_diagnostic)]
    assert_eq!(__cpuid_count(create, vm).eax, u32::MAX);
}

pub fn run() -> ! {
    let sql_test = crate::link::channel::SQL_RECOVERY_TEST;
    let shell = option_env!("LINUX_EXECUTABLE") == Some("dropbearmulti");
    assert!(!sql_test || policy::VCPUS[0] > 0);
    assert!(!(sql_test || shell) || policy::VCPUS[3] > 0);
    let mut counts = [0; policy::QUANTA.len()];
    for (slot, &quantum) in policy::QUANTA.iter().enumerate() {
        let mask = match option_env!("SMP") {
            Some("pool") => policy::MASKS[slot],
            Some("1" | "cross") => [4, 2, 1, 8, 16][slot],
            _ => 1,
        };
        let capacity = __cpuid_count(abi::CAPACITY + slot as u32, 0).eax;
        // The SQLite contention and recovery workloads each run a single
        // thread per VM. Other workloads use the configured scheduling policy.
        let count = if slot == 4 && sql_test { 1 } else { capacity.min(policy::VCPUS[slot]) };
        counts[slot] = count;
        let initial = if matches!(slot, 1 | 2 | 4) || (slot == 0 && !sql_test) { 0 } else { count };
        for (op, value) in [(abi::SET_AFFINITY, mask), (abi::SET_QUANTUM, quantum), (abi::SET_COUNT, initial)] {
            assert_eq!(__cpuid_count(op + slot as u32, value).eax, 0);
        }
    }
    let variants: &[(u32, u64)] = if sql_test {
        &[(0, boot::SQL_RECOVERY), (3, boot::SQL_WRITER)]
    } else if option_env!("LINUX_EXECUTABLE") == Some("dropbearmulti") {
        &[(3, boot::SHELL)]
    } else { &[] };
    for &(vm, variant) in variants {
        assert_eq!(__cpuid_count(abi::SET_BOOT_ARGUMENT + abi::NAMESPACE_BASE + vm, variant as u32).eax, 0);
    }
    let mut writer_held = sql_test;
    let mut reader_held = sql_test && option_env!("LINUX_MODE") == Some("sqlite-file");
    if sql_test && !reader_held {
        assert_eq!(__cpuid_count(abi::START_PARKED, 0).eax, 0);
        let signal = (abi::SIGNAL_BASE << 8) | crate::link::channel::CONTENTION_READER_SIGNAL;
        assert_eq!(__cpuid_count(abi::GRANT + abi::NAMESPACE_BASE + 1, signal).eax, 0);
    }
    if writer_held {
        assert_eq!(__cpuid_count(abi::SUSPEND + 3, 0).eax, 0);
        let right = ((abi::RETIRE_BASE + 3) << 8) | crate::link::channel::WRITER_RETIRE_HANDLE;
        assert_eq!(__cpuid_count(abi::GRANT + abi::NAMESPACE_BASE + 1, right).eax, 0);
    }
    if reader_held { assert_eq!(__cpuid_count(abi::SUSPEND, 0).eax, 0); }
    for vm in [0, 3] {
        if counts[vm as usize] == 0 || sql_test || vm == 3 && shell { continue; }
        // Install wait in the receiver and the matching signal in the kernel service.
        assert_eq!(__cpuid_count(abi::GRANT + abi::NAMESPACE_BASE + vm, abi::WAIT_SLOT << 8).eax, 0);
        let signal = ((abi::SIGNAL_BASE + vm) << 8) | vm;
        assert_eq!(__cpuid_count(abi::GRANT + abi::NAMESPACE_BASE + 1, signal).eax, 0);
    }
    if cfg!(linux_diagnostic) && !sql_test && counts[0] != 0 {
        let operand = abi::PAGE_BASE << 8 | 1;
        assert_eq!(__cpuid_count(abi::GRANT + abi::NAMESPACE_BASE, operand).eax, 0);
    }
    assert_eq!(__cpuid_count(abi::SEAL_ALLOCATION, 0).eax, 0);
    if sql_test { grant_reply(2, 0, 0); }
    if sql_test || option_env!("LINUX_EXECUTABLE") == Some("dropbearmulti") {
        grant_reply(crate::link::channel::THREAD_SLOTS as u32 - 1, 3, 0);
    }
    __cpuid_count(abi::READY, 0);
    if counts[2] != 0 {
        #[cfg(linux_diagnostic)]
        assert_eq!(__cpuid_count(abi::ASSIGN_DEVICE + abi::NAMESPACE_BASE + 2, abi::DEVICE_SLOT as u32).eax, u32::MAX);
        create_suspended(2);
        #[cfg(linux_diagnostic)]
        assert_eq!(__cpuid_count(abi::ASSIGN_DEVICE + abi::NAMESPACE_BASE, abi::DEVICE_SLOT as u32).eax, u32::MAX);
        assert_eq!(__cpuid_count(abi::ASSIGN_DEVICE + abi::NAMESPACE_BASE + 2, abi::DEVICE_SLOT as u32).eax, 0);
        assert_eq!(__cpuid_count(abi::RESUME + 2, 0).eax, 0);
    }
    create_suspended(1);
    assert_eq!(__cpuid_count(abi::RESUME + 1, 0).eax, 0);
    if !sql_test && counts[0] != 0 {
        create_suspended(0);
        assert_eq!(__cpuid_count(abi::RESUME, 0).eax, 0);
    }
    create_suspended(4);
    grant_reply(0, 4, 0);
    #[cfg(linux_diagnostic)]
    {
        // Slot zero is suspended until these initial bindings are complete.
        let unbind = abi::UNBIND_REPLY + abi::MAILBOX_BASE;
        assert_eq!(__cpuid_count(unbind, 0).eax, u32::MAX);
        let grant = abi::REPLY_BASE << 8 | crate::link::channel::SOCKET_BELL_BASE;
        assert_eq!(__cpuid_count(abi::REVOKE + abi::NAMESPACE_BASE + 1, grant).eax, 0);
        assert_eq!(__cpuid_count(unbind, 0).eax, 0);
        grant_reply(0, 4, 0);
    }
    for slot in (1..counts[4]).rev() {
        assert_eq!(__cpuid_count(abi::CREATE_VCPU + 4, slot).eax, 0);
        #[cfg(linux_diagnostic)]
        assert_eq!(__cpuid_count(abi::CREATE_VCPU + 4, slot).eax, u32::MAX);
        grant_reply(slot, 4, slot);
        assert_eq!(__cpuid_count(abi::RESUME + 4, slot).eax, 0);
    }
    assert_eq!(__cpuid_count(abi::RESUME + 4, 0).eax, 0);
    #[cfg(linux_diagnostic)]
    if !sql_test && counts[0] != 0 {
        // Exercise admission on a real provisioned vCPU before the manager parks.
        assert_eq!(__cpuid_count(abi::SUSPEND, 0).eax, 0);
        assert_eq!(__cpuid_count(abi::RESUME, 1).eax, u32::MAX);
        assert_eq!(__cpuid_count(abi::RESUME, 0).eax, 0);
    }
    loop {
        assert_eq!(__cpuid_count(abi::WAIT + abi::WAIT_SLOT, 0).eax, 0);
        if writer_held && __cpuid_count(abi::REMAINING_COUNT + 4, 0).eax == 0
            && __cpuid_count(abi::EXIT_STATUS + 4, 0).eax == 0 {
            assert_eq!(__cpuid_count(abi::RESUME + 3, 0).eax, 0);
            writer_held = false;
        }
        if reader_held && !writer_held && __cpuid_count(abi::REMAINING_COUNT + 3, 0).eax == 0 {
            assert_eq!(__cpuid_count(abi::RESUME, 0).eax, 0);
            reader_held = false;
        }
        // Keep each VM's aggregate time quantum when its provisioned vCPUs retire.
        // Signals can coalesce, so read the current count under each grant.
        for (slot, &quantum) in policy::QUANTA.iter().enumerate() {
            let left = __cpuid_count(abi::REMAINING_COUNT + slot as u32, 0).eax;
            if left > 0 && left < counts[slot] {
                let ticks = u64::from(quantum) * u64::from(counts[slot]) / u64::from(left);
                let ticks = ticks.min(u64::from(u32::MAX)) as u32;
                assert_eq!(__cpuid_count(abi::SET_QUANTUM + slot as u32, ticks).eax, 0);
            }
        }
    }
}
