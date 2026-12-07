FROM --platform=linux/amd64 ubuntu:24.04 AS build
RUN apt-get update && apt-get install -y --no-install-recommends clang lld gnu-efi && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY toy.c .
RUN clang --target=x86_64-pc-windows-msvc -ffreestanding -fshort-wchar -mno-red-zone -fno-stack-protector -Os -Wall -Wextra -Werror -I/usr/include/efi -I/usr/include/efi/x86_64 -c toy.c -o toy.obj && \
    lld-link /subsystem:efi_application /entry:efi_main /nodefaultlib /machine:x64 /dynamicbase /fixed:no /timestamp:0 /out:toy.efi toy.obj
FROM scratch
COPY --from=build /src/toy.efi /
