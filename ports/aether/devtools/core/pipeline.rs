/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Per-`WebViewId` ↔ `PipelineId` script-channel routing.
//!
//! Uses a single cohesive [`PipelineRegistry`] lock to avoid lock-ordering bugs
//! and torn reads, tracks both top-level and subframe/worker pipelines for
//! accurate per-tab event attribution, and releases the lock before invoking
//! any IPC send callbacks.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use devtools_traits::DevtoolScriptControlMsg;
use servo::GenericSender;
use servo_base::id::PipelineId;

use super::{any_panel_open, lock_or_recover};

#[derive(Default)]
struct PipelineRegistry {
    /// Maps every known pipeline (top-level, iframe, worker) to its owning `WebViewId`.
    pipeline_to_webview: HashMap<PipelineId, servo::WebViewId>,
    /// Script-thread control channels for top-level pipelines.
    script_channels: HashMap<PipelineId, GenericSender<DevtoolScriptControlMsg>>,
    /// Current top-level `PipelineId` for each open `WebViewId`.
    webview_top_pipeline: HashMap<servo::WebViewId, PipelineId>,
    active_webview: Option<servo::WebViewId>,
    active_pipeline: Option<PipelineId>,
}

static REGISTRY: LazyLock<Mutex<PipelineRegistry>> =
    LazyLock::new(|| Mutex::new(PipelineRegistry::default()));

/// Record ownership of any pipeline (including subframes and workers) so its
/// console/network telemetry is attributed to the right browser tab.
pub(crate) fn register_pipeline_webview(webview_id: servo::WebViewId, pipeline_id: PipelineId) {
    let mut reg = lock_or_recover(&REGISTRY);
    reg.pipeline_to_webview.insert(pipeline_id, webview_id);
}

/// Register the script-thread sender for a top-level [`WebViewId`] (from `NewGlobal`).
pub fn register_script_channel(
    webview_id: servo::WebViewId,
    sender: GenericSender<DevtoolScriptControlMsg>,
    pipeline_id: PipelineId,
    is_about_blank: bool,
) {
    let should_notify = {
        let mut reg = lock_or_recover(&REGISTRY);
        reg.pipeline_to_webview.insert(pipeline_id, webview_id);

        let old_pid = if is_about_blank && reg.webview_top_pipeline.contains_key(&webview_id) {
            None
        } else {
            reg.webview_top_pipeline.insert(webview_id, pipeline_id)
        };
        if let Some(prev) = old_pid &&
            prev != pipeline_id
        {
            reg.script_channels.remove(&prev);
        }
        reg.script_channels.insert(pipeline_id, sender.clone());

        if !is_about_blank &&
            (reg.active_webview.is_none() || reg.active_webview == Some(webview_id))
        {
            reg.active_pipeline = Some(pipeline_id);
        }

        any_panel_open()
    };

    // Send outside the registry lock to prevent lock contention during IPC.
    if should_notify {
        let _ = sender.send(DevtoolScriptControlMsg::WantsLiveNotifications(
            pipeline_id,
            true,
        ));
    }
}

/// Evict all pipeline and channel state associated with a closed [`WebViewId`].
pub fn unregister_webview(webview_id: servo::WebViewId) {
    let mut reg = lock_or_recover(&REGISTRY);
    reg.webview_top_pipeline.remove(&webview_id);

    let mut removed_pids = Vec::new();
    reg.pipeline_to_webview.retain(|&pid, &mut wv| {
        if wv == webview_id {
            removed_pids.push(pid);
            false
        } else {
            true
        }
    });
    for pid in removed_pids {
        reg.script_channels.remove(&pid);
    }

    if reg.active_webview == Some(webview_id) {
        reg.active_webview = None;
        reg.active_pipeline = None;
    }
}

/// Update the active pipeline (called on `Navigate` → `Stop`).
/// Only updates `active_pipeline` if the pipeline belongs to the currently active `WebViewId`.
pub fn set_active_pipeline(pipeline_id: PipelineId) {
    let mut reg = lock_or_recover(&REGISTRY);
    if !reg.script_channels.contains_key(&pipeline_id) {
        return;
    }
    let owner = reg.pipeline_to_webview.get(&pipeline_id).copied();
    if reg.active_webview.is_none() || reg.active_webview == owner {
        reg.active_pipeline = Some(pipeline_id);
        if let Some(wv) = owner {
            reg.webview_top_pipeline.insert(wv, pipeline_id);
        }
    }
}

