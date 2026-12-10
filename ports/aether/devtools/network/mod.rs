/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Network tab state, O(1) request lookup index, and event application.

pub(crate) mod capture;
pub(crate) mod ui;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use servo_base::id::PipelineId;

use crate::devtools::core::CookieEntry;
use crate::devtools::core::pipeline::pipeline_belongs_to_webview;

pub(crate) const MAX_NETWORK_ENTRIES: usize = 1000;
/// Maximum number of raw bytes kept in memory for a captured request/response body preview.
pub(crate) const MAX_CAPTURED_BODY_BYTES: usize = 128 * 1024;

/// Network request timing breakdown in milliseconds.
/// `receive_ms` is derived as `duration_ms - connect_ms - send_ms` at response time.
#[derive(Clone, Debug, Default)]
pub struct NetworkTimings {
    pub connect_ms: f64,
    pub send_ms: f64,
    pub receive_ms: f64,
}

/// One row in the Network tab, keyed by `request_id`.
#[derive(Clone, Debug)]
pub struct NetworkEntry {
    pub request_id: String,
    pub url: String,
    pub method: String,
    pub status: Option<u16>,
    pub status_text: Option<String>,
    pub request_headers: Vec<(String, String)>,
    pub response_headers: Vec<(String, String)>,
    pub body_size: u64,
    pub started_ms: u64,
    pub duration_ms: f64,
    pub is_xhr: bool,
    pub from_cache: bool,
    pub timings: NetworkTimings,
    pub request_body: Option<String>,
    pub response_body: Option<String>,
    pub response_is_base64: bool,
    pub mime_type: Option<String>,
    pub destination: String,
    pub request_cookies: Vec<CookieEntry>,
    pub response_cookies: Vec<CookieEntry>,
}

/// Captured HTTP response payload shared via `Arc` across multi-window subscribers.
#[derive(Debug)]
pub struct NetworkResponsePayload {
    pub pipeline_id: PipelineId,
    pub request_id: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body_size: u64,
    pub now_ms: u64,
    pub from_cache: bool,
    pub mime_type: Option<String>,
    pub response_body: Option<String>,
    pub response_is_base64: bool,
    pub response_cookies: Vec<CookieEntry>,
}

/// Events owned by the Network feature (payloads wrapped in `Arc` for O(1) multi-window cloning).
#[derive(Clone)]
pub enum NetworkTabEvent {
    Request {
        pipeline_id: PipelineId,
        entry: Arc<NetworkEntry>,
    },
    Response(Arc<NetworkResponsePayload>),
}

/// State owned by the Network tab.
pub struct NetworkState {
    pub entries: VecDeque<NetworkEntry>,
    /// O(1) lookup from `request_id` to monotonic logical index (`evicted_count + deque_idx`).
    index_by_id: HashMap<String, usize>,
    evicted_count: usize,
    pub search: String,
    pub recording: bool,
    pub selected: Option<usize>,
}

impl Default for NetworkState {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            index_by_id: HashMap::new(),
            evicted_count: 0,
            search: String::new(),
            recording: true,
            selected: None,
        }
    }
}

