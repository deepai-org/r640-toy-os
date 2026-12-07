// The boot CPU exclusively controls function zero. Descriptors and buffers have
// identity DMA addresses; the NIC and CPU exchange ownership at the queue tails.
use core::mem::size_of;
use core::{
    arch::{asm, x86_64::_rdtsc},
    hint::spin_loop,
    ptr::{read_volatile, write_volatile},
    sync::atomic::{fence, AtomicU32, AtomicU64, AtomicU8, Ordering, Ordering::Relaxed},
};

const I350: u32 = 0x15218086;
const I82576: u32 = 0x10c98086;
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
const TAIL: usize = 0x18;
const SLOTS: usize = 16;
const BUFFER: usize = 2048;
const ENABLE: u32 = 1 << 25;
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
static RX: Ring = Ring([const { Descriptor::empty() }; SLOTS]);
static TX: Ring = Ring([const { Descriptor::empty() }; SLOTS]);
static RECEIVED: Buffers = Buffers([const { [const { AtomicU8::new(0) }; BUFFER] }; SLOTS]);
static SENDING: Buffers = Buffers([const { [const { AtomicU8::new(0) }; BUFFER] }; SLOTS]);

fn pci(device: u32, offset: u32) -> u32 {
    let result: u32;
    // SAFETY: the sole boot CPU has ring-zero access to the standard PCI selector/data ports.
    unsafe {
        asm!("out dx,eax","mov dx, 0xcfc","in eax,dx",inout("dx") 0xcf8u16=>_, inout("eax") device|offset=>result,options(nostack,preserves_flags));
    }
    result
}
fn ticks() -> u64 {
    // SAFETY: both supported x86-64 processors provide the time-stamp counter.
    unsafe { _rdtsc() }
}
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
        self.write(base + 4, (addr >> 32) as u32);
        self.write(base + 8, size_of::<Ring>() as u32);
        self.write(base + 0x10, 0);
        self.write(base + TAIL, 0);
        // Writeback threshold 1, host threshold 1, prefetch threshold 8.
        self.write(base + 0x28, ENABLE | (1 << 16) | (1 << 8) | 8);
        while self.read(base + 0x28) & ENABLE == 0 {
            spin_loop();
        }
    }
    fn open() -> Option<(Self, [u8; 6])> {
        let (device, id) = (0..256 * 32).find_map(|slot| {
            let device = (1 << 31) | (slot << 11);
            let id = pci(device, 0);
            matches!(id, I350 | I82576).then_some((device, id))
        })?;
        let bar = pci(device, 0x10);
        if bar & 1 != 0 || bar & !15 == 0 || (bar & 6 == 4 && pci(device, 0x14) != 0) {
            return None;
        }
        let port = Self((bar & !15) as usize as *mut u32);
        // Enable MMIO and bus mastering, and disable INTx.
        let command = pci(device, 4) as u16 | 0x406;
        // SAFETY: pci(device, 4) selected this controller’s command register.
        unsafe {
            asm!("out dx,ax",in("dx") 0xcfcu16,in("ax") command,options(nostack,preserves_flags));
        }
        const CTRL: usize = 0;
        const IMC: usize = 0xd8;
        const RESET: u32 = 1 << 26;
        port.write(IMC, u32::MAX);
        port.write(RCTL, 0);
        port.write(TCTL, 0);
        port.write(CTRL, port.read(CTRL) | RESET);
        port.read(8); // flush the posted reset before waiting for auto-load
        let start = ticks();
        while ticks().wrapping_sub(start) < 300_000_000 {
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
        if id == I82576 {
            port.write(0x20, (1 << 26) | (1 << 21) | 0x1200);
        } // restart PHY autonegotiation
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
        Some((port, mac))
    }
}

pub(super) fn run() -> ! {
    let Some((port, mac)) = Port::open() else {
        crate::cpu::halt()
    };
    // DMA storage contains only atomic integers. Never lend device-owned memory
    // to the packet parser. Stage each completed frame in ordinary CPU-owned RAM.
    let mut scratch = [0u8; BUFFER];
    for slot in 0..SLOTS {
        RX.0[slot].prepare_rx(&RECEIVED.0[slot]);
        TX.0[slot]
            .buffer
            .store(SENDING.0[slot].as_ptr() as u64, Relaxed);
        TX.0[slot].upper.store(DONE, Relaxed);
    }
    port.write(SRRCTL, ENABLE | (BUFFER as u32 / 1024)); // single-buffer advanced RX
    port.queue(TXQ, &TX);
    port.queue(RXQ, &RX);
    port.write(TIPG, (6 << 20) | (8 << 10) | 10); // interpacket gap timings
    port.write(TCTL, (64 << 12) | (15 << 4) | 0xa); // enable TX and pad short packets
    port.write(RCTL, (1 << 26) | (1 << 15) | 2); // strip CRC, accept broadcasts, enable RX
    fence(Ordering::SeqCst);
    port.write(RXQ + TAIL, (SLOTS - 1) as u32);
    let (mut ri, mut ti) = (0, 0);
    loop {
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
            let packet = &mut scratch[..length];
            for (byte, dma) in packet.iter_mut().zip(&RECEIVED.0[ri]) {
                *byte = dma.load(Relaxed);
            }
            if let Some(count) = crate::net::reply(packet, &mac) {
                let t = &TX.0[ti];
                if t.upper.load(Relaxed) & DONE != 0 {
                    for (byte, dma) in packet[..count].iter().zip(&SENDING.0[ti]) {
                        dma.store(*byte, Relaxed);
                    }
                    t.lower
                        .store(TX_DATA_EOP_FCS_REPORT | count as u32, Relaxed);
                    t.upper.store((count as u32) << 14, Relaxed);
                    fence(Ordering::SeqCst);
                    ti = (ti + 1) % SLOTS;
                    port.write(TXQ + TAIL, ti as u32);
                }
            }
        }
        // Restore the original DMA address after RX writeback, then release the slot.
        r.prepare_rx(&RECEIVED.0[ri]);
        fence(Ordering::SeqCst);
        port.write(RXQ + TAIL, ri as u32);
        ri = (ri + 1) % SLOTS;
    }
}
