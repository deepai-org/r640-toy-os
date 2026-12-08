// The only guest-call ABI. Endpoint numbers are local to the calling guest.
// EAX selects the operation. ECX bit 0 selects the endpoint; higher bits
// carry the send length. The monitor returns the result in EAX.
pub const SEND: u32 = 0x5459_564d;
pub const RECEIVE: u32 = SEND + 1;
pub const MAX_FRAME: usize = 2048 + 6;
