/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Console tab UI — log list with filters, expandable rows, and JS REPL bar.

use egui::{self, Color32, RichText};

use super::LogLevel;
use crate::devtools::panel::DevToolsPanel;
use crate::devtools::ui::utils::contains_ignore_ascii_case;

pub(crate) fn show(ui: &mut egui::Ui, panel: &mut DevToolsPanel) {
    egui::ScrollArea::horizontal()
        .id_salt("console_toolbar_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Clear").clicked() {
                    panel.state.console.clear();
                }
                ui.separator();
                let mut filter = panel.state.console.filter_level;
                let mut changed = false;
                changed |= ui.selectable_value(&mut filter, None, "All").clicked();
                changed |= ui
                    .selectable_value(&mut filter, Some(LogLevel::Error), "Errors")
                    .clicked();
                changed |= ui
                    .selectable_value(&mut filter, Some(LogLevel::Warn), "Warnings")
                    .clicked();
                changed |= ui
                    .selectable_value(&mut filter, Some(LogLevel::Info), "Info")
                    .clicked();
                changed |= ui
                    .selectable_value(&mut filter, Some(LogLevel::Debug), "Debug")
                    .clicked();
                if changed {
                    panel.state.console.filter_level = filter;
                }
                ui.separator();
                ui.add(
                    egui::TextEdit::singleline(&mut panel.state.console.search)
                        .hint_text("Filter…")
                        .desired_width(110.0),
                );
                ui.checkbox(&mut panel.state.console.auto_scroll, "Auto-scroll");
            });
        });

    let console = &mut panel.state.console;
    let filter_level = console.filter_level;
    let search = console.search.as_str();
    let auto_scroll = console.auto_scroll;
    let mut toggled_row: Option<(usize, bool)> = None;

    egui::ScrollArea::both()
        .id_salt("console_logs_scroll")
        .auto_shrink([false, false])
        .stick_to_bottom(auto_scroll)
        .max_height((ui.available_height() - 32.0).max(40.0))
        .show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let min_row_width = ui.available_width();
            let is_dark = ui.visuals().dark_mode;

            for (idx, entry) in console.logs.iter().enumerate() {
                if let Some(min_level) = filter_level &&
                    entry.level > min_level
                {
                    continue;
                }
                if !search.is_empty() &&
                    !contains_ignore_ascii_case(&entry.message, search) &&
                    !contains_ignore_ascii_case(&entry.target, search)
                {
                    continue;
                }

                let is_expanded = console.expanded_logs.contains(&idx);
                let (bg_fill, icon, msg_color) = row_style(entry.level, idx, is_dark);

                let bg_shape_idx = ui.painter().add(egui::Shape::Noop);
                let row_resp = ui.horizontal(|ui| {
                    let tri = if is_expanded { "▾" } else { "▸" };
                    ui.label(RichText::new(tri).monospace().strong());
                    ui.label(RichText::new(icon).monospace().color(entry.level.color()));
                    ui.label(
                        RichText::new(&entry.timestamp)
                            .monospace()
                            .color(Color32::GRAY)
                            .size(11.0),
                    );
                    ui.label(RichText::new(&entry.message).monospace().color(msg_color));
                    if !entry.target.is_empty() {
                        ui.add_space(12.0);
                        let short = shorten_target(&entry.target);
                        let resp = ui.label(
                            RichText::new(short)
                                .monospace()
                                .color(Color32::from_rgb(0x5C, 0x6B, 0xC0))
                                .size(11.0),
                        );
                        if short != entry.target {
                            resp.on_hover_text(&entry.target);
                        }
                    }
                });
                let mut row_rect = row_resp.response.rect;
                row_rect.max.x = row_rect.max.x.max(row_rect.min.x + min_row_width);
                let click_resp = ui
                    .interact(
                        row_rect,
                        ui.id().with(("console_row", idx)),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if click_resp.clicked() {
                    toggled_row = Some((idx, is_expanded));
                }
                if bg_fill != Color32::TRANSPARENT {
                    ui.painter().set(
                        bg_shape_idx,
                        egui::Shape::rect_filled(row_rect.expand(1.0), 0.0, bg_fill),
                    );
                }
                ui.painter().hline(
                    row_rect.x_range(),
                    row_rect.bottom(),
                    egui::Stroke::new(1.0_f32, ui.visuals().faint_bg_color),
                );

                if is_expanded {
                    egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: 16,
                            right: 16,
                            top: 4,
                            bottom: 4,
                        })
                        .fill(if is_dark {
                            Color32::from_rgba_unmultiplied(0, 0, 0, 30)
                        } else {
                            Color32::from_rgba_unmultiplied(0, 0, 0, 8)
                        })
                        .show(ui, |ui| {
                            ui.label(RichText::new(&entry.message).monospace());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("Target: {}", entry.target))
                                        .monospace()
                                        .color(Color32::from_rgb(0x5C, 0x6B, 0xC0))
                                        .size(11.0),
                                );
                                ui.separator();
                                ui.label(
                                    RichText::new(&entry.timestamp)
                                        .monospace()
                                        .color(Color32::GRAY)
                                        .size(11.0),
                                );
                                if ui.button("Copy").clicked() {
                                    ui.ctx().copy_text(entry.message.clone());
                                }
                            });
                            if let Some(st) = &entry.stacktrace {
                                ui.separator();
                                ui.label(RichText::new(st).monospace().color(Color32::GRAY));
                            }
                        });
                }
            }
        });

    if let Some((idx, was_expanded)) = toggled_row {
        if was_expanded {
            console.expanded_logs.remove(&idx);
        } else {
            console.expanded_logs.insert(idx);
        }
    }

    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("❯").monospace().strong());
        let resp = ui.add(
            egui::TextEdit::singleline(&mut panel.state.console.js_input)
                .hint_text("Evaluate JavaScript…")
                .font(egui::TextStyle::Monospace)
                .desired_width((ui.available_width() - 4.0).max(40.0)),
        );
        if resp.lost_focus() &&
            ui.input(|i| i.key_pressed(egui::Key::Enter)) &&
            !panel.state.console.js_input.trim().is_empty()
        {
            let code = panel.state.console.js_input.trim().to_string();
            panel.evaluate_js(&code);
            panel.state.console.js_input.clear();
            resp.request_focus();
        }
    });
}

