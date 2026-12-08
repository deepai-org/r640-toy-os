// Static per-VM memory and 4 KiB EPT leaves. No guest-physical ranges alias
// another VM or the monitor. Only the driver's explicit DMA segment is exported.
use super::channel::Role;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

pub const PAGE: usize = 4096;
pub const ENTRY: usize = 0x10_0000;
pub const TRANSFER: usize = 0x16_0000;
pub const DMA: usize = 0x18_0000;
pub const STACK_TOP: usize = 0x20_0000;
pub const GDT: usize = 0x4000;
pub const TSS: usize = 0x5000;
pub const MMIO: usize = 0x8000_0000;

#[repr(align(4096))]
pub struct Ram([AtomicU8; STACK_TOP]);
impl Ram {
    pub const fn new() -> Self {
        Self([const { AtomicU8::new(0) }; STACK_TOP])
    }
    pub fn physical(&self, guest: usize) -> u64 {
        &self.0[guest] as *const AtomicU8 as u64
    }
    pub fn write(&self, addr: usize, bytes: &[u8]) {
        for (slot, b) in self.0[addr..addr + bytes.len()].iter().zip(bytes) {
            slot.store(*b, Relaxed);
        }
    }
    pub fn read(&self, addr: usize, dst: &mut [u8]) {
        for (b, slot) in dst.iter_mut().zip(&self.0[addr..]) {
            *b = slot.load(Relaxed);
        }
    }
    fn word(&self, addr: usize, value: u64) {
        self.write(addr, &value.to_le_bytes());
    }
}

