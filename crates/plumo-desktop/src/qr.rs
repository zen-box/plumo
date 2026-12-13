//! Pure-Rust QR code bitmap renderer for GPUI (used for Device Pairing & Recovery Key).

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{AnyElement, RenderImage, div, img, px};
use image::{Frame, ImageBuffer, Rgba};
use qrcode::{Color, QrCode};
use smallvec::smallvec;

/// Renders `data` into a crisp, high-contrast QR code element (`size_px × size_px`).
pub(crate) fn render_qr_element(data: &str, size_px: f32) -> Option<AnyElement> {
    let code = QrCode::new(data.as_bytes()).ok()?;
    let width = code.width();
    let quiet = 2usize;
    let total_mods = width + quiet * 2;
    let scale = ((size_px as usize) / total_mods).max(2);
    let img_px = (total_mods * scale) as u32;

    let mut buf =
        ImageBuffer::<Rgba<u8>, Vec<u8>>::from_pixel(img_px, img_px, Rgba([255, 255, 255, 255]));
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == Color::Dark {
                let px_x = (x + quiet) * scale;
                let px_y = (y + quiet) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        // BGRA8 black == RGBA8 black
                        buf.put_pixel(
                            (px_x + dx) as u32,
                            (px_y + dy) as u32,
                            Rgba([20, 20, 24, 255]),
                        );
                    }
                }
            }
        }
    }
    let render_img = Arc::new(RenderImage::new(smallvec![Frame::new(buf)]));
    Some(
        div()
            .p_1p5()
            .rounded_lg()
            .bg(gpui::white())
            .child(img(render_img).w(px(size_px)).h(px(size_px)))
            .into_any_element(),
    )
}
