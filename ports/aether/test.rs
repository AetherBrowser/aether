/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::path::Path;

use url::Url;

use crate::parser::{
    complete_com_domain, get_default_url, location_bar_input_to_url, parse_url_or_filename,
};

#[cfg(not(target_os = "windows"))]
const FAKE_CWD: &str = "/fake/cwd";

#[cfg(target_os = "windows")]
const FAKE_CWD: &'static str = "C:/fake/cwd";

#[test]
fn test_argument_parsing() {
    let fake_cwd = Path::new(FAKE_CWD);
    assert!(parse_url_or_filename(fake_cwd, "http://example.net:invalid").is_err());

    let url = parse_url_or_filename(fake_cwd, "http://example.net").unwrap();
    assert_eq!(url.scheme(), "http");

    let url = parse_url_or_filename(fake_cwd, "file:///foo/bar.html").unwrap();
    assert_eq!(url.scheme(), "file");
    assert_eq!(
        url.path_segments().unwrap().collect::<Vec<_>>(),
        ["foo", "bar.html"]
    );
}

#[test]
#[cfg(not(target_os = "windows"))]
fn test_file_path_parsing() {
    let fake_cwd = Path::new(FAKE_CWD);

    let url = parse_url_or_filename(fake_cwd, "bar.html").unwrap();
    assert_eq!(url.scheme(), "file");
    assert_eq!(
        url.path_segments().unwrap().collect::<Vec<_>>(),
        ["fake", "cwd", "bar.html"]
    );
}

#[test]
#[cfg(target_os = "windows")]
fn test_file_path_parsing() {
    let fake_cwd = Path::new(FAKE_CWD);

    let url = parse_url_or_filename(fake_cwd, "bar.html").unwrap();
    assert_eq!(url.scheme(), "file");
    assert_eq!(
        url.path_segments().unwrap().collect::<Vec<_>>(),
        ["C:", "fake", "cwd", "bar.html"]
    );
}

#[test]
#[cfg(not(target_os = "windows"))]
// Windows file paths can't contain ?
fn test_argument_parsing_special() {
    let fake_cwd = Path::new(FAKE_CWD);

    // '?' and '#' have a special meaning in URLs...
    let url = parse_url_or_filename(fake_cwd, "file:///foo/bar?baz#buzz.html").unwrap();
    assert_eq!(&*url.to_file_path().unwrap(), Path::new("/foo/bar"));
    assert_eq!(url.scheme(), "file");
    assert_eq!(
        url.path_segments().unwrap().collect::<Vec<_>>(),
        ["foo", "bar"]
    );
    assert_eq!(url.query(), Some("baz"));
    assert_eq!(url.fragment(), Some("buzz.html"));

    // but not in file names.
    let url = parse_url_or_filename(fake_cwd, "./bar?baz#buzz.html").unwrap();
    assert_eq!(
        &*url.to_file_path().unwrap(),
        Path::new("/fake/cwd/bar?baz#buzz.html")
    );
    assert_eq!(url.scheme(), "file");
    assert_eq!(
        url.path_segments().unwrap().collect::<Vec<_>>(),
        ["fake", "cwd", "bar%3Fbaz%23buzz.html"]
    );
    assert_eq!(url.query(), None);
    assert_eq!(url.fragment(), None);
}

// Helper function to test url
fn test_url(input: &str, location: &str, cmdline_if_exists: &str, cmdline_otherwise: &str) {
    assert_eq!(
        location_bar_input_to_url(input, "https://duckduckgo.com/html/?q=%s")
            .unwrap()
            .into_string(),
        location
    );
    assert_eq!(
        get_default_url(Some(input), FAKE_CWD, |_| true, &Default::default()).into_string(),
        cmdline_if_exists
    );
    assert_eq!(
        get_default_url(Some(input), FAKE_CWD, |_| false, &Default::default()).into_string(),
        cmdline_otherwise
    );
}

