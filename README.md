# R640 toy OS

A freestanding Rust hypervisor for a diskless Dell PowerEdge R640. UEFI PXE
loads one executable containing the monitor and three independently linked
x86-64 guests. After exiting boot services, the monitor takes control of the
boot CPU, enters Intel VMX root mode, and starts all three guests in VMX
non-root mode at CPL3. Only the monitor runs at ring 0. By default one core
schedules the three guests round-robin. Add `--build-arg SMP=1` to give the
NIC, kernel and app one physical core each on the boot socket. Use
`--build-arg SMP=cross` to put the application across the socket boundary
from the kernel. The monitor selects enabled ACPI processors using CPUID
topology, excludes SMT siblings, and starts the two secondary cores after
firmware exit. Each core owns its VMXON region, host stack, GDT, TSS and
active VMCS. Unsupported placement fails during startup.

| VM | Responsibility | Authority |
|---|---|---|
| Application | Decide how to answer UDP port 6400 | Receives an opaque request ID, payload length, and four-byte prefix. Returns the ID and four replacement bytes. |
| Kernel | Ethernet, ARP, IPv4, ICMP, and UDP | Exchanges Ethernet frames with the driver and application messages with the app. Keeps addresses and the payload suffix private. |
| NIC driver | Reset and poll the I350, manage DMA descriptors and packet buffers | Owns the I350 controller, including shared resets. Has read/write access to each present function’s BAR0 and one kernel endpoint. |

The monitor owns PCI configuration, VMCS state, EPT, VT-d, scheduling and
four single-message mailboxes. Guest code uses intercepted CPUID leaves to
send or receive. The monitor derives the caller from the active vCPU,
looks up its local endpoint, validates the message size, and copies through a
fixed page private to that guest. In the normal image there is no shared guest RAM or app-to-driver
endpoint. Full mailboxes drop new messages. The kernel retains one UDP reply
in progress.

## Isolation

Each guest has its own EPT root. Code pages are read/execute, mutable pages
are read/write, and all other guest addresses are unmapped. The monitor
intercepts port I/O, MSRs, exceptions and unrecognized guest calls. An
unexpected guest exit retires that VM. Retiring the driver also disables PCI
bus mastering.

The monitor locates the I350's DMA remapping hardware through ACPI DMAR.
It enumerates all functions at the selected PCI device and requires them to be
I350 functions 0–3 behind the same remapping unit. Each present function gets
its own requester context pointing to the same driver DMA domain. The monitor
installs those contexts and an empty interrupt-remapping table before enabling
bus mastering on the controller. PCI configuration remains monitor-owned.

In the driver VM, function N's BAR0 starts at guest address
`0x80000000 + N * 0x200000`. The monitor sizes each BAR with decoding
disabled and maps its implemented pages read/write and non-executable.
Absent functions and gaps are unmapped. The demo uses function zero for
traffic. Reserve the whole adapter for this VM because a controller reset can
affect every port. DMA reaches one descriptor page, eight receive pages and eight transmit
pages in the driver VM. Transmit buffers are
read-only to the device. Receive buffers are write-only on units supporting
zero-length reads on write-only pages. The device has no mapping for guest
code, IPC pages, application/kernel RAM or monitor memory.

This is experimental systems software. The firmware, CPU, monitor and NIC
hardware are trusted. The monitor claims the NIC's remapping unit. Other devices retain their
firmware configuration. Cache/timing side channels
and denial of network service by the NIC's owner are outside the design.

## Build and boot

Choose an unused IPv4 address reserved for the NIC MAC. This example uses 192.0.2.10.

    docker buildx build --build-arg TOY_IPV4=0xc000020a --output type=local,dest=out .

Docker cross-compiles the guests, tests their actual ELF layouts and channel
permissions, then builds the monitor. The only output is `out/toy.efi`.
The default address is 10.0.2.15. Select the EFI image for **only the test
machine's PXE MAC**. Once the transfer completes, restore the normal PXE selection. The
system stays in RAM until reset.

The current target is Intel x86-64 with firmware-enabled VMX outside SMX,
EPT, the VMX preemption timer, a supported legacy-mode VT-d unit with
interrupt remapping, and an I350 copper NIC (8086:1521, PCI segment zero,
function zero present, each BAR0 below 4 GiB and at most 2 MiB). Firmware must hand off the selected unit
with its translation engines inactive. The monitor refuses a firmware-reserved
DMA region on that unit. Use unsigned PXE only where the machine's boot policy
allows it, or sign the image with a trusted key.

## Test the running system

