#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
set -eu
out=$1
mkdir -p "$out"
target=x86_64-unknown-linux-musl
lib=$(rustc --print target-libdir --target "$target")/self-contained
host=$(rustc -vV | sed -n 's/^host: //p')
ld=$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld
if [ "${2:-}" != shim ]; then
    rustc linux/httpd/httpd.rs --edition 2021 --target "$target" --crate-type staticlib -C panic=abort -C opt-level=z -C lto=fat -C relocation-model=static -o "$out/libhttp.a"
    "$ld" -flavor gnu -static --gc-sections -z separate-code --image-base=0x100000 -s -o "$out/httpd" "$lib/crt1.o" "$out/libhttp.a" "$lib/libc.a"
    readelf -lW "$out/httpd"
    exit 0
fi
rustc linux/shim/shim_main.rs --target x86_64-unknown-none --edition 2021 --crate-type lib --emit=obj -C opt-level=s -C relocation-model=static -C panic=abort -o "$out/shim.o"
"$ld" -flavor gnu -m elf_x86_64 --oformat=binary --gc-sections -T linux/shim/shim_layout.ld -o "$out/shim.bin" "$out/shim.o" "$lib/libc.a"
test "$(wc -c < "$out/shim.bin")" -eq 20480
