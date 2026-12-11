//! The tray icon: a sun drawn in code (no resource compiler needed), white on
//! dark taskbars and black on light ones, at the exact size Windows asks for.

use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

/// Coverage (0..1) of the sun shape at a point, in a unit square.
fn inside(x: f32, y: f32, dim: bool) -> bool {
    let (cx, cy) = (0.5, 0.5);
    let (dx, dy) = (x - cx, y - cy);
    let r = (dx * dx + dy * dy).sqrt();
    let core = if dim { 0.17 } else { 0.21 };
    if r <= core {
        return true;
    }
    // Eight rays as rounded segments.
    let (r0, r1, half) = if dim { (0.30, 0.38, 0.055) } else { (0.31, 0.46, 0.06) };
    for k in 0..8 {
        let a = k as f32 * std::f32::consts::FRAC_PI_4;
        let (ux, uy) = (a.cos(), a.sin());
        let t = (dx * ux + dy * uy).clamp(r0, r1);
        let (px, py) = (ux * t, uy * t);
        let d = ((dx - px).powi(2) + (dy - py).powi(2)).sqrt();
        if d <= half {
            return true;
        }
    }
    false
}

/// Builds the icon. `dim` draws a smaller sun, used while all monitors are below a third.
pub fn sun(size: i32, white: bool, dim: bool) -> Option<HICON> {
    let size = size.clamp(16, 256);
    let n = size as usize;
    const SS: usize = 4;
    let mut pixels = vec![0u32; n * n];
    let rgb: u32 = if white { 0xFFFFFF } else { 0x000000 };
    for py in 0..n {
        for px in 0..n {
            let mut hits = 0;
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (px as f32 + (sx as f32 + 0.5) / SS as f32) / n as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) / n as f32;
                    if inside(x, y, dim) {
                        hits += 1;
                    }
                }
            }
            let a = (hits * 255 / (SS * SS)) as u32;
            pixels[py * n + px] = (a << 24) | rgb;
        }
    }
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let color: HBITMAP = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u32>(), n * n);
        let mask_bits = vec![0u8; n.div_ceil(16) * 2 * n];
        let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}
