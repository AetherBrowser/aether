/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Contains files specific to the servoshell app for Desktop systems.

mod accelerated_gl_media;
pub(crate) mod app;
pub(crate) mod bookmarks_bar;
pub(crate) mod cli;
pub(crate) mod dialog;
pub(crate) mod event_loop;
mod find_bar;
#[cfg(feature = "gamepad")]
pub(crate) mod gamepad;
pub mod geometry;
mod gui;
pub(crate) mod headed_window;
mod headless_window;
mod icons;
mod keyutils;
mod menu;
pub(crate) mod shortcuts;
mod tracing;
mod webview_widget;
#[cfg(feature = "webxr")]
mod webxr;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod window_frame;
