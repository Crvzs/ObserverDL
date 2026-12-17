//! LinkGrabber routing and staging helpers.
//!
//! Everything in this module is deterministic and offline: URLs are classified
//! locally, hoster links are resolved through the embedded Lua registry only
//! when explicitly staged, and failures produce typed badges and plain-English
//! status notes instead of leaking raw technical state into the UI.

use std::collections::BTreeMap;

use observerdl_core::model::{BackendKind, EphemeralRequestHeaders};
use observerdl_core::sanitize::sanitize_filename;
use observerdl_engine::mega::link::MegaLink;
use observerdl_resolvers::{
    is_video_url, ResolverFailureKind, ResolverItem, ResolverOutput, ResolverRegistry, YtDlpPreset,
};

use crate::snapshot::{Badge, SourceKind};

/// Local classification of a pasted HTTP(S) link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkClass {
    /// Public Mega folder link that expands into a grouped package.
    MegaFolder,
    /// Public Mega file link (or internal folder child link).
    MegaFile,
    /// Recognized video/audio platform routed through `yt-dlp`.
    Video,
    /// Link handled by a loaded Lua hoster resolver.
    Hoster,
    /// Direct HTTP(S) download link.
    Direct,
}

impl LinkClass {
    /// Source badge for a package staged from this class.
    pub fn source(self) -> SourceKind {
        match self {
            Self::MegaFolder => SourceKind::MegaFolder,
            Self::MegaFile => SourceKind::MegaFile,
            Self::Video => SourceKind::Video,
            Self::Hoster => SourceKind::Hoster,
            Self::Direct => SourceKind::Direct,
        }
    }
}

/// Classifies `url` using only local parsing and the loaded resolver domains.
pub fn classify_url(url: &str, registry: &ResolverRegistry) -> LinkClass {
    if let Ok(link) = MegaLink::parse(url) {
        return match link {
            MegaLink::Folder { .. } => LinkClass::MegaFolder,
            MegaLink::File { .. } | MegaLink::FolderChild { .. } => LinkClass::MegaFile,
        };
    }
    if is_video_url(url) {
        return LinkClass::Video;
    }
    if registry.find_for_url(url).is_some() {
        return LinkClass::Hoster;
    }
    LinkClass::Direct
}

/// Derives a safe display filename from a URL's final path segment.
pub fn derive_initial_filename(url: &str) -> String {
    let path_part = url.split(['?', '#']).next().unwrap_or(url);
    let leaf = path_part
        .rsplit('/')
        .find(|seg| !seg.is_empty())
        .unwrap_or("download");
    sanitize_filename(leaf)
}

/// A staged download item ready to be inserted into SQLite.
#[derive(Debug, Clone)]
pub struct StagedDownload {
    pub url: String,
    pub filename: String,
    pub backend: BackendKind,
    pub total_bytes: Option<u64>,
    pub badge: Badge,
    pub status_note: Option<String>,
    pub preset: YtDlpPreset,
    /// Resolver-returned headers kept strictly in memory for the transfer.
    pub ephemeral_headers: Option<EphemeralRequestHeaders>,
}

/// A staged package ready to be inserted into SQLite.
#[derive(Debug, Clone)]
pub struct StagedPackage {
    pub name: String,
    pub source: SourceKind,
    pub badge: Badge,
    pub downloads: Vec<StagedDownload>,
}

impl StagedPackage {
    /// Worst availability badge across all downloads in this package.
    pub fn worst_badge(&self) -> Badge {
        if self.badge.is_error() {
            return self.badge;
        }
        self.downloads
            .iter()
            .find(|download| download.badge.is_error())
            .map(|download| download.badge)
            .unwrap_or(self.badge)
    }
}

/// Maps a resolver failure kind to its Grabber availability badge.
pub fn badge_for_failure(kind: ResolverFailureKind) -> Badge {
    match kind {
        ResolverFailureKind::Offline => Badge::Offline,
        ResolverFailureKind::LoginRequired => Badge::LoginRequired,
        ResolverFailureKind::CaptchaRequired => Badge::CaptchaRequired,
        ResolverFailureKind::RateLimited => Badge::RateLimited,
        ResolverFailureKind::Unsupported => Badge::Unsupported,
    }
}

/// Converts a resolver failure into a calm plain-English status line.
pub fn status_for_failure(kind: ResolverFailureKind, message: &str) -> String {
    let detail = message.trim();
    let base = match kind {
        ResolverFailureKind::Offline => {
            "Offline — host is unreachable; check your connection and retry"
        }
        ResolverFailureKind::LoginRequired => {
            "Login required — this link needs a signed-in browser session"
        }
        ResolverFailureKind::CaptchaRequired => {
            "Captcha required — open the link in a browser to clear it"
        }
        ResolverFailureKind::RateLimited => "Rate limited — wait a few minutes, then retry",
        ResolverFailureKind::Unsupported => "Unsupported link format",
    };
    if detail.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({detail})")
    }
}

