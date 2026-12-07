// Polling, single-port driver for the Intel I350 and QEMU's 82576.
#include "toy.h"

enum { CTRL=0, STATUS=8, IMC=0xd8, RCTL=0x100, TCTL=0x400, TIPG=0x410,
       RXQ=0x2800, TXQ=0x3800, SRRCTL=0x280c, RAL=0x5400, RAH=0x5404 };
enum { COUNT=16, BUFSIZE=2048, ENABLE_QUEUE=1u<<25 };
struct rxdesc { u64 buffer; u32 status; u16 length, vlan; };
struct txdesc { u64 buffer; u32 command, status; };
_Static_assert(sizeof(struct rxdesc)==16 && sizeof(struct txdesc)==16, "descriptor size");
static volatile struct rxdesc rx[COUNT] ALIGNED(128);
static volatile struct txdesc tx[COUNT] ALIGNED(128);
static u8 received[COUNT][BUFSIZE] ALIGNED(4096), sending[COUNT][BUFSIZE] ALIGNED(4096);
static volatile u32 *mmio;

static void out32(u16 port, u32 value) { __asm__ volatile("outl %0,%1"::"a"(value),"d"(port)); }
static u32 in32(u16 port) { u32 v; __asm__ volatile("inl %1,%0":"=a"(v):"d"(port)); return v; }
static u32 pci(u32 dev, u32 reg) { out32(0xcf8,dev|reg); return in32(0xcfc); }
static void write_reg(u32 reg,u32 val) { mmio[reg/4]=val; }
static u32 read_reg(u32 reg) { return mmio[reg/4]; }
static void fence(void) { __asm__ volatile("mfence" ::: "memory"); }
static void relax(void) { __asm__ volatile("pause"); }
static void stop(void) { for (;;) __asm__ volatile("cli; hlt"); }

static void configure_queue(u32 reg, u64 base)
{
    write_reg(reg, (u32)base);
    write_reg(reg+4, base>>32);
    write_reg(reg+8, COUNT*16);
    write_reg(reg+0x10,0);
    write_reg(reg+0x18,0);
    write_reg(reg+0x28,ENABLE_QUEUE | (1<<16) | (1<<8) | 8);
    while (!(read_reg(reg+0x28)&ENABLE_QUEUE)) relax();
}

void run_nic(void)
{
    // Function zero is the physical first port. The PCI aperture is
    // established by platform enumeration; read it directly from hardware.
    u32 dev;
    for (dev=0x80000000; dev<0x81000000; dev+=0x800) {
        u32 id=pci(dev,0);
        if (id==0x15218086 || id==0x10c98086) break;
    }
    if (dev==0x81000000) stop();
    u32 bar=pci(dev,0x10);
    if ((bar&1) || !(bar&~15u) || ((bar&6)==4 && pci(dev,0x14))) stop();
    mmio=(volatile u32 *)(u64)(bar&~15u);
    u16 command=(u16)pci(dev,4)|0x406;
    __asm__ volatile("outw %0,%1"::"a"(command),"d"((u16)0xcfc));
    write_reg(IMC,~0u);
    write_reg(RCTL,0);
    write_reg(TCTL,0);
    u32 ctrl=read_reg(CTRL);
    write_reg(CTRL,ctrl | (1u<<26));
    (void)read_reg(STATUS);
    // Allow the device to reset and autoload its nonvolatile settings.
    u64 start=__builtin_ia32_rdtsc();
    while (__builtin_ia32_rdtsc()-start < 300000000) relax();
    while (read_reg(CTRL)&(1u<<26)) relax();
    write_reg(IMC,~0u);
    write_reg(CTRL,(read_reg(CTRL)|0x60)&~((1u<<3)|(1u<<11)|(1u<<12)));
    // The 82576 needs PHY autonegotiation restarted after MAC reset.
    if (pci(dev,0) == 0x10c98086) {
        write_reg(0x20, (1u<<26) | (1u<<21) | 0x1200);
    }
    u32 low=read_reg(RAL), high=read_reg(RAH);
    for (unsigned i=0;i<4;i++) mac[i]=low>>(8*i);
    mac[4]=high; mac[5]=high>>8;
    write_reg(RAH,high|(1u<<31));

    memset((void *)rx,0,sizeof(rx));
    memset((void *)tx,0,sizeof(tx));
    for (unsigned i=0;i<COUNT;i++) {
        rx[i].buffer=(u64)received[i];
        tx[i].buffer=(u64)sending[i];
        tx[i].status=1;
    }
    write_reg(SRRCTL,(1u<<25)|2); // advanced single-buffer, 2 KiB
    configure_queue(TXQ,(u64)tx);
    configure_queue(RXQ,(u64)rx);
    write_reg(TIPG,0x0060200a);
    write_reg(TCTL,(0x40<<12)|(15<<4)|0xa);
    write_reg(RCTL,(1u<<26)|(1u<<15)|2);
    fence();
    write_reg(RXQ+0x18,COUNT-1);

    unsigned ri=0, ti=0;
    for (;;) {
        if (!(rx[ri].status&1)) { relax(); continue; }
        fence();
        unsigned len=rx[ri].length;
        if ((rx[ri].status&2) && !(rx[ri].status&0x97000000u) && len<=BUFSIZE) {
            len=reply(received[ri],len);
            if (len && (tx[ti].status&1)) {
                memcpy(sending[ti],received[ri],len);
                tx[ti].command=0x2b300000u | len; // advanced data, EOP, FCS, RS
                tx[ti].status=len<<14;
                fence();
                ti=(ti+1)%COUNT;
                write_reg(TXQ+0x18,ti);
            }
        }
        rx[ri].buffer=(u64)received[ri];
        rx[ri].length=rx[ri].vlan=0;
        rx[ri].status=0;
        fence();
        write_reg(RXQ+0x18,ri);
        ri=(ri+1)%COUNT;
    }
}
