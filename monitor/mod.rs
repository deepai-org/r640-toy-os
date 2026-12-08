#![forbid(unsafe_code)]
use super::{channel, fields, interrupt, memory, nic, nic_abi, platform, vmx, vtd};
use channel::Role;
use core::sync::atomic::Ordering::Relaxed;
use memory::{Ept, Ram, Table};
const ROLES: [Role; 5] = [Role::App, Role::Kernel, Role::Nic, Role::Web, Role::Linux];
const IMAGES: [&[u8]; 5] = [
    include_bytes!(concat!(env!("GUEST_DIR"), "/app.elf")),
    include_bytes!(concat!(env!("GUEST_DIR"), "/kernel.elf")),
    include_bytes!(concat!(env!("GUEST_DIR"), "/driver.elf")),
    include_bytes!(concat!(env!("GUEST_DIR"), "/web.elf")),
    include_bytes!(env!("LINUX_HTTPD")),
];
static EPTS: [core::sync::atomic::AtomicU64; 5] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 5];
static LINUX_PAGES: super::memory::LinuxPages = super::memory::LinuxPages::new();
static RAM: [Ram; 5] = [
    Ram::new(),
    Ram::new(),
    Ram::new(),
    Ram::new(),
    Ram::with_linux_pages(&LINUX_PAGES),
];
struct Monitor {
    vmxon: Table,
    tss: vmx::HostTss,
    cpus: [vmx::Cpu; 5],
    epts: [Ept; 5],
    domain: vtd::Domain,
}
// Leave room in the former EFI map for page alignment and nested monitor calls.
const _: () = assert!(
    2 * core::mem::size_of::<Monitor>() + 64 * 1024 <= core::mem::size_of::<crate::MemoryMap>()
);
pub fn run() -> ! {
    let mut monitor = Monitor {
        vmxon: Table::empty(),
        tss: vmx::HostTss::new(),
        cpus: [const { vmx::Cpu::new() }; 5],
        epts: [const { Ept::new() }; 5],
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
        let bar = platform::aperture()?;
        let hw = vmx::Hardware::enable(&mut self.vmxon, &mut self.tss, &crate::cpu::GDT)?;
        let mut dma_size = 0;
        for (i, role) in ROLES.into_iter().enumerate() {
            let size = self.epts[i].init(&RAM[i], role, IMAGES[i])?;
            if role == Role::Linux {
                for word in 0..2 {
                    RAM[i].write(
                        super::memory::LINUX_RANDOM + 8 * word,
                        &crate::cpu::random_word()?.to_ne_bytes(),
                    );
                }
            }
            if role == Role::Nic {
                dma_size = size;
            }
            EPTS[i].store(
                self.epts[i].pointer(),
                core::sync::atomic::Ordering::Release,
            );
            if !crate::smp::enabled() || role == Role::Nic {
                self.cpus[i].init(&hw, self.epts[i].pointer(), RAM[i].start(role))?;
            }
        }
        self.domain.install(
            platform::remapping_registers()?,
            platform::NIC.load(Relaxed) as u16,
            &RAM[2],
            dma_size,
        )?;
        if crate::smp::enabled() {
            crate::smp::launch(1)?;
            crate::smp::launch(2)?;
            crate::smp::launch(3)?;
            crate::smp::launch(4)?;
        }
        platform::command(true);
        let mut device = nic::Device::open(bar)?;
        loop {
            for (i, role) in ROLES.into_iter().enumerate() {
                if crate::smp::enabled() && role != Role::Nic {
                    continue;
                }
                let cpu = &mut self.cpus[i];
                if !cpu.alive {
                    continue;
                }
                step(cpu, role, Some(&mut device))?;
            }
        }
    }
}

