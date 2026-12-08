// VT-d legacy root/context mode, four-level second-level translation. Configure
// exactly the DRHD covering the NIC. Unmapped pages and interrupt entries fault.
use super::memory::{Ram, Table, DMA, PAGE};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, AtomicU32, Ordering};

// VT-d legacy-mode register offsets in bytes from the remapping unit base.
const CAP: usize = 0x08;
const ECAP: usize = 0x10;
const GCMD: usize = 0x18;
const GSTS: usize = 0x1c;
const RTADDR: usize = 0x20;
const IQT: usize = 0x88;
const IQA: usize = 0x90;
const IRTA: usize = 0xb8;

struct Registers(usize);
impl Registers {
    fn r32(&self, o: usize) -> u32 {
        unsafe { read_volatile((self.0 + o) as *const u32) }
    }
    fn r64(&self, o: usize) -> u64 {
        unsafe { read_volatile((self.0 + o) as *const u64) }
    }
    fn w32(&self, o: usize, v: u32) {
        unsafe { write_volatile((self.0 + o) as *mut u32, v) }
    }
    fn w64(&self, o: usize, v: u64) {
        unsafe { write_volatile((self.0 + o) as *mut u64, v) }
    }
    fn wait(&self, bit: u32, set: bool) -> Option<()> {
        for _ in 0..1_000_000 {
            if (self.r32(GSTS) & bit != 0) == set {
                return Some(());
            }
            core::hint::spin_loop();
        }
        None
    }
    fn cmd(&self, value: u32, bit: u32) -> Option<()> {
        self.w32(GCMD, value);
        self.wait(bit, true)
    }
}
pub struct Domain {
    root: Table,
    context: Table,
    l4: Table,
    l3: Table,
    l2: Table,
    l1: Table,
    irq: Table,
    queue: Table,
    complete: AtomicU32,
}
impl Domain {
    pub const fn new() -> Self {
        Self {
            root: Table::empty(),
            context: Table::empty(),
            l4: Table::empty(),
            l3: Table::empty(),
            l2: Table::empty(),
            l1: Table::empty(),
            irq: Table::empty(),
            queue: Table::empty(),
            complete: AtomicU32::new(0),
        }
    }
    fn map_nic(&mut self, bdf: u16, functions: u32, ram: &Ram, size: usize, cap: u64) {
        self.root.0[usize::from(bdf >> 8) * 2] = self.context.addr() | 1;
        for function in 0..4 {
            if functions & (1 << function) == 0 {
                continue;
            }
            let slot = usize::from((bdf + function) & 255) * 2;
            self.context.0[slot] = self.l4.addr() | 1;
            self.context.0[slot + 1] = (1 << 8) | 2;
        }
        self.l4.0[0] = self.l3.addr() | 3;
        self.l3.0[0] = self.l2.addr() | 3;
        self.l2.0[0] = self.l1.addr() | 3;
        for addr in (DMA..DMA + size).step_by(PAGE) {
            let page = (addr - DMA) / PAGE;
            // Descriptor rings are bidirectional. TX payloads are read-only.
            // Some VT-d units require read permission for zero-length RX reads.
            let permissions = match page {
                0 => 3,
                1..=8 if cap & (1 << 22) != 0 => 2,
                1..=8 => 3,
                _ => 1,
            };
            self.l1.0[addr / PAGE] = ram.physical(addr) | permissions;
        }
    }
    pub fn install(
        &mut self,
        unit: u64,
        bdf: u16,
        functions: u32,
        ram: &Ram,
        size: usize,
    ) -> Option<()> {
        let r = Registers(unit as usize);
        let cap = r.r64(CAP);
        let ecap = r.r64(ECAP);
        const SET_ROOT_TABLE: u32 = 1 << 30;
        const FLUSH_WRITE_BUFFER: u32 = 1 << 27;
        const SET_INTERRUPT_TABLE: u32 = 1 << 24;
        const COMPATIBILITY_INTERRUPTS: u32 = 1 << 23;
        const QI: u32 = 1 << 26;
        const TE: u32 = 1 << 31;
        const IR: u32 = 1 << 25;
        if cap & (1 << 10) == 0
            || ecap & 0xb != 0xb
            || size == 0
            || size % PAGE != 0
            || size != 17 * PAGE
        {
            return None;
        }
        // Do not replace a live firmware DMA/interrupt domain.
        if r.r32(GSTS) & (QI | TE | IR) != 0 {
            return None;
        }
        self.map_nic(bdf, functions, ram, size, cap);
        // Global context-cache, IOTLB and interrupt-entry invalidations, followed
        // by a write-completion descriptor. No requester has bus mastering yet.
        self.queue.0[0] = 0x11;
        self.queue.0[2] = 0x12 | ((cap >> 54) & 1) << 6 | ((cap >> 55) & 1) << 7;
        self.queue.0[4] = 4;
        self.queue.0[6] = (1 << 32) | (1 << 5) | 5;
        self.queue.0[7] = self.complete.as_ptr() as u64;
        fence(Ordering::SeqCst);
        if cap & (1 << 4) != 0 {
            r.w32(GCMD, FLUSH_WRITE_BUFFER);
            r.wait(FLUSH_WRITE_BUFFER, false)?;
        }
        r.w64(RTADDR, self.root.addr());
        r.cmd(SET_ROOT_TABLE, SET_ROOT_TABLE)?;
        r.w64(IQT, 0);
        r.w64(IQA, self.queue.addr());
        r.cmd(QI, QI)?;
        r.w64(IRTA, self.irq.addr()); // two empty interrupt-remapping entries
        r.cmd(QI | SET_INTERRUPT_TABLE, SET_INTERRUPT_TABLE)?;
        r.w64(IQT, 64);
        for _ in 0..1_000_000 {
            if self.complete.load(Ordering::Acquire) == 1 {
                break;
            }
            core::hint::spin_loop();
        }
        if self.complete.load(Ordering::Acquire) != 1 {
            return None;
        }
        r.cmd(QI | IR, IR)?;
        r.wait(COMPATIBILITY_INTERRUPTS, false)?; // block compatibility-format interrupts
        r.cmd(QI | IR | TE, TE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_assigned_requester_and_dma_pages_are_present() {
        static RAM: Ram = Ram::new();
        let mut domain = Domain::new();
        let bdf = 0x1900;
        domain.map_nic(bdf, 0b1011, &RAM, 17 * PAGE, 1 << 22);
        assert_eq!(domain.root.0.iter().filter(|e| **e != 0).count(), 1);
        assert_eq!(domain.root.0[2 * 0x19], domain.context.addr() | 1);
        for (f, entry) in domain.context.0.chunks_exact(2).enumerate() {
            if matches!(f, 0 | 1 | 3) {
                assert_eq!(entry, &[domain.l4.addr() | 1, 258]);
            } else {
                assert_eq!(entry, &[0, 0]);
            }
        }
        for (i, entry) in domain.l1.0.iter().copied().enumerate() {
            let perms = match (i * PAGE).checked_sub(DMA).map(|off| off / PAGE) {
                Some(0) => 3,
                Some(1..=8) => 2,
                Some(9..=16) => 1,
                _ => 0,
            };
            assert_eq!(
                entry,
                if perms == 0 {
                    0
                } else {
                    RAM.physical(i * PAGE) | perms
                }
            );
        }
        assert!(domain.irq.0.iter().all(|entry| *entry == 0));
    }
}
