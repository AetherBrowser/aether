/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Network tab UI — request list, expandable details, and timing waterfall.

use egui::{self, Color32, RichText};

use super::NetworkTimings;
use crate::devtools::panel::DevToolsPanel;
use crate::devtools::ui::utils::{contains_ignore_ascii_case, format_bytes, truncate_chars};

pub(crate) fn show(ui: &mut egui::Ui, panel: &mut DevToolsPanel) {
    egui::ScrollArea::horizontal()
        .id_salt("network_toolbar_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Clear").clicked() {
                    panel.state.network.clear();
                }
                let label = if panel.state.network.recording {
                    "⏸ Pause"
                } else {
                    "⏺ Record"
                };
                if ui.button(label).clicked() {
                    panel.state.network.recording = !panel.state.network.recording;
                }
                ui.separator();
                ui.add(
                    egui::TextEdit::singleline(&mut panel.state.network.search)
                        .hint_text("Filter URL…")
                        .desired_width(160.0),
                );
            });
        });

    ui.separator();

    let net = &mut panel.state.network;
    let search = net.search.as_str();
    let mut next_selected = net.selected;

    egui::ScrollArea::both()
        .id_salt("network_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.horizontal(|ui| {
                ui.label(RichText::new("  ").monospace());
                ui.label(RichText::new("Status").monospace().strong());
                ui.label(RichText::new("Method ").monospace().strong());
                ui.label(RichText::new("    Size").monospace().strong());
                ui.label(RichText::new("   Time").monospace().strong());
                ui.label(RichText::new("URL").monospace().strong());
            });

            for (idx, entry) in net.entries.iter().enumerate() {
                if !search.is_empty() && !contains_ignore_ascii_case(&entry.url, search) {
                    continue;
                }
                let status_color = match entry.status {
                    Some(s) if (200..300).contains(&s) => Color32::from_rgb(0x4C, 0xAF, 0x50),
                    Some(s) if (300..400).contains(&s) => Color32::from_rgb(0xFF, 0xC1, 0x07),
                    Some(s) if s >= 400 => Color32::from_rgb(0xF4, 0x43, 0x36),
                    Some(_) => Color32::from_rgb(0x4C, 0xAF, 0x50),
                    None => Color32::GRAY,
                };
                let is_expanded = next_selected == Some(idx);
                let tri = if is_expanded { "▾" } else { "▸" };

                let row_resp = ui.horizontal(|ui| {
                    ui.label(RichText::new(tri).monospace().strong());
                    match entry.status {
                        Some(code) => {
                            ui.label(
                                RichText::new(format!("{code:<6}"))
                                    .monospace()
                                    .color(status_color),
                            );
                        },
                        None => {
                            ui.label(RichText::new("—     ").monospace().color(status_color));
                        },
                    }
                    ui.label(RichText::new(format!("{:<7}", entry.method)).monospace());
                    ui.label(
                        RichText::new(format!("{:>8}", format_bytes(entry.body_size))).monospace(),
                    );
                    ui.label(
                        RichText::new(format!("{:>5}ms", entry.duration_ms as u64)).monospace(),
                    );
                    ui.label(RichText::new(&entry.url).monospace());
                });
                let click_resp = ui
                    .interact(
                        row_resp.response.rect,
                        ui.id().with(("net_row", idx)),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if click_resp.clicked() {
                    next_selected = if is_expanded { None } else { Some(idx) };
                }

                if is_expanded {
                    render_entry_details(ui, idx, entry);
                }
            }
        });

    net.selected = next_selected;
}

