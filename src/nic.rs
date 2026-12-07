// The boot CPU exclusively controls function zero. Descriptors and buffers have
// identity DMA addresses; the NIC and CPU exchange ownership at the queue tails.
use core::mem::size_of;
use core::{
    arch::{asm, x86_64::_rdtsc},
    hint::spin_loop,
    ptr::{addr_of_mut, read_volatile, write_volatile},
    sync::atomic::{fence, Ordering},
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
#[derive(Clone, Copy)]
struct Descriptor {
    buffer: u64,
    lower: u32,
    upper: u32,
}
const EMPTY: Descriptor = Descriptor {
    buffer: 0,
    lower: 0,
    upper: 0,
};
const _: () = assert!(size_of::<Descriptor>() == 16);
#[repr(align(128))]
struct Ring([Descriptor; SLOTS]);
#[repr(align(4096))]
struct Buffers([[u8; BUFFER]; SLOTS]);
static mut RX: Ring = Ring([EMPTY; SLOTS]);
static mut TX: Ring = Ring([EMPTY; SLOTS]);
static mut RECEIVED: Buffers = Buffers([[0; BUFFER]; SLOTS]);
static mut SENDING: Buffers = Buffers([[0; BUFFER]; SLOTS]);

unsafe fn pci(device: u32, offset: u32) -> u32 {
    let result: u32;
    asm!("out dx,eax",in("dx") 0xcf8u16,in("eax") device|offset,options(nostack,preserves_flags));
    asm!("in eax,dx",in("dx") 0xcfcu16,out("eax") result,options(nostack,preserves_flags));
    result
}
struct Port(*mut u32);
impl Port {
    fn read(&self, offset: usize) -> u32 {
        unsafe { read_volatile(self.0.wrapping_add(offset / 4)) }
    }
    fn write(&self, offset: usize, val: u32) {
        unsafe { write_volatile(self.0.wrapping_add(offset / 4), val) }
    }
    fn queue(&self, base: usize, ring: *mut Descriptor) {
        let addr = ring as u64;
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
    unsafe fn open() -> Option<(Self, [u8; 6])> {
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
        let command = pci(device, 4) as u16 | 0x406; // MMIO, bus master, disable INTx
        asm!("out dx,ax",in("dx") 0xcfcu16,in("ax") command,options(nostack,preserves_flags));
        const CTRL: usize = 0;
        const IMC: usize = 0xd8;
        const RESET: u32 = 1 << 26;
        port.write(IMC, u32::MAX);
        port.write(RCTL, 0);
        port.write(TCTL, 0);
        port.write(CTRL, port.read(CTRL) | RESET);
        port.read(8); // flush the posted reset before waiting for auto-load
        let start = _rdtsc();
        while _rdtsc().wrapping_sub(start) < 300_000_000 {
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

pub unsafe fn run() -> ! {
    let Some((port, mac)) = Port::open() else {
        crate::cpu::halt()
    };
    let rx = addr_of_mut!(RX.0).cast::<Descriptor>();
    let tx = addr_of_mut!(TX.0).cast::<Descriptor>();
    let received = addr_of_mut!(RECEIVED.0).cast::<[u8; BUFFER]>();
    let sending = addr_of_mut!(SENDING.0).cast::<[u8; BUFFER]>();
    for slot in 0..SLOTS {
        rx.add(slot).write_volatile(Descriptor {
            buffer: received.add(slot) as u64,
            ..EMPTY
        });
        tx.add(slot).write_volatile(Descriptor {
            buffer: sending.add(slot) as u64,
            upper: DONE,
            ..EMPTY
        });
    }
    port.write(SRRCTL, ENABLE | (BUFFER as u32 / 1024)); // single-buffer advanced RX
    port.queue(TXQ, tx);
    port.queue(RXQ, rx);
    port.write(TIPG, (6 << 20) | (8 << 10) | 10); // interpacket gap timings
    port.write(TCTL, (64 << 12) | (15 << 4) | 0xa); // enable TX and pad short packets
    port.write(RCTL, (1 << 26) | (1 << 15) | 2); // strip CRC, accept broadcasts, enable RX
    fence(Ordering::SeqCst);
    port.write(RXQ + TAIL, (SLOTS - 1) as u32);
    let (mut ri, mut ti) = (0, 0);
    loop {
        let r = rx.add(ri);
        let status = read_volatile(&raw const (*r).lower);
        if status & DONE == 0 {
            spin_loop();
            continue;
        }
        fence(Ordering::SeqCst);
        let length = (read_volatile(&raw const (*r).upper) & 0xffff) as usize;
        // A completed, single-descriptor frame with no receive errors.
        if status & RX_END_OF_PACKET != 0 && status & RX_FRAME_ERRORS == 0 && length <= BUFFER {
            let packet = &mut (&mut *received.add(ri))[..length];
            if let Some(count) = crate::net::reply(packet, &mac) {
                let t = tx.add(ti);
                if read_volatile(&raw const (*t).upper) & DONE != 0 {
                    core::ptr::copy_nonoverlapping(
                        packet.as_ptr(),
                        sending.add(ti).cast::<u8>(),
                        count,
                    );
                    write_volatile(&raw mut (*t).lower, TX_DATA_EOP_FCS_REPORT | count as u32); // data, EOP, FCS, report status
                    write_volatile(&raw mut (*t).upper, (count as u32) << 14); // PAYLEN
                    fence(Ordering::SeqCst);
                    ti = (ti + 1) % SLOTS;
                    port.write(TXQ + TAIL, ti as u32);
                }
            }
        }
        // Restore the original DMA address after RX writeback, then release the slot.
        r.write_volatile(Descriptor {
            buffer: received.add(ri) as u64,
            ..EMPTY
        });
        fence(Ordering::SeqCst);
        port.write(RXQ + TAIL, ri as u32);
        ri = (ri + 1) % SLOTS;
    }
}
