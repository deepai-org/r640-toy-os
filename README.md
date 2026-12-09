# R640 toy OS

A freestanding Rust hypervisor for a diskless Dell PowerEdge R640. UEFI PXE
loads one executable containing the monitor and every guest image. The monitor
enters VMX root mode, starts a CPL3 resource-manager VM, and then runs each
service and workload in its own VM with its own EPT. Guests talk only through
shared 4 KiB mailbox pages that the monitor grants.

**Direction.** The monitor is shrinking toward a capability-checking
microhypervisor that only provides mechanisms. These are VMX entry and exit,
EPT page ownership with write-xor-execute, VT-d, CPU time and a few
capability-checked hypercalls. Policy moves to the resource-manager VM. Linux
compatibility moves to a ring-0 shim inside each workload VM. Some Linux
syscall handling still lives in the monitor today (`monitor/linux_syscalls.rs`,
`threads.rs`, `package.rs`).

The Linux name here describes the system calls expected by guest programs.
The R640 boots this project's Rust monitor. The per-VM implementation lives
in `linux_compat/`, with the remaining syscall proxy in
`monitor/linux_syscalls.rs`. Programs built or packaged to run on that
interface live in `workloads/`.

## Virtual machines

| VM | Runs | Authority |
|---|---|---|
| Resource manager | Decides vCPU counts, core masks, time slices and signal, wait and reply handles at runtime | Holds the root scheduling and namespace capabilities. The monitor checks every request. |
| NIC driver | Polls the Intel I350 rings | Function 0 RX/TX queues and DMA pages only. The monitor performs every register write. |
| Kernel guest | Ethernet, ARP, IPv4, ICMP, UDP, TCP, sockets, files and event loop | Owns network and descriptor state. Serves Linux syscalls over mailboxes. |
| UDP app / HTTP task | Port 6400 UDP service and port 80 HTTP service | One mailbox pair each with the kernel guest |
| Linux workload | Unmodified static or dynamic x86-64 Linux ELF | Private RAM. Ring-0 shim, payload at ring 3, up to four vCPUs. |
| Shell (optional) | Bash beside Dropbear for SSH (`LINUX_EXECUTABLE=dropbearmulti`) | Separate VM, one vCPU, one stream to the kernel guest |

Workloads that have run on hardware include nginx, Redis, SQLite, memcached,
HAProxy, curl, Bash over Dropbear SSH, CPython, Node.js with V8 JIT, and
Ubuntu's dynamically linked grep, sed and mawk. Each workload's README in
`workloads/*/` records the details and hardware results.

## Source map

**Boot and CPU support (`src/`)**

| File | Contents |
|---|---|
| `src/main.rs` | UEFI entry, memory map, ExitBootServices, handoff to the monitor |
| `src/cpu.rs` | GDT/IDT, control registers, MSR enums, IPIs, RDRAND, MONITOR/MWAIT |
| `src/smp.rs` | Starting the application processors (AP trampoline) and local APIC access |
| `src/mmio.rs` | `Mmio`, the only volatile device register accessor |
| `src/ticks.rs` | TSC calibration and the monitor clock |
| `src/monitor_entry.S` | Switch to the monitor's page tables and stack |

**Monitor, VMX root (`monitor/`)**

| File | Contents |
|---|---|
| `mod.rs` | Module list |
| `scheduler.rs` | Per-core run loop, VM exit dispatch (`step`), vCPU affinity |
| `vmx.rs`, `vmcs_fields.rs`, `vcpu_switch.S`, `ap_trampoline.S` | VMXON, VMCS setup and field encodings, register switch, AP entry |
| `interrupt.rs` | Decoding of NMI and exception exits |
| `runqueue.rs`, `rendezvous.rs`, `lock.rs` | Run queue and doorbells, stopping peer vCPUs, the storage lock |
| `topology.rs` | Core count and SMP mode, shared with the manager guest |
| `capability.rs` | Capability slots and rights in each VM's namespace |
| `allocation.rs`, `monitor/resource_manager_calls.rs` | Resource-manager hypercalls: vCPU counts, time slices, granting and revoking handles |
| `memory.rs` | Guest RAM, EPT construction, the anonymous page allocator, image loading |
| `memory/page_entries.rs` | Typed EPT leaves (R, RW, RX) and owned-page constructors |
| `memory/isolation_checks.rs` | EPT and guest page-table walker, run by tests and diagnostic builds |
| `page.rs` | Page-table type |
| `jit.rs` | V8 code range, keeping each JIT page either writable or executable |
| `ipc/mailboxes.rs` | Mailbox page format, roles and directions. Also compiled into guests. |
| `linux_syscalls.rs`, `threads.rs`, `package.rs`, `guests/kernel_requests.rs` | Linux syscall proxy, clone and futex, packaged file access, socket ABI numbers. Moving to the shim. |
| `vtd.rs` | VT-d context and DMA remapping tables |
| `platform.rs`, `acpi.rs`, `pcie.rs` | Boot-time ACPI, MCFG, DMAR and PCI discovery; ACS setup; NIC BARs |
| `nic_mmio.rs`, `monitor/nic_driver_calls.rs` | NIC register writes on the monitor side and the driver's call interface |
| `monitor_tests.rs`, `syscall_fuzz.rs` | Host tests and Linux syscall fuzzer |