/// Set the active [`WebViewId`] (called when the user switches browser tabs).
pub fn set_active_webview(webview_id: Option<servo::WebViewId>) {
    let mut reg = lock_or_recover(&REGISTRY);
    if reg.active_webview == webview_id {
        return;
    }
    reg.active_webview = webview_id;
    reg.active_pipeline = webview_id.and_then(|wv| reg.webview_top_pipeline.get(&wv).copied());
}

/// Returns `true` if `pipeline_id` belongs to `target_webview` (or if either side is unspecified).
pub(crate) fn pipeline_belongs_to_webview(
    pipeline_id: Option<PipelineId>,
    target_webview: Option<servo::WebViewId>,
) -> bool {
    let (Some(pid), Some(target_wv)) = (pipeline_id, target_webview) else {
        return true;
    };
    let reg = lock_or_recover(&REGISTRY);
    match reg.pipeline_to_webview.get(&pid) {
        Some(&owner_wv) => owner_wv == target_wv,
        // Unknown pipeline (e.g. arrived before `NewGlobal`): only accept if it matches
        // the target webview's top pipeline or the webview has no registered pipeline yet.
        None => reg
            .webview_top_pipeline
            .get(&target_wv)
            .is_none_or(|&active_pid| active_pid == pid),
    }
}

/// Run `f` with the script channel for a specific `WebViewId` (or the active one if `None`).
///
/// The registry lock is released *before* invoking `f` so IPC sends never hold the mutex.
pub(crate) fn with_script_channel_for<R>(
    webview_id: Option<servo::WebViewId>,
    f: impl FnOnce(&GenericSender<DevtoolScriptControlMsg>, PipelineId) -> R,
) -> Option<R> {
    let (sender, pid) = {
        let reg = lock_or_recover(&REGISTRY);
        let pid = match webview_id {
            Some(wv) => reg.webview_top_pipeline.get(&wv).copied()?,
            None => reg.active_pipeline?,
        };
        let sender = reg.script_channels.get(&pid)?.clone();
        (sender, pid)
    };
    Some(f(&sender, pid))
}

/// Toggle `WantsLiveNotifications` across all registered script pipelines.
pub(crate) fn set_live_notifications_all(enabled: bool) {
    let channels: Vec<(PipelineId, GenericSender<DevtoolScriptControlMsg>)> = {
        let reg = lock_or_recover(&REGISTRY);
        reg.script_channels
            .iter()
            .map(|(&pid, sender)| (pid, sender.clone()))
            .collect()
    };
    let mut dead_pids = Vec::new();
    for (pid, sender) in channels {
        if sender
            .send(DevtoolScriptControlMsg::WantsLiveNotifications(
                pid, enabled,
            ))
            .is_err()
        {
            dead_pids.push(pid);
        }
    }
    if !dead_pids.is_empty() {
        let mut reg = lock_or_recover(&REGISTRY);
        for dead in dead_pids {
            reg.script_channels.remove(&dead);
            reg.pipeline_to_webview.remove(&dead);
            reg.webview_top_pipeline.retain(|_, &mut pid| pid != dead);
            if reg.active_pipeline == Some(dead) {
                reg.active_pipeline = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use servo_base::id::{BrowsingContextId, Index, PipelineNamespaceId};

    use super::*;

    fn test_pid(n: u32) -> PipelineId {
        PipelineId {
            namespace_id: PipelineNamespaceId(99),
            index: Index::new(n).unwrap(),
        }
    }

    fn test_wv(n: u32) -> servo::WebViewId {
        servo::WebViewId::mock_for_testing(BrowsingContextId {
            namespace_id: PipelineNamespaceId(99),
            index: Index::new(n).unwrap(),
        })
    }

    #[test]
    fn subframe_pipeline_is_attributed_to_parent_webview() {
        let wv1 = test_wv(100);
        let wv2 = test_wv(200);
        let iframe_pid = test_pid(101);
        register_pipeline_webview(wv1, iframe_pid);

        assert!(pipeline_belongs_to_webview(Some(iframe_pid), Some(wv1)));
        assert!(!pipeline_belongs_to_webview(Some(iframe_pid), Some(wv2)));

        unregister_webview(wv1);
        // After unregistering wv1, iframe_pid is evicted from pipeline_to_webview.
        assert!(
            !lock_or_recover(&REGISTRY)
                .pipeline_to_webview
                .contains_key(&iframe_pid)
        );
    }
}
