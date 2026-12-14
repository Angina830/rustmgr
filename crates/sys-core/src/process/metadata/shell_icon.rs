use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use std::ptr::null_mut;

use tracing::debug;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW,
    ReleaseDC,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW,
};

use crate::process::types::IconImage;
use crate::win32::handle::{OwnedGdiObject, OwnedHIcon};
use crate::win32::strings::to_wide_null;

/// Extracts the 16×16 small icon directly from `path`'s PE resources (COM-free, without
/// initializing `shell32.dll` shell image lists) and converts it into straight RGBA8 pixels.
#[must_use]
pub fn extract_small_icon_rgba(path: &Path) -> Option<IconImage> {
    let wide_path = to_wide_null(path);
    let mut raw_icon: HICON = null_mut();
    let mut icon_id = 0u32;
    // SAFETY: `wide_path` is NUL-terminated UTF-16; `raw_icon` and `icon_id` are valid output
    // storage for `nIcons = 1`.
    let count = unsafe {
        PrivateExtractIconsW(
            wide_path.as_ptr(),
            0,
            16,
            16,
            &mut raw_icon,
            &mut icon_id,
            1,
            0,
        )
    };
    if count == 0 || count == u32::MAX {
        return None;
    }
    let icon = OwnedHIcon::new(raw_icon)?;
    hicon_to_rgba(icon.raw())
}

fn top_down_32bpp_bmi(width: u32, height: u32) -> BITMAPINFO {
    BITMAPINFO {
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
    }
}

