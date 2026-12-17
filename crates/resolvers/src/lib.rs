//! Locked-down Lua hoster resolvers, Ed25519 signed bundles, and on-demand media tools.

pub mod bundle;
pub mod embedded;
mod host_http;
pub mod manifest;
pub mod registry;
pub mod sandbox;
pub mod tools;
pub mod types;
pub mod ytdlp;

pub use bundle::{
    build_bundle_tarball, extract_bundle_scripts, install_verified_bundle, BundleError,
    BundleUpdater, BundleUpdaterConfig, UpdateOutcome, VerifiedManifest, DEFAULT_BUNDLE_BASE_URL,
};
pub use embedded::{embedded_manifest, embedded_script_source, EMBEDDED_MANIFEST_JSON};
pub use manifest::{
    compiled_public_key, encode_signature_hex, is_known_insecure_public_key, is_lgpl_license,
    parse_signing_key, parse_verifying_key, sha256_hex, sign_manifest_bytes, validate_script_path,
    validate_tool_url, verify_manifest_bytes, verifying_key_hex, ManifestError, ManifestPolicy,
    ScriptEntry, SignedManifest, ToolEntry, EMBEDDED_PUBLIC_KEY_HEX, EMPTY_SHA256_HEX,
    KNOWN_INSECURE_PUBLIC_KEY_HEXES,
};
pub use registry::{ResolverEntry, ResolverError, ResolverRegistry, ScriptSource};
pub use sandbox::{LuaSandbox, LuaScript, SandboxConfig, SandboxError};
pub use tools::{
    InstallOptions, InstallReport, MediaToolManager, ResolvedTool, ToolError, ToolKind,
    ToolOrigin,
};
pub use types::{
    ResolverFailure, ResolverFailureKind, ResolverItem, ResolverMeta, ResolverOutput,
};
pub use ytdlp::{is_video_url, YtDlpBackend, YtDlpPreset, YtDlpProbeResult};