#[test]
#[cfg(not(target_os = "windows"))]
fn test_cmdline_and_location_bar_url() {
    test_url(
        "data:text/html,a",
        "data:text/html,a",
        "data:text/html,a",
        "data:text/html,a",
    );
    test_url(
        "about:config",
        "about:config",
        "about:config",
        "about:config",
    );
    test_url(
        "README.md",
        "https://readme.md/",
        "file:///fake/cwd/README.md",
        "https://readme.md/",
    );
    test_url(
        "nic.md",
        "https://nic.md/",
        "file:///fake/cwd/nic.md",
        "https://nic.md/",
    );
    test_url(
        "nic.md/ro",
        "https://nic.md/ro",
        "file:///fake/cwd/nic.md/ro",
        "https://nic.md/ro",
    );
    test_url(
        "foo.txt",
        "https://foo.txt/",
        "file:///fake/cwd/foo.txt",
        "https://foo.txt/",
    );
    test_url(
        "foo.txt/ro",
        "https://foo.txt/ro",
        "file:///fake/cwd/foo.txt/ro",
        "https://foo.txt/ro",
    );
    test_url(
        "resources/public_domains.txt",
        "https://resources/public_domains.txt",
        "file:///fake/cwd/resources/public_domains.txt",
        "https://resources/public_domains.txt",
    );
    test_url(
        "dragonfruit",
        "https://duckduckgo.com/html/?q=dragonfruit",
        "file:///fake/cwd/dragonfruit",
        "https://duckduckgo.com/html/?q=dragonfruit",
    );
    test_url(
        "localhost:8000",
        "http://localhost:8000/",
        "http://localhost:8000/",
        "http://localhost:8000/",
    )
}

#[test]
#[cfg(target_os = "windows")]
fn test_cmdline_and_location_bar_url() {
    test_url(
        "data:text/html,a",
        "data:text/html,a",
        "data:text/html,a",
        "data:text/html,a",
    );
    test_url(
        "about:config",
        "about:config",
        "about:config",
        "about:config",
    );
    test_url(
        "README.md",
        "https://readme.md/",
        "file:///C:/fake/cwd/README.md",
        "https://readme.md/",
    );
    test_url(
        "nic.md",
        "https://nic.md/",
        "file:///C:/fake/cwd/nic.md",
        "https://nic.md/",
    );
    test_url(
        "nic.md/ro",
        "https://nic.md/ro",
        "file:///C:/fake/cwd/nic.md/ro",
        "https://nic.md/ro",
    );
    test_url(
        "foo.txt",
        "https://foo.txt/",
        "file:///C:/fake/cwd/foo.txt",
        "https://foo.txt/",
    );
    test_url(
        "foo.txt/ro",
        "https://foo.txt/ro",
        "file:///C:/fake/cwd/foo.txt/ro",
        "https://foo.txt/ro",
    );
    test_url(
        "resources/public_domains.txt",
        "https://resources/public_domains.txt",
        "file:///C:/fake/cwd/resources/public_domains.txt",
        "https://resources/public_domains.txt",
    );
    test_url(
        "dragonfruit",
        "https://duckduckgo.com/html/?q=dragonfruit",
        "file:///C:/fake/cwd/dragonfruit",
        "https://duckduckgo.com/html/?q=dragonfruit",
    );
    test_url(
        "localhost:8000",
        "http://localhost:8000/",
        "http://localhost:8000/",
        "http://localhost:8000/",
    )
}

#[cfg(target_os = "linux")]
#[test]
fn test_cmd_and_location_bar_url() {
    test_url(
        "/dev/null",
        "file:///dev/null",
        "file:///dev/null",
        "file:///dev/null",
    );
}

/// Like [test_url] but will produce test for Windows or non Windows using `#[cfg(target_os)]` internally.
#[cfg(not(target_os = "windows"))]
fn test_url_any_os(
    input: &str,
    location: &str,
    if_exists: &str,
    _if_exists_windows: &str,
    otherwise: &str,
) {
    test_url(input, location, if_exists, otherwise);
}

#[cfg(target_os = "windows")]
fn test_url_any_os(
    input: &str,
    location: &str,
    _if_exists: &str,
    if_exists_windows: &str,
    otherwise: &str,
) {
    test_url(input, location, if_exists_windows, otherwise);
}

