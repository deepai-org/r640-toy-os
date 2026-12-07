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
void enter_kernel(u64 root) NORETURN;
void run_nic(void) NORETURN;
// Edit a received Ethernet frame in place. Zero means discard; otherwise send
// exactly the returned byte count. The caller owns the packet buffer.
unsigned build_reply(u8 *frame, unsigned length);
void *memcpy(void *dst, const void *src, size_t n);
void *memset(void *dst, int v, size_t n);
