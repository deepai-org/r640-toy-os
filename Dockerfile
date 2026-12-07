FROM --platform=linux/amd64 ubuntu:24.04 AS build
RUN apt-get update && apt-get install -y --no-install-recommends clang lld gnu-efi && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY toy.c toy.h nic.c net.c runtime.c entry.S ./
ARG TOY_IPV4=0x0a00020f
# Build a freestanding x64 EFI executable. The kernel provides its own runtime.
RUN clang --target=x86_64-pc-windows-msvc -ffreestanding -fshort-wchar -mno-red-zone -mgeneral-regs-only \
        -fno-stack-protector -DTOY_IPV4=$TOY_IPV4 -mno-stack-arg-probe -Os -Wall -Wextra -Werror \
        -I/usr/include/efi -I/usr/include/efi/x86_64 \
        -c toy.c nic.c net.c runtime.c entry.S && \
    lld-link /subsystem:efi_application /entry:efi_main /nodefaultlib /machine:x64 /dynamicbase /fixed:no \
        /timestamp:0 /out:toy.efi toy.o nic.o net.o runtime.o entry.o
FROM scratch
COPY --from=build /src/toy.efi /
