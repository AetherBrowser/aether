/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! DevTools panel coordinator — aggregates per-feature state, dispatches events,
//! and tracks per-window open state and active `WebViewId` routing.

use servo_base::id::PipelineId;

use super::console::{ConsoleEvent, ConsoleState};
use super::core::channel::EventSubscription;
use super::core::pipeline::pipeline_belongs_to_webview;
use super::core::{DevtoolsDockPosition, DevtoolsTab, notify_panel_open_changed};
use super::storage::{StorageEvent, StorageState};

/// Events routed over the DevTools broadcast bus to open panels.
#[derive(Clone)]
pub enum DevToolsEvent {
    TitleChanged {
        pipeline_id: Option<PipelineId>,
        title: String,
    },
    Console(ConsoleEvent),
    Storage(StorageEvent),
}

/// Complete per-window DevTools panel state, partitioned by feature tab.
pub struct DevToolsState {
    pub active_tab: DevtoolsTab,
    pub dock_position: DevtoolsDockPosition,
    /// Height in logical pixels when docked at the bottom.
    pub bottom_dock_height: f32,
    /// Width in logical pixels when docked on the right.
    pub right_dock_width: f32,
    pub page_title: String,

    pub console: ConsoleState,
    pub storage: StorageState,
}

impl Default for DevToolsState {
    fn default() -> Self {
        Self {
            active_tab: DevtoolsTab::Console,
            dock_position: DevtoolsDockPosition::Bottom,
            bottom_dock_height: 300.0,
            right_dock_width: 420.0,
            page_title: String::new(),
            console: ConsoleState::default(),
            storage: StorageState::default(),
        }
    }
}

/// Owns the per-window DevTools event subscription and UI state.
///
/// Each browser window holds its own `DevToolsPanel` subscribing independently
/// to the global DevTools event bus, filtering incoming telemetry to its own
/// `active_webview`.
pub struct DevToolsPanel {
    subscription: EventSubscription,
    active_webview: Option<servo::WebViewId>,
    is_open: bool,
    pub state: DevToolsState,
}

impl Default for DevToolsPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DevToolsPanel {
    fn drop(&mut self) {
        if self.is_open {
            self.is_open = false;
            notify_panel_open_changed(false);
        }
    }
}

impl DevToolsPanel {
    pub fn new() -> Self {
        Self {
            subscription: EventSubscription::subscribe(),
            active_webview: None,
            is_open: false,
            state: DevToolsState::default(),
        }
    }

    /// Update whether this window's DevTools panel is currently open.
    ///
    /// Lazily enables or disables `WantsLiveNotifications` across script threads
    /// based on whether any window has DevTools open.
    pub fn set_open(&mut self, open: bool) {
        if self.is_open == open {
            return;
        }
        self.is_open = open;
        notify_panel_open_changed(open);
    }

    /// Track the window's active `WebViewId`, clearing stale per-tab state on switch.
    pub fn set_active_webview(&mut self, webview_id: Option<servo::WebViewId>) {
        if self.active_webview == webview_id {
            return;
        }
        self.active_webview = webview_id;
        self.state.page_title.clear();
        self.state.storage.clear();

        if self.is_open && webview_id.is_some() {
            self.refresh_active_tab();
        }
    }

    /// Lazily fetch data needed by the currently active tab.
    pub fn refresh_active_tab(&self) {
        match self.state.active_tab {
            DevtoolsTab::Storage => self.refresh_storage(),
            DevtoolsTab::Console => {},
        }
    }

    /// Drain all pending events from this panel's subscription without blocking.
    pub fn drain_events(&mut self) {
        while let Ok(event) = self.subscription.try_recv() {
            self.apply_event(event);
        }
    }

    /// Apply a single event to the owning feature state.
    pub(crate) fn apply_event(&mut self, event: DevToolsEvent) {
        let active_wv = self.active_webview;
        match event {
            DevToolsEvent::TitleChanged { pipeline_id, title } => {
                if pipeline_belongs_to_webview(pipeline_id, active_wv) {
                    self.state.page_title = title;
                }
            },
            DevToolsEvent::Console(ev) => self.state.console.apply_event(ev, active_wv),
            DevToolsEvent::Storage(ev) => self.state.storage.apply_event(ev, active_wv),
        }
    }

    // ── Convenience delegations to feature modules ──────────────────────────

    pub fn evaluate_js(&mut self, code: &str) {
        self.state.console.evaluate_js(self.active_webview, code);
    }

    pub fn refresh_storage(&self) {
        self.state.storage.refresh_storage(self.active_webview);
    }
}
