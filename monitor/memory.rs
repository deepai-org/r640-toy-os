#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
// Each guest owns its RAM. Only endpoint pages alias between guest EPTs.
use super::{channel::Role, jit};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering::Relaxed};

mod entry;
use entry::{AtomicLeaf, EptDirectory, EptLeaf, GuestPage, OwnedPage, Perms};

pub mod workload { include!(env!("WORKLOAD_FILES")); }
pub use super::page::{Table, PAGE};
pub const ENTRY: usize = 0x10_0000;
use super::channel::{Direction, Page as Mailbox, MAILBOX_COUNT};
static MAILBOXES: [Mailbox; MAILBOX_COUNT] = [const { Mailbox::empty() }; MAILBOX_COUNT];
pub const DMA: usize = 0x18_0000;
pub const STACK_TOP: usize = 0x20_0000;
pub const SHIM_ENTRY: usize = 0x80000;
pub const SHIM_STACK_TOP: usize = SHIM_ENTRY + 2 * PAGE;
#[repr(C, align(4096))]
struct SharedCode([u8; PAGE]);
static SHIM: SharedCode = SharedCode(*include_bytes!(env!("SHIM_IMAGE")));

pub const GDT: usize = 0x4000;
pub const TSS: usize = 0x5000;

// The low 2 MiB retain the original layout. Only the Linux task gets private
// backing above 4 MiB for conventional static x86-64 Linux executables.
const HIGH_BASE: usize = 4 << 20;
const LIBRARY_BYTES: usize = include_bytes!(env!("PYTHON_ZIP")).len();
pub(super) static JIT_PUBLISH: AtomicU64 = AtomicU64::new(0);
pub(super) static JIT_REOPEN: AtomicU64 = AtomicU64::new(0);
pub const NODE: bool = matches!(env!("LINUX_EXECUTABLE").as_bytes(), b"node");
pub const LINUX_END: usize = if NODE {
    128 << 20
} else if matches!(env!("LINUX_EXECUTABLE").as_bytes(), b"redis-server" | b"haproxy" | b"memcached") {
    64 << 20
} else if LIBRARY_BYTES == 0 {
    32 << 20
} else {
    48 << 20
};
const JIT_BYTES: usize = if NODE { jit::BACKED } else { 0 };
// One guest page table covers the entire physically backed code window.
const JIT_PT: usize = 0x50000;
const USER_PTE: u64 = 0x67; // present, writable, user, accessed, dirty
const STAGING_PTE: u64 = USER_PTE | (1 << 9); // software-owned marker

const _: () = assert!(0x6000 + (LINUX_END / STACK_TOP) * PAGE <= JIT_PT);
const FILE_BANKS: usize = if workload::FILES.is_empty() { 0 } else { LINUX_END / STACK_TOP };
const _: () = assert!(!NODE || LINUX_END / STACK_TOP + FILE_BANKS <= jit::BASE / STACK_TOP);

#[repr(C, align(4096))]
struct LeafTable([AtomicLeaf; 512]);
impl LeafTable {
    const fn empty() -> Self { Self([const { AtomicLeaf::empty() }; 512]) }
}

// Only the heap banks of an interpreted process use these EPT leaves.
struct FileViews {
    data: [LeafTable; FILE_BANKS],
    exec: [LeafTable; FILE_BANKS],
    active: AtomicBool,
    generation: AtomicU64,
}
impl FileViews {
    const fn new() -> Self {
        Self {
            data: [const { LeafTable::empty() }; FILE_BANKS],
            exec: [const { LeafTable::empty() }; FILE_BANKS],
            active: AtomicBool::new(false),
            generation: AtomicU64::new(0),
        }
    }

    fn protect(&self, page: usize, physical: OwnedPage, execute: bool) {
        let bank = page / STACK_TOP;
        let slot = page % STACK_TOP / PAGE;
        let data = &self.data[bank].0[slot];
        let exec = &self.exec[bank].0[slot];

        let alias = if execute { physical.leaf(Perms::Execute) } else { EptLeaf::EMPTY };
        if exec.get() == alias { return; }
        if execute {
            data.set(physical.leaf(Perms::Read));
            exec.set(physical.leaf(Perms::Execute));
        } else {
            exec.set(EptLeaf::EMPTY);
            data.set(physical.leaf(Perms::Write));
        }
        // Mapping writers hold the translation rendezvous. Saturation forces
        // every later entry to invalidate instead of reusing an old generation.
        self.changed();
    }
    fn changed(&self) {
        let generation = self.generation.load(Relaxed);
        self.generation.store(generation.saturating_add(1), core::sync::atomic::Ordering::Release);
    }
}
#[repr(C, align(4096))]
pub struct LinuxPages(
    [AtomicU8; LINUX_END - HIGH_BASE],
    [AtomicU8; JIT_BYTES],
    AtomicUsize,
    FileViews,
    [LeafTable; if NODE { 2 } else { 0 }],
);
impl LinuxPages {
    pub const fn new() -> Self {
        Self(
            [const { AtomicU8::new(0) }; LINUX_END - HIGH_BASE],
            [const { AtomicU8::new(0) }; JIT_BYTES],
            AtomicUsize::new(0),
            FileViews::new(),
            [const { LeafTable::empty() }; if NODE { 2 } else { 0 }],
        )
    }
}

