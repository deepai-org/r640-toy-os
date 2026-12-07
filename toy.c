// Firmware-hosted x86-64 toy OS. Boot directly via UEFI IPv4 PXE.
#include <efi.h>
#include <efipxebc.h>

static EFI_GUID loaded_image = EFI_LOADED_IMAGE_PROTOCOL_GUID;
static EFI_GUID pxe_protocol = EFI_PXE_BASE_CODE_PROTOCOL_GUID;

EFI_STATUS EFIAPI efi_main(EFI_HANDLE image, EFI_SYSTEM_TABLE *system)
{
    EFI_BOOT_SERVICES *boot = system->BootServices;
    EFI_LOADED_IMAGE *loader;
    EFI_PXE_BASE_CODE_PROTOCOL *pxe;
    EFI_STATUS status = boot->HandleProtocol(image, &loaded_image, (void **)&loader);
    if (EFI_ERROR(status))
        return status;
    status = boot->HandleProtocol(loader->DeviceHandle, &pxe_protocol, (void **)&pxe);
    if (EFI_ERROR(status))
        return status;
    if (!pxe->Mode->Started || pxe->Mode->UsingIpv6)
        return EFI_NOT_READY;

    static EFI_PXE_BASE_CODE_IP_FILTER filter = { .Filters = EFI_PXE_BASE_CODE_IP_FILTER_STATION_IP };
    status = pxe->SetIpFilter(pxe, &filter);
    if (EFI_ERROR(status))
        return status;
    status = boot->SetWatchdogTimer(0, 0, 0, NULL);
    if (EFI_ERROR(status))
        return status;
    system->ConOut->OutputString(system->ConOut, L"Toy OS ready on UDP 6400\r\n");
    for (;;) {
        EFI_IP_ADDRESS peer, local = pxe->Mode->StationIp;
        UINT16 port = 6400, peer_port = 0;
        UINT8 message[4];
        UINTN size = sizeof(message);
        status = pxe->UdpRead(pxe, EFI_PXE_BASE_CODE_UDP_OPFLAGS_ANY_SRC_IP |
                              EFI_PXE_BASE_CODE_UDP_OPFLAGS_ANY_SRC_PORT,
                              &local, &port, &peer, &peer_port, NULL, NULL, &size, message);
        if (status == EFI_SUCCESS && size == 4 && message[0] == 'p' &&
            message[1] == 'i' && message[2] == 'n' && message[3] == 'g') {
            message[1] = 'o';
            pxe->UdpWrite(pxe, 0, &peer, &peer_port, NULL, &local, &port,
                          NULL, NULL, &size, message);
        }
        boot->Stall(1000);
    }
}
