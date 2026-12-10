// SPDX-License-Identifier: GPL-2.0-only
#![forbid(unsafe_code)]

// An exited child retains its PID and wait status until the parent reaps it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Running,
    Exited(i32),
}
#[derive(Clone, Copy)]
struct Child {
    pid: i32,
    state: State,
}

pub struct Children<const N: usize> {
    slots: [Option<Child>; N],
}
impl<const N: usize> Children<N> {
    pub const fn new() -> Self { Self { slots: [None; N] } }

    pub fn start(&mut self, slot: usize, pid: i32) -> Option<()> {
        if pid <= 0 || self.slots.iter().flatten().any(|child| child.pid == pid) {
            return None;
        }
        let entry = self.slots.get_mut(slot)?;
        if entry.is_some() { return None; }
        *entry = Some(Child { pid, state: State::Running });
        Some(())
    }

    pub fn start_available(&mut self, pid: i32) -> Option<usize> {
        let slot = self.slots.iter().position(Option::is_none)?;
        self.start(slot, pid)?;
        Some(slot)
    }

    pub fn exited(&mut self, slot: usize, status: u8) -> Option<()> {
        let child = self.slots.get_mut(slot)?.as_mut()?;
        if child.state != State::Running { return None; }
        child.state = State::Exited(i32::from(status) << 8);
        Some(())
    }

    // WNOHANG. Copy the exit status before releasing the PID, so a bad user
    // pointer leaves the child available for a subsequent wait.
    pub fn try_wait(&mut self, pid: i32, mut copy_status: impl FnMut(i32) -> bool) -> i64 {
        let mut running = false;
        for slot in &mut self.slots {
            let Some(child) = *slot else { continue };
            if pid != -1 && child.pid != pid { continue; }
            match child.state {
                State::Running => running = true,
                State::Exited(status) => {
                    if !copy_status(status) { return -14; }
                    *slot = None;
                    return i64::from(child.pid);
                }
            }
        }
        if running { 0 } else { -10 } // ECHILD
    }
}

#[test]
fn wait_distinguishes_running_missing_and_reapable_children() {
    let mut children = Children::<2>::new();
    assert_eq!(children.try_wait(-1, |_| unreachable!()), -10);
    assert_eq!(children.start(0, 2), Some(()));
    assert_eq!(children.start(1, 3), Some(()));
    assert_eq!(children.try_wait(-1, |_| unreachable!()), 0);
    assert_eq!(children.exited(1, 42), Some(()));
    assert_eq!(children.try_wait(2, |_| unreachable!()), 0);
    assert_eq!(children.try_wait(-1, |_| false), -14);
    assert_eq!(children.start(1, 4), None);
    assert_eq!(children.try_wait(-1, |status| status == 42 << 8), 3);
    assert_eq!(children.try_wait(3, |_| unreachable!()), -10);
    assert_eq!(children.start(1, 4), Some(()));
}
