// Start two enabled physical cores after firmware exit; the application may use the other socket.
use core::arch::{global_asm, x86_64::__cpuid_count};
use core::sync::atomic::{
    AtomicU32, AtomicU64, AtomicU8,
    Ordering::{Acquire, Relaxed, Release},
};
use uefi_raw::table::boot::{AllocateType, BootServices, MemoryType};
// Offsets within the SIPI page, used by both its Rust writer and assembly reader.
const LONG_MODE: usize = 0x80;
const GDTR: usize = 0x100;
const FAR_JUMP: usize = GDTR + 8;
const HOST_CR3: usize = FAR_JUMP + 8;
const STACK_TOP: usize = HOST_CR3 + 8;
const CPU_INDEX: usize = STACK_TOP + 8;
const RUST_ENTRY: usize = CPU_INDEX + 8;
const GDT: usize = RUST_ENTRY + 8;
const GDT_ENTRIES: usize = 3; // null, code, data
const PAGE: usize = 4096;
// SIPI page followed by a PML4, a PDPT, and a directory with one 2 MiB leaf.
const STARTUP_PAGES: usize = 4;
global_asm!(include_str!("../monitor/ap.S"),
    long_mode=const LONG_MODE, gdtr=const GDTR, far_jump=const FAR_JUMP,
    host_cr3=const HOST_CR3, stack_top=const STACK_TOP, cpu_index=const CPU_INDEX,
    rust_entry=const RUST_ENTRY, gdt=const GDT, page=const PAGE,
    options(att_syntax));
extern "C" {
    static ap_blob: u8;
    static ap_blob_end: u8;
}
pub fn enabled() -> bool {
    matches!(option_env!("SMP"), Some("1" | "cross"))
}
static LOW: AtomicU64 = AtomicU64::new(0);
static IDS: [AtomicU32; 3] = [const { AtomicU32::new(u32::MAX) }; 3];
static ARRIVED: AtomicU32 = AtomicU32::new(0);
#[repr(align(4096))]
struct Stack([AtomicU8; 256 * 1024]);
static STACKS: [Stack; 2] = [const { Stack([const { AtomicU8::new(0) }; 256 * 1024]) }; 2];

