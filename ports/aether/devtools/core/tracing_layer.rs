/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! `tracing_subscriber::Layer` forwarding engine tracing events to open DevTools panels.

use super::any_panel_open;
use super::channel::sender;
use crate::devtools::console::{ConsoleEvent, LogEntry, LogLevel};
use crate::devtools::panel::DevToolsEvent;

/// A [`tracing_subscriber::Layer`] that forwards engine tracing events while DevTools is open.
pub struct DevToolsLogLayer;

impl DevToolsLogLayer {
    pub fn new() -> Self {
        Self
    }
}

impl Default for DevToolsLogLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for DevToolsLogLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        use tracing::Level;
        use tracing::field::Visit;

        let meta = event.metadata();
        if !any_panel_open() || meta.target().starts_with("devtools") {
            return;
        }

        struct MessageVisitor {
            message: String,
        }

        impl Visit for MessageVisitor {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.message = format!("{value:?}");
                }
            }

            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                if field.name() == "message" {
                    self.message = value.to_string();
                }
            }
        }

        let mut visitor = MessageVisitor {
            message: String::new(),
        };
        event.record(&mut visitor);

        if visitor.message.is_empty() {
            return;
        }

        let level = match *meta.level() {
            Level::ERROR => LogLevel::Error,
            Level::WARN => LogLevel::Warn,
            Level::INFO => LogLevel::Info,
            Level::DEBUG => LogLevel::Debug,
            Level::TRACE => LogLevel::Trace,
        };

        sender().send(DevToolsEvent::Console(ConsoleEvent::Log {
            pipeline_id: None,
            entry: LogEntry {
                timestamp: crate::devtools::ui::utils::now_timestamp(),
                level,
                target: meta.target().to_string(),
                message: visitor.message,
                stacktrace: None,
            },
        }));
    }
}
