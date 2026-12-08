// RDTSC is available on the supported x86-64 CPUs. The monitor permits it
// in the NIC guest, and the monitor itself runs at CPL0.
pub fn read() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}
