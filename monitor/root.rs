mod acpi;
#[allow(dead_code)] // The monitor uses the page layout; guests use the accessors.
mod channel;
mod fields;
mod interrupt;
mod memory;
mod nic;
mod nic_abi;
mod pcie;
pub mod platform;
mod vmx;
mod vtd;

#[path = "mod.rs"]
mod scheduler;
pub use scheduler::{ap, run};
