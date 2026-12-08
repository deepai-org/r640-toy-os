#![no_std]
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
#[cfg(role = "kernel")]
mod net;
#[cfg(role = "kernel")]
mod route;
#[cfg(role = "driver")]
mod nic;

#[link_section = ".entry"]
#[no_mangle]
extern "C" fn guest_start() -> ! {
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
    // A guest panic raises #UD; the exception exit retires only this vCPU.
    unsafe { core::arch::asm!("ud2", options(noreturn, nostack)) }
}
