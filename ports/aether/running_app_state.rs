/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Shared state and methods for desktop and EGL implementations.

use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::SystemTime;

use aether_places::PlacesService;
use crossbeam_channel::{Receiver, Sender, unbounded};
use euclid::Rect;
#[cfg(all(
    feature = "gamepad",
    not(any(target_os = "android", target_env = "ohos"))
))]
use gilrs::Event;
use image::{DynamicImage, ImageFormat, RgbaImage};
#[cfg(all(
    any(coverage, llvm_pgo),
    any(target_os = "android", target_env = "ohos")
))]
use libc::c_char;
use log::{error, info, warn};
#[cfg(all(
    feature = "gamepad",
    not(any(target_os = "android", target_env = "ohos"))
))]
use servo::GamepadIndex;
use servo::{
    AllowOrDenyRequest, AuthenticationRequest, BluetoothDeviceSelectionRequest, CSSPixel,
    ConsoleLogLevel, CreateNewWebViewRequest, Cursor, CursorId, DeviceIntPoint, DeviceIntSize,
    EmbedderControl, EmbedderControlId, EventLoopWaker, GenericSender, InputEvent, InputEventId,
    InputEventResult, JSValue, LoadStatus, NavigationType, PermissionRequest, PrefValue,
    Preferences, ScreenshotCaptureError, Servo, ServoDelegate, ServoError, UserContentManager,
    WebDriverCommandMsg, WebDriverJSResult, WebDriverLoadStatusMessage, WebDriverScriptCommand,
    WebDriverSenders, WebView, WebViewDelegate, WebViewId,
};
use url::Url;

use crate::bookmarks::{Bookmarks, can_bookmark, icon_png};
use crate::content_filter::ContentFilterService;
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
use crate::desktop::bookmarks_bar::{BarVisibility, BookmarksBarState};
#[cfg(all(
    feature = "gamepad",
    not(any(target_os = "android", target_env = "ohos"))
))]
pub(crate) use crate::desktop::gamepad::ServoshellGamepadDelegate;
use crate::history::{HistoryUpdate, should_record};
use crate::prefs::{EXPERIMENTAL_PREFS, ServoShellPreferences};
use crate::webdriver::WebDriverEmbedderControls;
use crate::window::{
    PlatformWindow, ServoShellWindow, ServoShellWindowId, TopLevelWebViewCreationRequest,
};

#[cfg(all(
    any(coverage, llvm_pgo),
    any(target_os = "android", target_env = "ohos")
))]
unsafe extern "C" {
    fn __llvm_profile_set_filename(file: *const c_char);
    fn __llvm_profile_write_file();
}

#[derive(Default)]
pub struct WebViewCollection {
    /// List of top-level browsing contexts.
    /// Modified by EmbedderMsg::WebViewOpened and EmbedderMsg::WebViewClosed,
    /// and we exit if it ever becomes empty.
    webviews: HashMap<WebViewId, WebView>,

    /// The order in which the webviews were created.
    pub(crate) creation_order: Vec<WebViewId>,

    /// The [`WebView`] that is currently active. This is the [`WebView`] that is shown and has
    /// input focus.
    active_webview_id: Option<WebViewId>,

    /// Whether or not the active WebView in this collection has system focus.
    has_system_focus: bool,
}

impl WebViewCollection {
    pub fn add(&mut self, webview: WebView) {
        let id = webview.id();
        self.creation_order.push(id);
        self.webviews.insert(id, webview);
    }

    /// Removes a webview from the collection by [`WebViewId`]. If the removed [`WebView`] was the active
    /// [`WebView`] then the tab on its right, or else the last tab, will be activated.
    pub fn remove(&mut self, id: WebViewId) -> Option<WebView> {
        let index = self.index_of(id);
        self.creation_order.retain(|&webview_id| webview_id != id);
        let removed_webview = self.webviews.remove(&id);

        if self.active_webview_id == Some(id) {
            self.active_webview_id = None;
            if let Some(next) = index
                .and_then(|index| self.creation_order.get(index))
                .or(self.creation_order.last())
            {
                self.activate_webview(*next);
            }
        }

        removed_webview
    }

    /// The position of a [`WebView`] in the tab order.
    pub(crate) fn index_of(&self, id: WebViewId) -> Option<usize> {
        self.creation_order
            .iter()
            .position(|&webview_id| webview_id == id)
    }

    /// Moves a [`WebView`] to `index` in the tab order, or to the end if `index` is past it.
    pub(crate) fn move_webview(&mut self, id: WebViewId, index: usize) {
        let Some(current_index) = self.index_of(id) else {
            return;
        };
        self.creation_order.remove(current_index);
        let index = index.min(self.creation_order.len());
        self.creation_order.insert(index, id);
    }

    pub fn get(&self, id: WebViewId) -> Option<&WebView> {
        self.webviews.get(&id)
    }

    pub fn active(&self) -> Option<&WebView> {
        self.active_webview_id.and_then(|id| self.webviews.get(&id))
    }

    pub fn active_id(&self) -> Option<WebViewId> {
        self.active_webview_id
    }

    /// Gets a reference to the most recently created webview, if any.
    pub fn newest(&self) -> Option<&WebView> {
        self.creation_order
            .last()
            .and_then(|id| self.webviews.get(id))
    }

