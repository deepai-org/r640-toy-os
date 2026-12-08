// A short hexadecimal boot/status code on the firmware framebuffer remains
// readable through iDRAC after boot services and the network have gone away.
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use uefi_raw::{protocol::console::GraphicsOutputProtocol, table::boot::BootServices, Status};
static BASE: AtomicUsize = AtomicUsize::new(0);
static STRIDE: AtomicUsize = AtomicUsize::new(0);
static ROW: AtomicUsize = AtomicUsize::new(0);
pub unsafe fn capture(boot: &BootServices) {
    let mut ptr = core::ptr::null_mut();
    if unsafe {
        (boot.locate_protocol)(
            &GraphicsOutputProtocol::GUID,
            core::ptr::null_mut(),
            &mut ptr,
        )
    } != Status::SUCCESS
        || ptr.is_null()
    {
        return;
    }
    let mode = unsafe { &*(*ptr.cast::<GraphicsOutputProtocol>()).mode };
    let info = unsafe { &*mode.info };
    let stride = info.pixels_per_scan_line as usize;
    let base = mode.frame_buffer_base as usize;
    if info.horizontal_resolution < 220
        || info.vertical_resolution < 256
        || stride < 220
        || !(1..1usize << 32).contains(&base)
        || stride
            .checked_mul(1024)
            .is_none_or(|s| s > mode.frame_buffer_size || s > (1usize << 32) - base)
    {
        return;
    }
    STRIDE.store(stride, Relaxed);
    BASE.store(base, Relaxed);
}
pub fn report(code: u32) {
    let base = BASE.load(Relaxed) as *mut u32;
    if base.is_null() {
        return;
    }
    let digit = [
        0x7b6f, 0x2492, 0x73e7, 0x73cf, 0x5bc9, 0x79cf, 0x79ef, 0x7249, 0x7bef, 0x7bcf, 0x7bed,
        0x59ae, 0x7927, 0x2b6e, 0x79e7, 0x79e4,
    ];
    let row = ROW.fetch_add(1, Relaxed) % 8;
    let stride = STRIDE.load(Relaxed);
    for index in 0..8 {
        let bits = digit[((code >> (28 - index * 4)) & 15) as usize];
        for y in 0..20 {
            for x in 0..16 {
                let white = x < 12 && (bits >> (14 - (y / 4 * 3 + x / 4))) & 1 != 0;
                let offset = (12 + row * 28 + y) * stride + 12 + index * 16 + x;
                unsafe {
                    base.add(offset)
                        .write_volatile(if white { 0xffffff } else { 0x182030 });
                }
            }
        }
    }
}
