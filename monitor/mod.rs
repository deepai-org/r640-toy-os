// SPDX-License-Identifier: GPL-2.0-only
mod acpi;
mod capability;
#[path = "../abi/manager_abi.rs"]
mod manager_abi;
mod allocation;
#[allow(dead_code)] // The monitor uses the page layout; guests use the accessors.
#[path = "../abi/channel.rs"]
mod channel;
mod vmcs_fields;
#[allow(dead_code)]
#[path = "../linux/shim/shim_syscalls.rs"]
mod shim_syscalls;
mod interrupt;
mod jit;
mod linux_syscalls;
mod lock;
mod memory;
mod page;
mod package;
mod nic_mmio;
#[path = "../abi/nic_abi.rs"]
mod nic_abi;
mod pcie;
mod topology;
pub(crate) use topology::CORES;
pub mod platform;
mod rendezvous;
mod runqueue;
#[path = "../abi/socket_abi.rs"]
mod socket_abi;
mod threads;
mod vmx;
mod vtd;

mod scheduler;
pub use scheduler::{ap, run, BOOT_STACK_BYTES};
