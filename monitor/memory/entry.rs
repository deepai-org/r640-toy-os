// Only these constructors can produce the address part of a leaf.
use super::{LinuxPages, Mailbox, Ram, PAGE, WB};

#[derive(Clone, Copy)]
pub(super) enum Perms {
    Read = 1,
    Write = 3,
    Execute = 5,
}

#[derive(Clone, Copy)]
pub(super) struct OwnedPage(u64);
impl OwnedPage {
    pub fn ram(ram: &Ram, page: usize) -> Option<Self> {
        if page % PAGE != 0 {
            return None;
        }
        Some(Self(ram.bytes(page, PAGE)?.as_ptr() as u64))
    }
    pub fn jit(high: &LinuxPages, index: usize) -> Option<Self> {
        Some(Self(high.1.chunks_exact(PAGE).nth(index)?.as_ptr() as u64))
    }
    pub fn mailbox(page: &Mailbox) -> Self {
        Self(core::ptr::from_ref(page) as u64)
    }
    pub fn leaf(self, perms: Perms) -> EptLeaf {
        EptLeaf(self.0 | WB | perms as u64)
    }
}

pub(super) enum GuestPage {
    Supervisor,
    Absent,
    Read,
    Write,
    FileExec,
}
impl GuestPage {
    pub fn encode(self, page: usize) -> u64 {
        match self {
            Self::Supervisor => page as u64 | 0x63,
            Self::Absent => 0,
            Self::Read => page as u64 | 0x65,
            Self::Write => page as u64 | 0x67,
            Self::FileExec => (page + super::LINUX_END) as u64 | 0x65,
        }
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct EptLeaf(u64);
impl EptLeaf {
    pub const EMPTY: Self = Self(0);
    pub fn bits(self) -> u64 {
        self.0
    }
}
#[repr(transparent)]
pub(super) struct AtomicLeaf(core::sync::atomic::AtomicU64);
impl AtomicLeaf {
    pub const fn empty() -> Self {
        Self(core::sync::atomic::AtomicU64::new(0))
    }
    pub fn get(&self) -> EptLeaf {
        EptLeaf(self.0.load(super::Relaxed))
    }
    pub fn set(&self, leaf: EptLeaf) {
        self.0.store(leaf.0, super::Relaxed);
    }
}
