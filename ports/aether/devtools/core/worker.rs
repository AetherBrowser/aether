/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Bounded async worker thread for script-thread IPC queries.
//!
//! Uses bounded receive timeouts (`try_recv_timeout`) so a hung JavaScript page
//! in one tab cannot permanently freeze DevTools for all other healthy tabs.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use devtools_traits::EvaluateJSReply;
use servo_base::generic_channel::GenericReceiver;
use servo_base::id::PipelineId;

use super::channel::sender;
use crate::devtools::console::ConsoleEvent;
use crate::devtools::panel::DevToolsEvent;
use crate::devtools::storage::parse_storage_eval_reply;

/// Maximum time budget for a single script-thread query.
pub(crate) const WORKER_RECV_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum queued tasks in the worker channel.
const MAX_WORKER_TASKS: usize = 256;

pub(crate) enum WorkerTask {
    Eval {
        pipeline_id: PipelineId,
        rx: GenericReceiver<EvaluateJSReply>,
    },
    StorageEval {
        pipeline_id: PipelineId,
        rx: GenericReceiver<EvaluateJSReply>,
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
                        WorkerTask::Eval { pipeline_id, rx } => {
                            if let Ok(reply) = rx.try_recv_timeout(WORKER_RECV_TIMEOUT) {
                                s.send(DevToolsEvent::Console(ConsoleEvent::JsEvalResult {
                                    pipeline_id,
                                    reply: Arc::new(reply),
                                }));
                            }
                        },
                        WorkerTask::StorageEval { pipeline_id, rx } => {
                            if let Ok(reply) = rx.try_recv_timeout(WORKER_RECV_TIMEOUT) &&
                                let Some(ev) = parse_storage_eval_reply(pipeline_id, &reply)
                            {
                                s.send(DevToolsEvent::Storage(ev));
                            }
                        },
                    }
                }
            });
        tx
    });
    tx.try_send(task).is_ok()
}
