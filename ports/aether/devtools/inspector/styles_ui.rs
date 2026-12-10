/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Element details pane — attributes, box model, inline/matched CSS rules editor,
//! computed styles, event listeners, and zero-alloc inline color swatches.

use egui::{self, Color32, RichText};

use super::DomNode;
use super::css::{NodeStyleData, serialize_inline_style, upsert_inline_prop};
use crate::devtools::ui::utils::contains_ignore_ascii_case;

/// Theme-aware color palette for CSS syntax highlighting.
#[derive(Clone, Copy)]
struct CssPalette {
    prop_name: Color32,
    prop_value: Color32,
    important: Color32,
    selector: Color32,
    muted: Color32,
    event_type: Color32,
    accent: Color32,
}

impl CssPalette {
    fn for_theme(dark_mode: bool) -> Self {
        if dark_mode {
            Self {
                prop_name: Color32::from_rgb(0xBB, 0x86, 0xFC),
                prop_value: Color32::from_rgb(0x81, 0xC7, 0x84),
                important: Color32::from_rgb(0xFF, 0xAB, 0x70),
                selector: Color32::from_rgb(0xE0, 0xE0, 0xE0),
                muted: Color32::from_rgb(0x9E, 0x9E, 0x9E),
                event_type: Color32::from_rgb(0xFF, 0xB7, 0x4D),
                accent: Color32::from_rgb(0x64, 0xB5, 0xF6),
            }
        } else {
            Self {
                prop_name: Color32::from_rgb(0x7B, 0x1F, 0xA2),
                prop_value: Color32::from_rgb(0x2E, 0x7D, 0x32),
                important: Color32::from_rgb(0xE6, 0x5C, 0x00),
                selector: Color32::from_rgb(0x21, 0x21, 0x21),
                muted: Color32::from_rgb(0x75, 0x75, 0x75),
                event_type: Color32::from_rgb(0xE6, 0x5C, 0x00),
                accent: Color32::from_rgb(0x19, 0x76, 0xD2),
            }
        }
    }
}

/// Mutable style-editor state passed to [`render_node_details`].
pub(super) struct StyleEditorCtx<'a> {
    pub(super) styles: &'a mut Option<NodeStyleData>,
    pub(super) rules_filter: &'a mut String,
    pub(super) computed_styles_filter: &'a mut String,
    pub(super) new_prop_name: &'a mut String,
    pub(super) new_prop_value: &'a mut String,
    pub(super) dirty: &'a mut bool,
}

/// Pending write-back mutations collected during rendering.
pub(super) struct PendingCssEdit {
    pub(super) attr_mods: Vec<devtools_traits::AttrModification>,
    pub(super) refresh_styles: bool,
}

