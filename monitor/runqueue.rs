#![forbid(unsafe_code)]
use core::sync::atomic::{AtomicUsize, Ordering};

/// Ready bits are vCPU identifiers. A successful claim removes one bit until
/// the owner yields. Dropping a claim retires that vCPU.
pub struct RunQueue(AtomicUsize);

impl RunQueue {
    pub const fn new(ready: usize) -> Self {
        Self(AtomicUsize::new(ready))
    }

    pub fn claim(&self, eligible: usize, cursor: usize) -> Option<Turn<'_>> {
        let mut seen = self.0.load(Ordering::Relaxed);
        loop {
            let choices = (seen & eligible).rotate_right(cursor as u32);
            if choices == 0 {
                return None;
            }
            let id = cursor.wrapping_add(choices.trailing_zeros() as usize) % usize::BITS as usize;
            match self.0.compare_exchange_weak(
                seen,
                seen & !(1 << id),
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Turn { queue: self, id }),
                Err(current) => seen = current,
            }
        }
    }
}

pub struct Turn<'a> {
    queue: &'a RunQueue,
    id: usize,
}
impl Turn<'_> {
    pub fn id(&self) -> usize {
        self.id
    }
    pub fn yield_now(self) {
        self.queue.0.fetch_or(1 << self.id, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_owned_vcpu_is_unavailable_on_every_other_core() {
        let queue = RunQueue::new(0b111);
        let a = queue.claim(0b011, 1).unwrap();
        assert_eq!(a.id(), 1);
        assert!(queue.claim(0b010, 0).is_none());
        let b = queue.claim(0b110, 1).unwrap();
        assert_eq!(b.id(), 2);
        a.yield_now();
        assert_eq!(queue.claim(0b110, 1).unwrap().id(), 1);
        b.yield_now();
        assert_eq!(queue.claim(0b100, 0).unwrap().id(), 2);
        assert!(queue.claim(0b110, 0).is_none());
    }
    #[test]
    fn concurrent_cores_never_claim_the_same_vcpu() {
        let queue = RunQueue::new(0b111);
        let running = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for core in 0..4 {
                let queue = &queue;
                let running = &running;
                scope.spawn(move || {
                    let mut cursor = core;
                    for _ in 0..2000 {
                        let turn = loop {
                            if let Some(t) = queue.claim(0b111, cursor) {
                                break t;
                            }
                            std::thread::yield_now();
                        };
                        let bit = 1 << turn.id();
                        assert_eq!(running.fetch_or(bit, Ordering::SeqCst) & bit, 0);
                        std::thread::yield_now();
                        assert_ne!(running.fetch_and(!bit, Ordering::SeqCst) & bit, 0);
                        cursor = turn.id() + 1;
                        turn.yield_now();
                    }
                });
            }
        });
        assert_eq!(queue.0.load(Ordering::Relaxed), 0b111);
    }
}

// Idle CPUs monitor this scheduler eligibility word. Low bits mean parked,
// the next field latches early HLT notifications, and the high field advances
// when timers or pool migration require a fresh eligibility check.
#[repr(align(128))]
pub struct Doorbells(pub core::sync::atomic::AtomicU64);
impl Doorbells {
    pub const SLOTS: usize = 16;
    const MASK: u64 = (1 << Self::SLOTS) - 1;
    pub const fn new() -> Self {
        Self(core::sync::atomic::AtomicU64::new(0))
    }
    pub fn sleeping(snapshot: u64) -> usize {
        (snapshot & Self::MASK) as usize
    }
    pub fn tick(&self) {
        self.0.fetch_add(1 << (2 * Self::SLOTS), Ordering::Release);
    }
    pub fn ring(&self, id: usize) {
        let bit = 1u64 << id;
        let _ = self
            .0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                Some((v & !bit) | (bit << Self::SLOTS))
            });
    }
    pub fn wait(&self, id: usize) {
        let bit = 1u64 << id;
        let notified = bit << Self::SLOTS;
        let _ = self
            .0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                Some(if v & notified != 0 {
                    v & !notified
                } else {
                    v | bit
                })
            });
    }
    // Socket completion is level-triggered: an early publication remains
    // readable. The arm/recheck protocol does not require a sticky ring.
    pub fn park_socket(&self, id: usize) {
        self.0.fetch_or(1 << id, Ordering::AcqRel);
    }
    pub fn wake_socket(&self, id: usize) -> bool {
        let bit = 1 << id;
        self.0.fetch_and(!bit, Ordering::AcqRel) & bit != 0
    }
}
#[cfg(test)]
#[test]
fn independent_parked_slots_and_early_notifications() {
    let bells = Doorbells::new();
    bells.ring(1);
    bells.wait(1);
    bells.wait(2);
    bells.park_socket(4);
    bells.tick();
    assert_eq!(
        Doorbells::sleeping(bells.0.load(Ordering::Acquire)),
        0b10100
    );
    assert!(bells.wake_socket(4));
    assert!(!bells.wake_socket(4));
    bells.ring(2);
    assert_eq!(Doorbells::sleeping(bells.0.load(Ordering::Acquire)), 0);
}
