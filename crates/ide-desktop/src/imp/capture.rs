//! GDI screen/window capture → JPEG → base64 for the model.

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::RgbImage;
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

extern "system" {
    // user32!PrintWindow — declared directly so we don't need the Xps feature.
    // `PW_RENDERFULLCONTENT = 2` captures DWM-composited/Electron content.
    fn PrintWindow(hwnd: isize, hdc: isize, flags: u32) -> i32;
}

const MAX_WIDTH: u32 = 1600;
const JPEG_QUALITY: u8 = 80;

pub struct Captured {
    pub width: u32,
    pub height: u32,
    pub base64: String,
}

/// Capture a window (`Some(hwnd)`) or the whole virtual screen (`None`).
pub fn capture(hwnd: Option<isize>) -> Result<Captured, String> {
    let (x, y, width, height) = match hwnd {
        Some(hwnd) => {
            let mut rect = RECT::default();
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetWindowRect(
                    HWND(hwnd as *mut core::ffi::c_void),
                    &mut rect,
                )
            }
            .map_err(|err| err.message().to_string())?;
            (
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
            )
        }
        None => (
            unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) },
        ),
    };
    if width <= 0 || height <= 0 {
        return Err("window has no visible area".into());
    }

    let mut pixels: Vec<u8> = Vec::new();
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.0.is_null() {
            return Err("GetDC failed".into());
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.0.is_null() {
            ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleDC failed".into());
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
        if bitmap.0.is_null() {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleBitmap failed".into());
        }
        let old = SelectObject(mem_dc, bitmap);

        let drawn = if let Some(hwnd) = hwnd {
            // Prefer PrintWindow (works for occluded/background windows and
            // DWM-composited apps); fall back to a screen blit of its rect.
            let printed: BOOL = BOOL(PrintWindow(hwnd, mem_dc.0 as isize, 2));
            if printed.as_bool() {
                true
            } else {
                BitBlt(mem_dc, 0, 0, width, height, screen_dc, x, y, SRCCOPY).is_ok()
            }
        } else {
            BitBlt(
                mem_dc,
                0,
                0,
                width,
                height,
                screen_dc,
                x,
                y,
                SRCCOPY | CAPTUREBLT,
            )
            .is_ok()
        };

        if drawn {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // top-down rows
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buffer = vec![0u8; (width as usize) * (height as usize) * 4];
            let lines = GetDIBits(
                mem_dc,
                bitmap,
                0,
                height as u32,
                Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if lines > 0 {
                pixels = buffer;
            }
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
    }

    if pixels.is_empty() {
        return Err("screen capture returned no pixels".into());
    }

    // BGRA (with an unused alpha byte) → RGB.
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    let (pixels_bgra, _) = pixels.as_chunks::<4>();
    for pixel in pixels_bgra {
        rgb.push(pixel[2]);
        rgb.push(pixel[1]);
        rgb.push(pixel[0]);
    }
    let mut image = RgbImage::from_raw(width as u32, height as u32, rgb)
        .ok_or_else(|| "captured pixel buffer had the wrong size".to_string())?;
    let (out_w, out_h) = fit_within(image.width(), image.height(), MAX_WIDTH);
    if (out_w, out_h) != (image.width(), image.height()) {
        image =
            image::imageops::resize(&image, out_w, out_h, image::imageops::FilterType::Triangle);
    }
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode_image(&image)
        .map_err(|err| err.to_string())?;
    Ok(Captured {
        width: out_w,
        height: out_h,
        base64: base64::engine::general_purpose::STANDARD.encode(&jpeg),
    })
}

fn fit_within(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    if width <= max_width {
        return (width.max(1), height.max(1));
    }
    let scale = max_width as f32 / width as f32;
    (max_width, ((height as f32 * scale).round() as u32).max(1))
}
