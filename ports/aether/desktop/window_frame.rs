/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Linux/FreeBSD client frame. GNOME draws this through the Adwaita decorations.

use std::sync::Arc;

use glow::HasContext as _;

const RADIUS: f32 = 10.0;

pub(crate) fn border_color(visuals: &egui::Visuals) -> egui::Color32 {
    if visuals.dark_mode {
        egui::Color32::from_rgb(0x3a, 0x3a, 0x3a)
    } else {
        egui::Color32::from_rgb(0xdc, 0xdc, 0xdc)
    }
}

pub(crate) struct WindowFramePainter {
    gl: Arc<glow::Context>,
}

impl WindowFramePainter {
    pub(crate) fn new(gl: Arc<glow::Context>) -> Option<Self> {
        Some(Self { gl })
    }

    pub(crate) fn destroy(&self) {}

    pub(crate) fn clip_corners(&self, width: u32, height: u32, scale: f32) {
        let radius = (RADIUS * scale)
            .round()
            .min(width as f32 / 2.0)
            .min(height as f32 / 2.0) as i32;
        if width == 0 || height == 0 || radius <= 0 {
            return;
        }

        let width = width as i32;
        let height = height as i32;
        let radius_sq = radius * radius;

        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.disable(glow::BLEND);
            self.gl.disable(glow::STENCIL_TEST);
            self.gl.disable(glow::DEPTH_TEST);
            self.gl.disable(glow::CULL_FACE);
            self.gl.disable(glow::FRAMEBUFFER_SRGB);
            self.gl.color_mask(true, true, true, true);
            self.gl.clear_color(0.0, 0.0, 0.0, 0.0);
            self.gl.enable(glow::SCISSOR_TEST);

            for row in 0..radius {
                let dy = radius as f32 - (row as f32 + 0.5);
                let mut outside = 0;
                while outside < radius {
                    let dx = radius as f32 - (outside as f32 + 0.5);
                    if dx * dx + dy * dy <= radius_sq as f32 {
                        break;
                    }
                    outside += 1;
                }
                if outside <= 0 {
                    continue;
                }

                // glScissor origin is the bottom-left of the framebuffer.
                let top = height - 1 - row;
                let bottom = row;
                self.clear_span(0, top, outside);
                self.clear_span(width - outside, top, outside);
                self.clear_span(0, bottom, outside);
                self.clear_span(width - outside, bottom, outside);
            }

            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.enable(glow::BLEND);

            if std::env::var_os("AETHER_DUMP_CORNER").is_some() {
                dump_corner(&self.gl, width, height);
            }
        }
    }

    unsafe fn clear_span(&self, x: i32, y: i32, width: i32) {
        unsafe {
            self.gl.scissor(x, y, width, 1);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }
}

fn dump_corner(gl: &glow::Context, width: i32, height: i32) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DUMPED: AtomicBool = AtomicBool::new(false);
    if DUMPED.swap(true, Ordering::Relaxed) {
        return;
    }
    let size = 48.min(width).min(height);
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    unsafe {
        gl.read_pixels(
            width - size,
            height - size,
            size,
            size,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixels)),
        );
    }
    // read_pixels origin is bottom-left; flip so the saved image is top-down.
    let mut flipped = vec![0u8; pixels.len()];
    let stride = (size * 4) as usize;
    for row in 0..size as usize {
        let src = (size as usize - 1 - row) * stride;
        let dst = row * stride;
        flipped[dst..dst + stride].copy_from_slice(&pixels[src..src + stride]);
    }
    if let Some(image) = image::RgbaImage::from_raw(size as u32, size as u32, flipped) {
        let _ = image.save("/tmp/aether-corner.png");
        eprintln!("dumped /tmp/aether-corner.png");
    }
}
