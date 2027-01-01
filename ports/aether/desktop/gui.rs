/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
#[cfg(any(
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos"
))]
use std::fs;
#[cfg(any(
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos"
))]
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{
    Button, FontDefinitions, Id, Key, Label, LayerId, Order, PaintCallback, Panel, Popup, Role,
    WidgetInfo, pos2,
};
#[cfg(any(
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos"
))]
use egui::{FontData, FontFamily};
use egui_glow::{CallbackFn, EguiGlow};
use egui_winit::EventResponse;
use euclid::{Length, Point2D, Rect, Scale, Size2D};
#[cfg(any(
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos"
))]
use log::info;
use servo::{
    DeviceIndependentPixel, DevicePixel, EmbedderControlId, Image, JSValue, LoadStatus,
    OffscreenRenderingContext, PixelFormat, RenderingContext, TooltipControl, WebView, WebViewId,
};
use url::Url;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::{ResizeDirection, Window};

use crate::desktop::bookmarks_bar::{BookmarksBar, BookmarksBarAction};
use crate::desktop::event_loop::AppEvent;
use crate::desktop::find_bar::{
    FindBar, FindBarCommand, find_script, parse_find_count, step_match,
};
use crate::desktop::headed_window::{self, TOOLTIP_DELAY};
use crate::desktop::icons::{
    LIGHT_CHROME_HOVER, LIGHT_CHROME_PRESS, LOCATION_BUTTON_SIZE, NAVIGATION_CONTROL_SIZE,
    TOOLBAR_BUTTON_CORNER_RADIUS, ToolbarIcon, ToolbarIconCache, apply_light_chrome_interactions,
};
use crate::desktop::menu::AppMenu;
use crate::desktop::shortcuts::BrowserAction;
use crate::desktop::webview_widget::WebViewWidget;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use crate::desktop::window_frame::{self, WindowFramePainter};
use crate::home::{AETHER_HOME_URL, BLANK_URL};
use crate::parser::complete_com_domain;
use crate::running_app_state::{RunningAppState, UserInterfaceCommand};
use crate::window::{
    ServoShellWindow, TopLevelWebViewCreationRequest, can_view_source, new_tab_url,
};

pub struct ActiveTooltip {
    id: EmbedderControlId,
    webview_id: WebViewId,
    text: String,
    shown_at: Instant,
}

/// Space between the bookmark star and the frame of the location bar.
const BOOKMARK_STAR_INSET: f32 = (NAVIGATION_CONTROL_SIZE - LOCATION_BUTTON_SIZE) / 2.0;

/// Corner radius of the location bar, concentric with the hover square of the bookmark star.
pub(crate) const LOCATION_CORNER_RADIUS: u8 =
    TOOLBAR_BUTTON_CORNER_RADIUS + BOOKMARK_STAR_INSET as u8;

/// Margin of the bookmarks bar, whose first item lines up with the first toolbar button.
const BOOKMARKS_BAR_MARGIN: egui::Margin = egui::Margin::symmetric(4, 2);

/// Size of a window button in the titlebar, matching the native caption controls.
#[cfg(not(target_os = "macos"))]
const WINDOW_CONTROL_SIZE: f32 = 24.0;

/// Space between the close button and the right edge of the window frame.
#[cfg(not(target_os = "macos"))]
const WINDOW_CONTROLS_RIGHT_MARGIN: f32 = 8.0;

/// Three window controls: minimize, maximize, close, plus the right margin.
#[cfg(not(target_os = "macos"))]
const WINDOW_CONTROLS_WIDTH: f32 = WINDOW_CONTROL_SIZE * 3.0 + 8.0 + WINDOW_CONTROLS_RIGHT_MARGIN;

/// Empty titlebar space kept so the window can still be dragged when many tabs are open.
const TITLEBAR_DRAG_MIN_WIDTH: f32 = 30.0;

/// Margin of the location bar text, which stops before the bookmark star.
const LOCATION_TEXT_MARGIN: egui::Margin = egui::Margin {
    left: 8,
    right: (LOCATION_BUTTON_SIZE + 2.0 * BOOKMARK_STAR_INSET) as i8,
    top: 2,
    bottom: 2,
};

/// The egui id of the location bar.
fn location_id() -> Id {
    Id::unique("location_input")
}

/// Light chrome: tab strip.
const LIGHT_TAB_STRIP: egui::Color32 = egui::Color32::from_rgb(0xeb, 0xeb, 0xed);
/// Light chrome: toolbar and bookmarks bar.
const LIGHT_TOOLBAR: egui::Color32 = egui::Color32::from_rgb(0xfb, 0xfb, 0xfc);
/// Light chrome: location bar.
const LIGHT_LOCATION_BAR: egui::Color32 = egui::Color32::from_rgb(0xee, 0xee, 0xef);
/// Light chrome: active tab, matching the toolbar.
const LIGHT_TAB_ACTIVE: egui::Color32 = egui::Color32::from_rgb(0xfb, 0xfb, 0xfc);

fn tab_strip_fill(visuals: &egui::Visuals) -> egui::Color32 {
    if visuals.dark_mode {
        visuals.window_fill
    } else {
        LIGHT_TAB_STRIP
    }
}

fn toolbar_fill(visuals: &egui::Visuals) -> egui::Color32 {
    if visuals.dark_mode {
        visuals.window_fill
    } else {
        LIGHT_TOOLBAR
    }
}

fn location_bar_fill(visuals: &egui::Visuals) -> egui::Color32 {
    if visuals.dark_mode {
        visuals.text_edit_bg_color()
    } else {
        LIGHT_LOCATION_BAR
    }
}

fn tab_active_fill(visuals: &egui::Visuals) -> egui::Color32 {
    if visuals.dark_mode {
        visuals.widgets.active.weak_bg_fill
    } else {
        LIGHT_TAB_ACTIVE
    }
}

fn tab_hover_fill(visuals: &egui::Visuals) -> egui::Color32 {
    if visuals.dark_mode {
        visuals.widgets.active.weak_bg_fill
    } else {
        LIGHT_CHROME_HOVER
    }
}

fn tab_press_fill(visuals: &egui::Visuals) -> egui::Color32 {
    if visuals.dark_mode {
        visuals.widgets.active.weak_bg_fill
    } else {
        LIGHT_CHROME_PRESS
    }
}

/// Circle fill of a caption button. Circles appear on hover and press.
#[cfg(not(target_os = "macos"))]
fn window_control_circle_fill(
    visuals: &egui::Visuals,
    hovered: bool,
    pressed: bool,
) -> Option<egui::Color32> {
    if !visuals.dark_mode {
        if pressed {
            Some(LIGHT_CHROME_PRESS)
        } else if hovered {
            Some(LIGHT_CHROME_HOVER)
        } else {
            None
        }
    } else if pressed {
        Some(visuals.widgets.active.weak_bg_fill)
    } else if hovered {
        Some(visuals.widgets.hovered.weak_bg_fill)
    } else {
        None
    }
}

/// The location bar text for `url`: empty on the new tab page, as in other browsers.
fn location_text(url: &Url) -> String {
    if [AETHER_HOME_URL, BLANK_URL].contains(&url.as_str()) {
        String::new()
    } else {
        url.to_string()
    }
}

/// Latest search result for one tab: generation, active match, total.
type FindOutcome = (u64, usize, usize);

/// The user interface of a headed servoshell. Currently this is implemented via
/// egui.
pub struct Gui {
    rendering_context: Rc<OffscreenRenderingContext>,
    context: EguiGlow,
    toolbar_height: Length<f32, DeviceIndependentPixel>,

    location: String,

    /// Whether the location has been edited by the user without clicking Go.
    location_dirty: bool,

    /// The tab whose location the location bar shows.
    location_webview: Option<WebViewId>,

    /// Locations edited without clicking Go in tabs that are not active.
    edited_locations: HashMap<WebViewId, String>,

    /// Whether a shortcut asked to focus the location bar on the next update.
    location_focus_requested: bool,

    /// Find bar of each tab. A search opened on one page stays on that page.
    find_bars: HashMap<WebViewId, FindBar>,

    /// Screen rect of the find bar, in device-independent pixels. Empty when it is closed.
    find_bar_rect: egui::Rect,

    /// Latest `(generation, active, total)` per tab, written when that page's search finishes.
    find_outcome: Rc<RefCell<HashMap<WebViewId, FindOutcome>>>,

    /// The [`LoadStatus`] of the active `WebView`.
    load_status: LoadStatus,

    /// The text to display in the status bar on the bottom of the window.
    status_text: Option<String>,

    pub tooltip: Option<ActiveTooltip>,

    /// Whether or not the current `WebView` can navigate backward.
    can_go_back: bool,

    /// Whether or not the current `WebView` can navigate forward.
    can_go_forward: bool,

    /// Handle to the GPU texture of the favicon.
    ///
    /// These need to be cached across egui draw calls.
    favicon_textures: HashMap<WebViewId, (egui::TextureHandle, egui::load::SizedTexture)>,

    /// Rasterized SVG toolbar icons, cached across frames.
    toolbar_icons: ToolbarIconCache,

    /// Hamburger menu opened from the toolbar.
    app_menu: AppMenu,

    /// The bookmarks bar below the location bar.
    bookmarks_bar: BookmarksBar,

    /// What the user asked from the bookmarks bar, done by the window after the update.
    bookmarks_bar_action: Option<BookmarksBarAction>,