    pub fn all_in_creation_order(&self) -> impl Iterator<Item = (WebViewId, &WebView)> {
        self.creation_order
            .iter()
            .filter_map(move |id| self.webviews.get(id).map(|webview| (*id, webview)))
    }

    /// Returns an iterator over all webview references (in arbitrary order).
    pub fn values(&self) -> impl Iterator<Item = &WebView> {
        self.webviews.values()
    }

    pub(crate) fn activate_webview(&mut self, id_to_activate: WebViewId) {
        assert!(self.creation_order.contains(&id_to_activate));

        self.active_webview_id = Some(id_to_activate);
        for (webview_id, webview) in self.all_in_creation_order() {
            if id_to_activate == webview_id {
                if self.has_system_focus {
                    webview.set_focused(true);
                }
                webview.show();
            } else {
                if self.has_system_focus {
                    webview.set_focused(false);
                }
                webview.hide();
            }
        }
    }

    pub(crate) fn activate_webview_by_index(&mut self, index: usize) {
        let Some(webview_id) = self.creation_order.get(index) else {
            // Just ignore requests to activate unknown WebViews. This can happen by pressing
            // keyboard shortcuts in the interface.
            return;
        };
        self.activate_webview(*webview_id);
    }

    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.has_system_focus = focused;
        if let Some(active) = self.active() {
            active.set_focused(focused);
        }
    }
}

/// A command received via the user interacting with the user interface.
#[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
pub(crate) enum UserInterfaceCommand {
    Go(String),
    GoInNewTab(String),
    Back,
    Forward,
    Reload,
    ReloadAll,
    Stop,
    Home,
    NewWebView(TopLevelWebViewCreationRequest),
    CloseWebView(WebViewId),
    ReopenClosedTab,
    NewWindow(TopLevelWebViewCreationRequest),
}

pub(crate) struct RunningAppState {
    /// The gamepad provider, used for handling gamepad events and set on each WebView.
    /// May be `None` if gamepad support is disabled or failed to initialize.
    #[cfg(all(
        feature = "gamepad",
        not(any(target_os = "android", target_env = "ohos"))
    ))]
    gamepad_delegate: Option<Rc<ServoshellGamepadDelegate>>,

    /// The [`WebDriverSenders`] used to reply to pending WebDriver requests.
    pub(crate) webdriver_senders: RefCell<WebDriverSenders>,

    /// When running in WebDriver mode, [`WebDriverEmbedderControls`] is a virtual container
    /// for all embedder controls. This overrides the normal behavior where these controls
    /// are shown in the GUI or not processed at all in headless mode.
    pub(crate) webdriver_embedder_controls: WebDriverEmbedderControls,

    /// A [`HashMap`] of pending WebDriver events. It is the WebDriver embedder's responsibility
    /// to inform the WebDriver server when the event has been fully handled. This map is used
    /// to report back to WebDriver when that happens.
    pub(crate) pending_webdriver_events: RefCell<HashMap<InputEventId, Sender<()>>>,

    /// A [`Receiver`] for receiving commands from a running WebDriver server, if WebDriver
    /// was enabled.
    pub(crate) webdriver_receiver: Option<Receiver<WebDriverCommandMsg>>,

    /// servoshell specific preferences created during startup of the application.
    pub(crate) servoshell_preferences: ServoShellPreferences,

    /// A handle to the Servo instance.
    pub(crate) servo: Servo,

    /// Whether or not the application has achieved stable image output. This is used
    /// for the `exit_after_stable_image` option.
    pub(crate) achieved_stable_image: Rc<Cell<bool>>,

    /// The [`UserContentManager`] for all `WebView`s created.
    pub(crate) user_content_manager: Rc<UserContentManager>,

    /// The places database of the profile.
    places: PlacesService,

    /// Owns the content-filter thread. Dropped after Servo, which holds the page handle.
    #[allow(dead_code)]
    content_filter: ContentFilterService,

    /// The bookmarks of the profile, once the places database has sent them.
    bookmarks: RefCell<Option<Bookmarks>>,

    /// The bookmarks bar shared by the windows.
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    bookmarks_bar: BookmarksBarState,

    /// Whether or not program exit has been triggered. This means that all windows
    /// will be destroyed and shutdown will start at the end of the current event loop.
    exit_scheduled: Cell<bool>,

    /// The running storage SQL conformance check, joined before exiting.
    #[cfg(feature = "storage-sql-conformance")]
    storage_sql_check: Cell<Option<std::thread::JoinHandle<()>>>,

    /// Whether the user has enabled experimental preferences.
    experimental_preferences_enabled: Cell<bool>,

    /// The set of [`ServoShellWindow`]s that currently exist for this instance of servoshell.
    ///
    /// These are stored in creation order to ensure consistent focus behavior.
    // This is the last field of the struct to ensure that windows are dropped *after* all
    // other references to the relevant rendering contexts have been destroyed.
    // See https://github.com/servo/servo/issues/36711.
    windows: RefCell<Vec<Rc<ServoShellWindow>>>,

    /// The currently focused [`ServoShellWindow`], if one is focused.
    focused_window: RefCell<Option<Rc<ServoShellWindow>>>,

    /// Whether accessibility is active in servoshell.
    ///
    /// Set by the platform via AccessKit, and forwarded to existing and new WebViews via
    /// [`WebView::set_accessibility_active()`], in [`Self::set_accessibility_active()`] and
    /// and [`ServoShellWindow::create_toplevel_webview()`].
    accessibility_active: Cell<bool>,
}

