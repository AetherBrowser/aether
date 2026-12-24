/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::collections::HashMap;
use std::rc::Rc;
#[cfg(target_os = "android")]
use std::sync::atomic::AtomicU64;
use std::time::SystemTime;

use euclid::Scale;
use log::warn;
use servo::{
    AuthenticationRequest, BluetoothDeviceSelectionRequest, ConsoleLogLevel,
    CreateNewWebViewRequest, Cursor, CursorId, DeviceIndependentIntRect, DeviceIndependentPixel,
    DeviceIntPoint, DeviceIntSize, DevicePixel, EmbedderControl, EmbedderControlId, InputEventId,
    InputEventResult, NavigationType, PermissionRequest, RenderingContext, ScreenGeometry,
    ServoUrl, WebView, WebViewBuilder, WebViewId,
};
use url::Url;

use crate::history::{ActiveEntry, HistoryUpdate, history_update};
use crate::parser::location_bar_input_to_url;
use crate::running_app_state::{RunningAppState, UserInterfaceCommand, WebViewCollection};

/// Page opened by a new tab. A blank page when `browser.newtabpage.enabled` is false.
pub(crate) fn new_tab_url() -> Url {
    crate::home::new_tab_url()
}

/// Page opened by a new window and the Home button.
pub(crate) fn new_window_url() -> Url {
    crate::home::new_window_url()
}

/// The bookmarks page opened from the application menu.
pub(crate) const BOOKMARKS_URL: &str = "about:bookmarks";

pub(crate) fn bookmarks_url() -> Url {
    Url::parse(BOOKMARKS_URL).expect("Should always be able to parse 'about:bookmarks' as URL")
}

/// The history page opened from the application menu.
pub(crate) const HISTORY_URL: &str = "about:history";

pub(crate) fn history_url() -> Url {
    Url::parse(HISTORY_URL).expect("Should always be able to parse 'about:history' as URL")
}

/// The downloads page opened from the application menu.
pub(crate) const DOWNLOADS_URL: &str = "about:downloads";

pub(crate) fn downloads_url() -> Url {
    Url::parse(DOWNLOADS_URL).expect("Should always be able to parse 'about:downloads' as URL")
}

/// The settings page opened from the application menu.
pub(crate) const SETTINGS_URL: &str = "about:settings";

pub(crate) fn settings_url() -> Url {
    Url::parse(SETTINGS_URL).expect("Should always be able to parse 'about:settings' as URL")
}

/// The process list opened from More Tools.
pub(crate) const PROCESSES_URL: &str = "about:processes";

pub(crate) fn processes_url() -> Url {
    Url::parse(PROCESSES_URL).expect("Should always be able to parse 'about:processes' as URL")
}

/// The scheme of the page source view opened from More Tools.
pub(crate) const VIEW_SOURCE_SCHEME: &str = "view-source";

/// Schemes whose source may be viewed. Everything else, a second `view-source:`
/// included, is refused rather than fetched.
pub(crate) const VIEWABLE_SOURCE_SCHEMES: &[&str] = &["http", "https", "file", "data"];

/// Whether [`view_source_url`] can wrap `url`.
pub(crate) fn can_view_source(url: &Url) -> bool {
    VIEWABLE_SOURCE_SCHEMES.contains(&url.scheme())
}

/// The source view of `url`, or `None` when the source cannot be viewed (already a
/// source view, or a scheme the handler refuses), so that the prefix cannot stack
/// up as `view-source:view-source:…`.
pub(crate) fn view_source_url(url: &Url) -> Option<Url> {
    if !can_view_source(url) {
        return None;
    }
    Url::parse(&format!("{VIEW_SOURCE_SCHEME}:{url}")).ok()
}

/// The URL loaded for text typed in the location bar: an address, a file or a search.
fn location_to_url(state: &RunningAppState, location: &str) -> Option<ServoUrl> {
    let search_url = crate::search::default_search_url().unwrap_or_else(|| {
        state
            .servoshell_preferences
            .search_engines
            .default_engine()
            .url
            .clone()
    });
    location_bar_input_to_url(location, &search_url)
}

// This should vary by zoom level and maybe actual text size (focused or under cursor)
#[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
pub(crate) const LINE_HEIGHT: f32 = 76.0;
#[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
pub(crate) const LINE_WIDTH: f32 = 76.0;