fn row_style(level: LogLevel, idx: usize, is_dark: bool) -> (Color32, &'static str, Color32) {
    match level {
        LogLevel::Error => (
            if is_dark {
                Color32::from_rgba_unmultiplied(0x5C, 0x1A, 0x1A, 180)
            } else {
                Color32::from_rgba_unmultiplied(0xFF, 0xEB, 0xEE, 180)
            },
            "⛔",
            if is_dark {
                Color32::from_rgb(0xEF, 0x9A, 0x9A)
            } else {
                Color32::from_rgb(0xC6, 0x28, 0x28)
            },
        ),
        LogLevel::Warn => (
            if is_dark {
                Color32::from_rgba_unmultiplied(0x5C, 0x4A, 0x1A, 180)
            } else {
                Color32::from_rgba_unmultiplied(0xFF, 0xF9, 0xC4, 180)
            },
            "⚠",
            if is_dark {
                Color32::from_rgb(0xFF, 0xE0, 0x82)
            } else {
                Color32::from_rgb(0xE6, 0x5C, 0x00)
            },
        ),
        LogLevel::Info => (
            if idx.is_multiple_of(2) {
                Color32::TRANSPARENT
            } else if is_dark {
                Color32::from_rgba_unmultiplied(255, 255, 255, 8)
            } else {
                Color32::from_rgba_unmultiplied(0, 0, 0, 8)
            },
            "ℹ",
            if is_dark {
                Color32::from_rgb(0xBB, 0xDE, 0xFB)
            } else {
                Color32::from_rgb(0x15, 0x65, 0xC0)
            },
        ),
        LogLevel::Debug | LogLevel::Trace => (
            if idx.is_multiple_of(2) {
                Color32::TRANSPARENT
            } else if is_dark {
                Color32::from_rgba_unmultiplied(255, 255, 255, 8)
            } else {
                Color32::from_rgba_unmultiplied(0, 0, 0, 8)
            },
            "·",
            Color32::GRAY,
        ),
    }
}

// Shorten URL-based console targets (e.g. `.../assets/app.js:42:8`) to `app.js:42:8`
// for compact display (full target shown on hover).
fn shorten_target(target: &str) -> &str {
    if !target.contains("://") {
        return target;
    }
    target
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(target)
}
