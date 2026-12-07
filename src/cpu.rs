use core::mem::{size_of, size_of_val};
use core::{
    arch::{asm, global_asm},
    ptr::addr_of_mut,
};

global_asm!(include_str!("../entry.S"), options(att_syntax));
extern "win64" {
    fn enter_kernel(root: *const u64, stack_top: *mut u8, gdtr: *const TableRegister) -> !;
    fn fault_halt() -> !;
    fn ignore_nmi();
}

pub fn halt() -> ! {
    unsafe { fault_halt() }
}

#[repr(C, packed)]
struct TableRegister {
    limit: u16,
    base: u64,
}
const _: () = assert!(size_of::<TableRegister>() == 10);

#[repr(align(16))]
struct Stack([u8; 32 * 1024]);
static mut STACK: Stack = Stack([0; 32 * 1024]);
// Null, readable kernel code, writable kernel data.
static GDT: [u64; 3] = [0, 0x00af9b000000ffff, 0x00cf93000000ffff];
static mut GDTR: TableRegister = TableRegister { limit: 0, base: 0 };

pub unsafe fn enter(root: *const u64) -> ! {
    GDTR = TableRegister {
        limit: (size_of_val(&GDT) - 1) as u16,
        base: GDT.as_ptr() as u64,
    };
    enter_kernel(
        root,
        addr_of_mut!(STACK.0).cast::<u8>().add(size_of::<Stack>()),
        &raw const GDTR,
    )
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Gate {
    low: u16,
    selector: u16,
    ist: u8,
    flags: u8,
    middle: u16,
    high: u32,
    reserved: u32,
}
impl Gate {
    const fn interrupt(handler: u64) -> Self {
        Self {
            low: handler as u16,
            selector: 8,
            ist: 0,
            flags: 0x8e,
            middle: (handler >> 16) as u16,
            high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}
static mut IDT: [Gate; 256] = [Gate {
    low: 0,
    selector: 0,
    ist: 0,
    flags: 0,
    middle: 0,
    high: 0,
    reserved: 0,
}; 256];

#[no_mangle]
unsafe extern "win64" fn kernel() -> ! {
    let idt = &mut *addr_of_mut!(IDT);
    idt.fill(Gate::interrupt(fault_halt as *const () as u64));
    idt[2] = Gate::interrupt(ignore_nmi as *const () as u64);
    let register = TableRegister {
        limit: (size_of_val(idt) - 1) as u16,
        base: idt.as_ptr() as u64,
    };
    asm!("lidt [{}]", in(reg) &register, options(readonly,nostack,preserves_flags));
    crate::nic::run()
}
