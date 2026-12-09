#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
use super::{
    capability::{Right, Space},
    manager_abi::*,
};

#[derive(Debug, PartialEq, Eq)]
pub enum RuntimeRequest {
    Wait,
    Count(usize),
    ExitStatus(usize),
    Create { vm: usize, slot: usize },
    Activate { vm: usize, slot: usize, enabled: bool },
    Page { vm: usize, index: usize, writable: Option<bool> },
    Quantum { vm: usize, ticks: u32 },
}

impl RuntimeRequest {
    pub fn decode<const S: usize>(space: &Space<S>, op: u32, value: u32) -> Option<Self> {
        if matches!(op & !255, MAP_READ | MAP_WRITE | UNMAP) {
            let Right::Namespace(vm) = space.get(u64::from(op & 255))? else { return None };
            let Right::Page { vm: owner, index } = space.get(u64::from(value))? else { return None };
            if vm != owner || index >= PAGE_SLOTS { return None; }
            return Some(Self::Page { vm, index, writable: match op & !255 {
                MAP_READ => Some(false), MAP_WRITE => Some(true), _ => None,
            }});
        }
        match (op & !255, space.get(u64::from(op & 255))?) {
            (CREATE_VM, Right::Namespace(vm))
                if matches!(space.get(u64::from(value)), Some(Right::Schedule { vm: owner, vcpus: 1.., .. }) if owner == vm) =>
                Some(Self::Create { vm, slot: 0 }),
            (CREATE_VCPU, Right::Schedule { vm, vcpus, .. }) if value > 0 && (value as usize) < vcpus =>
                Some(Self::Create { vm, slot: value as usize }),
            (SUSPEND | RESUME, Right::Schedule { vm, vcpus, .. }) if (value as usize) < vcpus =>
                Some(Self::Activate { vm, slot: value as usize, enabled: op & !255 == RESUME }),
            (WAIT, Right::Wait) => Some(Self::Wait),
            (EXIT_STATUS, Right::Schedule { vm, .. }) => Some(Self::ExitStatus(vm)),
            (REMAINING_COUNT, Right::Schedule { vm, .. }) => Some(Self::Count(vm)),
            (SET_QUANTUM, Right::Schedule { vm, .. }) if value != 0 =>
                Some(Self::Quantum { vm, ticks: value }),
            _ => None,
        }
    }
}

// A slot starts vacant. Retirement is terminal until its VMCS is explicitly
// provisioned again. Each transition is atomic with a simultaneous retirement.
pub struct Admission(core::sync::atomic::AtomicU8);
impl Admission {
    // A live slot may independently be enabled by its manager and have a
    // context ready to execute. Vacant and retiring slots carry neither bit.
    const VACANT: u8 = 0;
    const LIVE: u8 = 1;
    const ENABLED: u8 = 2;
    const READY: u8 = 4;
    const RETIRING: u8 = 8;

    pub const fn new() -> Self { Self(core::sync::atomic::AtomicU8::new(Self::VACANT)) }

    pub fn provision(&self, enabled: bool, ready: bool) -> Option<()> {
        use core::sync::atomic::Ordering::*;
        let initial = Self::LIVE | u8::from(enabled) * Self::ENABLED | u8::from(ready) * Self::READY;
        self.0.compare_exchange(Self::VACANT, initial, AcqRel, Acquire).ok().map(|_| ())
    }
    pub fn request_retirement(&self) -> Option<()> {
        use core::sync::atomic::Ordering::*;
        self.0.fetch_update(AcqRel, Acquire, |state| {
            (state != Self::VACANT).then_some(Self::RETIRING)
        }).ok().map(|_| ())
    }
    pub fn provisioned(&self) -> bool {
        self.0.load(core::sync::atomic::Ordering::Acquire) & Self::LIVE != 0
    }
    pub fn retiring(&self) -> bool {
        self.0.load(core::sync::atomic::Ordering::Acquire) == Self::RETIRING
    }
    pub fn retire(&self) { self.0.store(Self::VACANT, core::sync::atomic::Ordering::Release); }

