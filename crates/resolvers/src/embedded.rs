//! Compile-time embedded first-party resolver baseline.

use crate::manifest::{ManifestError, ManifestPolicy, SignedManifest};

/// Embedded baseline `resolvers/manifest.json` contents.
pub const EMBEDDED_MANIFEST_JSON: &str = include_str!("../../../resolvers/manifest.json");

/// Embedded baseline resolver scripts, keyed by manifest-relative path.
pub const EMBEDDED_SCRIPTS: &[(&str, &str)] = &[
    (
        "mediafire.lua",
        include_str!("../../../resolvers/mediafire.lua"),
    ),
    ("gofile.lua", include_str!("../../../resolvers/gofile.lua")),
    (
        "pixeldrain.lua",
        include_str!("../../../resolvers/pixeldrain.lua"),
    ),
    (
        "google_drive.lua",
        include_str!("../../../resolvers/google_drive.lua"),
    ),
    (
        "1fichier.lua",
        include_str!("../../../resolvers/1fichier.lua"),
    ),
];

/// Returns the embedded script source for a manifest-relative path, if present.
pub fn embedded_script_source(path: &str) -> Option<&'static str> {
    EMBEDDED_SCRIPTS
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(_, source)| *source)
}

/// Parses the embedded manifest using production manifest policy.
pub fn embedded_manifest() -> Result<SignedManifest, ManifestError> {
    SignedManifest::from_json_str(EMBEDDED_MANIFEST_JSON, ManifestPolicy::default())
}