pub(super) fn render_node_details(
    ui: &mut egui::Ui,
    node: &DomNode,
    editor: &mut StyleEditorCtx<'_>,
) -> PendingCssEdit {
    let mut pending = PendingCssEdit {
        attr_mods: Vec::new(),
        refresh_styles: false,
    };
    let palette = CssPalette::for_theme(ui.visuals().dark_mode);

    let heading = match node.node_type {
        1 => format!("<{}>", node.node_name_lower),
        3 => "#text".to_string(),
        8 => "<!-- comment -->".to_string(),
        9 => "#document".to_string(),
        10 => format!("<!DOCTYPE {}>", node.node_name),
        _ => node.node_name.clone(),
    };
    ui.heading(heading);

    for attr in &node.attrs {
        if attr.name == "id" {
            ui.label(format!("id: {}", attr.value));
        }
        if attr.name == "class" {
            ui.label(format!("class: {}", attr.value));
        }
    }

    if !node.attrs.is_empty() {
        ui.separator();
        ui.label(RichText::new("Attributes").strong());
        egui::Grid::new(("attrs_grid", &node.unique_id))
            .striped(true)
            .num_columns(2)
            .show(ui, |ui| {
                for attr in &node.attrs {
                    ui.label(RichText::new(&attr.name).monospace().strong());
                    ui.label(RichText::new(&attr.value).monospace());
                    ui.end_row();
                }
            });
    }

    if let Some(bm) = &node.box_model {
        ui.separator();
        ui.label(RichText::new("Box Model").strong());
        egui::Grid::new(("box_grid", &node.unique_id))
            .striped(true)
            .num_columns(2)
            .show(ui, |ui| {
                let format_margin = |val: &str, is_auto: bool| -> String {
                    if is_auto {
                        format!("{val} (auto)")
                    } else {
                        val.to_string()
                    }
                };
                let (at, ar, ab, al) = node.auto_margins.unwrap_or((false, false, false, false));
                for (label, value) in [
                    ("size", format!("{:.1} × {:.1} px", bm.width, bm.height)),
                    ("display", bm.display.clone()),
                    ("position", bm.position.clone()),
                    ("z-index", bm.z_index.clone()),
                    ("box-sizing", bm.box_sizing.clone()),
                    (
                        "margin",
                        format!(
                            "{} {} {} {}",
                            format_margin(&bm.margin_top, at),
                            format_margin(&bm.margin_right, ar),
                            format_margin(&bm.margin_bottom, ab),
                            format_margin(&bm.margin_left, al),
                        ),
                    ),
                    (
                        "border",
                        format!(
                            "{} {} {} {}",
                            bm.border_top_width,
                            bm.border_right_width,
                            bm.border_bottom_width,
                            bm.border_left_width
                        ),
                    ),
                    (
                        "padding",
                        format!(
                            "{} {} {} {}",
                            bm.padding_top, bm.padding_right, bm.padding_bottom, bm.padding_left
                        ),
                    ),
                ] {
                    ui.label(RichText::new(label).monospace().color(palette.muted));
                    ui.label(RichText::new(value).monospace());
                    ui.end_row();
                }
            });
    }

    if let Some(text) = &node.node_value {
        ui.separator();
        ui.label(RichText::new("Value").strong());
        ui.label(RichText::new(text).monospace());
    }
    if node.box_model.is_none() &&
        let Some(display) = &node.display
    {
        ui.label(format!("display: {display}"));
    }
    if !node.is_displayed && node.node_type == 1 {
        ui.label(RichText::new("hidden").color(palette.muted).italics());
    }
    if let Some(mode) = &node.shadow_root_mode {
        ui.label(format!("shadow-root: {mode}"));
    }
    if let Some(dt) = &node.doctype {
        ui.label(
            RichText::new(format!("<!DOCTYPE {dt}>"))
                .monospace()
                .color(palette.muted),
        );
    }

    if node.node_type == 1 {
        if editor.styles.is_some() {
            render_styles_section(ui, &node.unique_id, editor, palette, &mut pending);
        } else {
            ui.separator();
            ui.label(
                RichText::new("Loading styles…")
                    .color(palette.muted)
                    .italics(),
            );
        }
    }
    pending
}

