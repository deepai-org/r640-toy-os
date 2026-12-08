use super::fields::*;
use crate::cpu::cr4;
// Intel SDM vol. 3, VMCS field encodings and VM-entry checks. Single physical CPU.
use super::{
    channel::Role,
    memory::{Table, ENTRY, GDT, STACK_TOP, TSS},
};
use core::arch::{asm, global_asm};
global_asm!(include_str!("switch.S"), options(att_syntax));
extern "win64" {
    fn vm_exit();
    fn run_vcpu(context: *mut Registers, launched: u32) -> u32;
}

#[repr(C, align(16))]
pub struct Registers {
    pub gpr: [u64; 15],
    cr2: u64,
    fx: [u8; 512],
}
impl Registers {
    const fn new() -> Self {
        Self {
            gpr: [0; 15],
            cr2: 0,
            fx: [0; 512],
        }
    }
}

pub fn msr(index: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: all callers use documented MSRs after checking the CPU feature.
    unsafe {
        asm!("rdmsr",in("ecx")index,out("eax")lo,out("edx")hi,options(nomem,nostack));
    }
    (u64::from(hi) << 32) | u64::from(lo)
}
fn write_msr(index: u32, value: u64) {
    unsafe {
        asm!("wrmsr",in("ecx")index,in("eax")value as u32,in("edx")(value>>32)as u32,options(nostack));
    }
}
pub fn read(field: u64) -> Option<u64> {
    let val: u64;
    let bad: u8;
    unsafe {
        asm!("vmread {v}, {f}","setna {b}",v=out(reg)val,f=in(reg)field,b=lateout(reg_byte)bad,options(nostack));
    }
    (bad == 0).then_some(val)
}
fn write(field: u64, val: u64) -> Option<()> {
    let bad: u8;
    unsafe {
        asm!("vmwrite {f}, {v}","setna {b}",f=in(reg)field,v=in(reg)val,b=lateout(reg_byte)bad,options(nostack));
    }
    (bad == 0).then_some(())
}
fn fixed(value: u64, first: u32) -> u64 {
    (value | msr(first)) & msr(first + 1)
}
fn control(cap: u32, want: u32) -> Option<u64> {
    let limits = msr(cap);
    let actual = (want | limits as u32) & (limits >> 32) as u32;
    (actual & want == want).then_some(u64::from(actual))
}
fn cr0() -> u64 {
    let v;
    unsafe {
        asm!("mov {}, cr0",out(reg)v,options(nomem,nostack));
    }
    v
}
fn cr3() -> u64 {
    let v;
    unsafe {
        asm!("mov {}, cr3",out(reg)v,options(nomem,nostack));
    }
    v
}

#[repr(C, packed)]
#[derive(Default)]
struct DescriptorReg {
    limit: u16,
    base: u64,
}
#[repr(C, align(16))]
pub struct HostTss([u8; 104]);
impl HostTss {
    pub const fn new() -> Self {
        Self([0; 104])
    }
}

