#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
use super::{
    memory::Ram,
    vmx::{self, Registers, UserState},
};

use super::channel::THREAD_SLOTS as MAX_THREADS;
const EFAULT: u64 = (-14i64) as u64;
const EINVAL: u64 = (-22i64) as u64;
const EAGAIN: u64 = (-11i64) as u64;

#[derive(Clone, Copy)]
struct Wait {
    addr: usize,
    bits: u32,
    deadline: Option<(u64, u64)>,
}
struct Thread {
    id: u32,
    wait: Option<Wait>,
    regs: Registers,
    state: UserState,
    syscall: super::linux::Process,
}
impl Thread {
    const fn empty() -> Self {
        Self {
            id: 0,
            wait: None,
            regs: Registers::new(),
            state: UserState::new(),
            syscall: super::linux::Process::new(0),
        }
    }
}
pub struct Threads {
    slots: [Thread; MAX_THREADS],
    active: usize,
    next_id: u32,
    admitted: [bool; MAX_THREADS],
}
impl Threads {
    pub const fn new() -> Self {
        Self::with_endpoint(0, MAX_THREADS)
    }
    pub const fn with_endpoint(endpoint: usize, slot_limit: usize) -> Self {
        let mut slots = [const { Thread::empty() }; MAX_THREADS];
        slots[0].syscall = super::linux::Process::new(endpoint);
        slots[0].id = 1;
        let mut admitted = [false; MAX_THREADS];
        let mut i = 0;
        while i < slot_limit { admitted[i] = true; i += 1; }
        Self {
            slots,
            active: 0,
            next_id: 2,
            admitted,
        }
    }
    pub fn limit_before_start(&mut self, count: usize) -> Option<()> {
        if !(1..=self.admitted.iter().take_while(|&&v| v).count()).contains(&count) || self.live_mask() != 1 { return None; }
        self.admitted[count..].fill(false);
        Some(())
    }
    pub fn admit_slot(&mut self, slot: usize) -> Option<()> {
        *self.admitted.get_mut(slot)? = true;
        Some(())
    }
    pub fn live_mask(&self) -> usize {
        self.slots
            .iter()
            .enumerate()
            .fold(0, |mask, (slot, t)| mask | (usize::from(t.id != 0) << slot))
    }
    pub fn retire_group(&mut self) {
        for t in &mut self.slots {
            t.id = 0;
        }
    }
    pub fn select_live(&mut self, slot: usize, generation: u32) -> bool {
        self.active = slot;
        generation != 0 && self.slots[slot].id == generation
    }
    pub fn prepare(
        &mut self,
        slot: usize,
        generation: &mut u32,
        ram: &Ram,
        regs: &mut Registers,
    ) -> Option<bool> {
        self.active = slot;
        let t = &mut self.slots[slot];
        if t.id == 0 {
            return Some(false);
        }
        if *generation != t.id {
            t.state.restore()?;
            ram.write(super::memory::shim_context(slot), &u64::from(t.id).to_le_bytes()).then_some(())?;
            *regs = t.regs.clone();
            *generation = t.id;
        }
        if let Some(w) = t.wait {
            let Some((clock, end)) = w.deadline else {
                return Some(false);
            };
            if millis(clock)? < end {
                return Some(false);
            }
            t.wait = None;
            regs.gpr[0] = (-110i64) as u64;
        }
        Some(t.syscall.ready(ram, &mut regs.gpr[0]))
    }
    pub fn timed_futex(&self, slot: usize) -> bool {
        self.slots[slot].wait.is_some_and(|w| w.deadline.is_some())
    }

    pub fn futex_waiting(&self, slot: usize) -> bool {
        self.slots[slot].wait.is_some_and(|w|
            w.deadline.is_none_or(|(clock, end)| millis(clock).is_none_or(|now| now < end)))
    }

