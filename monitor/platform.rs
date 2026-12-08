// Firmware-owned ACPI bytes are read before ExitBootServices. Keep only the
// selected PCI function, its BAR, and the responsible VT-d remapping unit.
use core::arch::asm;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use uefi_raw::table::system::SystemTable;

pub static NIC: AtomicU64 = AtomicU64::new(0);
pub static FUNCTIONS: AtomicU32 = AtomicU32::new(0);
static DRHD: AtomicU64 = AtomicU64::new(0);
// Physical address of the ACS capability/control pair on our dedicated port.
static ACS: AtomicU64 = AtomicU64::new(0);
fn find_port(nic: u16, mcfg: &[u8]) -> Option<u64> {
    let bus = (nic >> 8) as u8;
    if bus == 0 {
        return None;
    }
    // Reject any other device on the downstream bus. Discovery separately
    // checks every function on the controller itself.
    for slot in 0..32 {
        let bdf = (nic & 0xff00) | (slot << 3);
        if bdf != nic && (0..8).any(|f| pci(bdf + f, 0) as u16 != 0xffff) {
            return None;
        }
    }
    let mut parent = None;
    for bdf in 0..(u16::from(bus) << 8) {
        if pci(bdf, 0) as u16 == 0xffff || pci(bdf, 8) >> 16 != 0x0604 {
            continue;
        }
        let buses = pci(bdf, 0x18);
        if (buses >> 8) as u8 != bus {
            continue;
        }
        if buses as u8 != (bdf >> 8) as u8
            || (buses >> 16) as u8 != bus
            || !super::pcie::root_port(|offset| pci(bdf, offset))
            || parent.replace(bdf).is_some()
        {
            return None;
        }
    }
    let port = parent?;
    let allocations = mcfg.get(44..)?;
    if allocations.len() % 16 != 0 {
        return None;
    }
    let mut ranges = allocations
        .chunks_exact(16)
        .filter(|e| e[8..10] == [0; 2] && (e[10]..=e[11]).contains(&((port >> 8) as u8)));
    let base = quad(ranges.next()?, 0)?;
    if ranges.next().is_some() || base % (1 << 20) != 0 {
        return None;
    }
    let address = base.checked_add(u64::from(port) << 12)?;
    // Our host maps the 2–4 GiB device window uncached after firmware exit.
    if !(0x80000000..0x1_0000_0000).contains(&address) {
        return None;
    }
    // SAFETY: trusted MCFG identifies this function's aligned ECAM page in
    // the device window; firmware provides its mapping during discovery.
    let page = unsafe { crate::mmio::Mmio::new(address, 4096) }?;
    if page.r32(0)? != pci(port, 0) {
        return None;
    }
    let offset = super::pcie::acs_offset(|off| page.r32(off))?;
    Some(address + offset as u64)
}
pub fn isolate_port() -> Option<()> {
    // Firmware discovery verified a dedicated root port and ACS v1 register.
    // After firmware exit the NIC has bus mastering disabled. Program only
    // its upstream ACS control halfword and verify the enforced policy.
    // SAFETY: find_port saved the verified four-byte ACS capability/control
    // pair inside the dedicated port's ECAM page. Zero means undiscovered.
    let pair = unsafe { crate::mmio::Mmio::new(ACS.load(Relaxed), 4) }?;
    let wanted = super::pcie::control(pair.r16(0)?, pair.r16(2)?)?;
    pair.w16(2, wanted)?;
    (pair.r16(2)? == wanted).then_some(())
}
const CONFIG_ADDRESS: u16 = 0xcf8;
const CONFIG_DATA: u16 = 0xcfc;
const COMMAND: u8 = 4;
const IO_SPACE: u16 = 1;
const MEMORY_SPACE: u16 = 1 << 1;
const BUS_MASTER: u16 = 1 << 2;
const INTX_DISABLE: u16 = 1 << 10;

