#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
// Subleaf is the requested value. The low byte of each leaf selects a
// scheduling capability in the manager's private namespace.
pub const SET_QUANTUM: u32 = 0x4000_7100;
pub const SET_AFFINITY: u32 = 0x4000_7200;
pub const READY: u32 = 0x4000_7300;
pub const CAPACITY: u32 = 0x4000_7400;
pub const SET_COUNT: u32 = 0x4000_7500;
pub const WAIT: u32 = 0x4000_7600;
pub const WAIT_SLOT: u32 = 5;
pub const REMAINING_COUNT: u32 = 0x4000_7700;
pub const GRANT: u32 = 0x4000_7800;
pub const REVOKE: u32 = 0x4000_7900;
pub const NAMESPACE_BASE: u32 = 6;
pub const SIGNAL_BASE: u32 = 11;
pub const SEAL_ALLOCATION: u32 = 0x4000_7a00;
pub const REPLY_BASE: u32 = 16;
pub const MAP_READ: u32 = 0x4000_7b00;
pub const MAP_WRITE: u32 = 0x4000_7c00;
pub const UNMAP: u32 = 0x4000_7d00;
pub const PAGE_BASE: u32 = 20;
pub const PAGE_SLOTS: usize = 4;
pub const PAGE_WINDOW: usize = 0x1c0000;
pub const SUSPEND: u32 = 0x4000_7e00;
pub const RESUME: u32 = 0x4000_7f00;
pub const CREATE_VCPU: u32 = 0x4000_8000;
pub const RETIRE_BASE: u32 = 40;
pub const SET_BOOT_ARGUMENT: u32 = 0x4000_8400;
pub const START_PARKED: u32 = 0x4000_8200;
pub const EXIT_STATUS: u32 = 0x4000_8100;
pub const BIND_REPLY: u32 = 0x4000_8500;
pub const MAILBOX_BASE: u32 = 45;
pub const UNBIND_REPLY: u32 = 0x4000_8600;
pub const CREATE_VM: u32 = 0x4000_8700;
pub const ASSIGN_DEVICE: u32 = 0x4000_8800;
pub const DEVICE_SLOT: usize = 49;
