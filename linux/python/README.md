# Static CPython bring-up

Build on the arm64 Docker development VM. The native CPython runs the
build-time generators. GCC cross-compiles the static x86-64 Linux executable.

    docker buildx build -f linux/python/Dockerfile --output type=local,dest=/tmp/toy-python linux/python

On x86-64 Linux with strace and sudo, run:

    linux/python/verify-linux.sh /tmp/toy-python/python /tmp/toy-python.trace

The verifier runs the interpreter as UID and GID 65534 inside a fresh
root containing only the executable. The frozen startup codecs allow the
interpreter to print 42 and exit zero. CPython still reports the missing
standard-library directories on stderr. The arithmetic check uses no files
from those directories.

The tested CPython 3.12.8 ELF is 6,969,896 bytes, SHA-256
`73af344598052fb34f647f5fa7a4e3dc669376fe0ca8b64b40e91f4685ed68d5`.
The native trace begins with two brk calls before ARCH_SET_FS.
The separately built probe-brk ELF checks the process break, touches both
ends of the newly allocated page, then shrinks the break and exits. It passed
on x86-64 Linux and under qemu-x86_64. Neither result exercises the toy OS.

The baseline musl image from commit 2276daf booted on DV768M2. The full LAN
smoke suite passed, including both HTTP services, UDP and ICMP. The Linux
HTTP suite also passed over WireGuard. Normal PXE configuration was restored
and compared byte-for-byte with its pre-test snapshot.
