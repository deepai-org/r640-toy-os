#![forbid(unsafe_code)]
use crate::link::Link;

// The monitor starts this entire guest at CPL3. Its only endpoint is the
// kernel service, and its protocol exposes only length and prefix.
pub fn run() -> ! {
    let mut kernel = Link::first();
    let mut reply = [0; 12];
    loop {
        if let Some(message) = kernel.receive() {
            let Ok(message) = <&[u8; 14]>::try_from(message) else {
                continue;
            };
            #[cfg(app_fault_test)]
            if &message[10..14] == b"ept!" {
                crate::link::check_readonly_page();
            }
            #[cfg(app_fault_test)]
            if &message[10..14] == b"test" {
                crate::link::exercise_app_fault();
            }
            if &message[10..14] != b"ping" {
                continue;
            }
            reply[..8].copy_from_slice(&message[..8]);
            let length = u16::from_le_bytes([message[8], message[9]]);
            reply[8..].copy_from_slice(if length == 4 { b"pong" } else { b"bare" });
            kernel.send(&reply);
        }
    }
}