    /// Action chosen in the application menu, performed by the window after the update.
    app_menu_action: Option<BrowserAction>,

    /// Pages whose docked developer tools panel is open.
    ///
    /// Opening the panel on one page leaves the others unchanged.
    devtools_open: HashSet<WebViewId>,

    /// Screen rect of the docked developer tools panel, in device-independent pixels.
    ///
    /// Empty when the panel is closed. Pointer events inside this rect stay in egui
    /// so the close button works and the page does not receive them.
    devtools_rect: egui::Rect,

    /// A record of accessibility tree ids that correspond to extant WebViews and have already been
    /// sent to AccessKit. This is used to avoid focusing a grafted tree before it has been sent.
    /// Pruned at the end of each GUI update.
    sent_webview_accesskit_trees: HashSet<accesskit::TreeId>,

    /// AccessKit tree updates pending to be sent during the next call to [`Self::update`].
    /// This allows us to ensure that graft nodes are sent before the subtrees they graft.
    pending_accesskit_updates: Vec<accesskit::TreeUpdate>,

    /// Whether the [`WebViewWidget`] corresponding to the currently active [`WebView`] has keyboard
    /// focus within the egui interface. This remains `true` even if the application loses system
    /// focus, so that application focus can be re-set to the [`WebViewWidget`] once the application
    /// regains system focus.
    webview_widget_focused: bool,

    /// Clips the two top window corners on Linux, matching Firefox and Chrome.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    window_frame: Option<WindowFramePainter>,

    /// Whether the current frame should clip the top window corners.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    clip_window_corners: Cell<bool>,
}

pub(crate) fn truncate_with_ellipsis(input: &str, max_length: usize) -> String {
    if input.chars().count() > max_length {
        let truncated: String = input.chars().take(max_length.saturating_sub(1)).collect();
        format!("{}…", truncated)
    } else {
        input.to_string()
    }
}

#[cfg(any(
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "macos"
))]
fn load_cjk_fonts(font_candidates: &[(&str, &str)]) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let mut loaded_font_names = Vec::new();

    for (path_str, font_name) in font_candidates.iter() {
        let font_path = Path::new(path_str);
        if font_path.exists() {
            match fs::read(font_path) {
                Ok(bytes) => {
                    if !fonts.font_data.contains_key(*font_name) {
                        fonts
                            .font_data
                            .insert(font_name.to_string(), Arc::new(FontData::from_owned(bytes)));
                        loaded_font_names.push(font_name.to_string());
                        info!("Loaded font: {}", font_name);
                    }
                },
                Err(error) => {
                    info!("Failed to read font {}: {}", font_name, error);
                },
            }
        }
    }

    if !loaded_font_names.is_empty() &&
        let Some(proportional) = fonts.families.get_mut(&FontFamily::Proportional)
    {
        proportional.append(&mut loaded_font_names);
    }

    fonts
}

#[cfg(target_os = "windows")]
fn configure_fonts() -> FontDefinitions {
    load_cjk_fonts(&[
        (r"C:\Windows\Fonts\malgun.ttf", "Malgun Gothic"), // Korean
        (r"C:\Windows\Fonts\msyh.ttc", "Microsoft YaHei"), // Chinese + Japanese
    ])
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn configure_fonts() -> FontDefinitions {
    load_cjk_fonts(&[
        (
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "Noto Sans CJK",
        ), // Ubuntu/Debian
        (
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "Noto Sans CJK",
        ), // Fedora/Arch
        // FreeBSD splits the Noto CJK fonts into regional subsets
        (
            "/usr/local/share/fonts/noto/NotoSansCJKhk-Regular.otf",
            "Noto Sans CJK HK",
        ),
        (
            "/usr/local/share/fonts/noto/NotoSansCJKjp-Regular.otf",
            "Noto Sans CJK JP",
        ),
        (
            "/usr/local/share/fonts/noto/NotoSansCJKkr-Regular.otf",
            "Noto Sans CJK KR",
        ),
        (
            "/usr/local/share/fonts/noto/NotoSansCJKsc-Regular.otf",
            "Noto Sans CJK SC",
        ),
        (
            "/usr/local/share/fonts/noto/NotoSansCJKtc-Regular.otf",
            "Noto Sans CJK TC",
        ),
        (
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "WenQuanYi Micro Hei",
        ), // common fallback
        (
            "/usr/local/share/fonts/wqy/wqy-microhei.ttc",
            "WenQuanYi Micro Hei",
        ), // FreeBSD
    ])
}

#[cfg(target_os = "macos")]
fn configure_fonts() -> FontDefinitions {
    load_cjk_fonts(&[
        (
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
            "Apple SD Gothic Neo",
        ), // Korean
        ("/System/Library/Fonts/STHeiti Medium.ttc", "STHeiti Medium"), // Chinese + Japanese
    ])
}

/// Right-hand developer tools dock produced by [`Gui::show_devtools_dock`].
struct DevtoolsDock {
    close_clicked: bool,
    panel_rect: egui::Rect,
    /// Close button bounds. Read by tests that click it.
    #[cfg_attr(not(test), allow(dead_code))]
    close_button_rect: egui::Rect,
}

/// Toolbar, open application menu, or the docked developer tools panel.
fn pointer_hits_browser_chrome(
    toolbar_height: f32,
    menu_contains_pointer: bool,
    devtools_rect: egui::Rect,
    find_bar_rect: egui::Rect,
    position: Point2D<f32, DeviceIndependentPixel>,
) -> bool {
    let point = egui::pos2(position.x, position.y);
    position.y < toolbar_height ||
        menu_contains_pointer ||
        devtools_rect.contains(point) ||
        find_bar_rect.contains(point)
}

/// A caption button in the window frame.
#[cfg(not(target_os = "macos"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowControl {
    Minimize,
    Maximize,
    Restore,
    Close,
}

#[cfg(not(target_os = "macos"))]
impl WindowControl {
    fn label(self) -> &'static str {
        match self {
            Self::Minimize => "Minimize",
            Self::Maximize => "Maximize",
            Self::Restore => "Restore",
            Self::Close => "Close",
        }
    }
}

fn cursor_for_resize(direction: ResizeDirection) -> egui::CursorIcon {
    match direction {
        ResizeDirection::North => egui::CursorIcon::ResizeNorth,
        ResizeDirection::South => egui::CursorIcon::ResizeSouth,
        ResizeDirection::East => egui::CursorIcon::ResizeEast,
        ResizeDirection::West => egui::CursorIcon::ResizeWest,
        ResizeDirection::NorthEast => egui::CursorIcon::ResizeNorthEast,
        ResizeDirection::NorthWest => egui::CursorIcon::ResizeNorthWest,
        ResizeDirection::SouthEast => egui::CursorIcon::ResizeSouthEast,
        ResizeDirection::SouthWest => egui::CursorIcon::ResizeSouthWest,
    }
}

#[cfg(not(target_os = "macos"))]
fn paint_window_control_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    control: WindowControl,
    color: egui::Color32,
) {
    let stroke = egui::Stroke::new(1.4, color);
    let center = rect.center();
    match control {
        WindowControl::Minimize => {
            painter.hline((center.x - 5.0)..=(center.x + 5.0), center.y, stroke);
        },
        WindowControl::Maximize => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(9.0, 9.0)),
                0.0,
                stroke,
                egui::StrokeKind::Inside,
            );
        },
        WindowControl::Restore => {
            let back = egui::Rect::from_min_size(
                egui::pos2(center.x - 2.5, center.y - 5.5),
                egui::vec2(8.0, 8.0),
            );
            let front = egui::Rect::from_min_size(
                egui::pos2(center.x - 5.5, center.y - 2.5),
                egui::vec2(8.0, 8.0),
            );
            painter.rect_stroke(back, 0.0, stroke, egui::StrokeKind::Inside);
            painter.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Inside);
        },
        WindowControl::Close => {
            painter.line_segment(
                [
                    egui::pos2(center.x - 4.5, center.y - 4.5),
                    egui::pos2(center.x + 4.5, center.y + 4.5),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(center.x + 4.5, center.y - 4.5),
                    egui::pos2(center.x - 4.5, center.y + 4.5),
                ],
                stroke,
            );
        },
    }
}

impl Drop for Gui {
    fn drop(&mut self) {
        self.rendering_context
            .make_current()
            .expect("Could not make window RenderingContext current");
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if let Some(window_frame) = &self.window_frame {
            window_frame.destroy();
        }
        self.context.destroy();
    }
}

