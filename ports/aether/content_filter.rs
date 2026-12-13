/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::fs;
use std::future::Future;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, Sender, TryRecvError, select, unbounded};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

const BLOCKLIST_FILE: &str = "blocklist.txt";
const CONFIG_FILE: &str = "content_filter.json";
const MANIFEST_FILE: &str = "manifest.json";
const UPDATE_STATE_FILE: &str = "list-update.json";
/// How often a running browser asks the manifest whether a file changed.
const UPDATE_INTERVAL_SECS: u64 = 6 * 60 * 60;
const RETRY_SECS: u64 = 15 * 60;
const MAX_DOWNLOAD_BYTES: usize = 32 * 1024 * 1024;

const PREF_ENABLED: &str = "privacy.trackingprotection.enabled";
const PREF_WHITELIST: &str = "urlclassifier.trackingWhitelistTable";
const PREF_FILTER_LISTS: &str = "urlclassifier.trackingTable";
/// Manifest address. The user config owns it; this is only the value written
/// when the profile has none yet.
const PREF_UPDATE_URL: &str = "urlclassifier.updateURL";
const DEFAULT_UPDATE_URL: &str =
    "https://raw.githubusercontent.com/AetherBrowser/AdsLists/main/dist/manifest.json";

#[derive(Clone)]
struct PublishedList {
    id: String,
    label: String,
}

struct FilterRequest {
    query: Option<String>,
    reply: oneshot::Sender<String>,
}

/// Profile files and list downloads for `about:content-filter`.
///
/// Disk and network work stays on one thread. Dropping the service closes that thread after the
/// request it is already handling.
pub(crate) struct ContentFilterService {
    requests: Option<Sender<FilterRequest>>,
    thread: Option<JoinHandle<()>>,
}

/// Sends `about:content-filter` queries to a [`ContentFilterService`].
#[derive(Clone)]
pub(crate) struct ContentFilterPage {
    requests: Sender<FilterRequest>,
}

/// Resolves with the JSON body of `about:content-filter`.
pub(crate) struct FilterReply {
    receiver: oneshot::Receiver<String>,
}

impl Future for FilterReply {
    type Output = String;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.receiver).poll(context).map(|result| {
            result.unwrap_or_else(|_| {
                json!({
                    "enabled": true,
                    "blocklist": "",
                    "updateUrl": DEFAULT_UPDATE_URL,
                    "lists": [],
                    "error": "The content filter is not available.",
                })
                .to_string()
            })
        })
    }
}

struct FilterState {
    config_dir: Option<PathBuf>,
    catalog: Vec<PublishedList>,
    /// `true` when the menu comes from the saved manifest. A fixed catalog is left as given.
    load_catalog: bool,
    updates: bool,
}

/// Starts the content-filter thread for `config_dir` and the page that talks to it.
pub(crate) fn open_content_filter(
    config_dir: Option<PathBuf>,
) -> (ContentFilterService, ContentFilterPage) {
    start_service(config_dir, None, true)
}

fn start_service(
    config_dir: Option<PathBuf>,
    catalog: Option<Vec<PublishedList>>,
    updates: bool,
) -> (ContentFilterService, ContentFilterPage) {
    let (sender, receiver) = unbounded();
    let state = FilterState {
        config_dir,
        load_catalog: catalog.is_none(),
        catalog: catalog.unwrap_or_default(),
        updates,
    };
    let thread = thread::Builder::new()
        .name("content-filter".to_owned())
        .spawn(move || run(state, receiver))
        .expect("Thread spawning failed");
    (
        ContentFilterService {
            requests: Some(sender.clone()),
            thread: Some(thread),
        },
        ContentFilterPage { requests: sender },
    )
}

impl ContentFilterPage {
    /// Answers `about:content-filter`. A query string saves the enable flag and the list.
    pub(crate) fn handle_request(&self, query: Option<&str>) -> FilterReply {
        let (reply, receiver) = oneshot::channel();
        let _ = self.requests.send(FilterRequest {
            query: query.filter(|query| !query.is_empty()).map(str::to_owned),
            reply,
        });
        FilterReply { receiver }
    }
}

