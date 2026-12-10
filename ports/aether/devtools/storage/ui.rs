/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Storage tab UI — localStorage, sessionStorage, and cookies.

use egui::{self, Color32, RichText};

use super::StorageKind;
use crate::devtools::panel::DevToolsPanel;
use crate::devtools::ui::utils::truncate_chars;

pub(crate) fn show(ui: &mut egui::Ui, panel: &mut DevToolsPanel) {
    egui::ScrollArea::horizontal()
        .id_salt("storage_toolbar_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut kind = panel.state.storage.storage_kind;
                let mut changed = false;
                changed |= ui
                    .selectable_value(&mut kind, StorageKind::LocalStorage, "localStorage")
                    .clicked();
                changed |= ui
                    .selectable_value(&mut kind, StorageKind::SessionStorage, "sessionStorage")
                    .clicked();
                changed |= ui
                    .selectable_value(&mut kind, StorageKind::Cookies, "Cookies")
                    .clicked();
                if changed {
                    panel.state.storage.storage_kind = kind;
                    panel.state.storage.selected = None;
                }
                if ui.button("Refresh Storage").clicked() {
                    panel.refresh_storage();
                }
            });
        });

    ui.separator();

    let avail = ui.available_size();
    let storage = &mut panel.state.storage;
    let kind = storage.storage_kind;

    egui::ScrollArea::both()
        .id_salt("storage_tab_scroll")
        .auto_shrink([false, false])
        .max_width(avail.x)
        .max_height(avail.y)
        .show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);

            match kind {
                StorageKind::LocalStorage | StorageKind::SessionStorage => {
                    let items = if kind == StorageKind::LocalStorage {
                        &storage.local_storage
                    } else {
                        &storage.session_storage
                    };
                    if items.is_empty() {
                        ui.label(
                            RichText::new("No storage data. Click \"Refresh Storage\".")
                                .color(Color32::GRAY),
                        );
                        return;
                    }
                    for (i, item) in items.iter().enumerate() {
                        let is_expanded = storage.selected == Some((kind, i));
                        let tri = if is_expanded { "▾" } else { "▸" };
                        let row_resp = ui.horizontal(|ui| {
                            ui.label(RichText::new(tri).monospace().strong());
                            ui.label(RichText::new(&item.key).monospace().strong());
                            ui.label(RichText::new(truncate_chars(&item.value, 120)).monospace());
                        });
                        let click_resp = ui
                            .interact(
                                row_resp.response.rect,
                                ui.id().with(("storage_row", i)),
                                egui::Sense::click(),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if click_resp.clicked() {
                            storage.selected = if is_expanded { None } else { Some((kind, i)) };
                        }
                        if is_expanded {
                            egui::Frame::NONE
                                .inner_margin(egui::Margin {
                                    left: 16,
                                    right: 16,
                                    top: 4,
                                    bottom: 4,
                                })
                                .show(ui, |ui| {
                                    ui.label(RichText::new(&item.value).monospace());
                                    if ui.button("Copy Value").clicked() {
                                        ui.ctx().copy_text(item.value.clone());
                                    }
                                });
                        }
                    }
                },
                StorageKind::Cookies => {
                    if storage.cookies.is_empty() {
                        ui.label(
                            RichText::new("No script-accessible cookies for this origin.")
                                .color(Color32::GRAY),
                        );
                        return;
                    }
                    ui.label(RichText::new(format!("{} cookies", storage.cookies.len())).strong());
                    for (i, c) in storage.cookies.iter().enumerate() {
                        let is_expanded = storage.selected == Some((StorageKind::Cookies, i));
                        let tri = if is_expanded { "▾" } else { "▸" };
                        let row_resp = ui.horizontal(|ui| {
                            ui.label(RichText::new(tri).monospace().strong());
                            ui.label(RichText::new(&c.name).monospace().strong());
                            ui.label(RichText::new(truncate_chars(&c.value, 80)).monospace());
                            ui.label(RichText::new(&c.domain).monospace().color(Color32::GRAY));
                        });
                        let click_resp = ui
                            .interact(
                                row_resp.response.rect,
                                ui.id().with(("cookie_row", i)),
                                egui::Sense::click(),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if click_resp.clicked() {
                            storage.selected = if is_expanded {
                                None
                            } else {
                                Some((StorageKind::Cookies, i))
                            };
                        }
                        if is_expanded {
                            egui::Frame::NONE
                                .inner_margin(egui::Margin {
                                    left: 16,
                                    right: 16,
                                    top: 4,
                                    bottom: 4,
                                })
                                .show(ui, |ui| {
                                    ui.label(RichText::new(&c.value).monospace());
                                    ui.separator();
                                    egui::Grid::new(("cookie_detail", i)).striped(true).show(
                                        ui,
                                        |ui| {
                                            ui.label("Domain");
                                            ui.label(RichText::new(&c.domain).monospace());
                                            ui.end_row();
                                            ui.label("Path");
                                            ui.label(RichText::new(&c.path).monospace());
                                            ui.end_row();
                                            ui.label("HttpOnly");
                                            ui.label(if c.http_only { "✓" } else { "No" });
                                            ui.end_row();
                                            ui.label("Secure");
                                            ui.label(if c.secure { "✓" } else { "No" });
                                            ui.end_row();
                                            ui.label("SameSite");
                                            ui.label(RichText::new(&c.same_site).monospace());
                                            ui.end_row();
                                            ui.label("Expires");
                                            ui.label(
                                                RichText::new(c.expires.as_deref().unwrap_or("—"))
                                                    .monospace(),
                                            );
                                            ui.end_row();
                                        },
                                    );
                                    if ui.button("Copy Value").clicked() {
                                        ui.ctx().copy_text(c.value.clone());
                                    }
                                });
                        }
                    }
                },
            }
        });
}