impl Gui {
    pub(crate) fn new(
        winit_window: &Window,
        event_loop: &ActiveEventLoop,
        event_loop_proxy: EventLoopProxy<AppEvent>,
        rendering_context: Rc<OffscreenRenderingContext>,
        initial_url: Url,
        device_pixel_override: Option<f32>,
    ) -> Self {
        rendering_context
            .make_current()
            .expect("Could not make window RenderingContext current");
        let mut context = EguiGlow::new(
            event_loop,
            rendering_context.glow_gl_api(),
            None,
            None,
            false,
        );

        let font_definitions = configure_fonts();
        context.egui_ctx.set_fonts(font_definitions);

        context
            .egui_winit
            .init_accesskit(event_loop, winit_window, event_loop_proxy);
        winit_window.set_visible(true);

        context.egui_ctx.options_mut(|options| {
            // Disable the builtin egui handlers for the Ctrl+Plus, Ctrl+Minus and Ctrl+0
            // shortcuts as they don't work well with servoshell's `device-pixel-ratio` CLI argument.
            options.zoom_with_keyboard = false;

            // On platforms where winit fails to obtain a system theme, fall back to a light theme
            // since it is the more common default.
            options.fallback_theme = egui::Theme::Light;

            // Set the zoom before the first frame. egui otherwise uses a 10000² placeholder
            // size when a pending zoom is applied with no previous frame, which panics when
            // creating the RenderingContext (same fix as servoshell #49812).
            options.zoom_factor = device_pixel_override.map_or(1.0, |device_pixel_override| {
                device_pixel_override / winit_window.scale_factor() as f32
            });
        });
        context.egui_ctx.all_styles_mut(|style| {
            apply_light_chrome_interactions(&mut style.visuals);
        });

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let window_frame = WindowFramePainter::new(rendering_context.glow_gl_api());

        Self {
            rendering_context,
            context,
            toolbar_height: Default::default(),
            location: location_text(&initial_url),
            location_dirty: false,
            location_webview: None,
            edited_locations: Default::default(),
            location_focus_requested: false,
            find_bars: HashMap::default(),
            find_bar_rect: egui::Rect::NOTHING,
            find_outcome: Rc::new(RefCell::new(HashMap::new())),
            load_status: LoadStatus::Complete,
            status_text: None,
            tooltip: None,
            can_go_back: false,
            can_go_forward: false,
            favicon_textures: Default::default(),
            toolbar_icons: Default::default(),
            app_menu: Default::default(),
            app_menu_action: None,
            bookmarks_bar: Default::default(),
            bookmarks_bar_action: None,
            devtools_open: Default::default(),
            devtools_rect: egui::Rect::NOTHING,
            sent_webview_accesskit_trees: Default::default(),
            pending_accesskit_updates: vec![],
            webview_widget_focused: false,
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            window_frame,
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            clip_window_corners: Cell::new(false),
        }
    }

    pub(crate) fn has_keyboard_focus(&self) -> bool {
        self.context
            .egui_ctx
            .memory(|memory| memory.focused().is_some())
    }

    /// Whether a text field of the interface has keyboard focus.
    pub(crate) fn is_editing_text(&self) -> bool {
        self.context.egui_ctx.text_edit_focused()
    }

    /// Focuses the location bar and selects its text on the next update.
    pub(crate) fn focus_location_bar(&mut self) {
        self.location_focus_requested = true;
    }

    /// Opens the find bar of `webview` and focuses its field on the next update.
    pub(crate) fn open_find_bar(&mut self, webview: WebViewId) {
        self.find_bars.entry(webview).or_default().open();
    }

    /// Opens or closes the docked developer tools for this page only.
    pub(crate) fn toggle_developer_tools(&mut self, webview_id: WebViewId) {
        if !self.devtools_open.remove(&webview_id) {
            self.devtools_open.insert(webview_id);
        }
    }

    /// Opens or closes the application menu from the keyboard on the next update.
    pub(crate) fn toggle_app_menu(&mut self) {
        self.app_menu.toggle_from_keyboard();
    }

    pub(crate) fn take_app_menu_action(&mut self) -> Option<BrowserAction> {
        self.app_menu_action.take()
    }

    /// See [`webview_widget_focused`](#structfield.webview_widget_focused)
    pub(crate) fn webview_widget_focused(&self) -> bool {
        self.webview_widget_focused
    }

    /// See [`webview_widget_focused`](#structfield.webview_widget_focused)
    pub(crate) fn set_webview_widget_focused(&mut self, focused: bool) {
        self.webview_widget_focused = focused;
    }

    pub(crate) fn take_bookmarks_bar_action(&mut self) -> Option<BookmarksBarAction> {
        self.bookmarks_bar_action.take()
    }

    pub(crate) fn on_window_event(
        &mut self,
        winit_window: &Window,
        event: &WindowEvent,
    ) -> EventResponse {
        self.context.on_window_event(winit_window, event)
    }

    /// The height of the top toolbar of this user inteface ie the distance from the top of the
    /// window to the position of the `WebView`.
    pub(crate) fn toolbar_height(&self) -> Length<f32, DeviceIndependentPixel> {
        self.toolbar_height
    }

    /// Return true iff the given position is over the egui toolbar, the open app menu,
    /// or the docked developer tools panel.
    pub(crate) fn is_in_egui_toolbar_rect(
        &self,
        position: Point2D<f32, DeviceIndependentPixel>,
    ) -> bool {
        pointer_hits_browser_chrome(
            self.toolbar_height.get(),
            self.menu_contains_pointer(position),
            self.devtools_rect,
            self.find_bar_rect,
            position,
        )
    }

    /// Whether the application menu or a menu of the bookmarks bar is open over the page.
    pub(crate) fn is_menu_open(&self) -> bool {
        self.app_menu.is_open() || Popup::is_any_open(&self.context.egui_ctx)
    }

    /// Whether an item of the interface, such as a bookmark of the bar, is being dragged.
    pub(crate) fn is_dragging(&self) -> bool {
        self.context.egui_ctx.dragged_id().is_some() || self.bookmarks_bar.is_dragging()
    }

    /// Forgets the drag of a bookmark, and returns whether there was one.
    pub(crate) fn cancel_bookmark_drag(&mut self) -> bool {
        self.bookmarks_bar.cancel_drag()
    }

    /// Whether the pointer is over an open menu, which overlays the page.
    pub(crate) fn menu_contains_pointer(
        &self,
        position: Point2D<f32, DeviceIndependentPixel>,
    ) -> bool {
        self.app_menu.contains_pointer(position) ||
            self.context
                .egui_ctx
                .layer_id_at(pos2(position.x, position.y))
                .is_some_and(|layer| layer.order == Order::Foreground)
    }

    /// Draws the bookmark star over the right end of the location bar.
    fn bookmark_star(
        ui: &mut egui::Ui,
        toolbar_icons: &mut ToolbarIconCache,
        location_rect: egui::Rect,
        bookmarked: bool,
    ) -> egui::Response {
        let (icon, label) = if bookmarked {
            (ToolbarIcon::Bookmark, "Remove bookmark")
        } else {
            (ToolbarIcon::BookmarkHollow, "Bookmark this page")
        };
        let mut star_rect = location_rect;
        star_rect.max.x -= BOOKMARK_STAR_INSET;
        let star = ui
            .scope_builder(egui::UiBuilder::new().max_rect(star_rect), |ui| {
                toolbar_icons.location_button(ui, icon).on_hover_text(label)
            })
            .inner;
        star.widget_info(|| {
            let mut info = WidgetInfo::new(Role::Button);
            info.label = Some(label.into());
            info.selected = Some(bookmarked);
            info
        });
        star
    }

    /// Draws a browser tab, checking for clicks and queues appropriate [`UserInterfaceCommand`]s.
    /// Using a custom widget here would've been nice, but it doesn't seem as though egui
    /// supports that, so we arrange multiple Widgets in a way that they look connected.
    fn browser_tab(
        ui: &mut egui::Ui,
        toolbar_icons: &mut ToolbarIconCache,
        window: &ServoShellWindow,
        webview: WebView,
        favicon_texture: Option<egui::load::SizedTexture>,
    ) {
        let label = match (webview.page_title(), webview.url()) {
            (Some(title), _) if !title.is_empty() => title,
            (_, Some(url)) => url.to_string(),
            _ => "New Tab".into(),
        };
        let inactive_bg_color = tab_strip_fill(ui.visuals());
        let active_bg_color = tab_active_fill(ui.visuals());
        let hover_bg_color = tab_hover_fill(ui.visuals());
        let press_bg_color = tab_press_fill(ui.visuals());
        let active = window.active_webview().map(|webview| webview.id()) == Some(webview.id());

        // Setup a tab frame that will contain the favicon, title and close button
        let mut tab_frame = egui::Frame::NONE.corner_radius(4).begin(ui);
        let tab_pressed;
        {
            tab_frame.content_ui.add_space(5.0);

            let visuals = tab_frame.content_ui.visuals_mut();
            // Remove the stroke so we don't see the border between the close button and the label
            visuals.widgets.active.bg_stroke.width = 0.0;
            visuals.widgets.hovered.bg_stroke.width = 0.0;
            // Now we make sure the fill color is always the same, irrespective of state, that way
            // we can make sure that both the label and close button have the same background color
            visuals.widgets.noninteractive.weak_bg_fill = inactive_bg_color;
            visuals.widgets.inactive.weak_bg_fill = inactive_bg_color;
            visuals.widgets.hovered.weak_bg_fill = if active {
                active_bg_color
            } else {
                hover_bg_color
            };
            visuals.widgets.active.weak_bg_fill = press_bg_color;
            visuals.selection.bg_fill = active_bg_color;
            visuals.selection.stroke.color = visuals.widgets.active.fg_stroke.color;
            visuals.widgets.hovered.fg_stroke.color = visuals.widgets.active.fg_stroke.color;

            // Expansion would also show that they are 2 separate widgets
            visuals.widgets.active.expansion = 0.0;
            visuals.widgets.hovered.expansion = 0.0;

            if let Some(favicon) = favicon_texture {
                tab_frame.content_ui.add(
                    egui::Image::from_texture(favicon)
                        .fit_to_exact_size(egui::vec2(16.0, 16.0))
                        .bg_fill(egui::Color32::TRANSPARENT),
                );
            }

            let tab = tab_frame
                .content_ui
                // No frame: its interact rect is taller than the tab, so only the tab frame is filled.
                .add(Button::selectable(active, truncate_with_ellipsis(&label, 20)).frame(false))
                .on_hover_ui(|ui| {
                    ui.label(&label);
                });

            let close_button = tab_frame.content_ui.add(
                toolbar_icons
                    .image_button(&tab_frame.content_ui, ToolbarIcon::Close)
                    .fill(egui::Color32::TRANSPARENT),
            );
            close_button.widget_info(|| {
                let mut info = WidgetInfo::new(Role::Button);
                info.label = Some("Close".into());
                info
            });
            if close_button.clicked() || close_button.middle_clicked() || tab.middle_clicked() {
                window
                    .queue_user_interface_command(UserInterfaceCommand::CloseWebView(webview.id()));
            } else if !active && tab.clicked() {
                window.activate_webview(webview.id());
            }
            // The frame only senses hover, so the press fill comes from the inner widgets.
            tab_pressed =
                tab.is_pointer_button_down_on() || close_button.is_pointer_button_down_on();
        }

        let response = tab_frame.allocate_space(ui);
        let fill_color = if tab_pressed {
            press_bg_color
        } else if active {
            active_bg_color
        } else if response.hovered() {
            hover_bg_color
        } else {
            inactive_bg_color
        };
        tab_frame.frame.fill = fill_color;
        tab_frame.end(ui);
    }