fn out32(port: u16, value: u32) {
    unsafe {
        asm!("out dx,eax",in("dx")port,in("eax")value,options(nostack));
    }
}
fn select(bdf: u16, offset: u8) {
    let addr = 0x80000000u32 | (u32::from(bdf) << 8) | u32::from(offset);
    out32(CONFIG_ADDRESS, addr);
}
fn pci(bdf: u16, offset: u8) -> u32 {
    select(bdf, offset);
    let v: u32;
    unsafe {
        asm!("in eax,dx",in("dx")CONFIG_DATA,out("eax")v,options(nostack));
    }
    v
}
pub fn command(enable: bool) {
    for function in 0..4 {
        if FUNCTIONS.load(Relaxed) & (1 << function) == 0 {
            continue;
        }
        let bdf = NIC.load(Relaxed) as u16 + function;
        let old = pci(bdf, COMMAND) as u16;
        set_command(
            bdf,
            if enable && function == 0 {
                (old | INTX_DISABLE | MEMORY_SPACE | BUS_MASTER) & !IO_SPACE
            } else {
                (old | INTX_DISABLE) & !(IO_SPACE | MEMORY_SPACE | BUS_MASTER)
            },
        );
    }
}
fn set_command(bdf: u16, value: u16) {
    select(bdf, COMMAND);
    unsafe {
        asm!("out dx,ax",in("dx")CONFIG_DATA,in("ax")value,options(nostack));
    }
}
fn write_config(bdf: u16, offset: u8, value: u32) {
    select(bdf, offset);
    out32(CONFIG_DATA, value);
}
// Called after firmware exit with I/O, memory decoding and bus mastering disabled.
pub fn aperture() -> Option<crate::mmio::Mmio> {
    let mut primary = None;
    for function in 0..4 {
        if FUNCTIONS.load(Relaxed) & (1 << function) == 0 {
            continue;
        }
        let bdf = NIC.load(Relaxed) as u16 + function as u16;
        if pci(bdf, COMMAND) as u16 & (IO_SPACE | MEMORY_SPACE | BUS_MASTER) != 0 {
            return None;
        }
        let lo = pci(bdf, 0x10);
        if !matches!(lo & 7, 0 | 4) || lo & 4 != 0 && pci(bdf, 0x14) != 0 {
            return None;
        }
        write_config(bdf, 0x10, u32::MAX);
        let mask = pci(bdf, 0x10) & !15;
        write_config(bdf, 0x10, lo);
        let size = mask.wrapping_neg() as usize;
        let base = u64::from(lo & !15);
        if size != 1 << 20
            || !(0x8000_0000..0x1_0000_0000).contains(&base)
            || base % size as u64 != 0
        {
            return None;
        }
        if function == 0 {
            // SAFETY: PCI enumeration identified the I350 and sized this BAR
            // with decoding disabled. The full aligned aperture is in our UC window.
            primary = unsafe { crate::mmio::Mmio::new(base, size) };
        }
    }
    primary
}
pub fn word(bytes: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(i..i + 2)?.try_into().ok()?))
}
pub fn quad(bytes: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(i..i + 8)?.try_into().ok()?))
}
fn scope_bdf(scope: &[u8]) -> Option<u16> {
    let size = scope.len();
    let mut bus = scope[5];
    let mut final_bdf = 0;
    for (i, path) in scope[6..].chunks_exact(2).enumerate() {
        if path[0] > 31 || path[1] > 7 {
            return None;
        }
        final_bdf = (u16::from(bus) << 8) | u16::from(path[0] << 3 | path[1]);
        if (i + 1) * 2 < size - 6 {
            bus = (pci(final_bdf, 0x18) >> 8) as u8;
        }
    }
    Some(final_bdf)
}
fn scope_matches(mut bytes: &[u8], nic: u16) -> Option<bool> {
    while !bytes.is_empty() {
        let size = usize::from(*bytes.get(1)?);
        if size < 8 || size % 2 != 0 {
            return None;
        }
        let scope = bytes.get(..size)?;
        bytes = &bytes[size..];
        if !matches!(scope[0], 1 | 2) {
            continue;
        }
        let final_bdf = scope_bdf(scope)?;
        if scope[0] == 1 && final_bdf == nic {
            return Some(true);
        }
        if scope[0] == 2 {
            let buses = pci(final_bdf, 0x18);
            if ((buses >> 8) as u8..=(buses >> 16) as u8).contains(&((nic >> 8) as u8)) {
                return Some(true);
            }
        }
    }
    Some(false)
}
pub unsafe fn discover(system: &SystemTable, map: &[AtomicU32], stride: usize) -> Option<()> {
    let nic = (0..8192)
        .map(|slot| slot << 3)
        .find(|bdf| pci(*bdf, 0) == 0x15218086)?;
    let count = system.number_of_configuration_table_entries;
    if count == 0
        || system.configuration_table.is_null()
        || !system.configuration_table.is_aligned()
        || count
            > isize::MAX as usize
                / core::mem::size_of::<uefi_raw::table::configuration::ConfigurationTable>()
    {
        return None;
    }
    // UEFI owns this configuration-table array until boot services exit.
    let tables = unsafe { core::slice::from_raw_parts(system.configuration_table, count) };
    let rsdp = tables
        .iter()
        .find(|t| t.vendor_guid == uefi_raw::guid!("8868e871-e4f1-11d3-bc22-0080c73c8881"))?
        .vendor_table;
    let root = unsafe { super::acpi::firmware(rsdp as u64, map, stride) }?;
    let dmar = root.table(b"DMAR")?;
    if crate::smp::enabled() {
        let madt = root.table(b"APIC")?;
        crate::smp::choose(madt)?;
    }
    let mcfg = root.table(b"MCFG")?;
    ACS.store(find_port(nic, mcfg)?, Relaxed);
    let unit = unit_for(dmar, nic)?;
    check_reserved_regions(dmar, unit)?;
    if unit % 4096 != 0 || unit == 0 || unit >= 1 << 32 {
        return None;
    }
    NIC.store(u64::from(nic), Relaxed);
    let mut functions = 0;
    for function in 0..8 {
        match pci(nic + function, 0) {
            0xffff_ffff => (),
            0x15218086 if function < 4 && unit_for(dmar, nic + function)? == unit => {
                functions |= 1 << function
            }
            _ => return None,
        }
    }
    if functions & 1 == 0 {
        return None;
    }
    FUNCTIONS.store(functions, Relaxed);
    DRHD.store(unit, Relaxed);
    Some(())
}

