use core::arch::{asm, global_asm};
use core::mem::{size_of, size_of_val};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

global_asm!(include_str!("../entry.S"), options(att_syntax));
extern "win64" {
    fn enter_kernel(
        root: *const u64,
        stack_top: *mut u8,
        gdtr: *const TableRegister,
        new_cr4: u64,
    ) -> !;
    fn fault_halt() -> !;
    fn ignore_nmi();
}

pub fn halt() -> ! {
    // SAFETY: every caller runs at ring zero; this assembly routine never returns.
    unsafe { fault_halt() }
}

#[repr(C, packed)]
struct TableRegister {
    limit: u16,
    base: u64,
}
const _: () = assert!(size_of::<TableRegister>() == 10);

#[repr(align(16))]
struct Stack {
    _bytes: [u8; 32 * 1024],
}
static mut STACK: Stack = Stack {
    _bytes: [0; 32 * 1024],
};
// Null, readable kernel code, writable kernel data.
pub(crate) static GDT: [AtomicU64; 5] = [
    AtomicU64::new(0),
    AtomicU64::new(0x00af9b000000ffff),
    AtomicU64::new(0x00cf93000000ffff),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
// SAFETY: caller must have exited boot services with a valid identity-mapped root.
pub unsafe fn enter(root: *const u64) -> ! {
    // LGDT copies this operand before changing CR3; only GDT itself must persist.
    let gdtr = TableRegister {
        limit: (size_of_val(&GDT) - 1) as u16,
        base: GDT.as_ptr() as u64,
    };
    let top = (&raw mut STACK)
        .cast::<u8>()
        .wrapping_add(size_of::<Stack>());
    // SAFETY: top is one past the aligned static stack, and entry.S uses the Win64 ABI.
    unsafe { enter_kernel(root, top, &gdtr, cr4() & !(1 << 7)) }
}

// A long-mode interrupt gate is two 64-bit words. The CPU only reads them
// after LIDT, and this single boot CPU never modifies them thereafter.
static IDT: [[AtomicU64; 2]; 256] = [const { [const { AtomicU64::new(0) }; 2] }; 256];

#[no_mangle]
extern "win64" fn kernel() -> ! {
    for (vector, gate) in IDT.iter().enumerate() {
        let handler = if vector == 2 {
            ignore_nmi as *const ()
        } else {
            fault_halt as *const ()
        } as u64;
        // Offset bits 0..15 and 16..31 surround CS=8 and interrupt-gate attributes.
        gate[0].store(
            (handler & 0xffff) | (8 << 16) | (0x8e << 40) | ((handler & 0xffff0000) << 32),
            Relaxed,
        );
        gate[1].store(handler >> 32, Relaxed);
    }
    let register = TableRegister {
        limit: (size_of_val(&IDT) - 1) as u16,
        base: IDT.as_ptr() as u64,
    };
    // SAFETY: ring zero, fully initialized gates, permanent backing storage.
    unsafe {
        asm!("lidt [{}]", in(reg) &register, options(readonly,nostack,preserves_flags));
    }
    crate::monitor::run()
}

pub(crate) fn cr4() -> u64 {
    let v;
    unsafe {
        asm!("mov {}, cr4",out(reg)v,options(nomem,nostack));
    }
    v
}
