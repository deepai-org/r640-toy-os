#![forbid(unsafe_code)]
// Subleaf is the requested value. The low byte of each leaf selects a
// scheduling capability in the manager's private namespace.
pub const SET_QUANTUM: u32 = 0x4000_7100;
pub const SET_AFFINITY: u32 = 0x4000_7200;
pub const READY: u32 = 0x4000_7300;