/// Stack slot for the platform-window factory borrowed by [`RunningAppState::spin_event_loop`].
struct ScopedPlatformWindowFactory<'a> {
    factory: &'a dyn Fn(Url) -> Rc<dyn PlatformWindow>,
}

thread_local! {
    /// Pointer to the [`ScopedPlatformWindowFactory`] of the active `spin_event_loop` call.
    static PLATFORM_WINDOW_FACTORY: Cell<*const ()> = const { Cell::new(std::ptr::null()) };
}

/// Create a platform window with the factory installed by the current `spin_event_loop`.
fn current_platform_window(url: Url) -> Option<Rc<dyn PlatformWindow>> {
    PLATFORM_WINDOW_FACTORY.with(|slot| {
        let ptr = slot.get();
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `spin_event_loop` sets this to a `ScopedPlatformWindowFactory` that stays
        // on its stack until that call returns. This runs on the same thread, before it returns.
        let scoped = unsafe { &*(ptr as *const ScopedPlatformWindowFactory<'_>) };
        Some((scoped.factory)(url))
    })
}

impl RunningAppState {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        servo: Servo,
        servoshell_preferences: ServoShellPreferences,
        event_loop_waker: Box<dyn EventLoopWaker>,
        user_content_manager: Rc<UserContentManager>,
        default_preferences: Preferences,
        places: PlacesService,
        content_filter: ContentFilterService,
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        bookmarks_bar: BookmarksBarState,
        #[cfg(all(
            feature = "gamepad",
            not(any(target_os = "android", target_env = "ohos"))
        ))]
        gamepad_delegate: Option<Rc<ServoshellGamepadDelegate>>,
    ) -> Self {
        servo.set_delegate(Rc::new(ServoShellServoDelegate));

        // Logging is set up by now on all platforms.
        #[cfg(feature = "storage-sql-conformance")]
        let storage_sql_check = servoshell_preferences
            .check_storage_sql_conformance
            .then(|| servo.check_storage_sql_conformance());

        let webdriver_receiver = servoshell_preferences.webdriver_port.get().map(|port| {
            let (embedder_sender, embedder_receiver) = unbounded();
            webdriver_server::start_server(
                port,
                embedder_sender,
                event_loop_waker,
                default_preferences,
            );
            embedder_receiver
        });

        let experimental_preferences_enabled =
            Cell::new(servoshell_preferences.experimental_preferences_enabled);

        Self {
            windows: Default::default(),
            focused_window: Default::default(),
            #[cfg(all(
                feature = "gamepad",
                not(any(target_os = "android", target_env = "ohos"))
            ))]
            gamepad_delegate,
            webdriver_senders: RefCell::default(),
            webdriver_embedder_controls: Default::default(),
            pending_webdriver_events: Default::default(),
            webdriver_receiver,
            servoshell_preferences,
            servo,
            achieved_stable_image: Default::default(),
            exit_scheduled: Default::default(),
            #[cfg(feature = "storage-sql-conformance")]
            storage_sql_check: Cell::new(storage_sql_check),
            user_content_manager,
            places,
            content_filter,
            bookmarks: Default::default(),
            #[cfg(not(any(target_os = "android", target_env = "ohos")))]
            bookmarks_bar,
            experimental_preferences_enabled,
            accessibility_active: Cell::new(false),
        }
    }

    pub(crate) fn open_window(
        self: &Rc<Self>,
        platform_window: Rc<dyn PlatformWindow>,
        creation_request: TopLevelWebViewCreationRequest,
    ) -> Rc<ServoShellWindow> {
        let window = Rc::new(ServoShellWindow::new(platform_window.clone()));
        // A spin can run before the Android surface exists and mark the app as
        // exiting because no window is open yet. The surface is the real start.
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        self.exit_scheduled.set(false);
        self.windows.borrow_mut().push(window.clone());
        window.create_and_activate_toplevel_webview(self.clone(), creation_request);

        // If the window already has platform focus, mark it as focused in our application state.
        if platform_window.has_platform_focus() {
            self.set_window_has_focus(window.clone(), true);
        }

        window
    }

    pub(crate) fn windows<'a>(&'a self) -> Ref<'a, Vec<Rc<ServoShellWindow>>> {
        self.windows.borrow()
    }

    pub(crate) fn focused_window(&self) -> Option<Rc<ServoShellWindow>> {
        self.focused_window.borrow().clone()
    }

    pub(crate) fn set_window_has_focus(&self, window: Rc<ServoShellWindow>, has_focus: bool) {
        let mut focused_window = self.focused_window.borrow_mut();

        // If another window had focus before and this new window is gaining it, then
        // ensure that the old window is explicitly unfocused.
        if let Some(previously_focused_window) = &*focused_window &&
            !Rc::ptr_eq(previously_focused_window, &window) &&
            has_focus
        {
            previously_focused_window
                .webview_collection_mut()
                .set_focused(false);
        }

        window.webview_collection_mut().set_focused(has_focus);

        if let Some(previously_focused_window) = &*focused_window &&
            Rc::ptr_eq(previously_focused_window, &window) &&
            !has_focus
        {
            *focused_window = None;
        } else if has_focus {
            *focused_window = Some(window);
        }
    }

    pub(crate) fn window(&self, id: ServoShellWindowId) -> Option<Rc<ServoShellWindow>> {
        self.windows
            .borrow()
            .iter()
            .find(|window| window.id() == id)
            .cloned()
    }

    pub(crate) fn webview_by_id(&self, webview_id: WebViewId) -> Option<WebView> {
        self.windows()
            .iter()
            .find_map(|window| window.webview_by_id(webview_id))
    }

    pub(crate) fn webdriver_receiver(&self) -> Option<&Receiver<WebDriverCommandMsg>> {
        self.webdriver_receiver.as_ref()
    }

    pub(crate) fn servo(&self) -> &Servo {
        &self.servo
    }

    #[cfg(all(
        feature = "gamepad",
        not(any(target_os = "android", target_env = "ohos"))
    ))]
    pub(crate) fn gamepad_delegate(&self) -> Option<Rc<ServoshellGamepadDelegate>> {
        self.gamepad_delegate.clone()
    }

    pub(crate) fn schedule_exit(&self) {
        // When explicitly required to shutdown, unset webdriver port
        // which allows normal shutdown.
        // Note that when not explicitly required to shutdown, we still keep Servo alive
        // when all tabs are closed when `webdriver_port` enabled, which is necessary
        // to run wpt test using servodriver.
        self.servoshell_preferences.webdriver_port.set(None);
        self.exit_scheduled.set(true);

        #[cfg(all(
            any(coverage, llvm_pgo),
            any(target_os = "android", target_env = "ohos")
        ))]
        {
            use std::ffi::CString;

            use crate::prefs::default_config_directory;

            let mut profile_path = default_config_directory().expect("Need a config dir");
            profile_path.push("profiles/");
            let filename = format!(
                "{}/profile-%h-%p.profraw",
                profile_path.to_str().expect("Should be unicode")
            );
            let c_filename = CString::new(filename).expect("Need a valid cstring");
            unsafe {
                __llvm_profile_set_filename(c_filename.as_ptr() as *const c_char);
                __llvm_profile_write_file()
            }
        }
    }

    #[cfg_attr(any(target_os = "android", target_env = "ohos"), expect(dead_code))]
    pub(crate) fn experimental_preferences_enabled(&self) -> bool {
        self.experimental_preferences_enabled.get()
    }

    #[cfg_attr(target_env = "ohos", expect(dead_code))]
    pub(crate) fn set_experimental_preferences_enabled(&self, new_value: bool) {
        let old_value = self.experimental_preferences_enabled.replace(new_value);
        if old_value == new_value {
            return;
        }
        for pref in EXPERIMENTAL_PREFS {
            self.servo.set_preference(pref, PrefValue::Bool(new_value));
        }
    }

    /// Whether `url` is bookmarked, or `None` when its bookmark star should not be shown.
    pub(crate) fn bookmark_state(&self, url: &Url) -> Option<bool> {
        self.bookmarks
            .borrow()
            .as_ref()
            .filter(|_| can_bookmark(url))
            .map(|bookmarks| bookmarks.contains(url))
    }

    #[cfg_attr(target_env = "ohos", expect(dead_code))]
    pub(crate) fn toggle_bookmark(&self, webview: &WebView) {
        let Some(url) = webview.url().filter(can_bookmark) else {
            return;
        };
        let mut bookmarks = self.bookmarks.borrow_mut();
        let Some(bookmarks) = bookmarks.as_mut() else {
            return;
        };
        let (added, revision) = bookmarks.toggle(&url);
        if added {
            self.places.add_bookmark(
                url.clone(),
                webview.page_title(),
                SystemTime::now(),
                revision,
            );
            if let Some(icon) = webview.favicon().and_then(|favicon| icon_png(&favicon)) {
                self.places.set_bookmark_icon(url, icon);
            }
        } else {
            self.places.remove_bookmark(url, revision);
        }
        self.refresh_bookmarks_interface();
    }

    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    pub(crate) fn bookmarks_bar(&self) -> &BookmarksBarState {
        &self.bookmarks_bar
    }

    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    pub(crate) fn set_bookmarks_bar_visibility(&self, visibility: BarVisibility) {
        self.bookmarks_bar.set_visibility(visibility);
        self.update_bookmarks_bar();
    }

    /// Hides the bookmarks bar where it shows, as Ctrl+Shift+B, for a window showing `url`.
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    pub(crate) fn toggle_bookmarks_bar(&self, url: Option<&Url>) {
        self.bookmarks_bar.toggle(url);
        self.update_bookmarks_bar();
    }

    /// Shows the visibility of the bookmarks bar last chosen, from the bar or from a page.
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    fn update_bookmarks_bar(&self) {
        if self.bookmarks_bar.update_visibility() {
            self.refresh_bookmarks_interface();
        }
    }

    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    pub(crate) fn edit_bookmarks(&self, edit: aether_places::BookmarkEdit) {
        // The places thread publishes the new tree, so the reply is not needed.
        drop(self.places.bookmarks_editor().edit(edit));
    }

    /// Saves the icon of the page shown in `webview`, unless that page is known not to be
    /// bookmarked.
    fn save_bookmark_icon(&self, webview: &WebView) {
        if let Some(url) = webview.url().filter(can_bookmark) &&
            self.bookmark_state(&url) != Some(false) &&
            let Some(icon) = webview.favicon().and_then(|favicon| icon_png(&favicon))
        {
            self.places.set_bookmark_icon(url, icon);
        }
    }

    fn update_bookmarks(&self) {
        if let Some(saved) = self.places.take_bookmarks() {
            // The icon of a page known not to be bookmarked was not saved: save it if it now is.
            let not_bookmarked: Vec<WebView> = self
                .windows()
                .iter()
                .flat_map(|window| window.webviews())
                .map(|(_, webview)| webview)
                .filter(|webview| {
                    webview
                        .url()
                        .is_some_and(|url| self.bookmark_state(&url) == Some(false))
                })
                .collect();
            {
                let mut bookmarks = self.bookmarks.borrow_mut();
                match bookmarks.as_mut() {
                    Some(bookmarks) => bookmarks.reconcile(&saved.urls, saved.revision),
                    None => *bookmarks = Some(Bookmarks::new(&saved.urls)),
                }
            }
            for webview in &not_bookmarked {
                self.save_bookmark_icon(webview);
            }
            #[cfg(not(any(target_os = "android", target_env = "ohos")))]
            self.bookmarks_bar.set_tree(saved.tree);
            self.refresh_bookmarks_interface();
        }
    }

    fn refresh_bookmarks_interface(&self) {
        for window in self.windows().iter() {
            window.set_needs_update();
            window.set_needs_repaint();
        }
    }

    /// Close any [`ServoShellWindow`] that doesn't have an open [`WebView`].
    ///
    /// On Android and OpenHarmony, a window whose webview disappeared without a
    /// close request gets a new startup page. Those platforms have a single
    /// surface: dropping it makes the next vsync panic in `App::window()`.
    /// Desktop still closes the window, so `window.close()` (the smoketest)
    /// can exit the process.
    fn close_empty_windows(self: &Rc<Self>) {
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        {
            let url = crate::window::new_window_url();
            let windows_to_restore: Vec<_> = self
                .windows()
                .iter()
                .filter(|window| window.webviews().is_empty() && !window.is_close_scheduled())
                .cloned()
                .collect();
            for window in windows_to_restore {
                window.create_and_activate_toplevel_webview(
                    self.clone(),
                    TopLevelWebViewCreationRequest::WithUrl(url.clone()),
                );
                if self.focused_window().is_none() {
                    self.set_window_has_focus(window, true);
                }
            }
        }

        let mut move_focus = false;
        self.windows.borrow_mut().retain(|window| {
            // An empty webview is not a request to destroy the Android or
            // OpenHarmony surface. Desktop treats it as a close.
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            let keep_open = !self.exit_scheduled.get() && !window.is_close_scheduled();
            #[cfg(not(any(target_os = "android", target_env = "ohos")))]
            let keep_open = !self.exit_scheduled.get() && !window.should_close();
            if keep_open {
                return true;
            }

            if let Some(focused_window) = self.focused_window() &&
                Rc::ptr_eq(window, &focused_window)
            {
                *self.focused_window.borrow_mut() = None;
                move_focus = !focused_window.platform_window().platform_manages_focus();
            }
            false
        });

        // If the platform doesn't manage focus, then focus the most recently opened
        // window.
        if move_focus &&
            let Some(newly_focused_window) = self
                .windows()
                .iter()
                .rev()
                .find(|window| !window.platform_window().platform_manages_focus())
                .cloned()
        {
            self.set_window_has_focus(newly_focused_window, true);
        }
    }

    /// Spins the internal application event loop.
    ///
    /// - Notifies Servo about incoming gamepad events
    /// - Spin the Servo event loop, which will update Servo's embedding layer and trigger
    ///   delegate methods.
    ///
    /// Returns true if the event loop should continue spinning and false if it should exit.
    pub(crate) fn spin_event_loop(
        self: &Rc<Self>,
        create_platform_window: Option<&dyn Fn(Url) -> Rc<dyn PlatformWindow>>,
    ) -> bool {
        // The factory borrows the active event loop, so it cannot be stored as a `'static`
        // callback. Keep it in a stack slot for this call. `request_create_new` runs on this
        // thread, inside `servo.spin_event_loop`, and reads that slot.
        let scoped = create_platform_window.map(|factory| ScopedPlatformWindowFactory { factory });
        let ptr = scoped
            .as_ref()
            .map(|scoped| scoped as *const ScopedPlatformWindowFactory<'_> as *const ())
            .unwrap_or(std::ptr::null());
        let previous = PLATFORM_WINDOW_FACTORY.with(|slot| slot.replace(ptr));
        let keep_running = self.spin_event_loop_with_factory(create_platform_window);
        PLATFORM_WINDOW_FACTORY.with(|slot| slot.set(previous));
        keep_running
    }

    fn spin_event_loop_with_factory(
        self: &Rc<Self>,
        create_platform_window: Option<&dyn Fn(Url) -> Rc<dyn PlatformWindow>>,
    ) -> bool {
        self.handle_webdriver_messages(create_platform_window);

        /* #[cfg(all(
            feature = "gamepad",
            not(any(target_os = "android", target_env = "ohos"))
        ))]
        if servo::pref!(dom_gamepad_enabled) {
            self.handle_gamepad_events();
        } */

        self.servo.spin_event_loop();
        self.update_bookmarks();
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        self.update_bookmarks_bar();

        for window in self.windows.borrow().iter() {
            window.update_and_request_repaint_if_necessary(self);
        }

        // We clone here to avoid a double borrow. User interface commands can update the list of windows.
        let windows: Vec<_> = self.windows.borrow().iter().cloned().collect();
        for window in windows {
            window.handle_interface_commands(self, create_platform_window);
        }

        if self.servoshell_preferences.exit_after_stable_image && self.achieved_stable_image.get() {
            self.schedule_exit();
        }

        self.close_empty_windows();

        // When no more windows are open, exit the application. Do not do this when
        // running WebDriver, which expects to keep running with no WebView open.
        // On Android and OpenHarmony the surface is attached after the first spins,
        // so an empty list is not a shutdown.
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        if self.servoshell_preferences.webdriver_port.get().is_none() &&
            self.windows.borrow().is_empty()
        {
            self.schedule_exit()
        }

        // Wait for the check, so that `-x` does not cut it off.
        #[cfg(feature = "storage-sql-conformance")]
        if self.exit_scheduled.get() &&
            let Some(check) = self.storage_sql_check.take() &&
            check.join().is_err()
        {
            error!("The storage SQL conformance check panicked");
        }

        !self.exit_scheduled.get()
    }

    fn maybe_window_for_webview(&self, webview: &WebView) -> Option<Rc<ServoShellWindow>> {
        // Look up the ServoShellWindow by RenderingContext. This method can be called while a
        // WebView is being constructed, which means that it may not fully be associated with a
        // ServoShellWindow yet.
        let rendering_context = webview.rendering_context();
        self.windows()
            .iter()
            .find(|window| {
                Rc::ptr_eq(
                    &window.platform_window().rendering_context(),
                    &rendering_context,
                )
            })
            .cloned()
    }

    pub(crate) fn window_for_webview(&self, webview: &WebView) -> Rc<ServoShellWindow> {
        self.maybe_window_for_webview(webview)
            .unwrap_or_else(|| panic!("Looking for unexpected WebView: {:?}", webview.id()))
    }

    pub(crate) fn platform_window_for_webview(&self, webview: &WebView) -> Rc<dyn PlatformWindow> {
        self.window_for_webview(webview).platform_window()
    }

    /// If we are exiting after achieving a stable image or we want to save the display of the
    /// [`WebView`] to an image file, request a screenshot of the [`WebView`].
    fn maybe_request_screenshot(&self, webview: WebView) {
        let output_path = self.servoshell_preferences.output_image_path.clone();
        if !self.servoshell_preferences.exit_after_stable_image && output_path.is_none() {
            return;
        }

        // Never request more than a single screenshot for now.
        let achieved_stable_image = self.achieved_stable_image.clone();
        if achieved_stable_image.get() {
            return;
        }

        webview.take_screenshot(None, move |image| {
            achieved_stable_image.set(true);

            let Some(output_path) = output_path else {
                return;
            };

            let image = match image {
                Ok(image) => image,
                Err(error) => {
                    error!("Could not take screenshot: {error:?}");
                    return;
                },
            };

            let image_format = ImageFormat::from_path(&output_path).unwrap_or(ImageFormat::Png);
            if let Err(error) =
                DynamicImage::ImageRgba8(image).save_with_format(output_path, image_format)
            {
                error!("Failed to save screenshot: {error}.");
            }
        });
    }

    pub(crate) fn set_load_status_sender(
        &self,
        webview_id: WebViewId,
        sender: GenericSender<WebDriverLoadStatusMessage>,
    ) {
        self.webdriver_senders
            .borrow_mut()
            .load_status_senders
            .insert(webview_id, sender);
    }

    pub(crate) fn remove_load_status_sender(&self, webview_id: WebViewId) {
        self.webdriver_senders
            .borrow_mut()
            .load_status_senders
            .remove(&webview_id);
    }

    fn set_script_command_interrupt_sender(
        &self,
        sender: Option<GenericSender<WebDriverJSResult>>,
    ) {
        self.webdriver_senders
            .borrow_mut()
            .script_evaluation_interrupt_sender = sender;
    }

    pub(crate) fn handle_webdriver_input_event(
        &self,
        webview_id: WebViewId,
        input_event: InputEvent,
        response_sender: Option<Sender<()>>,
    ) {
        if let Some(webview) = self.webview_by_id(webview_id) {
            let event_id = webview.notify_input_event(input_event);
            if let Some(response_sender) = response_sender {
                self.pending_webdriver_events
                    .borrow_mut()
                    .insert(event_id, response_sender);
            }
        } else {
            error!("Could not find WebView ({webview_id:?}) for WebDriver event: {input_event:?}");
        };
    }

    pub(crate) fn handle_webdriver_screenshot(
        &self,
        webview_id: WebViewId,
        rect: Option<Rect<f32, CSSPixel>>,
        result_sender: Sender<Result<RgbaImage, ScreenshotCaptureError>>,
    ) {
        if let Some(webview) = self.webview_by_id(webview_id) {
            let rect = rect.map(|rect| rect.to_box2d().into());
            webview.take_screenshot(rect, move |result| {
                if let Err(error) = result_sender.send(result) {
                    warn!("Failed to send response to TakeScreenshot: {error}");
                }
            });
        } else if let Err(error) =
            result_sender.send(Err(ScreenshotCaptureError::WebViewDoesNotExist))
        {
            error!("Failed to send response to TakeScreenshot: {error}");
        }
    }

    pub(crate) fn handle_webdriver_script_command(&self, script_command: &WebDriverScriptCommand) {
        match script_command {
            WebDriverScriptCommand::ExecuteScriptWithCallback(_webview_id, response_sender) => {
                // Give embedder a chance to interrupt the script command.
                // Webdriver only handles 1 script command at a time, so we can
                // safely set a new interrupt sender and remove the previous one here.
                self.set_script_command_interrupt_sender(Some(response_sender.clone()));
            },
            _ => {
                self.set_script_command_interrupt_sender(None);
            },
        }
    }

    pub(crate) fn handle_webdriver_load_url(&self, webview_id: WebViewId, url: Url) {
        let Some(webview) = self.webview_by_id(webview_id) else {
            return;
        };

        self.platform_window_for_webview(&webview)
            .dismiss_embedder_controls_for_webview(webview_id);

        info!("Loading URL in webview {}: {}", webview_id, url);
        webview.load(url);
    }

    #[cfg(all(
        feature = "gamepad",
        not(any(target_os = "android", target_env = "ohos"))
    ))]
    pub(crate) fn handle_gamepad_events(
        &self,
        event: Event,
        gamepad_name: String,
        gamepad_index: GamepadIndex,
    ) {
        let Some(gamepad_delegate) = self.gamepad_delegate.as_ref() else {
            return;
        };
        let Some(active_webview) = self
            .focused_window()
            .and_then(|window| window.active_webview())
        else {
            return;
        };
        gamepad_delegate.handle_gamepad_events(event, gamepad_name, gamepad_index, active_webview);
    }

    /// Interrupt any ongoing WebDriver-based script evaluation.
    ///
    /// From <https://w3c.github.io/webdriver/#dfn-execute-a-function-body>:
    /// > The rules to execute a function body are as follows. The algorithm returns
    /// > an ECMAScript completion record.
    /// >
    /// > If at any point during the algorithm a user prompt appears, immediately return
    /// > Completion { Type: normal, Value: null, Target: empty }, but continue to run the
    /// >  other steps of this algorithm in parallel.
    fn interrupt_webdriver_script_evaluation(&self) {
        if let Some(sender) = &self
            .webdriver_senders
            .borrow()
            .script_evaluation_interrupt_sender
        {
            sender.send(Ok(JSValue::Null)).unwrap_or_else(|err| {
                info!(
                    "Notify dialog appear failed. Maybe the channel to webdriver is closed: {err}"
                );
            });
        }
    }

    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    pub(crate) fn set_accessibility_active(&self, active: bool) {
        let was_active = self.accessibility_active.replace(active);
        if active == was_active {
            return;
        }

        for window in self.windows().iter() {
            window.set_accessibility_active(active);
        }
    }

    pub(crate) fn accessibility_active(&self) -> bool {
        self.accessibility_active.get()
    }
}

