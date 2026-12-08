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
