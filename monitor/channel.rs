// The monitor owns the mailboxes. A VM cannot map a queue or name an arbitrary
// destination. Each send/receive copies between a private page and one slot.
use super::abi::MAX_FRAME;
use core::sync::atomic::{
    AtomicU8, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    App,
    Kernel,
    Nic,
}

#[repr(align(64))]
struct Slot {
    bytes: [AtomicU8; MAX_FRAME],
    used: AtomicUsize,
}
impl Slot {
    const EMPTY: Self = Self {
        bytes: [const { AtomicU8::new(0) }; MAX_FRAME],
        used: AtomicUsize::new(0),
    };
}

#[derive(Clone, Copy)]
enum Route {
    RxFrame,
    TxFrame,
    Request,
    Response,
}
impl Route {
    fn sender(role: Role, endpoint: u32) -> Option<Self> {
        match (role, endpoint) {
            (Role::Nic, 0) => Some(Self::RxFrame),
            (Role::Kernel, 0) => Some(Self::TxFrame),
            (Role::Kernel, 1) => Some(Self::Request),
            (Role::App, 0) => Some(Self::Response),
            _ => None,
        }
    }
    fn receiver(role: Role, endpoint: u32) -> Option<Self> {
        match (role, endpoint) {
            (Role::Nic, 0) => Some(Self::TxFrame),
            (Role::Kernel, 0) => Some(Self::RxFrame),
            (Role::Kernel, 1) => Some(Self::Response),
            (Role::App, 0) => Some(Self::Request),
            _ => None,
        }
    }
    fn permits(self, size: usize) -> bool {
        match self {
            Self::RxFrame => (20..=MAX_FRAME).contains(&size),
            Self::TxFrame => (14..=2048).contains(&size),
            Self::Request => size == 14,
            Self::Response => size == 12,
        }
    }
}

pub struct Channels([Slot; 4]);
impl Channels {
    pub const fn new() -> Self {
        Self([const { Slot::EMPTY }; 4])
    }
    pub fn send(&self, source: Role, endpoint: u32, message: &[u8]) -> bool {
        let Some(route) = Route::sender(source, endpoint) else {
            return false;
        };
        if !route.permits(message.len()) {
            return false;
        }
        let slot = &self.0[route as usize];
        if slot.used.load(Acquire) != 0 {
            return false;
        }
        for (slot, byte) in slot.bytes.iter().zip(message) {
            slot.store(*byte, Relaxed);
        }
        slot.used.store(message.len(), Release);
        true
    }
    pub fn receive(&self, consumer: Role, endpoint: u32, dest: &mut [u8]) -> usize {
        let Some(route) = Route::receiver(consumer, endpoint) else {
            return 0;
        };
        let slot = &self.0[route as usize];
        let size = slot.used.load(Acquire);
        if size == 0 {
            return 0;
        }
        let Some(out) = dest.get_mut(..size) else {
            return 0;
        };
        for (byte, slot) in out.iter_mut().zip(&slot.bytes) {
            *byte = slot.load(Relaxed);
        }
        slot.used.store(0, Release);
        size
    }
}
