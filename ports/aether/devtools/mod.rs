/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Engine-backed DevTools panel.
//!
//! Architecture:
//! - [`core`] — shared runtime plumbing (bounded multi-subscriber event bus,
//!   per-`WebViewId` pipeline registry, bounded timeout worker, engine hook,
//!   and optional tracing subscriber layer).
//! - [`console`] — Console feature slice (log capture, filtering, and JS REPL).
//! - [`inspector`] — Inspector feature slice (DOM tree, box model, CSS rules & computed styles).
//! - [`panel`] — thin per-window coordinator routing events and lifecycle.
//! - [`ui`] — panel chrome, header/tab bar, and shared formatting utilities.

pub(crate) mod console;
pub(crate) mod core;
pub(crate) mod inspector;
pub(crate) mod panel;
pub(crate) mod ui;

// Public re-exports used by the desktop embedder (`desktop/gui.rs`, `lib.rs`, `window.rs`).
#[allow(unused_imports)]
pub use core::channel::{DevToolsSender, sender};
#[allow(unused_imports)]
pub use core::hook::install_engine_hook;
#[allow(unused_imports)]
pub use core::pipeline::{
    register_script_channel, set_active_pipeline, set_active_webview, unregister_webview,
};
#[cfg(feature = "tracing")]
pub use core::tracing_layer::DevToolsLogLayer;
#[allow(unused_imports)]
pub use core::{DevtoolsDockPosition, DevtoolsTab};

#[allow(unused_imports)]
pub use console::{ConsoleState, LogEntry, LogLevel};
#[allow(unused_imports)]
pub use inspector::{CssPropEntry, CssRuleEntry, DomNode, InspectorState, NodeStyleData};
#[allow(unused_imports)]
pub use panel::{DevToolsEvent, DevToolsPanel, DevToolsState};
#[allow(unused_imports)]
pub use ui::{DevtoolsPanelResult, show_devtools_panel};
