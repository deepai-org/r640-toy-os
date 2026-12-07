// Only this translation unit knows about EFI.
#include <efi.h>
#include "toy.h"

extern u64 pml4[512], pdpt[512], directories[8][512];
static u8 map[256 * 1024] ALIGNED(16);
static unsigned used;

// Identity-map a GiB with 2 MiB pages. MMIO windows are uncached.
static int map_gib(unsigned index)
{
    if (index >= 512) return 0;
    if (pdpt[index]) return 1;
    if (used == 8) return 0;
    u64 *pd = directories[used++];
    pdpt[index] = (u64)pd | 3;
    for (unsigned i = 0; i < 512; ++i) {
        u64 base = ((u64)index << 30) + ((u64)i << 21);
        pd[i] = base | 0x83 | (base >= 0x80000000 && base < 0x100000000 ? 0x18 : 0);
    }
    return 1;
}

EFI_STATUS EFIAPI efi_main(EFI_HANDLE handle, EFI_SYSTEM_TABLE *system)
{
    EFI_BOOT_SERVICES *bs = system->BootServices;
    EFI_LOADED_IMAGE *image;
    EFI_GUID loaded = EFI_LOADED_IMAGE_PROTOCOL_GUID;
    EFI_STATUS s = bs->HandleProtocol(handle, &loaded, (void **)&image);
    if (EFI_ERROR(s)) return s;
    memset(pml4, 0, sizeof(pml4));
    memset(pdpt, 0, sizeof(pdpt));
    used = 0;
    for (unsigned i = 0; i < 4; i++) map_gib(i);
    u64 start = (u64)image->ImageBase, end = start + image->ImageSize;
    if (end < start || end > (1ULL << 39)) return EFI_UNSUPPORTED;
    for (unsigned i = start >> 30; i <= (end - 1) >> 30; i++)
        if (!map_gib(i)) return EFI_UNSUPPORTED;
    pml4[0] = (u64)pdpt | 3;
    s = bs->SetWatchdogTimer(0, 0, 0, NULL);
    if (EFI_ERROR(s)) return s;
    for (;;) {
        UINTN size = sizeof(map), key, stride;
        UINT32 version;
        s = bs->GetMemoryMap(&size, (EFI_MEMORY_DESCRIPTOR *)map, &key, &stride, &version);
        if (EFI_ERROR(s)) return s;
        s = bs->ExitBootServices(handle, key);
        if (s == EFI_SUCCESS) enter_kernel((u64)pml4);
        if (s != EFI_INVALID_PARAMETER) return s;
    }
}