pub struct Hardware {
    revision: u32,
    efer: u64,
    gdt: u64,
    idt: u64,
    tr: u64,
}
impl Hardware {
    pub fn enable(
        region: &mut Table,
        tss: &mut HostTss,
        gdt: &[core::sync::atomic::AtomicU64; 5],
    ) -> Option<Self> {
        use core::sync::atomic::Ordering::Relaxed;
        if core::arch::x86_64::__cpuid(1).ecx & (1 << 5) == 0 {
            return None;
        }
        let feature = msr(0x3a);
        // Respect firmware policy; leave IA32_FEATURE_CONTROL unchanged.
        if feature & 5 != 5 {
            return None;
        }
        let basic = msr(0x480);
        if basic & (1 << 55) == 0 || (basic >> 50) & 15 != 6 || ((basic >> 32) & 0x1fff) > 4096 {
            return None;
        }
        let ept = msr(0x48c);
        if ept & ((1 << 6) | (1 << 14)) != (1 << 6) | (1 << 14) {
            return None;
        }
        let (a, b) = (fixed(cr0(), 0x486), fixed(cr4() | 1 << 13, 0x488));
        unsafe {
            asm!("mov cr0, {}","mov cr4, {}",in(reg)a,in(reg)b,options(nostack));
        }
        let revision = basic as u32 & 0x7fffffff;
        region.0[0] = revision.into();
        let addr = region.addr();
        if basic & (1 << 48) != 0 && addr >> 32 != 0 {
            return None;
        }
        let fail: u8;
        unsafe {
            asm!("vmxon [{p}]","setna {b}",p=in(reg)&addr,b=out(reg_byte)fail,options(nostack));
        }
        if fail != 0 {
            return None;
        }
        let tr = tss.0.as_ptr() as u64;
        tss.0[102] = 104;
        gdt[3].store(
            103 | ((tr & 0xffffff) << 16) | (0x89 << 40) | ((tr & 0xff000000) << 32),
            Relaxed,
        );
        gdt[4].store(tr >> 32, Relaxed);
        let mut idt = DescriptorReg::default();
        unsafe {
            asm!("ltr ax","sidt [{p}]",p=in(reg)&mut idt,in("ax")24u16,options(nostack));
        }
        // VM exits specify CS, SS and TR bases explicitly. Clear old firmware
        // FS/GS bases so guest context never inherits firmware-private pointers.
        write_msr(0xc0000100, 0);
        write_msr(0xc0000101, 0);
        Some(Self {
            revision,
            efer: msr(0xc0000080),
            gdt: gdt.as_ptr() as u64,
            idt: idt.base,
            tr,
        })
    }
}
pub struct Cpu {
    pub regs: Registers,
    vmcs: Table,
    launched: bool,
    pub alive: bool,
}
impl Cpu {
    pub const fn new() -> Self {
        Self {
            regs: Registers::new(),
            vmcs: Table::empty(),
            launched: false,
            alive: false,
        }
    }
    fn select(&self) -> Option<()> {
        let addr = self.vmcs.addr();
        let b: u8;
        unsafe {
            asm!("vmptrld [{p}]","setna {b}",p=in(reg)&addr,b=out(reg_byte)b,options(nostack));
        }
        (b == 0).then_some(())
    }
    pub fn init(&mut self, hw: &Hardware, ept: u64, role: Role) -> Option<()> {
        self.alive = true;
        self.regs.fx[0..2].copy_from_slice(&0x037fu16.to_le_bytes());
        self.regs.fx[24..28].copy_from_slice(&0x1f80u32.to_le_bytes());
        self.vmcs.0[0] = hw.revision.into();
        let addr = self.vmcs.addr();
        let b: u8;
        unsafe {
            asm!("vmclear [{p}]","setna {b}",p=in(reg)&addr,b=out(reg_byte)b,options(nostack));
        }
        if b != 0 {
            return None;
        }
        self.select()?;
        write(HOST_RIP, vm_exit as *const () as u64)?;
        // External interrupts, NMIs, preemption timer. All port I/O, MSRs,
        // debug/control-register accesses and exceptions trap to the monitor.
        write(PIN_CONTROLS, control(0x48d, 1 | 8 | (1 << 6))?)?;
        const HLT: u32 = 1 << 7;
        const RDPMC: u32 = 1 << 11;
        const RDTSC: u32 = 1 << 12;
        const CR3: u32 = (1 << 15) | (1 << 16);
        const CR8: u32 = (1 << 19) | (1 << 20);
        const MOV_DR: u32 = 1 << 23;
        const IO: u32 = 1 << 24;
        const SECONDARY: u32 = 1 << 31;
        let clock = if role == Role::Nic { 0 } else { RDTSC };
        write(
            CPU_CONTROLS,
            control(
                0x48e,
                HLT | RDPMC | clock | CR3 | CR8 | MOV_DR | IO | SECONDARY,
            )?,
        )?;
        write(SECONDARY_CONTROLS, control(0x48b, (1 << 1) | (1 << 6))?)?; // EPT and WBINVD exiting
        write(
            EXIT_CONTROLS,
            control(0x48f, (1 << 9) | (1 << 20) | (1 << 21))?,
        )?;
        write(ENTRY_CONTROLS, control(0x490, (1 << 9) | (1 << 15))?)?;
        for (field, val) in [
            (EXCEPTION_BITMAP, u32::MAX as u64),
            (EPT_POINTER, ept),
            (GUEST_VMCS_LINK, u64::MAX),
            (GUEST_EFER, hw.efer & !1),
            (HOST_EFER, hw.efer),
            (CR0_MASK, u64::MAX),
            (CR4_MASK, u64::MAX),
            (HOST_CR0, cr0()),
            (HOST_CR3, cr3()),
            (HOST_CR4, cr4()),
            (HOST_FS_BASE, 0),
            (HOST_GS_BASE, 0),
            (HOST_TR_BASE, hw.tr),
            (HOST_GDTR_BASE, hw.gdt),
            (HOST_IDTR_BASE, hw.idt),
            (HOST_ES, 16),
            (HOST_CS, 8),
            (HOST_SS, 16),
            (HOST_DS, 16),
            (HOST_FS, 0),
            (HOST_GS, 0),
            (HOST_TR, 24),
        ] {
            write(field, val)?;
        }
        let guest_cr0 = fixed(0x80010033, 0x486);
        let guest_cr4 = fixed((1 << 5) | (1 << 9) | (1 << 10), 0x488);
        for (f, v) in [
            (GUEST_CR0, guest_cr0),
            (GUEST_CR3, 0x1000),
            (GUEST_CR4, guest_cr4),
            (CR0_SHADOW, guest_cr0),
            (CR4_SHADOW, guest_cr4 & !(1 << 13)),
            (GUEST_DR7, 0x400),
            (GUEST_RSP, STACK_TOP as u64 - 8),
            (GUEST_RIP, ENTRY as u64),
            (GUEST_RFLAGS, 2),
            (GUEST_GDTR_BASE, GDT as u64),
            (GUEST_IDTR_BASE, 0),
            (GUEST_GDTR_LIMIT, 55),
            (GUEST_IDTR_LIMIT, 0),
            (GUEST_INTERRUPTIBILITY, 0),
            (GUEST_ACTIVITY, 0),
            (GUEST_SYSENTER_CS, 0),
            (PREEMPTION_TIMER, 64000),
        ] {
            write(f, v)?;
        }
        let user = role == Role::App;
        for idx in 0..8 {
            let (sel, attr, base, limit) = match idx {
                1 if user => (35, 0xa0fb, 0, 0xffffffff),
                1 => (8, 0xa09b, 0, 0xffffffff),
                6 => (0, 1 << 16, 0, 0),
                7 => (40, 0x8b, TSS as u64, 103),
                _ if user => (27, 0xc0f3, 0, 0xffffffff),
                _ => (16, 0xc093, 0, 0xffffffff),
            };
            write(GUEST_ES_SELECTOR + 2 * idx, sel)?;
            write(GUEST_ES_LIMIT + 2 * idx, limit)?;
            write(GUEST_ES_ACCESS + 2 * idx, attr)?;
            write(GUEST_ES_BASE + 2 * idx, base)?;
        }
        Some(())
    }
    pub fn run(&mut self, role: Role) -> Option<u64> {
        self.select()?;
        write(PREEMPTION_TIMER, 64000)?;
        // SWAPGS accesses an MSR outside the VMCS. No guest inherits another
        // domain's alternate GS base. The monitor itself never uses SWAPGS.
        write_msr(0xc0000102, 0);
        if unsafe { run_vcpu(&mut self.regs, u32::from(self.launched)) } != 0 {
            return None;
        }
        // On the first exit, verify the application's actual hardware privilege.
        if !self.launched && role == Role::App && read(GUEST_CS_SELECTOR)? & 3 != 3 {
            return None;
        }
        self.launched = true;
        read(EXIT_REASON)
    }
    pub fn advance(&self) -> Option<()> {
        write(
            GUEST_RIP,
            read(GUEST_RIP)?.checked_add(read(EXIT_INSTRUCTION_LENGTH)?)?,
        )
    }
}
