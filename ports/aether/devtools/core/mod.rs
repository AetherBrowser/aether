/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Shared DevTools runtime plumbing: event bus, pipeline routing, async worker, and engine hook.

pub(crate) mod channel;
pub(crate) mod hook;
pub(crate) mod pipeline;
#[cfg(feature = "tracing")]
pub(crate) mod tracing_layer;
pub(crate) mod worker;

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Where the DevTools panel is docked relative to the WebView.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum DevtoolsDockPosition {
    /// Overlay anchored at the bottom of the viewport (does not resize the page).
    #[default]
    Bottom,
    /// Side panel anchored on the right (shrinks the WebView to the left).
    Right,
}

/// Which DevTools tab is currently active.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DevtoolsTab {
    #[default]
    Console,
    Network,
}

/// A parsed HTTP cookie (`Cookie` / `Set-Cookie` headers).
#[derive(Clone, Debug)]
pub struct CookieEntry {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: String,
    pub expires: Option<String>,
}

/// Number of currently open DevTools panels across all browser windows.
static OPEN_PANELS: AtomicUsize = AtomicUsize::new(0);

/// Returns `true` if at least one DevTools panel is currently open.
pub(crate) fn any_panel_open() -> bool {
    OPEN_PANELS.load(Ordering::Relaxed) > 0
}

/// Notify the runtime that a DevTools panel was opened or closed.
///
/// Live script notifications (`WantsLiveNotifications`) are toggled on demand
/// so closed DevTools impose zero ongoing script-thread overhead.
pub(crate) fn notify_panel_open_changed(open: bool) {
    if open {
        let prev = OPEN_PANELS.fetch_add(1, Ordering::AcqRel);
        if prev == 0 {
            pipeline::set_live_notifications_all(true);
        }
    } else {
        let prev = OPEN_PANELS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
            .unwrap_or(0);
        if prev == 1 {
            pipeline::set_live_notifications_all(false);
        }
    }
}

/// Acquire a `Mutex`, recovering gracefully if a prior holder panicked.
pub(crate) fn lock_or_recover<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Convert epoch milliseconds to `HH:MM:SS.mmm`.
pub(crate) fn epoch_ms_to_hms(epoch_ms: u64) -> String {
    let secs = (epoch_ms / 1000) % 86400;
    let ms = epoch_ms % 1000;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

/// Parse semicolon-delimited `name=value` cookie pairs.
pub(crate) fn parse_cookie_pairs(raw: &str) -> Vec<CookieEntry> {
    raw.split(';')
        .filter_map(|pair| {
            let pair = pair.trim();
            if pair.is_empty() {
                return None;
            }
            let (name, value) = pair.split_once('=')?;
            Some(CookieEntry {
                name: name.trim().to_string(),
                value: value.trim().to_string(),
                domain: String::new(),
                path: "/".into(),
                http_only: false,
                secure: false,
                same_site: String::new(),
                expires: None,
            })
        })
        .collect()
}