/// Extracts only the whitelisted ephemeral headers from resolver output.
pub fn ephemeral_headers_from_item(
    headers: &BTreeMap<String, String>,
) -> Option<EphemeralRequestHeaders> {
    let mut result = EphemeralRequestHeaders::default();
    for (name, value) in headers {
        match name.trim().to_ascii_lowercase().as_str() {
            "referer" | "referrer" => result.referer = Some(value.clone()),
            "user-agent" => result.user_agent = Some(value.clone()),
            "cookie" => result.cookie = Some(value.clone()),
            _ => {}
        }
    }
    if result.referer.is_none() && result.user_agent.is_none() && result.cookie.is_none() {
        None
    } else {
        Some(result)
    }
}

/// Stages a link directly (no network) for non-resolver classes.
pub fn stage_direct(url: &str, class: LinkClass) -> StagedPackage {
    let filename = derive_initial_filename(url);
    let (name, backend, preset) = match class {
        LinkClass::MegaFolder | LinkClass::MegaFile => {
            (filename.clone(), BackendKind::Mega, YtDlpPreset::Best)
        }
        LinkClass::Video => (filename.clone(), BackendKind::YtDlp, YtDlpPreset::Best),
        LinkClass::Hoster | LinkClass::Direct => (
            filename.clone(),
            BackendKind::HttpSegmented,
            YtDlpPreset::Best,
        ),
    };
    StagedPackage {
        name,
        source: class.source(),
        badge: Badge::Online,
        downloads: vec![StagedDownload {
            url: url.to_string(),
            filename,
            backend,
            total_bytes: None,
            badge: Badge::Online,
            status_note: None,
            preset,
            ephemeral_headers: None,
        }],
    }
}

/// Stages a placeholder package for a failure discovered while resolving a link.
pub fn stage_failure(url: &str, class: LinkClass, badge: Badge, note: String) -> StagedPackage {
    let filename = derive_initial_filename(url);
    let backend = match class {
        LinkClass::MegaFolder | LinkClass::MegaFile => BackendKind::Mega,
        LinkClass::Video => BackendKind::YtDlp,
        LinkClass::Hoster | LinkClass::Direct => BackendKind::HttpSegmented,
    };
    StagedPackage {
        name: filename.clone(),
        source: class.source(),
        badge,
        downloads: vec![StagedDownload {
            url: url.to_string(),
            filename,
            backend,
            total_bytes: None,
            badge,
            status_note: Some(note),
            preset: YtDlpPreset::Best,
            ephemeral_headers: None,
        }],
    }
}

/// Resolves a hoster URL through the Lua registry and groups items into packages.
///
/// Intended to be called from `spawn_blocking` (Lua VM work is synchronous).
pub fn resolve_hoster(
    registry: &ResolverRegistry,
    url: &str,
) -> Result<Vec<StagedPackage>, (Badge, String)> {
    let output = registry
        .resolve(url)
        .map_err(|err| (Badge::Offline, format!("Offline — resolver error: {err}")))?;
    let items = match output {
        ResolverOutput::Items(items) => items,
        ResolverOutput::Failure(failure) => {
            return Err((
                badge_for_failure(failure.kind),
                status_for_failure(failure.kind, &failure.message),
            ));
        }
    };
    if items.is_empty() {
        return Err((
            Badge::Unsupported,
            "Unsupported link format (resolver returned no downloadable items)".to_string(),
        ));
    }
    Ok(group_resolver_items(url, items))
}

/// Converts resolved hoster items into grouped packages preserving first-seen order.
pub fn group_resolver_items(url: &str, items: Vec<ResolverItem>) -> Vec<StagedPackage> {
    let mut order: Vec<Option<String>> = Vec::new();
    let mut groups: BTreeMap<Option<String>, Vec<ResolverItem>> = BTreeMap::new();
    for item in items {
        let key = item.group.clone().filter(|g| !g.trim().is_empty());
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(item);
    }

    let fallback_name = derive_initial_filename(url);
    let mut packages = Vec::new();
    for key in order {
        let items = groups.remove(&key).unwrap_or_default();
        if items.is_empty() {
            continue;
        }
        let name = match &key {
            Some(group) => group.clone(),
            None if items.len() == 1 => items[0].filename.clone(),
            None => fallback_name.clone(),
        };
        let downloads = items
            .into_iter()
            .map(|item| StagedDownload {
                url: item.url,
                filename: item.filename,
                backend: BackendKind::HttpSegmented,
                total_bytes: item.size,
                badge: Badge::Online,
                status_note: None,
                preset: YtDlpPreset::Best,
                ephemeral_headers: ephemeral_headers_from_item(&item.headers),
            })
            .collect();
        packages.push(StagedPackage {
            name,
            source: SourceKind::Hoster,
            badge: Badge::Online,
            downloads,
        });
    }
    packages
}

