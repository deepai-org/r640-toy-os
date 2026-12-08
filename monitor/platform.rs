// Firmware-owned ACPI bytes are read before ExitBootServices. Keep only the
// selected PCI function, its BAR, and the responsible VT-d remapping unit.
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
use uefi_raw::table::system::SystemTable;

pub static NIC: AtomicU64 = AtomicU64::new(0);
pub static BAR: AtomicU64 = AtomicU64::new(0);
pub static DRHD: AtomicU64 = AtomicU64::new(0);
fn select(bdf: u16, offset: u8) {
    let addr = 0x80000000u32 | (u32::from(bdf) << 8) | u32::from(offset);
    unsafe {
        asm!("out dx,eax",in("dx")0xcf8u16,in("eax")addr,options(nostack));
    }
}
fn pci(bdf: u16, offset: u8) -> u32 {
    select(bdf, offset);
    let v: u32;
    unsafe {
        asm!("in eax,dx",in("dx")0xcfcu16,out("eax")v,options(nostack));
    }
    v
}
pub fn command(enable: bool) {
    let bdf = NIC.load(Relaxed) as u16;
    let old = pci(bdf, 4) as u16;
    let new = if enable {
        (old | 0x406) & !1
    } else {
        (old | 0x400) & !4
    };
    unsafe {
        asm!("out dx,ax",in("dx")0xcfcu16,in("ax")new,options(nostack));
    }
}
pub fn word(bytes: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(i..i + 2)?.try_into().ok()?))
}
pub fn quad(bytes: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(i..i + 8)?.try_into().ok()?))
}
fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}
unsafe fn sdt(address: u64) -> Option<&'static [u8]> {
    if address == 0 {
        return None;
    }
    // Trusted UEFI ACPI table physical addresses are identity mapped here.
    let ptr = address as *const u8;
    let header = unsafe { core::slice::from_raw_parts(ptr, 36) };
    let len = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
    if !(36..=1024 * 1024).contains(&len) {
        return None;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    (sum(bytes) == 0).then_some(bytes)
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
pub unsafe fn discover(system: &SystemTable) -> Option<()> {
    let nic = (0..8192)
        .map(|slot| slot << 3)
        .find(|bdf| pci(*bdf, 0) == 0x15218086)?;
    let lo = pci(nic, 0x10);
    if lo & 1 != 0 || lo & 6 == 4 && pci(nic, 0x14) != 0 {
        return None;
    }
    let bar = u64::from(lo & !15);
    if bar == 0 || bar % 4096 != 0 {
        return None;
    }
    let tables = unsafe {
        core::slice::from_raw_parts(
            system.configuration_table,
            system.number_of_configuration_table_entries,
        )
    };
    let rsdp = tables
        .iter()
        .find(|t| t.vendor_guid == uefi_raw::guid!("8868e871-e4f1-11d3-bc22-0080c73c8881"))?
        .vendor_table;
    let root = unsafe { core::slice::from_raw_parts(rsdp.cast::<u8>(), 36) };
    if &root[..8] != b"RSD PTR " || root[15] < 2 || sum(&root[..20]) != 0 || sum(root) != 0 {
        return None;
    }
    let xsdt = unsafe { sdt(quad(root, 24)?)? };
    if &xsdt[..4] != b"XSDT" {
        return None;
    }
    let dmar = xsdt[36..]
        .chunks_exact(8)
        .filter_map(|p| unsafe { sdt(quad(p, 0)?) })
        .find(|t| &t[..4] == b"DMAR")?;
    let unit = unit_for(dmar, nic)?;
    check_reserved_regions(dmar, unit)?;
    if unit % 4096 != 0 || unit == 0 || unit >= 1 << 32 {
        return None;
    }
    NIC.store(u64::from(nic), Relaxed);
    BAR.store(bar, Relaxed);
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
