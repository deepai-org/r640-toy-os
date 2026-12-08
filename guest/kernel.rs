#![forbid(unsafe_code)]
use crate::link::Link;

// Fixed Ethernet, IPv4 and UDP headers, as validated by net::reply.
const UDP_DATA: usize = 14 + 20 + 8;
pub fn run() -> ! {
    let mut driver = Link::first();
    let mut app = Link::second();
    let mut frame = [0; 2048];
    let mut pending = [0; 2048];
    let mut request = [0; 14];
    let mut pending_len = 0;
    let mut sequence = 0u64;
    loop {
        if let Some(message) = driver.receive() {
            if let Some((mac, data)) = message.split_first_chunk::<6>() {
                frame[..data.len()].copy_from_slice(data);
                let mut udp = false;
                if let Some(n) = crate::net::reply(&mut frame[..data.len()], mac, &mut udp) {
                    #[cfg(ipc_bench)]
                    if udp
                        && n == UDP_DATA + 40
                        && crate::bench::measure(&mut frame[UDP_DATA..n], &mut app)
                    {
                        driver.send(&frame[..n]);
                        continue;
                    }
                    if udp && n >= UDP_DATA + 4 {
                        let next = sequence.wrapping_add(1);
                        request[..8].copy_from_slice(&next.to_le_bytes());
                        request[8..10].copy_from_slice(&((n - UDP_DATA) as u16).to_le_bytes());
                        request[10..].copy_from_slice(&frame[UDP_DATA..UDP_DATA + 4]);
                        if app.send(&request) {
                            sequence = next;
                            pending[..n].copy_from_slice(&frame[..n]);
                            pending_len = n;
                        }
                    } else if !udp {
                        driver.send(&frame[..n]);
                    }
                }
            }
        }
        if let Some(reply) = app.receive() {
            if let Some((token, data)) = reply.split_first_chunk::<8>() {
                if pending_len >= UDP_DATA + 4
                    && data.len() == 4
                    && *token == sequence.to_le_bytes()
                {
                    pending[UDP_DATA..UDP_DATA + 4].copy_from_slice(data);
                    driver.send(&pending[..pending_len]);
                    pending_len = 0;
                }
            }
        }
    }
}
