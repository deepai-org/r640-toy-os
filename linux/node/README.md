# Precompiled Node.js HTTP server

This demo embeds the published x86-64 static Node.js v22.23.5 executable
from [yao-pkg/pkg-fetch v3.6](https://github.com/yao-pkg/pkg-fetch/releases/tag/v3.6).
The payload Dockerfile checks the release asset's SHA-256. The monitor loads the
static PIE into the Linux process VM, where musl applies its relocations.
Node runs the script in `http.js` with V8's JIT disabled and reads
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
configuration reserves 128 MiB of private high memory, uses one V8 pool
worker and caps V8 old space at 12 MiB. This demo exercises the HTTP server
and its startup path. General Node packages, asynchronous signal delivery,
native addons and the optimizing JIT require separate compatibility work.

The file server exposes the executable name and size for the runtime’s self-open during bootstrap. Reading the ELF through that descriptor returns EOPNOTSUPP.

For a quick payload test on the arm64 development VM, run
`sudo linux/node/check-qemu.sh /tmp/r640-node/node`. It starts QEMU user
mode as UID 65534 in a temporary filesystem and a private loopback network,
checks the file, 404, runtime version and overlapping clients, then exits.
This path uses the host Linux syscall implementation.

On December 8, 2026, R640 DV768M2 booted the production image with diagnostics
disabled. Clients on the LAN and over WireGuard both passed the file, version,
404 and overlapping-client checks. The production EFI SHA-256 was
`6dc3e6f780499d4e049e848d77486c169605c7e8dc9d003596d6adabe0948166`.
Normal PXE configuration was restored and compared byte-for-byte with its
pre-test snapshot after the transfer.
