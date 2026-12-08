// Function zero is exclusively assigned. Only the monitor maps its BAR.
// No guest operand is interpreted as a register offset, DMA base or host pointer.
use super::memory::DMA;
use crate::ticks;
use core::{
    hint::spin_loop,
    ptr::{read_volatile, write_volatile},
};

const RCTL: usize = 0x100;
const TCTL: usize = 0x400;
const TIPG: usize = 0x410;
const SRRCTL: usize = 0x280c;
const RAL: usize = 0x5400;
const RAH: usize = 0x5404;
const RXQ: usize = 0x2800;
const TXQ: usize = 0x3800;
// Both queue register banks use the same descriptor-ring layout.
const BASE_HIGH: usize = 0x04;
const RING_LENGTH: usize = 0x08;
const HEAD: usize = 0x10;
const TAIL: usize = 0x18;
const QUEUE_CONTROL: usize = 0x28;
use super::nic_abi::RING_BYTES;
const BUFFER: usize = 2048;
const QUEUE_ENABLE: u32 = 1 << 25;
const SRRCTL_ADVANCED_ONE_BUFFER: u32 = 1 << 25;

struct Port(*mut u32);
impl Port {
    fn read(&self, offset: usize) -> u32 {
        // SAFETY: offsets are aligned NIC registers inside the validated BAR0.
        unsafe { read_volatile(self.0.wrapping_add(offset / 4)) }
    }
    fn write(&self, offset: usize, val: u32) {
        unsafe { write_volatile(self.0.wrapping_add(offset / 4), val) }
    }
    fn wait_for(&self, offset: usize, mask: u32, expected: u32) -> Option<()> {
        let start = ticks::read();
        while self.read(offset) & mask != expected {
            if ticks::read().wrapping_sub(start) > 3_000_000_000 {
                return None;
            }
            spin_loop();
        }
        Some(())
    }
    fn queue(&self, base: usize, addr: u64) -> Option<()> {
        self.write(base, addr as u32);
        self.write(base + BASE_HIGH, (addr >> 32) as u32);
        self.write(base + RING_LENGTH, RING_BYTES as u32);
        self.write(base + HEAD, 0);
        self.write(base + TAIL, 0);
        // Writeback threshold 1, host threshold 1, prefetch threshold 8.
        self.write(
            base + QUEUE_CONTROL,
            QUEUE_ENABLE | (1 << 16) | (1 << 8) | 8,
        );
        self.wait_for(base + QUEUE_CONTROL, QUEUE_ENABLE, QUEUE_ENABLE)
    }
    fn open(base: u64) -> Option<(Self, [u8; 6])> {
        let port = Self(base as *mut u32);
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
        port.wait_for(CTRL, RESET, 0)?;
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
        Some((port, mac))
    }
}

pub struct Device {
    port: Port,
    mac: u64,
    started: bool,
}
impl Device {
    pub fn open(base: u64, size: usize) -> Option<Self> {
        if !(0x8000_0000..0x1_0000_0000).contains(&base) || size != 1 << 20 {
            return None;
        }
        let (port, bytes) = Port::open(base)?;
        let mut mac = [0; 8];
        mac[..6].copy_from_slice(&bytes);
        Some(Self {
            port,
            mac: u64::from_le_bytes(mac),
            started: false,
        })
    }
    pub fn call(&mut self, op: u32) -> Option<u64> {
        use super::nic_abi::*;
        if op == START && !self.started {
            let port = &self.port;
            port.write(SRRCTL, SRRCTL_ADVANCED_ONE_BUFFER | (BUFFER as u32 / 1024)); // single-buffer advanced RX
            port.queue(TXQ, (DMA + RING_BYTES) as u64)?;
            port.queue(RXQ, DMA as u64)?;
            port.write(TIPG, (6 << 20) | (8 << 10) | 10); // interpacket gap timings
            port.write(TCTL, (64 << 12) | (15 << 4) | 0xa); // enable TX and pad short packets
            port.write(RCTL, (1 << 26) | (1 << 15) | 2); // strip CRC, accept broadcasts, enable RX
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            port.write(RXQ + TAIL, (SLOTS - 1) as u32);
            self.started = true;
            return Some(self.mac);
        }
        if !self.started {
            return None;
        }
        let (queue, tail) = decode_tail(op)?;
        let reg = match queue {
            Queue::Rx => RXQ,
            Queue::Tx => TXQ,
        };
        self.port.write(reg + TAIL, tail);
        Some(0)
    }
}
