// Polling, single-port driver for the Intel I350 and QEMU's 82576.
#include "toy.h"

enum {
    CTRL = 0,
    STATUS = 8,
    IMC = 0xd8,
    RCTL = 0x100,
    TCTL = 0x400,
    TIPG = 0x410,
    RXQ = 0x2800,
    TXQ = 0x3800,
    SRRCTL = 0x280c,
    RAL = 0x5400,
    RAH = 0x5404
};
enum { RING_SLOTS = 16, BUFFER_SIZE = 2048, ENABLE_QUEUE = 1u << 25 };
struct rx_descriptor {
    u64 buffer;
    u32 status;
    u16 length, vlan;
};
struct tx_descriptor {
    u64 buffer;
    u32 command, status;
};
_Static_assert(sizeof(struct rx_descriptor) == 16 && sizeof(struct tx_descriptor) == 16,
               "descriptor size");
enum {
    QUEUE_BASE_HIGH = 4,
    QUEUE_BYTES = 8,
    QUEUE_HEAD = 0x10,
    QUEUE_TAIL = 0x18,
    QUEUE_CONTROL = 0x28,
    DESC_DONE = 1,
    RX_END_OF_PACKET = 2
};
#define RX_ERROR_MASK 0x97000000u
#define TX_DATA_EOP_FCS_REPORT 0x2b300000u
static volatile struct rx_descriptor rx[RING_SLOTS] ALIGNED(128);
static volatile struct tx_descriptor tx[RING_SLOTS] ALIGNED(128);
static u8 received[RING_SLOTS][BUFFER_SIZE] ALIGNED(4096),
    sending[RING_SLOTS][BUFFER_SIZE] ALIGNED(4096);
static volatile u32 *mmio;

static void out32(u16 port, u32 value)
{
    __asm__ volatile("outl %0,%1" ::"a"(value), "d"(port));
}
static u32 in32(u16 port)
{
    u32 v;
    __asm__ volatile("inl %1,%0" : "=a"(v) : "d"(port));
    return v;
}
static u32 read_pci_config(u32 device, u32 offset)
{
    out32(0xcf8, device | offset);
    return in32(0xcfc);
}
static void write_reg(u32 offset, u32 val)
{
    mmio[offset / 4] = val;
}
static u32 read_reg(u32 offset)
{
    return mmio[offset / 4];
}
static void fence(void)
{
    __asm__ volatile("mfence" ::: "memory");
}
static void relax(void)
{
    __asm__ volatile("pause");
}
static void stop(void)
{
    for (;;)
        __asm__ volatile("cli; hlt");
}

static void configure_queue(u32 offset, u64 ring_address)
{
    write_reg(offset, (u32)ring_address);
    write_reg(offset + QUEUE_BASE_HIGH, ring_address >> 32);
    write_reg(offset + QUEUE_BYTES, RING_SLOTS * 16);
    write_reg(offset + QUEUE_HEAD, 0);
    write_reg(offset + QUEUE_TAIL, 0);
    write_reg(offset + QUEUE_CONTROL, ENABLE_QUEUE | (1 << 16) | (1 << 8) | 8);
    while (!(read_reg(offset + QUEUE_CONTROL) & ENABLE_QUEUE))
        relax();
}

