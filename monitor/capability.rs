#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only

// Guest handles name slots in the calling VM's namespace. Object references
// in slots are written by the monitor and never decoded from guest arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Right {
    Signal(usize),
    Reply { mailbox: usize, vcpu: usize },
    Schedule { vm: usize, vcpus: usize, cores: u32 },
    Wait,
    Device,
}

#[derive(Clone, Copy)]
pub struct Space<const N: usize>([Option<Right>; N]);

impl<const N: usize> Space<N> {
    pub const fn new() -> Self {
        Self([None; N])
    }

    pub fn install(&mut self, handle: usize, right: Right) -> Option<()> {
        let slot = self.0.get_mut(handle)?;
        if slot.is_some() {
            return None;
        }
        *slot = Some(right);
        Some(())
    }

    pub fn get(&self, handle: u64) -> Option<Right> {
        *self.0.get(usize::try_from(handle).ok()?)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handles_resolve_only_in_the_callers_namespace() {
        let mut sender = Space::<2>::new();
        let mut receiver = Space::<2>::new();
        sender.install(0, Right::Signal(3)).unwrap();
        receiver.install(0, Right::Wait).unwrap();
        assert_eq!(sender.get(0), Some(Right::Signal(3)));
        assert_eq!(receiver.get(0), Some(Right::Wait));
        assert_eq!(sender.install(0, Right::Device), None);
        assert_eq!(sender.get(0), Some(Right::Signal(3)));
        for handle in [1, 2, 1 << 32, u64::MAX] {
            assert_eq!(sender.get(handle), None);
        }
    }
}
