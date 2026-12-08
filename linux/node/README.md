# Precompiled Node.js HTTP server

This demo embeds the published x86-64 static Node.js v22.23.5 executable
from [yao-pkg/pkg-fetch v3.6](https://github.com/yao-pkg/pkg-fetch/releases/tag/v3.6).
The payload Dockerfile checks the release asset's SHA-256. The monitor loads the
static PIE into the Linux process VM, where musl applies its relocations.
Node runs the script in `http.js` and reads
`/www/hello.txt` through the kernel sibling. The script listens on TCP 8080.

Build from the repository root. Use an output directory outside the build
context. Set TOY_IPV4 to the guest IPv4 address in network byte order.

```sh
docker buildx build -o type=local,dest=/tmp/r640-node linux/node
docker buildx build --build-context linux-payload=/tmp/r640-node \
  --build-arg LINUX_EXECUTABLE=node --build-arg TOY_IPV4=0xc0a801fd \
  -o type=local,dest=/tmp/r640-node-efi .
cmp /tmp/r640-node/node /tmp/r640-node-efi/node
```

After booting the EFI image, check the runtime version in the response headers,
the served file, a missing file, and two overlapping HTTP connections.

```sh
curl -i http://192.168.1.253:8080/hello.txt
python3 linux/python/check-files.py 192.168.1.253 --overlap --node-version v22.23.5
```

The kernel sibling owns the bounded epoll, notification pipe and eventfd
tables. The monitor copies event records across the VM boundary. The Node
configuration sets the private heap address limit to 128 MiB, uses one V8 pool
worker and caps V8 old space at 12 MiB. This demo exercises the HTTP server
and its startup path. General Node packages, asynchronous signal delivery,
and native addons require separate compatibility work.

The file server exposes the executable name and size for the runtime’s self-open during bootstrap. Reading the ELF through that descriptor returns EOPNOTSUPP.

For a quick payload test on the arm64 development VM, run
`sudo linux/node/check-qemu.sh /tmp/r640-node/node`. It starts QEMU user
mode as UID 65534 in a temporary filesystem and a private loopback network,
forces V8 to optimize a function, verifies its result and optimization status,
then checks the file, 404, runtime version and overlapping clients.
This path uses the host Linux syscall implementation.

On December 8, 2026, R640 DV768M2 booted the earlier JIT-disabled production image with diagnostics
disabled. Clients on the LAN and over WireGuard both passed the file, version,
404 and overlapping-client checks. The production EFI SHA-256 was
`6dc3e6f780499d4e049e848d77486c169605c7e8dc9d003596d6adabe0948166`.
Normal PXE configuration was restored and compared byte-for-byte with its
pre-test snapshot after the transfer.

The Node image supports a sparse V8 code reservation at 256 MiB with 2 MiB
of physical backing. V8's code permission request prepares writable,
non-executable staging pages there. An instruction-fetch EPT exit invokes
the monitor's publication operation. The monitor switches the sole guest PTE
to a read/execute EPT mapping of that page. A later write faults and switches
the PTE back to writable staging. Each switch revokes the previous EPT leaf before installing the new grant.
A released page has neither grant. Each logical processor invalidates its cached
EPT translations on the next entry after a generation change.
The monitor obtains exclusive control over the Linux VM’s translations and
waits for peer vCPUs to exit before switching mappings. VPID is disabled and
the PTEs are non-global, so re-entry discards stale guest translations. The monitor keeps
ordinary heap, anonymous data, stacks and other guests outside this path.

Diagnostic Node images run `jit-check.js` before starting the HTTP server.
The optimization intrinsics are enabled only for that check. The diagnostic
image on R640 DV768M2 reported `V8 optimized result: 42`; the HTTP checks
then passed over WireGuard and the LAN.

On December 8, 2026, the six-core diagnostic image on DV768M2 recorded
1,976 completed translation rendezvous with active peers. The main Linux
vCPU ran on all six cores, and the NIC vCPU remained on core zero.

The five-core production EFI image (SHA-256
`09ca55b703cf456982f1652c9023ce41a9d713beef4f44fcd9b62f0e2d459c61`)
then booted through a one-time PXE override. Node v22.23.5 served overlapping
file and 404 requests over the LAN and WireGuard. The diagnostic query was
silent between successful UDP pings. Native HTTP and the 1,400-byte UDP nonce
echo passed on the LAN. The same large echo timed out over WireGuard.
The original PXE configuration was restored after the transfer.
