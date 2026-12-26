/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Fingerprinting protection and OS identification preferences.
//!
//! Firefox stores related values in the profile prefs:
//! - `privacy.resistFingerprinting`
//!
//! Aether keeps the fingerprinting toggle and the OS identification choice in
//! plain JSON at `{config_dir}/privacy.json`. Changes from
//! `about:settings#privacy` are written back to that file and applied to the
//! engine preferences that shape `navigator.platform`, `navigator.userAgent`,
//! and the HTTP User-Agent header.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};
use servo::platform_identity::{self, OS_IDENTIFICATION_DETAILED, OS_IDENTIFICATION_GENERIC};
use servo::prefs;

/// User settings file, next to `prefs.json` in the config directory.
pub(crate) const PRIVACY_SETTINGS_FILE: &str = "privacy.json";

const PREF_FINGERPRINTING: &str = "privacy.resistFingerprinting";
const PREF_OS_IDENTIFICATION: &str = "privacy.osIdentification";

/// How much OS information websites may read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OsIdentification {
    /// Platform bucket such as `Linux`.
    Generic,
    /// Architecture and the current User-Agent string.
    Detailed,
}

impl OsIdentification {
    fn as_pref_value(self) -> &'static str {
        match self {
            Self::Generic => OS_IDENTIFICATION_GENERIC,
            Self::Detailed => OS_IDENTIFICATION_DETAILED,
        }
    }

    fn parse(value: &str) -> Result<Self, String> {
        match value {
            OS_IDENTIFICATION_GENERIC => Ok(Self::Generic),
            OS_IDENTIFICATION_DETAILED => Ok(Self::Detailed),
            _ => Err("Unknown OS identification setting".to_owned()),
        }
    }
}

/// Privacy preferences for this profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PrivacySettings {
    pub fingerprinting_protection: bool,
    pub os_identification: OsIdentification,
}

impl Default for PrivacySettings {
    fn default() -> Self {
        Self {
            fingerprinting_protection: false,
            os_identification: OsIdentification::Detailed,
        }
    }
}

impl PrivacySettings {
    /// Identification actually applied. Protection always uses the generic bucket.
    pub(crate) fn effective_os_identification(&self) -> OsIdentification {
        if self.fingerprinting_protection {
            OsIdentification::Generic
        } else {
            self.os_identification
        }
    }
}

struct InstalledPrivacySettings {
    config_dir: Option<PathBuf>,
    settings: PrivacySettings,
}

static INSTALLED: Mutex<Option<InstalledPrivacySettings>> = Mutex::new(None);

/// Remember the settings loaded at startup so `about:settings#privacy` can
/// change them.
pub(crate) fn install_privacy_settings(config_dir: Option<PathBuf>, settings: PrivacySettings) {
    *INSTALLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(InstalledPrivacySettings {
        config_dir,
        settings,
    });
}

/// Copy privacy settings onto the engine preferences used at startup.
pub(crate) fn apply_privacy_settings_to_preferences(
    preferences: &mut servo::Preferences,
    settings: &PrivacySettings,
) {
    preferences.privacy_fingerprinting_protection_enabled = settings.fingerprinting_protection;
    preferences.privacy_os_identification = settings
        .effective_os_identification()
        .as_pref_value()
        .to_owned();
}

fn apply_privacy_prefs(settings: &PrivacySettings) {
    let mut preferences = prefs::get().clone();
    apply_privacy_settings_to_preferences(&mut preferences, settings);
    prefs::set(preferences);
}

/// Answer `about:privacy`. A query string applies one change and saves it.
pub(crate) fn handle_privacy_request(query: Option<&str>) -> String {
    let mut installed = INSTALLED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(state) = installed.as_mut() else {
        return api_json(&PrivacySettings::default(), None);
    };

    let mut error = None;
    if let Some(query) = query.filter(|query| !query.is_empty()) {
        let params: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let mut updated = state.settings.clone();
        match apply_privacy_change(&mut updated, &params) {
            Ok(()) => match state
                .config_dir
                .as_deref()
                .map(|dir| save_privacy_settings(dir, &updated))
                .transpose()
            {
                Ok(_) => {
                    apply_privacy_prefs(&updated);
                    state.settings = updated;
                },
                Err(save_error) => error = Some(save_error),
            },
            Err(change_error) => error = Some(change_error),
        }
    }

    api_json(&state.settings, error.as_deref())
}

