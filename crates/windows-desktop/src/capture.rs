//! Window capture (`PrintWindow(PW_RENDERFULLCONTENT)` + desktop BitBlt fallback),
//! overlay exclusion verification (`WDA_EXCLUDEFROMCAPTURE` + hide/`DwmFlush` fallback),
//! protected/DRM/black-frame detection, and stale-frame hashing.
//!
//! All pixel buffers remain strictly in RAM — ZERO disk writes.

use crate::window_enum::{
    get_extended_window_bounds, get_raw_window_rect, is_window_cloaked, u64_to_hwnd,
    verify_window_identity,
};
use acu_core::{AcuError, CaptureFrame, CaptureMethod, ErrorCode, PhysicalRect, WindowIdentity};
use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Mutex;
use std::time::Duration;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowDisplayAffinity, IsIconic, IsWindow, WDA_EXCLUDEFROMCAPTURE,
};

/// `PW_RENDERFULLCONTENT` (0x00000002): renders DirectComposition / Chromium / WPF / occluded windows.
const PW_RENDERFULLCONTENT_FLAG: u32 = 0x0000_0002;

/// RAII guard that ensures `hide_overlay_cb(false)` is always called even on early return.
struct OverlayHideGuard<'a> {
    cb: Option<&'a (dyn Fn(bool) + Send + Sync)>,
    hidden: bool,
}

impl<'a> OverlayHideGuard<'a> {
    fn new(cb: Option<&'a (dyn Fn(bool) + Send + Sync)>) -> Self {
        Self { cb, hidden: false }
    }

    fn hide_and_flush(&mut self) {
        if !self.hidden {
            if let Some(cb) = self.cb {
                cb(true);
                self.hidden = true;
                let _ = unsafe { DwmFlush() };
                std::thread::sleep(Duration::from_millis(16));
            }
        }
    }
}

impl Drop for OverlayHideGuard<'_> {
    fn drop(&mut self) {
        if self.hidden {
            if let Some(cb) = self.cb {
                cb(false);
            }
        }
    }
}

/// Verify whether every overlay HWND currently has `WDA_EXCLUDEFROMCAPTURE` active.
pub fn verify_overlay_display_affinity(overlay_hwnds: &[u64]) -> bool {
    if overlay_hwnds.is_empty() {
        return true;
    }
    for &raw in overlay_hwnds {
        let hwnd = u64_to_hwnd(raw);
        if hwnd.0.is_null() || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
            continue;
        }
        let mut affinity: u32 = 0;
        let ok = unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity).is_ok() };
        if !ok || (affinity & WDA_EXCLUDEFROMCAPTURE.0) == 0 {
            return false;
        }
    }
    true
}

/// Heuristic detector for DRM/protected content or failed capture black frames.
///
/// Returns `true` if:
/// - buffer is empty / size mismatch, OR
/// - >99.5% of sampled pixels are near-black (`r <= 2 && g <= 2 && b <= 2`), OR
/// - color variance across the frame is effectively zero AND luminance is near-black.
pub fn is_black_or_protected_frame(rgba: &[u8], width: u32, height: u32) -> bool {
    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || rgba.len() < expected_len {
        return true;
    }

    let total_pixels = (width as usize) * (height as usize);
    // Stride sampling for very large frames to keep latency sub-millisecond while remaining exact on small frames.
    let stride = (total_pixels / 40_000).max(1);
    let mut sampled: usize = 0;
    let mut near_black: usize = 0;
    let mut min_luma: u8 = 255;
    let mut max_luma: u8 = 0;

    let mut idx = 0usize;
    while idx < total_pixels {
        let off = idx * 4;
        let r = rgba[off];
        let g = rgba[off + 1];
        let b = rgba[off + 2];
        let luma = r.max(g).max(b);
        if luma <= 2 {
            near_black += 1;
        }
        min_luma = min_luma.min(luma);
        max_luma = max_luma.max(luma);
        sampled += 1;
        idx += stride;
    }

    if sampled == 0 {
        return true;
    }
    let black_ratio = near_black as f64 / sampled as f64;
    if black_ratio >= 0.995 {
        return true;
    }
    // Completely uniform near-black surface
    if max_luma.saturating_sub(min_luma) <= 1 && max_luma <= 4 {
        return true;
    }
    false
}

