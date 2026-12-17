//! Public resolver output, metadata, and typed failure models.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A single resolved downloadable file produced by a Lua hoster script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolverItem {
    /// Sanitized filename safe for Windows and POSIX filesystems.
    pub filename: String,
    /// Direct download URL returned by the hoster resolver.
    pub url: String,
    /// Optional expected file size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Optional required HTTP headers for the direct download.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Optional folder/group name used to group multi-item packages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// Typed failure classification emitted by resolver scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResolverFailureKind {
    /// Host unreachable, file removed, or transient upstream outage.
    Offline,
    /// Host requires login/authentication for this resource.
    LoginRequired,
    /// Host returned a CAPTCHA or anti-bot challenge.
    CaptchaRequired,
    /// Host throttled the request or anonymous quota was exhausted.
    RateLimited,
    /// Host is reachable but the link format or state is unsupported.
    Unsupported,
}

impl ResolverFailureKind {
    /// Stable PascalCase string representation used in Lua output tables.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Offline => "Offline",
            Self::LoginRequired => "LoginRequired",
            Self::CaptchaRequired => "CaptchaRequired",
            Self::RateLimited => "RateLimited",
            Self::Unsupported => "Unsupported",
        }
    }
}

impl fmt::Display for ResolverFailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ResolverFailureKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "Offline" => Ok(Self::Offline),
            "LoginRequired" => Ok(Self::LoginRequired),
            "CaptchaRequired" => Ok(Self::CaptchaRequired),
            "RateLimited" => Ok(Self::RateLimited),
            "Unsupported" => Ok(Self::Unsupported),
            other => Err(format!("unknown resolver failure kind: {other}")),
        }
    }
}

/// Typed failure returned by a resolver script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolverFailure {
    /// Failure category.
    pub kind: ResolverFailureKind,
    /// Human-readable detail message.
    pub message: String,
}

/// Result of running a resolver script (`resolve(url, ctx)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolverOutput {
    /// Resolved downloadable item(s).
    Items(Vec<ResolverItem>),
    /// Typed failure explaining why resolution failed.
    Failure(ResolverFailure),
}

/// Script metadata declared by `meta = { id, version, domains }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolverMeta {
    /// Stable resolver identifier (e.g., `"mediafire"`).
    pub id: String,
    /// Resolver script version string.
    pub version: String,
    /// Domains this resolver claims to handle.
    pub domains: Vec<String>,
}
