/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Engine hook dispatching [`devtools_traits::DevtoolsControlMsg`] to DevTools feature modules.

use devtools_traits::{DevtoolsControlMsg, NavigationState, ScriptToDevtoolsControlMsg};

use super::channel::sender;
use super::pipeline::{register_pipeline_webview, register_script_channel, set_active_pipeline};
use super::{any_panel_open, epoch_ms_to_hms};
use crate::devtools::console::{ConsoleEvent, LogEntry, LogLevel};
use crate::devtools::inspector::InspectorEvent;
use crate::devtools::panel::DevToolsEvent;

/// Install the global hook that intercepts `DevtoolsControlMsg` from the
/// devtools server thread and forwards telemetry to active DevTools panels.
///
/// Call this once during desktop embedder startup (before `Servo::new`).
pub fn install_engine_hook() {
    devtools_traits::set_event_hook(|msg: &DevtoolsControlMsg| {
        let s = sender();
        match msg {
            // Always track pipeline lifecycle so opening DevTools later works immediately
            // and iframe/worker telemetry is attributed to its owning tab.
            DevtoolsControlMsg::FromScript(ScriptToDevtoolsControlMsg::NewGlobal(
                ids,
                script_sender,
                page_info,
            )) => {
                let (_browsing_context_id, pipeline_id, worker_id, webview_id) = ids;
                if worker_id.is_none() && page_info.is_top_level_global {
                    let is_about_blank = page_info.url.as_str().starts_with("about:blank");
                    register_script_channel(
                        *webview_id,
                        script_sender.clone(),
                        *pipeline_id,
                        is_about_blank,
                    );
                } else {
                    register_pipeline_webview(*webview_id, *pipeline_id);
                }
            },
            DevtoolsControlMsg::FromScript(ScriptToDevtoolsControlMsg::Navigate(
                _bc_id,
                NavigationState::Stop(pipeline_id, _page_info),
            )) => {
                set_active_pipeline(*pipeline_id);
            },
            DevtoolsControlMsg::FromScript(ScriptToDevtoolsControlMsg::TitleChanged(
                pipeline_id,
                title,
            )) => {
                s.send(DevToolsEvent::TitleChanged {
                    pipeline_id: Some(*pipeline_id),
                    title: title.clone(),
                });
            },
            // Only capture telemetry when at least one DevTools panel is open.
            _ if !any_panel_open() => {},
            DevtoolsControlMsg::FromScript(ScriptToDevtoolsControlMsg::ConsoleAPI(
                pipeline_id,
                console_msg,
                _worker_id,
            )) => {
                let fields = &console_msg.fields;
                let args: Vec<String> = console_msg
                    .arguments
                    .iter()
                    .map(crate::devtools::ui::utils::format_debugger_value)
                    .collect();
                let timestamp = if fields.time_stamp > 0 {
                    epoch_ms_to_hms(fields.time_stamp)
                } else {
                    crate::devtools::ui::utils::now_timestamp()
                };
                s.send(DevToolsEvent::Console(ConsoleEvent::Log {
                    pipeline_id: Some(*pipeline_id),
                    entry: LogEntry {
                        timestamp,
                        level: fields.level.clone().into(),
                        target: format!(
                            "{}:{}:{}",
                            fields.filename, fields.line_number, fields.column_number
                        ),
                        message: args.join(" "),
                        stacktrace: console_msg.stacktrace.as_ref().map(|st| {
                            st.iter()
                                .map(|f| {
                                    format!(
                                        "{} ({}:{}:{})",
                                        f.function_name, f.filename, f.line_number, f.column_number
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("\n")
                        }),
                    },
                }));
            },
            DevtoolsControlMsg::FromScript(ScriptToDevtoolsControlMsg::ClearConsole(
                pipeline_id,
                _worker_id,
            )) => {
                s.send(DevToolsEvent::Console(ConsoleEvent::Clear {
                    pipeline_id: Some(*pipeline_id),
                }));
            },
            DevtoolsControlMsg::FromScript(ScriptToDevtoolsControlMsg::DomMutation(
                pipeline_id,
                mutation,
            )) => {
                let devtools_traits::DomMutation::AttributeModified {
                    node,
                    attribute_name,
                    new_value,
                } = mutation;
                s.send(DevToolsEvent::Inspector(
                    InspectorEvent::DomAttributeModified {
                        pipeline_id: *pipeline_id,
                        node_id: node.clone(),
                        attribute_name: attribute_name.clone(),
                        new_value: new_value.clone(),
                    },
                ));
            },
            DevtoolsControlMsg::FromScript(ScriptToDevtoolsControlMsg::ReportPageError(
                pipeline_id,
                page_error,
            )) => {
                s.send(DevToolsEvent::Console(ConsoleEvent::Log {
                    pipeline_id: Some(*pipeline_id),
                    entry: LogEntry {
                        timestamp: crate::devtools::ui::utils::now_timestamp(),
                        level: LogLevel::Error,
                        target: format!(
                            "{}:{}:{}",
                            page_error.source_name,
                            page_error.line_number,
                            page_error.column_number
                        ),
                        message: page_error.error_message.clone(),
                        stacktrace: None,
                    },
                }));
            },
            DevtoolsControlMsg::FromScript(ScriptToDevtoolsControlMsg::ReportCSSError(
                pipeline_id,
                css_error,
            )) => {
                s.send(DevToolsEvent::Console(ConsoleEvent::Log {
                    pipeline_id: Some(*pipeline_id),
                    entry: LogEntry {
                        timestamp: crate::devtools::ui::utils::now_timestamp(),
                        level: LogLevel::Warn,
                        target: format!(
                            "{}:{}:{}",
                            css_error.filename, css_error.line, css_error.column
                        ),
                        message: css_error.msg.clone(),
                        stacktrace: None,
                    },
                }));
            },
            _ => {},
        }
    });
}
