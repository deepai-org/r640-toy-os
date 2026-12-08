// The boot CPU exclusively controls function zero. Descriptors and buffers have
// identity DMA addresses; the NIC and CPU exchange ownership at the queue tails.
use core::mem::size_of;
use core::{
    hint::spin_loop,
    sync::atomic::{fence, AtomicU32, AtomicU64, AtomicU8, Ordering, Ordering::Relaxed},
};

#[path = "../monitor/nic_abi.rs"]
#[allow(dead_code)]
mod abi;
use abi::{RX_TAIL, SLOTS, TX_TAIL};
fn call(op: u32) -> u64 {
    let r = core::arch::x86_64::__cpuid_count(abi::LEAF, op);
    u64::from(r.eax) | (u64::from(r.edx) << 32)
}
const RX_END_OF_PACKET: u32 = 1 << 1;
const RX_FRAME_ERRORS: u32 = 0x97000000;
const TX_DATA_EOP_FCS_REPORT: u32 = (3 << 20) | (1 << 29) | (1 << 24) | (1 << 25) | (1 << 27);
const BUFFER: usize = 2048;
const DONE: u32 = 1;
// Both advanced descriptors have a buffer address and two 32-bit words.
// RX writeback replaces these with packet metadata; TX writeback sets DD.
#[repr(C)]
struct Descriptor {
    buffer: AtomicU64,
    lower: AtomicU32,
    upper: AtomicU32,
}
impl Descriptor {
    const fn empty() -> Self {
        Self {
            buffer: AtomicU64::new(0),
            lower: AtomicU32::new(0),
            upper: AtomicU32::new(0),
        }
    }
    fn prepare_rx(&self, buffer: &Packet) {
        self.buffer.store(buffer.as_ptr() as u64, Relaxed);
        self.lower.store(0, Relaxed);
        self.upper.store(0, Relaxed);
    }
}
const _: () = assert!(
    size_of::<Descriptor>() == 16
        && core::mem::offset_of!(Descriptor, lower) == 8
        && core::mem::offset_of!(Descriptor, upper) == 12
);
type Packet = [AtomicU8; BUFFER];
#[repr(align(128))]
struct Ring([Descriptor; SLOTS]);
#[repr(align(4096))]
struct Buffers([Packet; SLOTS]);
#[link_section = ".dma.rx_ring"]
static RX: Ring = Ring([const { Descriptor::empty() }; SLOTS]);
#[link_section = ".dma.tx_ring"]
static TX: Ring = Ring([const { Descriptor::empty() }; SLOTS]);
#[link_section = ".dma.rx"]
static RECEIVED: Buffers = Buffers([const { [const { AtomicU8::new(0) }; BUFFER] }; SLOTS]);
#[link_section = ".dma.tx"]
static SENDING: Buffers = Buffers([const { [const { AtomicU8::new(0) }; BUFFER] }; SLOTS]);

pub(super) fn run() -> ! {
    // DMA storage contains only atomic integers. Never lend device-owned memory
    // to the packet parser. Stage each completed frame in ordinary CPU-owned RAM.
    let mut link = crate::link::Link::first();
    let mut scratch = [0u8; BUFFER + 6];

    for slot in 0..SLOTS {
        RX.0[slot].prepare_rx(&RECEIVED.0[slot]);
        TX.0[slot]
            .buffer
            .store(SENDING.0[slot].as_ptr() as u64, Relaxed);
        TX.0[slot].upper.store(DONE, Relaxed);
    }
    fence(Ordering::SeqCst);
    let mac = call(abi::START).to_le_bytes();
    scratch[..6].copy_from_slice(&mac[..6]);
    let (mut ri, mut ti) = (0, 0);
    loop {
        if let Some(packet) = link.receive() {
            if (14..=BUFFER).contains(&packet.len()) {
                let t = &TX.0[ti];
                if t.upper.load(Relaxed) & DONE != 0 {
                    for (byte, dma) in packet.iter().zip(&SENDING.0[ti]) {
                        dma.store(*byte, Relaxed);
                    }
                    t.lower
                        .store(TX_DATA_EOP_FCS_REPORT | packet.len() as u32, Relaxed);
                    t.upper.store((packet.len() as u32) << 14, Relaxed);
                    fence(Ordering::SeqCst);
                    ti = (ti + 1) % SLOTS;
                    call(TX_TAIL + ti as u32);
                }
            }
        }
        let r = &RX.0[ri];
        let status = r.lower.load(Relaxed);
        if status & DONE == 0 {
            spin_loop();
            continue;
        }
        fence(Ordering::SeqCst);
        let length = (r.upper.load(Relaxed) & 0xffff) as usize;
        // A completed, single-descriptor frame with no receive errors.
        if status & RX_END_OF_PACKET != 0 && status & RX_FRAME_ERRORS == 0 && length <= BUFFER {
            let packet = &mut scratch[6..6 + length];
            for (byte, dma) in packet.iter_mut().zip(&RECEIVED.0[ri]) {
                *byte = dma.load(Relaxed);
            }
            link.send(&scratch[..6 + length]);
        }
        // Restore the original DMA address after RX writeback, then release the slot.
        r.prepare_rx(&RECEIVED.0[ri]);
        fence(Ordering::SeqCst);
        call(RX_TAIL + ri as u32);
        ri = (ri + 1) % SLOTS;
    }
}