impl WebViewDelegate for RunningAppState {
    fn screen_geometry(&self, webview: WebView) -> Option<servo::ScreenGeometry> {
        Some(self.platform_window_for_webview(&webview).screen_geometry())
    }

    fn notify_status_text_changed(&self, webview: WebView, _status: Option<String>) {
        self.window_for_webview(&webview).set_needs_update();
    }

    fn notify_history_changed(&self, webview: WebView, _entries: Vec<Url>, _current: usize) {
        self.window_for_webview(&webview).set_needs_update();
    }

    fn notify_navigation_committed(
        &self,
        webview: WebView,
        url: Url,
        navigation_type: NavigationType,
    ) {
        match self.window_for_webview(&webview).navigation_committed(
            webview.id(),
            &url,
            navigation_type,
        ) {
            Some(HistoryUpdate::RecordVisit { url, visit_date }) => {
                self.places
                    .record_visit(url, visit_date, webview.page_title())
            },
            Some(HistoryUpdate::ReplaceVisit {
                old_url,
                visit_date,
                new_url,
            }) => self
                .places
                .replace_visit(old_url, visit_date, new_url, webview.page_title()),
            None => {},
        }
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
        self.window_for_webview(&webview).set_needs_update();
        if let Some(title) = title &&
            let Some(url) = webview.url() &&
            should_record(&url)
        {
            self.places.set_title(url, title);
        }
    }

