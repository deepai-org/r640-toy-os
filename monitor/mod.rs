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
static RAM: [Ram; 3] = [const { Ram::new() }; 3];
struct Monitor {
    vmxon: Table,
    tss: vmx::HostTss,
    cpus: [vmx::Cpu; 3],
    epts: [Ept; 3],
    domain: vtd::Domain,
    channels: Channels,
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
        channels: Channels::new(),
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
            if role == Role::Nic {
                dma_size = size;
            }
            self.cpus[i].init(&hw, self.epts[i].pointer(), role)?;
        }
        self.domain.install(
            platform::DRHD.load(Relaxed),
            platform::NIC.load(Relaxed) as u16,
            platform::FUNCTIONS.load(Relaxed),
            &RAM[2],
            dma_size,
        )?;
        platform::command(true);
        loop {
            for (i, role) in ROLES.into_iter().enumerate() {
                let cpu = &mut self.cpus[i];
                if !cpu.alive {
                    continue;
                }
                let reason = cpu.run(role)?;
                if reason == 52 {
                    continue;
                } // VMX preemption timer
                let operation = cpu.regs.gpr[0] as u32;
                if reason != 10 || !matches!(operation, abi::SEND | abi::RECEIVE) {
                    cpu.alive = false;
                    if role == Role::Nic {
                        platform::command(false);
                    }
                    continue;
                }
                let argument = cpu.regs.gpr[2] as u32;
                let endpoint = argument & 1;
                let result = if operation == abi::SEND {
                    let size = (argument >> 1) as usize;
                    if let Some(out) = self.scratch.get_mut(..size) {
                        RAM[i].read(TRANSFER, out);
                        u64::from(self.channels.send(role, endpoint, out))
                    } else {
                        0
                    }
                } else {
                    let size = self.channels.receive(role, endpoint, &mut self.scratch);
                    RAM[i].write(TRANSFER, &self.scratch[..size]);
                    size as u64
                };
                cpu.regs.gpr[0] = result;
                cpu.advance()?;
            }
        }
    }
}