pub fn choose(madt: &[u8]) -> Option<()> {
    let smt = __cpuid_count(0xb, 0);
    let package = __cpuid_count(0xb, 1);
    if smt.ebx == 0 || package.ebx == 0 || smt.eax >= 32 || package.eax >= 32 {
        return None;
    }
    let bsp = smt.edx;
    let mut ids = [bsp; 3];
    for n in 1..3 {
        let cross = n == 2 && option_env!("SMP") == Some("cross");
        let mut entries = madt.get(44..)?;
        while !entries.is_empty() {
            let len = *entries.get(1)? as usize;
            if len < 2 {
                return None;
            }
            let (e, rest) = entries.split_at_checked(len)?;
            entries = rest;
            let u32at = |i| Some(u32::from_le_bytes(e.get(i..i + 4)?.try_into().ok()?));
            let (id, flags) = match e[0] {
                0 => (*e.get(3)? as u32, u32at(4)?),
                9 => (u32at(4)?, u32at(8)?),
                _ => continue,
            };
            if flags & 1 != 0
                && ((id >> package.eax != bsp >> package.eax) == cross)
                && !ids[..n]
                    .iter()
                    .any(|other| other >> smt.eax == id >> smt.eax)
            {
                ids[n] = id;
                break;
            }
        }
        if ids[n] == bsp {
            return None;
        }
    }
    for (dst, id) in IDS.iter().zip(ids) {
        dst.store(id, Relaxed);
    }
    Some(())
}
pub fn reserve(boot: &BootServices) -> Option<()> {
    let mut addr = 0xfffff;
    if unsafe {
        (boot.allocate_pages)(
            AllocateType::MAX_ADDRESS,
            MemoryType::LOADER_DATA,
            STARTUP_PAGES,
            &mut addr,
        )
    } != uefi_raw::Status::SUCCESS
    {
        return None;
    }
    LOW.store(addr, Relaxed);
    Some(())
}
fn ipi(id: u32, command: u32) -> Option<()> {
    let apic = crate::cpu::msr(0x1b);
    if apic & (1 << 11) == 0 {
        return None;
    }
    if apic & (1 << 10) != 0 {
        crate::cpu::write_msr(0x830, (u64::from(id) << 32) | u64::from(command));
    } else {
        if id > 255 || apic & 0xffff_f000 != 0xfee00000 {
            return None;
        }
        let base = 0xfee00000usize as *mut u32;
        unsafe {
            let icr = base.add(0x300 / 4);
            while icr.read_volatile() & (1 << 12) != 0 {
                core::hint::spin_loop();
            }
            base.add(0x310 / 4).write_volatile(id << 24);
            icr.write_volatile(command);
            while icr.read_volatile() & (1 << 12) != 0 {
                core::hint::spin_loop();
            }
        }
    }
    Some(())
}
fn delay(ticks: u64) {
    let start = crate::ticks::read();
    while crate::ticks::read().wrapping_sub(start) < ticks {
        core::hint::spin_loop();
    }
}
pub fn launch(index: usize) -> Option<()> {
    let base = LOW.load(Relaxed) as usize;
    let id = IDS[index].load(Relaxed);
    let p = base as *mut u8;
    let start = &raw const ap_blob;
    let len = (&raw const ap_blob_end as usize).checked_sub(start as usize)?;
    if base == 0 || len > PAGE {
        return None;
    }
    // EFI allocated these pages. Launch one AP at a time; the previous AP
    // acknowledges only after switching to permanent page tables and stack.
    // Firmware allocation and linked assembly are the two external memory
    // ranges. All offsets and writes below are checked by Rust.
    let (pages, code) = unsafe {
        (
            &mut *p.cast::<[core::mem::MaybeUninit<u8>; STARTUP_PAGES * PAGE]>(),
            core::slice::from_raw_parts(start, len),
        )
    };
    pages.fill(core::mem::MaybeUninit::new(0));
    pages[..code.len()].write_copy_of_slice(code);
    let mut put = |offset: usize, value: u64| {
        pages[offset..offset + 8].write_copy_of_slice(&value.to_le_bytes());
    };
    let gdt_limit = (GDT_ENTRIES * size_of::<u64>() - 1) as u64;
    put(GDTR, gdt_limit | (((base + GDT) as u64) << 16));
    put(FAR_JUMP, (base + LONG_MODE) as u64 | (8u64 << 32));
    put(HOST_CR3, crate::TABLES.root.as_ptr() as u64);
    let stack = &STACKS[index - 1].0;
    put(STACK_TOP, stack.as_ptr().wrapping_add(stack.len()) as u64);
    put(CPU_INDEX, index as u64);
    put(RUST_ENTRY, ap_entry as *const () as u64);
    put(PAGE, (base + 2 * PAGE) as u64 | 3);
    put(2 * PAGE, (base + 3 * PAGE) as u64 | 3);
    put(3 * PAGE, 0x83); // present, writable, large page at physical zero
    core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    ipi(id, 0xc500)?;
    delay(30_000_000);
    ipi(id, 0x8500)?;
    delay(1_000_000);
    let sipi = 0x600 | (base >> 12) as u32;
    ipi(id, sipi)?;
    delay(1_000_000);
    if ARRIVED.load(Acquire) < index as u32 {
        ipi(id, sipi)?;
    }
    for _ in 0..100_000_000 {
        if ARRIVED.load(Acquire) == index as u32 {
            return Some(());
        }
        core::hint::spin_loop();
    }
    None
}
extern "win64" fn ap_entry(index: usize) -> ! {
    if index > 2 || index == 0 || __cpuid_count(0xb, 0).edx != IDS[index].load(Relaxed) {
        crate::cpu::halt(&());
    }
    crate::cpu::load_idt();
    crate::monitor::ap(index)
}

pub fn ready(index: usize) {
    ARRIVED.store(index as u32, Release);
}

// VM exit has acknowledged this vector. An APIC spurious vector has no
// in-service bit and takes no EOI. Only dismiss the highest in-service vector.
pub fn finish_interrupt(vector: u8) -> Option<()> {
    let apic = crate::cpu::msr(0x1b);
    let x2 = apic & (1 << 10) != 0;
    let base = (apic & 0x000f_ffff_ffff_f000) as usize;
    if apic & (1 << 11) == 0 || (!x2 && base != 0xfee00000) {
        return None;
    }
    let read = |offset: usize| {
        if x2 {
            crate::cpu::msr(0x800 + (offset / 16) as u32) as u32
        } else {
            unsafe { ((base + offset) as *const u32).read_volatile() }
        }
    };
    for group in (0..8).rev() {
        let bits = read(0x100 + group * 16);
        if bits == 0 {
            continue;
        }
        if 32 * group + 31 - bits.leading_zeros() as usize != usize::from(vector) {
            return (vector == read(0xf0) as u8).then_some(());
        }
        if x2 {
            crate::cpu::write_msr(0x80b, 0);
        } else {
            unsafe { ((base + 0xb0) as *mut u32).write_volatile(0) }
        }
        return Some(());
    }
    (vector == read(0xf0) as u8).then_some(())
}