/// Compute SHA-256 hash of a raw RGBA frame for stale/identical frame detection.
pub fn compute_frame_hash(rgba: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(rgba);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Tracks consecutive frame hashes per target HWND to detect stale/frozen frames.
#[derive(Debug, Default)]
pub struct StaleFrameTracker {
    last: Mutex<Option<(u64, [u8; 32], u32)>>,
}

impl StaleFrameTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a newly captured frame and return `(is_identical_to_previous, consecutive_identical_count)`.
    pub fn record(&self, hwnd: u64, hash: [u8; 32]) -> (bool, u32) {
        if let Ok(mut guard) = self.last.lock() {
            if let Some((prev_hwnd, prev_hash, count)) = *guard {
                if prev_hwnd == hwnd && prev_hash == hash {
                    let next = count.saturating_add(1);
                    *guard = Some((hwnd, hash, next));
                    return (true, next);
                }
            }
            *guard = Some((hwnd, hash, 0));
        }
        (false, 0)
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.last.lock() {
            *guard = None;
        }
    }
}

/// Allocate a 32-bit top-down DIBSection and execute `draw_fn(mem_dc)` against it,
/// returning raw BGRA pixels `(width * height * 4)`.
unsafe fn capture_into_dib<F>(width: i32, height: i32, draw_fn: F) -> Result<Vec<u8>, AcuError>
where
    F: FnOnce(HDC) -> bool,
{
    if width <= 0 || height <= 0 {
        return Err(AcuError::new(
            ErrorCode::CaptureProtectedOrBlack,
            format!("Invalid capture dimensions {width}x{height}"),
        ));
    }

    let screen_dc = GetDC(None);
    if screen_dc.is_invalid() {
        return Err(AcuError::new(
            ErrorCode::InternalError,
            "GetDC(NULL) failed",
        ));
    }

    let mem_dc = CreateCompatibleDC(Some(screen_dc));
    if mem_dc.is_invalid() {
        let _ = ReleaseDC(None, screen_dc);
        return Err(AcuError::new(
            ErrorCode::InternalError,
            "CreateCompatibleDC failed",
        ));
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative height creates a top-down DIB (row 0 = top of image).
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: Default::default(),
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbmp_res = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0);

    let Ok(hbmp) = hbmp_res else {
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        return Err(AcuError::new(
            ErrorCode::InternalError,
            "CreateDIBSection failed",
        ));
    };

    if hbmp.is_invalid() || bits_ptr.is_null() {
        if !hbmp.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
        }
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        return Err(AcuError::new(
            ErrorCode::InternalError,
            "CreateDIBSection returned null pixel buffer",
        ));
    }

    let old_obj = SelectObject(mem_dc, HGDIOBJ(hbmp.0));
    let drawn = draw_fn(mem_dc);

    let byte_len = (width as usize) * (height as usize) * 4;
    let bgra = if drawn {
        std::slice::from_raw_parts(bits_ptr as *const u8, byte_len).to_vec()
    } else {
        Vec::new()
    };

    let _ = SelectObject(mem_dc, old_obj);
    let _ = DeleteObject(HGDIOBJ(hbmp.0));
    let _ = DeleteDC(mem_dc);
    let _ = ReleaseDC(None, screen_dc);

    if !drawn {
        return Err(AcuError::new(
            ErrorCode::CaptureProtectedOrBlack,
            "Win32 capture draw call returned false",
        ));
    }
    Ok(bgra)
}