fn render_styles_section(
    ui: &mut egui::Ui,
    node_id: &str,
    editor: &mut StyleEditorCtx<'_>,
    palette: CssPalette,
    pending: &mut PendingCssEdit,
) {
    let Some(styles) = editor.styles.as_mut() else {
        return;
    };

    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Styles").strong());
        ui.add(
            egui::TextEdit::singleline(editor.rules_filter)
                .id_salt(("css_rules_filter", node_id))
                .hint_text("Filter rules…")
                .desired_width(140.0),
        );
        if !editor.rules_filter.is_empty() && ui.small_button("✕").clicked() {
            editor.rules_filter.clear();
        }
    });

    let filter = editor.rules_filter.trim();
    let mut inline_commit = false;

    // 1. Inline styles (`element.style`).
    egui::CollapsingHeader::new(
        RichText::new("element.style")
            .monospace()
            .strong()
            .color(palette.selector),
    )
    .default_open(true)
    .id_salt(("inline_styles_header", node_id))
    .show(ui, |ui| {
        if !styles.inline_styles.is_empty() {
            egui::Grid::new(("inline_styles_grid", node_id))
                .striped(true)
                .num_columns(3)
                .show(ui, |ui| {
                    for (idx, prop) in styles.inline_styles.iter_mut().enumerate() {
                        if !filter.is_empty() &&
                            !contains_ignore_ascii_case(&prop.name, filter) &&
                            !contains_ignore_ascii_case(&prop.value, filter)
                        {
                            continue;
                        }
                        ui.label(format_prop_name(&prop.name, prop.is_used, palette));

                        ui.horizontal(|ui| {
                            if let Some(swatch) = parse_css_color_swatch(&prop.value) {
                                paint_color_swatch(ui, swatch);
                            }
                            let edit_id = ui.id().with(("inline_prop_edit", node_id, idx));
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut prop.value)
                                    .id(edit_id)
                                    .font(egui::TextStyle::Monospace)
                                    .text_color(if prop.is_used {
                                        palette.prop_value
                                    } else {
                                        palette.muted
                                    })
                                    .desired_width(150.0),
                            );
                            if resp.changed() {
                                *editor.dirty = true;
                            }
                            if resp.lost_focus() {
                                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                    inline_commit = true;
                                    *editor.dirty = false;
                                } else if *editor.dirty {
                                    // Revert unsaved edits from engine only if the user changed text.
                                    pending.refresh_styles = true;
                                    *editor.dirty = false;
                                }
                            }
                        });

                        let prio = prop.display_priority();
                        ui.label(RichText::new(prio).monospace().color(if prop.is_used {
                            palette.important
                        } else {
                            palette.muted
                        }));
                        ui.end_row();
                    }
                });
        }

        ui.horizontal(|ui| {
            let name_resp = ui.add(
                egui::TextEdit::singleline(editor.new_prop_name)
                    .id_salt(("new_inline_name", node_id))
                    .font(egui::TextStyle::Monospace)
                    .hint_text("+ property")
                    .desired_width(100.0),
            );
            ui.label(RichText::new(":").monospace().color(palette.muted));
            let val_resp = ui.add(
                egui::TextEdit::singleline(editor.new_prop_value)
                    .id_salt(("new_inline_val", node_id))
                    .font(egui::TextStyle::Monospace)
                    .hint_text("value (Enter)")
                    .desired_width(130.0),
            );
            let enter_pressed = (name_resp.lost_focus() || val_resp.lost_focus()) &&
                ui.input(|i| i.key_pressed(egui::Key::Enter));
            let add_clicked = ui
                .small_button("+")
                .on_hover_text("Add inline declaration")
                .clicked();
            if (enter_pressed || add_clicked) &&
                !editor.new_prop_name.trim().is_empty() &&
                !editor.new_prop_value.trim().is_empty()
            {
                upsert_inline_prop(
                    &mut styles.inline_styles,
                    editor.new_prop_name,
                    editor.new_prop_value,
                    "",
                );
                editor.new_prop_name.clear();
                editor.new_prop_value.clear();
                inline_commit = true;
            }
        });
    });

    // 2. Matched CSS Rules (highest cascade priority first).
    let mut matched_override: Option<(String, String, String)> = None;
    for (ri, rule) in styles.matched_rules.iter_mut().enumerate() {
        let selector_matches =
            filter.is_empty() || contains_ignore_ascii_case(&rule.selector, filter);
        let any_decl_matches = filter.is_empty() ||
            selector_matches ||
            rule.declarations.iter().any(|p| {
                contains_ignore_ascii_case(&p.name, filter) ||
                    contains_ignore_ascii_case(&p.value, filter)
            });
        if !any_decl_matches {
            continue;
        }

        let full_source = rule.href.as_deref().unwrap_or("stylesheet");
        let short_source = shorten_stylesheet_label(full_source);

        let header_resp = egui::CollapsingHeader::new(
            RichText::new(format!("{}  ({})", rule.selector, short_source))
                .monospace()
                .strong()
                .color(palette.selector),
        )
        .default_open(true)
        .id_salt((
            "css_rule",
            node_id,
            rule.stylesheet_index,
            rule.block_id,
            ri,
        ))
        .show(ui, |ui| {
            egui::Grid::new((
                "css_rule_grid",
                node_id,
                rule.stylesheet_index,
                rule.block_id,
                ri,
            ))
            .striped(true)
            .num_columns(3)
            .show(ui, |ui| {
                for (pi, prop) in rule.declarations.iter_mut().enumerate() {
                    if !filter.is_empty() &&
                        !selector_matches &&
                        !contains_ignore_ascii_case(&prop.name, filter) &&
                        !contains_ignore_ascii_case(&prop.value, filter)
                    {
                        continue;
                    }
                    ui.label(format_prop_name(&prop.name, prop.is_used, palette));

                    ui.horizontal(|ui| {
                        if let Some(swatch) = parse_css_color_swatch(&prop.value) {
                            paint_color_swatch(ui, swatch);
                        }
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut prop.value)
                                .id_salt((
                                    "rule_prop_edit",
                                    node_id,
                                    rule.stylesheet_index,
                                    rule.block_id,
                                    ri,
                                    pi,
                                ))
                                .font(egui::TextStyle::Monospace)
                                .text_color(if prop.is_used {
                                    palette.prop_value
                                } else {
                                    palette.muted
                                })
                                .desired_width(150.0),
                        );
                        if resp.changed() {
                            *editor.dirty = true;
                        }
                        if resp.lost_focus() {
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                matched_override = Some((
                                    prop.name.clone(),
                                    prop.value.clone(),
                                    prop.priority.clone(),
                                ));
                                *editor.dirty = false;
                            } else if *editor.dirty {
                                pending.refresh_styles = true;
                                *editor.dirty = false;
                            }
                        }
                    });

                    let prio = prop.display_priority();
                    ui.label(RichText::new(prio).monospace().color(if prop.is_used {
                        palette.important
                    } else {
                        palette.muted
                    }));
                    ui.end_row();
                }
            });
        });

        if full_source != short_source {
            header_resp.header_response.on_hover_text(full_source);
        }
    }

    if let Some((name, value, existing_prio)) = matched_override {
        upsert_inline_prop(&mut styles.inline_styles, &name, &value, &existing_prio);
        inline_commit = true;
    }

    if inline_commit {
        let serialized = serialize_inline_style(&styles.inline_styles);
        pending.attr_mods.push(devtools_traits::AttrModification {
            attribute_name: "style".into(),
            new_value: serialized,
        });
        pending.refresh_styles = true;
    }

    // 3. Computed Styles (searchable).
    if !styles.computed_styles.is_empty() {
        ui.separator();
        let total = styles.computed_styles.len();
        let count_label = {
            let cfilter = editor.computed_styles_filter.trim();
            if cfilter.is_empty() {
                format!("({total})")
            } else {
                let matched_count = styles
                    .computed_styles
                    .iter()
                    .filter(|p| {
                        contains_ignore_ascii_case(&p.name, cfilter) ||
                            contains_ignore_ascii_case(&p.value, cfilter)
                    })
                    .count();
                format!("({matched_count}/{total})")
            }
        };

        ui.horizontal(|ui| {
            ui.label(RichText::new("Computed Styles").strong());
            ui.label(RichText::new(count_label).color(palette.muted));
            ui.add(
                egui::TextEdit::singleline(editor.computed_styles_filter)
                    .id_salt(("computed_styles_filter", node_id))
                    .hint_text("Filter computed…")
                    .desired_width(140.0),
            );
            if !editor.computed_styles_filter.is_empty() && ui.small_button("✕").clicked() {
                editor.computed_styles_filter.clear();
            }
        });

        let cfilter = editor.computed_styles_filter.trim();
        egui::CollapsingHeader::new(RichText::new("Show computed properties"))
            .default_open(!cfilter.is_empty())
            .id_salt(("computed_styles_collapsing", node_id))
            .show(ui, |ui| {
                egui::Grid::new(("computed_styles_grid", node_id))
                    .striped(true)
                    .num_columns(2)
                    .show(ui, |ui| {
                        for prop in &styles.computed_styles {
                            if !cfilter.is_empty() &&
                                !contains_ignore_ascii_case(&prop.name, cfilter) &&
                                !contains_ignore_ascii_case(&prop.value, cfilter)
                            {
                                continue;
                            }
                            ui.label(
                                RichText::new(&prop.name)
                                    .monospace()
                                    .color(palette.prop_name),
                            );
                            ui.horizontal(|ui| {
                                if let Some(swatch) = parse_css_color_swatch(&prop.value) {
                                    paint_color_swatch(ui, swatch);
                                }
                                ui.label(
                                    RichText::new(&prop.value)
                                        .monospace()
                                        .color(palette.prop_value),
                                );
                            });
                            ui.end_row();
                        }
                    });
            });
    }

    // 4. Event Listeners.
    if !styles.event_listeners.is_empty() {
        ui.separator();
        ui.label(RichText::new("Event Listeners").strong());
        egui::Grid::new(("event_listeners_grid", node_id))
            .striped(true)
            .num_columns(2)
            .show(ui, |ui| {
                for listener in &styles.event_listeners {
                    ui.label(
                        RichText::new(&listener.event_type)
                            .monospace()
                            .color(palette.event_type),
                    );
                    let phase = if listener.capturing {
                        RichText::new("capturing").color(Color32::from_rgb(0xE9, 0x1E, 0x63))
                    } else {
                        RichText::new("bubbling").color(palette.accent)
                    };
                    ui.label(phase);
                    ui.end_row();
                }
            });
    }
}

