/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! OS, architecture, and User-Agent values exposed to web content.
//!
//! When fingerprinting protection is on, or the user asks for a generic OS
//! label, these values collapse to a platform bucket such as `Linux` instead of
//! the host architecture and system version.

use crate::prefs::{self, Preferences, UserAgentPlatform};

/// Pref value that asks websites to see a generic platform bucket.
pub const OS_IDENTIFICATION_GENERIC: &str = "generic";
/// Pref value that asks websites to see architecture and the current UA.
pub const OS_IDENTIFICATION_DETAILED: &str = "detailed";

/// Whether web content should see a generic platform bucket.
pub fn os_identification_is_generic() -> bool {
    os_identification_is_generic_for(&prefs::get())
}

/// Whether the given preferences ask for a generic platform bucket.
pub fn os_identification_is_generic_for(preferences: &Preferences) -> bool {
    preferences.privacy_fingerprinting_protection_enabled ||
        preferences
            .privacy_os_identification
            .eq_ignore_ascii_case(OS_IDENTIFICATION_GENERIC)
}

/// User-Agent sent on HTTP requests and returned by `navigator.userAgent`.
pub fn effective_user_agent() -> String {
    effective_user_agent_for(&prefs::get())
}

/// User-Agent for the given preferences.
pub fn effective_user_agent_for(preferences: &Preferences) -> String {
    if os_identification_is_generic_for(preferences) {
        generic_user_agent_string()
    } else {
        preferences.user_agent.clone()
    }
}

/// `navigator.platform` for the current identification mode.
pub fn navigator_platform() -> &'static str {
    navigator_platform_for(&prefs::get())
}

/// `navigator.platform` for the given preferences.
pub fn navigator_platform_for(preferences: &Preferences) -> &'static str {
    if os_identification_is_generic_for(preferences) {
        generic_platform()
    } else {
        detailed_platform()
    }
}

/// Generic platform bucket named in the AET-78 definition of done.
pub fn generic_platform() -> &'static str {
    if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else if cfg!(target_env = "ohos") {
        "OpenHarmony"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Linux"
    }
}

/// Platform string used when the user asks for a detailed OS label.
///
/// This keeps the historical Servo values. Architecture still appears in the
/// detailed User-Agent string.
pub fn detailed_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "Win32"
    } else if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else {
        "Linux"
    }
}

/// User-Agent that names only the platform bucket, with no OS version or CPU.
pub fn generic_user_agent_string() -> String {
    const SERVO_VERSION: &str = env!("CARGO_PKG_VERSION");
    match UserAgentPlatform::default() {
        UserAgentPlatform::Desktop if cfg!(target_os = "windows") => {
            format!("Mozilla/5.0 (Windows; rv:153.0) Servo/{SERVO_VERSION} Firefox/153.0")
        },
        UserAgentPlatform::Desktop if cfg!(target_os = "macos") => {
            format!("Mozilla/5.0 (Macintosh; rv:153.0) Servo/{SERVO_VERSION} Firefox/153.0")
        },
        UserAgentPlatform::Desktop => {
            format!("Mozilla/5.0 (X11; Linux; rv:153.0) Servo/{SERVO_VERSION} Firefox/153.0")
        },
        UserAgentPlatform::Android => {
            format!("Mozilla/5.0 (Android; Mobile; rv:153.0) Servo/{SERVO_VERSION} Firefox/153.0")
        },
        UserAgentPlatform::OpenHarmony => format!(
            "Mozilla/5.0 (OpenHarmony; Mobile; rv:153.0) Servo/{SERVO_VERSION} Firefox/153.0"
        ),
        UserAgentPlatform::Ios => format!(
            "Mozilla/5.0 (iPhone; CPU iPhone OS like Mac OS X; rv:153.0) Servo/{SERVO_VERSION} Firefox/153.0"
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::env::consts::ARCH;

    use super::*;

    #[test]
    fn default_identification_keeps_the_detailed_user_agent() {
        let prefs = Preferences::default();
        assert_eq!(effective_user_agent_for(&prefs), prefs.user_agent);
        assert!(!os_identification_is_generic_for(&prefs));
        assert_eq!(navigator_platform_for(&prefs), detailed_platform());
    }

    #[test]
    fn generic_identification_hides_architecture_and_os_version() {
        let mut prefs = Preferences::default();
        prefs.privacy_os_identification = OS_IDENTIFICATION_GENERIC.to_owned();

        assert!(os_identification_is_generic_for(&prefs));
        let user_agent = effective_user_agent_for(&prefs);
        assert_eq!(user_agent, generic_user_agent_string());
        assert!(!user_agent.contains(ARCH));
        assert!(!user_agent.contains("Windows NT"));
        assert!(!user_agent.contains("Mac OS X 10"));
        assert!(!user_agent.contains("Android 10"));
        assert_eq!(navigator_platform_for(&prefs), generic_platform());
    }

    #[test]
    fn fingerprinting_protection_forces_the_generic_bucket() {
        let mut prefs = Preferences::default();
        prefs.privacy_fingerprinting_protection_enabled = true;
        prefs.privacy_os_identification = OS_IDENTIFICATION_DETAILED.to_owned();

        assert!(os_identification_is_generic_for(&prefs));
        assert_eq!(
            effective_user_agent_for(&prefs),
            generic_user_agent_string()
        );
        assert_eq!(navigator_platform_for(&prefs), generic_platform());
    }

    #[test]
    fn generic_linux_bucket_is_the_word_linux() {
        if cfg!(all(
            not(target_os = "android"),
            not(target_os = "ios"),
            not(target_os = "macos"),
            not(target_os = "windows"),
            not(target_env = "ohos")
        )) {
            assert_eq!(generic_platform(), "Linux");
            assert!(generic_user_agent_string().contains("X11; Linux;"));
            assert!(!generic_user_agent_string().contains(&format!("Linux {ARCH}")));
        }
    }
}