    fn request_move_to(&self, webview: WebView, new_position: DeviceIntPoint) {
        self.platform_window_for_webview(&webview)
            .set_position(new_position);
    }

    fn request_resize_to(&self, webview: WebView, requested_outer_size: DeviceIntSize) {
        self.platform_window_for_webview(&webview)
            .request_resize(&webview, requested_outer_size);
    }

    fn request_authentication(
        &self,
        webview: WebView,
        authentication_request: AuthenticationRequest,
    ) {
        self.platform_window_for_webview(&webview)
            .show_http_authentication_dialog(webview.id(), authentication_request);
    }

    fn request_create_new(&self, parent_webview: WebView, request: CreateNewWebViewRequest) {
        let window = self.window_for_webview(&parent_webview);

        // When WebDriver wants to open a new WebView, do this in a new window. Normally, servoshell
        // throttles WebViews that are hidden, but WebDriver expects all opened WebViews to stay
        // active. Using a separate window ensures this.
        if self.servoshell_preferences.webdriver_port.get().is_some() {
            window.queue_user_interface_command(UserInterfaceCommand::NewWindow(
                TopLevelWebViewCreationRequest::WithCreateRequest(request),
            ));
            return;
        }

        if request.in_new_window &&
            let Some(platform_window) = current_platform_window(crate::window::new_window_url())
        {
            let shell_window = Rc::new(ServoShellWindow::new(platform_window.clone()));
            // Register the window before building. Construction asks for screen geometry,
            // which looks the window up by its rendering context.
            self.windows.borrow_mut().push(shell_window.clone());
            let webview = request
                .builder(platform_window.rendering_context())
                .hidpi_scale_factor(platform_window.hidpi_scale_factor())
                .delegate(parent_webview.delegate())
                .build();
            shell_window.add_webview(webview.clone());
            shell_window.activate_webview(webview.id());
            return;
        }

        let platform_window = window.platform_window();
        let webview = request
            .builder(platform_window.rendering_context())
            .hidpi_scale_factor(platform_window.hidpi_scale_factor())
            .delegate(parent_webview.delegate())
            .build();

        window.add_webview(webview.clone());
        window.activate_webview(webview.id());
    }

