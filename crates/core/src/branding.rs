//! Application-wide branding constants for ObserverDL.

/// Display name of the application.
pub const APP_NAME: &str = "ObserverDL";

/// Lowercase slug used for directories and identifiers.
pub const APP_SLUG: &str = "observerdl";

/// GitHub repository (`owner/name`) for release metadata.
pub const GITHUB_REPO: &str = "Crvzs/ObserverDL";

/// Default HTTP `User-Agent` header sent by the download engine.
pub const DEFAULT_USER_AGENT: &str = concat!("ObserverDL/", env!("CARGO_PKG_VERSION"));