    /// Minimize, maximize and close, on the same row as the tabs.
    #[cfg(not(target_os = "macos"))]
    fn window_controls(ui: &mut egui::Ui, window: &ServoShellWindow, winit_window: &Window) {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.add_space(4.0);
        if Self::window_control_button(ui, WindowControl::Minimize).clicked() {
            winit_window.set_minimized(true);
        }
        let maximized = winit_window.is_maximized();
        let maximize = if maximized {
            WindowControl::Restore
        } else {
            WindowControl::Maximize
        };
        if Self::window_control_button(ui, maximize).clicked() {
            winit_window.set_maximized(!maximized);
        }
        if Self::window_control_button(ui, WindowControl::Close).clicked() {
            window.schedule_close();
        }
        ui.add_space(WINDOW_CONTROLS_RIGHT_MARGIN);
    }

    #[cfg(not(target_os = "macos"))]
    fn window_control_button(ui: &mut egui::Ui, control: WindowControl) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(WINDOW_CONTROL_SIZE, WINDOW_CONTROL_SIZE),
            egui::Sense::click(),
        );
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        if let Some(fill) = window_control_circle_fill(ui.visuals(), hovered, pressed) {
            ui.painter()
                .circle_filled(rect.center(), WINDOW_CONTROL_SIZE / 2.0, fill);
        }
        paint_window_control_icon(ui.painter(), rect, control, ui.visuals().text_color());
        response.widget_info(|| {
            let mut info = WidgetInfo::new(Role::Button);
            info.label = Some(control.label().into());
            info
        });
        response.on_hover_text(control.label())
    }

    /// Header of the docked developer tools panel.
    ///
    /// The boolean is true when the close button is clicked. The rect is that button.
    fn devtools_header(
        ui: &mut egui::Ui,
        toolbar_icons: &mut ToolbarIconCache,
    ) -> (bool, egui::Rect) {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let close_button = toolbar_icons
                    .button(ui, ToolbarIcon::Close)
                    .on_hover_text("Close developer tools");
                close_button.widget_info(|| {
                    let mut info = WidgetInfo::new(Role::Button);
                    info.label = Some("Close developer tools".into());
                    info
                });
                (close_button.clicked(), close_button.rect)
            })
            .inner
        })
        .inner
    }

    /// Dock developer tools on the right half of `ui`. The page keeps the left half.
    fn show_devtools_dock(ui: &mut egui::Ui, toolbar_icons: &mut ToolbarIconCache) -> DevtoolsDock {
        let split_width = (ui.available_rect_before_wrap().width() / 2.0).max(1.0);
        let frame = egui::Frame::default()
            .fill(ui.style().visuals.panel_fill)
            .inner_margin(4.0);
        let mut close_clicked = false;
        let mut close_button_rect = egui::Rect::NOTHING;
        let panel = Panel::right("devtools")
            .frame(frame)
            .exact_size(split_width)
            .resizable(false)
            .show(ui, |ui| {
                (close_clicked, close_button_rect) = Self::devtools_header(ui, toolbar_icons);
                // Fill the dock so the reserved rect is the full right half,
                // not just the header row.
                ui.allocate_space(ui.available_size());
            });
        DevtoolsDock {
            close_clicked,
            panel_rect: panel.response.rect,
            close_button_rect,
        }
    }

    /// Update the user interface, but do not paint the updated state.
    pub(crate) fn update(
        &mut self,
        state: &RunningAppState,
        window: &ServoShellWindow,
        headed_window: &headed_window::HeadedWindow,
    ) {
        self.rendering_context
            .make_current()
            .expect("Could not make RenderingContext current");
        let Self {
            rendering_context,
            context,
            toolbar_height,
            location,
            location_dirty,
            location_focus_requested,
            favicon_textures,
            toolbar_icons,
            app_menu,
            app_menu_action,
            bookmarks_bar,
            bookmarks_bar_action,
            ..
        } = self;

        let winit_window = headed_window.winit_window();
        context.run(winit_window, |ctx| {
            load_pending_favicons(ctx, window, favicon_textures);

            // TODO: While in fullscreen add some way to mitigate the increased phishing risk
            // when not displaying the URL bar: https://github.com/servo/servo/issues/32443
            // Show toolbar unless fullscreen is from document (web API)
            if !headed_window.is_fullscreen_from_document() {
                let mut menu_button = None;
                let bar_visibility = state.bookmarks_bar().visibility();
                let active_url = window.active_webview().and_then(|webview| webview.url());
                let shows_bookmarks_bar = bar_visibility.shows_bar(active_url.as_ref());
                let mut location_rect = egui::Rect::NOTHING;
                let chrome_style = ctx.global_style();
                let tabs_frame = egui::Frame::default()
                    .fill(tab_strip_fill(&chrome_style.visuals))
                    .inner_margin(4.0);
                let toolbar_frame = egui::Frame::default()
                    .fill(toolbar_fill(&chrome_style.visuals))
                    .inner_margin(4.0);

                // Tabs and window buttons share the native window header.
                let show_window_controls = !headed_window.is_fullscreen();
                Panel::top("tabs")
                    .frame(tabs_frame)
                    .show_separator_line(false)
                    .show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        ui.available_size(),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            // Native traffic lights stay on the leading edge of the macOS titlebar.
                            #[cfg(target_os = "macos")]
                            if show_window_controls {
                                ui.add_space(70.0);
                            }

                            let controls_width = {
                                #[cfg(not(target_os = "macos"))]
                                {
                                    if show_window_controls {
                                        WINDOW_CONTROLS_WIDTH
                                    } else {
                                        0.0
                                    }
                                }
                                #[cfg(target_os = "macos")]
                                {
                                    0.0
                                }
                            };
                            let tabs_width = (ui.available_width() -
                                controls_width -
                                TITLEBAR_DRAG_MIN_WIDTH)
                                .max(0.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(tabs_width, ui.available_height()),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    egui::ScrollArea::horizontal()
                                        .scroll_bar_visibility(
                                            egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                        )
                                        .show(ui, |ui| {
                                            ui.allocate_ui_with_layout(
                                                ui.available_size(),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    for (id, webview) in
                                                        window.webviews().into_iter()
                                                    {
                                                        let favicon = favicon_textures
                                                            .get(&id)
                                                            .map(|(_, favicon)| favicon)
                                                            .copied();
                                                        Self::browser_tab(
                                                            ui,
                                                            toolbar_icons,
                                                            window,
                                                            webview,
                                                            favicon,
                                                        );
                                                    }

                                                    let new_tab_button = toolbar_icons
                                                        .button(ui, ToolbarIcon::Plus)
                                                        .on_hover_text("New tab");
                                                    new_tab_button.widget_info(|| {
                                                        let mut info = WidgetInfo::new(Role::Button);
                                                        info.label = Some("New tab".into());
                                                        info
                                                    });
                                                    if new_tab_button.clicked() {
                                                        window.queue_user_interface_command(
                                                            UserInterfaceCommand::NewWebView(
                                                                TopLevelWebViewCreationRequest::WithUrl(
                                                                    new_tab_url(),
                                                                ),
                                                            ),
                                                        );
                                                        *location_focus_requested = true;
                                                        ui.ctx().request_repaint();
                                                    }
                                                },
                                            );
                                        });
                                },
                            );

                            let drag_width = (ui.available_width() - controls_width).max(0.0);
                            let (_drag_rect, drag) = ui.allocate_exact_size(
                                egui::vec2(drag_width, ui.available_height()),
                                egui::Sense::click_and_drag(),
                            );
                            if drag.double_clicked() {
                                winit_window.set_maximized(!winit_window.is_maximized());
                            } else if drag.drag_started_by(egui::PointerButton::Primary) {
                                let _ = winit_window.drag_window();
                            }

                            #[cfg(not(target_os = "macos"))]
                            if show_window_controls {
                                Self::window_controls(ui, window, winit_window);
                            }
                        },
                    );
                });

                let toolbar = Panel::top("toolbar")
                    .frame(toolbar_frame)
                    .show_separator_line(!shows_bookmarks_bar);
                let toolbar = toolbar.show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        ui.available_size(),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;

                            let back_button = ui
                                .add_enabled_ui(self.can_go_back, |ui| {
                                    toolbar_icons
                                        .navigation_button(ui, ToolbarIcon::Back)
                                        .on_hover_text("Back")
                                })
                                .inner;
                            back_button.widget_info(|| {
                                let mut info = WidgetInfo::new(Role::Button);
                                info.label = Some("Back".into());
                                info
                            });
                            if back_button.clicked() {
                                *location_dirty = false;
                                window.queue_user_interface_command(UserInterfaceCommand::Back);
                            }

                            let forward_button = ui
                                .add_enabled_ui(self.can_go_forward, |ui| {
                                    toolbar_icons
                                        .navigation_button(ui, ToolbarIcon::Forward)
                                        .on_hover_text("Forward")
                                })
                                .inner;
                            forward_button.widget_info(|| {
                                let mut info = WidgetInfo::new(Role::Button);
                                info.label = Some("Forward".into());
                                info
                            });
                            if forward_button.clicked() {
                                *location_dirty = false;
                                window.queue_user_interface_command(UserInterfaceCommand::Forward);
                            }

                            match self.load_status {
                                LoadStatus::Started | LoadStatus::HeadParsed => {
                                    let stop_button = toolbar_icons
                                        .navigation_button(ui, ToolbarIcon::Stop)
                                        .on_hover_text("Stop");
                                    stop_button.widget_info(|| {
                                        let mut info = WidgetInfo::new(Role::Button);
                                        info.label = Some("Stop".into());
                                        info
                                    });
                                    if stop_button.clicked() {
                                        window.queue_user_interface_command(
                                            UserInterfaceCommand::Stop,
                                        );
                                    }
                                },
                                LoadStatus::Complete | LoadStatus::Stopped => {
                                    let reload_button = toolbar_icons
                                        .navigation_button(ui, ToolbarIcon::Reload)
                                        .on_hover_text("Reload");
                                    reload_button.widget_info(|| {
                                        let mut info = WidgetInfo::new(Role::Button);
                                        info.label = Some("Reload".into());
                                        info
                                    });
                                    if reload_button.clicked() {
                                        *location_dirty = false;
                                        window.queue_user_interface_command(
                                            UserInterfaceCommand::Reload,
                                        );
                                    }
                                },
                            }

                            let home_button = toolbar_icons
                                .navigation_button(ui, ToolbarIcon::Home)
                                .on_hover_text("Home");
                            home_button.widget_info(|| {
                                let mut info = WidgetInfo::new(Role::Button);
                                info.label = Some("Home".into());
                                info
                            });
                            if home_button.clicked() {
                                *location_dirty = false;
                                window.queue_user_interface_command(UserInterfaceCommand::Home);
                            }
                            ui.add_space(4.0);

                            ui.allocate_ui_with_layout(
                                ui.available_size(),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let menu_button_response = toolbar_icons
                                        .navigation_button(ui, ToolbarIcon::Menu)
                                        .on_hover_text("Menu");
                                    menu_button_response.widget_info(|| {
                                        let mut info = WidgetInfo::new(Role::Button);
                                        info.label = Some("Menu".into());
                                        info.selected = Some(app_menu.is_open());
                                        info
                                    });
                                    menu_button = Some(menu_button_response);

                                    let experimental_preferences_enabled =
                                        state.experimental_preferences_enabled();
                                    let prefs_toggle = ui
                                        .add(
                                            Button::selectable(
                                                experimental_preferences_enabled,
                                                "☢",
                                            )
                                            .min_size(egui::Vec2::splat(NAVIGATION_CONTROL_SIZE))
                                            .corner_radius(TOOLBAR_BUTTON_CORNER_RADIUS),
                                        )
                                        .on_hover_text("Enable experimental prefs");
                                    prefs_toggle.widget_info(|| {
                                        let mut info = WidgetInfo::new(Role::Button);
                                        info.label = Some("Enable experimental preferences".into());
                                        info.selected = Some(experimental_preferences_enabled);
                                        info
                                    });
                                    if prefs_toggle.clicked() {
                                        state.set_experimental_preferences_enabled(
                                            !experimental_preferences_enabled,
                                        );
                                        *location_dirty = false;
                                        window.queue_user_interface_command(
                                            UserInterfaceCommand::ReloadAll,
                                        );
                                    }
                                    ui.add_space(4.0);

                                    let widgets = &mut ui.visuals_mut().widgets;
                                    for visuals in [
                                        &mut widgets.inactive,
                                        &mut widgets.hovered,
                                        &mut widgets.active,
                                    ] {
                                        visuals.corner_radius =
                                            egui::CornerRadius::same(LOCATION_CORNER_RADIUS);
                                    }

                                    let location_id = location_id();
                                    let location_field = ui.add_sized(
                                        egui::vec2(ui.available_width(), NAVIGATION_CONTROL_SIZE),
                                        egui::TextEdit::singleline(location)
                                            .id(location_id)
                                            .margin(LOCATION_TEXT_MARGIN)
                                            .align(egui::Align2::LEFT_CENTER)
                                            .background_color(location_bar_fill(ui.visuals()))
                                            .hint_text("Search or enter address"),
                                    );

                                    location_rect = location_field.rect;
                                    if location_field.changed() {
                                        *location_dirty = true;
                                    }
                                    let focus_requested = std::mem::take(location_focus_requested);
                                    if focus_requested {
                                        location_field.request_focus();
                                        ui.ctx().request_repaint();
                                    }
                                    let (escape, enter, modifiers) = ui.input(|i| {
                                        (
                                            i.key_pressed(Key::Escape),
                                            i.key_pressed(Key::Enter),
                                            i.modifiers,
                                        )
                                    });
                                    // Escape reverts an edited address and keeps the focus.
                                    let reverted =
                                        location_field.lost_focus() && escape && *location_dirty;
                                    if reverted {
                                        *location_dirty = false;
                                        *location = window
                                            .active_webview()
                                            .and_then(|webview| webview.url())
                                            .map(|url| location_text(&url))
                                            .unwrap_or_default();
                                        location_field.request_focus();
                                        ui.ctx().request_repaint();
                                    }
                                    // Select address bar text when it's focused (click or shortcut).
                                    if (location_field.gained_focus()
                                        || focus_requested
                                        || reverted)
                                        && let Some(mut state) =
                                            TextEditState::load(ui.ctx(), location_id)
                                    {
                                        // Select the whole input.
                                        state.cursor.set_char_range(Some(CCursorRange::two(
                                            CCursor::new(0),
                                            CCursor::new(location.len()),
                                        )));
                                        state.store(ui.ctx(), location_id);
                                    }
                                    // Navigate to address when enter is pressed in the address bar:
                                    // Ctrl+Enter completes www.<name>.com, Alt+Enter opens a new tab.
                                    let submitted = enter
                                        && !location.trim().is_empty()
                                        && (location_field.lost_focus()
                                            || (location_field.has_focus() && modifiers.command));
                                    if submitted {
                                        location_field.surrender_focus();
                                        if modifiers.command {
                                            *location = complete_com_domain(location);
                                        }
                                        if modifiers.alt {
                                            *location_dirty = false;
                                            window.queue_user_interface_command(
                                                UserInterfaceCommand::GoInNewTab(location.clone()),
                                            );
                                        } else {
                                            window.queue_user_interface_command(
                                                UserInterfaceCommand::Go(location.clone()),
                                            );
                                        }
                                    }

                                    if !*location_dirty
                                        && let Some(webview) = window.active_webview()
                                        && let Some(url) = webview.url()
                                        && let Some(bookmarked) = state.bookmark_state(&url)
                                    {
                                        let bookmark_star = Self::bookmark_star(
                                            ui,
                                            toolbar_icons,
                                            location_field.rect,
                                            bookmarked,
                                        );
                                        if bookmark_star.clicked() {
                                            state.toggle_bookmark(&webview);
                                        }
                                    }
                                },
                            );
                        },
                    );
                });

                let mut chrome_bottom = toolbar.response.rect.max.y;
                if shows_bookmarks_bar {
                    let frame = egui::Frame::default()
                        .fill(toolbar_fill(&ctx.global_style().visuals))
                        .inner_margin(BOOKMARKS_BAR_MARGIN);
                    let tree = state.bookmarks_bar().tree();
                    let bookmarks_bar_panel =
                        Panel::top("bookmarks_bar").frame(frame).show(ctx, |ui| {
                            if let Some(action) = bookmarks_bar.show(
                                ui,
                                &tree,
                                bar_visibility,
                                location_rect,
                                toolbar_icons,
                            ) {
                                if matches!(action, BookmarksBarAction::Open(_)) {
                                    *location_dirty = false;
                                }
                                *bookmarks_bar_action = Some(action);
                            }
                        });
                    chrome_bottom = bookmarks_bar_panel.response.rect.max.y;
                } else {
                    bookmarks_bar.cancel_drag();
                }

                let pending: Vec<_> = self.find_outcome.borrow_mut().drain().collect();
                for (id, (generation, active, total)) in pending {
                    if self
                        .find_bars
                        .get(&id)
                        .is_some_and(|bar| bar.generation() == generation)
                    {
                        self.find_bars
                            .get_mut(&id)
                            .expect("find bar checked above")
                            .set_matches(active, total);
                    }
                }
                let active_id = window.active_webview().map(|webview| webview.id());
                let mut restore_page_focus = false;
                let search = if let Some(id) = active_id
                    && let Some(bar) = self.find_bars.get_mut(&id)
                {
                    let (find_rect, find_command) =
                        bar.show(ctx, toolbar_icons, egui::Id::unique(("find_bar_query", id)));
                    self.find_bar_rect = find_rect.unwrap_or(egui::Rect::NOTHING);
                    find_command.map(|command| {
                        let index = match command {
                            FindBarCommand::Closed => {
                                restore_page_focus = true;
                                0
                            },
                            FindBarCommand::QueryChanged => 1,
                            FindBarCommand::Next => {
                                let index = step_match(bar.active(), bar.total(), true);
                                // Apply the step now. A second Next before the search
                                // returns must not target the same match again.
                                if bar.total() > 0 {
                                    bar.set_matches(index, bar.total());
                                }
                                index
                            },
                            FindBarCommand::Previous => {
                                let index = step_match(bar.active(), bar.total(), false);
                                if bar.total() > 0 {
                                    bar.set_matches(index, bar.total());
                                }
                                index
                            },
                            FindBarCommand::HighlightChanged | FindBarCommand::Recenter => {
                                let active = bar.active();
                                if active == 0 { 1 } else { active }
                            },
                        };
                        let highlight_all =
                            command != FindBarCommand::Closed && bar.highlight_all();
                        let query = if command == FindBarCommand::Closed {
                            String::new()
                        } else {
                            bar.query().to_owned()
                        };
                        (id, query, index, highlight_all, bar.next_generation())
                    })
                } else {
                    self.find_bar_rect = egui::Rect::NOTHING;
                    None
                };
                if restore_page_focus && let Some(webview) = window.active_webview() {
                    ctx.ctx()
                        .memory_mut(|memory| memory.request_focus(egui::Id::unique(webview.id())));
                    self.webview_widget_focused = true;
                }
                if let Some((id, query, index, highlight_all, generation)) = search {
                    let outcome = Rc::clone(&self.find_outcome);
                    let repaint = ctx.ctx().clone();
                    if let Some(webview) = window.webview_by_id(id) {
                        webview.evaluate_javascript(
                            find_script(&query, index, highlight_all, generation),
                            move |result| {
                                // A result that is not `active/total` is a failed search.
                                // Leave the counter at 0/0 instead of the previous query.
                                let (active, total) = match result {
                                    Ok(JSValue::String(text)) => {
                                        parse_find_count(&text).unwrap_or((0, 0))
                                    },
                                    _ => (0, 0),
                                };
                                let mut pending = outcome.borrow_mut();
                                match pending.get(&id) {
                                    Some((stored, _, _)) if *stored > generation => {},
                                    _ => {
                                        pending.insert(id, (generation, active, total));
                                    },
                                }
                                repaint.request_repaint();
                            },
                        );
                    }
                }
                *toolbar_height = Length::new(chrome_bottom);

                if let Some(button) = &menu_button {
                    let can_view_source = window
                        .active_webview()
                        .and_then(|webview| webview.url())
                        .as_ref()
                        .is_some_and(can_view_source);
                    if let Some(action) = app_menu.update(button, toolbar_icons, can_view_source) {
                        *app_menu_action = Some(action);
                    }
                }
            } else {
                app_menu.close_ui(ctx);
                self.find_bar_rect = egui::Rect::NOTHING;
                bookmarks_bar.cancel_drag();
                *toolbar_height = Length::default();
            }

            // The dock follows the active page. A closed page drops its open state.
            self.devtools_open
                .retain(|id| window.webview_by_id(*id).is_some());
            let devtools_open = window
                .active_webview()
                .is_some_and(|webview| self.devtools_open.contains(&webview.id()));
            // Split the page area in half: the WebView keeps the left, developer tools the right.
            if devtools_open {
                let dock = Self::show_devtools_dock(ctx, toolbar_icons);
                if dock.close_clicked {
                    if let Some(webview) = window.active_webview() {
                        self.devtools_open.remove(&webview.id());
                    }
                    self.devtools_rect = egui::Rect::NOTHING;
                } else {
                    self.devtools_rect = dock.panel_rect;
                }
            } else {
                self.devtools_rect = egui::Rect::NOTHING;
            }

            // If the top parts of the GUI changed size, then update the size of the WebView and also
            // the size of its RenderingContext.
            let webview_rect = ctx.available_rect_before_wrap();
            headed_window.for_each_active_dialog(window, |dialog| dialog.update(ctx, webview_rect));

            // Some other widget may have claimed focus on this tick, so detect if the currently
            // focused egui widget is still a WebView.
            let focused_widget = ctx.memory(|memory| memory.focused());
            if focused_widget.is_some_and(|focused_widget| {
                !window
                    .webview_collection()
                    .values()
                    .any(|webview| egui::Id::unique(webview.id()) == focused_widget)
            }) {
                self.webview_widget_focused = false;
            }

            // Create a WebViewWidget for each webview, not just the active one, so that every
            // webview gets an AccessKit graft node. This prevents any TreeUpdates from inactive
            // webviews from causing a panic in AccessKit.
            let scale_factor =
                Scale::<_, DeviceIndependentPixel, DevicePixel>::new(ctx.pixels_per_point());
            let active_webview = window.active_webview();
            for (_, webview) in window.webviews() {
                let webview_active = active_webview.as_ref() == Some(&webview);
                let webview_contains_focus = webview_active && self.webview_widget_focused;

                // AccessKit will panic if we try to focus a graft node whose grafted tree hasn't
                // been sent yet, so we need to keep track of whether a TreeUpdate containing the
                // grafted tree has been sent before focusing the WebViewWidget if accessibility is
                // active.
                let tree_id_sent = webview
                    .accesskit_tree_id()
                    .is_none_or(|tree_id| self.sent_webview_accesskit_trees.contains(&tree_id));
                let can_take_focus = webview_active && webview.focused() && tree_id_sent;
                let panel = WebViewWidget::new(
                    webview.clone(),
                    scale_factor,
                    webview_rect,
                    webview_contains_focus,
                    can_take_focus,
                );

                // If focus moves into the WebView via keyboard or assistive technology, then we need
                // to update the GUI state to reflect that.
                if ctx.add(panel).gained_focus() {
                    self.webview_widget_focused = true;
                }
            }
            let size = Size2D::new(webview_rect.width(), webview_rect.height()) * scale_factor;
            if let Some(webview) = window.active_webview()
                && size != webview.size()
            {
                // `rect` is sized to just the WebView viewport, which is required by
                // `OffscreenRenderingContext` See:
                // <https://github.com/servo/servo/issues/38369#issuecomment-3138378527>
                webview.resize(PhysicalSize::new(size.width as u32, size.height as u32));
                let id = webview.id();
                if let Some(bar) = self.find_bars.get_mut(&id) {
                    bar.recenter_on_resize();
                    ctx.request_repaint();
                }
            }

            if let Some(status_text) = &self.status_text {
                egui::Tooltip::always_open(
                    ctx.clone(),
                    LayerId::new(Order::Tooltip, Id::unique("tooltip")),
                    Id::unique("tooltip layer"),
                    webview_rect.right_bottom(),
                )
                .show(|ui| ui.add(Label::new(status_text.clone()).extend()));
            }

            if let Some(tooltip) = &self.tooltip
                && tooltip.shown_at.elapsed() >= TOOLTIP_DELAY
            {
                egui::Tooltip::always_open(
                    ctx.clone(),
                    LayerId::new(Order::Tooltip, Id::unique("embedder_tooltip")),
                    Id::unique("embedder tooltip layer"),
                    webview_rect.right_bottom(),
                )
                .at_pointer()
                .show(|ui| ui.add(Label::new(tooltip.text.clone()).extend()));
            }

            if let Some(direction) = headed_window.client_resize_direction() {
                ctx.set_cursor_icon(cursor_for_resize(direction));
            }

            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            {
                let clip_window_corners =
                    !winit_window.is_maximized() && !headed_window.is_fullscreen();
                self.clip_window_corners.set(clip_window_corners);
                if clip_window_corners {
                    ctx.layer_painter(LayerId::new(
                        Order::Foreground,
                        Id::unique("window_border"),
                    ))
                    .rect_stroke(
                        ctx.ctx().viewport_rect(),
                        window_frame::top_corner_radius(),
                        egui::Stroke::new(
                            1.0,
                            window_frame::border_color(&ctx.global_style().visuals),
                        ),
                        egui::StrokeKind::Inside,
                    );
                }
            }

            window.repaint_webviews();

            if let Some(render_to_parent) = rendering_context.render_to_parent_callback() {
                ctx.layer_painter(LayerId::background()).add(PaintCallback {
                    rect: webview_rect,
                    callback: Arc::new(CallbackFn::new(move |info, painter| {
                        let clip = info.viewport_in_pixels();
                        let rect_in_parent = Rect::new(
                            Point2D::new(clip.left_px, clip.from_bottom_px),
                            Size2D::new(clip.width_px, clip.height_px),
                        );
                        render_to_parent(painter.gl(), rect_in_parent)
                    })),
                });
            }
        });

        // If any egui widget requested a repaint, also request a repaint for our
        // containing window. This allows egui widget to animate on their own.
        if self.context.egui_ctx.has_requested_repaint() {
            window.set_needs_repaint();
        }

        let adapter = self
            .context
            .egui_winit
            .accesskit
            .as_mut()
            .expect("guaranteed by Gui::new()");
        for tree_update in self.pending_accesskit_updates.drain(..) {
            let tree_id = tree_update.tree_id;
            adapter.update_if_active(|| tree_update);
            self.sent_webview_accesskit_trees.insert(tree_id);
        }

        // Prune any AccessKit tree ids which don't correspond to extant WebViews.
        self.sent_webview_accesskit_trees.retain(|tree_id| {
            window
                .webview_collection()
                .values()
                .any(|webview| webview.accesskit_tree_id() == Some(*tree_id))
        });
    }

    /// Paint the GUI, as of the last update.
    pub(crate) fn paint(&mut self, window: &Window) {
        self.rendering_context
            .make_current()
            .expect("Could not make RenderingContext current");
        self.rendering_context
            .parent_context()
            .prepare_for_rendering();
        self.context.paint(window);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if self.clip_window_corners.get() &&
            let Some(window_frame) = &self.window_frame
        {
            self.rendering_context
                .parent_context()
                .prepare_for_rendering();
            let size = window.inner_size();
            window_frame.clip_top_corners(size.width, size.height, window.scale_factor() as f32);
        }
        self.rendering_context.parent_context().present();
    }

    /// Updates the location field from the given [`RunningAppState`], unless the user has started
    /// editing it without clicking Go, returning true iff it has changed (needing an egui update).
    fn update_location_in_toolbar(&mut self, window: &ServoShellWindow) -> bool {
        // User edited without clicking Go?
        if self.location_dirty {
            return false;
        }

        let current_url_string = window.active_webview().map(|webview| {
            webview
                .url()
                .map(|url| location_text(&url))
                .unwrap_or_default()
        });
        match current_url_string {
            Some(location) if location != self.location => {
                if let Some(id) = window.active_webview().map(|webview| webview.id()) &&
                    let Some(bar) = self.find_bars.get_mut(&id)
                {
                    bar.invalidate_document();
                }
                self.location = location;
                // Keep the whole address selected, so typing replaces it.
                if self.location_has_focus() {
                    self.location_focus_requested = true;
                }
                true
            },
            _ => false,
        }
    }

    /// Keeps the location edited in the tab being left, and shows the one edited in the newly
    /// active tab, if any. Returns true iff the active tab changed.
    fn update_location_webview(&mut self, window: &ServoShellWindow) -> bool {
        self.find_bars
            .retain(|id, _| window.webview_by_id(*id).is_some());
        let active_id = window.active_webview().map(|webview| webview.id());
        if active_id == self.location_webview {
            return false;
        }
        if let Some(previous_id) = self.location_webview &&
            self.location_dirty
        {
            self.edited_locations
                .insert(previous_id, std::mem::take(&mut self.location));
        }
        self.edited_locations
            .retain(|id, _| window.webview_by_id(*id).is_some());
        self.location_webview = active_id;
        match active_id.and_then(|id| self.edited_locations.remove(&id)) {
            Some(edited_location) => {
                self.location = edited_location;
                self.location_dirty = true;
            },
            None => self.location_dirty = false,
        }
        if self.location_has_focus() {
            self.location_focus_requested = true;
        }
        true
    }

    fn location_has_focus(&self) -> bool {
        self.context
            .egui_ctx
            .memory(|memory| memory.has_focus(location_id()))
    }

    fn update_load_status(&mut self, window: &ServoShellWindow, switched_tab: bool) -> bool {
        let state_status = window
            .active_webview()
            .map(|webview| webview.load_status())
            .unwrap_or(LoadStatus::Complete);
        let old_status = std::mem::replace(&mut self.load_status, state_status);
        let status_changed = old_status != self.load_status;

        // When the load status changes, we want the new changes to the URL to start
        // being reflected in the location bar, unless the user is still typing there.
        if status_changed && !switched_tab && !self.location_has_focus() {
            self.location_dirty = false;
        }

        status_changed
    }

    pub(crate) fn show_tooltip(&mut self, webview_id: WebViewId, control: &TooltipControl) {
        self.tooltip = Some(ActiveTooltip {
            id: control.id,
            webview_id,
            text: control.text.clone(),
            shown_at: Instant::now(),
        });
    }

    /// Clears the tooltip only if it is still the one identified by `id`, so a late hide
    /// for an old tooltip doesn't remove a newer one.
    pub(crate) fn hide_tooltip(&mut self, id: EmbedderControlId) -> bool {
        if self
            .tooltip
            .as_ref()
            .is_some_and(|tooltip| tooltip.id == id)
        {
            self.tooltip = None;
            return true;
        }
        false
    }

    /// restart the delay if a tooltip is waiting to be shown. Return true if this did.
    pub(crate) fn restart_pending_tooltip_delay(&mut self) -> bool {
        match self.tooltip {
            Some(ref mut tooltip) if tooltip.shown_at.elapsed() != Duration::from_millis(0) => {
                tooltip.shown_at = Instant::now();
                true
            },
            _ => false,
        }
    }

    pub(crate) fn dismiss_tooltips_for_webview(&mut self, webview_id: WebViewId) -> bool {
        if self
            .tooltip
            .as_ref()
            .is_some_and(|tooltip| tooltip.webview_id == webview_id)
        {
            self.tooltip = None;
            return true;
        }
        false
    }

    fn update_status_text(&mut self, window: &ServoShellWindow) -> bool {
        let state_status = window
            .active_webview()
            .and_then(|webview| webview.status_text());
        let old_status = std::mem::replace(&mut self.status_text, state_status);
        old_status != self.status_text
    }

    fn update_can_go_back_and_forward(&mut self, window: &ServoShellWindow) -> bool {
        let (can_go_back, can_go_forward) = window
            .active_webview()
            .map(|webview| (webview.can_go_back(), webview.can_go_forward()))
            .unwrap_or((false, false));
        let old_can_go_back = std::mem::replace(&mut self.can_go_back, can_go_back);
        let old_can_go_forward = std::mem::replace(&mut self.can_go_forward, can_go_forward);
        old_can_go_back != self.can_go_back || old_can_go_forward != self.can_go_forward
    }

    /// Updates all fields taken from the given [`ServoShellWindow`], such as the location field.
    /// Returns true iff the egui needs an update.
    pub(crate) fn update_webview_data(&mut self, window: &ServoShellWindow) -> bool {
        // Note: We must use the "bitwise OR" (|) operator here instead of "logical OR" (||)
        //       because logical OR would short-circuit if any of the functions return true.
        //       We want to ensure that all functions are called. The "bitwise OR" operator
        //       does not short-circuit.
        let switched_tab = self.update_location_webview(window);
        switched_tab |
            self.update_load_status(window, switched_tab) |
            self.update_location_in_toolbar(window) |
            self.update_status_text(window) |
            self.update_can_go_back_and_forward(window)
    }

    /// Returns true if a redraw is required after handling the provided event.
    pub(crate) fn handle_accesskit_event(
        &mut self,
        event: &egui_winit::accesskit_winit::WindowEvent,
    ) -> bool {
        match event {
            egui_winit::accesskit_winit::WindowEvent::InitialTreeRequested => {
                self.context.egui_ctx.enable_accesskit();
                true
            },
            egui_winit::accesskit_winit::WindowEvent::ActionRequested(req) => {
                self.context
                    .egui_winit
                    .on_accesskit_action_request(req.clone());
                true
            },
            egui_winit::accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                self.context.egui_ctx.disable_accesskit();
                false
            },
        }
    }

    pub(crate) fn set_zoom_factor(&self, factor: f32) {
        self.context.egui_ctx.set_zoom_factor(factor);
    }

    pub(crate) fn notify_accessibility_tree_update(&mut self, tree_update: accesskit::TreeUpdate) {
        self.pending_accesskit_updates.push(tree_update);
    }
}

