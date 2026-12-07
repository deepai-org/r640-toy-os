// Polling, single-port driver for the Intel I350 and QEMU's 82576.
#include "toy.h"
#include <stdatomic.h>

// I350 register offsets are bytes from PCI BAR0; the controller uses 32-bit registers.
enum {
    CTRL = 0,
    STATUS = 8,
    MDIC = 0x20, // PHY management interface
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
// Advanced transmit descriptor, per Intel's CMD/DTYP layout.
enum {
    TX_DATA = 3u << 20,
    TX_END_OF_PACKET = 1u << 24,
    TX_INSERT_FCS = 1u << 25,
    TX_EXTENDED = 1u << 29,
    TX_REPORT_STATUS = 1u << 27
};
// PCI mechanism 1 uses a selector port and a separate data port.
enum { PCI_SELECTOR_PORT = 0xcf8, PCI_DATA_PORT = 0xcfc };
enum { PCI_I350 = 0x15218086, PCI_82576 = 0x10c98086, MAC_RESET = 1u << 26 };

static volatile struct rx_descriptor rx[RING_SLOTS] ALIGNED(128);
static volatile struct tx_descriptor tx[RING_SLOTS] ALIGNED(128);
static u8 received[RING_SLOTS][BUFFER_SIZE] ALIGNED(4096),
    sending[RING_SLOTS][BUFFER_SIZE] ALIGNED(4096);
static volatile u32 *mmio;

static u32 read_pci_config(u32 device, u32 offset)
{
    u32 value;
    __asm__ volatile("outl %0,%1" ::"a"(device | offset), "d"((u16)PCI_SELECTOR_PORT));
    __asm__ volatile("inl %1,%0" : "=a"(value) : "d"((u16)PCI_DATA_PORT));
    return value;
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
    atomic_thread_fence(memory_order_seq_cst); // Clang x86-64 emits MFENCE for this build.
}
static void relax(void)
{
    __asm__ volatile("pause");
}

static void configure_queue(u32 offset, u64 ring_address, unsigned ring_bytes)
{
    write_reg(offset, (u32)ring_address);
    write_reg(offset + QUEUE_BASE_HIGH, ring_address >> 32);
    write_reg(offset + QUEUE_BYTES, ring_bytes);
    write_reg(offset + QUEUE_HEAD, 0);
    write_reg(offset + QUEUE_TAIL, 0);
    // Write back after 1 descriptor, host threshold 1, prefetch threshold 8.
    write_reg(offset + QUEUE_CONTROL, ENABLE_QUEUE | (1 << 16) | (1 << 8) | 8);
    while (!(read_reg(offset + QUEUE_CONTROL) & ENABLE_QUEUE))
        relax();
}

void run_nic(void)
{
    // Function zero is the physical first port. The PCI aperture is
    // established by platform enumeration; read it directly from hardware.
    // PCI config mechanism 1: bit 31 enables access; bits 23:11 select bus and slot.
    u32 device, id;
    for (unsigned slot = 0;; slot++) {
        if (slot == 256 * 32) // all 256 buses, 32 slots per bus
            fault_halt();
        device = (1u << 31) | (slot << 11);
        id = read_pci_config(device, 0);
        if (id == PCI_I350 || id == PCI_82576)
            break;
    }
    u32 bar = read_pci_config(device, 0x10);
    // BAR0 low four bits encode type. A 64-bit BAR needs a zero high half
    // because the kernel maps the device window only below 4 GiB.
    if ((bar & 1) || !(bar & ~15u) || ((bar & 6) == 4 && read_pci_config(device, 0x14)))
        fault_halt();
    mmio = (volatile u32 *)(u64)(bar & ~15u);
    // Enable memory access and bus mastering, disable legacy pin interrupts.
    // read_pci_config leaves the command register selected for the 16-bit write.
    u16 command = (u16)read_pci_config(device, 4) | (1u << 10) | (1u << 2) | (1u << 1);
    __asm__ volatile("outw %0,%1" ::"a"(command), "d"((u16)PCI_DATA_PORT));
    write_reg(IMC, ~0u);
    write_reg(RCTL, 0);
    write_reg(TCTL, 0);
    u32 ctrl = read_reg(CTRL);
    write_reg(CTRL, ctrl | MAC_RESET);
    (void)read_reg(STATUS); // Flush the posted reset write before timing the delay.
    // Allow the device to reset and autoload its nonvolatile settings.
    // Delay in TSC ticks, followed by polling the self-clearing reset bit.
    u64 start = __builtin_ia32_rdtsc();
    while (__builtin_ia32_rdtsc() - start < 300000000)
        relax();
    while (read_reg(CTRL) & MAC_RESET)
        relax();
    write_reg(IMC, ~0u);
    // Enable auto-speed detection and link-up; clear link reset and forced speed/duplex.
    write_reg(CTRL, (read_reg(CTRL) | 0x60) & ~((1u << 3) | (1u << 11) | (1u << 12)));
    // The 82576 needs PHY autonegotiation restarted after MAC reset.
    if (id == PCI_82576) {
        // MDIC write to PHY 1, basic control register 0: enable and restart negotiation.
        write_reg(MDIC, (1u << 26) | (1u << 21) | 0x1200);
    }
    // RAL and RAH hold the six bytes of the station MAC, least significant first.
    u32 low = read_reg(RAL), high = read_reg(RAH);
    for (unsigned i = 0; i < 4; i++)
        mac[i] = low >> (8 * i);
    mac[4] = high;
    mac[5] = high >> 8;
    write_reg(RAH, high | (1u << 31));

    memset((void *)rx, 0, sizeof(rx));
    for (unsigned i = 0; i < RING_SLOTS; i++) {
        rx[i].buffer = (u64)received[i];
        tx[i].buffer = (u64)sending[i];
        tx[i].status = DESC_DONE;
    }
    write_reg(SRRCTL, (1u << 25) | (BUFFER_SIZE / 1024)); // advanced single-buffer, 2 KiB
    configure_queue(TXQ, (u64)tx, sizeof(tx));
    configure_queue(RXQ, (u64)rx, sizeof(rx));
    write_reg(TIPG, (6u << 20) | (8u << 10) | 10u); // IPGR2, IPGR1, IPGT gap timings
    // Collision distance 64, threshold 15, pad short frames, enable transmitter.
    write_reg(TCTL, (0x40 << 12) | (15 << 4) | 0xa);
    // Strip the CRC, accept broadcast (ARP), and enable the receiver.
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
                tx[tx_slot].command = TX_DATA | TX_EXTENDED | TX_END_OF_PACKET | TX_INSERT_FCS |
                                      TX_REPORT_STATUS | length;
                tx[tx_slot].status =
                    length << 14; // PAYLEN begins at bit 14 of the descriptor's last word.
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
