#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-2.0-only
use super::{channel, fields, interrupt, memory, nic, nic_abi, platform, vmx, vtd};
use super::capability::{Right, Space};
use channel::{Role, SQL_RECOVERY_TEST};
use core::sync::atomic::Ordering::Relaxed;
use memory::{Ept, Ram, Table};
const SSH: bool = matches!(env!("LINUX_EXECUTABLE").as_bytes(), b"dropbearmulti");
const ROLES: [Role; 5] = [
    if SQL_RECOVERY_TEST { Role::SqlRecovery } else { Role::App },
    Role::Kernel,
    Role::Nic,
    if SSH { Role::Shell } else if SQL_RECOVERY_TEST { Role::SqlWriter } else { Role::Web },
    Role::Linux,
];
const IMAGES: [&[u8]; 5] = [
    if SQL_RECOVERY_TEST { include_bytes!(env!("LINUX_HTTPD")) } else { include_bytes!(concat!(env!("GUEST_DIR"), "/app.elf")) },
    include_bytes!(concat!(env!("GUEST_DIR"), "/kernel.elf")),
    include_bytes!(concat!(env!("GUEST_DIR"), "/driver.elf")),
    if SSH {
        include_bytes!(env!("SHELL_ELF"))
    } else if SQL_RECOVERY_TEST { include_bytes!(env!("LINUX_HTTPD")) } else {
        include_bytes!(concat!(env!("GUEST_DIR"), "/web.elf"))
    },
    include_bytes!(env!("LINUX_HTTPD")),
];
const LINUX_ID: usize = 4;
const VCPUS: usize = LINUX_ID + channel::THREAD_SLOTS;
static LIVE_THREADS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(1);
static THREADS: super::lock::Lock<super::threads::Threads> = super::lock::Lock::new(
    super::threads::Threads::with_endpoint(0, if SQL_RECOVERY_TEST { 1 } else { channel::THREAD_SLOTS - SSH as usize }),
);
static SHELL_THREADS: super::lock::Lock<super::threads::Threads> = super::lock::Lock::new(
    super::threads::Threads::with_endpoint(channel::THREAD_SLOTS - 1, 1),
);
static RECOVERY_THREADS: super::lock::Lock<super::threads::Threads> = super::lock::Lock::new(
    super::threads::Threads::with_endpoint(2, 1),
);
// The initializer, interrupted writer and recovery reader each own a new
// process image. Only the kernel guest and its RAM filesystem survive.
static SQL_STAGE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
static TRANSLATIONS: [super::rendezvous::Rendezvous; 5] = [const { super::rendezvous::Rendezvous::new() }; 5];
static LINUX_PAGES: super::memory::LinuxPages = super::memory::LinuxPages::new();
static SHELL_PAGES: [super::memory::LinuxPages; (SSH || SQL_RECOVERY_TEST) as usize] =
    [const { super::memory::LinuxPages::new() }; (SSH || SQL_RECOVERY_TEST) as usize];
static RECOVERY_PAGES: [super::memory::LinuxPages; SQL_RECOVERY_TEST as usize] = [const { super::memory::LinuxPages::new() }; SQL_RECOVERY_TEST as usize];
static RAM: [Ram; 5] = [
    if SQL_RECOVERY_TEST { Ram::with_linux_pages(&RECOVERY_PAGES[0]) } else { Ram::new() },
    Ram::new(),
    Ram::new(),
    if SSH || SQL_RECOVERY_TEST {
        Ram::with_linux_pages(&SHELL_PAGES[0])
    } else {
        Ram::new()
    },
    Ram::with_linux_pages(&LINUX_PAGES),
];
// VM memory and device ownership are initialized before a core enters this loop.
use super::runqueue::Doorbells;
const BELL_BANKS: usize = (VCPUS + 1).div_ceil(super::runqueue::BELL_BANK_SLOTS);
static BELLS: Doorbells<BELL_BANKS> = Doorbells::new();
static CLOCK_SLOTS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static TIMED_FUTEXES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static FUTEX_SLEEPERS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
fn socket_vcpu(slot: usize) -> usize {
    if slot == channel::THREAD_SLOTS - 1 && (SSH || SQL_RECOVERY_TEST) { 3 }
    else if SQL_RECOVERY_TEST && slot == 2 { 0 }
    else { LINUX_ID + slot }
}

const DIAGNOSTIC: bool = matches!(option_env!("LINUX_DIAGNOSTIC"), Some(v) if matches!(v.as_bytes(), b"1"));
use core::sync::atomic::AtomicU64;
const CHECK_TABLES: bool = matches!(option_env!("CHECK_GUEST_TABLES"), Some(v) if matches!(v.as_bytes(), b"1"));
const _: () = assert!(!CHECK_TABLES || DIAGNOSTIC);
static EPTS: [super::lock::Lock<Ept>; 5] = [const { super::lock::Lock::new(Ept::new()) }; 5];
fn check_tables(index: usize) {
    if CHECK_TABLES {
        EPTS[index].wait(|ept| ept.check_isolation(&RAM[index], ROLES[index]));
        TABLE_CHECKS.fetch_add(1, Relaxed);
    }
}
fn change_grant(vm: usize, index: usize, writable: Option<bool>) -> Option<()> {
    let _closed = TRANSLATIONS.get(vm)?.stop(crate::smp::kick);
    EPTS.get(vm)?.wait(|ept| ept.set_grant(&RAM[vm], index, writable))?;
    check_tables(vm);
    Some(())
}
static TABLE_CHECKS: AtomicU64 = AtomicU64::new(0);
static PARKS: AtomicU64 = AtomicU64::new(0);
static REPLY_BELLS: AtomicU64 = AtomicU64::new(0);
static IDLE_RETURNS: AtomicU64 = AtomicU64::new(0);
static INVALIDATIONS: AtomicU64 = AtomicU64::new(0);

