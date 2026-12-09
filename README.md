# R640 toy OS

A freestanding Rust hypervisor for a diskless Dell PowerEdge R640. UEFI PXE
loads one executable containing the monitor, a resource-manager guest, and five
workload and service images. After exiting boot services, the monitor enters
Intel VMX root mode on the boot CPU. It starts the manager first in its own
VMCS and EPT at CPL3. The manager uses scheduling capabilities for the five
initial VM slots to query capacity and request each VM's vCPU count, affinity
and preemption timer. The monitor
checks each handle, core mask, timer value and device locality before it
starts the workload and service guests. The manager then joins the run queue on the boot core and parks.
Permanent vCPU retirement wakes it. It reads current counts through its scheduling
grants and can adjust the time slices applied on subsequent entries. It also
installs the initial wake-up connections for the UDP app and native web service.
After vCPU counts are fixed, it grants the socket service a reply handle for
each backed mailbox with an allocated recipient. At runtime it can grant or
revoke signal, wait and reply handles. Both operations
require a capability for the recipient namespace and the exact right being
transferred. A revoke leaves previously delivered signals and waits in effect. A Linux workload starts in VMX non-root ring 0 on a private
stack. Its shim builds argc, argv, envp and the auxiliary vector on the initial stack, then
enters the payload at ring 3. Linux workloads share its executable page and read-only launch data. The shim
selects each workload’s arguments and environment. Before entering userspace it
builds private PML4, PDPT and page-directory tables and switches CR3 to the
process root. Worker vCPUs use the same root. The bootstrap root maps only the supervisor pages required to enter the shim.
The process has its own leaf tables, still populated by the monitor. The monitor still handles syscall traps. By default the
scheduler dispatches vCPUs on five physical cores
(`SMP=pool`). The NIC stays on the core that owns its MMIO handle. The other
VMs can run on all five cores. Each Linux thread has its own VMCS, registers
and mailbox and shares its process's EPT. `SMP=1` pins each VM, `SMP=cross`
pins the UDP app on the other socket, and `SMP=0` time-shares the boot core.
`SMP_CORES` sizes the pool at build time (1–32 physical cores, default 5).
Pool mode selects enabled physical cores from the ACPI table across sockets.
`VM_CPU_MASKS` sets five comma-separated decimal core masks in pool mode
(app, kernel, NIC, web, Linux). With five cores the default is `31,31,1,31,31`; the NIC
requires mask 1. `VM_QUANTA` sets five positive VMX timer counts in
the same order, defaulting to 64000 each. The guest manager's `VM_VCPUS`
setting can request fewer vCPUs per image, in the same order. The monitor
initializes one VMCS per granted vCPU. Each image has its own ready bitmap.
The legacy Linux syscall implementation still ties runnable threads to its
allocated vCPU slots. The monitor excludes SMT siblings. Each core owns its VMXON region, host
stack, GDT and TSS.

On December 8, DV768M2 booted the runtime-manager build with four Linux vCPUs.
Ubuntu mawk printed `20000 4332280` and exited zero in 2.144 seconds. After
retirement the diagnostic query `diagnostics/guest_status.py ADDRESS --vcpus`
reported all three manager operations: wait, read remaining counts, and
update a quantum. These flags record accepted calls; they do not measure
the CPU time subsequently consumed by a vCPU.

A queue claim reserves a vCPU until it yields or retires. Each vCPU's
registers and VMCS have an independent ownership lock. Migration clears the
VMCS on the old core before publishing the vCPU, loads it on the new core,
and installs the new host state. Domain-switch speculation barriers run when
successive VM entries on a core belong to different VMs. The timer bounds a
turn. Guests yield a polling turn with PAUSE. The primary PAUSE-exiting
control works at CPL3. Intel's secondary PAUSE-loop threshold applies at CPL0.
The kernel guest checks its mailboxes in one pass and yields at the end of the
pass. This keeps a miss on an unrelated mailbox from delaying an RPC reply.
The UDP app and native web service park on a CPL3 HLT/RET stub when their
mailbox is empty. A kernel doorbell after message publication makes the
receiver runnable. A pending bit preserves a notification arriving just before
HLT. A Linux vCPU polls its reply mailbox for up to 40 µs once per submitted
RPC when the kernel guest can run concurrently on another core. It holds no
thread-group lock or translation permit during the spin. If the mailbox is
still empty, the monitor marks the vCPU parked, arms its endpoint and rechecks
publication. The kernel publishes its reply before checking that flag. An early
reply cancels sleep and a late reply clears the parked bit through a doorbell.
Futex wake and thread exit release matching waiters, and the boot core services
timed waits at millisecond resolution. Idle secondary cores supporting MWAIT
monitor the word containing the parked bits used to select runnable vCPUs.
Clearing a parked bit wakes them with the same store. The boot core and NIC
continue polling for external input.