/// Load `privacy.json` from `config_dir`.
///
/// A missing directory, a missing file, or a file that cannot be read falls
/// back to [`PrivacySettings::default`].
pub(crate) fn load_privacy_settings(config_dir: Option<&Path>) -> PrivacySettings {
    let Some(config_dir) = config_dir else {
        return PrivacySettings::default();
    };
    let path = config_dir.join(PRIVACY_SETTINGS_FILE);
    if !path.exists() {
        return PrivacySettings::default();
    }

    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            log::warn!("Could not read {}: {error}", path.display());
            return PrivacySettings::default();
        },
    };
    match parse_privacy_settings(&text) {
        Ok(settings) => settings,
        Err(error) => {
            log::warn!(
                "Could not parse {}: {error}. Using default privacy settings.",
                path.display()
            );
            PrivacySettings::default()
        },
    }
}

/// Parse a `privacy.json` document. Missing keys keep fingerprinting protection
/// off and a detailed OS label.
pub(crate) fn parse_privacy_settings(json: &str) -> Result<PrivacySettings, String> {
    let value: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let Some(object) = value.as_object() else {
        return Err("privacy settings must be a JSON object".to_owned());
    };

    let fingerprinting_protection = object
        .get(PREF_FINGERPRINTING)
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let os_identification = match object.get(PREF_OS_IDENTIFICATION).and_then(Value::as_str) {
        Some(value) => OsIdentification::parse(value).unwrap_or(OsIdentification::Detailed),
        None => OsIdentification::Detailed,
    };

    Ok(PrivacySettings {
        fingerprinting_protection,
        os_identification,
    })
}

fn apply_privacy_change(
    settings: &mut PrivacySettings,
    params: &[(String, String)],
) -> Result<(), String> {
    let value = |key: &str| {
        params
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };

    let mut applied = false;
    if let Some(flag) = value("fingerprintingProtection") {
        applied = true;
        settings.fingerprinting_protection = parse_bool(flag)?;
        if settings.fingerprinting_protection {
            settings.os_identification = OsIdentification::Generic;
        }
    }
    if let Some(mode) = value("osIdentification") {
        applied = true;
        let identification = OsIdentification::parse(mode)?;
        if settings.fingerprinting_protection && identification == OsIdentification::Detailed {
            return Err(
                "Turn off fingerprinting protection to show detailed OS information".to_owned(),
            );
        }
        settings.os_identification = identification;
    }

    if applied {
        Ok(())
    } else {
        Err("Unknown privacy settings request".to_owned())
    }
}

fn parse_bool(value: &str) -> Result<bool, String> {
    match value {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!("Expected true or false, got {value}")),
    }
}

fn save_privacy_settings(config_dir: &Path, settings: &PrivacySettings) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(&settings_value(settings))
        .map_err(|error| error.to_string())?;
    fs::write(config_dir.join(PRIVACY_SETTINGS_FILE), format!("{text}\n"))
        .map_err(|error| error.to_string())
}

fn settings_value(settings: &PrivacySettings) -> Value {
    let mut object = Map::new();
    object.insert(
        PREF_FINGERPRINTING.into(),
        Value::Bool(settings.fingerprinting_protection),
    );
    object.insert(
        PREF_OS_IDENTIFICATION.into(),
        Value::String(settings.os_identification.as_pref_value().to_owned()),
    );
    Value::Object(object)
}

