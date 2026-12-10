/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Console tab state, events, and JS REPL evaluation.

pub(crate) mod ui;

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use devtools_traits::{DevtoolScriptControlMsg, EvaluateJSReply};
use egui::Color32;
use servo_base::generic_channel;
use servo_base::id::PipelineId;

use crate::devtools::core::pipeline::{pipeline_belongs_to_webview, with_script_channel_for};
use crate::devtools::core::worker::{WorkerTask, send_worker_task};

pub(crate) const MAX_LOG_ENTRIES: usize = 2000;

/// Severity of a console / log entry.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    pub fn color(self) -> Color32 {
        match self {
            LogLevel::Error => Color32::from_rgb(0xF4, 0x43, 0x36),
            LogLevel::Warn => Color32::from_rgb(0xFF, 0x98, 0x00),
            LogLevel::Info => Color32::from_rgb(0x21, 0x96, 0xF3),
            LogLevel::Debug => Color32::from_rgb(0x9E, 0x9E, 0x9E),
            LogLevel::Trace => Color32::from_rgb(0x75, 0x75, 0x75),
        }
    }
}

impl From<devtools_traits::ConsoleLogLevel> for LogLevel {
    fn from(level: devtools_traits::ConsoleLogLevel) -> Self {
        match level {
            devtools_traits::ConsoleLogLevel::Error => LogLevel::Error,
            devtools_traits::ConsoleLogLevel::Warn => LogLevel::Warn,
            devtools_traits::ConsoleLogLevel::Log |
            devtools_traits::ConsoleLogLevel::Info |
            devtools_traits::ConsoleLogLevel::Dir => LogLevel::Info,
            devtools_traits::ConsoleLogLevel::Debug => LogLevel::Debug,
            devtools_traits::ConsoleLogLevel::Trace => LogLevel::Trace,
        }
    }
}

/// One line in the Console tab.
#[derive(Clone, Debug)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: LogLevel,
    pub target: String,
    pub message: String,
    pub stacktrace: Option<String>,
}

/// Events owned by the Console feature.
#[derive(Clone)]
pub enum ConsoleEvent {
    Log {
        pipeline_id: Option<PipelineId>,
        entry: LogEntry,
    },
    Clear {
        pipeline_id: Option<PipelineId>,
    },
    JsEvalResult {
        pipeline_id: PipelineId,
        reply: Arc<EvaluateJSReply>,
    },
}

/// State owned by the Console tab.
pub struct ConsoleState {
    pub logs: VecDeque<LogEntry>,
    pub filter_level: Option<LogLevel>,
    pub search: String,
    pub auto_scroll: bool,
    pub js_input: String,
    pub expanded_logs: HashSet<usize>,
}

impl Default for ConsoleState {
    fn default() -> Self {
        Self {
            logs: VecDeque::new(),
            filter_level: None,
            search: String::new(),
            auto_scroll: true,
            js_input: String::new(),
            expanded_logs: HashSet::new(),
        }
    }
}

impl ConsoleState {
    /// Push a log entry while capping `logs` at `MAX_LOG_ENTRIES` and keeping
    /// `expanded_logs` indices aligned when old entries are evicted.
    pub fn push_log(&mut self, entry: LogEntry) {
        self.logs.push_back(entry);
        while self.logs.len() > MAX_LOG_ENTRIES {
            self.logs.pop_front();
            if !self.expanded_logs.is_empty() {
                self.expanded_logs = self
                    .expanded_logs
                    .drain()
                    .filter_map(|i| i.checked_sub(1))
                    .collect();
            }
        }
    }

    pub fn clear(&mut self) {
        self.logs.clear();
        self.expanded_logs.clear();
    }

    pub(crate) fn apply_event(
        &mut self,
        event: ConsoleEvent,
        active_webview: Option<servo::WebViewId>,
    ) {
        match event {
            ConsoleEvent::Log { pipeline_id, entry } => {
                if pipeline_belongs_to_webview(pipeline_id, active_webview) {
                    self.push_log(entry);
                }
            },
            ConsoleEvent::Clear { pipeline_id } => {
                if pipeline_belongs_to_webview(pipeline_id, active_webview) {
                    self.clear();
                }
            },
            ConsoleEvent::JsEvalResult { pipeline_id, reply } => {
                if !pipeline_belongs_to_webview(Some(pipeline_id), active_webview) {
                    return;
                }
                let rendered = if reply.has_exception {
                    format!(
                        "❌ {}",
                        reply
                            .exception_message
                            .as_deref()
                            .unwrap_or("unknown error")
                    )
                } else {
                    crate::devtools::ui::utils::format_debugger_value(&reply.value)
                };
                self.push_log(LogEntry {
                    timestamp: crate::devtools::ui::utils::now_timestamp(),
                    level: if reply.has_exception {
                        LogLevel::Error
                    } else {
                        LogLevel::Info
                    },
                    target: "console".into(),
                    message: format!("⟵ {rendered}"),
                    stacktrace: reply.exception_message.clone(),
                });
            },
        }
    }

    /// Evaluate JS via the script thread (`DevtoolScriptControlMsg::Eval`).
    pub fn evaluate_js(&mut self, webview_id: Option<servo::WebViewId>, code: &str) {
        self.push_log(LogEntry {
            timestamp: crate::devtools::ui::utils::now_timestamp(),
            level: LogLevel::Info,
            target: "console".into(),
            message: format!("❯ {code}"),
            stacktrace: None,
        });

        let code_owned = code.to_string();
        with_script_channel_for(webview_id, move |script_sender, pipeline_id| {
            let Some((reply_tx, reply_rx)) = generic_channel::channel::<EvaluateJSReply>() else {
                return;
            };
            let _ = script_sender.send(DevtoolScriptControlMsg::Eval(
                code_owned,
                pipeline_id,
                None,
                false,
                reply_tx,
            ));
            send_worker_task(WorkerTask::Eval {
                pipeline_id,
                rx: reply_rx,
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_eviction_shifts_expanded_indices() {
        let mut state = ConsoleState::default();
        for i in 0..MAX_LOG_ENTRIES {
            state.push_log(LogEntry {
                timestamp: String::new(),
                level: LogLevel::Info,
                target: String::new(),
                message: format!("msg {i}"),
                stacktrace: None,
            });
        }
        state.expanded_logs.insert(0);
        state.expanded_logs.insert(5);

        state.push_log(LogEntry {
            timestamp: String::new(),
            level: LogLevel::Info,
            target: String::new(),
            message: "overflow".into(),
            stacktrace: None,
        });
        assert_eq!(state.logs.len(), MAX_LOG_ENTRIES);
        assert!(!state.expanded_logs.contains(&0));
        assert!(state.expanded_logs.contains(&4));
    }
}
