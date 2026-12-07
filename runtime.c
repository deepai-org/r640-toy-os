#include "toy.h"

void *memcpy(void *dst, const void *src, size_t n)
{
    for (size_t i = 0; i < n; i++)
        ((u8 *)dst)[i] = ((const u8 *)src)[i];
    return dst;
}
void *memset(void *dst, int value, size_t n)
{
    for (size_t i = 0; i < n; i++)
        ((u8 *)dst)[i] = (u8)value;
    return dst;
}

extern void ignore_nmi(void), fault_halt(void);
struct gate {
    u16 lo, cs;
    u8 ist, flags;
    u16 mid;
    u32 hi, zero;
};
static struct gate idt[256] ALIGNED(16);
void kernel(void)
{
    // Vector 2 is the non-maskable interrupt. Every other vector halts.
    // x86 stores the handler address in three pieces of each 16-byte gate.
    for (unsigned i = 0; i < 256; i++) {
        u64 addr = (u64)(i == 2 ? ignore_nmi : fault_halt);
        idt[i] = (struct gate){addr, 8, 0, 0x8e, addr >> 16, addr >> 32, 0};
    }
    struct __attribute__((packed)) {
        u16 limit;
        u64 base;
    } idtr = {sizeof(idt) - 1, (u64)idt};
    __asm__ volatile("lidt %0" ::"m"(idtr));
    run_nic();
}
