// SPDX-License-Identifier: GPL-2.0-only
mod acpi;
mod capability;
mod manager_abi;
mod allocation;
#[allow(dead_code)] // The monitor uses the page layout; guests use the accessors.
mod channel;
mod fields;
#[allow(dead_code)]
#[path = "../linux/shim/identity.rs"]
mod identity;
mod interrupt;
mod jit;
mod linux;
mod lock;
mod memory;
mod page;
mod package;
mod nic;
mod nic_abi;
mod pcie;
mod topology;
pub(crate) use topology::CORES;
pub mod platform;
mod rendezvous;
mod runqueue;
mod socket_abi;
mod threads;
mod vmx;
mod vtd;

#[path = "mod.rs"]
mod scheduler;
pub use scheduler::{ap, run, BOOT_STACK_BYTES};