fn format_prop_name(name: &str, is_used: bool, palette: CssPalette) -> RichText {
    let text = RichText::new(name).monospace();
    if is_used {
        text.color(palette.prop_name)
    } else {
        text.color(palette.muted).strikethrough()
    }
}

fn shorten_stylesheet_label(source: &str) -> &str {
    if !source.contains("://") {
        return source;
    }
    let without_query = source.split(['?', '#']).next().unwrap_or(source);
    let trimmed = without_query.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(source)
}

fn paint_color_swatch(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().rect(
        rect,
        2.0,
        color,
        egui::Stroke::new(1.0_f32, Color32::from_gray(128)),
        egui::StrokeKind::Inside,
    );
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    Some((hex_nibble(hi)? << 4) | hex_nibble(lo)?)
}

/// Zero-allocation parser for `#rgb`/`#rgba`/`#rrggbb`/`#rrggbbaa` and `rgb()`/`rgba()`.
fn parse_css_color_swatch(value: &str) -> Option<Color32> {
    let s = value.trim();
    let bytes = s.as_bytes();
    if let Some(hex) = bytes.strip_prefix(b"#") {
        return match hex {
            [r, g, b] => Some(Color32::from_rgb(
                hex_nibble(*r)? * 17,
                hex_nibble(*g)? * 17,
                hex_nibble(*b)? * 17,
            )),
            [r, g, b, a] => Some(Color32::from_rgba_unmultiplied(
                hex_nibble(*r)? * 17,
                hex_nibble(*g)? * 17,
                hex_nibble(*b)? * 17,
                hex_nibble(*a)? * 17,
            )),
            [r1, r2, g1, g2, b1, b2] => Some(Color32::from_rgb(
                hex_byte(*r1, *r2)?,
                hex_byte(*g1, *g2)?,
                hex_byte(*b1, *b2)?,
            )),
            [r1, r2, g1, g2, b1, b2, a1, a2] => Some(Color32::from_rgba_unmultiplied(
                hex_byte(*r1, *r2)?,
                hex_byte(*g1, *g2)?,
                hex_byte(*b1, *b2)?,
                hex_byte(*a1, *a2)?,
            )),
            _ => None,
        };
    }

    // Fast zero-alloc prefix check so the ~300 non-color computed properties bail immediately.
    if !bytes
        .get(..3)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"rgb"))
    {
        return None;
    }
    let after_prefix = if bytes
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"rgba("))
    {
        &s[5..]
    } else if bytes
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"rgb("))
    {
        &s[4..]
    } else {
        return None;
    };
    let inner = after_prefix.strip_suffix(')')?;
    let mut parts = inner
        .split([',', '/', ' '])
        .map(str::trim)
        .filter(|p| !p.is_empty());

    let parse_chan = |tok: &str| -> Option<u8> {
        if let Some(pct) = tok.strip_suffix('%') {
            let v: f32 = pct.parse().ok()?;
            Some((v.clamp(0.0, 100.0) * 2.55).round() as u8)
        } else {
            let v: f32 = tok.parse().ok()?;
            Some(v.clamp(0.0, 255.0).round() as u8)
        }
    };
    let r = parse_chan(parts.next()?)?;
    let g = parse_chan(parts.next()?)?;
    let b = parse_chan(parts.next()?)?;
    let a = if let Some(alpha_tok) = parts.next() {
        if parts.next().is_some() {
            return None;
        }
        if let Some(pct) = alpha_tok.strip_suffix('%') {
            let v: f32 = pct.parse().ok()?;
            (v.clamp(0.0, 100.0) * 2.55).round() as u8
        } else {
            let v: f32 = alpha_tok.parse().ok()?;
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    } else {
        255
    };
    Some(Color32::from_rgba_unmultiplied(r, g, b, a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorten_stylesheet_label_extracts_filename() {
        assert_eq!(
            shorten_stylesheet_label("https://example.com/static/css/main.css?v=123#top"),
            "main.css"
        );
        assert_eq!(shorten_stylesheet_label("<style>"), "<style>");
        assert_eq!(shorten_stylesheet_label("user-agent"), "user-agent");
    }

    #[test]
    fn parse_css_color_swatch_variants() {
        assert_eq!(
            parse_css_color_swatch("#f0a"),
            Some(Color32::from_rgb(0xFF, 0x00, 0xAA))
        );
        assert_eq!(
            parse_css_color_swatch("#112233"),
            Some(Color32::from_rgb(0x11, 0x22, 0x33))
        );
        assert_eq!(
            parse_css_color_swatch("RGB(10, 20, 30)"),
            Some(Color32::from_rgb(10, 20, 30))
        );
        assert_eq!(
            parse_css_color_swatch("rgba(10, 20, 30, 0.5)"),
            Some(Color32::from_rgba_unmultiplied(10, 20, 30, 128))
        );
        assert_eq!(
            parse_css_color_swatch("rgb(255 0 128 / 50%)"),
            Some(Color32::from_rgba_unmultiplied(255, 0, 128, 128))
        );
        assert_eq!(parse_css_color_swatch("16px solid black"), None);
    }

    #[test]
    fn parse_css_color_swatch_non_ascii_does_not_panic() {
        // Multi-byte UTF-8 sequences matching hex byte lengths (3, 4, 6, 8) must never panic.
        assert_eq!(parse_css_color_swatch("#éa"), None);
        assert_eq!(parse_css_color_swatch("#éé"), None);
        assert_eq!(parse_css_color_swatch("#ééé"), None);
        assert_eq!(parse_css_color_swatch("#éééé"), None);
    }
}
