/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use egui::{Key, Role, TextEdit, WidgetInfo};

use crate::desktop::icons::{ToolbarIcon, ToolbarIconCache};

const BAR_HEIGHT: f32 = 28.0;
const FIELD_WIDTH: f32 = 220.0;

/// What the user did in the find bar on this frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FindBarCommand {
    /// The query text changed.
    QueryChanged,
    /// Next match (Enter, or the down arrow).
    Next,
    /// Previous match (Shift+Enter, or the up arrow).
    Previous,
    /// The bar was closed. The query is kept for the next open.
    Closed,
    /// The highlight-all checkbox was toggled.
    HighlightChanged,
    /// The window size changed. Keep the current match and bring it back into view.
    Recenter,
}

/// Chrome find bar: query field, `active/total`, previous, next, close.
#[derive(Default)]
pub(crate) struct FindBar {
    open: bool,
    query: String,
    /// 1-based index of the active match. `0` when there is no match.
    active: usize,
    total: usize,
    focus_requested: bool,
    /// When set, every visible match is marked, not only the active one.
    highlight_all: bool,
    /// Bumped on every search so a late result cannot overwrite a newer one.
    generation: u64,
    /// Set when a closed bar is opened again with a query still in the field.
    pending_search: bool,
    /// Set when the webview size changes so the current match is scrolled again.
    pending_recenter: bool,
    /// Last painted close button, so tests can click it without reading egui widget memory.
    close_rect: Option<egui::Rect>,
}

impl FindBar {
    pub(crate) fn open(&mut self) {
        let was_closed = !self.open;
        self.open = true;
        self.focus_requested = true;
        if was_closed && !self.query.is_empty() {
            self.pending_search = true;
        }
    }

    /// Ask the next paint to scroll the current match back into the resized viewport.
    pub(crate) fn recenter_on_resize(&mut self) {
        if self.open && !self.query.is_empty() {
            self.pending_recenter = true;
        }
    }

    /// Drops the match count after the document changes. A following paint searches again
    /// when the bar is open and the query is not empty.
    pub(crate) fn invalidate_document(&mut self) {
        self.active = 0;
        self.total = 0;
        self.generation = self.generation.wrapping_add(1);
        self.pending_search = self.open && !self.query.is_empty();
    }

    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    pub(crate) fn active(&self) -> usize {
        self.active
    }

    pub(crate) fn total(&self) -> usize {
        self.total
    }

    pub(crate) fn highlight_all(&self) -> bool {
        self.highlight_all
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    /// Updates the counter the bar displays. `active` is 1-based and `0` when `total` is `0`.
    pub(crate) fn set_matches(&mut self, active: usize, total: usize) {
        self.total = total;
        self.active = if total == 0 {
            0
        } else {
            active.clamp(1, total)
        };
    }

    /// Paints the bar along the bottom of the window when it is open.
    ///
    /// The field, the counter and the chevrons sit on the left. The close button sits on the right.
    /// The returned rect is the bar, in egui points.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        icons: &mut ToolbarIconCache,
        field_id: egui::Id,
    ) -> (Option<egui::Rect>, Option<FindBarCommand>) {
        if !self.open {
            return (None, None);
        }

        let mut command = None;
        let fill = ui.visuals().window_fill;
        let inner = egui::Panel::bottom("find_bar")
            .frame(
                egui::Frame::default()
                    .fill(fill)
                    .inner_margin(egui::Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(BAR_HEIGHT);
                    ui.spacing_mut().item_spacing.x = 4.0;

                    let field = ui.add_sized(
                        egui::vec2(FIELD_WIDTH, BAR_HEIGHT),
                        TextEdit::singleline(&mut self.query)
                            .id(field_id)
                            .hint_text("Find")
                            .align(egui::Align2::LEFT_CENTER),
                    );
                    field.widget_info(|| {
                        let mut info = WidgetInfo::new(Role::TextInput);
                        info.label = Some("Find".into());
                        info
                    });

                    if field.changed() {
                        self.active = 0;
                        self.total = 0;
                        command = Some(FindBarCommand::QueryChanged);
                    }
                    if std::mem::take(&mut self.focus_requested) {
                        field.request_focus();
                        select_all(ui.ctx(), field_id, &self.query);
                    }
                    let (escape, enter, shift) = ui.input(|input| {
                        (
                            input.key_pressed(Key::Escape),
                            input.key_pressed(Key::Enter),
                            input.modifiers.shift,
                        )
                    });
                    // This egui version has no public setter for `TextEdit`'s escape filter,
                    // and Escape clears the field's focus before `has_focus` is read.
                    // `lost_focus` is still true on that frame, so Escape closes the bar.
                    if escape && (field.has_focus() || field.lost_focus()) {
                        command = Some(FindBarCommand::Closed);
                    }
                    if field.lost_focus() && enter {
                        command = Some(if shift {
                            FindBarCommand::Previous
                        } else {
                            FindBarCommand::Next
                        });
                        field.request_focus();
                    }
                    if command.is_none() && std::mem::take(&mut self.pending_recenter) {
                        command = Some(FindBarCommand::Recenter);
                    }
                    if command.is_none() && std::mem::take(&mut self.pending_search) {
                        self.active = 0;
                        self.total = 0;
                        command = Some(FindBarCommand::QueryChanged);
                    }

                    let label = match_label(self.active, self.total, self.query.is_empty());
                    let count = ui.add(egui::Label::new(label).selectable(false));
                    if self.total == 0 && !self.query.is_empty() {
                        count.on_hover_text("No matches");
                    }

                    if icon_button(ui, icons, ToolbarIcon::ChevronUp, "Previous match").clicked() {
                        command = Some(FindBarCommand::Previous);
                    }
                    if icon_button(ui, icons, ToolbarIcon::ChevronDown, "Next match").clicked() {
                        command = Some(FindBarCommand::Next);
                    }

                    let mut highlight_all = self.highlight_all;
                    let highlight = ui.checkbox(&mut highlight_all, "Highlight all");
                    highlight.widget_info(|| {
                        let mut info = WidgetInfo::new(Role::CheckBox);
                        info.label = Some("Highlight all".into());
                        info.selected = Some(highlight_all);
                        info
                    });
                    if highlight.changed() {
                        self.highlight_all = highlight_all;
                        command = Some(FindBarCommand::HighlightChanged);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let close = icon_button(ui, icons, ToolbarIcon::Close, "Close find");
                        self.close_rect = Some(close.rect);
                        if close.clicked() {
                            command = Some(FindBarCommand::Closed);
                        }
                    });
                });
            });

        if command == Some(FindBarCommand::Closed) {
            self.open = false;
        }
        (Some(inner.response.rect), command)
    }
}