impl Drop for ContentFilterService {
    fn drop(&mut self) {
        // Closing this sender ends the thread once every page handle is gone and the current
        // request has been answered.
        self.requests.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            log::error!("The content filter thread panicked");
        }
    }
}

fn run(mut state: FilterState, requests: Receiver<FilterRequest>) {
    if let Some(config_dir) = &state.config_dir {
        ensure_update_url_in_config(config_dir);
    }
    if state.load_catalog {
        state.catalog = read_saved_catalog();
    }
    let mut next_check = Instant::now();
    if state.updates {
        next_check = next_list_check(state.config_dir.as_deref());
    }
    loop {
        // A download can take a while. Answer what is already waiting before starting one.
        match requests.try_recv() {
            Ok(request) => {
                answer_ready(&state, request, &requests);
                if state.updates && list_url_changed(state.config_dir.as_deref()) {
                    next_check = Instant::now();
                }
                continue;
            },
            Err(TryRecvError::Disconnected) => return,
            Err(TryRecvError::Empty) => {},
        }
        if !state.updates {
            let Ok(request) = requests.recv() else {
                return;
            };
            answer_ready(&state, request, &requests);
            continue;
        }
        let wait = next_check.saturating_duration_since(Instant::now());
        select! {
            recv(requests) -> request => {
                let Ok(request) = request else {
                    return;
                };
                answer_ready(&state, request, &requests);
                if list_url_changed(state.config_dir.as_deref()) {
                    next_check = Instant::now();
                }
            },
            default(wait) => {
                match refresh_filter_lists(&mut state) {
                    Ok(()) => next_check = next_list_check(state.config_dir.as_deref()),
                    Err(error) => {
                        log::warn!("Filter lists: {error}");
                        next_check = Instant::now() + Duration::from_secs(RETRY_SECS);
                    },
                }
            },
        }
    }
}

fn answer_ready(state: &FilterState, request: FilterRequest, requests: &Receiver<FilterRequest>) {
    for request in std::iter::once(request).chain(requests.try_iter()) {
        answer(state, request);
    }
}

fn answer(state: &FilterState, request: FilterRequest) {
    let Some(config_dir) = &state.config_dir else {
        let _ = request.reply.send(
            json!({
                "enabled": true,
                "blocklist": "",
                "updateUrl": DEFAULT_UPDATE_URL,
                "lists": [],
                "error": "No profile directory is available.",
            })
            .to_string(),
        );
        return;
    };

    if let Some(query) = request.query {
        let params: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let current = load_settings(config_dir);
        let enabled = params
            .iter()
            .find(|(name, _)| name == "enabled")
            .map(|(_, value)| value == "true")
            .unwrap_or(current.enabled);
        let blocklist = params
            .iter()
            .find(|(name, _)| name == "blocklist")
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| current.blocklist.clone());
        let lists = params.iter().any(|(name, _)| name == "lists").then(|| {
            params
                .iter()
                .find(|(name, _)| name == "lists")
                .map(|(_, value)| selected_lists(value, &state.catalog))
                .unwrap_or_default()
        });
        let update_url = params
            .iter()
            .find(|(name, _)| name == "updateUrl")
            .map(|(_, value)| value.as_str());
        if let Err(error) = save_settings(
            config_dir,
            enabled,
            &blocklist,
            lists.as_deref(),
            update_url,
            &state.catalog,
        ) {
            let _ = request.reply.send(json_settings(
                config_dir,
                current.enabled,
                &current.blocklist,
                &current.update_url,
                Some(&error),
                &state.catalog,
            ));
            return;
        }
    }

    let settings = load_settings(config_dir);
    let _ = request.reply.send(json_settings(
        config_dir,
        settings.enabled,
        &settings.blocklist,
        &settings.update_url,
        None,
        &state.catalog,
    ));
}

fn read_saved_catalog() -> Vec<PublishedList> {
    let Ok(text) = fs::read_to_string(filter_lists_dir().join(MANIFEST_FILE)) else {
        return Vec::new();
    };
    parse_manifest(&text)
        .map(|files| catalog_from(&files))
        .unwrap_or_default()
}

fn next_list_check(config_dir: Option<&Path>) -> Instant {
    match wait_before_check(config_dir) {
        Some(wait) => Instant::now() + wait,
        None => Instant::now(),
    }
}

