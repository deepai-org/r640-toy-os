use core::arch::asm;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

#[path = "../monitor/abi.rs"]
mod abi;
use abi::*;

// The VM monitor copies in and out of this guest-private page. Guest code
// cannot supply either host pointers or addresses in a sibling.
#[repr(align(4096))]
struct Page([AtomicU8; 4096]);
#[link_section = ".ipc"]
static TRANSFER: Page = Page([const { AtomicU8::new(0) }; 4096]);

fn request(operation: u32, endpoint: u32, length: usize) -> usize {
    let argument = ((length as u32) << 1) | endpoint;
    core::arch::x86_64::__cpuid_count(operation, argument).eax as usize
}

pub fn stop() -> ! {
    // An intercepted invalid opcode retires just the calling VM.
    unsafe {
        asm!("ud2", options(noreturn, nostack));
    }
}

pub struct Link {
    endpoint: u32,
    scratch: [u8; MAX_FRAME],
}
impl Link {
    pub fn first() -> Self {
        Self {
            endpoint: 0,
            scratch: [0; MAX_FRAME],
        }
    }
    #[cfg(role = "kernel")]
    pub fn second() -> Self {
        Self {
            endpoint: 1,
            scratch: [0; MAX_FRAME],
        }
    }
    pub fn send(&self, bytes: &[u8]) -> bool {
        if bytes.len() > MAX_FRAME {
            return false;
        }
        for (slot, byte) in TRANSFER.0.iter().zip(bytes) {
            slot.store(*byte, Relaxed);
        }
        request(SEND, self.endpoint, bytes.len()) != 0
    }
    pub fn receive(&mut self) -> Option<&[u8]> {
        let len = request(RECEIVE, self.endpoint, 0);
        if len == 0 {
            return None;
        }
        let bytes = self.scratch.get_mut(..len)?;
        for (byte, slot) in bytes.iter_mut().zip(&TRANSFER.0) {
            *byte = slot.load(Relaxed);
        }
        Some(bytes)
    }
}

#[cfg(all(role = "app", app_fault_test))]
pub fn exercise_app_fault() -> ! {
    // Test-only privileged instruction. At CPL3 the monitor intercepts the
    // resulting fault (or HLT exit), and retires only this guest.
    unsafe {
        asm!("hlt", "ud2", options(noreturn, nostack));
    }
}
#[cfg(role = "app")]
pub fn userspace() -> bool {
    let cs: u16;
    unsafe {
        asm!("mov {:x},cs",out(reg)cs,options(nomem,nostack,preserves_flags));
    }
    cs & 3 == 3
}
