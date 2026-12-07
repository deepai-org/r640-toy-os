#![no_std]
#![no_main]

mod cpu;
mod net;
mod nic;
use core::mem::size_of;

use core::ptr::{addr_of_mut, null, null_mut};
use uefi_raw::{
    protocol::loaded_image::LoadedImageProtocol, table::system::SystemTable, Handle, Status,
};

// The loader and its static storage are part of the same EFI image as the kernel.
#[repr(C, align(4096))]
struct Tables {
    root: [u64; 512],
    pointers: [u64; 512],
    directories: [[u64; 512]; 8],
}
static mut TABLES: Tables = Tables {
    root: [0; 512],
    pointers: [0; 512],
    directories: [[0; 512]; 8],
};

impl Tables {
    fn map_gib(&mut self, index: usize, next: &mut usize) -> Option<()> {
        let pointer = self.pointers.get_mut(index)?;
        if *pointer != 0 {
            return Some(());
        }
        let directory = self.directories.get_mut(*next)?;
        *next += 1;
        const WRITABLE_PRESENT: u64 = 3;
        *pointer = directory.as_ptr() as u64 | WRITABLE_PRESENT;
        for (i, entry) in directory.iter_mut().enumerate() {
            let physical = ((index as u64) << 30) + ((i as u64) << 21);
            let uncached = if (2..4).contains(&index) { 0x18 } else { 0 };
            *entry = physical | WRITABLE_PRESENT | (1 << 7) | uncached;
        }
        Some(())
    }
}

#[repr(align(16))]
struct MemoryMap([u8; 256 * 1024]);
static mut MAP: MemoryMap = MemoryMap([0; 256 * 1024]);

#[no_mangle]
pub unsafe extern "efiapi" fn efi_main(handle: Handle, system: *mut SystemTable) -> Status {
    let boot = &*(*system).boot_services;
    let mut image = null_mut();
    let status = (boot.handle_protocol)(handle, &LoadedImageProtocol::GUID, &mut image);
    if status != Status::SUCCESS {
        return status;
    }
    let image = &*image.cast::<LoadedImageProtocol>();
    let start = image.image_base as u64;
    let Some(end) = start.checked_add(image.image_size) else {
        return Status::UNSUPPORTED;
    };
    if end <= start || end > (1 << 39) {
        return Status::UNSUPPORTED;
    }

    // Only the boot CPU accesses TABLES. Cover low MMIO and the whole loaded image.
    let tables = &mut *addr_of_mut!(TABLES);
    let mut next = 0;
    for index in (0..4).chain((start as usize >> 30)..=((end as usize - 1) >> 30)) {
        if tables.map_gib(index, &mut next).is_none() {
            return Status::UNSUPPORTED;
        }
    }
    tables.root[0] = tables.pointers.as_ptr() as u64 | 3;
    let status = (boot.set_watchdog_timer)(0, 0, 0, null());
    if status != Status::SUCCESS {
        return status;
    }
    loop {
        let (mut size, mut key, mut stride, mut version) = (size_of::<MemoryMap>(), 0, 0, 0);
        let status = (boot.get_memory_map)(
            &mut size,
            addr_of_mut!(MAP.0).cast(),
            &mut key,
            &mut stride,
            &mut version,
        );
        if status != Status::SUCCESS {
            return status;
        }
        match (boot.exit_boot_services)(handle, key) {
            Status::SUCCESS => cpu::enter(tables.root.as_ptr()),
            Status::INVALID_PARAMETER => continue, // The map changed; acquire a fresh key.
            other => return other,
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    cpu::halt()
}
