#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(role = "app")]
mod app;
#[cfg(all(ipc_bench, any(role = "app", role = "kernel")))]
mod bench;
#[cfg(role = "kernel")]
mod kernel;
mod link;
#[cfg(role = "kernel")]
mod net;
#[cfg(role = "driver")]
mod nic;

#[link_section = ".entry"]
#[no_mangle]
extern "C" fn guest_start() -> ! {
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
    link::stop()
}
