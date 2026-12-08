#[allow(dead_code)] // The host tests supply safe byte slices in place of firmware.
mod acpi;
#[allow(dead_code)]
mod channel;
#[allow(dead_code)]
mod memory;
#[path = "../src/mmio.rs"]
#[allow(dead_code)]
mod mmio;
mod pcie;
#[allow(dead_code)]
mod vtd;
use memory::{Ept, Ram, DMA, ENTRY, PAGE, STACK_TOP};

#[test]
fn built_images_have_disjoint_private_pages_and_role_specific_permissions() {
    static RAM: [Ram; 5] = [const { Ram::new() }; 5];
    let images: [&[u8]; 5] = [
        include_bytes!(concat!(env!("GUEST_DIR"), "/app.elf")),
        include_bytes!(concat!(env!("GUEST_DIR"), "/kernel.elf")),
        include_bytes!(concat!(env!("GUEST_DIR"), "/driver.elf")),
        include_bytes!(concat!(env!("GUEST_DIR"), "/web.elf")),
        include_bytes!(env!("LINUX_HTTPD")),
    ];
    for (i, role) in [
        channel::Role::App,
        channel::Role::Kernel,
        channel::Role::Nic,
        channel::Role::Web,
        channel::Role::Linux,
    ]
    .into_iter()
    .enumerate()
    {
        let mut ept = Ept::new();
        assert_eq!(RAM[i].physical(0) % PAGE as u64, 0);
        let dma = ept.init(&RAM[i], role, images[i]).unwrap();
        for (dir, perms) in channel::Direction::ALL.into_iter().zip([
            [0, 1, 3, 0, 0],
            [0, 3, 1, 0, 0],
            [1, 3, 0, 0, 0],
            [3, 1, 0, 0, 0],
            [0, 3, 0, 1, 0],
            [0, 1, 0, 3, 0],
            [0, 1, 0, 0, 0],
            [0, 3, 0, 0, 0],
        ]) {
            assert_eq!(ept.permissions(dir.address()), perms[i]);
        }
        let entry = |address| {
            let mut bytes = [0; 8];
            RAM[i].read(address, &mut bytes);
            u64::from_le_bytes(bytes)
        };
        for pointer in [0x1000, 0x2000, 0x3000] {
            assert_eq!(entry(pointer) & 5, 5);
        }
        for addr in (0..STACK_TOP).step_by(PAGE) {
            assert_eq!(entry(0x6000 + addr / PAGE * 8) & 4 != 0, addr >= ENTRY);
        }
        assert_eq!(entry(0x2010), 0);
        for index in 1..512 {
            assert!(!ept.root_pointer_present(index));
        }
        assert_eq!(
            ept.permissions(channel::TEST_REPORT),
            u64::from(role == channel::Role::Kernel && option_env!("APP_FAULT_TEST") == Some("1"))
        );
        assert_eq!(ept.permissions(RAM[i].start(role).0 as usize), 5);
        assert_eq!(ept.permissions(STACK_TOP - PAGE), 3);
        assert_eq!(ept.permissions(0), 0);
        for addr in (0..STACK_TOP).step_by(PAGE) {
            assert_ne!(ept.permissions(addr) & 6, 6, "writable executable page");
        }
        if role == channel::Role::Linux {
            assert_eq!(ept.permissions(ENTRY), 1); // read-only ELF and program headers
            assert!(!RAM[i].user_range(ENTRY, 1, true));
            assert!(!RAM[i].user_range(0x1000, 1, false));
            assert!(!RAM[i].user_range(usize::MAX, 2, false));
            assert!(!RAM[i].user_range(STACK_TOP - 1, 2, true));
            assert!(RAM[i].user_range(STACK_TOP - 32, 32, true));
            for direction in channel::Direction::ALL {
                assert!(!RAM[i].user_range(direction.address(), 1, false));
            }
        }
        assert_eq!(ept.permissions(DMA), if i == 2 { 3 } else { 0 });
        assert_eq!(ept.permissions(DMA + dma), 0);
        for j in 0..i {
            assert!(RAM[i].physical(0).abs_diff(RAM[j].physical(0)) >= STACK_TOP as u64);
        }
    }
}

#[test]
fn concurrent_mailbox_preserves_sequence_and_payload() {
    use channel::{Direction, Endpoint, Page};
    let (app, kernel) = (Page::empty(), Page::empty());
    let tx = Endpoint {
        outbound: Direction::Response,
        own: &app,
        peer: &kernel,
    };
    let rx = Endpoint {
        outbound: Direction::Request,
        own: &kernel,
        peer: &app,
    };
    assert!(!tx.send(&[0; 14]));
    assert!(tx.send(&[1; 12]));
    assert!(!tx.send(&[2; 12]));
    let mut buf = [0; 12];
    assert_eq!(rx.receive(&mut buf), channel::Received::Message(12));
    assert_eq!(buf, [1; 12]);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for seq in 1..=10_000u32 {
                let bytes = seq.to_le_bytes().repeat(3);
                while !tx.send(&bytes) {}
            }
        });
        for seq in 1..=10_000u32 {
            while rx.receive(&mut buf) == channel::Received::Empty {}
            assert_eq!(buf.as_slice(), seq.to_le_bytes().repeat(3));
        }
    });
}

#[allow(dead_code)]
mod nic_abi;
#[test]
fn nic_calls_only_select_existing_queue_tails() {
    use nic_abi::*;
    for i in 0..16 {
        assert_eq!(decode_tail(1 + i), Some((Queue::Rx, i)));
        assert_eq!(decode_tail(17 + i), Some((Queue::Tx, i)));
    }
    for invalid in [0, 33, 255, 65536, u32::MAX] {
        assert_eq!(decode_tail(invalid), None);
    }
}

mod interrupt;
#[test]
fn host_interrupts_are_distinguished_from_guest_faults() {
    use interrupt::{decode, Interrupt};
    assert_eq!(decode(0, 0x8000_0202), Some(Interrupt::Nmi));
    assert_eq!(decode(1, 0x8000_00f1), Some(Interrupt::External(0xf1)));
    for (reason, info) in [
        (0, 0x202),
        (0, 0x8000_0302),
        (0, 0x8000_0306),
        (0, 0x8000_0b0e),
        (0, 0x8000_0203),
        (1, 0x8000_0202),
        (0, 0x8000_00f1),
        (0x8000_0000, 0x8000_0202),
    ] {
        assert_eq!(decode(reason, info), None);
    }
}

mod linux;
mod socket_abi;
// Host tests run the production syscall dispatcher without entering VMX.
mod vmx {
    pub fn linux_fs(_: u64) -> Option<()> {
        Some(())
    }
}