fn wake_finished_futex(group: &super::threads::Threads, id: usize) {
    if FUTEX_SLEEPERS.load(Relaxed) & (1 << id) != 0 && !group.futex_waiting(id.saturating_sub(LINUX_ID)) {
        FUTEX_SLEEPERS.fetch_and(!(1 << id), Relaxed);
        TIMED_FUTEXES.fetch_and(!(1 << id), Relaxed);
        BELLS.ring(id);
    }
}

fn service_timers(ms: u64) {
    if DIAGNOSTIC {
        for (i, count) in [&memory::JIT_PUBLISH, &memory::JIT_REOPEN, &TABLE_CHECKS].into_iter().enumerate() {
            RAM[1].write(channel::TEST_REPORT + channel::REPORT_JIT + 8 * i, &count.load(Relaxed).to_le_bytes());
        }
        for (i, count) in [&PARKS, &REPLY_BELLS, &IDLE_RETURNS, &INVALIDATIONS].into_iter().enumerate() {
            RAM[1].write(channel::TEST_REPORT + channel::REPORT_SCHEDULER + 8 * i, &count.load(Relaxed).to_le_bytes());
        }
    }
    let clocks = CLOCK_SLOTS.load(core::sync::atomic::Ordering::Acquire);
    for slot in 0..channel::THREAD_SLOTS {
        if clocks & (1 << slot) != 0 {
            if let Some(endpoint) = memory::socket_endpoint(slot) {
                endpoint.own.monotonic_ms.fetch_max(ms, Relaxed);
            }
        }
    }
    let sleepers = TIMED_FUTEXES.load(core::sync::atomic::Ordering::Acquire);
    for id in 0..VCPUS {
        if sleepers & (1 << id) == 0 { continue; }
        let group = if id >= LINUX_ID { &THREADS } else if id == 0 { &RECOVERY_THREADS } else { &SHELL_THREADS };
        group.with(|group| wake_finished_futex(group, id));
    }
    // Also release idle pool cores to reconsider affinity and queue transfers.
    BELLS.tick();
}

const CAP_SLOTS: usize = channel::SOCKET_BELL_BASE as usize + channel::THREAD_SLOTS;
static CAPS: [super::lock::Lock<Space<CAP_SLOTS>>; 5] =
    [const { super::lock::Lock::new(Space::new()) }; 5];

// The monitor binds the physical device right during hardware setup.
fn install_boot_caps() -> Option<()> {
    for (id, role) in ROLES.iter().enumerate() {
        if *role == Role::Nic {
            CAPS[id].wait(|space| space.install(0, Right::Device))?;
        }
    }
    Some(())
}
// A queue bank is a VM namespace. The current images retain their original
// external vCPU numbers for the guest ABI and hardware diagnostics.
static RUN_QUEUE: super::runqueue::RunQueue<6> =
    super::runqueue::RunQueue::new([1, 1, 1, 1, (1 << channel::THREAD_SLOTS) - 1, 1]);
const MANAGER_BANK: usize = 5;
const MANAGER_VCPU: usize = VCPUS;
fn eligible_banks(mask: usize, manager_ready: bool) -> [usize; 6] {
    core::array::from_fn(|vm| match vm {
        MANAGER_BANK => usize::from(manager_ready),
        LINUX_ID => mask >> vm,
        _ => (mask >> vm) & 1,
    })
}

fn run_core(
    hw: &vmx::Hardware,
    core: usize,
    eligible: usize,
    mut run: impl FnMut(usize, &mut Option<Role>) -> Option<bool>,
) -> Option<()> {
    let mut cursor = 0;
    let mut previous = None;
    let sleeper = (core != 0).then(crate::cpu::MonitorSupported::detect).flatten();
    let mut last_tick = 0;
    loop {
        let before = BELLS.epoch.load(core::sync::atomic::Ordering::Acquire);
        if core == 0 {
            if let Some((seconds, nanos)) = crate::ticks::clock(1) {
                let ms = seconds * 1000 + nanos / 1_000_000;
                if ms != last_tick { last_tick = ms; service_timers(ms); }
            }
        }
        let live = ((1 << LINUX_ID) - 1)
            | (LIVE_THREADS.load(core::sync::atomic::Ordering::Acquire) << LINUX_ID);
        let live = ADMISSION.iter().enumerate().fold(live, |mask, (slot, state)|
            if state.runnable() { mask } else { mask & !(1 << slot) });
        let sleeping = (0..BELL_BANKS).fold(0usize, |mask, bank|
            mask | ((BELLS.sleeping(bank) as usize) << (bank * super::runqueue::BELL_BANK_SLOTS)));
        // The diagnostic recovery fixture deliberately withholds the writer's
        // reply. Its crash notification must reach the parked writer too.
        let sleeping = if SQL_RECOVERY_TEST && memory::socket_endpoint(3)?.peer.injected_crash.load(core::sync::atomic::Ordering::Acquire) == 1 {
            sleeping & !(1 << 3)
        } else { sleeping };
        let staged = if SQL_RECOVERY_TEST {
            match SQL_STAGE.load(core::sync::atomic::Ordering::Acquire) {
                0 => !(1 | 1 << 3),
                1 if channel::SQL_CONTENTION && memory::socket_endpoint(3)?.peer.injected_crash.load(core::sync::atomic::Ordering::Acquire) == 2 => usize::MAX,
                1 => !1,
                _ => usize::MAX,
            }
        } else { usize::MAX };
        if let Some(turn) = RUN_QUEUE.claim(eligible_banks(eligible & live & staged & !sleeping, core == 0 && sleeping & (1 << MANAGER_VCPU) == 0), cursor) {
            let banked = turn.id();
            cursor = banked + 1;
            let vm = banked / usize::BITS as usize;
            if vm == MANAGER_BANK {
                if MANAGER.wait(|manager| manager.step(hw, previous != Some(Role::Manager))).is_some() {
                    turn.yield_now();
                }
                previous = Some(Role::Manager);
                continue;
            }
            let id = vm + banked % usize::BITS as usize;
            match run(id, &mut previous) {
                Some(true) => turn.yield_now(),
                retired => {
                    ADMISSION[id].retire();
                    REMAINING[vm].fetch_sub(1, core::sync::atomic::Ordering::AcqRel);
                    BELLS.ring(MANAGER_VCPU);
                    let role = ROLES[id.min(LINUX_ID)];
                    if role == Role::Shell {
                        // The single shell vCPU owns the stream writer. Dropping
                        // its final queue claim must publish EOF on every path.
                        memory::socket_endpoint(channel::THREAD_SLOTS - 1)?
                            .own.writer_closed.store(1, core::sync::atomic::Ordering::Release);
                    }
                    if retired.is_none() {
                        // Keep failed VMCS storage pinned and re-establish the domain.
                        previous = None;
                        if role == Role::Nic {
                            platform::command(false);
                        }
                    }
                }
            }
        } else if let Some(sleeper) = &sleeper {
            if sleeper.wait_for_store(&BELLS.epoch, before) && DIAGNOSTIC {
                IDLE_RETURNS.fetch_add(1, Relaxed);
            }
        } else {
            core::hint::spin_loop();
        }
    }
}
static ADMISSION: [super::allocation::Admission; VCPUS] =
    [const { super::allocation::Admission::new() }; VCPUS];