/// <https://github.com/web-platform-tests/wpt/blob/9320b1f724632c52929a3fdb11bdaf65eafc7611/webdriver/tests/classic/set_window_rect/set.py#L287-L290>
/// "A window size of 10x10px shouldn't be supported by any browser."
#[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
pub(crate) const MIN_WINDOW_INNER_SIZE: DeviceIntSize = DeviceIntSize::new(100, 100);

/// How many closed tabs a window remembers for Reopen Closed Tab.
const MAX_CLOSED_WEBVIEWS: usize = 25;

#[cfg(target_os = "android")]
static SERVOSHELL_WINDOW_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub(crate) struct ServoShellWindowId(u64);

impl From<u64> for ServoShellWindowId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<u32> for ServoShellWindowId {
    fn from(value: u32) -> Self {
        Self(u64::from(value))
    }
}

impl ServoShellWindowId {
    #[cfg(target_os = "android")]
    pub(crate) fn next() -> ServoShellWindowId {
        ServoShellWindowId(SERVOSHELL_WINDOW_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
    }

    /// Expose the inner ID
    #[cfg_attr(not(target_env = "ohos"), expect(unused))]
    pub(crate) fn raw(self) -> u64 {
        self.0
    }
}

pub(crate) struct ServoShellWindow {
    /// The [`WebView`]s that have been added to this window.
    webview_collection: RefCell<WebViewCollection>,
    /// A handle to the [`PlatformWindow`] that servoshell is rendering in.
    platform_window: Rc<dyn PlatformWindow>,
    /// Whether or not this window should be closed at the end of the spin of the next event loop.
    close_scheduled: Cell<bool>,
    /// Whether or not the application interface needs to be updated.
    needs_update: Cell<bool>,
    /// Whether or not Servo needs to repaint its display. Currently this is global
    /// because every `WebView` shares a `RenderingContext`.
    needs_repaint: Cell<bool>,
    /// List of webviews that have favicon textures which are not yet uploaded
    /// to the GPU by egui.
    pending_favicon_loads: RefCell<Vec<WebViewId>>,
    /// Pending [`UserInterfaceCommand`] that have yet to be processed by the main loop.
    pending_commands: RefCell<Vec<UserInterfaceCommand>>,
    /// The active session history entry of each [`WebView`], to update the history when the
    /// next navigation is committed.
    active_entries: RefCell<HashMap<WebViewId, ActiveEntry>>,
    /// Recently closed tabs, the most recent last.
    closed_webviews: RefCell<Vec<ClosedWebView>>,
}

/// A closed tab that [`UserInterfaceCommand::ReopenClosedTab`] opens again.
struct ClosedWebView {
    url: Url,
    index: usize,
}

pub(crate) enum TopLevelWebViewCreationRequest {
    WithUrl(Url),
    WithCreateRequest(CreateNewWebViewRequest),
}

impl ServoShellWindow {
    pub(crate) fn new(platform_window: Rc<dyn PlatformWindow>) -> Self {
        Self {
            webview_collection: Default::default(),
            platform_window,
            close_scheduled: Default::default(),
            needs_update: Default::default(),
            needs_repaint: Default::default(),
            pending_favicon_loads: Default::default(),
            pending_commands: Default::default(),
            active_entries: Default::default(),
            closed_webviews: Default::default(),
        }
    }

    pub(crate) fn id(&self) -> ServoShellWindowId {
        self.platform_window().id()
    }

    /// Must be called *after* `self` is in `state.windows`, otherwise it will panic.
    pub(crate) fn create_and_activate_toplevel_webview(
        self: &Rc<Self>,
        state: Rc<RunningAppState>,
        creation_type: TopLevelWebViewCreationRequest,
    ) -> WebView {
        let webview = self.create_toplevel_webview(state, creation_type);
        self.activate_webview(webview.id());
        webview
    }