Run the probe from a machine on the same Ethernet LAN.

    python3 smoke.py SERVER_IP

The probe checks ICMP, UDP `ping` → `pong`, fresh `ping` + nonce →
`bare` + the same nonce, and rejection of an unsupported prefix. The largest
probe needs an unfragmented 1,432-byte IPv4 packet. The kernel drops fragments.

Build the diagnostic image to exercise application failure containment.

    docker buildx build --build-arg APP_FAULT_TEST=1 --build-arg TOY_IPV4=0xc000020a --output type=local,dest=fault .
    python3 smoke.py SERVER_IP --fault-test

The diagnostic sends a privileged instruction from the CPL3 guest, after first
checking normal service. UDP then stops and ICMP must continue. Boot the
normal image to restore the application. The normal image excludes the trigger.

## IPC benchmark

Build with `--build-arg IPC_BENCH=1` and one of the three placements above.
After the image boots, run `python3 bench.py SERVER_IP`. The reported APIC IDs
come from VM exits on the actual executing processors, in application, kernel,
NIC order. The UDP client starts batches and retrieves results. Both fenced
TSC reads are inside the kernel guest on the same processor, so the measurements
exclude network latency and need no synchronization between socket clocks.

The benchmark compares the regular 14-byte request and 12-byte reply, a
four-byte register send/receive hypercall, and a four-byte shared-memory
request/reply with either PAUSE or tight polling. The register and shared
methods carry the same nonzero sequence number. Copied messages also exercise
the normal application protocol. Only the benchmark image exposes two dedicated
shared pages between the kernel and application, one writable by each guest
and read-only to its peer. Neither page is mapped to the NIC or in its DMA
domain. The kernel is granted timestamp access only in this image. The caller
discards 32 warmups and reports min, median, p99 and max for 256 round trips
per batch. The client rotates method order across six batches per method.

### R640 measurements

Measured on a dual-socket Xeon Gold 6148. Each cell gives median / p99
round-trip latency in TSC ticks, summarized as the median of the six batch
statistics. APIC IDs are listed in application, kernel, NIC order.

| Method | One core (0, 0, 0) | Same socket (2, 8, 0) | Cross-socket (64, 8, 0) |
|---|---:|---:|---:|
| Regular copied message | 13,798 / 13,849 | 4,799 / 6,269 | 5,402 / 7,250 |
| Register word | 12,951 / 12,973 | 4,288 / 4,328 | 5,380 / 5,737 |
| Shared word, PAUSE | 16,387,663 / 16,388,261 | 533 / 651 | 1,444 / 1,909 |
| Shared word, tight polling | 16,387,491 / 16,387,981 | 536 / 572 | 1,482 / 2,172 |

Across sockets, PAUSE had the lowest median and p99 in every batch.
On separate cores within one socket, PAUSE and tight polling had similar
medians, and tight polling had the lowest p99. Both shared-word methods
use a dedicated core while polling. When guests time-share a core, a
hypercall gives the scheduler an immediate chance to run the peer. A shared
word alone leaves the peer waiting for timer-driven scheduling.

These results describe warm, synchronous kernel/application exchanges with
one outstanding request, under this VMM's scheduling policy. They do not
measure streaming throughput, idle-to-active wakeup, or packet-sized shared
buffers. [Per-batch results](benchmarks/r640-ipc.csv)

## Source and extension

- [Monitor entry and guest scheduling](monitor/mod.rs), [VMX controls](monitor/vmx.rs) and [register switch](monitor/switch.S).
- [EPT and ELF loader](monitor/memory.rs), [firmware/PCI discovery](monitor/platform.rs) and [VT-d domain](monitor/vtd.rs).
- [Monitor channel policy](monitor/channel.rs), [guest call ABI](monitor/abi.rs) and [guest transport](guest/link.rs).
- [Application](guest/app.rs), [kernel service](guest/kernel.rs), [packet processing](guest/net.rs) and [I350 driver](guest/nic.rs).

For another driver, add a separately linked guest and vCPU, its own RAM/EPT,
a kernel-to-driver protocol with explicit sizes, and only the device mappings
that role needs. A DMA-capable device needs its own requester domain with
explicit buffer permissions. Keep PCI configuration and the remapping tables
in the monitor. The current device assignment is static at boot.

Unsafe Rust is concentrated in firmware handoff, descriptor tables, privileged
instructions, ACPI reads, device register access, and the
guest-call boundary. The application, kernel packet parser and kernel service
forbid unsafe Rust. The older single-kernel design remains available at
commit `f178b18`.
