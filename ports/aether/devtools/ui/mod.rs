/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! DevTools panel UI entry point and tab rendering.

pub(crate) mod utils;

use egui::{self, RichText};

use super::core::{DevtoolsDockPosition, DevtoolsTab};
use super::panel::DevToolsPanel;
use super::{console, inspector};

/// What the user did in the DevTools panel this frame.
#[derive(Clone, Copy)]
pub struct DevtoolsPanelResult {
    pub close_clicked: bool,
    pub close_button_rect: egui::Rect,
}

/// Render the full DevTools panel content (header + tab bar + active tab).
pub fn show_devtools_panel(ui: &mut egui::Ui, panel: &mut DevToolsPanel) -> DevtoolsPanelResult {
    let mut close_clicked = false;
    let mut close_button_rect = egui::Rect::NOTHING;
    let old_tab = panel.state.active_tab;
    let mut tab = panel.state.active_tab;
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    ui.horizontal(|ui| {
        // Place Close and Dock-position buttons on the right FIRST so they consume
        // their exact width and the scrollable tab bar uses the exact remaining width
        // without overlapping or compressing.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let resp = ui
                .button(RichText::new("✕").strong())
                .on_hover_text("Close DevTools (F12)");
            close_clicked = resp.clicked();
            close_button_rect = resp.rect;

            let (dock_label, dock_tooltip, next_dock) = match panel.state.dock_position {
                DevtoolsDockPosition::Bottom => (
                    "Right",
                    "Dock to Right (shifts page)",
                    DevtoolsDockPosition::Right,
                ),
                DevtoolsDockPosition::Right => (
                    "Bottom",
                    "Dock to Bottom (overlay)",
                    DevtoolsDockPosition::Bottom,
                ),
            };
            if ui.button(dock_label).on_hover_text(dock_tooltip).clicked() {
                panel.state.dock_position = next_dock;
            }

            let remaining_w = ui.available_width().max(0.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("devtools_tabs_bar_scroll")
                    .auto_shrink([false, true])
                    .max_width(remaining_w)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("DevTools").strong());
                            ui.separator();
                            ui.selectable_value(&mut tab, DevtoolsTab::Console, "Console");
                            ui.selectable_value(&mut tab, DevtoolsTab::Inspector, "Inspector");
                            if !panel.state.page_title.is_empty() {
                                ui.separator();
                                let short_title =
                                    utils::truncate_chars(&panel.state.page_title, 32);
                                let title_resp =
                                    ui.label(RichText::new(short_title).color(egui::Color32::GRAY));
                                if panel.state.page_title.chars().count() > 32 {
                                    title_resp.on_hover_text(&panel.state.page_title);
                                }
                            }
                        });
                    });
            });
        });
    });
    panel.state.active_tab = tab;

    // Auto-fetch DOM when switching to Inspector; clear highlight when leaving Inspector.
    if tab != old_tab {
        if old_tab == DevtoolsTab::Inspector {
            panel.clear_highlight();
        }
        if tab == DevtoolsTab::Inspector && panel.state.inspector.dom_tree.is_empty() {
            panel.request_dom_tree();
        }
    }

    ui.separator();
    // Each tab manages its own scroll regions.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    match tab {
        DevtoolsTab::Console => console::ui::show(ui, panel),
        DevtoolsTab::Inspector => inspector::show(ui, panel),
    }

    DevtoolsPanelResult {
        close_clicked,
        close_button_rect,
    }
}