    fn notify_closed(&self, webview: WebView) {
        self.window_for_webview(&webview)
            .close_webview(webview.id())
    }

    fn notify_input_event_handled(
        &self,
        webview: WebView,
        id: InputEventId,
        result: InputEventResult,
    ) {
        let window = self.window_for_webview(&webview);
        window
            .platform_window()
            .notify_input_event_handled(self, &window, &webview, id, result);
        if let Some(response_sender) = self.pending_webdriver_events.borrow_mut().remove(&id) {
            let _ = response_sender.send(());
        }
    }

    fn notify_cursor_changed(&self, webview: WebView, cursor: Cursor) {
        self.platform_window_for_webview(&webview)
            .set_cursor(cursor);
    }

    fn notify_custom_cursors_removed(&self, webview: WebView, cursors: &[CursorId]) {
        self.platform_window_for_webview(&webview)
            .clear_custom_cursors(cursors);
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        self.window_for_webview(&webview).set_needs_update();

        if matches!(status, LoadStatus::Complete | LoadStatus::Stopped) {
            self.maybe_request_screenshot(webview);
        }
    }

    fn notify_fullscreen_state_changed(&self, webview: WebView, fullscreen_state: bool) {
        self.platform_window_for_webview(&webview)
            .set_fullscreen(fullscreen_state);
    }

