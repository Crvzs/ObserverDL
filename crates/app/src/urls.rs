//! URL extraction, normalization, and privacy-respecting clipboard filtering.

use std::collections::HashSet;

use url::Url;

/// Extracts valid `http://` and `https://` URLs from a free-form text blob.
///
/// Preserves first-seen order and removes duplicates. Surrounding quotes, brackets,
/// and trailing punctuation are stripped, and anything that does not parse as an
/// HTTP(S) URL with a host is ignored.
pub fn extract_http_urls(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in text.split_whitespace() {
        for candidate in split_embedded_urls(raw) {
            if let Some(clean) = sanitize_url_candidate(&candidate) {
                if seen.insert(clean.clone()) {
                    out.push(clean);
                }
            }
        }
    }
    out
}

/// Splits whitespace-delimited tokens like `url1,url2` or `(url)` into candidate URLs.
fn split_embedded_urls(token: &str) -> Vec<String> {
    let lower = token.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut starts = Vec::new();
    let mut index = 0usize;
    while index + 7 <= bytes.len() {
        if bytes[index..].starts_with(b"https://") {
            starts.push(index);
            index += 8;
        } else if bytes[index..].starts_with(b"http://") {
            starts.push(index);
            index += 7;
        } else {
            index += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(position, start)| {
            let end = starts.get(position + 1).copied().unwrap_or(token.len());
            token[*start..end].to_string()
        })
        .collect()
}

fn sanitize_url_candidate(raw: &str) -> Option<String> {
    let mut candidate = raw.trim();
    // Leading punctuation such as `(`, `[`, `<`, or quotes.
    candidate = candidate.trim_start_matches(['(', '[', '{', '<', '"', '\'', '`', ',', ';']);
    // Trailing punctuation commonly glued to pasted links.
    loop {
        let before = candidate;
        candidate = candidate.trim_end_matches(|c: char| {
            matches!(
                c,
                ']' | '}' | '>' | '"' | '\'' | '`' | ',' | ';' | '.' | '!' | '?'
            )
        });
        // Strip a trailing `)` only when it was not opened inside the URL.
        while candidate.ends_with(')')
            && candidate.matches(')').count() > candidate.matches('(').count()
        {
            candidate = &candidate[..candidate.len() - 1];
        }
        if candidate == before {
            break;
        }
    }
    if candidate.is_empty() {
        return None;
    }
    let parsed = Url::parse(candidate).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return None;
    }
    Some(parsed.to_string())
}

/// Stateful clipboard filter that only yields new HTTP(S) URLs once.
///
/// Clipboard watching is opt-in; when enabled this prevents duplicate grabs
/// from repeatedly spamming the Grabber.
#[derive(Debug, Default)]
pub struct ClipboardFilter {
    seen: HashSet<String>,
    last_raw: String,
}

impl ClipboardFilter {
    /// Creates an empty filter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns new URLs from `clipboard_text`, ignoring plain text and duplicates.
    pub fn accept_new(&mut self, clipboard_text: &str) -> Vec<String> {
        if clipboard_text == self.last_raw {
            return Vec::new();
        }
        self.last_raw = clipboard_text.to_string();
        let urls = extract_http_urls(clipboard_text);
        let mut fresh = Vec::new();
        for url in urls {
            if self.seen.insert(url.clone()) {
                fresh.push(url);
            }
        }
        fresh
    }

    /// Forgets all previously seen URLs.
    pub fn clear(&mut self) {
        self.seen.clear();
        self.last_raw.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_multiline_urls_and_strips_punctuation() {
        let blob = "Look at this:\n(https://example.com/a.zip), https://mega.nz/file/abc#key\n\
                    duplicates: https://example.com/a.zip and plain words ftp://nope.test/x";
        let urls = extract_http_urls(blob);
        assert_eq!(
            urls,
            vec![
                "https://example.com/a.zip".to_string(),
                "https://mega.nz/file/abc#key".to_string(),
            ]
        );
    }

    #[test]
    fn splits_glued_urls_and_ignores_non_http_text() {
        let urls = extract_http_urls("https://one.test/a,https://two.test/b?x=1&y=2 other text");
        assert_eq!(
            urls,
            vec![
                "https://one.test/a".to_string(),
                "https://two.test/b?x=1&y=2".to_string()
            ]
        );
        assert!(extract_http_urls("just some plain text").is_empty());
        assert!(extract_http_urls("javascript:alert(1)").is_empty());
        assert!(extract_http_urls("http://").is_empty());
    }

    #[test]
    fn clipboard_filter_deduplicates_and_ignores_plain_text() {
        let mut filter = ClipboardFilter::new();
        assert!(filter.accept_new("not a link").is_empty());
        assert_eq!(
            filter.accept_new("https://example.test/file.bin"),
            vec!["https://example.test/file.bin".to_string()]
        );
        assert!(filter
            .accept_new("https://example.test/file.bin")
            .is_empty());
        assert!(filter
            .accept_new("copied again https://example.test/file.bin")
            .is_empty());
        assert_eq!(
            filter.accept_new("https://example.test/other.bin"),
            vec!["https://example.test/other.bin".to_string()]
        );
        filter.clear();
        assert_eq!(
            filter.accept_new("https://example.test/file.bin"),
            vec!["https://example.test/file.bin".to_string()]
        );
    }
}
