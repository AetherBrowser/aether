/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Chrome fills for the light and dark browser themes.

/// Fills used by the tab strip, toolbar, location bar and interaction states.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ChromePalette {
    pub tab_strip: egui::Color32,
    pub toolbar: egui::Color32,
    pub location_bar: egui::Color32,
    pub tab_active: egui::Color32,
    pub hover: egui::Color32,
    pub press: egui::Color32,
}

const LIGHT: ChromePalette = ChromePalette {
    tab_strip: egui::Color32::from_rgb(0xeb, 0xeb, 0xed),
    toolbar: egui::Color32::from_rgb(0xfb, 0xfb, 0xfc),
    location_bar: egui::Color32::from_rgb(0xee, 0xee, 0xef),
    tab_active: egui::Color32::from_rgb(0xfb, 0xfb, 0xfc),
    hover: egui::Color32::from_rgb(0xcb, 0xcb, 0xce),
    press: egui::Color32::from_rgb(0xb2, 0xb2, 0xb5),
};

const DARK: ChromePalette = ChromePalette {
    tab_strip: egui::Color32::from_rgb(0x2b, 0x2b, 0x2e),
    toolbar: egui::Color32::from_rgb(0x35, 0x35, 0x38),
    location_bar: egui::Color32::from_rgb(0x2f, 0x2f, 0x32),
    tab_active: egui::Color32::from_rgb(0x35, 0x35, 0x38),
    hover: egui::Color32::from_rgb(0x4a, 0x4a, 0x4e),
    press: egui::Color32::from_rgb(0x5a, 0x5a, 0x5f),
};

pub(crate) fn palette(visuals: &egui::Visuals) -> ChromePalette {
    if visuals.dark_mode { DARK } else { LIGHT }
}

pub(crate) fn tab_strip_fill(visuals: &egui::Visuals) -> egui::Color32 {
    palette(visuals).tab_strip
}

pub(crate) fn toolbar_fill(visuals: &egui::Visuals) -> egui::Color32 {
    palette(visuals).toolbar
}

pub(crate) fn location_bar_fill(visuals: &egui::Visuals) -> egui::Color32 {
    palette(visuals).location_bar
}

pub(crate) fn tab_active_fill(visuals: &egui::Visuals) -> egui::Color32 {
    palette(visuals).tab_active
}

pub(crate) fn tab_hover_fill(visuals: &egui::Visuals) -> egui::Color32 {
    palette(visuals).hover
}

pub(crate) fn tab_press_fill(visuals: &egui::Visuals) -> egui::Color32 {
    palette(visuals).press
}

pub(crate) fn chrome_hover_fill(visuals: &egui::Visuals) -> egui::Color32 {
    palette(visuals).hover
}

pub(crate) fn chrome_press_fill(visuals: &egui::Visuals) -> egui::Color32 {
    palette(visuals).press
}

/// Applies the hover and press fills used by chrome buttons, menus and bookmarks.
pub(crate) fn apply_chrome_interactions(visuals: &mut egui::Visuals) {
    let palette = palette(visuals);
    visuals.widgets.hovered.weak_bg_fill = palette.hover;
    visuals.widgets.hovered.bg_fill = palette.hover;
    visuals.widgets.active.weak_bg_fill = palette.press;
    visuals.widgets.active.bg_fill = palette.press;
    visuals.widgets.open.weak_bg_fill = palette.hover;
    visuals.widgets.open.bg_fill = palette.hover;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_palette_matches_the_specified_fills() {
        let light = egui::Visuals::light();
        assert_eq!(
            tab_strip_fill(&light),
            egui::Color32::from_rgb(0xeb, 0xeb, 0xed)
        );
        assert_eq!(
            toolbar_fill(&light),
            egui::Color32::from_rgb(0xfb, 0xfb, 0xfc)
        );
        assert_eq!(
            location_bar_fill(&light),
            egui::Color32::from_rgb(0xee, 0xee, 0xef)
        );
        assert_eq!(
            tab_active_fill(&light),
            egui::Color32::from_rgb(0xfb, 0xfb, 0xfc)
        );
        assert_eq!(
            tab_hover_fill(&light),
            egui::Color32::from_rgb(0xcb, 0xcb, 0xce)
        );
        assert_eq!(
            tab_press_fill(&light),
            egui::Color32::from_rgb(0xb2, 0xb2, 0xb5)
        );
    }

    #[test]
    fn dark_palette_differs_from_the_light_one() {
        let dark = egui::Visuals::dark();
        assert_ne!(palette(&dark), palette(&egui::Visuals::light()));
        assert_eq!(tab_active_fill(&dark), toolbar_fill(&dark));
    }
}