/// The match to select after moving forward or backward. Wraps, and asks for the first
/// match when the total is not known yet.
pub(crate) fn step_match(active: usize, total: usize, forward: bool) -> usize {
    if total == 0 {
        return 1;
    }
    if forward {
        if active == 0 || active >= total {
            1
        } else {
            active + 1
        }
    } else if active <= 1 {
        total
    } else {
        active - 1
    }
}

/// Asks the document to search `query`, select the 1-based `index` match, and report
/// `"active/total"`. The search itself lives on `Document`.
pub(crate) fn find_script(
    query: &str,
    index: usize,
    highlight_all: bool,
    generation: u64,
) -> String {
    let query = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".into());
    let highlight_all = if highlight_all { "true" } else { "false" };
    format!("document.aetherFind({query}, {index}, {highlight_all}, {generation})")
}

pub(crate) fn parse_find_count(text: &str) -> Option<(usize, usize)> {
    let (active, total) = text.split_once('/')?;
    Some((active.parse().ok()?, total.parse().ok()?))
}

fn match_label(active: usize, total: usize, query_empty: bool) -> String {
    if query_empty {
        String::new()
    } else {
        format!("{active}/{total}")
    }
}

fn icon_button(
    ui: &mut egui::Ui,
    icons: &mut ToolbarIconCache,
    icon: ToolbarIcon,
    label: &str,
) -> egui::Response {
    let response = icons.button(ui, icon).on_hover_text(label);
    response.widget_info(|| {
        let mut info = WidgetInfo::new(Role::Button);
        info.label = Some(label.into());
        info
    });
    response
}

fn select_all(ctx: &egui::Context, id: egui::Id, query: &str) {
    if let Some(mut state) = egui::text_edit::TextEditState::load(ctx, id) {
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(query.len()),
            )));
        state.store(ctx, id);
    }
}

#[cfg(test)]
mod tests {
    /// egui 0.38 panics in debug if a frame's texture updates are dropped unused.
    fn finish_ui(mut output: egui::FullOutput) {
        output.textures_delta.clear();
    }

    use super::*;

    #[test]
    fn stepping_wraps_around_the_matches() {
        assert_eq!(step_match(0, 0, true), 1);
        assert_eq!(step_match(1, 3, true), 2);
        assert_eq!(step_match(3, 3, true), 1);
        assert_eq!(step_match(1, 3, false), 3);
        assert_eq!(step_match(2, 3, false), 1);
    }

    #[test]
    fn the_script_result_is_active_over_total() {
        assert_eq!(parse_find_count("2/5"), Some((2, 5)));
        assert_eq!(parse_find_count("0/0"), Some((0, 0)));
        assert_eq!(parse_find_count("nope"), None);
    }

    #[test]
    fn the_counter_stays_blank_until_there_is_a_query() {
        assert_eq!(match_label(0, 0, true), "");
        assert_eq!(match_label(2, 5, false), "2/5");
        assert_eq!(match_label(0, 0, false), "0/0");
    }

    #[test]
    fn set_matches_clamps_the_active_index() {
        let mut bar = FindBar::default();
        bar.set_matches(9, 3);
        assert_eq!((bar.active, bar.total), (3, 3));
        bar.set_matches(1, 0);
        assert_eq!((bar.active, bar.total), (0, 0));
    }

    #[test]
    fn close_hides_the_bar_and_keeps_the_query() {
        let ctx = egui::Context::default();
        let mut icons = ToolbarIconCache::default();
        let mut bar = FindBar::default();
        bar.query = "servo".into();
        bar.open();
        let mut closed = false;
        finish_ui(ctx.run_ui(input(vec![]), |ui| {
            let (_, command) = bar.show(ui, &mut icons, egui::Id::unique("find_bar_query"));
            let _ = ui.label("");
            closed = command == Some(FindBarCommand::Closed);
        }));
        assert!(bar.is_open());
        assert!(!closed);

        let close = bar
            .close_rect
            .expect("close button rect from the first frame");
        finish_ui(ctx.run_ui(input(click(close.center())), |ui| {
            let (_, command) = bar.show(ui, &mut icons, egui::Id::unique("find_bar_query"));
            closed = command == Some(FindBarCommand::Closed);
        }));
        assert!(closed);
        assert!(!bar.is_open());
        assert_eq!(bar.query(), "servo");
    }

    fn input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        }
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }
}