#[repr(C, align(4096))]
pub struct Table(pub [u64; 512]);
impl Table {
    pub const fn empty() -> Self {
        Self([0; 512])
    }
    pub fn addr(&self) -> u64 {
        self.0.as_ptr() as u64
    }
}
#[repr(C)]
pub struct Ept {
    root: Table,
    pointers: Table,
    low_directory: Table,
    ram: Table,
    io_directory: Table,
    registers: [Table; 4],
}
const READ: u64 = 1;
const WRITE: u64 = 2;
const EXEC: u64 = 4;
const WB: u64 = 6 << 3;
impl Ept {
    pub const fn new() -> Self {
        Self {
            root: Table::empty(),
            pointers: Table::empty(),
            low_directory: Table::empty(),
            ram: Table::empty(),
            io_directory: Table::empty(),
            registers: [const { Table::empty() }; 4],
        }
    }
    pub fn pointer(&self) -> u64 {
        self.root.addr() | (3 << 3) | 6
    }
    fn map(&mut self, ram: &Ram, addr: usize, end: usize, perms: u64) -> Option<()> {
        if addr % PAGE != 0 || end > STACK_TOP || addr >= end {
            return None;
        }
        for page in (addr..end).step_by(PAGE) {
            let slot = &mut self.ram.0[page / PAGE];
            if *slot != 0 {
                return None;
            }
            *slot = ram.physical(page) | WB | perms;
        }
        Some(())
    }
    pub fn bench_words(&mut self, role: Role, owners: &[Ram; 3]) {
        use super::abi::{REPLY_WORD, REQUEST_WORD};
        if role == Role::Nic {
            return;
        }
        for (address, owner, writer) in
            [(REQUEST_WORD, 1, Role::Kernel), (REPLY_WORD, 0, Role::App)]
        {
            self.ram.0[address / PAGE] = owners[owner].physical(address)
                | WB
                | READ
                | if role == writer { WRITE } else { 0 };
        }
    }
    pub fn init(
        &mut self,
        ram: &Ram,
        role: Role,
        elf: &[u8],
        bars: Option<&[(u64, usize); 4]>,
    ) -> Option<usize> {
        self.root.0[0] = self.pointers.addr() | 7;
        self.pointers.0[0] = self.low_directory.addr() | 7;
        self.low_directory.0[0] = self.ram.addr() | 7;
        // Guest CR3, PDPT and PD. Pre-set accessed/dirty bits so the processor
        // need not write the read-only stage-one tables. EPT sets final rights.
        ram.word(0x1000, 0x2000 | 0x27);
        ram.word(0x2000, 0x3000 | 0x27);
        ram.word(0x3000, 0x6000 | 0x27);
        // Only payload pages are user-accessible. Paging and descriptor tables
        // remain supervisor-only, including in the kernel and driver guests.
        for addr in (0..STACK_TOP).step_by(PAGE) {
            let access = if addr >= ENTRY { 0x67 } else { 0x63 };
            ram.word(0x6000 + addr / PAGE * 8, addr as u64 | access);
        }
        self.map(ram, 0x1000, 0x7000, READ)?;
        for (i, desc) in [
            0,
            0,
            0,
            0x00cff3000000ffff,
            0x00affb000000ffff,
            0x00008b0050000067,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            ram.word(GDT + i * 8, desc);
        }
        ram.write(TSS + 102, &104u16.to_le_bytes());
        if role == Role::Nic {
            ram.word(0x2000 + 2 * 8, 0x7000 | 0x27);
            self.map(ram, 0x7000, 0x8000, READ)?;
            self.pointers.0[2] = self.io_directory.addr() | 7;
            for (function, &(base, size)) in bars?.iter().enumerate() {
                if size == 0 {
                    continue;
                }
                let table = &mut self.registers[function];
                self.io_directory.0[function] = table.addr() | 7;
                ram.word(
                    0x7000 + 8 * function,
                    (MMIO + function * STACK_TOP) as u64 | 0xe7,
                );
                for (i, entry) in table.0.get_mut(..size / PAGE)?.iter_mut().enumerate() {
                    *entry = (base + (i * PAGE) as u64) | READ | WRITE;
                }
            }
        } else if bars.is_some() {
            return None;
        }
        self.map(ram, STACK_TOP - 32 * 1024, STACK_TOP, READ | WRITE)?;
        if elf.get(..7)? != b"\x7fELF\x02\x01\x01"
            || u16_at(elf, 18)? != 62
            || u64_at(elf, 24)? != ENTRY as u64
        {
            return None;
        }
        let ph = usize::try_from(u64_at(elf, 32)?).ok()?;
        if u16_at(elf, 54)? != 56 {
            return None;
        }
        let mut dma_len = 0;
        for i in 0..usize::from(u16_at(elf, 56)?) {
            let h = elf.get(ph.checked_add(i * 56)?..)?.get(..56)?;
            if u32_at(h, 0)? != 1 {
                continue;
            }
            let flags = u32_at(h, 4)?;
            let file = usize::try_from(u64_at(h, 8)?).ok()?;
            let addr = usize::try_from(u64_at(h, 16)?).ok()?;
            let size = usize::try_from(u64_at(h, 32)?).ok()?;
            let mem = usize::try_from(u64_at(h, 40)?).ok()?;
            if mem == 0 {
                continue;
            }
            let end = addr.checked_add(mem)?;
            if size > mem || addr != u64_at(h, 24)? as usize {
                return None;
            }
            let perms = match flags {
                4 => READ,
                5 => READ | EXEC,
                6 => READ | WRITE,
                _ => return None,
            };
            if addr == DMA && role == Role::Nic && end <= 0x1c0000 && size == 0 && perms == 3 {
                dma_len = mem;
            } else if addr == TRANSFER && mem == PAGE && size == 0 && perms == 3 {
                // Fixed private IPC transfer page.
            } else if addr < ENTRY || end > TRANSFER {
                return None;
            }
            self.map(ram, addr, end, perms)?;
            ram.write(addr, elf.get(file..file.checked_add(size)?)?);
        }
        if self.ram.0[ENTRY / PAGE] & EXEC == 0
            || self.ram.0[TRANSFER / PAGE] & 7 != 3
            || (role == Role::Nic) != (dma_len > 0)
        {
            return None;
        }
        Some(dma_len)
    }
}
fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

#[cfg(test)]
impl Ept {
    pub fn permissions(&self, gpa: usize) -> u64 {
        if gpa < STACK_TOP {
            self.ram.0[gpa / PAGE] & 7
        } else if (MMIO..MMIO + 4 * STACK_TOP).contains(&gpa) {
            self.registers[(gpa - MMIO) / STACK_TOP].0[(gpa - MMIO) % STACK_TOP / PAGE] & 7
        } else {
            0
        }
    }
}
