#!/bin/sh
set -eu
out=$1
mkdir -p "$out"
for role in app kernel driver; do
    set --
    if [ "${APP_FAULT_TEST:-0}" = 1 ] && [ "$role" = app ]; then set -- --cfg app_fault_test; fi
    if [ "${IPC_BENCH:-0}" = 1 ]; then set -- "$@" --cfg ipc_bench; fi
    # layout.ld aligns guest addresses; --nmagic avoids padding the ELF file to match.
    rustc guest/main.rs "$@" --edition=2021 --target x86_64-unknown-none \
        --cfg "role=\"$role\"" -C panic=abort -C opt-level=z -C lto -C strip=symbols \
        -C relocation-model=static -C no-redzone=yes -C link-arg=--nmagic -C link-arg=-Tguest/layout.ld \
        -o "$out/$role.elf"
done