static CPUS: [super::lock::Lock<vmx::Cpu>; VCPUS] =
    [const { super::lock::Lock::new(vmx::Cpu::new()) }; VCPUS];
// Bit N permits execution on logical monitor core N. The NIC is served
// by a core-local MMIO handle on the boot core.
fn affinity(id: usize) -> usize {
    PLACEMENT[id.min(LINUX_ID)].load(core::sync::atomic::Ordering::Acquire) as usize
}
fn serve_core(core: usize, hw: &vmx::Hardware, mut device: Option<&mut nic::Device>) -> Option<()> {
    // One generation per EPT on this logical processor. The cache stays
    // on the core when a pooled VMCS moves to another processor.
    let mut ept_seen = [u64::MAX; ROLES.len()];
    let eligible = (0..VCPUS)
        .filter(|&id| affinity(id) & (1 << core) != 0)
        .fold(0, |mask, id| mask | (1 << id));
    run_core(hw, core, eligible, |id, previous| {
        CPUS[id].with(|cpu| {
            // A queue claim grants execution time. The storage lock independently
            // protects the VMCS and its registers from concurrent mutable access.
            if !cpu.alive {
                return Some(false);
            }
            let migrates = affinity(id).count_ones() > 1;
            if migrates || cpu.needs_attach {
                cpu.attach(hw)?;
                cpu.needs_attach = false;
            }
            cpu.set_quantum(QUANTA[id.min(LINUX_ID)].load(core::sync::atomic::Ordering::Acquire));
            let result = step(cpu, id, device.as_deref_mut(), previous, core, &mut ept_seen[id.min(LINUX_ID)]);
            if migrates {
                cpu.detach()?;
            }
            result?;
            Some(cpu.alive)
        })?
    })
}
static ACTIVE_VCPUS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
use super::allocation::Allocation;

static PLACEMENT: [core::sync::atomic::AtomicU32; 5] =
    [const { core::sync::atomic::AtomicU32::new(0) }; 5];

// The first VM owns scheduling authority. All backing remains pinned even
// when an entry or VMCLEAR fails and the boot processor stops.
static REMAINING: [core::sync::atomic::AtomicU32; 5] =
    [const { core::sync::atomic::AtomicU32::new(0) }; 5];
static QUANTA: [core::sync::atomic::AtomicU32; 5] =
    [const { core::sync::atomic::AtomicU32::new(0) }; 5];
struct Manager { cpu: vmx::Cpu, ept: Ept, authority: Space<{ super::manager_abi::PAGE_BASE as usize + ROLES.len() * super::manager_abi::PAGE_SLOTS }> }
static MANAGER: super::lock::Lock<Manager> =
    super::lock::Lock::new(Manager { cpu: vmx::Cpu::new(), ept: Ept::new(), authority: Space::new() });
