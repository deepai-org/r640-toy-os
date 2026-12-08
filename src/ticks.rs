// Only the monitor reads the hardware time-stamp counter.
pub fn read() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}
