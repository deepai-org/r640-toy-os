// The boot CPU exclusively controls function zero. Descriptors and buffers have
// identity DMA addresses; the NIC and CPU exchange ownership at the queue tails.
use core::mem::size_of;
use core::{
    hint::spin_loop,
    ptr::{read_volatile, write_volatile},
    sync::atomic::{fence, AtomicU32, AtomicU64, AtomicU8, Ordering, Ordering::Relaxed},
};

// Byte offsets from PCI BAR0 (I350 / 82576 register names).
const RCTL: usize = 0x100;
const TCTL: usize = 0x400;
const TIPG: usize = 0x410;
const SRRCTL: usize = 0x280c;
const RAL: usize = 0x5400;
const RAH: usize = 0x5404;
const RX_END_OF_PACKET: u32 = 1 << 1;
const RX_FRAME_ERRORS: u32 = 0x97000000;
const TX_DATA_EOP_FCS_REPORT: u32 = (3 << 20) | (1 << 29) | (1 << 24) | (1 << 25) | (1 << 27);
const RXQ: usize = 0x2800;
const TXQ: usize = 0x3800;
// Both queue register banks use the same descriptor-ring layout.
const BASE_HIGH: usize = 0x04;
const RING_LENGTH: usize = 0x08;
const HEAD: usize = 0x10;
const TAIL: usize = 0x18;
const QUEUE_CONTROL: usize = 0x28;
const SLOTS: usize = 16;
const BUFFER: usize = 2048;
const QUEUE_ENABLE: u32 = 1 << 25;
const SRRCTL_ADVANCED_ONE_BUFFER: u32 = 1 << 25;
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
#[link_section = ".dma.rings"]
static RX: Ring = Ring([const { Descriptor::empty() }; SLOTS]);
#[link_section = ".dma.rings"]
static TX: Ring = Ring([const { Descriptor::empty() }; SLOTS]);
#[link_section = ".dma.rx"]
static RECEIVED: Buffers = Buffers([const { [const { AtomicU8::new(0) }; BUFFER] }; SLOTS]);
#[link_section = ".dma.tx"]
static SENDING: Buffers = Buffers([const { [const { AtomicU8::new(0) }; BUFFER] }; SLOTS]);

#[path = "../src/ticks.rs"]
mod ticks;
struct Port(*mut u32);
impl Port {
    fn read(&self, offset: usize) -> u32 {
        // SAFETY: offsets are aligned NIC registers inside the validated BAR0.
        unsafe { read_volatile(self.0.wrapping_add(offset / 4)) }
    }
    fn write(&self, offset: usize, val: u32) {
        // SAFETY: same mapping as read; only this driver programs the controller.
        unsafe { write_volatile(self.0.wrapping_add(offset / 4), val) }
    }
    fn queue(&self, base: usize, ring: &Ring) {
        let addr = ring.0.as_ptr() as u64;
        self.write(base, addr as u32);
        self.write(base + BASE_HIGH, (addr >> 32) as u32);
        self.write(base + RING_LENGTH, size_of::<Ring>() as u32);
        self.write(base + HEAD, 0);
        self.write(base + TAIL, 0);
        // Writeback threshold 1, host threshold 1, prefetch threshold 8.
        self.write(
            base + QUEUE_CONTROL,
            QUEUE_ENABLE | (1 << 16) | (1 << 8) | 8,
        );
        while self.read(base + QUEUE_CONTROL) & QUEUE_ENABLE == 0 {
            spin_loop();
        }
    }
    fn open() -> (Self, [u8; 6]) {
        // The monitor translates only this I350 register aperture through EPT.
        let port = Self(0x8000_0000usize as *mut u32);
        const CTRL: usize = 0;
        const IMC: usize = 0xd8;
        const RESET: u32 = 1 << 26;
        port.write(IMC, u32::MAX);
        port.write(RCTL, 0);
        port.write(TCTL, 0);
        port.write(CTRL, port.read(CTRL) | RESET);
        const STATUS: usize = 0x08;
        const RESET_SETTLE_TSC_TICKS: u64 = 300_000_000;
        port.read(STATUS); // flush the posted reset before waiting for auto-load
        let start = ticks::read();
        while ticks::read().wrapping_sub(start) < RESET_SETTLE_TSC_TICKS {
            spin_loop();
        }
        while port.read(CTRL) & RESET != 0 {
            spin_loop();
        }
        port.write(IMC, u32::MAX);
        port.write(
            CTRL,
            (port.read(CTRL) | 0x60) & !((1 << 3) | (1 << 11) | (1 << 12)),
        );
        let low = port.read(RAL).to_le_bytes();
        let high = port.read(RAH);
        let mac = [
            low[0],
            low[1],
            low[2],
            low[3],
            high as u8,
            (high >> 8) as u8,
        ];
        port.write(RAH, high | (1 << 31));
        (port, mac)
    }
}

pub(super) fn run() -> ! {
    let (port, mac) = Port::open();
    // DMA storage contains only atomic integers. Never lend device-owned memory
    // to the packet parser. Stage each completed frame in ordinary CPU-owned RAM.
    let mut link = crate::link::Link::first();
    let mut scratch = [0u8; BUFFER + 6];
    scratch[..6].copy_from_slice(&mac);
    for slot in 0..SLOTS {
        RX.0[slot].prepare_rx(&RECEIVED.0[slot]);
        TX.0[slot]
            .buffer
            .store(SENDING.0[slot].as_ptr() as u64, Relaxed);
        TX.0[slot].upper.store(DONE, Relaxed);
    }
    port.write(SRRCTL, SRRCTL_ADVANCED_ONE_BUFFER | (BUFFER as u32 / 1024)); // single-buffer advanced RX
    port.queue(TXQ, &TX);
    port.queue(RXQ, &RX);
    port.write(TIPG, (6 << 20) | (8 << 10) | 10); // interpacket gap timings
    port.write(TCTL, (64 << 12) | (15 << 4) | 0xa); // enable TX and pad short packets
    port.write(RCTL, (1 << 26) | (1 << 15) | 2); // strip CRC, accept broadcasts, enable RX
    fence(Ordering::SeqCst);
    port.write(RXQ + TAIL, (SLOTS - 1) as u32);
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
                    port.write(TXQ + TAIL, ti as u32);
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
        port.write(RXQ + TAIL, ri as u32);
        ri = (ri + 1) % SLOTS;
    }
}
