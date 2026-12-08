// The monitor owns the mailboxes. A VM cannot map a queue or name an arbitrary
// destination. Each send/receive copies between a private page and one slot.
use super::abi::MAX_FRAME;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    App,
    Kernel,
    Nic,
}

#[derive(Clone, Copy)]
struct Slot {
    bytes: [u8; MAX_FRAME],
    used: usize,
}
impl Slot {
    const EMPTY: Self = Self {
        bytes: [0; MAX_FRAME],
        used: 0,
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
        Self([Slot::EMPTY; 4])
    }
    pub fn send(&mut self, source: Role, endpoint: u32, message: &[u8]) -> bool {
        let Some(route) = Route::sender(source, endpoint) else {
            return false;
        };
        if !route.permits(message.len()) {
            return false;
        }
        let slot = &mut self.0[route as usize];
        if slot.used != 0 {
            return false;
        }
        slot.bytes[..message.len()].copy_from_slice(message);
        slot.used = message.len();
        true
    }
    pub fn receive(&mut self, consumer: Role, endpoint: u32, dest: &mut [u8]) -> usize {
        let Some(route) = Route::receiver(consumer, endpoint) else {
            return 0;
        };
        let slot = &mut self.0[route as usize];
        let size = slot.used;
        let Some(out) = dest.get_mut(..size) else {
            return 0;
        };
        out.copy_from_slice(&slot.bytes[..size]);
        slot.used = 0;
        size
    }
}
