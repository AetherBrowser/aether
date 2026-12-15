/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::collections::{HashMap, HashSet};

use aether_places::{BookmarkEdit, BookmarkNode, BookmarksEditor, without_credentials};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use image::codecs::png::PngEncoder;
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, ImageEncoder, RgbaImage};
use pixels::unmultiply_inplace;
use serde_json::{Value, json};
use servo::{Image, PixelFormat};
use url::Url;

/// The largest side of a saved page icon, in pixels.
const ICON_SIZE: u32 = 32;

const INVALID_REQUEST: &str = "This request is not valid.";

/// A bookmark change sent to the database and not yet covered by a saved read.
struct PendingToggle {
    revision: u64,
    url: Url,
    added: bool,
}

/// In-memory copy of the bookmarks of the places database, which the interface reads every frame.
pub(crate) struct Bookmarks {
    urls: HashSet<Url>,
    pending: Vec<PendingToggle>,
    next_revision: u64,
}

impl Bookmarks {
    pub(crate) fn new(urls: &[Url]) -> Self {
        Self {
            urls: urls.iter().cloned().collect(),
            pending: Vec::new(),
            next_revision: 1,
        }
    }

    pub(crate) fn contains(&self, url: &Url) -> bool {
        self.urls.contains(&without_credentials(url))
    }

    /// Adds `url` when it is absent and removes it otherwise.
    ///
    /// Returns whether it was added, and the revision of this change.
    #[cfg_attr(target_env = "ohos", expect(dead_code))]
    pub(crate) fn toggle(&mut self, url: &Url) -> (bool, u64) {
        let url = without_credentials(url);
        let added = !self.urls.remove(&url);
        if added {
            self.urls.insert(url.clone());
        }
        let revision = self.next_revision;
        self.next_revision += 1;
        self.pending.push(PendingToggle {
            revision,
            url,
            added,
        });
        (added, revision)
    }

    /// Replaces these bookmarks with the saved `urls`, then reapplies every local change newer
    /// than `revision`.
    #[cfg_attr(target_env = "ohos", expect(dead_code))]
    pub(crate) fn reconcile(&mut self, urls: &[Url], revision: u64) {
        self.pending.retain(|toggle| toggle.revision > revision);
        self.urls = urls.iter().cloned().collect();
        for toggle in &self.pending {
            if toggle.added {
                self.urls.insert(toggle.url.clone());
            } else {
                self.urls.remove(&toggle.url);
            }
        }
    }
}

pub(crate) fn can_bookmark(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "file")
}

/// Encodes a page icon as a PNG of at most [`ICON_SIZE`] pixels.
pub(crate) fn icon_png(icon: &Image) -> Option<Vec<u8>> {
    encode_icon(
        icon.width,
        icon.height,
        rgba_pixels(icon.format, icon.data()),
    )
}

fn rgba_pixels(format: PixelFormat, data: &[u8]) -> Vec<u8> {
    match format {
        PixelFormat::K8 => data.iter().flat_map(|&k| [k, k, k, 255]).collect(),
        PixelFormat::KA8 => data
            .as_chunks()
            .0
            .iter()
            .flat_map(|&[k, a]| [k, k, k, a])
            .collect(),
        PixelFormat::RGB8 => data
            .as_chunks()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        PixelFormat::RGBA8 => data.to_vec(),
        PixelFormat::BGRA8 => data
            .as_chunks()
            .0
            .iter()
            .flat_map(|&[b, g, r, a]| [r, g, b, a])
            .collect(),
    }
}

fn encode_icon(width: u32, height: u32, rgba: Vec<u8>) -> Option<Vec<u8>> {
    let mut image = RgbaImage::from_raw(width, height, rgba)?;
    if width > ICON_SIZE || height > ICON_SIZE {
        let scale = f64::from(ICON_SIZE) / f64::from(width.max(height));
        let scaled = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
        image = imageops::resize(&image, scaled(width), scaled(height), FilterType::Triangle);
    }
    // Servo premultiplies the colors by the alpha, a PNG does not.
    unmultiply_inplace::<false>(&mut image);
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgba8,
        )
        .ok()?;
    Some(png)
}

pub(crate) struct BookmarksPage {
    editor: BookmarksEditor,
    can_open_tabs: bool,
}

