#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn, static_mut_refs)]

mod cpu;
mod display;
#[path = "../monitor/mod.rs"]
mod monitor;
use core::mem::size_of;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use core::ptr::{addr_of_mut, null, null_mut};
use uefi_raw::{
    protocol::loaded_image::LoadedImageProtocol, table::system::SystemTable, Handle, Status,
};

// The loader and its static storage are part of the same EFI image as the kernel.
#[repr(C, align(4096))]
struct Tables {
    root: [AtomicU64; 512],
    pointers: [AtomicU64; 512],
    directories: [[AtomicU64; 512]; 8],
}
static TABLES: Tables = Tables {
    root: [const { AtomicU64::new(0) }; 512],
    pointers: [const { AtomicU64::new(0) }; 512],
    directories: [const { [const { AtomicU64::new(0) }; 512] }; 8],
};

impl Tables {
    fn map_gib(&self, index: usize, next: &mut usize) -> Option<()> {
        let pointer = self.pointers.get(index)?;
        if pointer.load(Relaxed) != 0 {
            return Some(());
        }
        let directory = self.directories.get(*next)?;
        *next += 1;
        const WRITABLE_PRESENT: u64 = 3;
        pointer.store(directory.as_ptr() as u64 | WRITABLE_PRESENT, Relaxed);
        for (i, entry) in directory.iter().enumerate() {
            let physical = ((index as u64) << 30) + ((i as u64) << 21);
            let uncached = if (2..4).contains(&index) { 0x18 } else { 0 };
            entry.store(physical | WRITABLE_PRESENT | (1 << 7) | uncached, Relaxed);
        }
        Some(())
    }
}

#[repr(align(16))]
struct MemoryMap {
    _bytes: [u8; 256 * 1024],
}
static mut MAP: MemoryMap = MemoryMap {
    _bytes: [0; 256 * 1024],
};

#[no_mangle]
pub unsafe extern "efiapi" fn efi_main(handle: Handle, system: *mut SystemTable) -> Status {
    // SAFETY: UEFI supplies a live system and boot-services table to this entry point.
    let boot = unsafe { &*(*system).boot_services };
    unsafe {
        display::capture(boot);
    }
    display::report(0x00000001);
    if unsafe { monitor::platform::discover(&*system) }.is_none() {
        display::report(0xdead0001);
        return Status::UNSUPPORTED;
    }
    let mut image = null_mut();
    // SAFETY: use our firmware image handle and a writable protocol out-pointer.
    let status = unsafe { (boot.handle_protocol)(handle, &LoadedImageProtocol::GUID, &mut image) };
    if status != Status::SUCCESS {
        return status;
    }
    // SAFETY: success above supplied the specific requested interface.
    let image = unsafe { &*image.cast::<LoadedImageProtocol>() };
    let start = image.image_base as u64;
    let Some(end) = start.checked_add(image.image_size) else {
        return Status::UNSUPPORTED;
    };
    if end <= start || end > (1 << 39) {
        return Status::UNSUPPORTED;
    }

    // Only the boot CPU accesses TABLES. Cover low MMIO and the whole loaded image.
    let tables = &TABLES;
    let mut next = 0;
    for index in (0..4).chain((start as usize >> 30)..=((end as usize - 1) >> 30)) {
        if tables.map_gib(index, &mut next).is_none() {
            return Status::UNSUPPORTED;
        }
    }
    tables.root[0].store(tables.pointers.as_ptr() as u64 | 3, Relaxed);
    // SAFETY: disable the timer while boot services are still live; no data buffer.
    let status = unsafe { (boot.set_watchdog_timer)(0, 0, 0, null()) };
    if status != Status::SUCCESS {
        return status;
    }
    loop {
        let (mut size, mut key, mut stride, mut version) = (size_of::<MemoryMap>(), 0, 0, 0);
        // SAFETY: MAP is aligned firmware scratch, exclusively owned by this boot invocation.
        let status = unsafe {
            (boot.get_memory_map)(
                &mut size,
                addr_of_mut!(MAP).cast(),
                &mut key,
                &mut stride,
                &mut version,
            )
        };
        if status != Status::SUCCESS {
            return status;
        }
        // SAFETY: same handle and latest map key; no boot calls on the success path.
        match unsafe { (boot.exit_boot_services)(handle, key) } {
            // SAFETY: the identity map covers the executing image and MMIO; boot services have exited.
            Status::SUCCESS => unsafe { cpu::enter(tables.root.as_ptr().cast()) },
            Status::INVALID_PARAMETER => continue, // The map changed; acquire a fresh key.
            other => return other,
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    cpu::halt()
}
