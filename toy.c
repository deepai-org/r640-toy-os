// Only this translation unit knows about EFI.
#include <efi.h>
#include "toy.h"

extern u64 pml4[512], pdpt[512], directories[8][512];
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
    if (pdpt[index])
        return 1;
    if (directories_used == sizeof(directories) / sizeof(directories[0]))
        return 0;
    u64 *directory = directories[directories_used++];
    pdpt[index] = (u64)directory | PAGE_PRESENT | PAGE_WRITE;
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
    memset(pml4, 0, sizeof(pml4));
    memset(pdpt, 0, sizeof(pdpt));
    directories_used = 0;
    // The first four GiB cover the supported NIC BAR. Also cover the image
    // wherever UEFI placed it: code, tables, stack and DMA buffers live there.
    for (unsigned i = 0; i < 4; i++)
        map_gib(i);
    u64 start = (u64)image->ImageBase, end = start + image->ImageSize;
    if (end < start || end > sizeof(pdpt) / sizeof(pdpt[0]) * GIB)
        return EFI_UNSUPPORTED;
    for (unsigned i = start >> 30; i <= (end - 1) >> 30; i++)
        if (!map_gib(i))
            return EFI_UNSUPPORTED;
    pml4[0] = (u64)pdpt | PAGE_PRESENT | PAGE_WRITE;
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
            enter_kernel((u64)pml4);
        if (status != EFI_INVALID_PARAMETER)
            return status;
    }
}
