use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use std::ptr::{null, null_mut};

use tracing::debug;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW,
    ReleaseDC,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON, SHGetFileInfoW};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

use crate::process::types::IconImage;
use crate::win32::handle::{OwnedGdiObject, OwnedHIcon};
use crate::win32::strings::to_wide_null;

/// Extracts the small shell icon for `path` and converts it into straight RGBA8 pixels.
#[must_use]
pub fn extract_small_icon_rgba(path: &Path) -> Option<IconImage> {
    // Microsoft requires COM initialization on the calling thread prior to `SHGetFileInfoW`.
    // Guard with RAII so standalone callers (and multi-threaded tests) never hit `CO_E_NOTINITIALIZED`
    // races while threads already initialized as STA/MTA remain balanced.
    struct StaComGuard(bool);
    impl Drop for StaComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Matches successful `CoInitializeEx` (`S_OK` or `S_FALSE`) on this thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }
    // SAFETY: Standard per-thread STA COM initialization; balanced by `StaComGuard`.
    let com_hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    let _com_guard = StaComGuard(com_hr >= 0);

    // Serialize `SHGetFileInfoW` calls across threads: Windows' `shell32.dll` lazy-initializes
    // its process-global shell image list and can return `res != 0` with `hIcon == NULL` under
    // concurrent multi-threaded calls.
    static SHELL_ICON_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _shell_guard = SHELL_ICON_LOCK.lock();

    let wide_path = to_wide_null(path);
    let mut sfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    // SAFETY: `wide_path` is NUL-terminated UTF-16; `sfi` has exact size.
    let res = unsafe {
        SHGetFileInfoW(
            wide_path.as_ptr(),
            0,
            &mut sfi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SMALLICON,
        )
    };
    if res == 0 {
        return None;
    }
    let icon = OwnedHIcon::new(sfi.hIcon)?;
    drop(_shell_guard);
    hicon_to_rgba(icon.raw())
}

pub(super) fn hicon_to_rgba(
    hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
) -> Option<IconImage> {
    let mut info = ICONINFO {
        fIcon: 0,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: null_mut(),
        hbmColor: null_mut(),
    };
    // SAFETY: `hicon` is a valid `HICON`; `info` is valid output storage.
    if unsafe { GetIconInfo(hicon, &mut info) } == 0 {
        return None;
    }
    let color_bmp = OwnedGdiObject::new(info.hbmColor);
    let mask_bmp = OwnedGdiObject::new(info.hbmMask);

    let target_bmp = color_bmp.as_ref()?;
    let mut bmp: BITMAP = unsafe { std::mem::zeroed() };
    // SAFETY: `target_bmp` is a valid `HBITMAP`.
    if unsafe {
        GetObjectW(
            target_bmp.raw(),
            size_of::<BITMAP>() as i32,
            (&mut bmp as *mut BITMAP).cast::<c_void>(),
        )
    } == 0
    {
        return None;
    }

    let width = u32::try_from(bmp.bmWidth).ok()?;
    let height = u32::try_from(bmp.bmHeight).ok()?;
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return None;
    }

    // SAFETY: `GetDC(null)` returns the screen DC; released below.
    let hdc = unsafe { GetDC(null_mut()) };
    if hdc.is_null() {
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // Top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [unsafe { std::mem::zeroed() }],
    };

    let pixel_count = (width as usize) * (height as usize);
    let mut bgra = vec![0u8; pixel_count * 4];
    // SAFETY: `bgra` has exact size for top-down 32bpp `width x height` bitmap.
    let lines = unsafe {
        GetDIBits(
            hdc,
            target_bmp.raw(),
            0,
            height,
            bgra.as_mut_ptr().cast::<c_void>(),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };

    // Check if the icon actually carries an alpha channel; legacy icons store transparency in `hbmMask`.
    let has_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if lines > 0 && !has_alpha {
        if let Some(mask) = mask_bmp.as_ref() {
            let mut mask_bgra = vec![0u8; pixel_count * 4];
            // SAFETY: Reads mask bitmap with identical dimensions.
            let mask_lines = unsafe {
                GetDIBits(
                    hdc,
                    mask.raw(),
                    0,
                    height,
                    mask_bgra.as_mut_ptr().cast::<c_void>(),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            };
            if mask_lines > 0 {
                for (px, m) in bgra
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(mask_bgra.as_chunks::<4>().0)
                {
                    // White mask pixel => transparent; black mask pixel => opaque.
                    px[3] = if m[0] == 0 { 255 } else { 0 };
                }
            } else {
                for px in bgra.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        } else {
            for px in bgra.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        }
    }

    // SAFETY: Releases screen DC acquired above.
    unsafe {
        ReleaseDC(null_mut(), hdc);
    }

    if lines == 0 {
        debug!("GetDIBits returned 0 scanlines for icon");
        return None;
    }

    // Convert BGRA -> RGBA.
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }

    Some(IconImage {
        width,
        height,
        rgba: bgra,
    })
}
