// The only guest-call ABI. Endpoint numbers are local to the calling guest.
// EAX selects the operation. ECX bit 0 selects the endpoint; higher bits
// carry the send length. The monitor returns the result in EAX.
pub const SEND: u32 = 0x5459_564d;
pub const RECEIVE: u32 = SEND + 1;
#[allow(dead_code)]
pub const WORD_SEND: u32 = SEND + 2;
#[allow(dead_code)]
pub const WORD_RECEIVE: u32 = SEND + 3;
pub const MAX_FRAME: usize = 2048 + 6;

#[allow(dead_code)]
pub const PLACEMENT: u32 = SEND + 4;

#[allow(dead_code)]
pub const REQUEST_WORD: usize = 0x170000;
#[allow(dead_code)]
pub const REPLY_WORD: usize = REQUEST_WORD + 4096;
