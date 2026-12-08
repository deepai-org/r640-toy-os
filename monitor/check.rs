#[allow(dead_code)]
mod abi;
#[allow(dead_code)]
mod acpi;
mod channel;
#[test]
fn only_the_intended_peer_receives_each_message() {
    use channel::{Channels, Role::*};
    for (sender, endpoint, receiver, peer_endpoint, len) in [
        (Nic, 0, Kernel, 0, 80),
        (Kernel, 0, Nic, 0, 60),
        (Kernel, 1, App, 0, 14),
        (App, 0, Kernel, 1, 12),
    ] {
        let channels = Channels::new();
        assert!(channels.send(sender, endpoint, &[0xb5; 80][..len]));
        assert!(!channels.send(sender, endpoint, &[0; 80][..len]));
        let mut buffer = [0; 80];
        for role in [App, Nic, Kernel] {
            for ep in 0..3 {
                if role != receiver || ep != peer_endpoint {
                    assert_eq!(channels.receive(role, ep, &mut buffer), 0);
                }
            }
        }
        assert_eq!(channels.receive(receiver, peer_endpoint, &mut buffer), len);
        assert_eq!(&buffer[..len], &[0xb5; 80][..len]);
        assert_eq!(channels.receive(receiver, peer_endpoint, &mut buffer), 0);
    }
}
#[test]
fn unprivileged_endpoint_cannot_send_ethernet_or_choose_other_peer() {
    let c = channel::Channels::new();
    for ep in [0, 1, 2, u32::MAX] {
        assert!(!c.send(channel::Role::App, ep, &[0; 60]));
    }
    assert!(!c.send(channel::Role::App, 1, &[0; 12]));
    assert!(!c.send(channel::Role::Nic, 1, &[0; 14]));
}

#[allow(dead_code)]
mod memory;
#[allow(dead_code)]
mod vtd;
use memory::{Ept, Ram, DMA, ENTRY, MMIO, PAGE, STACK_TOP, TRANSFER};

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
        for address in [abi::REQUEST_WORD, abi::REPLY_WORD] {
            assert_eq!(ept.permissions(address), 0);
        }
        ept.bench_words(role, &RAM);
        assert_eq!(ept.permissions(abi::REQUEST_WORD), [1, 3, 0][i]);
        assert_eq!(ept.permissions(abi::REPLY_WORD), [3, 1, 0][i]);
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
        assert_eq!(ept.permissions(ENTRY), 5);
        assert_eq!(ept.permissions(TRANSFER), 3);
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
    use channel::{Channels, Role};
    let channels = Channels::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for seq in 1..=10_000u32 {
                let message = seq.to_le_bytes().repeat(3);
                while !channels.send(Role::App, 0, &message) {
                    std::thread::yield_now();
                }
            }
        });
        let mut buf = [0; 12];
        for seq in 1..=10_000u32 {
            while channels.receive(Role::Kernel, 1, &mut buf) == 0 {
                std::thread::yield_now();
            }
            assert_eq!(buf.as_slice(), seq.to_le_bytes().repeat(3));
        }
    });
}
