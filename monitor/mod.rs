mod abi;
mod channel;
mod fields;
use fields::*;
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
static mut MONITOR: Monitor = Monitor {
    vmxon: Table::empty(),
    tss: vmx::HostTss::new(),
    cpus: [const { vmx::Cpu::new() }; 3],
    epts: [const { Ept::new() }; 3],
    domain: vtd::Domain::new(),
    channels: Channels::new(),
    scratch: [0; abi::MAX_FRAME],
};
pub fn run() -> ! {
    // Single boot CPU, one entry after ExitBootServices. Static backing storage
    // stays pinned for as long as VMX and DMA translation use its addresses.
    let monitor = unsafe { &mut *(&raw mut MONITOR) };
    if let Err(code) = monitor.start() {
        crate::display::report(code);
    }
    platform::command(false);
    crate::cpu::halt()
}
impl Monitor {
    fn start(&mut self) -> Result<(), u32> {
        platform::command(false);
        let hw = vmx::Hardware::enable(&mut self.vmxon, &mut self.tss, &crate::cpu::GDT)
            .ok_or(0x100u32)?;
        let mut dma_size = 0;
        for (i, role) in ROLES.into_iter().enumerate() {
            let bar = (role == Role::Nic).then(|| platform::BAR.load(Relaxed));
            let size = self.epts[i]
                .init(&RAM[i], role, IMAGES[i], bar)
                .ok_or(0x200 + i as u32)?;
            if role == Role::Nic {
                dma_size = size;
            }
            self.cpus[i]
                .init(&hw, self.epts[i].pointer(), role)
                .ok_or(0x300 + i as u32)?;
        }
        self.domain
            .install(
                platform::DRHD.load(Relaxed),
                platform::NIC.load(Relaxed) as u16,
                &RAM[2],
                dma_size,
            )
            .ok_or(0x400u32)?;
        platform::command(true);
        crate::display::report(0x600d0000);
        loop {
            for (i, role) in ROLES.into_iter().enumerate() {
                let cpu = &mut self.cpus[i];
                if !cpu.alive {
                    continue;
                }
                let reason = cpu.run().ok_or_else(|| {
                    0x50000000
                        | (i as u32) << 16
                        | vmx::read(INSTRUCTION_ERROR).unwrap_or(0xffff) as u32
                })?;
                if reason == 52 {
                    continue;
                } // VMX preemption timer
                if reason != 10 || cpu.regs.gpr[0] as u32 != abi::LEAF {
                    cpu.alive = false;
                    crate::display::report(0xe0000000 | ((i as u32) << 20) | reason as u32);
                    crate::display::report(vmx::read(GUEST_RIP).unwrap_or(0) as u32);
                    crate::display::report(vmx::read(EXIT_INTERRUPT_INFO).unwrap_or(0) as u32);
                    crate::display::report(vmx::read(GUEST_PHYSICAL_ADDRESS).unwrap_or(0) as u32);
                    if role == Role::Nic {
                        platform::command(false);
                    }
                    continue;
                }
                let endpoint = cpu.regs.gpr[3] as u32;
                let result = match cpu.regs.gpr[2] as u32 {
                    abi::SEND => {
                        let size = cpu.regs.gpr[4] as usize;
                        if let Some(out) = self.scratch.get_mut(..size) {
                            RAM[i].read(TRANSFER, out);
                            u64::from(self.channels.send(role, endpoint, out))
                        } else {
                            0
                        }
                    }
                    abi::RECEIVE => {
                        let size = self.channels.receive(role, endpoint, &mut self.scratch);
                        RAM[i].write(TRANSFER, &self.scratch[..size]);
                        size as u64
                    }
                    abi::STOP => {
                        cpu.alive = false;
                        if role == Role::Nic {
                            platform::command(false);
                        }
                        0
                    }
                    _ => 0,
                };
                cpu.regs.gpr[0] = result;
                cpu.advance().ok_or(0x510u32)?;
            }
        }
    }
}