Linux clone, futex queues and mailbox state share a per-VM lock. For page
permission changes the monitor closes Linux VM-entry admission, sends an NMI
IPI to cores holding an entry permit, and waits for them to exit. A preemption
timer also bounds a guest run if the IPI arrives just before entry. VPID is
disabled. Re-entry therefore uses current guest page tables, including the
selected write or execute mapping for V8 code. Other VMs retain their EPTs
and devices throughout.

| VM | Responsibility | Authority |
|---|---|---|
| Application | Decide how to answer UDP port 6400 | Receives an opaque request ID, payload length, and four-byte prefix. Returns the ID and four replacement bytes. |
| HTTP task | Serve `GET /` and `GET /echo/<token>` on TCP port 80 | Receives HTTP bytes and an opaque request ID from the kernel. Its only writable IPC page is the HTTP response page. |
| Linux HTTP process | Serve HTTP on port 8080 using static musl | Has private code, data and stack. The syscall proxy and kernel sibling share its socket mailboxes. |
| Kernel | Ethernet, ARP, IPv4, ICMP, UDP, and a TCP listener | Owns the TCP connection state and routes application bytes to the corresponding task. |
| NIC driver | Poll the I350 rings and manage packet buffers | Exclusive use of function zero’s RX/TX queues and one kernel endpoint. The monitor performs register writes. |

Each peer pair has two 4 KiB shared-memory pages, one written by each guest.
The NIC and kernel exchange Ethernet frames. The kernel and application exchange
14-byte UDP-service requests and 12-byte replies. A separate pair of pages carries HTTP requests and responses. EPT grants each peer read-only access to
the other side’s page. Each sender publishes its payload with a release store.
The receiver uses an acquire load, checks the length, copies into private memory
and acknowledges on its own page. Polls on empty or full channels execute x86
`PAUSE`. A full channel rejects a new send until the receiver acknowledges.
The VMM sets up the mappings at boot. All message transfers run in guest ring 3.

The Linux name here describes the system calls expected by guest programs.
The R640 boots this project's Rust monitor. The per-VM implementation lives
in `linux_compat/`, with the remaining syscall proxy in
`monitor/linux_syscalls.rs`. Programs built or packaged to run on that
interface live in `workloads/`.

## HTTP service

Run `curl --noproxy '*' http://SERVER_IP/` from a routed client. The body is
`Hello from the R640 userspace HTTP task.` A GET to `/echo/<token>` returns a
freshly supplied alphanumeric token (1–64 bytes). Unknown paths return 404
and unsupported methods return 405.

The [HTTP task](guests/http_service.rs) is a separate executable with its own VMCS, EPT
and private memory. The [kernel TCP listener](guests/tcp.rs) passes it request
bytes and accepts a bounded response tagged for that request. The task cannot
access Ethernet frames, PCI registers, DMA buffers or the UDP application's
mailboxes. Both new modules forbid unsafe Rust.

This toy listener handles one connection and one request at a time. A new SYN
can replace an unfinished connection. It buffers up to 1 KiB of request headers,
sends one response segment and closes. It is intended for small HTTP/1.x GETs
on the lab network. TLS, persistent connections and general TCP congestion
control are outside its scope.

The dedicated-core image was PXE-booted on a physical Dell R640. Clients on
the LAN and over WireGuard checked the root body, fresh nonce echoes, a request
split across two TCP writes, and the 404 and 405 responses. ICMP and the
existing UDP application passed on the same boot. Run `python3 diagnostics/network_smoke.py SERVER_IP`
to repeat the service checks.

## Static Linux executable on port 8080