#[repr(C, align(4096))]
pub struct Ram(
    [AtomicU8; STACK_TOP],
    [AtomicU8; LINUX_END / PAGE],
    AtomicUsize,
    Option<&'static LinuxPages>,
    AtomicUsize, // initial process break
    AtomicUsize, // current process break
    pub(super) super::package::Descriptors,
);
const LINUX_SP: usize = STACK_TOP - 8192;
pub const LINUX_RANDOM: usize = LINUX_SP + 384;
pub fn socket_endpoint(slot: usize) -> Option<super::channel::Endpoint<'static>> {
    if slot >= super::channel::THREAD_SLOTS {
        return None;
    }
    Some(super::channel::Endpoint {
        outbound: Direction::SocketCall,
        own: &MAILBOXES[Direction::SocketCall.index() + slot],
        peer: &MAILBOXES[Direction::SocketReturn.index() + slot],
    })
}
impl Ram {
    pub const fn new() -> Self {
        Self(
            [const { AtomicU8::new(0) }; STACK_TOP],
            [const { AtomicU8::new(0) }; LINUX_END / PAGE],
            AtomicUsize::new(0),
            None,
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            super::package::Descriptors::new(),
        )
    }
    pub const fn with_linux_pages(high: &'static LinuxPages) -> Self {
        let mut ram = Self::new();
        ram.3 = Some(high);
        ram
    }
    pub fn reserve_code_range(&self, len: usize) -> Result<usize, i32> {
        let high = self.3.filter(|_| NODE).ok_or(12)?;
        let size = len.checked_next_multiple_of(PAGE).ok_or(12)?;
        if !(jit::BACKED..=jit::MAX_RESERVATION).contains(&size) {
            return Err(12);
        }
        high.2
            .compare_exchange(0, size, Relaxed, Relaxed)
            .map_err(|_| 12)?;
        Ok(jit::BASE)
    }
    pub fn release_code_range(&self, address: usize, len: usize) -> Result<(), i32> {
        let high = self.3.filter(|_| NODE).ok_or(22)?;
        let offset = address.checked_sub(jit::BASE).ok_or(22)?;
        let end = offset
            .checked_add(len.checked_next_multiple_of(PAGE).ok_or(22)?)
            .ok_or(22)?;
        if len == 0 || offset % PAGE != 0 || end != high.2.load(Relaxed) {
            return Err(22);
        }
        for i in (offset / PAGE)..(end.min(jit::BACKED) / PAGE) {
            self.set_code_pte(i, jit::PageState::Uncommitted);
        }
        high.2.store(offset, Relaxed);
        Ok(())
    }
    fn code_pte(&self, index: usize) -> u64 {
        let mut bytes = [0; 8];
        self.read(JIT_PT + index * 8, &mut bytes);
        u64::from_le_bytes(bytes)
    }
    pub fn prepare_code(&self, address: usize, len: usize, protection: u64) -> Result<(), i32> {
        let high = self.3.filter(|_| NODE).ok_or(22)?;
        let pages = jit::backed_pages(address, len).ok_or(12)?;
        if pages.end * PAGE > high.2.load(Relaxed) {
            return Err(12);
        }
        let state = jit::PageState::prepare(protection).ok_or(13)?;
        for i in pages {
            if self.code_pte(i) == 0 && state != jit::PageState::Uncommitted {
                for b in &high.1[i * PAGE..(i + 1) * PAGE] {
                    b.store(0, Relaxed);
                }
            }
            self.set_code_pte(i, state);
        }
        Ok(())
    }
    fn set_code_pte(&self, i: usize, state: jit::PageState) {
        let addr = jit::BASE + i * PAGE;
        // The user mapping and the sole active EPT leaf select the same view.
        // The guest cannot write its own page tables. The VM-wide rendezvous
        // stops its vCPUs; VPID and global PTEs are disabled.
        let pte = match state {
            jit::PageState::Uncommitted => 0,
            jit::PageState::Data => addr as u64 | USER_PTE,
            jit::PageState::Staging => addr as u64 | STAGING_PTE,
            jit::PageState::Published => (addr + jit::BACKED) as u64 | USER_PTE,
        };
        let Some(high) = self.3 else { return };
        if pte == self.code_pte(i) { return; }
        let [data, exec] = high.4.as_slice() else { return };
        let Some(backing) = OwnedPage::jit(self, i) else { return };
        // All sibling vCPUs are stopped. Revoke both aliases before granting one.
        if option_env!("LINUX_DIAGNOSTIC") == Some("1") {
            if state == jit::PageState::Published && data.0[i].get() != EptLeaf::EMPTY {
                JIT_PUBLISH.fetch_add(1, Relaxed);
            } else if matches!(state, jit::PageState::Staging | jit::PageState::Data)
                && exec.0[i].get() != EptLeaf::EMPTY {
                JIT_REOPEN.fetch_add(1, Relaxed);
            }
        }
        data.0[i].set(EptLeaf::EMPTY);
        exec.0[i].set(EptLeaf::EMPTY);
        match state {
            jit::PageState::Uncommitted => (),
            jit::PageState::Published => exec.0[i].set(backing.leaf(Perms::Execute)),
            _ => data.0[i].set(backing.leaf(Perms::Write)),
        }
        self.word(JIT_PT + i * 8, pte);
        high.3.changed();
    }
    pub fn code_fault(&self, physical: usize, access: u64) -> bool {
        if !NODE || self.3.is_none() {
            return false;
        }
        let page = physical & !(PAGE - 1);
        let Some(offset) = page.checked_sub(jit::BASE) else {
            return false;
        };
        if offset >= 2 * jit::BACKED {
            return false;
        }
        let i = (offset % jit::BACKED) / PAGE;
        let pte = self.code_pte(i);
        // A sibling may have handled the same fault while this core was
        // waiting for the VM-wide rendezvous. Retry its current mapping.
        let writable = (jit::BASE + i * PAGE) as u64;
        if (access & 7 == 4
            && offset < jit::BACKED
            && pte == (writable + jit::BACKED as u64 | USER_PTE))
            || (matches!(access & 7, 2 | 3)
                && offset >= jit::BACKED
                && pte == (writable | STAGING_PTE))
        {
            return true;
        }
        let next = match access & 7 {
            4 if offset < jit::BACKED && pte == (page as u64 | STAGING_PTE) => {
                jit::PageState::Staging.publish()
            }
            2 | 3 if offset >= jit::BACKED && pte == (page as u64 | USER_PTE) => {
                jit::PageState::Published.reopen()
            }
            _ => None,
        };
        if let Some(state) = next {
            self.set_code_pte(i, state);
            true
        } else {
            false
        }
    }
    pub(super) fn backing(&self, addr: usize, len: usize) -> Option<&[AtomicU8]> {
        let (backing, start) = if addr < STACK_TOP {
            (&self.0[..], addr)
        } else {
            (&self.3?.0[..], addr.checked_sub(HIGH_BASE)?)
        };
        backing.get(start..start.checked_add(len)?)
    }
    fn limit(&self) -> usize {
        if self.3.is_some() {
            LINUX_END
        } else {
            STACK_TOP
        }
    }
    // The heap belongs to this process. EPT grants RW/NX only to its bounded
    // backing. Guest PTEs control presence. VPID and global pages are disabled,
    // so the next VM entry starts with fresh guest linear translations.
    pub fn program_break(&self, requested: usize) -> usize {
        let old = self.5.load(Relaxed);
        let floor = self.4.load(Relaxed);
        if floor == 0 || requested < floor || requested > self.limit() {
            return old;
        }
        let before = old.next_multiple_of(PAGE);
        let after = requested.next_multiple_of(PAGE);
        if after > before
            && (before..after)
                .step_by(PAGE)
                .any(|p| self.1[p / PAGE].load(Relaxed) & ANONYMOUS != 0)
        {
            return old;
        }
        for page in (before.min(after)..before.max(after)).step_by(PAGE) {
            if after > before {
                let Some(bytes) = self.backing(page, PAGE) else {
                    return old;
                };
                for byte in bytes {
                    byte.store(0, Relaxed);
                }
                self.word(0x6000 + page / PAGE * 8, GuestPage::Write.encode(page));
                self.1[page / PAGE].store((READ | WRITE) as u8, Relaxed);
            } else {
                self.word(0x6000 + page / PAGE * 8, 0);
                self.1[page / PAGE].store(0, Relaxed);
            }
        }
        self.5.store(requested, Relaxed);
        requested
    }
    fn file_views(&self) -> Option<&'static FileViews> {
        self.3.map(|high| &high.3).filter(|v| v.active.load(Relaxed))
    }

    pub fn ept_generation(&self) -> Option<u64> {
        let high = self.3?;
        if !NODE && !self.has_file_views() { return None; }
        Some(high.3.generation.load(core::sync::atomic::Ordering::Acquire))
    }

    pub fn has_file_views(&self) -> bool { self.file_views().is_some() }

    fn revoke_file_exec(&self, page: usize) {
        if let (Some(views), Some(physical)) = (self.file_views(), OwnedPage::ram(self, page)) {
            views.protect(page, physical, false);
        }
    }

    fn anon_protection(&self, page: usize, prot: u8) {
        let pte = match prot {
            0 => GuestPage::Absent,
            1 => GuestPage::Read,
            3 => GuestPage::Write,
            5 => GuestPage::FileExec,
            _ => return,
        };
        self.word(0x6000 + page / PAGE * 8, pte.encode(page));
        self.1[page / PAGE].store(ANONYMOUS | prot, Relaxed);
    }
    pub fn allocation_stats(&self) -> [usize; 4] {
        let floor = self.5.load(Relaxed).next_multiple_of(PAGE);
        let mut free = 0;
        let mut run = 0;
        let mut largest = 0;
        for page in (floor..self.limit()).step_by(PAGE) {
            if self.1[page / PAGE].load(Relaxed) == 0 {
                free += PAGE;
                run += PAGE;
                largest = largest.max(run);
            } else {
                run = 0;
            }
        }
        [self.4.load(Relaxed), floor, free, largest]
    }
    pub fn map_anonymous(&self, len: usize, prot: u8) -> Result<usize, i32> {
        if !matches!(prot, 0 | 1 | 3) { return Err(22); }
        let floor = self.5.load(Relaxed).next_multiple_of(PAGE);
        let size = len
            .checked_next_multiple_of(PAGE)
            .filter(|&n| n != 0)
            .ok_or(22)?;
        if floor == 0 || size > self.limit() - floor {
            return Err(12);
        }
        let mut available = 0;
        for page in (floor..self.limit()).step_by(PAGE).rev() {
            if self.1[page / PAGE].load(Relaxed) != 0 {
                available = 0;
                continue;
            }
            available += PAGE;
            if available == size {
                for p in (page..page + size).step_by(PAGE) {
                    for byte in self.backing(p, PAGE).ok_or(12)? {
                        byte.store(0, Relaxed);
                    }
                    self.anon_protection(p, prot);
                }
                return Ok(page);
            }
        }
        Err(12)
    }
    pub fn map_file(&self, data: &[u8], offset: usize, addr: usize, len: usize, prot: u8, fixed: bool) -> Result<usize, i32> {
        if !self.has_file_views() || !matches!(prot, 1 | 3 | 5) || offset % PAGE != 0 || offset >= data.len() { return Err(22); }
        let dest = if fixed { self.replace_anonymous(addr, len, 0)? } else { self.map_anonymous(len, 0)? };
        let size = len.checked_next_multiple_of(PAGE).ok_or(22)?;
        let source = &data[offset..];
        self.write(dest, &source[..source.len().min(size)]);
        for page in (dest..dest + size).step_by(PAGE) {
            if prot == 5 {
                self.file_views().ok_or(22)?.protect(page, OwnedPage::ram(self, page).ok_or(12)?, true);
            }
            self.anon_protection(page, prot);
        }
        Ok(dest)
    }
    // Linux MADV_DONTNEED on private anonymous pages discards their contents.
    // Validate the whole range before zeroing even when it is currently PROT_NONE.
    pub fn discard(&self, addr: usize, len: usize) -> Result<(), i32> {
        if !addr.is_multiple_of(PAGE) {
            return Err(22);
        }
        let end = addr
            .checked_add(len)
            .and_then(|n| n.checked_next_multiple_of(PAGE))
            .ok_or(22)?;
        if len == 0 {
            return Ok(());
        }
        if let Some(high) = self.3.filter(|_| NODE && addr >= jit::BASE) {
            let pages = jit::backed_pages(addr, len).ok_or(12)?;
            if pages.end * PAGE > high.2.load(Relaxed) {
                return Err(12);
            }
            // Published pages may only change through the staging transition.
            if pages
                .clone()
                .any(|i| self.code_pte(i) & !(PAGE as u64 - 1) >= (jit::BASE + jit::BACKED) as u64)
            {
                return Err(13);
            }
            for byte in &high.1[pages.start * PAGE..pages.end * PAGE] {
                byte.store(0, Relaxed);
            }
            return Ok(());
        }
        if addr < HIGH_BASE
            || end > self.limit()
            || !(addr..end)
                .step_by(PAGE)
                .all(|p| self.1[p / PAGE].load(Relaxed) & (ANONYMOUS | EXEC as u8) == ANONYMOUS)
        {
            return Err(12);
        }
        for byte in self.backing(addr, end - addr).ok_or(12)? {
            byte.store(0, Relaxed);
        }
        Ok(())
    }
    pub fn change_anonymous(&self, addr: usize, len: usize, prot: Option<u8>) -> Result<(), i32> {
        self.update_anonymous(addr, len, prot, false)
    }
    // MAP_FIXED can replace only data pages already reserved by this process.
    pub fn replace_anonymous(&self, addr: usize, len: usize, prot: u8) -> Result<usize, i32> {
        if !matches!(prot, 0 | 1 | 3) {
            return Err(22);
        }
        self.update_anonymous(addr, len, Some(prot), true)?;
        Ok(addr)
    }
    fn update_anonymous(&self, addr: usize, len: usize, prot: Option<u8>, zero: bool) -> Result<(), i32> {
        if !matches!(prot, None | Some(0 | 1 | 3)) { return Err(22); }
        if addr % PAGE != 0 || len == 0 {
            return Err(22);
        }
        let end = addr
            .checked_add(len)
            .and_then(|n| n.checked_next_multiple_of(PAGE))
            .ok_or(12)?;
        if addr < HIGH_BASE || end > self.limit() {
            return Err(12);
        }
        let pages = (addr..end).step_by(PAGE);
        if !pages
            .clone()
            .all(|p| self.1[p / PAGE].load(Relaxed) & ANONYMOUS != 0)
        {
            return Err(12);
        }
        for page in pages.clone() { self.revoke_file_exec(page); }
        if zero {
            for byte in self.backing(addr, end - addr).ok_or(12)? {
                byte.store(0, Relaxed);
            }
        }
        for page in pages {
            self.anon_protection(page, prot.unwrap_or(0));
            if prot.is_none() {
                self.1[page / PAGE].store(0, Relaxed);
            }
        }
        Ok(())
    }
    // Only permission removal is supported. Validate every page before
    // changing any PTE. The read-only paging structures are monitor-owned.
    pub fn read_only(&self, addr: usize, len: usize) -> Result<(), i32> {
        if addr % PAGE != 0 {
            return Err(22);
        }
        let size = len.checked_next_multiple_of(PAGE).ok_or(12)?;
        if !self.user_range(addr, size, false) {
            return Err(12);
        }
        let pages = (addr..addr.checked_add(size).ok_or(12)?).step_by(PAGE);
        // Executability is an EPT decision. This path only removes write
        // permission from non-executable data (glibc RELRO).
        if pages
            .clone()
            .any(|p| self.1[p / PAGE].load(Relaxed) & EXEC as u8 != 0)
        {
            return Err(13);
        }
        for page in pages {
            self.word(0x6000 + page / PAGE * 8, GuestPage::Read.encode(page));
            self.1[page / PAGE].fetch_and(!(WRITE as u8), Relaxed);
        }
        Ok(())
    }
    pub fn physical(&self, guest: usize) -> Option<u64> {
        Some(self.backing(guest, 1)?.as_ptr() as u64)
    }
    pub fn write(&self, addr: usize, bytes: &[u8]) -> bool {
        let Some(range) = self.backing(addr, bytes.len()) else {
            return false;
        };
        for (slot, b) in range.iter().zip(bytes) {
            slot.store(*b, Relaxed);
        }
        true
    }
    pub fn start(&self, role: Role) -> (u64, u64) {
        if role.linux_abi() {
            (self.2.load(Relaxed) as u64, LINUX_SP as u64)
        } else {
            (ENTRY as u64, (STACK_TOP - 8) as u64)
        }
    }
    pub fn user_range(&self, addr: usize, size: usize, write: bool) -> bool {
        self.permitted(addr, size, if write { WRITE } else { READ })
    }
    fn permitted(&self, addr: usize, len: usize, perm: u64) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = addr.checked_add(len - 1) else {
            return false;
        };
        addr >= ENTRY
            && end < self.limit()
            && (addr / PAGE..=end / PAGE).all(|p| self.1[p].load(Relaxed) & perm as u8 != 0)
    }
    pub fn is_syscall(&self, rip: usize) -> bool {
        self.code_pair(rip, [0x0f, 0x05])
    }
    pub fn code_pair(&self, rip: usize, bytes: [u8; 2]) -> bool {
        self.permitted(rip, 2, EXEC)
            && self
                .backing(rip, 2)
                .is_some_and(|v| v[0].load(Relaxed) == bytes[0] && v[1].load(Relaxed) == bytes[1])
    }
    pub fn read(&self, addr: usize, dst: &mut [u8]) -> bool {
        let Some(range) = self.backing(addr, dst.len()) else {
            return false;
        };
        for (b, slot) in dst.iter_mut().zip(range) {
            *b = slot.load(Relaxed);
        }
        true
    }
    fn word(&self, addr: usize, value: u64) {
        self.write(addr, &value.to_le_bytes());
    }
}

