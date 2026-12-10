/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! DOM tree widget and syntax-highlighted node labels for the Inspector tab.

use egui::{self, Color32, RichText};

use super::DomNode;
use crate::devtools::ui::utils::truncate_chars;

/// Action collected when the user selects a node in the DOM tree.
pub(super) enum NodeSelectionAction {
    Element(String),
    NonElement,
}

pub(super) fn render_dom_node(
    ui: &mut egui::Ui,
    node: &DomNode,
    path: &mut Vec<usize>,
    selected_path: &mut Vec<usize>,
    request_children: &mut Vec<String>,
    selection_action: &mut Option<NodeSelectionAction>,
    dark_mode: bool,
) {
    let is_selected = selected_path.as_slice() == path.as_slice();

    if node.num_children == 0 && !node.is_shadow_host {
        let resp = ui.selectable_label(is_selected, render_dom_label_rich(node, dark_mode));
        if resp.clicked() {
            selected_path.clear();
            selected_path.extend_from_slice(path);
            *selection_action = Some(if node.node_type == 1 {
                NodeSelectionAction::Element(node.unique_id.clone())
            } else {
                NodeSelectionAction::NonElement
            });
        }
        return;
    }

    let default_open = path.len() <= 2;
    let id = ui.make_persistent_id(("dom_node", &node.unique_id));
    let collapsing = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    );
    let header = collapsing.show_header(ui, |ui| {
        ui.selectable_label(is_selected, render_dom_label_rich(node, dark_mode))
    });
    let (_toggle, header_inner, _body) = header.body(|ui| {
        if !node.children_loaded {
            request_children.push(node.unique_id.clone());
            ui.label(
                RichText::new("Loading children…")
                    .color(Color32::GRAY)
                    .italics(),
            );
        } else {
            for (i, child) in node.children.iter().enumerate() {
                path.push(i);
                render_dom_node(
                    ui,
                    child,
                    path,
                    selected_path,
                    request_children,
                    selection_action,
                    dark_mode,
                );
                path.pop();
            }
        }
    });
    if header_inner.inner.clicked() {
        selected_path.clear();
        selected_path.extend_from_slice(path);
        *selection_action = Some(if node.node_type == 1 {
            NodeSelectionAction::Element(node.unique_id.clone())
        } else {
            NodeSelectionAction::NonElement
        });
    }
}

fn render_dom_label_rich(node: &DomNode, dark_mode: bool) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let (tag_color, attr_name_color, attr_value_color, text_color) = if dark_mode {
        (
            Color32::from_rgb(0xBB, 0x86, 0xFC),
            Color32::from_rgb(0xFF, 0xAB, 0x70),
            Color32::from_rgb(0x81, 0xC7, 0x84),
            Color32::from_rgb(0xE0, 0xE0, 0xE0),
        )
    } else {
        (
            Color32::from_rgb(0x7B, 0x1F, 0xA2),
            Color32::from_rgb(0xE6, 0x5C, 0x00),
            Color32::from_rgb(0x2E, 0x7D, 0x32),
            Color32::from_rgb(0x42, 0x42, 0x42),
        )
    };
    let font = egui::FontId::monospace(12.0);
    let fmt = |color: Color32| TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    };

    let mut job = LayoutJob::default();
    match node.node_type {
        3 => {
            let preview = truncate_chars(node.node_value.as_deref().unwrap_or(""), 40);
            job.append("\"", 0.0, fmt(text_color));
            job.append(&preview, 0.0, fmt(text_color));
            job.append("\"", 0.0, fmt(text_color));
        },
        8 => job.append("<!-- -->", 0.0, fmt(Color32::GRAY)),
        9 => job.append("#document", 0.0, fmt(Color32::GRAY)),
        10 => {
            job.append("<!DOCTYPE ", 0.0, fmt(Color32::GRAY));
            job.append(&node.node_name, 0.0, fmt(Color32::GRAY));
            job.append(">", 0.0, fmt(Color32::GRAY));
        },
        _ => {
            job.append("<", 0.0, fmt(tag_color));
            job.append(&node.node_name_lower, 0.0, fmt(tag_color));
            if let Some(a) = node.attrs.iter().find(|a| a.name == "id") {
                job.append("#", 0.0, fmt(attr_name_color));
                job.append(&a.value, 0.0, fmt(attr_value_color));
            }
            if let Some(a) = node.attrs.iter().find(|a| a.name == "class") &&
                let Some(first) = a.value.split_whitespace().next()
            {
                job.append(".", 0.0, fmt(attr_name_color));
                job.append(first, 0.0, fmt(attr_value_color));
            }
            job.append(">", 0.0, fmt(tag_color));
        },
    }
    if node.has_event_listeners {
        job.append(
            " ev",
            0.0,
            TextFormat {
                font_id: egui::FontId::monospace(10.0),
                color: Color32::from_rgb(0xFF, 0x98, 0x00),
                ..Default::default()
            },
        );
    }
    job
}
