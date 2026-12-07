#pragma once
#include <stdint.h>
#include <stddef.h>
typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;
#define ALIGNED(n) __attribute__((aligned(n)))
#define NORETURN __attribute__((noreturn))
#ifndef TOY_IPV4
#define TOY_IPV4 0x0a00020f
#endif
void fault_halt(void) NORETURN;
extern u8 mac[6];
void kernel(void) NORETURN;
// LGDT and LIDT both consume a 16-bit size-minus-one and a 64-bit address.
#pragma pack(push, 1)
struct table_register {
    u16 limit;
    u64 base;
};
#pragma pack(pop)
_Static_assert(offsetof(struct table_register, base) == 2 && sizeof(struct table_register) == 10,
               "x86 descriptor-table register layout");
void enter_kernel(u64 root, void *stack_top, const struct table_register *gdtr) NORETURN;
void run_nic(void) NORETURN;
// Edit a received Ethernet frame in place. Zero means discard; otherwise send
// exactly the returned byte count. The caller owns the packet buffer.
unsigned build_reply(u8 *frame, unsigned length);
void *memcpy(void *dst, const void *src, size_t n);
void *memset(void *dst, int v, size_t n);
