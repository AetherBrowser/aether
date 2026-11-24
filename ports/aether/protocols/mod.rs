/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use ::servo::protocol_handler::ProtocolRegistry;

use crate::bookmarks::BookmarksPage;
use crate::content_filter::ContentFilterPage;
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
use crate::desktop::bookmarks_bar::BarVisibilitySetting;
use crate::history::HistoryPage;

pub(crate) mod processes;
pub(crate) mod resource;
pub(crate) mod servo;
pub(crate) mod urlinfo;
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
pub(crate) mod view_source;

/// Creates a [`ProtocolRegistry`] with aethershell's custom protocol handlers.
pub(crate) fn protocol_registry(
    history_page: HistoryPage,
    content_filter: ContentFilterPage,
    bookmarks_page: BookmarksPage,
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    bookmarks_bar: BarVisibilitySetting,
) -> ProtocolRegistry {
    let mut registry = ProtocolRegistry::default();
    let _ = registry.register("urlinfo", urlinfo::UrlInfoProtocolHander::default());
    let _ = registry.register(
        "about",
        servo::ServoProtocolHandler::new(
            history_page,
            content_filter,
            bookmarks_page,
            #[cfg(not(any(target_os = "android", target_env = "ohos")))]
            bookmarks_bar,
        ),
    );
    let _ = registry.register("resource", resource::ResourceProtocolHandler::default());
    #[cfg(not(any(target_os = "android", target_env = "ohos")))]
    let _ = registry.register(
        crate::window::VIEW_SOURCE_SCHEME,
        view_source::ViewSourceProtocolHandler::default(),
    );
    registry
}