The same guest can run Astral’s published static CPython with the standard-library HTTP server.
See the [upstream Python build and test instructions](workloads/python/README.md#published-static-cpython).

The [Node.js build](workloads/node/README.md) selects a precompiled static PIE and runs a JavaScript HTTP server using the Linux event-loop ABI.

The default Docker build emits `httpd`, a static x86-64 Linux ELF, alongside
`toy.efi`. The monitor embeds those same ELF bytes. The [server](workloads/musl_http_server/http_server.rs)
links to musl startup and POSIX socket functions. It contains no toy IPC code
or operating-system detection. On x86-64 Linux, run `./httpd` as an ordinary
user. On either system run `python3 diagnostics/network_smoke.py SERVER_IP --linux-only`.

The [Ubuntu grep and sed workloads](workloads/ubuntu_binaries/README.md) use the executable’s PT_INTERP path to start Ubuntu’s dynamic loader. The loader maps the workload’s shared libraries and resolves symbols inside the Linux guest.

For static executables, the loader maps ELF load segments with separate code and data rights,
enters at the ELF entry point and supplies a Linux initial stack with argv,
payload-specific environment and a small auxiliary vector. Virtualization keeps the task at CPL3.
With guest SYSCALL disabled, the monitor intercepts invalid-opcode exits,
recognizes the two syscall bytes only in executable private pages, reads the
Linux register arguments, and resumes at the next instruction. Other invalid
instructions retain the normal fault policy.

The [syscall proxy](monitor/linux_syscalls.rs) accepts these x86-64 Linux syscall numbers.
The [kernel sibling](guests/sockets.rs) owns descriptors, TCP state, blocking socket waits, the working directory and the reported stack limit.

| Handler | Allowed syscalls |
|---|---|
| Socket IPC | `poll(7)` for listener readability, `setsockopt(54)` for SO_REUSEADDR, `read(0)`, `write(1)`, `close(3)`, `socket(41)`, `accept(43)`, `sendto(44)` and `recvfrom(45)` for connected streams, `shutdown(48)` for the write half, `ioctl(16)` for FIONBIO, `bind(49)`, `listen(50)`, `getsockname(51)`, `accept4(288)` |
| Read-only files and stdio | `open(2)`, `stat(4)`, `fstat(5)`, `lseek(8)`, `readlink(89)`, `openat(257)`, `newfstatat(262)`, `getcwd(79)` for the fixed root, `writev(20)` for descriptor output, `fcntl(72)` for descriptor flags and socket blocking mode |
| Event loop | `epoll_create1(291)`, `epoll_ctl(233)`, `epoll_pwait(281)` with a null signal mask, `eventfd2(290)`, `pipe2(293)`, `dup(32)` for output console descriptors in single-process workloads |
| Process identity and signals | `getpid(39)`, `getuid(102)`, `getgid(104)`, `geteuid(107)`, `getegid(108)`, `rt_sigaction(13)` to store and query dispositions |
| Private memory and entropy | `mmap(9)` and `munmap(11)` for private anonymous storage, `mprotect(10)` for data and guard pages, `brk(12)`, `getrandom(318)` (up to 256 bytes per call) |
| Time | `clock_gettime(228)` for realtime and monotonic clocks, in milliseconds |
| Local thread setup | `arch_prctl(158)` with `ARCH_SET_FS`, `set_tid_address(218)` for the calling thread |
| Linux thread group | `clone(56)` for the pthread flag combination, `futex(202)` wait/wake and bitset variants, `gettid(186)`, `rt_sigprocmask(14)`, `prlimit64(302)` for the stack limit |
| Guest retirement | `exit(60)`, `exit_group(231)` |

The proxy also implements bounded positioned file I/O with `pread64(17)` and
`pwrite64(18)`, `mkdir(83)`, and `uname(63)` with a 390-byte output buffer.
The socket service supports `connect(42)`, `getpeername(52)`,
`getsockopt(55)` for SO_ERROR, and `select(23)` with up to 64 descriptors.
For select, each supplied fd set must fit in eight writable guest bytes.
The monitor checks that the kernel returns only requested read and write bits
and that their count agrees with the return value. These calls use the default
peer stop in a multi-vCPU Linux VM.

Other syscall numbers outside the implemented ABI return `-ENOSYS`. The proxy checks buffer permissions
on every private page before copying. A blocked accept or read yields the Linux
thread. The kernel sibling retains a bounded request and rechecks it on network
activity or close. Listener poll also observes a millisecond deadline on its
monitor-written request page. A nonblocking operation that would wait returns
`-EAGAIN`, including a connected recvfrom with MSG_DONTWAIT. An invalid
published reply completes the call with `-EIO`. A successful
read must carry exactly the returned byte count within the requested capacity.
Each of the four Linux thread slots has its own pair of mailboxes. Only the monitor and kernel sibling can access them. A missing reply stalls the calling thread. Other threads can continue unless they depend on it or on the same unresponsive service.

Each forwarded syscall takes a VM exit and a mailbox round trip, with copying
for buffer arguments. The shared-word benchmark measures a different operation.
End-to-end syscall latency has not been measured.

This ABI supports the statically linked server built here. It has one IPv4
stream listener bound to wildcard port 8080 and up to two accepted connections.
Reads and writes may complete partially. A write sends data on the open
connection. Each stream retains at most 1,024 unacknowledged bytes for retransmission. The kernel also exposes a read-only /www/hello.txt. Linux compatibility remains limited to the tested operations.

**Hardware verification.** The 9,272-byte `httpd` with SHA-256
`44db7f0de42120bfe1afcfb0a232b1ddd75758233dcf4df30a5de36e72d033e5`
ran on a physical R640 under Linux 6.8 as UID 1000. The exact same file
was embedded in the dedicated-core EFI image and served port 8080 on that
machine after PXE boot. Both runs passed the root body, random echo, split
request, 404 and 405 checks. The toy OS run also passed the native HTTP,
UDP and ICMP checks.

## Isolation

Each guest has its own EPT root. Code pages are read/execute, mutable pages
are read/write, and all other guest addresses are unmapped. The monitor
intercepts port I/O, MSRs, exceptions and unrecognized guest calls. An
unexpected guest exit retires that VM. Retiring the driver also disables PCI
bus mastering.

The EPT leaf encoder accepts a page from the guest's RAM, JIT backing, or an
assigned mailbox. Its permission type allows read, read/write, and read/execute.
Host tests walk the actual EPT hierarchy and guest page tables after each image
is built and after each generated Linux syscall. They compare each nonempty
leaf with the expected backing address, check mailbox permissions by role, and
check file and JIT aliases for simultaneous write and execute grants. These
checks cover the generated CPU translations. VT-d and VMCS setup have separate
trust assumptions and tests.

Before enabling NIC DMA, the VMM requires the I350 to be the only device on
a dedicated secondary bus directly below a PCIe root port. It locates the
port’s ACS v1 registers through ACPI MCFG, requires source validation,
translation blocking, request/completion redirection and upstream forwarding,
disables direct translated P2P, then reads back the control register. Boot
fails if this assignment cannot be verified. The current implementation
supports segment zero and ECAM in its uncached 2–4 GiB window.

The monitor locates the I350's DMA remapping hardware through ACPI DMAR.
It enumerates all functions at the selected PCI device and requires them to be
I350 functions 0–3 behind the same remapping unit. It sizes every present
BAR0 with decoding disabled and requires the R640 profile (aligned 1 MiB in
the 2–4 GiB device window). Only function zero gets a requester context and
bus mastering. The monitor installs an empty interrupt-remapping table.

No NIC register page or PCI configuration port is accessible from a guest.
The NIC VM prepares the descriptor rings, then invokes one private CPUID
leaf to start the two fixed queues once and read its MAC. Subsequent calls
can only advance an RX or TX tail to one of 16 slots. The monitor chooses
every register address, ring base, and control value. This removes the guest
path to EEPROM, flash, option-ROM and manageability registers. A compromised
driver can still transmit arbitrary frames or stop network service.

On the test R640, SMBIOS identifies PCI 19:00.0 as Integrated NIC 1.
iDRAC reported Dedicated selection and no failover for both current and
configured settings. This observation applies to that machine. The monitor
resets the adapter during startup, so reserve all four ports; installations
using shared-port management may lose connectivity during reset.

DMA reaches one descriptor page, eight receive pages and eight transmit
pages in the driver VM. Transmit buffers are
read-only to the device. Receive buffers are write-only on units supporting
zero-length reads on write-only pages. The device has no mapping for guest
code, IPC pages, application/kernel RAM or monitor memory.

This is experimental systems software. The firmware, CPU, monitor and NIC
hardware are trusted. The monitor claims the NIC's remapping unit. Other devices retain their
firmware configuration. DMA from a device on another remapping unit remains
a platform trust assumption. Firmware, the NIC’s initial NVM contents, the
PXE path and the loaded monitor must already be trustworthy at boot.

VM entry loads a fixed guest PAT and clears DEBUGCTL and PERF_GLOBAL_CTRL.
VM exit restores the host PAT and keeps performance counting disabled.
Ordinary local-APIC interrupts are masked by priority in this polling OS.
A confirmed physical NMI exit resumes the interrupted guest without advancing
RIP. An acknowledged APIC interrupt receives EOI only for the matching
in-service vector. Guest exceptions still retire the offending VM. The
monitor has no platform watchdog recovery service or general host NMI handler.

All guests trap RDTSC and RDPMC. Linux workloads with a packaged interpreter receive a millisecond-resolution virtual timestamp on RDTSC. While a Linux thread waits for socket readiness, a connection, or stream I/O,
the monitor updates `monotonic_ms` on that thread’s request page when it
checks for a reply and from the boot core while the timed socket wait is parked. The kernel sibling can read this millisecond clock for
timeouts and TCP handshake retries. It can observe when the monitor services
the wait. The last sample remains readable between waits.

The VMM requires IBRS and STIBP and applies
them on every participating CPU. Shared-core builds also require IBPB,
L1D_FLUSH and MD_CLEAR and issue IBPB and L1D_FLUSH before guest entry.
The latter command also clears MDS-affected buffers on the supported Intel
processors. Shared caches, memory bandwidth and timing through shared pages
or the network still permit side channels. See Intel’s
[guidance on microarchitectural buffers](https://www.intel.com/content/www/us/en/developer/articles/technical/software-security-guidance/technical-documentation/intel-analysis-microarchitectural-data-sampling.html).


## Build and boot

Choose an unused IPv4 address reserved for the NIC MAC. This example uses 192.0.2.10.

    docker buildx build --build-arg TOY_IPV4=0xc000020a --output type=local,dest=out .

Docker cross-compiles the guests, tests their actual ELF layouts and channel
permissions, then builds the monitor. The outputs are `out/toy.efi` and `out/httpd`.
The default address is 10.0.2.15. Select the EFI image for **only the test
machine's PXE MAC**. Once the transfer completes, restore the normal PXE selection. The
system stays in RAM until reset.

The current target is Intel x86-64 with firmware-enabled VMX outside SMX,
EPT, the VMX preemption timer, a supported legacy-mode VT-d unit with
interrupt remapping, and an I350 copper NIC (8086:1521, PCI segment zero,
function zero present, each BAR0 1 MiB in the 2–4 GiB device window). Firmware must hand off the selected unit
with its translation engines inactive. The monitor refuses a firmware-reserved
DMA region on that unit. Use unsigned PXE only where the machine's boot policy
allows it, or sign the image with a trusted key.

## Test the running system

Run the probe from a machine on the same Ethernet LAN.

    python3 diagnostics/network_smoke.py SERVER_IP

The probe checks ICMP, UDP `ping` → `pong`, fresh `ping` + nonce →
`bare` + the same nonce, and rejection of an unsupported prefix. The largest
probe needs an unfragmented 1,432-byte IPv4 packet. The kernel drops fragments.
On the tested WireGuard path to the R640, a 1,392-byte UDP payload echoed
successfully and 1,393 bytes timed out. Keep tunnel probes at or below
1,392 bytes including the four-byte application prefix (1,388 nonce bytes).
With ordinary IPv4 and UDP headers this makes a 1,420-byte IP packet.

Build the diagnostic image to exercise application failure containment.

    docker buildx build --target test-image --build-arg APP_FAULT_TEST=1 --build-arg TOY_IPV4=0xc000020a --output type=local,dest=fault .
    python3 diagnostics/network_smoke.py SERVER_IP --fault-test

The diagnostic sends a privileged instruction from the CPL3 guest, after first
checking normal service. UDP then stops and ICMP must continue. Boot the
normal image to restore the application. The normal image excludes the trigger.

On a fresh diagnostic boot, `python3 diagnostics/network_smoke.py SERVER_IP --ept-test` tests the
application's read-only view of the kernel request page. The attempted write
targets a reserved atomic canary in the request page. The kernel reports a positive verdict only if the
monitor observed a CPL3 EPT write violation at that exact guest physical
address with read-only EPT permissions. The probe checks the verdict before
and after the fault and checks that the surviving guests still answer ICMP.
The diagnostic status byte occupies a kernel-private page mapped read-only.
The normal build omits that mapping and the diagnostic requests.

On the R640, both the dedicated-core production build and the shared-core
diagnostic passed fresh UDP challenges over the VPN and LAN. The shared-core
diagnostic confirmed the peer-page write denial and continued answering ICMP
after retiring the app. Interrupt classification is covered by host tests;
physical watchdog NMI delivery was not exercised.

## Historical IPC benchmark

The [benchmark revision](https://github.com/deepai-org/r640-toy-os/tree/7b50991)
contains the original method comparison, client and reproduction instructions.
The shared-word microbenchmark timed a four-byte handshake. The current
transport also validates and copies variable-size messages.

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

These results were measured before the global run queue and doorbells, using
warm synchronous kernel/application exchanges with one outstanding request. They do not
measure streaming throughput, idle-to-active wakeup, or packet-sized shared
buffers. [Per-batch results](benchmarks/r640-ipc.csv)

## Source and extension

- [Monitor entry and guest scheduling](monitor/scheduler.rs), [VMX controls](monitor/vmx.rs) and [register switch](monitor/vcpu_switch.S).
- [EPT and ELF loader](monitor/memory.rs), [firmware/PCI discovery](monitor/platform.rs) and [VT-d domain](monitor/vtd.rs).
- [Shared-page format and message rules](ipc/mailboxes.rs) and [guest transport](guests/link.rs).
- [Application](guests/udp_ping.rs), [kernel service](guests/kernel_service.rs), [packet processing](guests/net.rs) and [I350 driver](guests/i350_driver.rs) with [monitor-side register access](monitor/nic_mmio.rs).

For another driver, add a separately linked guest and vCPU, its own RAM/EPT,
a kernel-to-driver protocol with explicit sizes, and only the device mappings
that role needs. A DMA-capable device needs its own requester domain with
explicit buffer permissions. Keep PCI configuration and the remapping tables
in the monitor. The current device assignment is static at boot.

### Unsafe Rust audit

At this revision the repository has 50 explicit Rust `unsafe` blocks by source
location. One is exclusive to the privileged-instruction fault diagnostic. Five belong
to the sample musl executable and are absent when an upstream binary replaces it. There are no mutable statics.
This inventory excludes assembly files, linker scripts and
dependencies.

| Boundary | Blocks | Operations |
|---|---:|---|
| Linux executable | 5 | Socket address, accept, borrowed read/write buffers, and owned descriptor close in the musl wrapper |
| Firmware entry and handoff | 12 | Firmware table and protocol access, boot-service calls, transition to the monitor |
| Platform discovery and PCI | 10 | Construct ECAM, ACS, BAR and DRHD windows, PCI configuration ports, configuration-table slice, ACPI root acquisition |
| Firmware ACPI memory | 1 | Make a byte slice after validating the physical range against a firmware descriptor |
| Monitor CPU support | 10 | Hardware entropy, Descriptor tables, control register, MSRs, entry and halt |
| Secondary CPU startup and APIC | 3 | Allocate and initialize trampoline pages from the linked assembly, construct the local APIC window |
| VMX | 3 | Checked VMX instruction macro, host task/interrupt descriptors, and register-switch assembly |
| Scheduler storage lock | 1 | Exclusive access after acquiring the atomic lock. Its separate Send-bound Sync implementation permits cross-core transfer. |
| Checked MMIO | 2 | Volatile integer read and write after checking the entire access and alignment |
| Clock and guest instructions | 3 | Monitor timestamp reader, guest panic trap, diagnostic privileged instruction |

IPC endpoints and their diagnostic canary are Rust atomic statics placed at
linker-checked addresses. EPT supplies the backing pages and permissions.
The scheduler, EPT builder, IPC and PCIe policy, interrupt decoder, VT-d
setup, NIC register logic and guest packet logic forbid unsafe Rust. The NIC
guest’s four DMA placement attributes live in [dma.rs](guests/dma.rs).
All volatile register transactions use [Mmio](src/mmio.rs); PCI/ACPI and APIC
discovery establish the device addresses. Bounds checks cannot authenticate a
firmware-supplied address or establish that a register value is appropriate.
Each MMIO handle stays on the core that acquired it. MSR reads accept a
closed register enum; optional VMX capability reads check hardware support first.
The application, kernel packet parser and kernel service also forbid unsafe Rust.
The older single-kernel design remains available at commit `f178b18`.


The Docker build runs the seeded [socket ABI and TCP fuzzer](guests/socket_fuzz.rs)
on the host in both ordinary and Dropbear/Bash configurations. It sends through
the actual IPC pages and kernel dispatch loop, seeds working TCP and shell
streams, then interleaves randomized requests, packet delivery, and timer
advances. The network inputs stay in the test process. Set the Docker build
arguments `SOCKET_FUZZ_SEED` (nonzero hexadecimal) and `SOCKET_FUZZ_ROUNDS`
to replay a run or explore a different input sequence.
