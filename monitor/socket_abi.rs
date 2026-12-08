#![forbid(unsafe_code)]
// x86-64 Linux syscall numbers. A call is four little-endian words (number
// and three scalar arguments) followed by optional copied bytes. A return
// is a signed word followed by read data. One synchronous call is in flight.
pub const READ: u64 = 0;
pub const WRITE: u64 = 1;
pub const CLOSE: u64 = 3;
pub const SOCKET: u64 = 41;
pub const ACCEPT: u64 = 43;
pub const BIND: u64 = 49;
pub const LISTEN: u64 = 50;
pub const HEADER: usize = 32;
pub const LIMIT: usize = 1024;
pub fn word(bytes: &[u8], index: usize) -> Option<u64> {
    let start = index.checked_mul(8)?;
    Some(u64::from_le_bytes(
        bytes.get(start..start.checked_add(8)?)?.try_into().ok()?,
    ))
}
