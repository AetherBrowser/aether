/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Linux window shape. Firefox and Chrome round the two top corners and leave the bottom square.

use std::sync::Arc;

use glow::HasContext as _;

/// Matches the Adwaita / GTK titlebar radius used on GNOME.
pub(crate) const RADIUS: f32 = 10.0;

pub(crate) fn border_color(visuals: &egui::Visuals) -> egui::Color32 {
    if visuals.dark_mode {
        egui::Color32::from_rgb(0x3a, 0x3a, 0x3a)
    } else {
        egui::Color32::from_rgb(0xdc, 0xdc, 0xdc)
    }
}

pub(crate) fn top_corner_radius() -> egui::CornerRadius {
    egui::CornerRadius {
        nw: RADIUS as u8,
        ne: RADIUS as u8,
        sw: 0,
        se: 0,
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

    /// Clear the pixels outside the two top corner arcs. Bottom corners stay square.
    pub(crate) fn clip_top_corners(&self, width: u32, height: u32, scale: f32) {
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
                self.clear_span(0, top, outside);
                self.clear_span(width - outside, top, outside);
            }

            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.enable(glow::BLEND);
        }
    }

    unsafe fn clear_span(&self, x: i32, y: i32, width: i32) {
        unsafe {
            self.gl.scissor(x, y, width, 1);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }
}
