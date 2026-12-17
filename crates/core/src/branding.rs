//! Application-wide branding constants for ObserverDL.

/// Display name of the application.
pub const APP_NAME: &str = "ObserverDL";

/// Lowercase slug used for directories and identifiers.
pub const APP_SLUG: &str = "observerdl";

/// GitHub repository (`owner/name`) for release metadata.
pub const GITHUB_REPO: &str = "Crvzs/ObserverDL";

/// Default HTTP `User-Agent` header sent by the download engine.
pub const DEFAULT_USER_AGENT: &str = concat!("ObserverDL/", env!("CARGO_PKG_VERSION"));

/// Native-messaging host identifier (`<vendor>.<APP_SLUG>`) used by browser manifests.
pub const NATIVE_HOST_NAME: &str = "xyz.crvzs.observerdl";

/// Fixed Firefox add-on identifier matching `browser_specific_settings.gecko.id`.
pub const FIREFOX_EXTENSION_ID: &str = "observerdl@crvzs.xyz";

/// Windows toast `AppUserModelID`, shared with the Start Menu shortcut created by the installer.
pub const APP_USER_MODEL_ID: &str = "ObserverDL.ObserverDL";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_host_name_is_derived_from_app_slug() {
        assert_eq!(NATIVE_HOST_NAME, format!("xyz.crvzs.{APP_SLUG}"));
        assert_eq!(APP_USER_MODEL_ID, format!("{APP_NAME}.{APP_NAME}"));
    }
}
