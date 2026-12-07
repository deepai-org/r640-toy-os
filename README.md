# R640 toy OS

A diskless x86-64 kernel in freestanding Rust, tested on a Dell PowerEdge R640. It answers
ARP, IPv4 ICMP echo, and UDP port 6400. The original firmware-hosted
version is available at tag `v0.1.0`.

UEFI downloads the executable and starts its loader. The loader gets the
memory map, calls `ExitBootServices`, and enters the kernel only on success.
The kernel installs its own stack, GDT, page tables and IDT, discovers the
NIC through PCI configuration space, resets it, and programs its RX/TX DMA
rings. All executable code, tables and packet buffers belong to this image.
There is no initrd, OS filesystem, firmware network protocol, UEFI runtime
call or other resident software dependency after handoff. The platform still
initializes the processor and RAM and assigns the PCI BAR before boot.

## Follow one boot and one packet

| Read in this order | What to look for |
|---|---|
| [main.rs](src/main.rs) · `efi_main` | An identity map gives each mapped virtual address the same physical address. The loader builds the map while firmware services are available. A successful `ExitBootServices` is the last firmware call. |
| [entry.S](entry.S) · `enter_kernel` | The CPU moves to the kernel stack, reloads its segment descriptors, switches address spaces with CR3, and calls the Rust kernel. The stack, page tables and segment descriptors are Rust statics. |
| [cpu.rs](src/cpu.rs) · `kernel` | Installs the interrupt descriptor table. Maskable interrupts stay off; the main loop checks the NIC directly. |
| [nic.rs](src/nic.rs) · `run` | Finds the Intel controller, resets it, and gives it two circular lists of descriptors. Each descriptor points to a packet buffer that the device can read or write directly (DMA). |
| [net.rs](src/net.rs) · `reply` | Reads the Ethernet type to distinguish ARP from IPv4. Inside IPv4, the protocol selects ICMP or UDP. The function edits the received frame in place and returns its reply length, or `None` to discard it. |

For example, follow a UDP `ping` through the loop in `src/nic.rs`. The NIC fills
a receive buffer and marks its descriptor done. The driver copies the frame
into a CPU-owned scratch buffer before `reply` changes the
payload to `pong`, addresses the reply to the sender, and updates the IPv4
checksum. If a transmit slot is free, the driver copies the reply into that
slot and advances the transmit tail to notify the NIC. It then returns the
receive slot to the NIC, ready for the next frame.

## Unsafe Rust inventory

| Source | Operations requiring an unsafe block |
|---|---|
| [Loader](src/main.rs) | Dereference the firmware tables, call `handle_protocol`, dereference the loaded-image interface, disable the watchdog, retrieve the memory map, exit boot services, enter the kernel. |
| [CPU](src/cpu.rs) | Call the assembly halt routine, call the assembly stack and page-table handoff, load the interrupt descriptor table with `lidt`. |
| [NIC](src/nic.rs) | Read PCI configuration space, write the PCI command register, read the timestamp counter during reset, read and write memory-mapped registers. |

The two unsafe functions are the firmware entry point and the CPU handoff.
Two mutable statics provide the firmware memory-map buffer and kernel stack.
The crate requires explicit blocks for unsafe operations even inside unsafe
functions. The packet parser forbids unsafe Rust.

Descriptors and DMA packet buffers use atomic integers. Correctness still
requires coherent identity DMA, a single controlling CPU, and observing the
device's completion and ownership rules. A 2 KiB stack buffer and one extra
receive-side copy keep device memory out of the parser's mutable slices.

## Build and test

Build the default QEMU image in Docker. Cargo targets `x86_64-unknown-uefi` with `#![no_std]`, no allocator, and locked dependencies. The loader uses `uefi-raw` for the firmware ABI. The assembly handoff remains in `entry.S`.

    docker buildx build --output type=local,dest=out .

On a Linux host with Python 3, QEMU x86 (with the igb device), and OVMF:

    python3 smoke.py out/toy.efi

The VM boots via a virtio PXE adapter. The test sends ARP and a fresh UDP
challenge over a **separate** Intel 82576 adapter. Only the native driver
can answer on that link.

## Physical machine

Use the first port of a supported Intel I350 copper NIC (8086:1521).
The driver uses PCI segment zero, function zero, a 32-bit MMIO aperture
and identity DMA. It runs one core, polls one queue and uses untagged
Ethernet. It does not configure an IOMMU or negotiate DHCP.

Choose an unused IPv4 address reserved for that MAC on the test LAN. Build
it into the image as a 32-bit number in network order. For example, for
192.0.2.10:

    docker buildx build --build-arg TOY_IPV4=0xc000020a --output type=local,dest=out .

Direct UEFI IPv4 PXE can load `out/toy.efi` with Secure Boot disabled or
a suitable trusted signature. Select it for the test port only and restore
the normal PXE selection after download. The running kernel stays active
until reset. The default build uses 10.0.2.15 for the isolated emulator.

## Verify from another machine

Run `ping SERVER_IP` for ICMP. On UDP 6400, four bytes `ping` return `pong`.
A longer datagram beginning with `ping` returns `bare` followed by the
original suffix. The following probe checks that a fresh nonce comes back:

    python3 - SERVER_IP <<'PY'
    import secrets, socket, sys
    with socket.socket(type=socket.SOCK_DGRAM) as s:
        s.settimeout(3)
        s.connect((sys.argv[1], 6400))
        nonce = secrets.token_bytes(16)
        s.send(b'ping' + nonce)
        assert s.recv(64) == b'bare' + nonce
        print('Bare-metal challenge passed')
    PY