fn render_entry_details(ui: &mut egui::Ui, idx: usize, entry: &super::NetworkEntry) {
    egui::Frame::NONE
        .inner_margin(egui::Margin {
            left: 16,
            right: 16,
            top: 6,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);

            egui::Grid::new(("net_detail", idx))
                .striped(true)
                .show(ui, |ui| {
                    ui.label("Request ID");
                    ui.label(RichText::new(&entry.request_id).monospace());
                    ui.end_row();
                    ui.label("URL");
                    ui.label(RichText::new(&entry.url).monospace());
                    ui.end_row();
                    ui.label("Method");
                    ui.label(RichText::new(&entry.method).monospace());
                    ui.end_row();
                    ui.label("Status");
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            entry.status.map(|s| s.to_string()).unwrap_or_default(),
                            entry.status_text.as_deref().unwrap_or("")
                        ))
                        .monospace(),
                    );
                    ui.end_row();
                    if !entry.destination.is_empty() {
                        ui.label("Destination");
                        ui.label(RichText::new(&entry.destination).monospace());
                        ui.end_row();
                    }
                    if let Some(mime) = &entry.mime_type {
                        ui.label("MIME type");
                        ui.label(RichText::new(mime).monospace());
                        ui.end_row();
                    }
                    ui.label("XHR");
                    ui.label(if entry.is_xhr { "Yes" } else { "No" });
                    ui.end_row();
                    ui.label("From cache");
                    ui.label(if entry.from_cache { "Yes" } else { "No" });
                    ui.end_row();
                    ui.label("Duration");
                    ui.label(format!("{:.1} ms", entry.duration_ms));
                    ui.end_row();
                    ui.label("Size");
                    ui.label(format_bytes(entry.body_size));
                    ui.end_row();
                });

            if !entry.request_headers.is_empty() {
                egui::CollapsingHeader::new(RichText::new("Request Headers").strong())
                    .default_open(true)
                    .id_salt(("net_req", idx))
                    .show(ui, |ui| {
                        egui::Grid::new(("net_req_grid", idx))
                            .striped(true)
                            .show(ui, |ui| {
                                for (k, v) in &entry.request_headers {
                                    ui.label(RichText::new(k).monospace().strong());
                                    ui.label(RichText::new(v).monospace());
                                    ui.end_row();
                                }
                            });
                    });
            }
            if !entry.response_headers.is_empty() {
                egui::CollapsingHeader::new(RichText::new("Response Headers").strong())
                    .default_open(true)
                    .id_salt(("net_resp", idx))
                    .show(ui, |ui| {
                        egui::Grid::new(("net_resp_grid", idx))
                            .striped(true)
                            .show(ui, |ui| {
                                for (k, v) in &entry.response_headers {
                                    ui.label(RichText::new(k).monospace().strong());
                                    ui.label(RichText::new(v).monospace());
                                    ui.end_row();
                                }
                            });
                    });
            }

            if let Some(body) = &entry.request_body {
                egui::CollapsingHeader::new(RichText::new("Request Body").strong())
                    .default_open(false)
                    .id_salt(("net_payload", idx))
                    .show(ui, |ui| {
                        ui.label(RichText::new(body).monospace());
                    });
            }

            if let Some(body) = &entry.response_body {
                let title = if entry.response_is_base64 {
                    "Response Body (base64)"
                } else {
                    "Response Body (text)"
                };
                egui::CollapsingHeader::new(RichText::new(title).strong())
                    .default_open(false)
                    .id_salt(("net_resp_body", idx))
                    .show(ui, |ui| {
                        let preview = truncate_chars(body, 2000);
                        ui.label(RichText::new(preview).monospace());
                    });
            }

            if !entry.request_cookies.is_empty() {
                egui::CollapsingHeader::new(RichText::new("Request Cookies").strong())
                    .default_open(false)
                    .id_salt(("net_req_cookies", idx))
                    .show(ui, |ui| {
                        egui::Grid::new(("net_req_cookies_grid", idx))
                            .striped(true)
                            .show(ui, |ui| {
                                for c in &entry.request_cookies {
                                    ui.label(RichText::new(&c.name).monospace().strong());
                                    ui.label(RichText::new(&c.value).monospace());
                                    ui.end_row();
                                }
                            });
                    });
            }
            if !entry.response_cookies.is_empty() {
                egui::CollapsingHeader::new(
                    RichText::new("Response Cookies (Set-Cookie)").strong(),
                )
                .default_open(false)
                .id_salt(("net_resp_cookies", idx))
                .show(ui, |ui| {
                    egui::Grid::new(("net_resp_cookies_grid", idx))
                        .striped(true)
                        .num_columns(3)
                        .show(ui, |ui| {
                            for c in &entry.response_cookies {
                                ui.label(RichText::new(&c.name).monospace().strong());
                                ui.label(RichText::new(&c.value).monospace());
                                ui.horizontal(|ui| {
                                    if c.http_only {
                                        ui.label(
                                            RichText::new("HttpOnly")
                                                .color(Color32::from_rgb(0xFF, 0x98, 0x00)),
                                        );
                                    }
                                    if c.secure {
                                        ui.label(
                                            RichText::new("Secure")
                                                .color(Color32::from_rgb(0x21, 0x96, 0xF3)),
                                        );
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
            }

            egui::CollapsingHeader::new(RichText::new("Timing Waterfall").strong())
                .default_open(true)
                .id_salt(("net_timings", idx))
                .show(ui, |ui| {
                    render_timing_waterfall(ui, &entry.timings, entry.duration_ms);
                });
        });
}

fn render_timing_waterfall(ui: &mut egui::Ui, timings: &NetworkTimings, total_ms: f64) {
    let total = if total_ms > 0.0 { total_ms } else { 1.0 };
    let bar_width = ui.available_width().min(300.0);
    let bar_height = 18.0;

    let phases: [(&str, f64, Color32); 3] = [
        (
            "Connect",
            timings.connect_ms,
            Color32::from_rgb(0x00, 0x96, 0x88),
        ),
        ("Send", timings.send_ms, Color32::from_rgb(0xFF, 0x98, 0x00)),
        (
            "Receive",
            timings.receive_ms,
            Color32::from_rgb(0x4C, 0xAF, 0x50),
        ),
    ];

    let (response, painter) =
        ui.allocate_painter(egui::vec2(bar_width, bar_height), egui::Sense::hover());
    let rect = response.rect;
    let mut x_offset = 0.0f32;
    for (_, ms, color) in &phases {
        let w = (*ms as f32 / total as f32) * rect.width();
        if w > 0.0 {
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(rect.left() + x_offset, rect.top()),
                    egui::vec2(w.max(1.0), bar_height),
                ),
                2.0,
                *color,
            );
            x_offset += w;
        }
    }

    for (name, ms, color) in &phases {
        if *ms > 0.0 {
            ui.horizontal(|ui| {
                ui.label(RichText::new("●").color(*color).size(10.0));
                ui.label(
                    RichText::new(format!("{name}: {ms:.1} ms"))
                        .monospace()
                        .size(11.0),
                );
            });
        }
    }
    ui.label(
        RichText::new(format!("Total: {total:.1} ms"))
            .monospace()
            .strong()
            .size(11.0),
    );
}
