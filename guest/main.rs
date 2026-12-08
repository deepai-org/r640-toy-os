#![no_std]
// SPDX-License-Identifier: GPL-2.0-only
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(role = "app")]
mod app;
#[cfg(role = "kernel")]
mod files;
#[cfg(role = "kernel")]
mod events;
#[cfg(role = "kernel")]
mod sockets;
#[cfg(role = "kernel")]
mod shell_io;
#[cfg(role = "kernel")]
mod tcp;
#[cfg(role = "web")]
mod web;

#[cfg(role = "driver")]
mod dma;
#[cfg(role = "kernel")]
mod kernel;
mod link;
#[cfg(role = "manager")]
mod manager;
#[cfg(role = "kernel")]
mod net;
#[cfg(role = "kernel")]
mod route;
#[cfg(role = "driver")]
mod nic;

#[link_section = ".entry"]
#[no_mangle]
extern "C" fn guest_start() -> ! {
    #[cfg(role = "manager")]
    { manager::run() }
    #[cfg(role = "web")]
    {
        web::run()
    }
    #[cfg(role = "kernel")]
    {
        kernel::run()
    }
    #[cfg(role = "driver")]
    {
        nic::run()
    }
    #[cfg(role = "app")]
    {
        app::run()
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    die(false)
}

fn die(test_halt: bool) -> ! {
    #[cfg(all(role = "app", app_fault_test))]
    if test_halt {
        // SAFETY: CPL3 HLT triggers the test exit. UD2 prevents a fallthrough.
        unsafe { core::arch::asm!("hlt", "ud2", options(noreturn, nostack)) }
    }
    let _ = test_halt;
    // SAFETY: UD2 touches no memory. A guest panic raises #UD; the exception exit retires only this vCPU.
    unsafe { core::arch::asm!("ud2", options(noreturn, nostack)) }
}
