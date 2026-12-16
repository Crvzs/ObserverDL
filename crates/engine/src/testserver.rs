//! Configurable local HTTP server for deterministic engine integration tests.

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, COOKIE,
    ETAG, IF_RANGE, LAST_MODIFIED, RANGE,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use futures_util::stream;
use tokio_util::sync::CancellationToken;

const STREAM_CHUNK_SIZE: usize = 64 * 1024;

/// Configuration for [`MockHttpServer`].
#[derive(Debug, Clone)]
pub struct MockServerConfig {
    /// Full response payload served for `GET` requests.
    pub body: Vec<u8>,
    /// Optional `ETag` response header and `If-Range` validator.
    pub etag: Option<String>,
    /// Optional `Last-Modified` response header and `If-Range` validator.
    pub last_modified: Option<String>,
    /// Optional `Content-Disposition` response header.
    pub content_disposition: Option<String>,
    /// Whether `Range` requests are honored with `206 Partial Content`.
    pub support_ranges: bool,
    /// When `true` alongside `support_ranges: true`, `HEAD` still advertises `Accept-Ranges: bytes`
    /// while `GET` ignores `Range` and responds with `200 OK`.
    pub ignore_range_on_get: bool,
    /// When `true`, omits `Content-Length` to simulate chunked/unknown-length responses.
    pub omit_content_length: bool,
    /// Delay in milliseconds inserted before each 64 KiB stream chunk.
    pub per_chunk_delay_ms: u64,
    /// Optional cap on concurrent in-flight `GET` requests before returning `429`.
    pub max_concurrent_before_429: Option<usize>,
    /// Optional byte threshold after which the first stream drops once to simulate a flaky socket.
    pub drop_after_bytes: Option<usize>,
    /// Optional `Cookie` header value required on requests; returns `401` if absent or mismatched.
    pub require_cookie: Option<String>,
}

impl Default for MockServerConfig {
    fn default() -> Self {
        Self {
            body: Vec::new(),
            etag: None,
            last_modified: None,
            content_disposition: None,
            support_ranges: true,
            ignore_range_on_get: false,
            omit_content_length: false,
            per_chunk_delay_ms: 0,
            max_concurrent_before_429: None,
            drop_after_bytes: None,
            require_cookie: None,
        }
    }
}

#[derive(Clone)]
struct ServerConfig {
    body: Bytes,
    etag: Option<String>,
    last_modified: Option<String>,
    content_disposition: Option<String>,
    support_ranges: bool,
    ignore_range_on_get: bool,
    omit_content_length: bool,
    per_chunk_delay_ms: u64,
    max_concurrent_before_429: Option<usize>,
    drop_after_bytes: Option<usize>,
    require_cookie: Option<String>,
}

impl From<MockServerConfig> for ServerConfig {
    fn from(cfg: MockServerConfig) -> Self {
        Self {
            body: Bytes::from(cfg.body),
            etag: cfg.etag,
            last_modified: cfg.last_modified,
            content_disposition: cfg.content_disposition,
            support_ranges: cfg.support_ranges,
            ignore_range_on_get: cfg.ignore_range_on_get,
            omit_content_length: cfg.omit_content_length,
            per_chunk_delay_ms: cfg.per_chunk_delay_ms,
            max_concurrent_before_429: cfg.max_concurrent_before_429,
            drop_after_bytes: cfg.drop_after_bytes,
            require_cookie: cfg.require_cookie,
        }
    }
}

struct ServerState {
    config: RwLock<ServerConfig>,
    active_requests: AtomicUsize,
    peak_concurrent: AtomicUsize,
    dropped_once: AtomicBool,
    observed_accept_encodings: Mutex<Vec<Option<String>>>,
    observed_if_ranges: Mutex<Vec<String>>,
}

