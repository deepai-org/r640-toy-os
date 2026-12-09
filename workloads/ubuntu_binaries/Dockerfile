# SPDX-License-Identifier: GPL-2.0-only
FROM --platform=linux/amd64 ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391 AS ubuntu
RUN mkdir /payload && cp -L /usr/bin/grep /usr/bin/sed /lib64/ld-linux-x86-64.so.2 /lib/x86_64-linux-gnu/libc.so.6 /lib/x86_64-linux-gnu/libpcre2-8.so.0 /lib/x86_64-linux-gnu/libselinux.so.1 /lib/x86_64-linux-gnu/libacl.so.1 /payload/
FROM ubuntu AS bench
RUN mkdir /benchmark && cp -L /usr/bin/mawk /lib64/ld-linux-x86-64.so.2 /lib/x86_64-linux-gnu/libc.so.6 /lib/x86_64-linux-gnu/libm.so.6 /benchmark/
FROM scratch AS syscall-benchmark
COPY benchmark.files /files.list
COPY mawk.argv /
COPY --from=bench /benchmark/ /
FROM scratch
COPY files.list grep.argv sed.argv /
COPY --from=ubuntu /payload/ /
