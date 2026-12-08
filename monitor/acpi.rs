// ACPI tables may be read only while the firmware's identity mapping is live.
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

struct Acpi<'a> {
    map: &'a [AtomicU32],
    stride: usize,
}
impl<'a> Acpi<'a> {
    fn contains(&self, address: u64, len: usize) -> bool {
        let Some(end) = address.checked_add(len as u64) else {
            return false;
        };
        address != 0
            && self.map.chunks_exact(self.stride).any(|d| {
                // EFI_MEMORY_DESCRIPTOR: type, padding, physical start, virtual
                // start, page count, attributes. Never read the padding word.
                let wide = |i: usize| {
                    u64::from(d[i].load(Relaxed)) | (u64::from(d[i + 1].load(Relaxed)) << 32)
                };
                const ACPI_RECLAIM: u32 = 9;
                const ACPI_NVS: u32 = 10;
                let start = wide(2);
                matches!(d[0].load(Relaxed), ACPI_RECLAIM | ACPI_NVS)
                    && start <= address
                    && wide(6)
                        .checked_mul(4096)
                        .and_then(|size| start.checked_add(size))
                        .is_some_and(|limit| end <= limit)
            })
    }
    // Only call for immutable firmware table bytes reached from the ACPI root.
    fn bytes(&self, address: u64, len: usize) -> Option<&'a [u8]> {
        if !self.contains(address, len) {
            return None;
        }
        Some(unsafe { core::slice::from_raw_parts(address as *const u8, len) })
    }
    fn sdt(&self, address: u64) -> Option<&'a [u8]> {
        let header = self.bytes(address, 36)?;
        let len = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
        if !(36..=1024 * 1024).contains(&len) {
            return None;
        }
        let bytes = self.bytes(address, len)?;
        (sum(bytes) == 0).then_some(bytes)
    }
}
fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}
/// The descriptors and root pointer must come from live UEFI. Referenced ACPI
/// tables must remain readable and immutable while the returned slice is used.
pub(super) unsafe fn table<'a>(
    signature: &[u8; 4],
    rsdp: u64,
    map: &'a [AtomicU32],
    stride: usize,
) -> Option<&'a [u8]> {
    let acpi = Acpi { map, stride };
    let root = acpi.bytes(rsdp, 36)?;
    if &root[..8] != b"RSD PTR " || root[15] < 2 || sum(&root[..20]) != 0 || sum(root) != 0 {
        return None;
    }
    let xsdt = acpi.sdt(u64::from_le_bytes(root[24..32].try_into().ok()?))?;
    if &xsdt[..4] != b"XSDT" {
        return None;
    }
    xsdt[36..]
        .chunks_exact(8)
        .filter_map(|p| acpi.sdt(u64::from_le_bytes(p.try_into().ok()?)))
        .find(|t| &t[..4] == signature)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_whole_ranges_inside_acpi_descriptors_are_accepted() {
        let words = [
            9, 0, 0x1000, 0, 0, 0, 1, 0, 0, 0, 0, 0, 10, 0, 0x4000, 1, 0, 0, 2, 0, 0, 0, 0, 0,
        ]
        .map(AtomicU32::new);
        let acpi = Acpi {
            map: &words,
            stride: 12,
        };
        assert!(acpi.contains(0x1000, 4096));
        assert!(acpi.contains(0x1_0000_4000, 8192));
        assert!(!acpi.contains(0x1fff, 2));
        assert!(!acpi.contains(0, 36));
        assert!(!acpi.contains(u64::MAX - 1, 36));
        words[0].store(7, Relaxed);
        assert!(!acpi.contains(0x1000, 36));
        words[0].store(9, Relaxed);
        words[7].store(u32::MAX, Relaxed);
        assert!(!acpi.contains(0x1000, 36));
    }
    #[test]
    fn follows_checked_tables_and_rejects_a_corrupt_length() {
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        let mut page = Page([0; 4096]);
        let base = page.0.as_ptr() as u64;
        let words = [9, 0, base as u32, (base >> 32) as u32, 0, 0, 1, 0, 0, 0].map(AtomicU32::new);
        let b = &mut page.0;
        b[..8].copy_from_slice(b"RSD PTR ");
        b[15] = 2;
        b[20..24].copy_from_slice(&36u32.to_le_bytes());
        b[24..32].copy_from_slice(&(base + 64).to_le_bytes());
        b[8] = sum(&b[..20]).wrapping_neg();
        b[32] = sum(&b[..36]).wrapping_neg();
        b[64..68].copy_from_slice(b"XSDT");
        b[68..72].copy_from_slice(&44u32.to_le_bytes());
        b[100..108].copy_from_slice(&(base + 128).to_le_bytes());
        b[73] = sum(&b[64..108]).wrapping_neg();
        b[128..132].copy_from_slice(b"DMAR");
        b[132..136].copy_from_slice(&48u32.to_le_bytes());
        b[137] = sum(&b[128..176]).wrapping_neg();
        // The test owns the aligned page described by this map.
        assert_eq!(
            unsafe { table(b"DMAR", b.as_ptr() as u64, &words, 10) }.unwrap(),
            &b[128..176]
        );
        b[132..136].copy_from_slice(&4096u32.to_le_bytes());
        assert!(unsafe { table(b"DMAR", b.as_ptr() as u64, &words, 10) }.is_none());
    }
}