static MANAGER_RAM: Ram = Ram::new();
impl Manager {
    fn configure(&mut self, hw: &vmx::Hardware, capacities: [usize; 5]) -> Option<Allocation<5>> {
        use super::manager_abi::*;
        self.authority.install(WAIT_SLOT as usize, Right::Wait)?;
        for (vm, vcpus) in capacities.into_iter().enumerate() {
            let cores = if CAPS[vm].wait(|s| s.get(0)) == Some(Right::Device) { 1 }
                else { u32::MAX >> (32 - super::CORES) };
            for index in 0..PAGE_SLOTS {
                self.authority.install(PAGE_BASE as usize + vm * PAGE_SLOTS + index, Right::Page { vm, index })?;
            }
            self.authority.install(NAMESPACE_BASE as usize + vm, Right::Namespace(vm))?;
            self.authority.install(vm, Right::Schedule { vm, vcpus, cores })?;
        }
        for id in 0..ROLES.len() {
            self.authority.install(SIGNAL_BASE as usize + id, Right::Signal(id))?;
        }
        let mut allocation = Allocation::new();
        let mut sealed = false;
        self.ept.init(&MANAGER_RAM, Role::Manager, include_bytes!(concat!(env!("GUEST_DIR"), "/manager.elf")))?;
        if CHECK_TABLES { self.ept.check_isolation(&MANAGER_RAM, Role::Manager); }
        self.cpu.init(hw, self.ept.pointer(), 0x1000, vmx::Entry::User(MANAGER_RAM.start(Role::Manager)), 64000)?;
        loop {
            match self.cpu.run(false)? {
                (52, true) => continue,
                (10, true) => (),
                _ => return None,
            }
            let op = self.cpu.regs.gpr[0] as u32;
            if op == READY {
                if !sealed { return None; }
                vmx::advance()?;
                for (target, count) in REMAINING.iter().zip(allocation.counts) {
                    target.store(count as u32, core::sync::atomic::Ordering::Release);
                }
                for (target, value) in QUANTA.iter().zip(allocation.quanta) {
                    target.store(value, core::sync::atomic::Ordering::Release);
                }
                for (placement, mask) in PLACEMENT.iter().zip(allocation.masks) {
                    placement.store(mask, core::sync::atomic::Ordering::Release);
                }
                return Some(allocation);
            }
            let value = self.cpu.regs.gpr[2] as u32;
            let result = if matches!(op & !255, GRANT | REVOKE) {
                self.transfer(op, value)
            } else if !sealed && op == SEAL_ALLOCATION && allocation.ready() {
                let active = LINUX_ID + allocation.counts[LINUX_ID];
                let recipients = core::array::from_fn::<_, { channel::THREAD_SLOTS }, _>(socket_vcpu);
                let present = super::allocation::install_reply_sources(&mut self.authority, recipients, active)?;
                sealed = true;
                Some(present)
            } else if !sealed {
                allocation.request(&self.authority, op, value)
            } else { None }.unwrap_or(u32::MAX);
            self.cpu.regs.gpr[..4].copy_from_slice(&[u64::from(result), 0, 0, 0]);
            vmx::advance()?;
        }
    }
    fn transfer(&self, op: u32, operand: u32) -> Option<u32> {
        let t = super::capability::Transfer::resolve(&self.authority, u64::from(op & 255), operand)?;
        let caps = CAPS.get(t.vm)?;
        if op & !255 == super::manager_abi::REVOKE {
            let _closed = t.is_page().then(|| TRANSLATIONS[t.vm].stop(crate::smp::kick));
            caps.wait(|space| t.revoke(space, |index|
                EPTS[t.vm].wait(|ept| ept.set_grant(&RAM[t.vm], index, None))))?;
        } else {
            caps.wait(|space| t.grant(space))?;
        }
        Some(0)
    }
    // The manager stays on the boot core. Its VMCS remains active on that
    // core and run() selects it again after other vCPUs have used the CPU.
    fn step(&mut self, hw: &vmx::Hardware, changed: bool) -> Option<()> {
        use super::manager_abi::*;
        match self.cpu.run(changed)? {
            (52, true) => return Some(()),
            (10, true) => (),
            (reason, true) if matches!(reason, interrupt::EXCEPTION_OR_NMI | interrupt::EXTERNAL) => {
                return match interrupt::decode(reason, vmx::read(fields::EXIT_INTERRUPTION_INFO)?) {
                    Some(interrupt::Interrupt::Nmi) => Some(()),
                    Some(interrupt::Interrupt::External(vector)) => crate::smp::finish_interrupt(vector),
                    _ => None,
                };
            }
            _ => return None,
        }
        let op = self.cpu.regs.gpr[0] as u32;
        let value = self.cpu.regs.gpr[2] as u32;
        use super::allocation::RuntimeRequest;
        let result = match RuntimeRequest::decode(&self.authority, op, value) {
            Some(RuntimeRequest::Wait) => { BELLS.wait(MANAGER_VCPU); 0 }
            Some(RuntimeRequest::Page { vm, index, writable }) =>
                change_grant(vm, index, writable).map_or(u32::MAX, |()| 0),
            Some(RuntimeRequest::Create { vm, slot }) => {
                let id = vm.checked_add(slot)?;
                // The packed bootstrap layout has spare slots only in its last VM.
                if vm != LINUX_ID || id != ACTIVE_VCPUS.load(core::sync::atomic::Ordering::Acquire) {
                    u32::MAX
                } else {
                    let _closed = TRANSLATIONS[vm].stop(crate::smp::kick);
                    let pointer = EPTS[vm].wait(|ept| ept.pointer());
                    init_vcpu(hw, vm, id, pointer, QUANTA[vm].load(Relaxed), true)?;
                    self.cpu.select()?; // VMCS initialization selected the new vCPU.
                    self.authority.install(REPLY_BASE as usize + slot, Right::Reply { mailbox: slot, vcpu: id })?;
                    ADMISSION[id].provision()?;
                    ADMISSION[id].activate(false)?;
                    REMAINING[vm].fetch_add(1, core::sync::atomic::Ordering::AcqRel);
                    ACTIVE_VCPUS.store(id + 1, core::sync::atomic::Ordering::Release);
                    if DIAGNOSTIC { RAM[1].write(channel::TEST_REPORT + channel::REPORT_VCPUS + vm, &[(slot + 1) as u8]); }
                    0
                }
            }
            Some(RuntimeRequest::Activate { vm, slot, enabled }) => {
                let _closed = TRANSLATIONS.get(vm)?.stop(crate::smp::kick);
                let changed = ADMISSION.get(vm.checked_add(slot)?)?.activate(enabled);
                if changed.is_none() { u32::MAX }
                else if enabled && vm == LINUX_ID && THREADS.wait(|group| group.admit_slot(slot)).is_none() {
                    ADMISSION[vm + slot].activate(false)?;
                    u32::MAX
                } else { BELLS.tick(); 0 }
            }
            Some(RuntimeRequest::Count(vm)) =>
                REMAINING.get(vm)?.load(core::sync::atomic::Ordering::Acquire),
            Some(RuntimeRequest::Quantum { vm, ticks }) => {
                QUANTA.get(vm)?.store(ticks, core::sync::atomic::Ordering::Release);
                0
            }
            None if matches!(op & !255, GRANT | REVOKE) => self.transfer(op, value).unwrap_or(u32::MAX),
            None => u32::MAX,
        };
        if DIAGNOSTIC && result != u32::MAX {
            let offset = match op & !255 { WAIT => Some(5), REMAINING_COUNT => Some(6), SET_QUANTUM => Some(7), _ => None };
            if let Some(offset) = offset {
                RAM[1].write(channel::TEST_REPORT + channel::REPORT_VCPUS + offset, &[1]);
            }
        }
        self.cpu.regs.gpr[..4].copy_from_slice(&[u64::from(result), 0, 0, 0]);
        vmx::advance()
    }

}
fn init_vcpu(hw: &vmx::Hardware, i: usize, id: usize, pointer: u64, quantum: u32, runtime: bool) -> Option<()> {
    let role = ROLES[i];
    CPUS[id].with(|cpu| {
        cpu.init(
            hw,
            pointer,
            if role.linux_abi() && id != i { memory::shim_paging::PROCESS_ROOT as u64 } else { 0x1000 },
            if role.linux_abi() && id == i {
                let (rip, rsp) = RAM[i].start(role);
                vmx::Entry::Supervisor {
                    pc_sp: (memory::SHIM_ENTRY as u64, memory::SHIM_STACK_TOP as u64),
                    args: [rip, rsp],
                }
            } else { vmx::Entry::User(RAM[i].start(role)) },
            quantum,
        )?;
        cpu.generation = if id == LINUX_ID || role.linux_abi() && id < LINUX_ID {
            1
        } else {
            0
        };
        cpu.needs_attach = runtime && affinity(id) != 1;
        if affinity(id) != 1 {
            cpu.detach()?;
        }
        Some(())
    })?
}
struct Monitor {
    vmxon: Table,
    tss: vmx::HostTss,
    domain: vtd::Domain,
}
// Leave room in the former EFI map for page alignment and nested monitor calls.
pub const BOOT_STACK_BYTES: usize = 2 * core::mem::size_of::<Monitor>() + 64 * 1024;
const _: () = assert!(BOOT_STACK_BYTES <= core::mem::size_of::<crate::MemoryMap>());
pub fn run() -> ! {
    let mut monitor = Monitor {
        vmxon: Table::empty(),
        tss: vmx::HostTss::new(),
        domain: vtd::Domain::new(),
    };
    monitor.start();
    platform::command(false);
    // Hardware can still hold addresses into this frame after a failed start.
    crate::cpu::halt(&monitor)
}
impl Monitor {
    fn start(&mut self) -> Option<()> {
        install_boot_caps()?;
        platform::command(false);
        platform::isolate_port()?;
        let bar = platform::aperture()?;
        let hw = vmx::Hardware::enable(&mut self.vmxon, &mut self.tss, &crate::cpu::GDT)?;
        // These images still reserve disjoint legacy socket mailboxes. Limit
        // the initial CPU grants to the backing each image actually owns.
        let limit = if SQL_RECOVERY_TEST { 1 } else { channel::THREAD_SLOTS - SSH as usize };
        let allocation = MANAGER.wait(|manager| manager.configure(&hw, [1, 1, 1, 1, limit]))?;
        let linux_count = allocation.counts[LINUX_ID];
        THREADS.wait(|threads| threads.limit_before_start(linux_count))?;
        ACTIVE_VCPUS.store(LINUX_ID + linux_count, core::sync::atomic::Ordering::Release);
        let mut dma_size = 0;
        for (i, role) in ROLES.into_iter().enumerate() {
            let initialize = |ept: &mut Ept| Some((ept.init(&RAM[i], role, IMAGES[i])?, ept.pointer()));
            let (size, pointer) = EPTS[i].wait(initialize)?;
            check_tables(i);
            if role.linux_abi() {
                for word in 0..2 {
                    RAM[i].write(
                        memory::BOOT_INFO + core::mem::offset_of!(memory::boot::Boot, entropy) + 8 * word,
                        &crate::cpu::random_word()?.to_ne_bytes(),
                    );
                }
            }
            if role == Role::Nic {
                dma_size = size;
            }
            for id in i..i + allocation.counts[i] {
                init_vcpu(&hw, i, id, pointer, allocation.quanta[i], false)?;
                ADMISSION[id].provision()?;
                if id == i && allocation.held[i] { ADMISSION[id].activate(false)?; }
                if DIAGNOSTIC { RAM[1].write(channel::TEST_REPORT + channel::REPORT_VCPUS + i, &[(id - i + 1) as u8]); }
            }
        }
        // Bootstrap layout for the I350 driver: rings, eight RX pages, eight TX pages.
        let mut access = [vtd::Access::Read; 17];
        access[0] = vtd::Access::ReadWrite;
        let remapper = platform::remapping_registers()?;
        let rx = if vtd::supports_write_only(&remapper)? { vtd::Access::Write } else { vtd::Access::ReadWrite };
        access[1..9].fill(rx);
        self.domain.install(
            remapper,
            platform::nic_bdf(),
            memory::DMA,
            RAM[2].dma_pages(memory::DMA, dma_size)?,
            &access,
        )?;
        if crate::smp::enabled() {
            for index in 1..super::CORES {
                crate::smp::launch(index)?;
            }
        }
        platform::command(true);
        let mut device = nic::Device::open(bar)?;
        serve_core(0, &hw, Some(&mut device))
    }
}