fn unit_for(dmar: &[u8], nic: u16) -> Option<u64> {
    let mut rest = dmar.get(48..)?;
    let (mut explicit, mut fallback) = (None, None);
    while !rest.is_empty() {
        let size = usize::from(word(rest, 2)?);
        if size < 4 {
            return None;
        }
        let entry = rest.get(..size)?;
        rest = &rest[size..];
        match word(entry, 0)? {
            0 if word(entry, 6)? == 0 => {
                let addr = quad(entry, 8)?;
                if entry[4] & 1 != 0 {
                    if fallback.replace(addr).is_some() {
                        return None;
                    }
                } else if scope_matches(entry.get(16..)?, nic)? && explicit.replace(addr).is_some()
                {
                    return None;
                }
            }
            _ => {}
        }
    }
    explicit.or(fallback)
}

fn check_reserved_regions(dmar: &[u8], unit: u64) -> Option<()> {
    let mut rest = dmar.get(48..)?;
    while !rest.is_empty() {
        let size = usize::from(word(rest, 2)?);
        if size < 4 {
            return None;
        }
        let entry = rest.get(..size)?;
        rest = &rest[size..];
        if word(entry, 0)? != 1 || word(entry, 6)? != 0 {
            continue;
        }
        // Reject ownership when a device behind this unit needs a firmware
        // reserved DMA region. Its default-deny context would break that device.
        let mut scopes = entry.get(24..)?;
        while !scopes.is_empty() {
            let n = usize::from(*scopes.get(1)?);
            if n < 8 || n % 2 != 0 || scopes[0] != 1 {
                return None;
            }
            let scope = scopes.get(..n)?;
            if unit_for(dmar, scope_bdf(scope)?)? == unit {
                return None;
            }
            scopes = &scopes[n..];
        }
    }
    Some(())
}

pub fn remapping_registers() -> Option<crate::mmio::Mmio> {
    // Only fixed registers in the first page are used. Before using fault
    // records or IOTLB registers, derive the full extent from CAP.FRO/NFR
    // or ECAP.IRO, then validate the whole range against the UC device window.
    let base = DRHD.load(Relaxed);
    if !(0x8000_0000..0x1_0000_0000).contains(&base) || base % 4096 != 0 {
        return None;
    }
    // SAFETY: trusted ACPI discovery selected this DRHD for the assigned
    // requester; this aligned page lies in the monitor's uncached device window.
    unsafe { crate::mmio::Mmio::new(base, 4096) }
}