    fn show_bluetooth_device_dialog(
        &self,
        webview: WebView,
        request: BluetoothDeviceSelectionRequest,
    ) {
        self.platform_window_for_webview(&webview)
            .show_bluetooth_device_dialog(webview.id(), request);
    }

    fn request_permission(&self, webview: WebView, permission_request: PermissionRequest) {
        self.platform_window_for_webview(&webview)
            .show_permission_dialog(webview.id(), permission_request);
    }

    fn notify_new_frame_ready(&self, webview: WebView) {
        self.window_for_webview(&webview).set_needs_repaint();
    }

    fn show_embedder_control(&self, webview: WebView, embedder_control: EmbedderControl) {
        if self.servoshell_preferences.webdriver_port.get().is_some() {
            if matches!(&embedder_control, EmbedderControl::SimpleDialog(..)) {
                self.interrupt_webdriver_script_evaluation();

                // Dialogs block the page load, so need need to notify WebDriver
                if let Some(sender) = self
                    .webdriver_senders
                    .borrow_mut()
                    .load_status_senders
                    .get(&webview.id())
                {
                    let _ = sender.send(WebDriverLoadStatusMessage {
                        webview_id: webview.id(),
                        status: LoadStatus::Stopped,
                    });
                };
            }

            self.webdriver_embedder_controls
                .show_embedder_control(webview.id(), embedder_control);
            return;
        }

        self.window_for_webview(&webview)
            .show_embedder_control(webview, embedder_control);
    }