fn api_json(settings: &PrivacySettings, error: Option<&str>) -> String {
    let effective = settings.effective_os_identification();
    let mut value = serde_json::json!({
        "fingerprintingProtection": settings.fingerprinting_protection,
        "osIdentification": settings.os_identification.as_pref_value(),
        "effectiveOsIdentification": effective.as_pref_value(),
        "genericPlatform": platform_identity::generic_platform(),
        "detailedPlatform": platform_identity::detailed_platform(),
        "genericUserAgent": platform_identity::generic_user_agent_string(),
        "detailedUserAgent": prefs::get().user_agent,
        "platform": platform_identity::navigator_platform(),
        "userAgent": platform_identity::effective_user_agent(),
    });
    if let Some(error) = error {
        value["error"] = Value::String(error.to_owned());
    }
    serde_json::to_string(&value)
        .unwrap_or_else(|_| "{\"error\":\"Could not encode privacy settings\"}".to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn temp_config_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aether-privacy-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp config dir");
        dir
    }

    #[test]
    fn defaults_keep_detailed_os_identification() {
        let settings = PrivacySettings::default();
        assert!(!settings.fingerprinting_protection);
        assert_eq!(settings.os_identification, OsIdentification::Detailed);
        assert_eq!(
            settings.effective_os_identification(),
            OsIdentification::Detailed
        );
    }

    #[test]
    fn stored_generic_and_protection_values_round_trip() {
        let parsed = parse_privacy_settings(
            r#"{
                "privacy.resistFingerprinting": true,
                "privacy.osIdentification": "generic"
            }"#,
        )
        .unwrap();
        assert!(parsed.fingerprinting_protection);
        assert_eq!(parsed.os_identification, OsIdentification::Generic);
        assert_eq!(
            parsed.effective_os_identification(),
            OsIdentification::Generic
        );

        let detailed =
            parse_privacy_settings(r#"{ "privacy.osIdentification": "detailed" }"#).unwrap();
        assert!(!detailed.fingerprinting_protection);
        assert_eq!(detailed.os_identification, OsIdentification::Detailed);
    }

    #[test]
    fn protection_forces_generic_identification() {
        let mut settings = PrivacySettings::default();
        apply_privacy_change(
            &mut settings,
            &[("fingerprintingProtection".into(), "true".into())],
        )
        .unwrap();
        assert!(settings.fingerprinting_protection);
        assert_eq!(settings.os_identification, OsIdentification::Generic);
        assert!(
            apply_privacy_change(
                &mut settings,
                &[("osIdentification".into(), "detailed".into())],
            )
            .is_err()
        );
    }

    #[test]
    fn user_can_choose_generic_or_detailed_identification() {
        let mut settings = PrivacySettings::default();
        apply_privacy_change(
            &mut settings,
            &[("osIdentification".into(), "generic".into())],
        )
        .unwrap();
        assert_eq!(settings.os_identification, OsIdentification::Generic);
        apply_privacy_change(
            &mut settings,
            &[("osIdentification".into(), "detailed".into())],
        )
        .unwrap();
        assert_eq!(settings.os_identification, OsIdentification::Detailed);
    }

    #[test]
    fn changes_are_saved_with_privacy_pref_names() {
        let dir = temp_config_dir("save");
        let mut settings = PrivacySettings::default();
        apply_privacy_change(
            &mut settings,
            &[
                ("fingerprintingProtection".into(), "true".into()),
                ("osIdentification".into(), "generic".into()),
            ],
        )
        .unwrap();
        save_privacy_settings(&dir, &settings).unwrap();

        let loaded = load_privacy_settings(Some(&dir));
        assert!(loaded.fingerprinting_protection);
        assert_eq!(loaded.os_identification, OsIdentification::Generic);

        let text = fs::read_to_string(dir.join(PRIVACY_SETTINGS_FILE)).unwrap();
        assert!(text.contains("\"privacy.resistFingerprinting\": true"));
        assert!(text.contains("\"privacy.osIdentification\": \"generic\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_uses_defaults_and_rejects_unknown_values() {
        assert!(!load_privacy_settings(None).fingerprinting_protection);
        let missing = temp_config_dir("missing");
        assert_eq!(
            load_privacy_settings(Some(&missing)).os_identification,
            OsIdentification::Detailed
        );
        let _ = fs::remove_dir_all(&missing);

        let mut settings = PrivacySettings::default();
        assert!(
            apply_privacy_change(
                &mut settings,
                &[("osIdentification".into(), "random".into())],
            )
            .is_err()
        );
        assert_eq!(settings.os_identification, OsIdentification::Detailed);
    }

    #[test]
    fn applying_settings_updates_engine_preferences() {
        let mut preferences = servo::Preferences::default();
        let settings = PrivacySettings {
            fingerprinting_protection: true,
            os_identification: OsIdentification::Detailed,
        };
        apply_privacy_settings_to_preferences(&mut preferences, &settings);
        assert!(preferences.privacy_fingerprinting_protection_enabled);
        assert_eq!(
            preferences.privacy_os_identification,
            OS_IDENTIFICATION_GENERIC
        );
    }
}