static RUN_START: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
fn elapsed_ms() -> Option<u64> { let (s,n) = crate::ticks::clock(1)?; Some(s*1000+n/1_000_000) }

fn step(
    cpu: &mut vmx::Cpu,
    id: usize,
    device: Option<&mut nic::Device>,
    previous: &mut Option<Role>,
    core: usize,
    ept_seen: &mut u64,
) -> Option<()> {
    let role = ROLES[id.min(LINUX_ID)];
    let ram = &RAM[id.min(LINUX_ID)];
    let shell = role.linux_abi() && id < LINUX_ID;
    if SQL_RECOVERY_TEST && role == Role::SqlWriter &&
        memory::socket_endpoint(3)?.peer.injected_crash.load(core::sync::atomic::Ordering::Acquire) == 1 {
        cpu.alive = false;
        SQL_STAGE.store(2, core::sync::atomic::Ordering::Release);
        return Some(());
    }
    let threads = if role == Role::SqlRecovery { &RECOVERY_THREADS } else if shell { &SHELL_THREADS } else { &THREADS };
    let slot = id.saturating_sub(LINUX_ID);
    let changed_vm = *previous != Some(role);
    // Spin at most once per submitted syscall. This queue claim owns the
    // vCPU, but holds neither the thread-group lock nor a translation permit.
    if let Some(endpoint) = cpu.spin_reply.take() {
        if affinity(1) & !(1 << core) != 0 {
            let mailbox = memory::socket_endpoint(endpoint)?;
            let start = crate::ticks::read();
            let budget = crate::ticks::ticks_for_us(40);
            while !mailbox.unread() && crate::ticks::read().wrapping_sub(start) < budget {
                core::hint::spin_loop();
            }
        }
    }
    let translations = &TRANSLATIONS[id.min(LINUX_ID)];
    let Some(permit) = translations.enter(core) else { return Some(()); };
    // A core can claim a turn just before the manager suspends this slot.
    // Recheck under the same gate that serializes suspension with guest entry.
    if !ADMISSION[id].runnable() { return Some(()); }
    cpu.select()?;
    if role.linux_abi() {
        if !threads.wait(|g| {
            let ready = g.prepare(slot, &mut cpu.generation, ram, &mut cpu.regs)?;
            if !ready {
                if let Some(endpoint) = g.syscall().waiting_slot() {
                    if g.syscall().needs_clock() { CLOCK_SLOTS.fetch_or(1 << endpoint, core::sync::atomic::Ordering::Release); }
                    let mailbox = memory::socket_endpoint(endpoint)?;
                    BELLS.park_socket(id);
                    if mailbox.arm_for_reply() {
                        if DIAGNOSTIC { PARKS.fetch_add(1, Relaxed); }
                    } else {
                        mailbox.own.waiting_for_reply.store(0, Relaxed);
                        BELLS.wake_socket(id);
                    }
                } else if g.futex_waiting(slot) {
                    if g.timed_futex(slot) { TIMED_FUTEXES.fetch_or(1 << id, Relaxed); }
                    FUTEX_SLEEPERS.fetch_or(1 << id, core::sync::atomic::Ordering::Release);
                    BELLS.wait(id);
                }
            } else {
                let endpoint = g.syscall().endpoint_slot();
                let mailbox = memory::socket_endpoint(endpoint)?;
                if mailbox.own.waiting_for_reply.load(Relaxed) != 0 {
                    mailbox.own.waiting_for_reply.store(0, Relaxed);
                }
                if CLOCK_SLOTS.load(Relaxed) & (1 << endpoint) != 0 {
                    CLOCK_SLOTS.fetch_and(!(1 << endpoint), Relaxed);
                }
            }
            Some(ready)
        })? {
            return Some(());
        }
        if option_env!("LINUX_DIAGNOSTIC") == Some("1") && role == Role::Linux && id == LINUX_ID && RUN_START.load(Relaxed) == 0 {
            RUN_START.store(elapsed_ms()?.saturating_add(1), Relaxed);
        }
    }
    let current = ram.ept_generation();
    if current != *ept_seen || current == u64::MAX {
        vmx::invalidate_current_ept()?;
        if DIAGNOSTIC { INVALIDATIONS.fetch_add(1, Relaxed); }
        *ept_seen = current;
    }
    let (reason, ring3) = cpu.run(changed_vm)?;
    drop(permit);
    if CHECK_TABLES && ring3 && role.linux_abi() {
        assert_eq!(vmx::read(fields::GUEST_CR3)?, memory::shim_paging::PROCESS_ROOT as u64);
    }
    // Host interrupts and preemption may interrupt the initial guest IRET frame.
    let in_shim = !ring3 && role.linux_abi() && {
        let rip = usize::try_from(vmx::read(fields::GUEST_RIP)?).ok()?;
        (memory::SHIM_ENTRY..memory::SHIM_ENTRY + memory::PAGE).contains(&rip)
    };
    if in_shim && reason == TIMER_EXIT {
        return Some(());
    }
    let syscall_exit = role.linux_abi()
        && reason == 0
        && vmx::read(fields::EXIT_INTERRUPTION_INFO)? == 0x8000_0306;
    let stop_for_syscall = syscall_exit && !super::linux::can_run_with_peers(cpu.regs.gpr[0]);
    let mut peers = 0;
    let _exclusive = (role.linux_abi() && (stop_for_syscall || reason == 48)).then(|| {
        translations.stop(|mask| {
            peers = mask;
            crate::smp::kick(mask);
        })
    });
    if option_env!("LINUX_DIAGNOSTIC") == Some("1") && peers != 0 {
        let addr = channel::TEST_REPORT + 192;
        let mut bytes = [0; 4];
        RAM[1].read(addr, &mut bytes);
        RAM[1].write(
            addr,
            &u32::from_le_bytes(bytes).saturating_add(1).to_le_bytes(),
        );
        RAM[1].read(addr + 4, &mut bytes);
        RAM[1].write(
            addr + 4,
            &(u32::from_le_bytes(bytes) | peers as u32).to_le_bytes(),
        );
    }
    *previous = Some(role);
    if option_env!("LINUX_DIAGNOSTIC") == Some("1") {
        // CPU lock covers this vCPU’s mask. Record an actual VM run, after exit.
        let addr = channel::TEST_REPORT + 160 + id * 4;
        let mut bytes = [0; 4];
        RAM[1].read(addr, &mut bytes);
        let seen = u32::from_le_bytes(bytes);
        if seen & (1 << core) == 0 {
            RAM[1].write(addr, &(seen | (1 << core)).to_le_bytes());
        }
    }
    if role.linux_abi()
        && ring3
        && reason == 0
        && vmx::read(fields::EXIT_INTERRUPTION_INFO)? == 0x8000_0306
    {
        let rip = usize::try_from(vmx::read(fields::GUEST_RIP)?).ok()?;
        if threads.wait(|_| ram.is_syscall(rip)) {
            let next = rip.checked_add(2)? as u64;
            cpu.regs.gpr[2] = next; // RCX and R11 are clobbered by Linux SYSCALL.
            cpu.regs.gpr[10] = vmx::read(fields::GUEST_RFLAGS)?;
            vmx::resume_syscall(next)?;
            let nr = cpu.regs.gpr[0];
            let arg = cpu.regs.gpr[5];
            let diagnostic_args = [arg, cpu.regs.gpr[4], cpu.regs.gpr[3]];
            let alive = threads.wait(|group| {
                if !group.select_live(slot, cpu.generation) {
                    return Some(false);
                }
                if let Some(ret) = group.call(ram, &mut cpu.regs) {
                    cpu.regs.gpr[0] = ret;
                    if matches!(nr, 202 | 60) {
                        if shell { wake_finished_futex(group, id); }
                        else {
                            for peer in LINUX_ID..VCPUS { wake_finished_futex(group, peer); }
                        }
                    }
                    if !shell && matches!(nr, 56 | 60) {
                        LIVE_THREADS
                            .store(group.live_mask(), core::sync::atomic::Ordering::Release);
                    }
                    return Some(true);
                }
                let alive = group.syscall().call(ram, &mut cpu.regs.gpr)?;
                cpu.spin_reply = group.syscall().waiting_slot();
                if !alive {
                    for peer in 0..channel::THREAD_SLOTS {
                        if group.live_mask() & (1 << peer) == 0 { continue; }
                        let endpoint = if shell { group.syscall().endpoint_slot() } else { peer };
                        let vcpu = if shell { id } else { LINUX_ID + peer };
                        memory::socket_endpoint(endpoint)?.own.waiting_for_reply.store(0, Relaxed);
                        CLOCK_SLOTS.fetch_and(!(1 << endpoint), Relaxed);
                        TIMED_FUTEXES.fetch_and(!(1 << vcpu), Relaxed);
                        FUTEX_SLEEPERS.fetch_and(!(1 << vcpu), Relaxed);
                    }
                    group.retire_group();
                    if !shell {
                        LIVE_THREADS.store(0, core::sync::atomic::Ordering::Release);
                    }
                }
                Some(alive)
            })?;
            if matches!(nr, 9 | 10 | 11 | 12 | 28) {
                check_tables(id.min(LINUX_ID));
            }
            if SQL_RECOVERY_TEST && role == Role::Linux && !alive && arg == 0 {
                SQL_STAGE.store(1, core::sync::atomic::Ordering::Release);
            }
            if !alive {
                cpu.alive = false;
            }
            if option_env!("LINUX_DIAGNOSTIC") == Some("1") {
                let report = channel::TEST_REPORT;
                if nr == 9 && cpu.regs.gpr[0] as i64 == -12 {
                    for (i, value) in ram.allocation_stats().into_iter().enumerate() {
                        RAM[1].write(report + 328 + i * 8, &value.to_le_bytes());
                    }
                }
                if let Some(index) = [9,10,56,158].iter().position(|&x| x == nr) {
                    for (i, value) in diagnostic_args.into_iter().chain([cpu.regs.gpr[0]]).enumerate() {
                        RAM[1].write(report + 200 + index*32 + i*8, &value.to_le_bytes());
                    }
                }
                let trace = report
                    + 96
                    + (if shell {
                        channel::THREAD_SLOTS - 1
                    } else {
                        slot
                    }) * 16;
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
                if !alive {
                    if role == Role::Linux {
                        let ms = elapsed_ms()?.saturating_add(1).saturating_sub(RUN_START.load(Relaxed));
                        RAM[1].write(report + channel::REPORT_RUNTIME, &ms.to_le_bytes());
                    }
                    RAM[1].write(report + 10, &(arg as u32).to_le_bytes());
                    RAM[1].write(report + 9, &[1]);
                }
            }
            return Some(());
        }
    }
    if ring3 && role == Role::Linux && reason == 48 && {
        let address = vmx::read(fields::GUEST_PHYSICAL_ADDRESS)? as usize;
        let access = vmx::read(fields::EXIT_QUALIFICATION)?;
        threads.wait(|_| {
            let handled = ram.code_fault(address, access);
            if handled { check_tables(LINUX_ID); }
            handled
        })
    } {
        return Some(());
    }
    // ld.so samples RDTSC during startup. Keep the same millisecond precision
    // that this process sees through clock_gettime and withhold host TSC bits.
    const RDTSC_EXIT: u64 = 16;
    if ring3 && role == Role::Linux && reason == RDTSC_EXIT && !memory::workload::FILES.is_empty() {
        let (seconds, nanos) = crate::ticks::clock(1)?;
        let ticks = seconds.wrapping_mul(1_000_000_000).wrapping_add(nanos);
        cpu.regs.gpr[0] = ticks & u64::from(u32::MAX);
        cpu.regs.gpr[3] = ticks >> 32;
        return vmx::advance();
    }
    const CPUID_EXIT: u64 = 10;
    let caps = &CAPS[id.min(LINUX_ID)];
    if ring3 && reason == CPUID_EXIT {
        use super::manager_abi::{MAP_READ, MAP_WRITE, UNMAP};
        let op = cpu.regs.gpr[0] as u32;
        if matches!(op & !255, MAP_READ | MAP_WRITE | UNMAP) {
            let vm = id.min(LINUX_ID);
            let access = match op & !255 { MAP_READ => Some(false), MAP_WRITE => Some(true), _ => None };
            // Close admission before checking the handle. An authorized call
            // and its EPT update are serialized against capability revocation.
            let handle = u64::from(op & 255);
            if cpu.regs.gpr[2] != 0 || !caps.wait(|s| matches!(s.get(handle), Some(Right::Page { vm: owner, .. }) if owner == vm)) {
                cpu.regs.gpr[..4].copy_from_slice(&[u64::from(u32::MAX), 0, 0, 0]);
                return vmx::advance();
            }
            let _closed = TRANSLATIONS[vm].stop(crate::smp::kick);
            let ok = caps.wait(|s| match s.get(handle) {
                Some(Right::Page { vm: owner, index }) if owner == vm =>
                    EPTS[vm].wait(|ept| ept.set_grant(ram, index, access)),
                _ => None,
            });
            if ok.is_some() { check_tables(vm); }
            cpu.regs.gpr[..4].copy_from_slice(&[if ok.is_some() { 0 } else { u64::from(u32::MAX) }, 0, 0, 0]);
            return vmx::advance();
        }
    }
    if ring3 && reason == CPUID_EXIT && cpu.regs.gpr[0] as u32 == channel::DOORBELL_LEAF {
        let handled = caps.wait(|space| {
            match space.get(cpu.regs.gpr[2]) {
                Some(Right::Signal(target)) => BELLS.ring(target),
                Some(Right::Reply { mailbox, vcpu }) => {
                    let endpoint = memory::socket_endpoint(mailbox)?;
                    if endpoint.unread() && endpoint.own.waiting_for_reply.swap(0, core::sync::atomic::Ordering::AcqRel) != 0 {
                        BELLS.wake_socket(vcpu);
                    }
                    if DIAGNOSTIC { REPLY_BELLS.fetch_add(1, Relaxed); }
                }
                _ => return Some(false),
            }
            Some(true)
        })?;
        if handled { return vmx::advance(); }
    }
    if ring3
        && (reason == 12
            || (reason == 0 && vmx::read(fields::EXIT_INTERRUPTION_INFO)? == 0x8000_0b0d))
    {
        let parked = caps.wait(|space| {
            if space.get(0) != Some(Right::Wait) { return Some(false); }
            let rip = vmx::read(fields::GUEST_RIP)? as usize;
            if !ram.code_pair(rip, [0xf4, 0xc3]) { return Some(false); }
            vmx::resume_syscall(rip.checked_add(1)? as u64)?;
            BELLS.wait(id);
            Some(true)
        })?;
        if parked { return Some(()); }
    }
    if ring3 && reason == CPUID_EXIT && role.linux_abi() {
        let [eax, ebx, ecx, edx] = super::linux::cpuid(cpu.regs.gpr[0] as u32);
        cpu.regs.gpr[..4].copy_from_slice(&[eax, ebx, ecx, edx].map(u64::from));
        return vmx::advance();
    }
    if ring3 && reason == CPUID_EXIT && cpu.regs.gpr[0] as u32 == nic_abi::LEAF && caps.wait(|space| space.get(0)) == Some(Right::Device)
    {
        if let Some(result) = device.and_then(|d| d.call(cpu.regs.gpr[2] as u32)) {
            cpu.regs.gpr[0] = u64::from(result as u32);
            cpu.regs.gpr[1] = 0;
            cpu.regs.gpr[2] = 0;
            cpu.regs.gpr[3] = result >> 32;
            return vmx::advance();
        }
    }
    if (ring3 || in_shim) && matches!(reason, interrupt::EXCEPTION_OR_NMI | interrupt::EXTERNAL) {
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
    const PAUSE_EXIT: u64 = 40;
    const TIMER_EXIT: u64 = 52;
    if ring3 && reason == PAUSE_EXIT {
        return vmx::advance();
    }
    if reason != TIMER_EXIT || !ring3 {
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
    let gdt = &crate::cpu::AP_GDTS[index - 1];
    crate::cpu::load_gdt(gdt);
    let mut vmxon = Table::empty();
    let mut tss = vmx::HostTss::new();
    if let Some(hw) = vmx::Hardware::enable(&mut vmxon, &mut tss, gdt) {
        // Pinned APs load their VMCS once. Pooled vCPUs attach on each claim.
        for id in 0..VCPUS {
            if id < ACTIVE_VCPUS.load(core::sync::atomic::Ordering::Acquire) && affinity(id) == 1 << index
                && CPUS[id].with(|cpu| cpu.attach(&hw)).flatten().is_none()
            {
                crate::cpu::halt(&(&vmxon, &tss));
            }
        }
        crate::smp::ready(index);
        let _ = serve_core(index, &hw, None);
    }
    crate::cpu::halt(&(&vmxon, &tss))
}