#[cfg(test)]
mod tests {
    use observerdl_resolvers::ResolverItem;

    use super::*;

    fn embedded_registry() -> ResolverRegistry {
        ResolverRegistry::load_embedded().unwrap()
    }

    #[test]
    fn classifies_mega_video_hoster_and_direct_links_locally() {
        let registry = embedded_registry();
        let mega_folder = "https://mega.nz/folder/AbCdEf12#MDEyMzQ1Njc4OWFiY2RlZg";
        let mega_file = "https://mega.nz/file/AbCdEf12#MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY";
        assert_eq!(classify_url(mega_folder, &registry), LinkClass::MegaFolder);
        assert_eq!(classify_url(mega_file, &registry), LinkClass::MegaFile);
        assert_eq!(
            classify_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ", &registry),
            LinkClass::Video
        );
        assert_eq!(
            classify_url(
                "https://www.mediafire.com/file/abc/Field_Notes.zip/file",
                &registry
            ),
            LinkClass::Hoster
        );
        assert_eq!(
            classify_url("https://example.test/files/archive.zip", &registry),
            LinkClass::Direct
        );
    }

    #[test]
    fn stages_direct_video_and_failure_packages_without_network() {
        let direct = stage_direct(
            "https://example.test/a/Archive.zip?token=1",
            LinkClass::Direct,
        );
        assert_eq!(direct.name, "Archive.zip");
        assert_eq!(direct.source, SourceKind::Direct);
        assert_eq!(direct.downloads[0].backend, BackendKind::HttpSegmented);
        assert_eq!(direct.downloads[0].filename, "Archive.zip");

        let video = stage_direct("https://vimeo.com/12345", LinkClass::Video);
        assert_eq!(video.source, SourceKind::Video);
        assert_eq!(video.downloads[0].backend, BackendKind::YtDlp);

        let failure = stage_failure(
            "https://mediafire.com/file/x/y.zip",
            LinkClass::Hoster,
            badge_for_failure(ResolverFailureKind::RateLimited),
            status_for_failure(ResolverFailureKind::RateLimited, "slow down"),
        );
        assert_eq!(failure.badge, Badge::RateLimited);
        let note = failure.downloads[0].status_note.as_deref().unwrap();
        assert!(note.contains("Rate limited"));
    }

    #[test]
    fn groups_resolver_items_by_group_and_maps_ephemeral_headers() {
        let mut headers = BTreeMap::new();
        headers.insert("Referer".to_string(), "https://ref.test/".to_string());
        headers.insert("Cookie".to_string(), "session=secret".to_string());
        let items = vec![
            ResolverItem {
                filename: "one.zip".into(),
                url: "https://cdn.test/one.zip".into(),
                size: Some(10),
                headers: headers.clone(),
                group: Some("Bundle".into()),
            },
            ResolverItem {
                filename: "two.zip".into(),
                url: "https://cdn.test/two.zip".into(),
                size: Some(20),
                headers: BTreeMap::new(),
                group: Some("Bundle".into()),
            },
            ResolverItem {
                filename: "solo.mp4".into(),
                url: "https://cdn.test/solo.mp4".into(),
                size: None,
                headers: BTreeMap::new(),
                group: None,
            },
        ];
        let packages = group_resolver_items("https://hoster.test/x", items);
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].name, "Bundle");
        assert_eq!(packages[0].downloads.len(), 2);
        let hdr = packages[0].downloads[0].ephemeral_headers.as_ref().unwrap();
        assert_eq!(hdr.referer.as_deref(), Some("https://ref.test/"));
        assert_eq!(hdr.cookie.as_deref(), Some("session=secret"));
        assert!(!format!("{hdr:?}").contains("session=secret"));
        assert_eq!(packages[1].name, "solo.mp4");
        assert_eq!(packages[1].downloads.len(), 1);
    }

    #[test]
    fn unsupported_link_maps_to_typed_badge_without_network() {
        let registry = embedded_registry();
        let failure = resolve_hoster(&registry, "https://unknown.invalid/file.zip").unwrap_err();
        assert_eq!(failure.0, Badge::Unsupported);
        assert!(failure.1.contains("Unsupported"));
    }
}
