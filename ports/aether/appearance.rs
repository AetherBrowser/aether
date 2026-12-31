/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Appearance preferences: follow the system theme, or force light or dark.
//!
//! Stored at `{config_dir}/appearance.json`. Changes from `about:settings#appearance`
//! are written back to that file.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
#[cfg(all(unix, not(target_os = "macos")))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(all(unix, not(target_os = "macos")))]
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use servo::EventLoopWaker;

/// User settings file, next to `prefs.json` in the config directory.
pub(crate) const APPEARANCE_SETTINGS_FILE: &str = "appearance.json";

const PREF_THEME: &str = "theme";

/// How the browser chrome and pages choose light or dark.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum ThemePreference {
    /// Follow the operating system.
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    /// Resolves this preference against the current system theme.
    pub(crate) fn resolve(self, system_dark: bool) -> servo::Theme {
        match self {
            Self::System if system_dark => servo::Theme::Dark,
            Self::System => servo::Theme::Light,
            Self::Light => servo::Theme::Light,
            Self::Dark => servo::Theme::Dark,
        }
    }
}

/// Appearance preferences for this profile.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct AppearanceSettings {
    pub theme: ThemePreference,
}

struct InstalledAppearanceSettings {
    config_dir: Option<PathBuf>,
    settings: AppearanceSettings,
}

static INSTALLED: Mutex<Option<InstalledAppearanceSettings>> = Mutex::new(None);
static WAKER: Mutex<Option<Box<dyn EventLoopWaker>>> = Mutex::new(None);

/// Remember the settings loaded at startup so `about:settings#appearance` and
/// the chrome share one copy.
pub(crate) fn install_appearance_settings(
    config_dir: Option<PathBuf>,
    settings: AppearanceSettings,
) {
    *INSTALLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(InstalledAppearanceSettings {
        config_dir,
        settings,
    });
}

fn installed_or_default() -> AppearanceSettings {
    INSTALLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|state| state.settings)
        .unwrap_or_default()
}

/// Theme preference currently installed for this profile.
pub(crate) fn theme_preference() -> ThemePreference {
    installed_or_default().theme
}

/// Lets a theme change wake the event loop so windows can repaint.
pub(crate) fn set_appearance_waker(waker: Box<dyn EventLoopWaker>) {
    *WAKER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(waker);
    start_system_theme_watcher();
}

fn wake_event_loop() {
    if let Some(waker) = WAKER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
    {
        waker.wake();
    }
}

/// Resolved light or dark theme for `system_theme`.
///
/// winit reports the OS theme on Windows and macOS. On Linux it returns `None`
/// (X11 always, Wayland unless the window forced a theme), so System reads the
/// desktop color-scheme instead of treating that `None` as light.
pub(crate) fn resolved_theme(system_theme: Option<winit_theme_alias::Theme>) -> servo::Theme {
    theme_preference().resolve(system_is_dark(system_theme))
}

fn system_is_dark(system_theme: Option<winit_theme_alias::Theme>) -> bool {
    match system_theme {
        Some(winit_theme_alias::Theme::Dark) => true,
        Some(winit_theme_alias::Theme::Light) => false,
        None => os_prefers_dark(),
    }
}