    fn update_live(&self, flag: u8, set: bool) -> Option<()> {
        use core::sync::atomic::Ordering::*;
        self.0.fetch_update(AcqRel, Acquire, |state| {
            (state & Self::LIVE != 0).then_some(if set { state | flag } else { state & !flag })
        }).ok().map(|_| ())
    }
    pub fn set_context_ready(&self, ready: bool) { let _ = self.update_live(Self::READY, ready); }
    pub fn runnable(&self) -> bool {
        self.0.load(core::sync::atomic::Ordering::Acquire) == (Self::LIVE | Self::ENABLED | Self::READY)
    }
    pub fn activate(&self, enabled: bool) -> Option<()> { self.update_live(Self::ENABLED, enabled) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start { Runnable, Suspended, Waiting }

pub struct Allocation<const N: usize> {
    pub arguments: [u32; N],
    pub counts: [usize; N],
    configured: [bool; N],
    pub start: [Start; N],
    pub masks: [u32; N],
    pub quanta: [u32; N],
}
impl<const N: usize> Allocation<N> {
    pub fn new() -> Self {
        Self {
            arguments: [0; N],
            counts: [0; N],
            configured: [false; N],
            start: [Start::Runnable; N],
            masks: [0; N],
            quanta: [0; N],
        }
    }
    pub fn ready(&self) -> bool {
        (0..N).all(|i| self.configured[i] && (self.counts[i] == 0 || (self.masks[i] != 0 && self.quanta[i] != 0)))
    }
    pub fn request<const S: usize>(
        &mut self,
        space: &Space<S>,
        op: u32,
        value: u32,
    ) -> Option<u32> {
        let right = space.get(u64::from(op & 255))?;
        if op & !255 == SET_BOOT_ARGUMENT {
            let Right::Namespace(vm) = right else { return None };
            *self.arguments.get_mut(vm)? = value;
            return Some(0);
        }
        let Right::Schedule { vm, vcpus, cores } = right else {
            return None;
        };
        match op & !255 {
            SUSPEND if value == 0 => *self.start.get_mut(vm)? = Start::Suspended,
            START_PARKED if value == 0 => *self.start.get_mut(vm)? = Start::Waiting,
            CAPACITY => return vcpus.try_into().ok(),
            SET_COUNT if value as usize <= vcpus => {
                *self.counts.get_mut(vm)? = value as usize;
                self.configured[vm] = true
            }
            SET_AFFINITY if value != 0 && value & !cores == 0 => *self.masks.get_mut(vm)? = value,
            SET_QUANTUM if value != 0 => *self.quanta.get_mut(vm)? = value,
            _ => return None,
        }
        Some(0)
    }
}

// Both object identities come from manager capabilities. The operand names
// a mailbox handle and a VM-local vCPU slot, never a global vCPU number.
pub fn bind_reply<const S: usize>(
    authority: &mut Space<S>, schedule: u32, operand: u32, bases: &[usize], created: &[bool],
) -> Option<()> {
    let Right::Schedule { vm, vcpus, .. } = authority.get(u64::from(schedule))? else { return None };
    let Right::Mailbox(mailbox) = authority.get(u64::from(operand >> 8))? else { return None };
    let slot = (operand & 255) as usize;
    let id = bases.get(vm)?.checked_add(slot)?;
    if slot >= vcpus || !*created.get(id)? { return None; }
    authority.install(REPLY_BASE as usize + mailbox, Right::Reply { mailbox, vcpu: id })
}

// Only the manager grants capabilities into guest namespaces. Its single
// command stream serializes the delegated-copy check with grants and revokes.
pub fn unbind_reply<const S: usize>(
    authority: &mut Space<S>, mailbox_handle: u32, delegated: impl FnOnce(Right) -> bool,
) -> Option<()> {
    let Right::Mailbox(mailbox) = authority.get(u64::from(mailbox_handle))? else { return None };
    let slot = (REPLY_BASE as usize).checked_add(mailbox)?;
    let right = authority.get(slot as u64)?;
    if !matches!(right, Right::Reply { mailbox: bound, .. } if bound == mailbox) || delegated(right) {
        return None;
    }
    authority.remove(slot, right)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creating_a_vm_requires_its_namespace_and_matching_schedule() {
        let mut caps = Space::<3>::new();
        caps.install(0, Right::Namespace(1)).unwrap();
        caps.install(1, Right::Schedule { vm: 1, vcpus: 1, cores: 1 }).unwrap();
        caps.install(2, Right::Schedule { vm: 2, vcpus: 1, cores: 1 }).unwrap();
        assert_eq!(RuntimeRequest::decode(&caps, CREATE_VM, 1), Some(RuntimeRequest::Create { vm: 1, slot: 0 }));
        for (op, value) in [(CREATE_VM, 2), (CREATE_VM | 1, 1), (CREATE_VM, u32::MAX)] {
            assert_eq!(RuntimeRequest::decode(&caps, op, value), None);
        }
    }
    #[test]
    fn creation_publishes_only_the_requested_initial_state() {
        let slot = Admission::new();
        slot.set_context_ready(true);
        slot.provision(false, true).unwrap();
        assert!(!slot.runnable());
        assert!(slot.provision(true, true).is_none());
        assert!(!slot.runnable());
        slot.activate(true).unwrap();
        assert!(slot.runnable());
        slot.request_retirement().unwrap();
        slot.set_context_ready(true);
        assert!(slot.retiring());
        slot.retire();
        slot.set_context_ready(true);
        slot.provision(true, false).unwrap();
        assert!(!slot.runnable());
    }

    #[test]
    fn publishing_a_context_cannot_resume_a_suspended_vcpu() {
        let slot = Admission::new();
        slot.provision(true, false).unwrap();
        assert!(!slot.runnable());
        slot.activate(false).unwrap();
        slot.set_context_ready(true);
        assert!(!slot.runnable());
        slot.activate(true).unwrap();
        assert!(slot.runnable());
        slot.set_context_ready(false);
        assert!(!slot.runnable());
    }
    #[test]
    fn runtime_creation_requires_a_secondary_slot_in_the_scheduling_grant() {
        let mut caps = Space::<2>::new();
        caps.install(1, Right::Schedule { vm: 4, vcpus: 3, cores: 1 }).unwrap();
        assert_eq!(RuntimeRequest::decode(&caps, CREATE_VCPU | 1, 2),
            Some(RuntimeRequest::Create { vm: 4, slot: 2 }));
        for (op, slot) in [(CREATE_VCPU, 1), (CREATE_VCPU | 1, 0),
                           (CREATE_VCPU | 1, 3), (CREATE_VCPU | 1, u32::MAX)] {
            assert_eq!(RuntimeRequest::decode(&caps, op, slot), None);
        }
    }
    #[test]
    fn boot_argument_targets_only_the_held_namespace() {
        let mut caps = Space::<3>::new();
        caps.install(0, Right::Namespace(1)).unwrap();
        caps.install(1, Right::Schedule { vm: 0, vcpus: 1, cores: 1 }).unwrap();
        let mut config = Allocation::<2>::new();
        assert_eq!(config.request(&caps, SET_BOOT_ARGUMENT | 1, 42), None);
        assert_eq!(config.request(&caps, SET_BOOT_ARGUMENT, u32::MAX), Some(0));
        assert_eq!(config.arguments, [0, u32::MAX]);
        assert_eq!(RuntimeRequest::decode(&caps, SET_BOOT_ARGUMENT, 0), None);
    }
    #[test]
    fn retirement_of_a_suspended_slot_cannot_be_cancelled_by_a_resume() {
        let slot = Admission::new();
        assert!(slot.request_retirement().is_none());
        slot.provision(true, true).unwrap();
        slot.activate(false).unwrap();
        slot.request_retirement().unwrap();
        assert!(slot.retiring());
        assert!(slot.activate(true).is_none());
        assert!(!slot.runnable());
        slot.retire();
        assert!(!slot.retiring());
        assert!(slot.request_retirement().is_none());
    }
    #[test]
    fn suspension_cannot_activate_a_vacant_or_retired_slot() {
        let slot = Admission::new();
        assert_eq!(slot.activate(true), None);
        slot.provision(true, true).unwrap();
        assert!(slot.runnable());
        slot.activate(false).unwrap();
        assert!(!slot.runnable());
        slot.activate(true).unwrap();
        assert!(slot.runnable());
        slot.retire();
        assert_eq!(slot.activate(true), None);
        assert!(!slot.runnable());
        let mut caps = Space::<2>::new();
        caps.install(1, Right::Schedule { vm: 4, vcpus: 2, cores: 1 }).unwrap();
        assert_eq!(RuntimeRequest::decode(&caps, SUSPEND | 1, 1), Some(RuntimeRequest::Activate { vm: 4, slot: 1, enabled: false }));
        assert_eq!(RuntimeRequest::decode(&caps, RESUME | 1, 2), None);
        assert_eq!(RuntimeRequest::decode(&caps, SUSPEND, 0), None);
    }

    #[test]
    fn a_mapping_requires_the_matching_namespace_and_owned_frame() {
        let mut caps = Space::<4>::new();
        caps.install(0, Right::Namespace(3)).unwrap();
        caps.install(1, Right::Namespace(1)).unwrap();
        caps.install(2, Right::Page { vm: 3, index: 2 }).unwrap();
        for (op, writable) in [(MAP_READ, Some(false)), (MAP_WRITE, Some(true)), (UNMAP, None)] {
            assert_eq!(RuntimeRequest::decode(&caps, op, 2), Some(RuntimeRequest::Page { vm: 3, index: 2, writable }));
            assert_eq!(RuntimeRequest::decode(&caps, op | 1, 2), None);
            assert_eq!(RuntimeRequest::decode(&caps, op, 3), None);
        }
    }
    #[test]
    fn binding_requires_mailbox_and_schedule_rights_and_a_created_local_slot() {
        let mut caps = Space::<48>::new();
        caps.install(0, Right::Schedule { vm: 1, vcpus: 2, cores: 1 }).unwrap();
        caps.install(45, Right::Mailbox(0)).unwrap();
        let created = [true, false, true, true];
        for (schedule, operand) in [(1, 45 << 8), (0, 44 << 8), (0, 45 << 8), (0, 45 << 8 | 2)] {
            assert_eq!(bind_reply(&mut caps, schedule, operand, &[0, 1], &created), None);
            assert_eq!(caps.get(16), None);
        }
        assert_eq!(bind_reply(&mut caps, 0, 45 << 8 | 1, &[0, 1], &created), Some(()));
        assert_eq!(caps.get(16), Some(Right::Reply { mailbox: 0, vcpu: 2 }));
        assert_eq!(bind_reply(&mut caps, 0, 45 << 8 | 1, &[0, 1], &created), None);
    }
    #[test]
    fn rebinding_requires_revocation_of_every_delegated_copy() {
        let mut issuer = Space::<48>::new();
        issuer.install(0, Right::Schedule { vm: 0, vcpus: 2, cores: 1 }).unwrap();
        issuer.install(6, Right::Namespace(0)).unwrap();
        issuer.install(45, Right::Mailbox(0)).unwrap();
        let mut receiver = Space::<2>::new();
        bind_reply(&mut issuer, 0, 45 << 8, &[0], &[true; 2]).unwrap();
        let aliases = [0, 1].map(|slot|
            super::super::capability::Transfer::resolve(&issuer, 6, 16 << 8 | slot).unwrap());
        for alias in &aliases { alias.grant(&mut receiver).unwrap(); }
        for alias in &aliases {
            assert!(unbind_reply(&mut issuer, 45, |r| receiver.contains(r)).is_none());
            alias.revoke(&mut receiver, |_| unreachable!()).unwrap();
        }
        assert!(unbind_reply(&mut issuer, 16, |_| false).is_none());
        unbind_reply(&mut issuer, 45, |r| receiver.contains(r)).unwrap();
        bind_reply(&mut issuer, 0, 45 << 8 | 1, &[0], &[true; 2]).unwrap();
        assert_eq!(issuer.get(16), Some(Right::Reply { mailbox: 0, vcpu: 1 }));
        assert_eq!(receiver.get(0), None);
        assert_eq!(receiver.get(1), None);
    }
    #[test]
    fn runtime_requests_resolve_the_object_from_the_capability() {
        let mut caps = Space::<3>::new();
        caps.install(2, Right::Schedule { vm: 4, vcpus: 2, cores: 3 }).unwrap();
        caps.install(0, Right::Wait).unwrap();
        assert_eq!(RuntimeRequest::decode(&caps, WAIT, 0), Some(RuntimeRequest::Wait));
        assert_eq!(RuntimeRequest::decode(&caps, EXIT_STATUS | 2, 0), Some(RuntimeRequest::ExitStatus(4)));
        assert_eq!(RuntimeRequest::decode(&caps, EXIT_STATUS, 0), None);
        assert_eq!(RuntimeRequest::decode(&caps, REMAINING_COUNT | 2, 0), Some(RuntimeRequest::Count(4)));
        assert_eq!(RuntimeRequest::decode(&caps, SET_QUANTUM | 2, 17), Some(RuntimeRequest::Quantum { vm: 4, ticks: 17 }));
        for (op, value) in [(WAIT | 2, 0), (SET_QUANTUM, 17), (SET_QUANTUM | 2, 0),
                            (SET_COUNT | 2, 1), (REMAINING_COUNT | 1, 0)] {
            assert_eq!(RuntimeRequest::decode(&caps, op, value), None);
        }
    }
    #[test]
    fn admission_enforces_the_referenced_grant_and_preserves_prior_settings_on_rejection() {
        let mut caps = Space::<4>::new();
        caps.install(
            2,
            Right::Schedule {
                vm: 0,
                vcpus: 3,
                cores: 0b101,
            },
        )
        .unwrap();
        caps.install(0, Right::Wait).unwrap();
        let mut config = Allocation::<1>::new();
        assert_eq!(config.start, [Start::Runnable]);
        assert_eq!(config.request(&caps, START_PARKED, 0), None);
        assert_eq!(config.request(&caps, START_PARKED | 2, 1), None);
        assert_eq!(config.start, [Start::Runnable]);
        assert_eq!(config.request(&caps, START_PARKED | 2, 0), Some(0));
        assert_eq!(config.start, [Start::Waiting]);
        assert_eq!(config.request(&caps, CAPACITY | 2, 0), Some(3));
        assert!(!config.ready());
        assert_eq!(config.request(&caps, SET_COUNT | 2, 0), Some(0));
        assert!(config.ready());
        for count in 1..=3 {
            assert_eq!(config.request(&caps, SET_COUNT | 2, count), Some(0));
            assert_eq!(config.counts, [count as usize]);
        }
        for (op, val) in [
            (SET_COUNT, 2),
            (SET_COUNT | 1, 2),
            (SET_COUNT | 2, 4),
        ] {
            assert_eq!(config.request(&caps, op, val), None);
            assert_eq!(config.counts, [3]);
        }
        for mask in 0..8 {
            let allowed = matches!(mask, 1 | 4 | 5);
            let before = config.masks;
            assert_eq!(
                config.request(&caps, SET_AFFINITY | 2, mask).is_some(),
                allowed
            );
            assert_eq!(config.masks, if allowed { [mask] } else { before });
        }
        assert!(!config.ready());
        assert_eq!(config.request(&caps, SET_QUANTUM | 2, 4), Some(0));
        assert!(config.ready());
    }
}