fn embedder_image_to_egui_image(image: &Image) -> egui::ColorImage {
    let width = image.width as usize;
    let height = image.height as usize;

    match image.format {
        PixelFormat::K8 => egui::ColorImage::from_gray([width, height], image.data()),
        PixelFormat::KA8 => {
            // Convert to rgba
            let (chunks, _) = image.data().as_chunks::<2>();
            let data: Vec<u8> = chunks
                .iter()
                .flat_map(|pixel| [pixel[0], pixel[0], pixel[0], pixel[1]])
                .collect();
            egui::ColorImage::from_rgba_unmultiplied([width, height], &data)
        },
        PixelFormat::RGB8 => egui::ColorImage::from_rgb([width, height], image.data()),
        PixelFormat::RGBA8 => {
            egui::ColorImage::from_rgba_unmultiplied([width, height], image.data())
        },
        PixelFormat::BGRA8 => {
            // Convert from BGRA to RGBA
            let (chunks, _) = image.data().as_chunks::<4>();
            let data: Vec<u8> = chunks
                .iter()
                .flat_map(|chunk| [chunk[2], chunk[1], chunk[0], chunk[3]])
                .collect();
            egui::ColorImage::from_rgba_unmultiplied([width, height], &data)
        },
    }
}

/// Uploads all favicons that have not yet been processed to the GPU.
fn load_pending_favicons(
    ctx: &egui::Context,
    window: &ServoShellWindow,
    texture_cache: &mut HashMap<WebViewId, (egui::TextureHandle, egui::load::SizedTexture)>,
) {
    for id in window.take_pending_favicon_loads() {
        let Some(webview) = window.webview_by_id(id) else {
            continue;
        };
        let Some(favicon) = webview.favicon() else {
            texture_cache.remove(&id);
            continue;
        };

        let egui_image = embedder_image_to_egui_image(&favicon);
        let handle = ctx.load_texture(format!("favicon-{id:?}"), egui_image, Default::default());
        let texture = egui::load::SizedTexture::new(
            handle.id(),
            egui::vec2(favicon.width as f32, favicon.height as f32),
        );

        // We don't need the handle anymore but we can't drop it either since that would cause
        // the texture to be freed.
        texture_cache.insert(id, (handle, texture));
    }
}

