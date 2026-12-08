#[cfg(all(role = "app", app_fault_test))]
use core::arch::asm;
#[path = "../monitor/channel.rs"]
#[allow(dead_code)]
pub(crate) mod channel;
use channel::{Direction, Endpoint, Page, MAX_FRAME};

// The linker assigns these atomic objects guest addresses; the VMM supplies
// their backing pages according to the role's EPT. They occupy no ELF payload.
#[link_section = ".ipc.rx"]
#[no_mangle]
pub static RX_PAGE: Page = Page::empty();
#[link_section = ".ipc.tx"]
#[no_mangle]
pub static TX_PAGE: Page = Page::empty();
#[link_section = ".ipc.request"]
#[no_mangle]
pub static REQUEST_PAGE: Page = Page::empty();
#[link_section = ".ipc.response"]
#[no_mangle]
pub static RESPONSE_PAGE: Page = Page::empty();
#[link_section = ".ipc.web_request"]
#[no_mangle]
pub static WEB_REQUEST: Page = Page::empty();
#[link_section = ".ipc.web_response"]
#[no_mangle]
pub static WEB_RESPONSE: Page = Page::empty();
#[link_section = ".ipc.socket_call"]
#[no_mangle]
pub static SOCKET_CALL: [Page; channel::THREAD_SLOTS] =
    [const { Page::empty() }; channel::THREAD_SLOTS];
#[link_section = ".ipc.socket_return"]
#[no_mangle]
pub static SOCKET_RETURN: [Page; channel::THREAD_SLOTS] =
    [const { Page::empty() }; channel::THREAD_SLOTS];
#[cfg(all(role = "kernel", app_fault_test))]
#[link_section = ".ipc.report"]
#[no_mangle]
pub static FAULT_REPORT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

#[cfg(all(role = "kernel", linux_diagnostic))]
#[link_section = ".ipc.report"]
#[no_mangle]
pub static LINUX_REPORT: [core::sync::atomic::AtomicU8; 360] =
    [const { core::sync::atomic::AtomicU8::new(0) }; 360];

#[cfg(any(role = "app", role = "web"))]
unsafe extern "C" {
    // Linked HLT/RET stub, which parks only the calling service.
    pub safe fn park_until_request();
}

pub struct Link {
    endpoint: Endpoint<'static>,
    scratch: [u8; MAX_FRAME],
}
impl Link {
    fn open(outbound: Direction) -> Self {
        let page = |direction| match direction {
            Direction::Rx => &RX_PAGE,
            Direction::Tx => &TX_PAGE,
            Direction::Request => &REQUEST_PAGE,
            Direction::Response => &RESPONSE_PAGE,
            Direction::WebRequest => &WEB_REQUEST,
            Direction::WebResponse => &WEB_RESPONSE,
            Direction::SocketCall => &SOCKET_CALL[0],
            Direction::SocketReturn => &SOCKET_RETURN[0],
        };
        Self {
            endpoint: Endpoint {
                outbound,
                own: page(outbound),
                peer: page(outbound.reverse()),
            },
            scratch: [0; MAX_FRAME],
        }
    }
    pub fn first() -> Self {
        #[cfg(role = "web")]
        let dir = Direction::WebResponse;
        #[cfg(role = "app")]
        let dir = Direction::Response;
        #[cfg(role = "kernel")]
        let dir = Direction::Tx;
        #[cfg(role = "driver")]
        let dir = Direction::Rx;
        Self::open(dir)
    }
    #[cfg(role = "kernel")]
    pub fn socket_endpoint(slot: usize) -> Endpoint<'static> {
        Endpoint {
            outbound: Direction::SocketReturn,
            own: &SOCKET_RETURN[slot],
            peer: &SOCKET_CALL[slot],
        }
    }
    #[cfg(role = "kernel")]
    pub fn web() -> Self {
        Self::open(Direction::WebRequest)
    }
    #[cfg(role = "kernel")]
    pub fn second() -> Self {
        Self::open(Direction::Request)
    }
    pub fn send(&self, bytes: &[u8]) -> bool {
        let sent = self.endpoint.send(bytes);
        #[cfg(role = "kernel")]
        if sent {
            let target = match self.endpoint.outbound {
                Direction::Request => Some(0),
                Direction::WebRequest => Some(3),
                _ => None,
            };
            if let Some(target) = target {
                core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
                core::hint::black_box(core::arch::x86_64::__cpuid_count(
                    channel::DOORBELL_LEAF,
                    target,
                ));
            }
        }
        sent
    }
    pub fn receive(&mut self) -> Option<&[u8]> {
        let channel::Received::Message(size) = self.endpoint.receive(&mut self.scratch) else {
            return None;
        };
        Some(&self.scratch[..size])
    }
}
#[cfg(all(role = "app", app_fault_test))]
pub fn check_readonly_page() {
    REQUEST_PAGE
        .canary
        .store(0, core::sync::atomic::Ordering::Release);
}
#[cfg(all(role = "kernel", app_fault_test))]
pub fn confirmed_ept_fault() -> bool {
    FAULT_REPORT.load(core::sync::atomic::Ordering::Acquire) == 1
}
#[cfg(all(role = "app", app_fault_test))]
pub fn exercise_app_fault() -> ! {
    // Test-only privileged instruction. At CPL3 the monitor intercepts the
    // resulting fault (or HLT exit), and retires only this guest.
    unsafe {
        asm!("hlt", "ud2", options(noreturn, nostack));
    }
}

#[cfg(role = "kernel")]
#[link_section = ".python_library"]
pub static LIBRARY: [u8; include_bytes!(env!("PYTHON_ZIP")).len()] =
    *include_bytes!(env!("PYTHON_ZIP"));
