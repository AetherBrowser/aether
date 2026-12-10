/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Storage tab state, typed storage/cookie snapshot parsing, and events.

pub(crate) mod ui;

use std::sync::Arc;

use devtools_traits::{DevtoolScriptControlMsg, EvaluateJSReply};
use serde::Deserialize;
use servo_base::generic_channel;
use servo_base::id::PipelineId;

use crate::devtools::core::pipeline::{pipeline_belongs_to_webview, with_script_channel_for};
use crate::devtools::core::worker::{WorkerTask, send_worker_task};
use crate::devtools::core::{CookieEntry, parse_cookie_pairs};

/// Which storage backend is currently displayed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum StorageKind {
    #[default]
    LocalStorage,
    SessionStorage,
    Cookies,
}

/// One key-value pair in the Storage tab.
#[derive(Clone, Debug)]
pub struct StorageItem {
    pub key: String,
    pub value: String,
}

/// Single snapshot payload delivered for one storage refresh.
#[derive(Debug)]
pub struct StorageSnapshotData {
    pub pipeline_id: PipelineId,
    pub local_storage: Vec<StorageItem>,
    pub session_storage: Vec<StorageItem>,
    pub cookies: Vec<CookieEntry>,
}

/// Events owned by the Storage feature.
#[derive(Clone)]
pub enum StorageEvent {
    Snapshot(Arc<StorageSnapshotData>),
}

/// State owned by the Storage tab.
#[derive(Default)]
pub struct StorageState {
    pub storage_kind: StorageKind,
    pub local_storage: Vec<StorageItem>,
    pub session_storage: Vec<StorageItem>,
    pub cookies: Vec<CookieEntry>,
    pub selected: Option<(StorageKind, usize)>,
}

impl StorageState {
    pub fn clear(&mut self) {
        self.local_storage.clear();
        self.session_storage.clear();
        self.cookies.clear();
        self.selected = None;
    }

    pub(crate) fn apply_event(
        &mut self,
        event: StorageEvent,
        active_webview: Option<servo::WebViewId>,
    ) {
        let StorageEvent::Snapshot(snapshot) = event;
        if !pipeline_belongs_to_webview(Some(snapshot.pipeline_id), active_webview) {
            return;
        }
        self.local_storage = snapshot.local_storage.clone();
        self.session_storage = snapshot.session_storage.clone();
        self.cookies = snapshot.cookies.clone();
    }

    /// Request a snapshot of `localStorage`, `sessionStorage`, and `document.cookie`.
    ///
    /// Each accessor is wrapped in `try/catch` so opaque origins (`about:blank`, `data:`,
    /// sandboxed frames) do not fail the entire query. Note: `document.cookie` only exposes
    /// non-`HttpOnly` cookies visible to script.
    pub fn refresh_storage(&self, webview_id: Option<servo::WebViewId>) {
        with_script_channel_for(webview_id, |script_sender, pipeline_id| {
            let Some((reply_tx, reply_rx)) = generic_channel::channel::<EvaluateJSReply>() else {
                return;
            };
            let js = concat!(
                "(()=>{",
                "let l=[],s=[],c='';",
                "try{l=Object.entries(localStorage);}catch(_){}",
                "try{s=Object.entries(sessionStorage);}catch(_){}",
                "try{c=document.cookie||'';}catch(_){}",
                "return JSON.stringify({local:l,session:s,cookies:c});",
                "})()"
            );
            let _ = script_sender.send(DevtoolScriptControlMsg::Eval(
                js.to_string(),
                pipeline_id,
                None,
                false,
                reply_tx,
            ));
            send_worker_task(WorkerTask::StorageEval {
                pipeline_id,
                rx: reply_rx,
            });
        });
    }
}

#[derive(Deserialize)]
struct RawStorageSnapshot {
    #[serde(default)]
    local: Vec<(String, String)>,
    #[serde(default)]
    session: Vec<(String, String)>,
    #[serde(default)]
    cookies: String,
}

pub(crate) fn parse_storage_eval_reply(
    pipeline_id: PipelineId,
    reply: &EvaluateJSReply,
) -> Option<StorageEvent> {
    let devtools_traits::DebuggerValue::StringValue(json) = &reply.value else {
        return None;
    };
    let parsed: RawStorageSnapshot = serde_json::from_str(json).ok()?;
    let to_items = |pairs: Vec<(String, String)>| -> Vec<StorageItem> {
        pairs
            .into_iter()
            .map(|(key, value)| StorageItem { key, value })
            .collect()
    };
    Some(StorageEvent::Snapshot(Arc::new(StorageSnapshotData {
        pipeline_id,
        local_storage: to_items(parsed.local),
        session_storage: to_items(parsed.session),
        cookies: parse_cookie_pairs(&parsed.cookies),
    })))
}