impl BookmarksPage {
    pub(crate) fn new(editor: BookmarksEditor, can_open_tabs: bool) -> Self {
        Self {
            editor,
            can_open_tabs,
        }
    }

    /// Answers `about:bookmarks-data`, after applying the change described by `query`, if any.
    pub(crate) fn handle_request(
        &self,
        query: Option<&str>,
    ) -> impl Future<Output = String> + Send + 'static {
        let reply = parse_edit(query.unwrap_or_default()).map(|edit| match edit {
            Some(edit) => self.editor.edit(edit),
            None => self.editor.read(),
        });
        let can_open_tabs = self.can_open_tabs;
        async move {
            let tree = match reply {
                Ok(reply) => reply.await,
                Err(error) => Err(error),
            };
            match tree {
                Ok(tree) => {
                    let tree: Vec<_> = tree.iter().map(node_json).collect();
                    json!({ "tree": tree, "canOpenTabs": can_open_tabs }).to_string()
                },
                Err(error) => json!({ "error": error }).to_string(),
            }
        }
    }
}

fn parse_edit(query: &str) -> Result<Option<BookmarkEdit>, String> {
    let parameters: HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes()).collect();
    let Some(action) = parameters.get("action") else {
        return Ok(None);
    };
    let text = |name: &str| {
        parameters
            .get(name)
            .map_or_else(String::new, |v| v.to_string())
    };
    let id = || required_number(parameters.get("id").map(|value| value.as_ref()));
    let parent = || optional_number(parameters.get("parent").map(|value| value.as_ref()));
    let edit = match action.as_ref() {
        "create-folder" => BookmarkEdit::CreateFolder {
            parent: parent()?,
            title: text("title"),
        },
        "update" => BookmarkEdit::Update {
            id: id()?,
            title: text("title"),
            url: parameters
                .get("url")
                .map(|address| parse_address(address))
                .transpose()?,
        },
        "move" => BookmarkEdit::Move {
            id: id()?,
            parent: parent()?,
            index: match parameters.get("index") {
                Some(index) => index.parse().map_err(|_| INVALID_REQUEST.to_owned())?,
                None => usize::MAX,
            },
        },
        "delete" => BookmarkEdit::Delete { id: id()? },
        _ => return Err(INVALID_REQUEST.to_owned()),
    };
    Ok(Some(edit))
}

fn required_number(value: Option<&str>) -> Result<i64, String> {
    value
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| INVALID_REQUEST.to_owned())
}

/// An empty value is the root of the tree.
fn optional_number(value: Option<&str>) -> Result<Option<i64>, String> {
    match value {
        None | Some("") => Ok(None),
        value => required_number(value).map(Some),
    }
}

fn parse_address(address: &str) -> Result<Url, String> {
    Url::parse(address.trim())
        .ok()
        .filter(can_bookmark)
        .ok_or_else(|| "Enter a complete address, such as https://example.com/.".to_owned())
}