// https://github.com/servo/servo/issues/35754
#[test]
fn test_issue_35754() {
    test_url_any_os(
        "leah.chromebooks.lol",
        "https://leah.chromebooks.lol/",
        "file:///fake/cwd/leah.chromebooks.lol",
        "file:///C:/fake/cwd/leah.chromebooks.lol",
        "https://leah.chromebooks.lol/",
    );

    // ends with dot
    test_url_any_os(
        "leah.chromebooks.lol.",
        "https://leah.chromebooks.lol./",
        "file:///fake/cwd/leah.chromebooks.lol.",
        "file:///C:/fake/cwd/leah.chromebooks.lol.",
        "https://leah.chromebooks.lol./",
    );

    // starts with dot
    test_url_any_os(
        ".leah.chromebooks.lol",
        "https://duckduckgo.com/html/?q=.leah.chromebooks.lol",
        "file:///fake/cwd/.leah.chromebooks.lol",
        "file:///C:/fake/cwd/.leah.chromebooks.lol",
        "https://duckduckgo.com/html/?q=.leah.chromebooks.lol",
    );

    // contains spaces
    test_url_any_os(
        "3.5 kg in lb",
        "https://duckduckgo.com/html/?q=3.5%20kg%20in%20lb",
        "file:///fake/cwd/3.5%20kg%20in%20lb",
        "file:///C:/fake/cwd/3.5%20kg%20in%20lb",
        "https://duckduckgo.com/html/?q=3.5%20kg%20in%20lb",
    );

    // user-local domain
    test_url_any_os(
        "foo/bar",
        "https://foo/bar",
        "file:///fake/cwd/foo/bar",
        "file:///C:/fake/cwd/foo/bar",
        "https://foo/bar",
    );
}

#[test]
fn test_home_url_is_new_tab_page() {
    let home = crate::window::new_tab_url();
    assert_eq!(home.as_str(), crate::home::AETHER_HOME_URL);
    assert_eq!(home.as_str(), "about:newtab");
}

#[test]
fn test_location_bar_accepts_new_tab_url() {
    let url = location_bar_input_to_url(
        crate::home::AETHER_HOME_URL,
        "https://duckduckgo.com/html/?q=%s",
    )
    .expect("new tab URL should parse");
    assert_eq!(url.as_str(), "about:newtab");
}

#[test]
fn test_location_bar_accepts_processes_url() {
    let url = location_bar_input_to_url(
        crate::window::PROCESSES_URL,
        "https://duckduckgo.com/html/?q=%s",
    )
    .expect("processes URL should parse");
    assert_eq!(url.as_str(), "about:processes");
}

#[test]
fn test_processes_url_is_processes_page() {
    let processes = crate::window::processes_url();
    assert_eq!(processes.as_str(), crate::window::PROCESSES_URL);
    assert_eq!(processes.as_str(), "about:processes");
}

#[test]
fn test_view_source_url_wraps_the_page_url() {
    let page = Url::parse("https://example.com/index.html").expect("page URL should parse");
    let source = crate::window::view_source_url(&page).expect("source URL should parse");
    assert_eq!(source.scheme(), crate::window::VIEW_SOURCE_SCHEME);
    assert_eq!(
        source.as_str(),
        "view-source:https://example.com/index.html"
    );
}

#[test]
fn test_view_source_url_does_not_stack() {
    let source = Url::parse("view-source:https://example.com/").expect("source URL should parse");
    assert!(crate::window::view_source_url(&source).is_none());
}

#[test]
fn test_view_source_url_refuses_unviewable_schemes() {
    for url in ["about:newtab", "about:history", "about:blank"] {
        let url = Url::parse(url).expect("URL should parse");
        assert!(
            !crate::window::can_view_source(&url),
            "{url} should not be viewable"
        );
        assert!(crate::window::view_source_url(&url).is_none());
    }
}

#[test]
fn test_downloads_url_is_downloads_page() {
    let downloads = crate::window::downloads_url();
    assert_eq!(downloads.as_str(), crate::window::DOWNLOADS_URL);
    assert_eq!(downloads.as_str(), "about:downloads");
}

#[test]
fn test_location_bar_accepts_downloads_url() {
    let url = location_bar_input_to_url(
        crate::window::DOWNLOADS_URL,
        "https://duckduckgo.com/html/?q=%s",
    )
    .expect("downloads URL should parse");
    assert_eq!(url.as_str(), "about:downloads");
}

#[test]
fn downloads_page_is_empty() {
    let html = include_str!("../../resources/resource_protocol/downloads.html");
    assert!(html.contains("href=\"about:newtab\""));
    assert!(html.contains("<title>Downloads</title>"));
    assert!(html.contains("<h2>Downloads</h2>"));
}