fn step(cpu: &mut vmx::Cpu, role: Role, device: Option<&mut nic::Device>) -> Option<()> {
    let ram = &RAM[4];
    if role == Role::Linux {
        // Only the active thread can own a request on the shared IPC endpoint.
        // A poll between queries may yield the vCPU to another Linux thread.
        let syscall = cpu.threads.syscall();
        if syscall.ipc_pending() {
            syscall.ready(ram, &mut cpu.regs.gpr[0]);
        }
        if syscall.ipc_pending() {
            return Some(());
        }
        cpu.select()?;
        if let Some((nr, rip)) = cpu.threads.retry.take() {
            if cpu.regs.gpr[0] == (-11i64) as u64 {
                cpu.regs.gpr[0] = nr;
                vmx::resume_syscall(rip)?;
            }
        }
        if !cpu.threads.schedule(&mut cpu.regs)?
            || !cpu.threads.syscall().ready(ram, &mut cpu.regs.gpr[0])
        {
            return Some(());
        }
    }
    let (reason, ring3) = cpu.run()?;
    if role == Role::Linux
        && ring3
        && reason == 0
        && vmx::read(fields::EXIT_INTERRUPTION_INFO)? == 0x8000_0306
    {
        let rip = usize::try_from(vmx::read(fields::GUEST_RIP)?).ok()?;
        if ram.is_syscall(rip) {
            let next = rip.checked_add(2)? as u64;
            cpu.regs.gpr[2] = next; // RCX and R11 are clobbered by Linux SYSCALL.
            cpu.regs.gpr[10] = vmx::read(fields::GUEST_RFLAGS)?;
            vmx::resume_syscall(next)?;
            let nr = cpu.regs.gpr[0];
            let arg = cpu.regs.gpr[5];
            if let Some(result) = cpu.threads.call(ram, &mut cpu.regs) {
                cpu.regs.gpr[0] = result;
            } else {
                cpu.alive = cpu.threads.syscall().call(ram, &mut cpu.regs.gpr)?;
                if matches!(nr, 0 | 43 | 45 | 288) {
                    cpu.threads.retry = Some((nr, rip as u64));
                }
            }
            if option_env!("LINUX_DIAGNOSTIC") == Some("1") {
                let report = channel::TEST_REPORT;
                let trace = report + 96 + cpu.threads.diagnostic_slot() * 16;
                RAM[1].write(trace, &nr.to_le_bytes());
                RAM[1].write(trace + 8, &cpu.regs.gpr[0].to_le_bytes());
                if cpu.regs.gpr[0] == (-38i64) as u64 {
                    let mut seen = [0];
                    RAM[1].read(report, &mut seen);
                    if seen == [0] {
                        RAM[1].write(report + 1, &(nr as u32).to_le_bytes());
                        RAM[1].write(report + 5, &(-38i32).to_le_bytes());
                        RAM[1].write(report, &[1]);
                    }
                }
                if !cpu.alive {
                    RAM[1].write(report + 10, &(arg as u32).to_le_bytes());
                    RAM[1].write(report + 9, &[1]);
                }
            }
            return Some(());
        }
    }
    const CPUID_EXIT: u64 = 10;
    if ring3 && reason == CPUID_EXIT && role == Role::Linux {
        let [eax, ebx, ecx, edx] = super::linux::cpuid(cpu.regs.gpr[0] as u32);
        cpu.regs.gpr[..4].copy_from_slice(&[eax, ebx, ecx, edx].map(u64::from));
        return vmx::advance();
    }
    if ring3 && reason == CPUID_EXIT && role == Role::Nic && cpu.regs.gpr[0] as u32 == nic_abi::LEAF
    {
        if let Some(result) = device.and_then(|d| d.call(cpu.regs.gpr[2] as u32)) {
            cpu.regs.gpr[0] = u64::from(result as u32);
            cpu.regs.gpr[1] = 0;
            cpu.regs.gpr[2] = 0;
            cpu.regs.gpr[3] = result >> 32;
            return vmx::advance();
        }
    }
    if ring3 && matches!(reason, interrupt::EXCEPTION_OR_NMI | interrupt::EXTERNAL) {
        match interrupt::decode(reason, vmx::read(fields::EXIT_INTERRUPTION_INFO)?) {
            Some(interrupt::Interrupt::Nmi) => return Some(()),
            Some(interrupt::Interrupt::External(vector))
                if crate::smp::finish_interrupt(vector).is_some() =>
            {
                return Some(())
            }
            _ => {}
        }
    }
    if reason != 52 || !ring3 {
        if option_env!("LINUX_DIAGNOSTIC") == Some("1") && role == Role::Linux {
            let rsp = vmx::read(fields::GUEST_RSP)?;
            for (i, value) in [
                vmx::read(fields::EXIT_QUALIFICATION)?,
                rsp,
                cpu.regs.gpr[5],
                cpu.regs.gpr[4],
                cpu.regs.gpr[3],
                cpu.regs.gpr[2],
            ]
            .into_iter()
            .enumerate()
            {
                RAM[1].write(channel::TEST_REPORT + 32 + 8 * i, &value.to_le_bytes());
            }
            if ram.user_range(rsp as usize, 16, false) {
                let mut stack = [0; 16];
                ram.read(rsp as usize, &mut stack);
                RAM[1].write(channel::TEST_REPORT + 80, &stack);
            }
            RAM[1].write(channel::TEST_REPORT + 14, &(reason as u16).to_le_bytes());
            RAM[1].write(
                channel::TEST_REPORT + 16,
                &vmx::read(fields::GUEST_RIP)?.to_le_bytes(),
            );
            RAM[1].write(
                channel::TEST_REPORT + 24,
                &vmx::read(fields::EXIT_INTERRUPTION_INFO)?.to_le_bytes(),
            );
        }
        // A privilege failure or unsupported exit retires only this guest.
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
    let i = [1, 0, 3, 4][index - 1]; // APs run the kernel, UDP app, native HTTP task, and Linux process.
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
                RAM[i].start(ROLES[i]),
            )
            .is_some()
        {
            crate::smp::ready(index);
            while cpu.alive && step(&mut cpu, ROLES[i], None).is_some() {}
        }
    }
    crate::cpu::halt(&(&vmxon, &tss, &cpu, &gdt))
}