#[cfg(test)]
mod tests {
    /// egui 0.38 panics in debug if a frame's texture updates are dropped unused.
    fn finish_ui(mut output: egui::FullOutput) {
        output.textures_delta.clear();
    }

    use euclid::Point2D;

    use super::*;

    fn screen_input(events: Vec<egui::Event>) -> egui::RawInput {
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

    #[test]
    fn light_chrome_uses_the_specified_fills() {
        let light = egui::Visuals::light();
        assert_eq!(tab_strip_fill(&light), LIGHT_TAB_STRIP);
        assert_eq!(toolbar_fill(&light), LIGHT_TOOLBAR);
        assert_eq!(location_bar_fill(&light), LIGHT_LOCATION_BAR);
        assert_eq!(tab_active_fill(&light), LIGHT_TAB_ACTIVE);
        assert_eq!(tab_hover_fill(&light), LIGHT_CHROME_HOVER);
        assert_eq!(tab_press_fill(&light), LIGHT_CHROME_PRESS);

        let dark = egui::Visuals::dark();
        assert_eq!(tab_strip_fill(&dark), dark.window_fill);
        assert_eq!(toolbar_fill(&dark), dark.window_fill);
        assert_eq!(location_bar_fill(&dark), dark.text_edit_bg_color());
        assert_eq!(tab_active_fill(&dark), dark.widgets.active.weak_bg_fill);
        assert_eq!(tab_hover_fill(&dark), dark.widgets.active.weak_bg_fill);
        assert_eq!(tab_press_fill(&dark), dark.widgets.active.weak_bg_fill);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn caption_circles_appear_on_hover_and_press() {
        let light = egui::Visuals::light();
        assert_eq!(window_control_circle_fill(&light, false, false), None);
        assert_eq!(
            window_control_circle_fill(&light, true, false),
            Some(LIGHT_CHROME_HOVER)
        );
        assert_eq!(
            window_control_circle_fill(&light, true, true),
            Some(LIGHT_CHROME_PRESS)
        );
    }

    #[test]
    fn location_bar_is_empty_on_the_new_tab_page() {
        let url = |url: &str| Url::parse(url).unwrap();
        assert_eq!(location_text(&url("about:newtab")), "");
        assert_eq!(location_text(&url("about:blank")), "");
        assert_eq!(location_text(&url("about:history")), "about:history");
        assert_eq!(
            location_text(&url("https://example.com/")),
            "https://example.com/"
        );
    }

    /// Shows a location bar with its star and returns their responses.
    fn location_bar_with_star(
        ui: &mut egui::Ui,
        icons: &mut ToolbarIconCache,
        text: &mut String,
    ) -> (egui::Response, egui::Response) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let field = ui.add_sized(
                egui::vec2(400.0, NAVIGATION_CONTROL_SIZE),
                egui::TextEdit::singleline(text).margin(LOCATION_TEXT_MARGIN),
            );
            let star = Gui::bookmark_star(ui, icons, field.rect, false);
            (field, star)
        })
        .inner
    }

    #[test]
    fn the_bookmark_star_stays_inside_the_frame_of_the_location_bar() {
        let ctx = egui::Context::default();
        let mut icons = ToolbarIconCache::default();
        let mut text = String::new();

        finish_ui(ctx.run_ui(screen_input(vec![]), |ui| {
            let (field, star) = location_bar_with_star(ui, &mut icons, &mut text);

            assert!(
                field
                    .rect
                    .shrink(BOOKMARK_STAR_INSET)
                    .contains_rect(star.rect)
            );
            assert_eq!(star.rect.right(), field.rect.right() - BOOKMARK_STAR_INSET);
            assert_eq!(star.rect.center().y, field.rect.center().y);
            assert!(field.rect.right() - star.rect.left() <= LOCATION_TEXT_MARGIN.right as f32);
        }));
    }

    #[test]
    fn a_click_on_the_star_does_not_reach_the_location_bar() {
        let ctx = egui::Context::default();
        let mut icons = ToolbarIconCache::default();
        let mut text = String::new();
        let mut star_center = egui::Pos2::ZERO;
        finish_ui(ctx.run_ui(screen_input(vec![]), |ui| {
            star_center = location_bar_with_star(ui, &mut icons, &mut text)
                .1
                .rect
                .center();
        }));

        let button = |pressed| egui::Event::PointerButton {
            pos: star_center,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let mut star_clicked = false;
        for events in [
            vec![egui::Event::PointerMoved(star_center), button(true)],
            vec![button(false)],
            vec![],
        ] {
            finish_ui(ctx.run_ui(screen_input(events), |ui| {
                let (field, star) = location_bar_with_star(ui, &mut icons, &mut text);

                star_clicked |= star.clicked();
                assert!(!field.clicked());
                assert!(!field.has_focus());
                assert!(!field.hovered());
            }));
        }
        assert!(star_clicked);
    }

    #[test]
    fn devtools_dock_splits_the_page_vertically() {
        let ctx = egui::Context::default();
        let mut icons = ToolbarIconCache::default();
        let mut page = egui::Rect::NOTHING;
        let mut dock = DevtoolsDock {
            close_clicked: false,
            panel_rect: egui::Rect::NOTHING,
            close_button_rect: egui::Rect::NOTHING,
        };

        finish_ui(ctx.run_ui(screen_input(vec![]), |ui| {
            let content = ui.available_rect_before_wrap();
            dock = Gui::show_devtools_dock(ui, &mut icons);
            page = ui.available_rect_before_wrap();

            assert!(
                (content.width() - 800.0).abs() < 1.0,
                "test surface should be the screen width"
            );
            // Left half stays with the page, right half is the dock, both full height.
            assert!(page.max.x <= dock.panel_rect.min.x + 1.0);
            assert!((page.width() - content.width() / 2.0).abs() < 8.0);
            assert!((dock.panel_rect.width() - content.width() / 2.0).abs() < 8.0);
            assert!((page.height() - content.height()).abs() < 1.0);
            assert!(dock.panel_rect.height() > content.height() * 0.9);
            assert!(dock.close_button_rect.center().x > content.center().x);
            assert!(!dock.close_clicked);
        }));
    }

    #[test]
    fn devtools_close_button_reports_a_click() {
        let ctx = egui::Context::default();
        let mut icons = ToolbarIconCache::default();
        let mut close_button_rect = egui::Rect::NOTHING;

        finish_ui(ctx.run_ui(screen_input(vec![]), |ui| {
            close_button_rect = Gui::show_devtools_dock(ui, &mut icons).close_button_rect;
        }));
        assert!(close_button_rect.is_positive());

        let mut close_clicked = false;
        finish_ui(
            ctx.run_ui(screen_input(click(close_button_rect.center())), |ui| {
                close_clicked = Gui::show_devtools_dock(ui, &mut icons).close_clicked;
            }),
        );
        assert!(close_clicked);
    }

    #[test]
    fn pointer_over_the_devtools_dock_hits_chrome() {
        let dock = egui::Rect::from_min_max(egui::pos2(400.0, 40.0), egui::pos2(800.0, 600.0));

        assert!(!pointer_hits_browser_chrome(
            40.0,
            false,
            dock,
            egui::Rect::NOTHING,
            Point2D::new(100.0, 200.0),
        ));
        assert!(pointer_hits_browser_chrome(
            40.0,
            false,
            dock,
            egui::Rect::NOTHING,
            Point2D::new(600.0, 200.0),
        ));
        assert!(pointer_hits_browser_chrome(
            40.0,
            false,
            dock,
            egui::Rect::NOTHING,
            Point2D::new(100.0, 10.0),
        ));
        assert!(pointer_hits_browser_chrome(
            40.0,
            true,
            egui::Rect::NOTHING,
            egui::Rect::NOTHING,
            Point2D::new(100.0, 200.0),
        ));
        assert!(!pointer_hits_browser_chrome(
            40.0,
            false,
            egui::Rect::NOTHING,
            egui::Rect::NOTHING,
            Point2D::new(600.0, 200.0),
        ));
        let find_bar = egui::Rect::from_min_max(egui::pos2(0.0, 560.0), egui::pos2(800.0, 600.0));
        assert!(pointer_hits_browser_chrome(
            40.0,
            false,
            egui::Rect::NOTHING,
            find_bar,
            Point2D::new(20.0, 580.0),
        ));
    }
}