#[test]
fn test_bookmarks_url_is_bookmarks_page() {
    let bookmarks = crate::window::bookmarks_url();
    assert_eq!(bookmarks.as_str(), crate::window::BOOKMARKS_URL);
    assert_eq!(bookmarks.as_str(), "about:bookmarks");
}

#[test]
fn test_location_bar_accepts_bookmarks_url() {
    let url = location_bar_input_to_url(
        crate::window::BOOKMARKS_URL,
        "https://duckduckgo.com/html/?q=%s",
    )
    .expect("bookmarks URL should parse");
    assert_eq!(url.as_str(), "about:bookmarks");
}

#[test]
fn bookmarks_page_is_the_bookmarks_configuration() {
    let html = include_str!("../../resources/resource_protocol/bookmarks.html");
    assert!(html.contains("href=\"about:newtab\""));
    assert!(html.contains("<title>Bookmarks</title>"));
    assert!(html.contains("<h1 id=\"title\">Bookmarks</h1>"));
}

#[test]
fn test_history_url_is_history_page() {
    let history = crate::window::history_url();
    assert_eq!(history.as_str(), crate::window::HISTORY_URL);
    assert_eq!(history.as_str(), "about:history");
}

#[test]
fn test_location_bar_accepts_history_url() {
    let url = location_bar_input_to_url(
        crate::window::HISTORY_URL,
        "https://duckduckgo.com/html/?q=%s",
    )
    .expect("history URL should parse");
    assert_eq!(url.as_str(), "about:history");
}

#[test]
fn test_settings_url_is_settings_page() {
    let settings = crate::window::settings_url();
    assert_eq!(settings.as_str(), crate::window::SETTINGS_URL);
    assert_eq!(settings.as_str(), "about:settings");
}

#[test]
fn test_location_bar_accepts_settings_url() {
    let url = location_bar_input_to_url(
        crate::window::SETTINGS_URL,
        "https://duckduckgo.com/html/?q=%s",
    )
    .expect("settings URL should parse");
    assert_eq!(url.as_str(), "about:settings");
}

#[test]
fn settings_page_has_a_search_section() {
    let html = include_str!("../../resources/resource_protocol/settings.html");
    assert!(html.contains("<title>Settings</title>"));
    assert!(html.contains("<section id=\"search\" hidden>"));
    assert!(html.contains("href=\"#home\""));
    assert!(html.contains("href=\"#search\""));
    assert!(html.contains("href=\"#download\""));
    assert!(html.contains("href=\"#appearance\""));
    assert!(html.contains("href=\"#about\""));
    assert!(html.contains("<section id=\"about\" hidden>"));
    assert!(html.contains(">About<"));
    assert!(html.contains("about:about"));
    assert!(html.contains(">Version<"));
    assert!(html.contains(">Channel<"));
    assert!(html.contains(">Architecture<"));
    assert!(html.contains("Home and startup"));
    assert!(html.contains("id=\"new-windows\""));
    assert!(html.contains("Aether home page"));
    assert!(html.contains(">URL<"));
    assert!(html.contains("Blank page"));
    assert!(html.contains("id=\"new-tabs\""));
    assert!(html.contains("id=\"show-search\""));
    assert!(html.contains("Aether logo"));
    assert!(html.contains("href=\"about:newtab\""));
    assert!(html.contains("about:home"));
    assert!(html.contains("id=\"homepage-url-error\""));
    assert!(html.contains("addEventListener(\"blur\", commitHomepageUrl)"));
    assert!(html.contains("Enter a valid homepage URL"));
    assert!(html.contains(">Downloads<"));
    assert!(html.contains(">Appearance<"));
    assert!(html.contains("location.hash === \"#search\""));
    assert!(html.contains("about:search-engines"));
    assert!(html.contains("Default search engine"));
    assert!(html.contains("Add a search engine"));
    assert!(html.contains("href=\"#network\""));
    assert!(html.contains("<section id=\"network\" hidden>"));
    assert!(html.contains("id=\"blocklist\""));
    assert!(html.contains("id=\"filter-enabled\""));
    assert!(html.contains("about:content-filter"));
    assert!(html.contains("id=\"save-blocklist\""));
    assert!(html.contains("id=\"filter-lists\""));
    assert!(html.contains("filter-lists"));
}