/// Ephemeral local `127.0.0.1` HTTP server for testing download engine behavior.
pub struct MockHttpServer {
    addr: SocketAddr,
    state: Arc<ServerState>,
    shutdown: CancellationToken,
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl MockHttpServer {
    /// Starts the mock HTTP server on an ephemeral `127.0.0.1` port.
    pub async fn start(cfg: MockServerConfig) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock HTTP server");
        let addr = listener.local_addr().expect("mock HTTP server local addr");

        let state = Arc::new(ServerState {
            config: RwLock::new(ServerConfig::from(cfg)),
            active_requests: AtomicUsize::new(0),
            peak_concurrent: AtomicUsize::new(0),
            dropped_once: AtomicBool::new(false),
            observed_accept_encodings: Mutex::new(Vec::new()),
            observed_if_ranges: Mutex::new(Vec::new()),
        });

        let shutdown = CancellationToken::new();
        let app = Router::new()
            .fallback(handle_request)
            .with_state(Arc::clone(&state));

        let server_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(server_shutdown.cancelled_owned())
                .await;
        });

        Self {
            addr,
            state,
            shutdown,
        }
    }

    /// Builds the full HTTP URL for a given path on this server.
    pub fn url(&self, path: &str) -> String {
        if path.starts_with('/') {
            format!("http://{}{}", self.addr, path)
        } else {
            format!("http://{}/{}", self.addr, path)
        }
    }

    /// Updates the server's `ETag` at runtime for subsequent requests.
    pub fn set_etag(&self, etag: &str) {
        let mut cfg = self.state.config.write().expect("mock server config lock");
        cfg.etag = Some(etag.to_string());
    }

    /// Updates or clears the server's `ETag` at runtime for subsequent requests.
    pub fn set_etag_option(&self, etag: Option<&str>) {
        let mut cfg = self.state.config.write().expect("mock server config lock");
        cfg.etag = etag.map(ToString::to_string);
    }

    /// Replaces the server's payload body at runtime for subsequent requests.
    pub fn set_body(&self, bytes: Vec<u8>) {
        let mut cfg = self.state.config.write().expect("mock server config lock");
        cfg.body = Bytes::from(bytes);
    }

    /// Returns the peak number of concurrent in-flight `GET` requests observed so far.
    pub fn peak_concurrent_requests(&self) -> usize {
        self.state.peak_concurrent.load(Ordering::SeqCst)
    }

    /// Returns all `Accept-Encoding` header values observed across requests.
    pub fn observed_accept_encodings(&self) -> Vec<Option<String>> {
        self.state
            .observed_accept_encodings
            .lock()
            .expect("mock server accept-encoding lock")
            .clone()
    }

    /// Returns all `If-Range` header values observed across requests.
    pub fn observed_if_ranges(&self) -> Vec<String> {
        self.state
            .observed_if_ranges
            .lock()
            .expect("mock server if-range lock")
            .clone()
    }
}

struct InFlightGuard {
    state: Arc<ServerState>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.state.active_requests.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn handle_request(
    State(state): State<Arc<ServerState>>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    {
        let accept_encoding = headers
            .get(ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        state
            .observed_accept_encodings
            .lock()
            .expect("mock server accept-encoding lock")
            .push(accept_encoding);
    }
    if let Some(if_range) = headers.get(IF_RANGE).and_then(|v| v.to_str().ok()) {
        state
            .observed_if_ranges
            .lock()
            .expect("mock server if-range lock")
            .push(if_range.to_string());
    }

    let cfg = state
        .config
        .read()
        .expect("mock server config lock")
        .clone();

    if let Some(expected_cookie) = &cfg.require_cookie {
        let authorized = headers
            .get(COOKIE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|cookie_str| {
                cookie_str == expected_cookie
                    || cookie_str
                        .split(';')
                        .any(|part| part.trim() == expected_cookie)
            });
        if !authorized {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }

    let guard = if method == Method::GET {
        let active = state.active_requests.fetch_add(1, Ordering::SeqCst) + 1;
        let guard = InFlightGuard {
            state: Arc::clone(&state),
        };
        if let Some(max_conc) = cfg.max_concurrent_before_429 {
            if active > max_conc {
                return StatusCode::TOO_MANY_REQUESTS.into_response();
            }
        }
        state.peak_concurrent.fetch_max(active, Ordering::SeqCst);
        Some(guard)
    } else {
        None
    };

    let total_len = cfg.body.len() as u64;
    let if_range_ok = match headers.get(IF_RANGE).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(val) => {
            let trimmed = val.trim();
            // RFC 9110 §13.1.5: weak entity-tags are invalid in If-Range.
            let is_weak = trimmed
                .get(..2)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("w/"));
            !is_weak
                && (cfg.etag.as_deref() == Some(trimmed)
                    || cfg.last_modified.as_deref() == Some(trimmed))
        }
    };

    let (status, range_slice, content_range) =
        if cfg.support_ranges && if_range_ok && (!cfg.ignore_range_on_get || method == Method::HEAD)
        {
            if let Some(range_header) = headers.get(RANGE).and_then(|v| v.to_str().ok()) {
                match parse_byte_range(range_header, total_len) {
                    RangeDecision::Satisfiable { start, end } => {
                        let slice = cfg.body.slice(start as usize..=end as usize);
                        let cr = format!("bytes {start}-{end}/{total_len}");
                        (StatusCode::PARTIAL_CONTENT, slice, Some(cr))
                    }
                    RangeDecision::Unsatisfiable => {
                        let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                        if let Ok(val) = HeaderValue::from_str(&format!("bytes */{total_len}")) {
                            resp.headers_mut().insert(CONTENT_RANGE, val);
                        }
                        return resp;
                    }
                    RangeDecision::Ignore => (StatusCode::OK, cfg.body.clone(), None),
                }
            } else {
                (StatusCode::OK, cfg.body.clone(), None)
            }
        } else {
            (StatusCode::OK, cfg.body.clone(), None)
        };

    let response_len = range_slice.len();
    let body = if method == Method::HEAD {
        Body::from_stream(stream::empty::<Result<Bytes, io::Error>>())
    } else {
        Body::from_stream(build_chunked_stream(
            range_slice,
            cfg.per_chunk_delay_ms,
            cfg.drop_after_bytes,
            Arc::clone(&state),
            guard,
        ))
    };

    let mut resp = Response::new(body);
    *resp.status_mut() = status;

    let hdrs = resp.headers_mut();
    hdrs.insert(
        ACCEPT_RANGES,
        HeaderValue::from_static(if cfg.support_ranges { "bytes" } else { "none" }),
    );
    if !cfg.omit_content_length {
        if let Ok(val) = HeaderValue::from_str(&response_len.to_string()) {
            hdrs.insert(CONTENT_LENGTH, val);
        }
    }
    if let Some(cr) = content_range {
        if let Ok(val) = HeaderValue::from_str(&cr) {
            hdrs.insert(CONTENT_RANGE, val);
        }
    }
    if let Some(etag) = &cfg.etag {
        if let Ok(val) = HeaderValue::from_str(etag) {
            hdrs.insert(ETAG, val);
        }
    }
    if let Some(lm) = &cfg.last_modified {
        if let Ok(val) = HeaderValue::from_str(lm) {
            hdrs.insert(LAST_MODIFIED, val);
        }
    }
    if let Some(cd) = &cfg.content_disposition {
        if let Ok(val) = HeaderValue::from_str(cd) {
            hdrs.insert(CONTENT_DISPOSITION, val);
        }
    }

    resp
}

struct StreamState {
    chunks: VecDeque<Bytes>,
    delay_ms: u64,
    drop_after: Option<usize>,
    bytes_sent: usize,
    state: Arc<ServerState>,
    _guard: Option<InFlightGuard>,
}

fn build_chunked_stream(
    data: Bytes,
    delay_ms: u64,
    drop_after_bytes: Option<usize>,
    state: Arc<ServerState>,
    guard: Option<InFlightGuard>,
) -> impl futures_util::Stream<Item = Result<Bytes, io::Error>> + Send {
    let mut chunks = VecDeque::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let mut next_end = (offset + STREAM_CHUNK_SIZE).min(data.len());
        if let Some(threshold) = drop_after_bytes {
            if offset < threshold && next_end > threshold {
                next_end = threshold;
            }
        }
        chunks.push_back(data.slice(offset..next_end));
        offset = next_end;
    }

