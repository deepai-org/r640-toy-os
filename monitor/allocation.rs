#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
use super::{
    capability::{Right, Space},
    manager_abi::*,
};

pub struct Allocation<const N: usize> {
    pub counts: [usize; N],
    pub masks: [u32; N],
    pub quanta: [u32; N],
}
impl<const N: usize> Allocation<N> {
    pub fn new() -> Self {
        Self {
            counts: [0; N],
            masks: [0; N],
            quanta: [0; N],
        }
    }
    pub fn ready(&self) -> bool {
        !self.counts.contains(&0) && !self.masks.contains(&0) && !self.quanta.contains(&0)
    }
    pub fn request<const S: usize>(
        &mut self,
        space: &Space<S>,
        op: u32,
        value: u32,
    ) -> Option<u32> {
        let Right::Schedule { vm, vcpus, cores } = space.get(u64::from(op & 255))? else {
            return None;
        };
        match op & !255 {
            CAPACITY => return vcpus.try_into().ok(),
            SET_COUNT if (1..=vcpus).contains(&(value as usize)) => {
                *self.counts.get_mut(vm)? = value as usize
            }
            SET_AFFINITY if value != 0 && value & !cores == 0 => *self.masks.get_mut(vm)? = value,
            SET_QUANTUM if value != 0 => *self.quanta.get_mut(vm)? = value,
            _ => return None,
        }
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(config.request(&caps, CAPACITY | 2, 0), Some(3));
        for count in 1..=3 {
            assert_eq!(config.request(&caps, SET_COUNT | 2, count), Some(0));
            assert_eq!(config.counts, [count as usize]);
        }
        for (op, val) in [
            (SET_COUNT, 2),
            (SET_COUNT | 1, 2),
            (SET_COUNT | 2, 4),
            (SET_COUNT | 2, 0),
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
