// Only this translation unit knows about EFI.
#include <efi.h>
#include "toy.h"

// One C object keeps each 4 KiB hardware table on its own page.
struct page_tables {
    u64 pml4[512], pdpt[512], directories[8][512];
};
_Static_assert(sizeof(u64[512]) == 4096, "one table per x86 page");
_Alignas(4096) struct page_tables tables;

_Alignas(16) static u8 kernel_stack[32 * 1024];
static const u64 gdt[] = {
    0,                      // Required null descriptor.
    0x00af9b000000ffffULL,  // Selector 8: readable 64-bit kernel code.
    0x00cf93000000ffffULL,  // Selector 16: writable kernel data.
};
static const struct table_register gdtr = {sizeof(gdt) - 1, (u64)gdt};
static u8 memory_map[256 * 1024] ALIGNED(16);
static unsigned directories_used;
enum {
    PAGE_PRESENT = 1,
    PAGE_WRITE = 2,
    PAGE_WRITE_THROUGH = 8,
    PAGE_CACHE_DISABLE = 16,
    PAGE_LARGE = 128
};
#define GIB (1ULL << 30)

// Identity-map a GiB with 2 MiB pages. MMIO windows are uncached.
static int map_gib(unsigned index)
{
    if (tables.pdpt[index])
        return 1;
    if (directories_used == sizeof(tables.directories) / sizeof(tables.directories[0]))
        return 0;
    u64 *directory = tables.directories[directories_used++];
    tables.pdpt[index] = (u64)directory | PAGE_PRESENT | PAGE_WRITE;
    for (unsigned i = 0; i < 512; ++i) {
        u64 base = ((u64)index << 30) + ((u64)i << 21);
        u64 flags = PAGE_PRESENT | PAGE_WRITE | PAGE_LARGE;
        if (base >= 2 * GIB && base < 4 * GIB)
            flags |= PAGE_CACHE_DISABLE | PAGE_WRITE_THROUGH;
        directory[i] = base | flags;
    }
    return 1;
}

EFI_STATUS EFIAPI efi_main(EFI_HANDLE handle, EFI_SYSTEM_TABLE *system)
{
    EFI_BOOT_SERVICES *boot = system->BootServices;
    EFI_LOADED_IMAGE *image;
    EFI_GUID loaded = EFI_LOADED_IMAGE_PROTOCOL_GUID;
    EFI_STATUS status = boot->HandleProtocol(handle, &loaded, (void **)&image);
    if (EFI_ERROR(status))
        return status;
    memset(tables.pml4, 0, sizeof(tables.pml4));
    memset(tables.pdpt, 0, sizeof(tables.pdpt));
    directories_used = 0;
    // The first four GiB cover the supported NIC BAR. Also cover the image
    // wherever UEFI placed it: code, tables, stack and DMA buffers live there.
    for (unsigned i = 0; i < 4; i++)
        map_gib(i);
    u64 start = (u64)image->ImageBase, end = start + image->ImageSize;
    if (end < start || end > sizeof(tables.pdpt) / sizeof(tables.pdpt[0]) * GIB)
        return EFI_UNSUPPORTED;
    for (unsigned i = start >> 30; i <= (end - 1) >> 30; i++)
        if (!map_gib(i))
            return EFI_UNSUPPORTED;
    tables.pml4[0] = (u64)tables.pdpt | PAGE_PRESENT | PAGE_WRITE;
    status = boot->SetWatchdogTimer(0, 0, 0, NULL);
    if (EFI_ERROR(status))
        return status;
    // Exit requires the key for the current map. If it changed, get a new
    // key and retry without allocating or logging between the two calls.
    for (;;) {
        UINTN size = sizeof(memory_map), key, descriptor_size;
        UINT32 version;
        status = boot->GetMemoryMap(&size, (EFI_MEMORY_DESCRIPTOR *)memory_map, &key,
                                    &descriptor_size, &version);
        if (EFI_ERROR(status))
            return status;
        status = boot->ExitBootServices(handle, key);
        if (status == EFI_SUCCESS)
            enter_kernel((u64)tables.pml4, kernel_stack + sizeof(kernel_stack), &gdtr);
        if (status != EFI_INVALID_PARAMETER)
            return status;
    }
}