/// Convert a BGRA buffer (possibly cropped from `raw_rect` to `target_rect`) into straight RGBA8.
fn crop_bgra_to_rgba(
    bgra: &[u8],
    raw_rect: PhysicalRect,
    target_rect: PhysicalRect,
) -> (u32, u32, Vec<u8>) {
    let raw_w = raw_rect.width().max(1) as usize;
    let raw_h = raw_rect.height().max(1) as usize;

    let crop_x = (target_rect.left - raw_rect.left).clamp(0, raw_w as i32) as usize;
    let crop_y = (target_rect.top - raw_rect.top).clamp(0, raw_h as i32) as usize;
    let out_w = (target_rect.width().max(1) as usize).min(raw_w.saturating_sub(crop_x).max(1));
    let out_h = (target_rect.height().max(1) as usize).min(raw_h.saturating_sub(crop_y).max(1));

    let mut rgba = vec![0u8; out_w * out_h * 4];
    for y in 0..out_h {
        let src_row = ((crop_y + y) * raw_w + crop_x) * 4;
        let dst_row = y * out_w * 4;
        for x in 0..out_w {
            let s = src_row + x * 4;
            let d = dst_row + x * 4;
            if s + 3 < bgra.len() {
                rgba[d] = bgra[s + 2]; // R
                rgba[d + 1] = bgra[s + 1]; // G
                rgba[d + 2] = bgra[s]; // B
                rgba[d + 3] = 255; // Opaque A
            }
        }
    }
    (out_w as u32, out_h as u32, rgba)
}