fn list_url_changed(config_dir: Option<&Path>) -> bool {
    let Some(recorded) = read_state_url(&filter_lists_dir()) else {
        return false;
    };
    recorded != configured_update_url(config_dir)
}

struct RemoteFile {
    name: String,
    sha256: String,
}

struct FilterSettings {
    enabled: bool,
    blocklist: String,
    update_url: String,
}

fn selected_lists(value: &str, catalog: &[PublishedList]) -> Vec<String> {
    value
        .split(',')
        .filter(|name| catalog.iter().any(|list| list.id == name.trim()))
        .map(|name| {
            filter_lists_dir()
                .join(name.trim())
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

fn load_settings(config_dir: &Path) -> FilterSettings {
    let enabled = fs::read_to_string(config_dir.join(CONFIG_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| {
            value
                .get(PREF_ENABLED)
                .or_else(|| value.get("enabled"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(true);
    let blocklist = fs::read_to_string(config_dir.join(BLOCKLIST_FILE)).unwrap_or_default();
    FilterSettings {
        enabled,
        blocklist,
        update_url: stored_update_url(config_dir),
    }
}

fn stored_update_url(config_dir: &Path) -> String {
    fs::read_to_string(config_dir.join(CONFIG_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| {
            value
                .get(PREF_UPDATE_URL)
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|url| https_url(url).is_ok())
        .unwrap_or_else(|| DEFAULT_UPDATE_URL.to_owned())
}

/// Put the default manifest address in the profile when the user has not set one.
fn ensure_update_url_in_config(config_dir: &Path) {
    let path = config_dir.join(CONFIG_FILE);
    let mut value = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| json!({}));
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if object
        .get(PREF_UPDATE_URL)
        .and_then(Value::as_str)
        .is_some_and(|url| https_url(url).is_ok())
    {
        return;
    }
    object.insert(
        PREF_UPDATE_URL.to_owned(),
        Value::String(DEFAULT_UPDATE_URL.to_owned()),
    );
    let Ok(text) = serde_json::to_string_pretty(&value) else {
        return;
    };
    let _ = fs::create_dir_all(&config_dir);
    let _ = write_atomic(&path, format!("{text}\n").as_bytes());
}

fn configured_update_url(config_dir: Option<&Path>) -> String {
    config_dir
        .map(stored_update_url)
        .unwrap_or_else(|| DEFAULT_UPDATE_URL.to_owned())
}

fn https_url(value: &str) -> Result<(), ()> {
    let url = url::Url::parse(value.trim()).map_err(|_| ())?;
    if url.scheme() == "https" && url.host_str().is_some() {
        Ok(())
    } else {
        Err(())
    }
}

fn save_settings(
    config_dir: &Path,
    enabled: bool,
    blocklist: &str,
    lists: Option<&[String]>,
    update_url: Option<&str>,
    catalog: &[PublishedList],
) -> Result<(), String> {
    let update_url = match update_url {
        Some(url) => accept_update_url(url)?,
        None => stored_update_url(config_dir),
    };
    fs::create_dir_all(config_dir).map_err(|error| error.to_string())?;
    // The cache only holds the copied list files. A missing or unwritable
    // cache must not reject a profile save.
    if lists.is_some() {
        let _ = fs::create_dir_all(filter_lists_dir());
    }
    let current = fs::read_to_string(config_dir.join(CONFIG_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| json!({}));
    let config = json!({
        PREF_ENABLED: enabled,
        PREF_WHITELIST: string_list(
            current
                .get(PREF_WHITELIST)
                .or_else(|| current.get("whitelist_domains")),
        ),
        PREF_UPDATE_URL: update_url,
        PREF_FILTER_LISTS: match lists {
            Some(lists) => merge_lists(
                &string_list(
                    current
                        .get(PREF_FILTER_LISTS)
                        .or_else(|| current.get("filter_lists")),
                ),
                lists,
                catalog,
            ),
            None => string_list(
                current
                    .get(PREF_FILTER_LISTS)
                    .or_else(|| current.get("filter_lists")),
            ),
        },
    });
    let config_text = serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?;
    let config_bytes = format!("{config_text}\n");
    let mut list = blocklist.replace("\r\n", "\n");
    if !list.is_empty() && !list.ends_with('\n') {
        list.push('\n');
    }
    let list_path = config_dir.join(BLOCKLIST_FILE);
    let config_path = config_dir.join(CONFIG_FILE);
    // Enabling must not become visible before the list it belongs with. A
    // failed second write then leaves the filter off, or already off, instead
    // of matching the previous list under the new flag.
    if enabled {
        write_atomic(&list_path, list.as_bytes())?;
        write_atomic(&config_path, config_bytes.as_bytes())
    } else {
        write_atomic(&config_path, config_bytes.as_bytes())?;
        write_atomic(&list_path, list.as_bytes())
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    fs::rename(&temporary, path).map_err(|error| error.to_string())
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Keep files that are not menu lists, then append the checked ones.
fn merge_lists(stored: &[String], selected: &[String], catalog: &[PublishedList]) -> Vec<String> {
    let mut lists: Vec<String> = stored
        .iter()
        .filter(|path| !is_menu_list(path, catalog))
        .cloned()
        .collect();
    for path in selected {
        if !lists.iter().any(|existing| existing == path) {
            lists.push(path.clone());
        }
    }
    lists
}

fn filter_lists_dir() -> PathBuf {
    cache_root().join("aether").join("safebrowsing")
}

/// `dirs` is not linked on Android and OHOS.
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
fn cache_root() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"))
}

#[cfg(any(target_os = "android", target_env = "ohos"))]
fn cache_root() -> PathBuf {
    std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp"))
}

fn is_menu_list(path: &str, catalog: &[PublishedList]) -> bool {
    let name = Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path);
    catalog.iter().any(|list| list.id == name)
}

fn list_entries(config_dir: &Path, catalog: &[PublishedList]) -> Value {
    let enabled = fs::read_to_string(config_dir.join(CONFIG_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .map(|value| {
            string_list(
                value
                    .get(PREF_FILTER_LISTS)
                    .or_else(|| value.get("filter_lists")),
            )
        })
        .unwrap_or_default();
    let cache = filter_lists_dir();
    Value::Array(
        catalog.iter()
            .map(|list| {
                json!({
                    "id": list.id,
                    "name": list.label,
                    "enabled": enabled.iter().any(|item| {
                        Path::new(item).file_name().and_then(|name| name.to_str()) == Some(list.id.as_str())
                    }),
                    "present": cache.join(&list.id).is_file(),
                })
            })
            .collect(),
    )
}

fn accept_update_url(value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    let stored = if trimmed.is_empty() {
        DEFAULT_UPDATE_URL
    } else {
        trimmed
    };
    https_url(stored).map_err(|_| "List update URL must be an https URL.".to_owned())?;
    Ok(stored.to_owned())
}

fn json_settings(
    config_dir: &Path,
    enabled: bool,
    blocklist: &str,
    update_url: &str,
    error: Option<&str>,
    catalog: &[PublishedList],
) -> String {
    let mut value = json!({
        "enabled": enabled,
        "blocklist": blocklist,
        "updateUrl": update_url,
        "directory": filter_lists_dir(),
        "lists": list_entries(config_dir, catalog),
    });
    if let Some(error) = error {
        value["error"] = Value::String(error.to_owned());
    }
    value.to_string()
}

fn catalog_from(files: &[RemoteFile]) -> Vec<PublishedList> {
    files
        .iter()
        .map(|file| PublishedList {
            id: file.name.clone(),
            label: label_for(&file.name),
        })
        .collect()
}

fn label_for(name: &str) -> String {
    match name {
        "ads.txt" => "Ads".to_owned(),
        "privacy.txt" => "Privacy".to_owned(),
        "hosts.txt" => "Hosts".to_owned(),
        "exceptions.txt" => "Exceptions".to_owned(),
        _ => {
            let stem = name.strip_suffix(".txt").unwrap_or(name);
            let mut label = String::new();
            for word in stem.split(['_', '-', '.']) {
                if word.is_empty() {
                    continue;
                }
                if !label.is_empty() {
                    label.push(' ');
                }
                let mut chars = word.chars();
                if let Some(first) = chars.next() {
                    label.extend(first.to_uppercase());
                    label.push_str(chars.as_str());
                }
            }
            if label.is_empty() {
                name.to_owned()
            } else {
                label
            }
        },
    }
}

fn display_rank(name: &str) -> usize {
    match name {
        "ads.txt" => 0,
        "privacy.txt" => 1,
        "hosts.txt" => 2,
        "exceptions.txt" => 3,
        _ => 4,
    }
}

fn safe_list_name(name: &str) -> bool {
    name.ends_with(".txt")
        && name != MANIFEST_FILE
        && !name.starts_with('.')
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|character| character.is_ascii_hexdigit())
}

fn parse_manifest(text: &str) -> Result<Vec<RemoteFile>, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let files = value
        .get("files")
        .and_then(Value::as_object)
        .ok_or_else(|| "manifest has no files".to_owned())?;
    let mut lists = Vec::new();
    for (name, meta) in files {
        if !safe_list_name(name) {
            continue;
        }
        let hash = meta
            .get("sha256")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{name} has no sha256"))?;
        if !is_sha256(hash) {
            return Err(format!("{name} has a bad sha256"));
        }
        lists.push(RemoteFile {
            name: name.clone(),
            sha256: hash.to_ascii_lowercase(),
        });
    }
    if lists.is_empty() {
        return Err("manifest lists no files".to_owned());
    }
    lists.sort_by(|left, right| {
        display_rank(&left.name)
            .cmp(&display_rank(&right.name))
            .then(left.name.cmp(&right.name))
    });
    Ok(lists)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn hash_matches(path: &Path, expected: &str) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    sha256_hex(&bytes).eq_ignore_ascii_case(expected)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn check_is_due(checked_at: Option<u64>, now: u64) -> bool {
    match checked_at {
        Some(then) => now.saturating_sub(then) >= UPDATE_INTERVAL_SECS,
        None => true,
    }
}

fn read_update_state(dir: &Path) -> Option<Value> {
    let text = fs::read_to_string(dir.join(UPDATE_STATE_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

fn read_checked_at(dir: &Path) -> Option<u64> {
    read_update_state(dir)?
        .get("checked_at")
        .and_then(Value::as_u64)
}

fn read_state_url(dir: &Path) -> Option<String> {
    read_update_state(dir)?
        .get("url")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn saved_manifest_matches_files(dir: &Path) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(MANIFEST_FILE)) else {
        return false;
    };
    let Ok(files) = parse_manifest(&text) else {
        return false;
    };
    files
        .iter()
        .all(|file| hash_matches(&dir.join(&file.name), &file.sha256))
}

/// `None` means a refresh should run now. `Some` is how long the files are still fresh.
fn wait_before_check(config_dir: Option<&Path>) -> Option<Duration> {
    let dir = filter_lists_dir();
    let checked = read_checked_at(&dir)?;
    let recorded = read_state_url(&dir)?;
    if recorded != configured_update_url(config_dir) {
        return None;
    }
    let now = unix_now();
    if check_is_due(Some(checked), now) || !saved_manifest_matches_files(&dir) {
        return None;
    }
    Some(Duration::from_secs(
        UPDATE_INTERVAL_SECS - now.saturating_sub(checked),
    ))
}

fn refresh_filter_lists(state: &mut FilterState) -> Result<(), String> {
    let dir = filter_lists_dir();
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let manifest_url = configured_update_url(state.config_dir.as_deref());
    let body = https_get(&manifest_url)?;
    let text = String::from_utf8(body).map_err(|_| "manifest is not utf-8".to_owned())?;
    let files = parse_manifest(&text)?;
    for file in &files {
        let path = dir.join(&file.name);
        if hash_matches(&path, &file.sha256) {
            continue;
        }
        let bytes = https_get(&list_url(&manifest_url, &file.name)?)?;
        if !sha256_hex(&bytes).eq_ignore_ascii_case(&file.sha256) {
            return Err(format!("{} hash does not match the manifest", file.name));
        }
        write_atomic(&path, &bytes)?;
    }
    write_atomic(&dir.join(MANIFEST_FILE), text.as_bytes())?;
    let recorded = json!({
        "checked_at": unix_now(),
        "url": manifest_url,
    });
    let recorded = serde_json::to_string_pretty(&recorded).map_err(|error| error.to_string())?;
    write_atomic(
        &dir.join(UPDATE_STATE_FILE),
        format!("{recorded}\n").as_bytes(),
    )?;
    state.catalog = catalog_from(&files);
    log::info!("Filter lists are up to date ({} files)", files.len());
    Ok(())
}

/// A list file lives next to the manifest named in the user config.
fn list_url(manifest: &str, name: &str) -> Result<String, String> {
    let mut url = url::Url::parse(manifest).map_err(|error| error.to_string())?;
    if url.scheme() != "https" {
        return Err("list update url must be https".to_owned());
    }
    url.path_segments_mut()
        .map_err(|_| "list update url has no path".to_owned())?
        .pop()
        .push(name);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

fn https_get(url: &str) -> Result<Vec<u8>, String> {
    let mut current = url.to_owned();
    for _ in 0..5 {
        let parsed = url::Url::parse(&current).map_err(|error| error.to_string())?;
        if parsed.scheme() != "https" {
            return Err(format!("refusing non-https url {current}"));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| format!("url has no host: {current}"))?
            .to_owned();
        let port = parsed.port_or_known_default().unwrap_or(443);
        let mut path = parsed.path().to_owned();
        if path.is_empty() {
            path.push('/');
        }
        if let Some(query) = parsed.query() {
            path.push('?');
            path.push_str(query);
        }
        let response = https_exchange(&host, port, &path)?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            let location = response
                .location
                .ok_or_else(|| "redirect had no location".to_owned())?;
            current = if location.starts_with("https://") || location.starts_with("http://") {
                location
            } else if let Some(rest) = location.strip_prefix("//") {
                format!("https://{rest}")
            } else if location.starts_with('/') {
                format!("https://{host}{location}")
            } else {
                return Err(format!("cannot follow redirect to {location}"));
            };
            continue;
        }
        if response.status != 200 {
            return Err(format!("HTTP {} for {current}", response.status));
        }
        return Ok(response.body);
    }
    Err("too many redirects".to_owned())
}

struct HttpResponse {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

fn https_exchange(host: &str, port: u16, path: &str) -> Result<HttpResponse, String> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|_| format!("bad host {host}"))?;
    let mut connection = rustls::ClientConnection::new(Arc::new(config), server_name)
        .map_err(|error| error.to_string())?;
    let address = (host, port)
        .to_socket_addrs()
        .map_err(|error| error.to_string())?
        .next()
        .ok_or_else(|| format!("no address for {host}"))?;
    let mut tcp = TcpStream::connect_timeout(&address, Duration::from_secs(20))
        .map_err(|error| error.to_string())?;
    tcp.set_read_timeout(Some(Duration::from_secs(60))).ok();
    tcp.set_write_timeout(Some(Duration::from_secs(30))).ok();
    let mut tls = rustls::Stream::new(&mut connection, &mut tcp);
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Aether\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    read_http_message(&mut tls)
}

fn read_http_message(stream: &mut impl Read) -> Result<HttpResponse, String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if buffer.len() > MAX_DOWNLOAD_BYTES {
            return Err("response is too large".to_owned());
        }
        let read = read_some(stream, &mut chunk)?;
        if read == 0 {
            return Err("connection closed before the response headers".to_owned());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
    };
    let header_text = std::str::from_utf8(&buffer[..header_end])
        .map_err(|_| "response headers are not utf-8".to_owned())?;
    let mut lines = header_text.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| "response has no status".to_owned())?;
    let mut content_length = None;
    let mut chunked = false;
    let mut location = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse().ok();
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        } else if name.eq_ignore_ascii_case("location") {
            location = Some(value.to_owned());
        }
    }
    let mut body = buffer[header_end + 4..].to_vec();
    if chunked {
        body = read_chunked(stream, body)?;
    } else if let Some(length) = content_length {
        if length > MAX_DOWNLOAD_BYTES {
            return Err("response is too large".to_owned());
        }
        while body.len() < length {
            let read = read_some(stream, &mut chunk)?;
            if read == 0 {
                return Err("connection closed before the body finished".to_owned());
            }
            body.extend_from_slice(&chunk[..read]);
            if body.len() > MAX_DOWNLOAD_BYTES {
                return Err("response is too large".to_owned());
            }
        }
        body.truncate(length);
    } else {
        loop {
            let read = read_some(stream, &mut chunk)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
            if body.len() > MAX_DOWNLOAD_BYTES {
                return Err("response is too large".to_owned());
            }
        }
    }
    Ok(HttpResponse {
        status,
        location,
        body,
    })
}

fn read_some(stream: &mut impl Read, buffer: &mut [u8]) -> Result<usize, String> {
    match stream.read(buffer) {
        Ok(read) => Ok(read),
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => read_some(stream, buffer),
        Err(error) => Err(error.to_string()),
    }
}

fn read_chunked(stream: &mut impl Read, mut pending: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    let mut scratch = [0u8; 8192];
    loop {
        let line = read_chunk_line(stream, &mut pending, &mut scratch)?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| "bad chunk size".to_owned())?;
        if size == 0 {
            return Ok(body);
        }
        if body.len().saturating_add(size) > MAX_DOWNLOAD_BYTES {
            return Err("response is too large".to_owned());
        }
        while pending.len() < size + 2 {
            let read = read_some(stream, &mut scratch)?;
            if read == 0 {
                return Err("connection closed inside a chunk".to_owned());
            }
            pending.extend_from_slice(&scratch[..read]);
        }
        body.extend_from_slice(&pending[..size]);
        pending.drain(..size + 2);
    }
}

fn read_chunk_line(
    stream: &mut impl Read,
    pending: &mut Vec<u8>,
    scratch: &mut [u8],
) -> Result<String, String> {
    loop {
        if let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(&pending[..end]).trim().to_owned();
            pending.drain(..=end);
            return Ok(line);
        }
        let read = read_some(stream, scratch)?;
        if read == 0 {
            return Err("connection closed inside a chunk header".to_owned());
        }
        pending.extend_from_slice(&scratch[..read]);
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;

    use super::*;

    fn fixed_catalog(ids: &[&str]) -> Vec<PublishedList> {
        ids.iter()
            .map(|id| PublishedList {
                id: (*id).to_owned(),
                label: label_for(id),
            })
            .collect()
    }

    fn response(page: &ContentFilterPage, query: Option<&str>) -> Value {
        serde_json::from_str(&block_on(page.handle_request(query))).unwrap()
    }

    fn temp_dir() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "aether-filter-settings-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saving_the_list_preserves_extra_filter_files() {
        let dir = temp_dir();
        fs::write(
            dir.join(CONFIG_FILE),
            "{ \"enabled\": true, \"filter_lists\": [\"extra.txt\"], \"whitelist_domains\": [\"ok.example\"] }\n",
        )
        .unwrap();

        save_settings(
            &dir,
            true,
            "ads.example\nhttps://tracker.example/pixel\n",
            None,
            None,
            &[],
        )
        .unwrap();

        let stored: Value =
            serde_json::from_str(&fs::read_to_string(dir.join(CONFIG_FILE)).unwrap()).unwrap();
        assert_eq!(stored["privacy.trackingprotection.enabled"], true);
        assert_eq!(stored["urlclassifier.trackingTable"][0], "extra.txt");
        assert_eq!(
            stored["urlclassifier.trackingWhitelistTable"][0],
            "ok.example"
        );
        assert!(stored.get("enabled").is_none());
        assert_eq!(stored["urlclassifier.updateURL"], DEFAULT_UPDATE_URL);
        assert_eq!(
            fs::read_to_string(dir.join(BLOCKLIST_FILE)).unwrap(),
            "ads.example\nhttps://tracker.example/pixel\n"
        );

        fs::write(
            dir.join(CONFIG_FILE),
            format!(
                "{{ \"urlclassifier.updateURL\": \"https://lists.example/manifest.json\", \"urlclassifier.trackingTable\": [\"extra.txt\"], \"urlclassifier.trackingWhitelistTable\": [\"ok.example\"], \"privacy.trackingprotection.enabled\": true }}\n"
            ),
        )
        .unwrap();
        save_settings(&dir, true, "ads.example\n", None, None, &[]).unwrap();
        let kept: Value =
            serde_json::from_str(&fs::read_to_string(dir.join(CONFIG_FILE)).unwrap()).unwrap();
        assert_eq!(
            kept["urlclassifier.updateURL"],
            "https://lists.example/manifest.json"
        );

        let loaded = load_settings(&dir);
        assert!(loaded.enabled);
        assert!(loaded.blocklist.contains("ads.example"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_request_updates_the_installed_profile() {
        let dir = temp_dir();
        let (service, page) = start_service(Some(dir.clone()), Some(Vec::new()), false);
        let value = response(&page, Some("enabled=false&blocklist=blocked.example"));
        assert_eq!(value["enabled"], false);
        assert_eq!(value["blocklist"], "blocked.example\n");
        assert_eq!(value["updateUrl"], DEFAULT_UPDATE_URL);
        assert!(value.get("error").is_none());

        let again = response(&page, None);
        assert_eq!(again["enabled"], false);
        assert_eq!(again["blocklist"], "blocked.example\n");
        drop(page);
        drop(service);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn checking_a_predefined_list_points_at_the_cache_folder() {
        let dir = temp_dir();
        let cache = filter_lists_dir();
        fs::write(
            dir.join(CONFIG_FILE),
            "{ \"urlclassifier.trackingTable\": [\"custom.txt\", \"ads.txt\"] }\n",
        )
        .unwrap();

        let catalog = fixed_catalog(&["ads.txt", "privacy.txt"]);
        save_settings(
            &dir,
            true,
            "",
            Some(&selected_lists("ads.txt,nope.txt", &catalog)),
            None,
            &catalog,
        )
        .unwrap();

        let stored: Value =
            serde_json::from_str(&fs::read_to_string(dir.join(CONFIG_FILE)).unwrap()).unwrap();
        assert_eq!(stored["urlclassifier.trackingTable"][0], "custom.txt");
        assert_eq!(
            stored["urlclassifier.trackingTable"][1],
            cache.join("ads.txt").to_string_lossy().as_ref()
        );
        assert_eq!(
            stored["urlclassifier.trackingTable"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let (service, page) = start_service(Some(dir.clone()), Some(catalog), false);
        let body = response(&page, None);
        assert_eq!(body["lists"][0]["id"], "ads.txt");
        assert_eq!(body["lists"][0]["name"], "Ads");
        assert_eq!(body["lists"][0]["enabled"], true);
        assert_eq!(body["lists"][1]["id"], "privacy.txt");
        assert_eq!(body["lists"][1]["enabled"], false);
        drop(page);
        drop(service);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_manifest_lists_the_files_the_menu_can_offer() {
        let files = parse_manifest(
            r#"{
                "files": {
                    "hosts.txt": { "sha256": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" },
                    "ads.txt": { "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" },
                    "../secret.txt": { "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc" },
                    "privacy.txt": { "sha256": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd" }
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            files
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>(),
            vec!["ads.txt", "privacy.txt", "hosts.txt"]
        );
        assert!(parse_manifest(r#"{ "files": { "ads.txt": {} } }"#).is_err());
    }

    #[test]
    fn a_check_is_due_six_hours_after_the_last_one() {
        assert!(check_is_due(None, 1_000));
        assert!(!check_is_due(Some(1_000), 1_000 + UPDATE_INTERVAL_SECS - 1));
        assert!(check_is_due(Some(1_000), 1_000 + UPDATE_INTERVAL_SECS));
    }

    #[test]
    fn list_files_are_fetched_next_to_the_configured_manifest() {
        let url = list_url("https://lists.example/dist/manifest.json", "ads.txt").unwrap();
        assert_eq!(url, "https://lists.example/dist/ads.txt");
        assert!(accept_update_url("http://lists.example/manifest.json").is_err());
        assert_eq!(
            accept_update_url("  https://lists.example/manifest.json  ").unwrap(),
            "https://lists.example/manifest.json"
        );
    }

    #[test]
    fn a_matching_hash_skips_a_rewrite() {
        let dir = temp_dir();
        let path = dir.join("ads.txt");
        fs::write(&path, b"||ads.example^\n").unwrap();
        let digest = sha256_hex(b"||ads.example^\n");
        assert!(hash_matches(&path, &digest));
        assert!(!hash_matches(&path, &"ab".repeat(32)));
        let _ = fs::remove_dir_all(&dir);
    }
}
