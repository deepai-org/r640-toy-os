mod abi;
mod acpi;
mod channel;
mod fields;
mod memory;
pub mod platform;
mod vmx;
mod vtd;

use channel::{Channels, Role};
use core::sync::atomic::Ordering::Relaxed;
use memory::{Ept, Ram, Table, TRANSFER};
const ROLES: [Role; 3] = [Role::App, Role::Kernel, Role::Nic];
const IMAGES: [&[u8]; 3] = [
    include_bytes!(concat!(env!("GUEST_DIR"), "/app.elf")),
    include_bytes!(concat!(env!("GUEST_DIR"), "/kernel.elf")),
    include_bytes!(concat!(env!("GUEST_DIR"), "/driver.elf")),
];
// The benchmark's compact messages use EAX=0 for an empty slot. Only the
// kernel/application pair participates, and each direction has one writer.
static WORDS: [core::sync::atomic::AtomicU32; 2] =
    [const { core::sync::atomic::AtomicU32::new(0) }; 2];
static CHANNELS: Channels = Channels::new();
static EPTS: [core::sync::atomic::AtomicU64; 3] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 3];
static OBSERVED: [core::sync::atomic::AtomicU32; 3] =
    [const { core::sync::atomic::AtomicU32::new(u32::MAX) }; 3];
static RAM: [Ram; 3] = [const { Ram::new() }; 3];
struct Monitor {
    vmxon: Table,
    tss: vmx::HostTss,
    cpus: [vmx::Cpu; 3],
    epts: [Ept; 3],
    domain: vtd::Domain,
    scratch: [u8; abi::MAX_FRAME],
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
        scratch: [0; abi::MAX_FRAME],
    };
    monitor.start();
    platform::command(false);
    // Hardware can still hold addresses into this frame after a failed start.
    crate::cpu::halt(&monitor)
}
impl Monitor {
    fn start(&mut self) -> Option<()> {
        platform::command(false);
        let bars = platform::apertures()?;
        let hw = vmx::Hardware::enable(&mut self.vmxon, &mut self.tss, &crate::cpu::GDT)?;
        let mut dma_size = 0;
        for (i, role) in ROLES.into_iter().enumerate() {
            let bar = (role == Role::Nic).then_some(&bars);
            let size = self.epts[i].init(&RAM[i], role, IMAGES[i], bar)?;
            if option_env!("IPC_BENCH") == Some("1") {
                self.epts[i].bench_words(role, &RAM);
            }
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
                step(cpu, i, role, &mut self.scratch)?;
            }
        }
    }
}

fn step(cpu: &mut vmx::Cpu, i: usize, role: Role, scratch: &mut [u8]) -> Option<()> {
    let reason = cpu.run()?;
    if reason == 52 {
        return Some(());
    } // VMX preemption timer
    if option_env!("IPC_BENCH") == Some("1")
        && reason == 10
        && role == Role::Kernel
        && cpu.regs.gpr[0] as u32 == abi::PLACEMENT
    {
        cpu.regs.gpr[0] = u64::from(
            OBSERVED
                .get(cpu.regs.gpr[2] as usize)
                .map(|id| id.load(Relaxed))
                .unwrap_or(u32::MAX),
        );
        return cpu.advance();
    }
    if option_env!("IPC_BENCH") == Some("1") && OBSERVED[i].load(Relaxed) == u32::MAX {
        OBSERVED[i].store(core::arch::x86_64::__cpuid_count(0xb, 0).edx, Relaxed);
    }
    let operation = cpu.regs.gpr[0] as u32;
    if option_env!("IPC_BENCH") == Some("1")
        && reason == 10
        && role != Role::Nic
        && matches!(operation, abi::WORD_SEND | abi::WORD_RECEIVE)
    {
        use core::sync::atomic::Ordering::{Acquire, Release};
        let writer = usize::from(role == Role::Kernel);
        let value = cpu.regs.gpr[2] as u32;
        cpu.regs.gpr[0] = if operation == abi::WORD_SEND {
            u64::from(
                value != 0
                    && WORDS[writer]
                        .compare_exchange(0, value, Release, Relaxed)
                        .is_ok(),
            )
        } else {
            u64::from(WORDS[1 - writer].swap(0, Acquire))
        };
        cpu.advance()?;
        return Some(());
    }
    if reason != 10 || !matches!(operation, abi::SEND | abi::RECEIVE) {
        cpu.alive = false;
        if role == Role::Nic {
            platform::command(false);
        }
        return Some(());
    }
    let argument = cpu.regs.gpr[2] as u32;
    let endpoint = argument & 1;
    let result = if operation == abi::SEND {
        let size = (argument >> 1) as usize;
        if let Some(out) = scratch.get_mut(..size) {
            RAM[i].read(TRANSFER, out);
            u64::from(CHANNELS.send(role, endpoint, out))
        } else {
            0
        }
    } else {
        let size = CHANNELS.receive(role, endpoint, scratch);
        RAM[i].write(TRANSFER, &scratch[..size]);
        size as u64
    };
    cpu.regs.gpr[0] = result;
    cpu.advance()?;
    Some(())
}
pub fn ap(index: usize) -> ! {
    let i = 2 - index;
    let gdt = crate::cpu::GDT_START.map(core::sync::atomic::AtomicU64::new);
    crate::cpu::load_gdt(&gdt);
    let mut vmxon = Table::empty();
    let mut tss = vmx::HostTss::new();
    let mut cpu = vmx::Cpu::new();
    let mut scratch = [0; abi::MAX_FRAME];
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
            while cpu.alive && step(&mut cpu, i, ROLES[i], &mut scratch).is_some() {}
        }
    }
    crate::cpu::halt(&(&vmxon, &tss, &cpu, &gdt))
}