/// Capture the target window strictly in memory.
///
/// 1. Validates window identity, rejects minimized/cloaked/zero-size windows.
/// 2. Primary path: `PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT)` cropped precisely to
///    `DWMWA_EXTENDED_FRAME_BOUNDS` (works for DWM, Chromium, WPF, AND occluded background windows!).
/// 3. Fallback path: Desktop `BitBlt` with `WDA_EXCLUDEFROMCAPTURE` verification or hide-overlay + `DwmFlush`.
/// 4. Rejects DRM/protected black frames with `ErrorCode::CaptureProtectedOrBlack`.
pub async fn capture_window(
    identity: &WindowIdentity,
    overlay_hwnds: &[u64],
    hide_overlay_cb: Option<&(dyn Fn(bool) + Send + Sync)>,
) -> Result<CaptureFrame, AcuError> {
    verify_window_identity(identity)?;

    let hwnd = u64_to_hwnd(identity.hwnd);
    if unsafe { IsIconic(hwnd).as_bool() } || is_window_cloaked(hwnd) {
        return Err(AcuError::new(
            ErrorCode::WindowMinimizedOrCloaked,
            format!("Window 0x{:X} is minimized or cloaked", identity.hwnd),
        ));
    }

    let ext_bounds = get_extended_window_bounds(hwnd).ok_or_else(|| {
        AcuError::new(
            ErrorCode::WindowNotFound,
            "Failed to query window extended bounds",
        )
    })?;
    if ext_bounds.is_empty() {
        return Err(AcuError::new(
            ErrorCode::WindowMinimizedOrCloaked,
            "Target window has zero visual dimensions",
        ));
    }
    let raw_rect = get_raw_window_rect(hwnd).unwrap_or(ext_bounds);
    let wda_verified = verify_overlay_display_affinity(overlay_hwnds);
    let mut hide_guard = OverlayHideGuard::new(hide_overlay_cb);

    // Primary capture: PrintWindow(PW_RENDERFULLCONTENT) renders the target window directly
    // (excludes separate overlay windows AND captures occluded background windows cleanly).
    let pw_attempt = unsafe {
        capture_into_dib(raw_rect.width(), raw_rect.height(), |mem_dc| {
            PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT_FLAG)).as_bool()
        })
    };

    if let Ok(bgra) = pw_attempt {
        let (w, h, rgba) = crop_bgra_to_rgba(&bgra, raw_rect, ext_bounds);
        if !is_black_or_protected_frame(&rgba, w, h) {
            let hash = compute_frame_hash(&rgba);
            return Ok(CaptureFrame {
                width: w,
                height: h,
                rgba_pixels: rgba,
                capture_origin: ext_bounds,
                frame_hash_sha256: hash,
                used_overlay_hide_fallback: false,
                capture_method: CaptureMethod::PrintWindowRenderFullContent,
            });
        }
        tracing::warn!(
            hwnd = format_args!("0x{:X}", identity.hwnd),
            "PrintWindow(PW_RENDERFULLCONTENT) produced a black frame; trying desktop BitBlt fallback"
        );
    }

    // Fallback: Desktop BitBlt over ext_bounds. Ensure overlays are excluded!
    let mut used_hide_fallback = false;
    if !wda_verified {
        tracing::info!("WDA_EXCLUDEFROMCAPTURE not verified on all overlay HWNDs; hiding overlays + DwmFlush before BitBlt");
        hide_guard.hide_and_flush();
        used_hide_fallback = true;
    }

    let bitblt_res = unsafe {
        capture_into_dib(ext_bounds.width(), ext_bounds.height(), |mem_dc| {
            let desktop_dc = GetDC(None);
            if desktop_dc.is_invalid() {
                return false;
            }
            let ok = BitBlt(
                mem_dc,
                0,
                0,
                ext_bounds.width(),
                ext_bounds.height(),
                Some(desktop_dc),
                ext_bounds.left,
                ext_bounds.top,
                SRCCOPY,
            )
            .is_ok();
            let _ = ReleaseDC(None, desktop_dc);
            ok
        })
    };

    // Explicitly restore overlays as soon as BitBlt finishes.
    drop(hide_guard);

    let bgra = bitblt_res?;
    let (w, h, rgba) = crop_bgra_to_rgba(&bgra, ext_bounds, ext_bounds);
    if is_black_or_protected_frame(&rgba, w, h) {
        return Err(AcuError::new(
            ErrorCode::CaptureProtectedOrBlack,
            format!(
                "Captured frame for window 0x{:X} is solid black or DRM/display-affinity protected",
                identity.hwnd
            ),
        ));
    }

    let hash = compute_frame_hash(&rgba);
    Ok(CaptureFrame {
        width: w,
        height: h,
        rgba_pixels: rgba,
        capture_origin: ext_bounds,
        frame_hash_sha256: hash,
        used_overlay_hide_fallback: used_hide_fallback,
        capture_method: CaptureMethod::DesktopMonitorBitBlt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_frame_detector_catches_all_zero_and_protected_frames() {
        let black = vec![0u8; 64 * 64 * 4];
        assert!(is_black_or_protected_frame(&black, 64, 64));

        // Opaque pure black (alpha 255, rgb 0)
        let mut opaque_black = vec![0u8; 64 * 64 * 4];
        for px in opaque_black.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        assert!(is_black_or_protected_frame(&opaque_black, 64, 64));

        // Real textured content must pass
        let mut normal = vec![0u8; 64 * 64 * 4];
        for (i, px) in normal.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = (i % 200) as u8 + 30;
            px[1] = ((i / 64) % 200) as u8 + 30;
            px[2] = 180;
            px[3] = 255;
        }
        assert!(!is_black_or_protected_frame(&normal, 64, 64));
    }

    #[test]
    fn stale_frame_tracker_detects_identical_and_changed_frames() {
        let tracker = StaleFrameTracker::new();
        let h1 = compute_frame_hash(b"frame_a");
        let h2 = compute_frame_hash(b"frame_b");

        assert_eq!(tracker.record(0x100, h1), (false, 0));
        assert_eq!(tracker.record(0x100, h1), (true, 1));
        assert_eq!(tracker.record(0x100, h1), (true, 2));
        assert_eq!(tracker.record(0x100, h2), (false, 0));
    }
}