    /// Must be called *after* `self` is in `state.windows`, otherwise it will panic.
    #[servo::servo_tracing::instrument(skip(self, state, creation_type))]
    pub(crate) fn create_toplevel_webview(
        &self,
        state: Rc<RunningAppState>,
        creation_type: TopLevelWebViewCreationRequest,
    ) -> WebView {
        let mut webview_builder = match creation_type {
            TopLevelWebViewCreationRequest::WithUrl(url) => {
                WebViewBuilder::new(state.servo(), self.platform_window.rendering_context())
                    .url(url)
            },
            TopLevelWebViewCreationRequest::WithCreateRequest(request) => {
                request.builder(self.platform_window.rendering_context())
            },
        };
        webview_builder = webview_builder
            .hidpi_scale_factor(self.platform_window.hidpi_scale_factor())
            .user_content_manager(state.user_content_manager.clone())
            .delegate(state.clone());

        #[cfg(all(
            feature = "gamepad",
            not(any(target_os = "android", target_env = "ohos"))
        ))]
        if let Some(gamepad_delegate) = state.gamepad_delegate() {
            webview_builder = webview_builder.gamepad_delegate(gamepad_delegate);
        }

        let webview = webview_builder.build();
        self.add_webview(webview.clone());

        // If `self` is not in `state.windows`, our notify_accessibility_tree_update() will panic.
        if state.accessibility_active() {
            // Activate accessibility in the WebView.
            // There are two sites like this; this is the WebView creation site.
            webview.set_accessibility_active(true);
        }
        webview
    }

    /// Repaint the active [`WebView`].
    pub(crate) fn repaint_webviews(&self) {
        let Some(webview) = self.active_webview() else {
            return;
        };

        self.platform_window()
            .rendering_context()
            .make_current()
            .expect("Could not make PlatformWindow RenderingContext current");
        webview.paint();
        self.platform_window().rendering_context().present();
    }

    /// Used on Android and OpenHarmony, where an empty webview is restored
    /// unless a close was requested. Desktop goes through [`Self::should_close`].
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    pub(crate) fn is_close_scheduled(&self) -> bool {
        self.close_scheduled.get()
    }

    /// The window should go away when its last webview closed, or when a close
    /// was requested explicitly. Desktop uses this so `window.close()` exits.
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn should_close(&self) -> bool {
        self.webviews().is_empty() || self.close_scheduled.get()
    }

    pub(crate) fn webview_by_id(&self, id: WebViewId) -> Option<WebView> {
        self.webview_collection.borrow().get(id).cloned()
    }

    pub(crate) fn set_needs_update(&self) {
        self.needs_update.set(true);
    }

    pub(crate) fn set_needs_repaint(&self) {
        self.needs_repaint.set(true)
    }

    #[cfg_attr(target_os = "android", expect(dead_code))]
    pub(crate) fn schedule_close(&self) {
        self.close_scheduled.set(true)
    }

    pub(crate) fn platform_window(&self) -> Rc<dyn PlatformWindow> {
        self.platform_window.clone()
    }

    pub(crate) fn add_webview(&self, webview: WebView) {
        webview.notify_theme_change(self.platform_window.theme());
        self.webview_collection.borrow_mut().add(webview);
        self.set_needs_update();
        self.set_needs_repaint();
    }

    pub(crate) fn webview_ids(&self) -> Vec<WebViewId> {
        self.webview_collection.borrow().creation_order.clone()
    }

    /// Returns all [`WebView`]s in creation order.
    pub(crate) fn webviews(&self) -> Vec<(WebViewId, WebView)> {
        self.webview_collection()
            .all_in_creation_order()
            .map(|(id, webview)| (id, webview.clone()))
            .collect()
    }

    pub(crate) fn webview_collection(&self) -> Ref<'_, WebViewCollection> {
        self.webview_collection.borrow()
    }

    pub(crate) fn webview_collection_mut(&self) -> RefMut<'_, WebViewCollection> {
        self.webview_collection.borrow_mut()
    }

    pub(crate) fn activate_webview(&self, webview_id: WebViewId) {
        self.webview_collection
            .borrow_mut()
            .activate_webview(webview_id);
        self.set_needs_update();
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn activate_webview_by_index(&self, index_to_activate: usize) {
        self.webview_collection
            .borrow_mut()
            .activate_webview_by_index(index_to_activate);
        self.set_needs_update();
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn get_active_webview_index(&self) -> Option<usize> {
        let active_id = self.webview_collection.borrow().active_id()?;
        self.webviews()
            .iter()
            .position(|webview| webview.0 == active_id)
    }

    /// Activates the next tab, or the previous one when `forward` is false, wrapping around.
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn activate_adjacent_webview(&self, forward: bool) {
        let Some(index) = self.get_active_webview_index() else {
            return;
        };
        let len = self.webview_ids().len();
        let index = if forward {
            (index + 1) % len
        } else {
            (index + len - 1) % len
        };
        self.activate_webview_by_index(index);
    }

    /// Moves the active tab one place right, or left when `forward` is false.
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn move_active_webview(&self, forward: bool) {
        let Some(index) = self.get_active_webview_index() else {
            return;
        };
        let new_index = if forward {
            index + 1
        } else if let Some(new_index) = index.checked_sub(1) {
            new_index
        } else {
            return;
        };
        let mut webview_collection = self.webview_collection.borrow_mut();
        if let Some(id) = webview_collection.active_id() &&
            new_index < webview_collection.creation_order.len()
        {
            webview_collection.move_webview(id, new_index);
            self.set_needs_update();
        }
    }

    /// Activates the tab already showing `url`, or opens `url` in a new tab.
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn activate_or_open_tab(&self, url: Url) {
        let shows_url = |webview: &WebView| {
            webview
                .url()
                .is_some_and(|shown| shown.scheme() == url.scheme() && shown.path() == url.path())
        };
        if let Some((id, webview)) = self
            .webviews()
            .into_iter()
            .find(|(_, webview)| shows_url(webview))
        {
            self.activate_webview(id);
            if url.fragment().is_some() {
                webview.load(url);
            }
        } else {
            self.queue_user_interface_command(UserInterfaceCommand::NewWebView(
                TopLevelWebViewCreationRequest::WithUrl(url),
            ));
        }
    }

    pub(crate) fn update_and_request_repaint_if_necessary(&self, state: &RunningAppState) {
        let updated_user_interface = self.needs_update.take() &&
            self.platform_window
                .update_user_interface_state(state, self);

        // Delegate handlers may have asked us to present or update painted WebView contents.
        // Currently, egui-file-dialog dialogs need to be constantly redrawn or animations aren't fluid.
        let needs_repaint = self.needs_repaint.take();
        if updated_user_interface || needs_repaint {
            self.platform_window.request_repaint(self);
        }
    }

    /// Close the given [`WebView`] via its [`WebViewId`].
    ///
    /// Note: This can happen because we can trigger a close with a UI action and then get
    /// the close notification via the [`WebViewDelegate`] later.
    pub(crate) fn close_webview(&self, webview_id: WebViewId) {
        let mut webview_collection = self.webview_collection.borrow_mut();
        let index = webview_collection.index_of(webview_id);
        let Some(webview) = webview_collection.remove(webview_id) else {
            return;
        };
        if let (Some(url), Some(index)) = (webview.url(), index) &&
            url != new_tab_url()
        {
            let mut closed_webviews = self.closed_webviews.borrow_mut();
            if closed_webviews.len() == MAX_CLOSED_WEBVIEWS {
                closed_webviews.remove(0);
            }
            closed_webviews.push(ClosedWebView { url, index });
        }
        self.active_entries.borrow_mut().remove(&webview_id);
        self.platform_window
            .dismiss_embedder_controls_for_webview(webview_id);

        self.set_needs_update();
        self.set_needs_repaint();
    }

    pub(crate) fn navigation_committed(
        &self,
        webview_id: WebViewId,
        url: &Url,
        navigation_type: NavigationType,
    ) -> Option<HistoryUpdate> {
        let mut active_entries = self.active_entries.borrow_mut();
        let (update, active_entry) = history_update(
            active_entries.get(&webview_id),
            url,
            navigation_type,
            SystemTime::now(),
        );
        active_entries.insert(webview_id, active_entry);
        update
    }

    pub(crate) fn notify_favicon_changed(&self, webview: WebView) {
        self.pending_favicon_loads.borrow_mut().push(webview.id());
        self.set_needs_repaint();
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn set_accessibility_active(self: &Rc<Self>, active: bool) {
        for (_, webview) in self.webviews() {
            // Activate accessibility in the WebView.
            // There are two sites like this; this is the a11y activation site.
            webview.set_accessibility_active(active);
        }
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn hidpi_scale_factor_changed(&self) {
        let new_scale_factor = self.platform_window.hidpi_scale_factor();
        for webview in self.webview_collection.borrow().values() {
            webview.set_hidpi_scale_factor(new_scale_factor);
        }
    }

    pub(crate) fn active_webview(&self) -> Option<WebView> {
        self.webview_collection.borrow().active().cloned()
    }

    #[cfg_attr(
        not(any(target_os = "android", target_env = "ohos")),
        expect(dead_code)
    )]
    pub(crate) fn active_or_newest_webview(&self) -> Option<WebView> {
        let webview_collection = self.webview_collection.borrow();
        webview_collection
            .active()
            .or(webview_collection.newest())
            .cloned()
    }

    /// Return a list of all webviews that have favicons that have not yet been loaded by egui.
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn take_pending_favicon_loads(&self) -> Vec<WebViewId> {
        std::mem::take(&mut *self.pending_favicon_loads.borrow_mut())
    }

    pub(crate) fn show_embedder_control(
        &self,
        webview: WebView,
        embedder_control: EmbedderControl,
    ) {
        self.platform_window
            .show_embedder_control(webview.id(), embedder_control);
        self.set_needs_update();
        self.set_needs_repaint();
    }

    pub(crate) fn hide_embedder_control(
        &self,
        webview: WebView,
        embedder_control: EmbedderControlId,
    ) {
        self.platform_window
            .hide_embedder_control(webview.id(), embedder_control);
        self.set_needs_update();
        self.set_needs_repaint();
    }

    pub(crate) fn queue_user_interface_command(&self, command: UserInterfaceCommand) {
        self.pending_commands.borrow_mut().push(command)
    }

    /// Takes any events generated during UI updates and performs their actions.
    pub(crate) fn handle_interface_commands(
        self: &Rc<Self>,
        state: &Rc<RunningAppState>,
        create_platform_window: Option<&dyn Fn(Url) -> Rc<dyn PlatformWindow>>,
    ) {
        let commands = std::mem::take(&mut *self.pending_commands.borrow_mut());
        for event in commands {
            match event {
                UserInterfaceCommand::Go(location) => {
                    self.set_needs_update();
                    let Some(url) = location_to_url(state, &location) else {
                        warn!("failed to parse location");
                        break;
                    };
                    if let Some(active_webview) = self.active_webview() {
                        active_webview.load(url.into_url());
                    } else {
                        self.create_and_activate_toplevel_webview(
                            state.clone(),
                            TopLevelWebViewCreationRequest::WithUrl(url.into_url()),
                        );
                    }
                },
                UserInterfaceCommand::GoInNewTab(location) => {
                    let Some(url) = location_to_url(state, &location) else {
                        warn!("failed to parse location");
                        continue;
                    };
                    self.set_needs_update();
                    self.create_and_activate_toplevel_webview(
                        state.clone(),
                        TopLevelWebViewCreationRequest::WithUrl(url.into_url()),
                    );
                },
                UserInterfaceCommand::Back => {
                    if let Some(active_webview) = self.active_webview() {
                        active_webview.go_back(1);
                    }
                },
                UserInterfaceCommand::Forward => {
                    if let Some(active_webview) = self.active_webview() {
                        active_webview.go_forward(1);
                    }
                },
                UserInterfaceCommand::Reload => {
                    self.set_needs_update();
                    if let Some(active_webview) = self.active_webview() {
                        active_webview.reload();
                    }
                },
                UserInterfaceCommand::ReloadAll => {
                    for window in state.windows().iter() {
                        window.set_needs_update();
                        for (_, webview) in window.webviews() {
                            webview.reload();
                        }
                    }
                },
                UserInterfaceCommand::Stop => {
                    if let Some(active_webview) = self.active_webview() {
                        active_webview.stop();
                    }
                },
                UserInterfaceCommand::Home => {
                    self.set_needs_update();
                    if let Some(active_webview) = self.active_webview() {
                        // `load` pushes a history entry so Back can return to the previous page.
                        active_webview.load(new_window_url());
                    }
                },
                UserInterfaceCommand::NewWebView(creation_request) => {
                    self.set_needs_update();
                    self.create_and_activate_toplevel_webview(state.clone(), creation_request);
                },
                UserInterfaceCommand::CloseWebView(id) => {
                    self.set_needs_update();
                    self.close_webview(id);
                },
                UserInterfaceCommand::ReopenClosedTab => {
                    let Some(closed_webview) = self.closed_webviews.borrow_mut().pop() else {
                        continue;
                    };
                    self.set_needs_update();
                    let webview = self.create_and_activate_toplevel_webview(
                        state.clone(),
                        TopLevelWebViewCreationRequest::WithUrl(closed_webview.url),
                    );
                    self.webview_collection
                        .borrow_mut()
                        .move_webview(webview.id(), closed_webview.index);
                },
                UserInterfaceCommand::NewWindow(creation_request) => {
                    let Some(create_platform_window) = create_platform_window else {
                        continue;
                    };
                    let (url, opened_by_user) = match &creation_request {
                        TopLevelWebViewCreationRequest::WithUrl(url) => (url.clone(), true),
                        TopLevelWebViewCreationRequest::WithCreateRequest(..) => {
                            (new_window_url(), false)
                        },
                    };
                    let platform_window = create_platform_window(url);
                    if opened_by_user {
                        platform_window.focus_location_bar();
                    }
                    state.open_window(platform_window, creation_request);
                },
            }
        }
    }
}

/// A `PlatformWindow` abstracts away the differents kinds of platform windows that might
/// be used in a servoshell execution. This currently includes headed (winit) and headless
/// windows.
pub(crate) trait PlatformWindow {
    /// Whether or not the platform manages focus. This is used to decide whether
    /// servoshell should focus another window when one closes.
    fn platform_manages_focus(&self) -> bool {
        false
    }

    fn id(&self) -> ServoShellWindowId;
    fn screen_geometry(&self) -> ScreenGeometry;
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    fn device_hidpi_scale_factor(&self) -> Scale<f32, DeviceIndependentPixel, DevicePixel>;
    fn hidpi_scale_factor(&self) -> Scale<f32, DeviceIndependentPixel, DevicePixel>;
    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    fn get_fullscreen(&self) -> bool;
    /// Inform the `Window` that the state of a `WebView` has changed and that it should
    /// do an incremental update of user interface state. Returns `true` if the user
    /// interface actually changed and a rebuild  and repaint is needed, `false` otherwise.
    fn update_user_interface_state(&self, _: &RunningAppState, _: &ServoShellWindow) -> bool {
        false
    }
    /// Request that the window redraw itself. It is up to the window to do this
    /// once the windowing system is ready. If this is a headless window, the redraw
    /// will happen immediately.
    fn request_repaint(&self, _: &ServoShellWindow);
    /// Request a new outer size for the window, including external decorations.
    /// This should be the same as `window.outerWidth` and `window.outerHeight``
    fn request_resize(&self, webview: &WebView, outer_size: DeviceIntSize)
    -> Option<DeviceIntSize>;
    fn set_position(&self, _point: DeviceIntPoint) {}
    fn set_fullscreen(&self, _state: bool) {}
    fn set_cursor(&self, _cursor: Cursor) {}
    fn clear_custom_cursors(&self, _cursors: &[CursorId]) {}
    #[cfg(all(
        feature = "webxr",
        not(any(target_os = "android", target_env = "ohos"))
    ))]
    fn new_glwindow(
        &self,
        event_loop: &winit::event_loop::ActiveEventLoop,
    ) -> Rc<dyn servo::webxr::GlWindow>;
    /// This returns [`RenderingContext`] matching the viewport.
    fn rendering_context(&self) -> Rc<dyn RenderingContext>;
    fn theme(&self) -> servo::Theme {
        servo::Theme::Light
    }
    fn window_rect(&self) -> DeviceIndependentIntRect;
    fn maximize(&self, _: &WebView) {}
    fn has_platform_focus(&self) -> bool {
        true
    }

    fn focus_location_bar(&self) {}

    fn show_embedder_control(&self, _: WebViewId, _: EmbedderControl) {}
    fn hide_embedder_control(&self, _: WebViewId, _: EmbedderControlId) {}
    fn dismiss_embedder_controls_for_webview(&self, _: WebViewId) {}
    fn show_bluetooth_device_dialog(
        &self,
        _: WebViewId,
        _request: BluetoothDeviceSelectionRequest,
    ) {
    }
    fn show_permission_dialog(&self, _: WebViewId, _: PermissionRequest) {}
    fn show_http_authentication_dialog(&self, _: WebViewId, _: AuthenticationRequest) {}

    fn notify_input_event_handled(
        &self,
        _: &RunningAppState,
        _: &ServoShellWindow,
        _webview: &WebView,
        _id: InputEventId,
        _result: InputEventResult,
    ) {
    }

    fn notify_crashed(&self, _: WebView, _reason: String, _backtrace: Option<String>) {}
    fn show_console_message(&self, _level: ConsoleLogLevel, _message: &str) {}

    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    /// If this window is a headed window, access the concrete type.
    fn as_headed_window(&self) -> Option<&crate::desktop::headed_window::HeadedWindow> {
        None
    }

    #[cfg(any(target_os = "android", target_env = "ohos"))]
    /// If this window is a headed window, access the concrete type.
    fn as_headed_window(&self) -> Option<&crate::egl::app::EmbeddedPlatformWindow> {
        None
    }

    fn notify_accessibility_tree_update(&self, _: WebView, _: accesskit::TreeUpdate) {}
}