fn os_prefers_dark() -> bool {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        cached_os_prefers_dark()
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        false
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn start_system_theme_watcher() {}

#[cfg(all(unix, not(target_os = "macos")))]
struct CachedOsTheme {
    prefers_dark: bool,
    checked_at: Option<Instant>,
}

#[cfg(all(unix, not(target_os = "macos")))]
static OS_THEME: Mutex<CachedOsTheme> = Mutex::new(CachedOsTheme {
    prefers_dark: false,
    checked_at: None,
});

#[cfg(all(unix, not(target_os = "macos")))]
static THEME_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

#[cfg(all(unix, not(target_os = "macos")))]
const OS_THEME_CACHE_TTL: Duration = Duration::from_millis(500);

#[cfg(all(unix, not(target_os = "macos")))]
fn cached_os_prefers_dark() -> bool {
    {
        let cache = OS_THEME
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if cache
            .checked_at
            .is_some_and(|checked_at| checked_at.elapsed() < OS_THEME_CACHE_TTL)
        {
            return cache.prefers_dark;
        }
    }
    refresh_os_prefers_dark()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn refresh_os_prefers_dark() -> bool {
    let prefers_dark = detect_os_prefers_dark();
    let mut cache = OS_THEME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache.prefers_dark = prefers_dark;
    cache.checked_at = Some(Instant::now());
    prefers_dark
}

/// Reads the desktop color-scheme. Portal first, then GNOME, then the GTK theme name.
#[cfg(all(unix, not(target_os = "macos")))]
fn detect_os_prefers_dark() -> bool {
    if let Some(prefers_dark) = portal_prefers_dark() {
        return prefers_dark;
    }
    if let Some(prefers_dark) = gnome_prefers_dark() {
        return prefers_dark;
    }
    gtk_theme_prefers_dark()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn portal_prefers_dark() -> Option<bool> {
    let output = std::process::Command::new("dbus-send")
        .args([
            "--reply-timeout=200",
            "--print-reply=literal",
            "--dest=org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Settings.Read",
            "string:org.freedesktop.appearance",
            "string:color-scheme",
        ])
        .output()
        .ok()?;
    parse_portal_color_scheme(&String::from_utf8_lossy(&output.stdout))
}

/// XDG portal: 1 prefers dark, 2 prefers light, 0 is no preference.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn parse_portal_color_scheme(stdout: &str) -> Option<bool> {
    match stdout.split_whitespace().last()? {
        "1" => Some(true),
        "2" => Some(false),
        _ => None,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn gnome_prefers_dark() -> Option<bool> {
    let output = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
        .ok()?;
    parse_gnome_color_scheme(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn parse_gnome_color_scheme(stdout: &str) -> Option<bool> {
    let value = stdout.trim().trim_matches('\'');
    match value {
        "prefer-dark" => Some(true),
        "prefer-light" => Some(false),
        _ => None,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn gtk_theme_prefers_dark() -> bool {
    if std::env::var("GTK_THEME")
        .ok()
        .is_some_and(|theme| theme.to_ascii_lowercase().contains("dark"))
    {
        return true;
    }
    std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "gtk-theme"])
        .output()
        .ok()
        .is_some_and(|output| {
            String::from_utf8_lossy(&output.stdout)
                .to_ascii_lowercase()
                .contains("dark")
        })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn start_system_theme_watcher() {
    if THEME_WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("system-theme".into())
        .spawn(|| {
            let mut last = refresh_os_prefers_dark();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let current = refresh_os_prefers_dark();
                if current != last {
                    last = current;
                    if theme_preference() == ThemePreference::System {
                        wake_event_loop();
                    }
                }
            }
        });
}

/// Answer `about:appearance`. A query string applies one change and saves it.
pub(crate) fn handle_appearance_request(query: Option<&str>) -> String {
    let mut installed = INSTALLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(state) = installed.as_mut() else {
        return api_json(&AppearanceSettings::default(), None);
    };

    let mut error = None;
    if let Some(query) = query.filter(|query| !query.is_empty()) {
        let params: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let mut updated = state.settings;
        match apply_appearance_change(&mut updated, &params) {
            Ok(()) => match state
                .config_dir
                .as_deref()
                .map(|dir| save_appearance_settings(dir, &updated))
                .transpose()
            {
                Ok(_) => {
                    state.settings = updated;
                    wake_event_loop();
                },
                Err(save_error) => error = Some(save_error),
            },
            Err(change_error) => error = Some(change_error),
        }
    }

    api_json(&state.settings, error.as_deref())
}

fn apply_appearance_change(
    settings: &mut AppearanceSettings,
    params: &[(String, String)],
) -> Result<(), String> {
    for (key, value) in params {
        match key.as_str() {
            "theme" => {
                settings.theme = ThemePreference::parse(value)
                    .ok_or_else(|| "Theme must be system, light, or dark".to_owned())?;
            },
            _ => return Err(format!("Unknown appearance setting: {key}")),
        }
    }
    Ok(())
}

/// Load `appearance.json` from `config_dir`.
pub(crate) fn load_appearance_settings(config_dir: Option<&Path>) -> AppearanceSettings {
    let Some(config_dir) = config_dir else {
        return AppearanceSettings::default();
    };
    let path = config_dir.join(APPEARANCE_SETTINGS_FILE);
    if !path.exists() {
        return AppearanceSettings::default();
    }

    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            log::warn!("Could not read {}: {error}", path.display());
            return AppearanceSettings::default();
        },
    };
    match parse_appearance_settings(&text) {
        Ok(settings) => settings,
        Err(error) => {
            log::warn!(
                "Could not parse {}: {error}. Using default appearance settings.",
                path.display()
            );
            AppearanceSettings::default()
        },
    }
}

fn parse_appearance_settings(json: &str) -> Result<AppearanceSettings, String> {
    let value: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let Some(object) = value.as_object() else {
        return Err("appearance settings must be a JSON object".to_owned());
    };
    let theme = object
        .get(PREF_THEME)
        .and_then(Value::as_str)
        .and_then(ThemePreference::parse)
        .unwrap_or_default();
    Ok(AppearanceSettings { theme })
}

fn save_appearance_settings(
    config_dir: &Path,
    settings: &AppearanceSettings,
) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(&settings_value(settings))
        .map_err(|error| error.to_string())?;
    fs::write(
        config_dir.join(APPEARANCE_SETTINGS_FILE),
        format!("{text}\n"),
    )
    .map_err(|error| error.to_string())
}

fn settings_value(settings: &AppearanceSettings) -> Value {
    let mut object = Map::new();
    object.insert(
        PREF_THEME.into(),
        Value::String(settings.theme.as_str().into()),
    );
    Value::Object(object)
}

fn api_json(settings: &AppearanceSettings, error: Option<&str>) -> String {
    let mut value = serde_json::json!({
        "theme": settings.theme.as_str(),
    });
    if let Some(error) = error {
        value["error"] = Value::String(error.to_owned());
    }
    serde_json::to_string(&value)
        .unwrap_or_else(|_| "{\"error\":\"Could not encode appearance settings\"}".to_owned())
}

/// Desktop uses winit's theme. Other platforms resolve System as light.
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
mod winit_theme_alias {
    pub(crate) use winit::window::Theme;
}

#[cfg(any(target_os = "android", target_env = "ohos"))]
mod winit_theme_alias {
    #[derive(Clone, Copy)]
    pub(crate) enum Theme {
        Dark,
        Light,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_follows_the_system() {
        assert_eq!(AppearanceSettings::default().theme, ThemePreference::System);
        assert_eq!(ThemePreference::System.resolve(false), servo::Theme::Light);
        assert_eq!(ThemePreference::System.resolve(true), servo::Theme::Dark);
        assert_eq!(ThemePreference::Light.resolve(true), servo::Theme::Light);
        assert_eq!(ThemePreference::Dark.resolve(false), servo::Theme::Dark);
    }

    #[test]
    fn appearance_json_round_trips_manual_themes() {
        let parsed = parse_appearance_settings(r#"{ "theme": "dark" }"#).unwrap();
        assert_eq!(parsed.theme, ThemePreference::Dark);
        let stored = settings_value(&parsed);
        assert_eq!(stored[PREF_THEME], "dark");
        assert_eq!(
            parse_appearance_settings("{}").unwrap().theme,
            ThemePreference::System
        );
    }

    #[test]
    fn portal_and_gnome_color_scheme_values_map_to_dark() {
        assert_eq!(
            parse_portal_color_scheme("   variant       variant          uint32 1\n"),
            Some(true)
        );
        assert_eq!(parse_portal_color_scheme("uint32 2"), Some(false));
        assert_eq!(parse_portal_color_scheme("uint32 0"), None);
        assert_eq!(parse_gnome_color_scheme("'prefer-dark'\n"), Some(true));
        assert_eq!(parse_gnome_color_scheme("'prefer-light'"), Some(false));
        assert_eq!(parse_gnome_color_scheme("'default'"), None);
    }
}
