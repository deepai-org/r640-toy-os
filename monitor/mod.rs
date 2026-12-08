mod acpi;
#[allow(dead_code)] // The monitor uses the page layout; guests use the accessors.
mod channel;
mod fields;
mod memory;
mod pcie;
pub mod platform;
mod vmx;
mod vtd;

use channel::Role;
use core::sync::atomic::Ordering::Relaxed;
use memory::{Ept, Ram, Table};
const ROLES: [Role; 3] = [Role::App, Role::Kernel, Role::Nic];
const IMAGES: [&[u8]; 3] = [
    include_bytes!(concat!(env!("GUEST_DIR"), "/app.elf")),
    include_bytes!(concat!(env!("GUEST_DIR"), "/kernel.elf")),
    include_bytes!(concat!(env!("GUEST_DIR"), "/driver.elf")),
];
static EPTS: [core::sync::atomic::AtomicU64; 3] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 3];
static RAM: [Ram; 3] = [const { Ram::new() }; 3];
struct Monitor {
    vmxon: Table,
    tss: vmx::HostTss,
    cpus: [vmx::Cpu; 3],
    epts: [Ept; 3],
    domain: vtd::Domain,
}
// Leave room in the former EFI map for page alignment and nested monitor calls.
const _: () = assert!(
    core::mem::size_of::<Monitor>() + 64 * 1024 <= core::mem::size_of::<crate::MemoryMap>()
);
pub fn run() -> ! {
    let mut monitor = Monitor {
        vmxon: Table::empty(),
        tss: vmx::HostTss::new(),
        cpus: [const { vmx::Cpu::new() }; 3],
        epts: [const { Ept::new() }; 3],
        domain: vtd::Domain::new(),
    };
    monitor.start();
    platform::command(false);
    // Hardware can still hold addresses into this frame after a failed start.
    crate::cpu::halt(&monitor)
}
impl Monitor {
    fn start(&mut self) -> Option<()> {
        platform::command(false);
        platform::isolate_port()?;
        let bars = platform::apertures()?;
        let hw = vmx::Hardware::enable(&mut self.vmxon, &mut self.tss, &crate::cpu::GDT)?;
        let mut dma_size = 0;
        for (i, role) in ROLES.into_iter().enumerate() {
            let bar = (role == Role::Nic).then_some(&bars);
            let size = self.epts[i].init(&RAM[i], role, IMAGES[i], bar)?;
            if role == Role::Nic {
                dma_size = size;
            }
            EPTS[i].store(
                self.epts[i].pointer(),
                core::sync::atomic::Ordering::Release,
            );
            if !crate::smp::enabled() || role == Role::Nic {
                self.cpus[i].init(&hw, self.epts[i].pointer(), role)?;
            }
        }
        self.domain.install(
            platform::DRHD.load(Relaxed),
            platform::NIC.load(Relaxed) as u16,
            platform::FUNCTIONS.load(Relaxed),
            &RAM[2],
            dma_size,
        )?;
        if crate::smp::enabled() {
            crate::smp::launch(1)?;
            crate::smp::launch(2)?;
        }
        platform::command(true);
        loop {
            for (i, role) in ROLES.into_iter().enumerate() {
                if crate::smp::enabled() && role != Role::Nic {
                    continue;
                }
                let cpu = &mut self.cpus[i];
                if !cpu.alive {
                    continue;
                }
                step(cpu, role)?;
            }
        }
    }
}

fn step(cpu: &mut vmx::Cpu, role: Role) -> Option<()> {
    let (reason, ring3) = cpu.run()?;
    if reason != 52 || !ring3 {
        // Only a timer exit from ring 3 may resume. A guest privilege
        // invariant failure retires this guest even in the shared-core scheduler.
        if option_env!("APP_FAULT_TEST") == Some("1") && role == Role::App && ring3 && reason == 48
        {
            let access = vmx::read(fields::EXIT_QUALIFICATION)?;
            if access & 0x3f == 0x0a
                && vmx::read(fields::GUEST_PHYSICAL_ADDRESS)? == channel::TEST_WRITE as u64
            {
                RAM[1].write(channel::TEST_REPORT, &[1]);
            }
        }
        cpu.alive = false;
        if role == Role::Nic {
            platform::command(false);
        }
    }
    Some(())
}
pub fn ap(index: usize) -> ! {
    let i = 2 - index;
    let gdt = crate::cpu::GDT_START.map(core::sync::atomic::AtomicU64::new);
    crate::cpu::load_gdt(&gdt);
    let mut vmxon = Table::empty();
    let mut tss = vmx::HostTss::new();
    let mut cpu = vmx::Cpu::new();
    if let Some(hw) = vmx::Hardware::enable(&mut vmxon, &mut tss, &gdt) {
        if cpu
            .init(
                &hw,
                EPTS[i].load(core::sync::atomic::Ordering::Acquire),
                ROLES[i],
            )
            .is_some()
        {
            crate::smp::ready(index);
            while cpu.alive && step(&mut cpu, ROLES[i]).is_some() {}
        }
    }
    crate::cpu::halt(&(&vmxon, &tss, &cpu, &gdt))
}