**Guests (`guests/`)**, built by `guests/build_guests.sh` and linked by `guests/guest_layout.ld`

| File | Contents |
|---|---|
| `guest_main.rs` | Entry point; selects each role's modules |
| `link.rs` | Mailbox transport and the parking stub |
| `resource_manager.rs`, `scheduling_policy.rs` | Resource-manager guest and its default policy |
| `i350_driver.rs`, `dma.rs` | I350 driver and descriptor layout |
| `kernel_service.rs`, `net.rs`, `route.rs`, `tcp.rs` | Kernel service loop, packet processing, next hop, TCP |
| `sockets.rs`, `events.rs`, `files.rs`, `ram_file.rs`, `shell_io.rs` | Linux socket, epoll and file services; SSH-to-Bash stream |
| `udp_ping.rs`, `http_service.rs` | UDP app and HTTP task |
| `socket_fuzz.rs` | Host fuzzer for the socket ABI and TCP |

**Workloads (`workloads/`) and Linux compatibility**

| Path | Contents |
|---|---|
| `linux_compat/` | Ring-0 shim in each workload VM: process page tables, initial stack and auxiliary vector, launch |
| `musl_http_server/http_server.rs`, `musl_http_server/socket.rs` | Sample static musl HTTP server on port 8080 |
| `musl_http_server/build_musl_http_server.sh` | Build the sample musl HTTP server |
| `python/`, `node/`, `ubuntu_binaries/`, `server_binaries/` | Workload fixtures, build recipes, checks and hardware results |

**Other**

| Path | Contents |
|---|---|
| `diagnostics/network_smoke.py` | LAN probe for ICMP, UDP, HTTP and the fault diagnostics |
| `benchmarks/` | Historical IPC latency data |
| `Dockerfile` | Cross-compiles everything and runs all host tests and fuzzers |

## Build and boot

Choose an unused IPv4 address for the NIC. This example uses 192.0.2.10.

    docker buildx build --build-arg TOY_IPV4=0xc000020a --output type=local,dest=out .

The build runs the host tests and both socket-fuzz configurations, then emits
`out/toy.efi`. PXE-boot that image on the test machine's MAC only, then restore
the normal PXE selection. The system stays in RAM until reset.

Main build options:
- `LINUX_EXECUTABLE`: the Linux payload.
- `SMP`: `pool` (default), `1`, `cross` or `0`.
- `SMP_CORES`: number of cores in the pool.
- `VM_CPU_MASKS`, `VM_QUANTA`, `VM_VCPUS`: per-VM scheduling defaults applied by the manager.
- `LINUX_DIAGNOSTIC=1`: adds diagnostics. Never use it for tenants.

Requirements:
- Intel x86-64 with VMX, EPT, the preemption timer and VT-d with interrupt remapping.
- An I350 NIC alone below a PCIe root port that supports ACS.
- IBRS and STIBP. Shared-core builds also need IBPB, L1D_FLUSH and MD_CLEAR.

## Testing

    python3 diagnostics/network_smoke.py SERVER_IP                # ICMP, UDP, HTTP
    python3 diagnostics/network_smoke.py SERVER_IP --linux-only   # port 8080 workload

Diagnostic images:
- `--target test-image --build-arg APP_FAULT_TEST=1` checks that the faulting app VM is retired while the others keep running (`--fault-test`).
- `--ept-test` checks that an EPT write to a read-only page is denied.

## Isolation and trust

- Each VM has its own EPT. Leaves are typed R, RW or RX, so no page is writable and executable at once, including the file-backed and JIT views. The table walker checks ownership and permissions after image construction and after every fuzzed syscall.
- An unexpected exit retires only that VM. Port I/O, MSR, RDTSC and RDPMC accesses trap.
- The NIC is confined by VT-d and ACS to its own DMA pages, and no guest can access PCI configuration.
- Speculation barriers run when a core switches between VMs.
- Trusted components: the firmware, CPU, NIC hardware, the PXE path, the monitor, the resource-manager VM, and the kernel guest shared by all Linux workloads.
- Side channels through shared caches and timing remain.

All monitor and guest code outside the documented `unsafe` sites forbids unsafe
Rust. Clippy enforces `undocumented_unsafe_blocks`, `missing_safety_doc` and
`multiple_unsafe_ops_per_block`.

## License

GPL-2.0-only. See [LICENSE](LICENSE). Each source file carries an SPDX header.