#[test]
fn history_page_has_its_settings_and_a_delete_dialog() {
    let html = include_str!("../../resources/resource_protocol/history.html");
    assert!(html.contains("href=\"about:newtab\""));
    assert!(html.contains("<title>History</title>"));
    assert!(html.contains("about:history-data"));
    assert!(html.contains("Keep history for"));
    assert!(html.contains("<option value=\"90\">3 months</option>"));
    assert!(html.contains("<dialog id=\"delete-dialog\""));
    assert!(html.contains("value=\"all\" /><span>All time</span>"));
}

#[test]
fn bookmarks_page_has_its_folders_list_and_dialogs() {
    let html = include_str!("../../resources/resource_protocol/bookmarks.html");
    assert!(html.contains("about:bookmarks-data"));
    assert!(html.contains("id=\"folders\""));
    assert!(html.contains("id=\"items\""));
    assert!(html.contains("<dialog id=\"edit-dialog\""));
    assert!(html.contains("<dialog id=\"move-dialog\""));
    assert!(html.contains("<dialog id=\"delete-dialog\""));
    assert!(html.contains("setPointerCapture"));
}

#[test]
fn bookmarks_and_settings_pages_offer_the_same_bookmarks_bar_choices() {
    let choices = [
        r#"<option value="always">Always show</option>"#,
        r#"<option value="newtab">Only show on new tab</option>"#,
        r#"<option value="never">Never show</option>"#,
    ];
    for html in [
        include_str!("../../resources/resource_protocol/bookmarks.html"),
        include_str!("../../resources/resource_protocol/settings.html"),
    ] {
        assert!(html.contains("about:bookmarks-bar"));
        for choice in choices {
            assert!(html.contains(choice), "{choice}");
        }
    }
}

#[test]
fn bookmarks_page_draws_the_icons_of_the_resources() {
    let html = include_str!("../../resources/resource_protocol/bookmarks.html");
    for svg in [
        include_str!("../../resources/icons/bookmark.svg"),
        include_str!("../../resources/icons/folder.svg"),
        include_str!("../../resources/icons/globe.svg"),
        include_str!("../../resources/icons/dots-vertical.svg"),
    ] {
        let shapes = svg
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("<path") || line.starts_with("<circle"));
        for shape in shapes {
            assert!(html.contains(shape), "{shape}");
        }
    }
}

/// Android embeds the files of its pages instead of reading the resources directory.
#[test]
fn android_serves_the_style_sheets_of_the_bookmarks_page() {
    let html = include_str!("../../resources/resource_protocol/bookmarks.html");
    let android = include_str!("resources/mod.rs");
    let sheets: Vec<_> = html
        .split("<link rel=\"stylesheet\" href=\"resource:///")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert!(!sheets.is_empty());
    for sheet in sheets {
        assert!(android.contains(&format!("\"{sheet}\"")), "{sheet}");
    }
}

#[test]
fn new_tab_page_follows_home_content_preferences() {
    let html = include_str!("../../resources/resource_protocol/newtab.html");
    let css = include_str!("../../resources/resource_protocol/newtab.css");
    assert!(html.contains("id=\"home-logo\""));
    assert!(html.contains("id=\"home-search\""));
    assert!(html.contains("about:home"));
    assert!(html.contains("showLogo"));
    assert!(html.contains("showSearch"));
    // `form { display: flex }` would otherwise keep a hidden search bar visible.
    assert!(css.contains("form[hidden]"));
}

#[test]
fn processes_page_lists_sortable_columns_and_json_endpoint() {
    let html = include_str!("../../resources/resource_protocol/processes.html");
    assert!(html.contains("data-sort=\"name\""));
    assert!(html.contains("data-sort=\"memory\""));
    assert!(html.contains("data-sort=\"cpu\""));
    assert!(html.contains("about:process-list"));
    assert!(html.contains("text-overflow: ellipsis"));
    assert!(
        !html.contains("Updating every second"),
        "status subtitle should stay off the page"
    );
}

#[test]
fn test_ctrl_enter_completes_com_domain() {
    assert_eq!(complete_com_domain("example"), "www.example.com");
    assert_eq!(
        complete_com_domain(" example/news "),
        "www.example.com/news"
    );
    assert_eq!(complete_com_domain("example.org"), "example.org");
    assert_eq!(complete_com_domain("localhost:8000"), "localhost:8000");
    assert_eq!(complete_com_domain("two words"), "two words");
    assert_eq!(complete_com_domain(""), "");
}