fn combine_monochrome_masks_to_rgba(and_bgra: &[u8], xor_bgra: &[u8]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(and_bgra.len());
    for (and_px, xor_px) in and_bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(xor_bgra.as_chunks::<4>().0)
    {
        let and_one = and_px[0] != 0;
        let xor_one = xor_px[0] != 0;
        let pixel: [u8; 4] = match (and_one, xor_one) {
            (false, false) => [0, 0, 0, 255],
            (false, true) => [255, 255, 255, 255],
            (true, false) => [0, 0, 0, 0],
            (true, true) => [0, 0, 0, 255],
        };
        rgba.extend_from_slice(&pixel);
    }
    rgba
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

    let Some(target_bmp) = color_bmp.as_ref() else {
        // 1bpp monochrome icon (`hbmColor` is null): `hbmMask` is double-height with
        // the AND mask in the top half and the XOR mask in the bottom half.
        let mask = mask_bmp.as_ref()?;
        let mut bmp: BITMAP = unsafe { std::mem::zeroed() };
        // SAFETY: `mask` is a valid `HBITMAP`.
        if unsafe {
            GetObjectW(
                mask.raw(),
                size_of::<BITMAP>() as i32,
                (&mut bmp as *mut BITMAP).cast::<c_void>(),
            )
        } == 0
        {
            return None;
        }

        let width = u32::try_from(bmp.bmWidth).ok()?;
        let full_height = u32::try_from(bmp.bmHeight).ok()?;
        if width == 0 || full_height < 2 || !full_height.is_multiple_of(2) {
            return None;
        }
        let height = full_height / 2;
        if width > 256 || height > 256 {
            return None;
        }

        // SAFETY: `GetDC(null)` returns the screen DC; released below.
        let hdc = unsafe { GetDC(null_mut()) };
        if hdc.is_null() {
            return None;
        }

        let mut mask_bmi = top_down_32bpp_bmi(width, full_height);
        let full_pixels = (width as usize) * (full_height as usize);
        let mut mask_bgra = vec![0u8; full_pixels * 4];
        // SAFETY: `mask_bgra` has exact size for top-down 32bpp `width x full_height` bitmap.
        let lines = unsafe {
            GetDIBits(
                hdc,
                mask.raw(),
                0,
                full_height,
                mask_bgra.as_mut_ptr().cast::<c_void>(),
                &mut mask_bmi,
                DIB_RGB_COLORS,
            )
        };
        // SAFETY: Releases screen DC acquired above.
        unsafe {
            ReleaseDC(null_mut(), hdc);
        }

        if lines <= 0 || (lines as u32) < full_height {
            debug!(
                lines,
                full_height, "GetDIBits returned incomplete scanlines for monochrome icon"
            );
            return None;
        }

        let half_bytes = (width as usize) * (height as usize) * 4;
        let (and_bgra, xor_bgra) = mask_bgra.split_at(half_bytes);
        let rgba = combine_monochrome_masks_to_rgba(and_bgra, xor_bgra);
        return Some(IconImage {
            width,
            height,
            rgba,
        });
    };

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

    let mut bmi = top_down_32bpp_bmi(width, height);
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
            // Construct a fresh BITMAPINFO instead of reusing `bmi` mutated by the color GetDIBits call.
            let mut mask_bmi = top_down_32bpp_bmi(width, height);
            let mut mask_bgra = vec![0u8; pixel_count * 4];
            // SAFETY: Reads mask bitmap with identical dimensions.
            let mask_lines = unsafe {
                GetDIBits(
                    hdc,
                    mask.raw(),
                    0,
                    height,
                    mask_bgra.as_mut_ptr().cast::<c_void>(),
                    &mut mask_bmi,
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::CreateIcon;

    #[test]
    fn combine_monochrome_masks_maps_all_four_and_xor_states() {
        let and_bgra = [
            0, 0, 0, 0, // AND=0
            0, 0, 0, 0, // AND=0
            255, 255, 255, 0, // AND=1
            255, 255, 255, 0, // AND=1
        ];
        let xor_bgra = [
            0, 0, 0, 0, // XOR=0 -> opaque black
            255, 255, 255, 0, // XOR=1 -> opaque white
            0, 0, 0, 0, // XOR=0 -> transparent
            255, 255, 255, 0, // XOR=1 -> invert fallback (opaque black)
        ];
        let rgba = combine_monochrome_masks_to_rgba(&and_bgra, &xor_bgra);
        assert_eq!(
            rgba,
            [
                0, 0, 0, 255, // AND=0, XOR=0
                255, 255, 255, 255, // AND=0, XOR=1
                0, 0, 0, 0, // AND=1, XOR=0
                0, 0, 0, 255, // AND=1, XOR=1
            ]
        );
    }

    #[test]
    fn hicon_to_rgba_decodes_real_1bpp_monochrome_hicon() {
        // 16x16 1bpp monochrome icon (2 bytes per scanline, 32 bytes per plane).
        let mut and_bits = [0xFFu8; 32]; // Default transparent (AND=1, XOR=0)
        let mut xor_bits = [0x00u8; 32];
        // Row 0, first 4 pixels:
        // px0: AND=0, XOR=0 -> opaque black
        // px1: AND=0, XOR=1 -> opaque white
        // px2: AND=1, XOR=0 -> transparent
        // px3: AND=1, XOR=1 -> opaque invert fallback
        and_bits[0] = 0b0011_1111;
        xor_bits[0] = 0b0101_0000;

        // SAFETY: `and_bits` and `xor_bits` have exact size for 16x16 1bpp planes.
        let raw_icon = unsafe {
            CreateIcon(
                null_mut(),
                16,
                16,
                1,
                1,
                and_bits.as_ptr(),
                xor_bits.as_ptr(),
            )
        };
        let icon = OwnedHIcon::new(raw_icon).expect("CreateIcon must succeed for 1bpp icon");
        let img = hicon_to_rgba(icon.raw()).expect("1bpp monochrome HICON must decode");
        assert_eq!(img.width, 16);
        assert_eq!(img.height, 16);
        assert_eq!(img.rgba.len(), 16 * 16 * 4);
        assert_eq!(&img.rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&img.rgba[4..8], &[255, 255, 255, 255]);
        assert_eq!(&img.rgba[8..12], &[0, 0, 0, 0]);
        assert_eq!(&img.rgba[12..16], &[0, 0, 0, 255]);
    }
}