#[repr(C)]
pub struct Ept {
    root: EptDirectory,
    pointers: EptDirectory,
    low_directory: EptDirectory,
    ram: [LeafTable; LINUX_END / STACK_TOP],
    #[cfg(test)]
    views: Option<&'static FileViews>,
}
const ANONYMOUS: u8 = 8; // Software ownership bit, never copied into an EPT entry.
const READ: u64 = 1;
const WRITE: u64 = 2;
const EXEC: u64 = 4;
const WB: u64 = 6 << 3;
impl Ept {
    pub const fn new() -> Self {
        Self {
            root: EptDirectory::empty(),
            pointers: EptDirectory::empty(),
            low_directory: EptDirectory::empty(),
            ram: [const { LeafTable::empty() }; LINUX_END / STACK_TOP],
            #[cfg(test)]
            views: None,
        }
    }
    pub fn pointer(&self) -> u64 {
        self.root.addr() | (3 << 3) | 6
    }
    fn map(&mut self, ram: &Ram, addr: usize, end: usize, perms: Perms) -> Option<()> {
        if addr % PAGE != 0
            || end > ram.limit()
            || addr >= end
            || (end > STACK_TOP && addr < HIGH_BASE)
        {
            return None;
        }
        for page in (addr..end).step_by(PAGE) {
            let slot = &mut self.ram[page / STACK_TOP].0[(page % STACK_TOP) / PAGE];
            if slot.get() != EptLeaf::EMPTY {
                return None;
            }
            slot.set(OwnedPage::ram(ram, page)?.leaf(perms));
            ram.1[page / PAGE].store(perms as u8, Relaxed);
        }
        Some(())
    }
    pub fn init(&mut self, ram: &Ram, role: Role, elf: &[u8]) -> Option<usize> {
        self.root.link(0, &self.pointers);
        self.pointers.link(0, &self.low_directory);
        for n in 0..ram.limit() / STACK_TOP {
            self.low_directory.link_leaves(n, &self.ram[n]);
        }
        // Guest CR3, PDPT and PD. Pre-set accessed/dirty bits so the processor
        // need not write the read-only stage-one tables. EPT sets final rights.
        ram.word(0x1000, 0x2000 | 0x27);
        ram.word(0x2000, 0x3000 | 0x27);
        for n in 0..ram.limit() / STACK_TOP {
            ram.word(0x3000 + n * 8, (0x6000 + n * PAGE) as u64 | 0x27);
        }
        // Only payload pages are user-accessible. Paging and descriptor tables
        // remain supervisor-only, including in the kernel and driver guests.
        for addr in (0..ram.limit()).step_by(PAGE) {
            let access = if addr >= ENTRY { GuestPage::Write } else { GuestPage::Supervisor };
            ram.word(0x6000 + addr / PAGE * 8, access.encode(addr));
        }
        self.map(ram, 0x1000, 0x6000 + ram.limit() / STACK_TOP * PAGE, Perms::Read)?;
        if NODE && role.linux_abi() {
            let high = ram.3?;
            self.map(ram, JIT_PT, JIT_PT + PAGE, Perms::Read)?;
            ram.word(0x3000 + jit::BASE / STACK_TOP * 8, JIT_PT as u64 | 0x27);
            for (alias, table) in high.4.iter().enumerate() {
                self.low_directory.link_leaves(jit::BASE / STACK_TOP + alias, table);
            }
        }
        if role.linux_abi() {
            self.ram[0].0[SHIM_ENTRY / PAGE].set(OwnedPage::shim_code());
            self.map(ram, SHIM_ENTRY + PAGE, SHIM_STACK_TOP, Perms::Write)?;
        }
        for (i, desc) in [
            0,
            if role.linux_abi() { 0x00af9b000000ffff } else { 0 },
            if role.linux_abi() { 0x00cf93000000ffff } else { 0 },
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
        let stack_size = match role {
            role if role.linux_abi() => 128 * 1024,
            Role::Kernel => 96 * 1024, // network queues and per-thread pending I/O
            _ => 32 * 1024,
        };
        self.map(ram, STACK_TOP - stack_size, STACK_TOP, Perms::Write)?;
        let mut interpreter = None;
        let mut interpreter_base = 0;
        let mut dma_len = 0;
        let mut phdr_address = None;
        let mut image_end: usize = 0;
        let mut application_entry = 0;
        let mut entry = 0;
        for is_interpreter in [false, true] {
            let elf = if is_interpreter {
                let Some(loader) = interpreter else { break };
                interpreter_base = image_end.max(HIGH_BASE).checked_next_multiple_of(PAGE)?;
                loader
            } else { elf };
            let pie = role.linux_abi() && u16_at(elf, 16)? == 3;
            let bias = if is_interpreter { interpreter_base } else if pie { HIGH_BASE } else { 0 };
            if is_interpreter && !pie { return None; }
            if elf.get(..7)? != b"\x7fELF\x02\x01\x01"
                || u16_at(elf, 18)? != 62
                || (!pie && u16_at(elf, 16)? != 2)
                || (!role.linux_abi() && u64_at(elf, 24)? != ENTRY as u64)
            {
                return None;
            }
            let ph = usize::try_from(u64_at(elf, 32)?).ok()?;
            if u16_at(elf, 54)? != 56 {
                return None;
            }
            let image_entry = usize::try_from(u64_at(elf, 24)?).ok()?.checked_add(bias)?;
            let mut executable_entry = false;
            for i in 0..usize::from(u16_at(elf, 56)?) {
                let h = elf.get(ph.checked_add(i * 56)?..)?.get(..56)?;
                if u32_at(h, 0)? == 3 {
                    if !role.linux_abi() || interpreter.is_some() || is_interpreter { return None; }
                    let pos = usize::try_from(u64_at(h, 8)?).ok()?;
                    let len = usize::try_from(u64_at(h, 32)?).ok()?;
                    let path = elf.get(pos..pos.checked_add(len)?)?.strip_suffix(&[0])?;
                    interpreter = Some(workload::FILES.iter().find(|(name, _)| name.as_bytes() == path)?.1);
                }
                if !role.linux_abi() && !pie && u32_at(h, 0)? == 2 {
                    return None;
                }
                if u32_at(h, 0)? != 1 {
                    continue;
                }
                let flags = u32_at(h, 4)?;
                let file = usize::try_from(u64_at(h, 8)?).ok()?;
                let virtual_addr = usize::try_from(u64_at(h, 16)?).ok()?;
                let addr = virtual_addr.checked_add(bias)?;
                let size = usize::try_from(u64_at(h, 32)?).ok()?;
                let mem = usize::try_from(u64_at(h, 40)?).ok()?;
                if mem == 0 {
                    continue;
                }
                let end = addr.checked_add(mem)?;
                if size > mem || virtual_addr != u64_at(h, 24)? as usize {
                    return None;
                }
                let perms = match flags {
                    4 => Perms::Read,
                    5 => Perms::Execute,
                    6 => Perms::Write,
                    _ => return None,
                };
                if addr == DMA && role == Role::Nic && end <= 0x1c0000 && size == 0 && perms as u64 == 3 {
                    dma_len = mem;
                } else if role == Role::Kernel
                    && addr == 0x20000
                    && end <= ENTRY
                    && perms as u64 == READ
                    && size == mem
                {
                    // Read-only library segment inside the kernel sibling's own low memory.
                    for p in (addr..end).step_by(PAGE) {
                        ram.word(0x6000 + p / PAGE * 8, GuestPage::Read.encode(p));
                    }
                } else if addr < ENTRY
                    || (end > super::channel::BASE
                        && !(role.linux_abi() && addr >= HIGH_BASE && end <= ram.limit()))
                {
                    return None;
                }
                executable_entry |= perms as u64 & EXEC != 0 && (addr..end).contains(&image_entry);
                image_end = image_end.max(end);
                let page = addr & !(PAGE - 1);
                if role.linux_abi() {
                    if addr % PAGE != file % PAGE {
                        return None;
                    }
                    let headers_end = ph.checked_add(usize::from(u16_at(elf, 56)?) * 56)?;
                    if file <= ph && headers_end <= file.checked_add(size)? {
                        if !is_interpreter { phdr_address = Some(addr + (ph - file)); }
                    }
                } else if page != addr {
                    return None;
                }
                self.map(ram, page, end, perms)?;
                ram.write(addr, elf.get(file..file.checked_add(size)?)?);
            }
            if !executable_entry { return None; }
            entry = image_entry;
            if !is_interpreter { application_entry = entry; }
        }
        if role.linux_abi() {
            if ram.3.is_some() {
                let heap = image_end.max(HIGH_BASE).next_multiple_of(PAGE);
                if heap < ram.limit() {
                    self.map(ram, heap, ram.limit(), Perms::Write)?;
                    if interpreter.is_some() {
                        let views = &ram.3?.3;
                        for bank in heap / STACK_TOP..ram.limit() / STACK_TOP {
                            let data = views.data.get(bank)?;
                            let exec = views.exec.get(bank)?;
                            for (leaf, initial) in data.0.iter().zip(&self.ram[bank].0) {
                                leaf.set(initial.get());
                            }
                            self.low_directory.link_leaves(bank, data);
                            self.low_directory.link_leaves(LINUX_END / STACK_TOP + bank, exec);
                        }
                        views.active.store(true, Relaxed);
                        #[cfg(test)]
                        { self.views = Some(views); }
                    }
                    for page in (heap..ram.limit()).step_by(PAGE) {
                        ram.word(0x6000 + page / PAGE * 8, 0);
                        ram.1[page / PAGE].store(0, Relaxed);
                    }
                    ram.4.store(heap, Relaxed);
                    ram.5.store(heap, Relaxed);
                }
            }
            // Linux process entry: argc, argv, envp, then (tag,value) auxv pairs.
            let args: &[&[u8]] = if role == Role::Linux && !workload::ARGS.is_empty() { workload::ARGS } else { match option_env!("LINUX_EXECUTABLE") {
                Some("dropbearmulti") if role == Role::Shell => &[b"/bin/bash", b"--noprofile", b"--norc", b"-s"],
                Some("dropbearmulti") => &[b"dropbear", b"-i", b"-E", b"-m", b"-s", b"-w", b"-k", b"-z", b"-R", b"-D", b"/auth"],
                Some("curl") => &[b"/curl", b"-q", b"-4", b"--noproxy", b"*", b"--max-time", b"15",
                    b"--http1.0", b"--fail-early", b"-sSI", b"-w", b"%{remote_ip} %{http_code}\n",
                    b"-o", b"/dev/null", b"http://1.1.1.1/", b"-o", b"/dev/null", b"http://1.0.0.1/"],
                Some("openssl") if option_env!("LINUX_MODE") == Some("tls-server") => &[
                    b"/openssl", b"s_server", b"-4", b"-accept", b"8080", b"-cert", b"/identity.pem",
                    b"-key", b"/identity.pem", b"-WWW",
                ],
                Some("openssl") => &[
                    b"/openssl", b"s_client", b"-4", b"-quiet", b"-connect", b"192.168.1.9:8080",
                    b"-CAfile", b"/ca.pem", b"-verify_return_error", b"-verify_hostname",
                    if option_env!("LINUX_MODE") == Some("tls-client-wrong") { b"wrong.test" } else { b"r640.test" },
                ],
                Some("memcached") => &[
                    b"/memcached", b"-l", env!("LINUX_BIND").as_bytes(), b"-p", b"8080",
                    b"-m", b"4", b"-c", b"48", b"-o", b"no_modern,no_hashexpand", b"-t",
                    if option_env!("LINUX_MODE") == Some("memcached-two") { b"2" } else { b"1" },
                ],
                Some("haproxy") => &[b"/haproxy", b"-db", b"-f", b"/haproxy.cfg"],
                Some("nginx") => &[b"/nginx", b"-p", b"/", b"-e", b"stderr", b"-c", b"/nginx.conf"],
                Some("redis-server") => &[
                    b"/redis-server", b"--port", b"8080", b"--bind", env!("LINUX_BIND").as_bytes(),
                    b"--save", b"", b"--appendonly", b"no", b"--maxclients", b"2",
                    b"--maxmemory", b"8mb",
                ],
                Some("bash") => &[b"/bin/bash", b"--noprofile", b"--norc", b"-c",
                    br#"for n in 6 7; do ((sum+=n)); done; printf 'bash %s sum=%d\n' "$BASH_VERSION" "$sum""#],
                Some("sqlite3") if super::channel::SQL_CONTENTION && role == Role::SqlWriter => &[
                    b"/sqlite3", b"-batch", b"/db", b"BEGIN IMMEDIATE; UPDATE t SET v=99;", b".read /hold",
                ],
                Some("sqlite3") if super::channel::SQL_CONTENTION && role == Role::SqlRecovery => &[
                    b"/sqlite3", b"-batch", b"/db", b".read /contend.sql",
                ],
                Some("sqlite3") if super::channel::SQL_CONTENTION => &[
                    b"/sqlite3", b"-batch", b"/db", b"CREATE TABLE t(v); INSERT INTO t VALUES(17);",
                ],
                Some("sqlite3") if role == Role::SqlWriter => &[
                    b"/sqlite3", b"-batch", b"/db",
                    b"SELECT 'fresh='||v FROM t WHERE k=1; PRAGMA cache_size=2; BEGIN IMMEDIATE; UPDATE t SET v=99 WHERE k=1; INSERT INTO t SELECT k+100,zeroblob(700) FROM t; COMMIT;",
                ],
                Some("sqlite3") if role == Role::SqlRecovery => &[
                    b"/sqlite3", b"-batch", b"/db",
                    b"SELECT 'recovered='||v||' count='||(SELECT count(*) FROM t) FROM t WHERE k=1; PRAGMA integrity_check;",
                ],
                Some("sqlite3") if option_env!("LINUX_MODE") == Some("sqlite-file") => &[
                    b"/sqlite3", b"-batch", b"/db",
                    b"PRAGMA page_size=1024; CREATE TABLE t(k INTEGER PRIMARY KEY,v); INSERT INTO t VALUES(1,17); WITH RECURSIVE n(x) AS (VALUES(2) UNION ALL SELECT x+1 FROM n WHERE x<12) INSERT INTO t SELECT x,zeroblob(700) FROM n; SELECT 'committed='||v FROM t WHERE k=1;",
                ],
                Some("sqlite3") => &[
                    b"/sqlite3", b"-batch", b":memory:",
                    b"CREATE TABLE t(x); INSERT INTO t VALUES(6),(7); BEGIN; INSERT INTO t VALUES(100); ROLLBACK; SELECT min(x)*max(x) FROM t;",
                ],
                Some("node") => &[
                    b"/node",
                    if option_env!("LINUX_DIAGNOSTIC") == Some("1") {
                        b"--allow-natives-syntax"
                    } else {
                        b"--no-concurrent-recompilation"
                    },
                    b"--v8-pool-size=1",
                    b"--max-old-space-size=12",
                    b"-e",
                    if option_env!("LINUX_DIAGNOSTIC") == Some("1") && option_env!("LINUX_MODE") == Some("jit-bench") {
                        include_bytes!("../linux/node/jit-bench.js")
                    } else if option_env!("LINUX_DIAGNOSTIC") == Some("1") {
                        concat!(
                            include_str!("../linux/node/jit-check.js"),
                            "\n",
                            include_str!("../linux/node/http.js")
                        )
                        .as_bytes()
                    } else {
                        include_bytes!("../linux/node/http.js")
                    },
                ],
                Some("python") => match option_env!("LINUX_MODE") {
                    Some("socket") => &[
                        b"/python",
                        b"-I",
                        b"-S",
                        b"-c",
                        include_bytes!("../linux/python/socket_http.py"),
                    ],
                    Some("file") => &[
                        b"/python",
                        b"-I",
                        b"-S",
                        b"-c",
                        include_bytes!("../linux/python/single-http.py"),
                        env!("LINUX_BIND").as_bytes(),
                    ],
                    Some("threaded") => &[
                        b"/python",
                        b"-m",
                        b"http.server",
                        b"8080",
                        b"--bind",
                        env!("LINUX_BIND").as_bytes(),
                        b"--directory",
                        b"/www",
                    ],
                    _ => &[b"/python", b"-I", b"-S", b"-c", b"print(6 * 7)"],
                },
                _ => &[env!("LINUX_EXECUTABLE").as_bytes()],
            }};
            let mut name = LINUX_SP + 512;
            ram.word(LINUX_SP, args.len() as u64);
            for (i, arg) in args.iter().enumerate() {
                if name.checked_add(arg.len() + 1)? > STACK_TOP {
                    return None;
                }
                ram.word(LINUX_SP + (i + 1) * 8, name as u64);
                ram.write(name, arg);
                name += arg.len() + 1; // Fresh process RAM is zeroed.
            }
            let mut tail = LINUX_SP + (args.len() + 1) * 8;
            if NODE || option_env!("LINUX_MODE") == Some("threaded") {
                // One malloc arena suffices on this single-vCPU process.
                let env: &[u8] = if NODE {
                    b"PKG_EXECPATH=PKG_INVOKE_NODEJS\0"
                } else if LIBRARY_BYTES == 0 {
                    b"GLIBC_TUNABLES=glibc.malloc.arena_max=1\0"
                } else {
                    b"PYTHONHOME=/\0"
                };
                if name.checked_add(env.len())? > STACK_TOP {
                    return None;
                }
                ram.write(name, env);
                ram.word(tail, 0);
                ram.word(tail + 8, name as u64);
                tail += 16;
            } else {
                ram.word(tail, 0);
                tail += 8;
            }
            for (i, value) in [
                0, // envp terminator
                3,
                phdr_address?,
                4,
                56,
                5,
                usize::from(u16_at(elf, 56)?),
                6,
                PAGE,
                7, // AT_BASE, load bias of the workload interpreter
                interpreter_base,
                9, // AT_ENTRY always belongs to the main executable
                application_entry,
                25, // AT_RANDOM, seeded by the monitor before VM entry
                LINUX_RANDOM,
                11,
                65534,
                12,
                65534,
                13,
                65534,
                14,
                65534,
                0,
                0,
            ]
            .into_iter()
            .enumerate()
            {
                ram.word(tail + 8 * i, value as u64);
            }
            ram.2.store(entry, Relaxed);
        }
        if !ram.permitted(entry, 1, EXEC) || (role == Role::Nic) != (dma_len > 0) {
            return None;
        }
        for direction in Direction::ALL {
            for slot in 0..direction.pages() {
                if let Some(leaf) = OwnedPage::mailbox(role, direction, slot) {
                    self.ram[0].0[direction.address() / PAGE + slot].set(leaf);
                }
            }
        }
        if role == Role::Kernel
            && (option_env!("APP_FAULT_TEST") == Some("1")
                || option_env!("LINUX_DIAGNOSTIC") == Some("1"))
        {
            let address = super::channel::TEST_REPORT;
            self.map(ram, address, address + PAGE, Perms::Read)?;
        }
        #[cfg(test)]
        self.check_isolation(ram, role);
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
    pub fn root_pointer_present(&self, index: usize) -> bool {
        self.pointers.entries().nth(index).is_some_and(|e| e & 7 != 0)
    }
    pub fn jit_translation(&self, ram: &Ram, virtual_addr: usize) -> Option<(u64, u64)> {
        let read_word = |address| {
            let mut bytes = [0; 8];
            ram.read(address, &mut bytes)
                .then(|| u64::from_le_bytes(bytes))
        };
        let directory = read_word(0x3000 + virtual_addr / STACK_TOP * 8)?;
        if directory & 5 != 5 {
            return None;
        }
        let pte =
            read_word((directory as usize & !(PAGE - 1)) + virtual_addr % STACK_TOP / PAGE * 8)?;
        if pte & 5 != 5 {
            return None;
        }
        let gpa = (pte as usize) & !(PAGE - 1);
        let index = gpa.checked_sub(jit::BASE)? / STACK_TOP;
        let leaf = ram.3?.4.get(index)?.0.get(gpa % STACK_TOP / PAGE)?.get().bits();
        Some((leaf & !(PAGE as u64 - 1), leaf & 7))
    }
    pub fn permissions(&self, gpa: usize) -> u64 {
        if let Some(views) = self.views {
            let bank = gpa / STACK_TOP;
            let tables = if gpa < LINUX_END { &views.data } else { &views.exec };
            let slot = (gpa % LINUX_END) / STACK_TOP;
            if let Some(table) = tables.get(slot) {
                if self.low_directory.entries().nth(bank) == Some(table.0.as_ptr() as u64 | 7) {
                    return table.0[gpa % STACK_TOP / PAGE].get().bits() & 7;
                }
            }
        }
        if gpa < LINUX_END {
            self.ram[gpa / STACK_TOP].0[gpa % STACK_TOP / PAGE].get().bits() & 7
        } else {
            0
        }
    }
}

#[path = "memory/check.rs"]
mod invariants;
