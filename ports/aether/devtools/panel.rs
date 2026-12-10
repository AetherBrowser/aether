/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! DevTools panel coordinator — aggregates per-feature state, dispatches events,
//! and tracks per-window open state and active `WebViewId` routing.

use devtools_traits::AttrModification;
use servo_base::id::PipelineId;

use super::console::{ConsoleEvent, ConsoleState};
use super::core::channel::EventSubscription;
use super::core::pipeline::pipeline_belongs_to_webview;
use super::core::{DevtoolsDockPosition, DevtoolsTab, notify_panel_open_changed};
use super::inspector::{InspectorEvent, InspectorState};

/// Events routed over the DevTools broadcast bus to open panels.
#[derive(Clone)]
pub enum DevToolsEvent {
    TitleChanged {
        pipeline_id: Option<PipelineId>,
        title: String,
    },
    Console(ConsoleEvent),
    Inspector(InspectorEvent),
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
    pub inspector: InspectorState,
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
            inspector: InspectorState::default(),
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
            self.clear_highlight();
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
        self.clear_highlight();
        self.active_webview = webview_id;
        self.state.page_title.clear();
        self.state.inspector.clear();

        if self.is_open && webview_id.is_some() {
            self.refresh_active_tab();
        }
    }

    /// Lazily fetch data needed by the currently active tab.
    pub fn refresh_active_tab(&self) {
        match self.state.active_tab {
            DevtoolsTab::Inspector => self.request_dom_tree(),
            DevtoolsTab::Console => {},
        }
    }

    pub fn active_webview(&self) -> Option<servo::WebViewId> {
        self.active_webview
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
            DevToolsEvent::Inspector(ev) => self.state.inspector.apply_event(ev, active_wv),
        }
    }

    // ── Convenience delegations to feature modules ──────────────────────────

    pub fn request_dom_tree(&self) {
        self.state.inspector.request_dom_tree(self.active_webview);
    }

    pub fn request_dom_layout(&self, node_unique_id: &str) {
        self.state
            .inspector
            .request_dom_layout(self.active_webview, node_unique_id);
    }

    pub fn request_node_styles(&self, node_unique_id: &str) {
        self.state
            .inspector
            .request_node_styles(self.active_webview, node_unique_id);
    }

    pub fn modify_attribute(&self, node_unique_id: &str, modifications: Vec<AttrModification>) {
        self.state
            .inspector
            .modify_attribute(self.active_webview, node_unique_id, modifications);
    }

    pub fn highlight_dom_node(&mut self, node_unique_id: &str) {
        self.state
            .inspector
            .highlight_dom_node(self.active_webview, node_unique_id);
    }

    pub fn clear_highlight(&mut self) {
        self.state.inspector.clear_highlight(self.active_webview);
    }

    pub fn evaluate_js(&mut self, code: &str) {
        self.state.console.evaluate_js(self.active_webview, code);
    }
}