    pub fn syscall(&mut self) -> &mut super::linux::Process {
        &mut self.slots[self.active].syscall
    }
    fn wake(&mut self, addr: usize, max: u32, bits: u32) -> u64 {
        let mut woke = 0;
        for t in &mut self.slots {
            if woke == max {
                break;
            }
            if t.wait.is_some_and(|w| w.addr == addr && w.bits & bits != 0) {
                t.wait = None;
                woke += 1;
            }
        }
        u64::from(woke)
    }
    // None means the ordinary Linux dispatcher owns this syscall.
    pub fn call(&mut self, ram: &Ram, regs: &mut Registers) -> Option<u64> {
        let g = &regs.gpr;
        let (a, b, c, d, e, f) = (g[5], g[4], g[3], g[9], g[7], g[8]);
        Some(match g[0] {
            13 if d == 8 => {
                use super::identity::{action_offset, SignalAction};
                let Some(offset) = action_offset(a, b != 0) else { return Some(EINVAL) };
                let address = super::memory::SIGNAL_ACTIONS + offset;
                let mut action = SignalAction::default();
                if (b != 0 && !ram.user_range(b as usize, action.len(), false))
                    || (c != 0 && !ram.user_range(c as usize, action.len(), true))
                {
                    return Some(EFAULT);
                }
                // The process lock serializes disposition changes across its vCPUs.
                // Snapshot both inputs before writing when act and oldact overlap.
                let mut old = SignalAction::default();
                if c != 0 { ram.read(address, &mut old).then_some(())?; }
                if b != 0 {
                    ram.read(b as usize, &mut action).then_some(())?;
                    ram.write(address, &action).then_some(())?;
                }
                if c != 0 { ram.write(c as usize, &old).then_some(())?; }
                0
            }
            13 => EINVAL,
            14 if d == 8 => {
                if (b != 0 && !ram.user_range(b as usize, 8, false))
                    || (c != 0 && !ram.user_range(c as usize, 8, true))
                {
                    return Some(EFAULT);
                }
                if b != 0 && a > 2 { return Some(EINVAL); }
                let old = read64(ram, super::memory::signal_mask_slot(self.active));
                // Read the input before copying out the old mask: the pointers may alias.
                if b != 0 {
                    let set = read64(ram, b as usize);
                    ram.write(super::memory::signal_set_slot(self.active), &set.to_ne_bytes()).then_some(())?;
                }
                if c != 0 { ram.write(c as usize, &old.to_ne_bytes()); }
                0
            }
            56 => {
                // Linux pthread clone shares address space and descriptors; TLS and both
                // TID pointers must be in this task's own writable pages.
                // musl also sets the obsolete, ignored CLONE_DETACHED flag.
                if a & !0x00400000 != 0x003d0f00
                    || b == 0
                    || !ram.user_range((b - 1) as usize, 1, true)
                    || !ram.user_range(c as usize, 4, true)
                    || !ram.user_range(d as usize, 4, true)
                    || !ram.user_range(e as usize, 1, true)
                {
                    return Some(EINVAL);
                }
                let Some(i) = self.slots.iter().zip(self.admitted).position(|(t, admitted)| admitted && t.id == 0) else {
                    return Some(EAGAIN);
                };
                let id = self.next_id;
                self.next_id = self.next_id.checked_add(1)?;
                let mut state = vmx::user_state()?;
                state.rsp = b;
                state.fs = e;
                let mut child = regs.clone();
                child.gpr[0] = 0;
                ram.write(super::memory::clear_tid_slot(i), &d.to_le_bytes()).then_some(())?;
                let mask = read64(ram, super::memory::signal_mask_slot(self.active));
                ram.write(super::memory::signal_mask_slot(i), &mask.to_ne_bytes()).then_some(())?;
                self.slots[i] = Thread {
                    id,
                    wait: None,
                    regs: child,
                    state,
                    syscall: super::linux::Process::new(i),
                };
                ram.write(c as usize, &id.to_ne_bytes());
                u64::from(id)
            }
            202 => {
                if a % 4 != 0 || !ram.user_range(a as usize, 4, false) {
                    return Some(EFAULT);
                }
                let op = b & !0x180;
                let bits = if matches!(op, 9 | 10) {
                    f as u32
                } else {
                    u32::MAX
                };
                if bits == 0 {
                    return Some(EINVAL);
                }
                match op {
                    1 | 10 => self.wake(a as usize, c as u32, bits),
                    0 | 9 => {
                        let mut word = [0; 4];
                        ram.read(a as usize, &mut word);
                        if u32::from_ne_bytes(word) != c as u32 {
                            return Some(EAGAIN);
                        }
                        let deadline = if d == 0 {
                            None
                        } else {
                            if !ram.user_range(d as usize, 16, false) {
                                return Some(EFAULT);
                            }
                            let sec = read64(ram, d as usize);
                            let ns = read64(ram, d as usize + 8);
                            if ns >= 1_000_000_000 {
                                return Some(EINVAL);
                            }
                            let clock = if b & 256 != 0 { 0 } else { 1 };
                            let mut end = sec
                                .saturating_mul(1000)
                                .saturating_add(ns.div_ceil(1_000_000));
                            if op == 0 {
                                end = end.saturating_add(millis(clock)?);
                            }
                            Some((clock, end))
                        };
                        self.slots[self.active].wait = Some(Wait {
                            addr: a as usize,
                            bits,
                            deadline,
                        });
                        0
                    }
                    _ => (-38i64) as u64,
                }
            }
            60 if self.slots.iter().filter(|t| t.id != 0).count() > 1 => {
                let clear = read64(ram, super::memory::clear_tid_slot(self.active)) as usize;
                if clear != 0 && ram.user_range(clear, 4, true) {
                    ram.write(clear, &0u32.to_ne_bytes());
                    self.wake(clear, 1, u32::MAX);
                }
                // A thread can execute exit only after its outstanding reply is consumed.
                // Before adding asynchronous retirement, invalidate or drain in-flight
                // requests and late replies before assigning this mailbox to a new thread.
                self.slots[self.active].id = 0;
                0
            }
            _ => return None,
        })
    }
}
fn read64(ram: &Ram, addr: usize) -> u64 {
    let mut v = [0; 8];
    ram.read(addr, &mut v);
    u64::from_ne_bytes(v)
}
fn millis(id: u64) -> Option<u64> {
    let (s, n) = crate::ticks::clock(id)?;
    Some(s.saturating_mul(1000) + n / 1_000_000)
}