    let initial = StreamState {
        chunks,
        delay_ms,
        drop_after: drop_after_bytes,
        bytes_sent: 0,
        state,
        _guard: guard,
    };

    stream::unfold(initial, |mut st| async move {
        if let Some(threshold) = st.drop_after {
            if st.bytes_sent >= threshold
                && !st.chunks.is_empty()
                && st
                    .state
                    .dropped_once
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                // Yield once so hyper flushes response headers and the already-queued
                // prefix bytes before aborting the stream mid-transfer.
                tokio::task::yield_now().await;
                st.chunks.clear();
                return Some((
                    Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "simulated mid-stream socket drop",
                    )),
                    st,
                ));
            }
        }

        let chunk = st.chunks.pop_front()?;
        if st.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(st.delay_ms)).await;
        }
        st.bytes_sent += chunk.len();
        Some((Ok(chunk), st))
    })
}

pub(crate) enum RangeDecision {
    Satisfiable { start: u64, end: u64 },
    Unsatisfiable,
    Ignore,
}

pub(crate) fn parse_byte_range(header: &str, total_len: u64) -> RangeDecision {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return RangeDecision::Ignore;
    };
    if spec.contains(',') {
        return RangeDecision::Ignore;
    }
    let Some((start_str, end_str)) = spec.split_once('-') else {
        return RangeDecision::Ignore;
    };

    if total_len == 0 {
        return RangeDecision::Unsatisfiable;
    }

    if start_str.is_empty() {
        let Ok(suffix) = end_str.trim().parse::<u64>() else {
            return RangeDecision::Ignore;
        };
        if suffix == 0 {
            return RangeDecision::Unsatisfiable;
        }
        let start = total_len.saturating_sub(suffix);
        return RangeDecision::Satisfiable {
            start,
            end: total_len - 1,
        };
    }

    let Ok(start) = start_str.trim().parse::<u64>() else {
        return RangeDecision::Ignore;
    };
    if start >= total_len {
        return RangeDecision::Unsatisfiable;
    }

    let end = if end_str.trim().is_empty() {
        total_len - 1
    } else {
        let Ok(parsed_end) = end_str.trim().parse::<u64>() else {
            return RangeDecision::Ignore;
        };
        if parsed_end < start {
            return RangeDecision::Unsatisfiable;
        }
        parsed_end.min(total_len - 1)
    };

    RangeDecision::Satisfiable { start, end }
}