    fn hide_embedder_control(&self, webview: WebView, embedder_control_id: EmbedderControlId) {
        if self.servoshell_preferences.webdriver_port.get().is_some() {
            self.webdriver_embedder_controls
                .hide_embedder_control(webview.id(), embedder_control_id);
            return;
        }

        self.window_for_webview(&webview)
            .hide_embedder_control(webview, embedder_control_id);
    }

    fn notify_favicon_changed(&self, webview: WebView) {
        self.save_bookmark_icon(&webview);
        self.window_for_webview(&webview)
            .notify_favicon_changed(webview);
    }

    fn notify_crashed(&self, webview: WebView, reason: String, backtrace: Option<String>) {
        self.platform_window_for_webview(&webview)
            .notify_crashed(webview, reason, backtrace);
    }

    fn show_console_message(&self, webview: WebView, level: ConsoleLogLevel, message: String) {
        self.platform_window_for_webview(&webview)
            .show_console_message(level, &message);
    }

    fn notify_accessibility_tree_update(
        &self,
        webview: WebView,
        tree_update: accesskit::TreeUpdate,
    ) {
        self.platform_window_for_webview(&webview)
            .notify_accessibility_tree_update(webview, tree_update);
    }
}

struct ServoShellServoDelegate;
impl ServoDelegate for ServoShellServoDelegate {
    fn notify_devtools_server_started(&self, port: u16, _token: String) {
        info!("Devtools Server running on port {port}");
    }

    fn request_devtools_connection(&self, request: AllowOrDenyRequest) {
        request.allow();
    }

    fn notify_error(&self, error: ServoError) {
        error!("Saw Servo error: {error:?}!");
    }

    fn show_console_message(&self, level: ConsoleLogLevel, message: String) {
        // For messages without a WebView context, apply platform-specific behavior
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        println!("{message}");
        log::log!(level.into(), "{message}");
    }
}