void run_nic(void)
{
    // Function zero is the physical first port. The PCI aperture is
    // established by platform enumeration; read it directly from hardware.
    u32 device;
    for (device = 0x80000000; device < 0x81000000; device += 0x800) {
        u32 id = read_pci_config(device, 0);
        if (id == 0x15218086 || id == 0x10c98086)
            break;
    }
    if (device == 0x81000000)
        stop();
    u32 bar = read_pci_config(device, 0x10);
    if ((bar & 1) || !(bar & ~15u) || ((bar & 6) == 4 && read_pci_config(device, 0x14)))
        stop();
    mmio = (volatile u32 *)(u64)(bar & ~15u);
    // Enable memory access and bus mastering, disable legacy pin interrupts.
    // read_pci_config leaves the command register selected for the 16-bit write.
    u16 command = (u16)read_pci_config(device, 4) | 0x406;
    __asm__ volatile("outw %0,%1" ::"a"(command), "d"((u16)0xcfc));
    write_reg(IMC, ~0u);
    write_reg(RCTL, 0);
    write_reg(TCTL, 0);
    u32 ctrl = read_reg(CTRL);
    write_reg(CTRL, ctrl | (1u << 26));
    (void)read_reg(STATUS);
    // Allow the device to reset and autoload its nonvolatile settings.
    u64 start = __builtin_ia32_rdtsc();
    while (__builtin_ia32_rdtsc() - start < 300000000)
        relax();
    while (read_reg(CTRL) & (1u << 26))
        relax();
    write_reg(IMC, ~0u);
    write_reg(CTRL, (read_reg(CTRL) | 0x60) & ~((1u << 3) | (1u << 11) | (1u << 12)));
    // The 82576 needs PHY autonegotiation restarted after MAC reset.
    if (read_pci_config(device, 0) == 0x10c98086) {
        write_reg(0x20, (1u << 26) | (1u << 21) | 0x1200);
    }
    // RAL and RAH hold the six bytes of the station MAC, least significant first.
    u32 low = read_reg(RAL), high = read_reg(RAH);
    for (unsigned i = 0; i < 4; i++)
        mac[i] = low >> (8 * i);
    mac[4] = high;
    mac[5] = high >> 8;
    write_reg(RAH, high | (1u << 31));

    memset((void *)rx, 0, sizeof(rx));
    memset((void *)tx, 0, sizeof(tx));
    for (unsigned i = 0; i < RING_SLOTS; i++) {
        rx[i].buffer = (u64)received[i];
        tx[i].buffer = (u64)sending[i];
        tx[i].status = DESC_DONE;
    }
    write_reg(SRRCTL, (1u << 25) | 2); // advanced single-buffer, 2 KiB
    configure_queue(TXQ, (u64)tx);
    configure_queue(RXQ, (u64)rx);
    write_reg(TIPG, 0x0060200a);
    write_reg(TCTL, (0x40 << 12) | (15 << 4) | 0xa);
    write_reg(RCTL, (1u << 26) | (1u << 15) | 2);
    fence();
    write_reg(RXQ + QUEUE_TAIL, RING_SLOTS - 1);

    // DD transfers ownership to the CPU. Fences order packet memory and the
    // MMIO tail writes that hand descriptors back to the device.
    unsigned rx_slot = 0, tx_slot = 0;
    for (;;) {
        if (!(rx[rx_slot].status & DESC_DONE)) {
            relax();
            continue;
        }
        fence();
        unsigned length = rx[rx_slot].length;
        if ((rx[rx_slot].status & RX_END_OF_PACKET) && !(rx[rx_slot].status & RX_ERROR_MASK) &&
            length <= BUFFER_SIZE) {
            length = build_reply(received[rx_slot], length);
            if (length && (tx[tx_slot].status & DESC_DONE)) {
                memcpy(sending[tx_slot], received[rx_slot], length);
                tx[tx_slot].command =
                    TX_DATA_EOP_FCS_REPORT | length; // advanced data, EOP, FCS, RS
                tx[tx_slot].status = length << 14;
                fence();
                tx_slot = (tx_slot + 1) % RING_SLOTS;
                write_reg(TXQ + QUEUE_TAIL, tx_slot);
            }
        }
        // RX writeback overwrites the buffer address. Rebuild the descriptor
        // before advertising this slot again, even when the packet was dropped.
        rx[rx_slot].buffer = (u64)received[rx_slot];
        rx[rx_slot].length = rx[rx_slot].vlan = 0;
        rx[rx_slot].status = 0;
        fence();
        write_reg(RXQ + QUEUE_TAIL, rx_slot);
        rx_slot = (rx_slot + 1) % RING_SLOTS;
    }
}
