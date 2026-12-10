/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Bounded async worker thread for script-thread IPC queries.
//!
//! Uses bounded receive timeouts (`try_recv_timeout`) so a hung JavaScript page
//! in one tab cannot permanently freeze DevTools for all other healthy tabs.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use devtools_traits::{ComputedNodeLayout, DevtoolScriptControlMsg, EvaluateJSReply, NodeInfo};
use servo::GenericSender;
use servo_base::generic_channel::GenericReceiver;
use servo_base::id::PipelineId;

use super::channel::sender;
use crate::devtools::console::ConsoleEvent;
use crate::devtools::inspector::InspectorEvent;
use crate::devtools::inspector::css::fetch_node_styles;
use crate::devtools::panel::DevToolsEvent;

/// Maximum time budget for a single script-thread query (or batched style fetch).
pub(crate) const WORKER_RECV_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum queued tasks in the worker channel.
const MAX_WORKER_TASKS: usize = 256;

pub(crate) enum WorkerTask {
    RootNode {
        pipeline_id: PipelineId,
        rx: GenericReceiver<Option<NodeInfo>>,
    },
    Children {
        pipeline_id: PipelineId,
        parent_id: String,
        rx: GenericReceiver<Option<Vec<NodeInfo>>>,
    },
    Layout {
        pipeline_id: PipelineId,
        node_id: String,
        rx: GenericReceiver<Option<(ComputedNodeLayout, devtools_traits::AutoMargins)>>,
    },
    Eval {
        pipeline_id: PipelineId,
        rx: GenericReceiver<EvaluateJSReply>,
    },
    NodeStyles {
        node_id: String,
        script_sender: GenericSender<DevtoolScriptControlMsg>,
        pipeline_id: PipelineId,
        gen_counter: Arc<AtomicU64>,
        request_gen: u64,
    },
}

static WORKER: OnceLock<crossbeam_channel::Sender<WorkerTask>> = OnceLock::new();

/// Enqueue a task on the DevTools worker thread. Returns `false` if the bounded
/// queue is saturated and the task could not be enqueued.
pub(crate) fn send_worker_task(task: WorkerTask) -> bool {
    let tx = WORKER.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::bounded(MAX_WORKER_TASKS);
        let _ = std::thread::Builder::new()
            .name("DevToolsWorker".into())
            .spawn(move || {
                let s = sender();
                while let Ok(task) = rx.recv() {
                    match task {
                        WorkerTask::RootNode { pipeline_id, rx } => {
                            if let Ok(Some(node)) = rx.try_recv_timeout(WORKER_RECV_TIMEOUT) {
                                s.send(DevToolsEvent::Inspector(InspectorEvent::DomRoot {
                                    pipeline_id,
                                    node: Arc::new(node),
                                }));
                            }
                        },
                        WorkerTask::Children {
                            pipeline_id,
                            parent_id,
                            rx,
                        } => {
                            if let Ok(Some(children)) = rx.try_recv_timeout(WORKER_RECV_TIMEOUT) {
                                s.send(DevToolsEvent::Inspector(InspectorEvent::DomChildren {
                                    pipeline_id,
                                    parent_id,
                                    children: Arc::new(children),
                                }));
                            } else {
                                s.send(DevToolsEvent::Inspector(
                                    InspectorEvent::DomChildrenFailed {
                                        pipeline_id,
                                        parent_id,
                                    },
                                ));
                            }
                        },
                        WorkerTask::Layout {
                            pipeline_id,
                            node_id,
                            rx,
                        } => {
                            if let Ok(Some((layout, auto_margins))) =
                                rx.try_recv_timeout(WORKER_RECV_TIMEOUT)
                            {
                                let auto = (
                                    auto_margins.top,
                                    auto_margins.right,
                                    auto_margins.bottom,
                                    auto_margins.left,
                                );
                                s.send(DevToolsEvent::Inspector(InspectorEvent::DomLayout {
                                    pipeline_id,
                                    node_id,
                                    layout: Arc::new(layout),
                                    auto_margins: Some(auto),
                                }));
                            }
                        },
                        WorkerTask::Eval { pipeline_id, rx } => {
                            if let Ok(reply) = rx.try_recv_timeout(WORKER_RECV_TIMEOUT) {
                                s.send(DevToolsEvent::Console(ConsoleEvent::JsEvalResult {
                                    pipeline_id,
                                    reply: Arc::new(reply),
                                }));
                            }
                        },
                        WorkerTask::NodeStyles {
                            node_id,
                            script_sender,
                            pipeline_id,
                            gen_counter,
                            request_gen,
                        } => {
                            if request_gen != gen_counter.load(Ordering::Relaxed) {
                                continue;
                            }
                            if let Some(data) = fetch_node_styles(
                                &script_sender,
                                pipeline_id,
                                &node_id,
                                &gen_counter,
                                request_gen,
                            ) {
                                s.send(DevToolsEvent::Inspector(
                                    InspectorEvent::NodeStylesLoaded {
                                        pipeline_id,
                                        node_id,
                                        data: Arc::new(data),
                                    },
                                ));
                            }
                        },
                    }
                }
            });
        tx
    });
    tx.try_send(task).is_ok()
}