fn node_json(node: &BookmarkNode) -> Value {
    let icon = node
        .icon
        .as_ref()
        .map(|png| format!("data:image/png;base64,{}", BASE64_STANDARD.encode(png)));
    let children: Vec<_> = node.children.iter().map(node_json).collect();
    json!({
        "id": node.id,
        "title": node.title,
        "url": node.url.as_ref().map(Url::as_str),
        "icon": icon,
        "children": children,
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use aether_places::PlacesService;
    use futures::executor::block_on;
    use serde_json::{Value, json};
    use servo::PixelFormat;
    use url::Url;

    use super::{Bookmarks, BookmarksPage, can_bookmark, encode_icon, rgba_pixels};

    fn url(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    fn bookmarks_page(service: &PlacesService) -> BookmarksPage {
        BookmarksPage::new(service.bookmarks_editor(), true)
    }

    fn places() -> PlacesService {
        PlacesService::open_in_memory(Duration::MAX, || {})
    }

    fn response(page: &BookmarksPage, query: &str) -> Value {
        serde_json::from_str(&block_on(page.handle_request(Some(query)))).unwrap()
    }

    fn add_page(service: &PlacesService) {
        let url = url("https://servo.org/");
        service.add_bookmark(url.clone(), Some("Servo".to_owned()), UNIX_EPOCH, 1);
        service.set_bookmark_icon(url, vec![1, 2, 3]);
    }

    #[test]
    fn toggling_a_page_adds_it_then_removes_it() {
        let mut bookmarks = Bookmarks::new(&[]);
        let page = url("https://servo.org/");
        assert!(!bookmarks.contains(&page));

        assert!(bookmarks.toggle(&page).0);
        assert!(bookmarks.contains(&page));

        assert!(!bookmarks.toggle(&page).0);
        assert!(!bookmarks.contains(&page));
    }

    #[test]
    fn saved_bookmarks_are_restored() {
        let page = url("https://servo.org/");

        let mut bookmarks = Bookmarks::new(std::slice::from_ref(&page));

        assert!(bookmarks.contains(&page));
        assert!(!bookmarks.toggle(&page).0);
    }

    #[test]
    fn a_bookmark_only_marks_its_exact_url() {
        let mut bookmarks = Bookmarks::new(&[]);
        bookmarks.toggle(&url("https://servo.org/blog"));

        for other in [
            "https://servo.org/",
            "https://servo.org/blog#latest",
            "https://servo.org/blog?page=2",
            "http://servo.org/blog",
        ] {
            assert!(!bookmarks.contains(&url(other)), "{other}");
        }
    }

    #[test]
    fn credentials_do_not_change_the_bookmarked_page() {
        let mut bookmarks = Bookmarks::new(&[]);

        bookmarks.toggle(&url("https://user:secret@example.com/page"));

        assert!(bookmarks.contains(&url("https://example.com/page")));
        assert!(bookmarks.contains(&url("https://other@example.com/page")));
    }

    #[test]
    fn only_web_pages_and_local_files_can_be_bookmarked() {
        for (page, allowed) in [
            ("https://servo.org/", true),
            ("http://example.com/page#section", true),
            ("file:///home/user/page.html", true),
            ("about:newtab", false),
            ("about:blank", false),
            ("about:history", false),
            ("data:text/html,hello", false),
            ("blob:https://servo.org/0c1d2e3f", false),
        ] {
            assert_eq!(can_bookmark(&url(page)), allowed, "{page}");
        }
    }

    #[test]
    fn a_saved_read_keeps_a_bookmark_changed_after_it() {
        let mut bookmarks = Bookmarks::new(&[]);
        let rolled_back = url("https://servo.org/");
        let added_later = url("https://example.com/");
        let (added, failed_revision) = bookmarks.toggle(&rolled_back);
        assert!(added);
        let (added, _) = bookmarks.toggle(&added_later);
        assert!(added);

        // The failed attempt included only the first change, so the database does not have it.
        bookmarks.reconcile(&[], failed_revision);

        assert!(!bookmarks.contains(&rolled_back));
        assert!(bookmarks.contains(&added_later));
    }

    #[test]
    fn a_failed_removal_comes_back_when_nothing_changed_afterwards() {
        let page = url("https://servo.org/");
        let mut bookmarks = Bookmarks::new(std::slice::from_ref(&page));
        let (added, revision) = bookmarks.toggle(&page);
        assert!(!added);

        bookmarks.reconcile(std::slice::from_ref(&page), revision);

        assert!(bookmarks.contains(&page));
    }

    #[test]
    fn every_pixel_format_becomes_rgba() {
        for (format, data, rgba) in [
            (PixelFormat::K8, vec![9], [9, 9, 9, 255]),
            (PixelFormat::KA8, vec![9, 7], [9, 9, 9, 7]),
            (PixelFormat::RGB8, vec![1, 2, 3], [1, 2, 3, 255]),
            (PixelFormat::RGBA8, vec![1, 2, 3, 4], [1, 2, 3, 4]),
            (PixelFormat::BGRA8, vec![3, 2, 1, 4], [1, 2, 3, 4]),
        ] {
            assert_eq!(rgba_pixels(format, &data), rgba, "{format:?}");
        }
    }

    fn encoded_size(width: u32, height: u32) -> (u32, u32) {
        let rgba = vec![200; (width * height * 4) as usize];
        let png = encode_icon(width, height, rgba).unwrap();
        let image = image::load_from_memory(&png).unwrap();
        (image.width(), image.height())
    }

    #[test]
    fn large_icons_are_reduced_and_small_ones_kept() {
        assert_eq!(encoded_size(256, 256), (32, 32));
        assert_eq!(encoded_size(32, 32), (32, 32));
        assert_eq!(encoded_size(16, 16), (16, 16));
    }

    #[test]
    fn reduced_icons_keep_their_proportions() {
        assert_eq!(encoded_size(64, 32), (32, 16));
        assert_eq!(encoded_size(40, 400), (3, 32));
    }

    #[test]
    fn semitransparent_colors_are_saved_without_the_alpha() {
        let png = encode_icon(1, 1, vec![128, 0, 0, 128]).unwrap();
        let image = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(image.as_raw(), &[255, 0, 0, 128]);
    }

    #[test]
    fn pixels_that_do_not_match_the_size_are_refused() {
        assert_eq!(encode_icon(16, 16, vec![0; 3]), None);
    }

    #[test]
    fn the_tree_is_sent_with_its_icons_as_data_urls() {
        let service = places();
        add_page(&service);

        assert_eq!(
            response(&bookmarks_page(&service), ""),
            json!({
                "canOpenTabs": true,
                "tree": [{
                    "id": 1,
                    "title": "Servo",
                    "url": "https://servo.org/",
                    "icon": "data:image/png;base64,AQID",
                    "children": [],
                }],
            })
        );
    }

    #[test]
    fn an_empty_tree_tells_if_tabs_can_be_opened() {
        let service = places();
        let page = BookmarksPage::new(service.bookmarks_editor(), false);

        assert_eq!(
            response(&page, ""),
            json!({ "tree": [], "canOpenTabs": false })
        );
    }

    #[test]
    fn folders_are_created_in_the_root_or_in_a_folder() {
        let service = places();
        let page = bookmarks_page(&service);

        let first = response(&page, "action=create-folder&title=Rust&parent=");
        let id = first["tree"][0]["id"].as_i64().unwrap();
        let second = response(
            &page,
            &format!("action=create-folder&title=Async&parent={id}"),
        );

        assert_eq!(second["tree"][0]["title"], "Rust");
        assert_eq!(second["tree"][0]["children"][0]["title"], "Async");
        assert_eq!(second["tree"][0]["url"], Value::Null);
    }

    #[test]
    fn a_bookmark_is_updated_moved_and_deleted() {
        let service = places();
        add_page(&service);
        let page = bookmarks_page(&service);

        let updated = response(
            &page,
            "action=update&id=1&title=New%20name&url=https%3A%2F%2Fexample.com%2F",
        );
        assert_eq!(updated["tree"][0]["title"], "New name");
        assert_eq!(updated["tree"][0]["url"], "https://example.com/");

        let folder = response(&page, "action=create-folder&title=Folder");
        let id = folder["tree"][1]["id"].as_i64().unwrap();
        let moved = response(&page, &format!("action=move&id=1&parent={id}"));
        assert_eq!(moved["tree"][0]["children"][0]["id"], 1);

        let out = response(&page, "action=move&id=1&parent=&index=0");
        assert_eq!(out["tree"][0]["id"], 1);

        let deleted = response(&page, "action=delete&id=1");
        assert_eq!(deleted["tree"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_refused_change_returns_its_message() {
        let service = places();
        let page = bookmarks_page(&service);

        assert_eq!(
            response(&page, "action=create-folder&title=%20"),
            json!({ "error": "A folder needs a name." })
        );
    }

    #[test]
    fn only_web_pages_and_local_files_can_be_saved_as_addresses() {
        let service = places();
        add_page(&service);
        let page = bookmarks_page(&service);

        for address in ["javascript:alert(1)", "about:config", "not an address", ""] {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("action", "update")
                .append_pair("id", "1")
                .append_pair("title", "Name")
                .append_pair("url", address)
                .finish();
            assert_eq!(
                response(&page, &query),
                json!({ "error": "Enter a complete address, such as https://example.com/." }),
                "{address}"
            );
        }
    }

    #[test]
    fn malformed_requests_are_refused() {
        let service = places();
        let page = bookmarks_page(&service);

        for query in [
            "action=unknown",
            "action=delete",
            "action=delete&id=abc",
            "action=move&id=1&index=-1",
            "action=move&id=1&parent=abc",
        ] {
            assert_eq!(
                response(&page, query),
                json!({ "error": "This request is not valid." }),
                "{query}"
            );
        }
    }
}
