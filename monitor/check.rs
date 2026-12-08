#[allow(dead_code)] // The host tests supply safe byte slices in place of firmware.
mod acpi;
#[allow(dead_code)]
mod channel;
#[allow(dead_code)]
mod memory;
mod pcie;
#[allow(dead_code)]
mod vtd;
use memory::{Ept, Ram, DMA, ENTRY, MMIO, PAGE, STACK_TOP};

#[test]
fn built_images_have_disjoint_private_pages_and_role_specific_permissions() {
    static RAM: [Ram; 3] = [const { Ram::new() }; 3];
    let images: [&[u8]; 3] = [
        include_bytes!(concat!(env!("GUEST_DIR"), "/app.elf")),
        include_bytes!(concat!(env!("GUEST_DIR"), "/kernel.elf")),
        include_bytes!(concat!(env!("GUEST_DIR"), "/driver.elf")),
    ];
    for (i, role) in [
        channel::Role::App,
        channel::Role::Kernel,
        channel::Role::Nic,
    ]
    .into_iter()
    .enumerate()
    {
        let mut ept = Ept::new();
        let bars = [
            (0x90000000, 128 * 1024),
            (0, 0),
            (0x91000000, 256 * 1024),
            (0, 0),
        ];
        let bar = (role == channel::Role::Nic).then_some(&bars);
        let dma = ept.init(&RAM[i], role, images[i], bar).unwrap();
        for (dir, perms) in
            channel::Direction::ALL
                .into_iter()
                .zip([[0, 1, 3], [0, 3, 1], [1, 3, 0], [3, 1, 0]])
        {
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
        assert_eq!(entry(0x2010) & 5, if i == 2 { 5 } else { 0 });
        for (f, &(_, size)) in bars.iter().enumerate() {
            assert_eq!(
                entry(0x7000 + 8 * f) & 0x85,
                if i == 2 && size != 0 { 0x85 } else { 0 }
            );
        }
        assert_eq!(
            ept.permissions(channel::TEST_REPORT),
            u64::from(role == channel::Role::Kernel && option_env!("APP_FAULT_TEST") == Some("1"))
        );
        assert_eq!(ept.permissions(ENTRY), 5);
        assert_eq!(ept.permissions(STACK_TOP - PAGE), 3);
        assert_eq!(ept.permissions(0), 0);
        for addr in (0..STACK_TOP).step_by(PAGE) {
            assert_ne!(ept.permissions(addr) & 6, 6, "writable executable page");
        }
        assert_eq!(ept.permissions(MMIO), if i == 2 { 3 } else { 0 });
        for (f, &(_, size)) in bars.iter().enumerate() {
            for off in (0..STACK_TOP).step_by(PAGE) {
                assert_eq!(
                    ept.permissions(MMIO + f * STACK_TOP + off),
                    if i == 2 && off < size { 3 } else { 0 }
                );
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
    assert_eq!(rx.receive(&mut buf), Some(12));
    assert_eq!(buf, [1; 12]);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for seq in 1..=10_000u32 {
                let bytes = seq.to_le_bytes().repeat(3);
                while !tx.send(&bytes) {}
            }
        });
        for seq in 1..=10_000u32 {
            while rx.receive(&mut buf).is_none() {}
            assert_eq!(buf.as_slice(), seq.to_le_bytes().repeat(3));
        }
    });
}