impl NetworkState {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.index_by_id.clear();
        self.evicted_count = 0;
        self.selected = None;
    }

    fn find_entry_mut(&mut self, request_id: &str) -> Option<&mut NetworkEntry> {
        let &logical_idx = self.index_by_id.get(request_id)?;
        let deque_idx = logical_idx.checked_sub(self.evicted_count)?;
        self.entries.get_mut(deque_idx)
    }

    pub(crate) fn apply_event(
        &mut self,
        event: NetworkTabEvent,
        active_webview: Option<servo::WebViewId>,
    ) {
        match event {
            NetworkTabEvent::Request { pipeline_id, entry } => {
                if !self.recording ||
                    !pipeline_belongs_to_webview(Some(pipeline_id), active_webview)
                {
                    return;
                }
                let entry = Arc::unwrap_or_clone(entry);
                if let Some(existing) = self.find_entry_mut(&entry.request_id) {
                    // Preserve already-received response fields on `HttpRequestUpdate`.
                    existing.url = entry.url;
                    existing.method = entry.method;
                    existing.request_headers = entry.request_headers;
                    existing.is_xhr = entry.is_xhr;
                    existing.timings.connect_ms = entry.timings.connect_ms;
                    existing.timings.send_ms = entry.timings.send_ms;
                    if existing.status.is_some() {
                        let known = existing.timings.connect_ms + existing.timings.send_ms;
                        existing.timings.receive_ms = (existing.duration_ms - known).max(0.0);
                    }
                    if entry.request_body.is_some() {
                        existing.request_body = entry.request_body;
                    }
                    if !entry.request_cookies.is_empty() {
                        existing.request_cookies = entry.request_cookies;
                    }
                    if !entry.destination.is_empty() {
                        existing.destination = entry.destination;
                    }
                } else {
                    let logical_idx = self.evicted_count + self.entries.len();
                    self.index_by_id
                        .insert(entry.request_id.clone(), logical_idx);
                    self.entries.push_back(entry);
                }
                while self.entries.len() > MAX_NETWORK_ENTRIES {
                    if let Some(evicted) = self.entries.pop_front() {
                        self.evicted_count += 1;
                        self.index_by_id.remove(&evicted.request_id);
                    }
                    self.selected = self.selected.and_then(|i| i.checked_sub(1));
                }
            },
            NetworkTabEvent::Response(resp) => {
                if !pipeline_belongs_to_webview(Some(resp.pipeline_id), active_webview) {
                    return;
                }
                if let Some(entry) = self.find_entry_mut(&resp.request_id) {
                    entry.status = Some(resp.status);
                    entry.status_text = Some(resp.status_text.clone());
                    entry.response_headers = resp.headers.clone();
                    entry.body_size = resp.body_size;
                    entry.duration_ms = resp.now_ms.saturating_sub(entry.started_ms) as f64;
                    entry.from_cache = resp.from_cache;
                    entry.mime_type = resp.mime_type.clone();
                    entry.response_body = resp.response_body.clone();
                    entry.response_is_base64 = resp.response_is_base64;
                    entry.response_cookies = resp.response_cookies.clone();
                    let known = entry.timings.connect_ms + entry.timings.send_ms;
                    entry.timings.receive_ms = (entry.duration_ms - known).max(0.0);
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_request_update_preserves_response_fields() {
        let mut state = NetworkState::default();
        let pid = PipelineId {
            namespace_id: servo_base::id::PipelineNamespaceId(0),
            index: servo_base::id::Index::new(1).unwrap(),
        };
        let make_req = || {
            Arc::new(NetworkEntry {
                request_id: "req-1".into(),
                url: "https://example.com/app.css".into(),
                method: "GET".into(),
                status: None,
                status_text: None,
                request_headers: vec![("accept".into(), "text/css".into())],
                response_headers: Vec::new(),
                body_size: 0,
                started_ms: 100,
                duration_ms: 0.0,
                is_xhr: false,
                from_cache: false,
                timings: NetworkTimings::default(),
                request_body: None,
                response_body: None,
                response_is_base64: false,
                mime_type: None,
                destination: "Style".into(),
                request_cookies: Vec::new(),
                response_cookies: Vec::new(),
            })
        };

        state.apply_event(
            NetworkTabEvent::Request {
                pipeline_id: pid,
                entry: make_req(),
            },
            None,
        );
        state.apply_event(
            NetworkTabEvent::Response(Arc::new(NetworkResponsePayload {
                pipeline_id: pid,
                request_id: "req-1".into(),
                status: 200,
                status_text: "OK".into(),
                headers: vec![("content-type".into(), "text/css".into())],
                body_size: 420,
                now_ms: 150,
                from_cache: false,
                mime_type: Some("text/css".into()),
                response_body: Some("body { color: red; }".into()),
                response_is_base64: false,
                response_cookies: Vec::new(),
            })),
            None,
        );
        state.apply_event(
            NetworkTabEvent::Request {
                pipeline_id: pid,
                entry: make_req(),
            },
            None,
        );

        let entry = &state.entries[0];
        assert_eq!(entry.status, Some(200));
        assert_eq!(entry.body_size, 420);
        assert_eq!(entry.response_body.as_deref(), Some("body { color: red; }"));
    }
}
