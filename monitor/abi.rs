// The only guest-call ABI. Endpoint numbers are local to the calling guest.
pub const LEAF: u32 = 0x5459_564d; // "TYVM"
pub const SEND: u32 = 1;
pub const RECEIVE: u32 = 2;
pub const STOP: u32 = 3;
pub const MAX_FRAME: usize = 2048 + 6;
