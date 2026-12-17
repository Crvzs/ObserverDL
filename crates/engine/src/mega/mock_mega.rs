//! Configurable local mock Mega API/CDN server and HTTP proxies for integration tests.

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, State};
use axum::http::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, CONNECTION, CONTENT_LENGTH, CONTENT_RANGE, HOST,
    PROXY_AUTHENTICATE, PROXY_AUTHORIZATION, RANGE, TE, TRAILER, TRANSFER_ENCODING, UPGRADE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures_util::stream;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::mega::crypto::{
    compute_file_mac, decrypt_ctr_at_offset, encrypt_attributes, encrypt_node_key,
};
use crate::testserver::{parse_byte_range, RangeDecision};

const STREAM_CHUNK_SIZE: usize = 64 * 1024;
const DEFAULT_HANDLE: &str = "MockMega1";
const DEFAULT_FOLDER_HANDLE: &str = "MockFold1";

/// Configuration for [`MockMegaServer`].
#[derive(Debug, Clone)]
pub struct MockMegaConfig {
    /// Original plaintext filename encrypted into Mega's `at` attribute.
    pub filename: String,
    /// Unencrypted file bytes; encrypted on startup with AES-128-CTR and authenticated with Mega's CBC-MAC.
    pub plaintext: Vec<u8>,
    /// Optional CDN byte threshold after which subsequent/continuing CDN transfers hit HTTP `509`.
    pub quota_509_after_bytes: Option<usize>,
    /// Optional delay inserted before each 64 KiB CDN chunk.
    pub per_chunk_delay_ms: u64,
    /// Optional byte index in the served ciphertext to flip so CBC-MAC verification fails.
    pub corrupt_ciphertext_at: Option<usize>,
    /// When `true`, CDN ignores `Range` headers and always returns `200 OK` with full ciphertext.
    pub ignore_range_on_cdn: bool,
    /// Optional nested subfolder name placed between the mock folder root and the mock file node.
    pub subfolder_name: Option<String>,
}

impl Default for MockMegaConfig {
    fn default() -> Self {
        Self {
            filename: "sample.bin".to_string(),
            plaintext: Vec::new(),
            quota_509_after_bytes: None,
            per_chunk_delay_ms: 0,
            corrupt_ciphertext_at: None,
            ignore_range_on_cdn: false,
            subfolder_name: None,
        }
    }
}

struct MegaServerState {
    addr: RwLock<SocketAddr>,
    handle: String,
    folder_handle: String,
    folder_master_key: [u8; 16],
    folder_payload: Value,
    raw_key: [u8; 32],
    enc_attr: String,
    ciphertext: Bytes,
    quota_509_after_bytes: RwLock<Option<usize>>,
    bytes_served: AtomicUsize,
    per_chunk_delay_ms: u64,
    ignore_range_on_cdn: bool,
    observed_accept_encodings: Mutex<Vec<Option<String>>>,
    api_requests: AtomicUsize,
    transient_api_503_remaining: Mutex<usize>,
    api_error_override: RwLock<Option<i64>>,
}

/// Ephemeral local `127.0.0.1` mock Mega JSON-RPC + encrypted CDN server.
#[derive(Clone)]
pub struct MockMegaServer {
    addr: SocketAddr,
    state: Arc<MegaServerState>,
    _shutdown: Arc<ShutdownGuard>,
}

struct ShutdownGuard(CancellationToken);

impl Drop for ShutdownGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl MockMegaServer {
    /// Starts a mock Mega server on an ephemeral `127.0.0.1` port.
    pub async fn start(cfg: MockMegaConfig) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock Mega server");
        let addr = listener.local_addr().expect("mock Mega server local addr");

        let aes_key: [u8; 16] = [0x4A, 0x19, 0xC3, 0x7E, 0x55, 0x81, 0x0D, 0xB2, 0x9F, 0x24, 0x60, 0xE8, 0x3C, 0xA7, 0x12, 0x6D];
        let nonce: [u8; 8] = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        let meta_mac = compute_file_mac(&aes_key, &nonce, &cfg.plaintext);

        // Construct 32-byte raw Mega key such that unfold_file_key(&raw_key) yields (aes_key, nonce, meta_mac).
        let mut raw_key = [0u8; 32];
        raw_key[16..24].copy_from_slice(&nonce);
        raw_key[24..32].copy_from_slice(&meta_mac);
        for i in 0..16 {
            raw_key[i] = aes_key[i] ^ raw_key[i + 16];
        }

        let enc_attr = encrypt_attributes(&aes_key, &cfg.filename);
        let plaintext_len = cfg.plaintext.len();
        let mut ciphertext = cfg.plaintext;
        decrypt_ctr_at_offset(&aes_key, &nonce, 0, &mut ciphertext);
        if let Some(corrupt_idx) = cfg.corrupt_ciphertext_at {
            if let Some(byte) = ciphertext.get_mut(corrupt_idx) {
                *byte ^= 0xFF;
            }
        }

        let folder_master_key: [u8; 16] = [0x5A; 16];
        let root_folder_key: [u8; 16] = [0x33; 16];
        let root_at = encrypt_attributes(&root_folder_key, "MockRelease");
        let mut folder_nodes = vec![json!({
            "h": "ROOT01",
            "p": "",
            "t": 1,
            "a": root_at,
            "k": format!("{DEFAULT_FOLDER_HANDLE}:{}", encrypt_node_key(&folder_master_key, &root_folder_key)),
            "s": 0
        })];
        let file_parent = if let Some(subfolder) = cfg.subfolder_name.as_deref() {
            let sub_folder_key: [u8; 16] = [0x44; 16];
            let sub_at = encrypt_attributes(&sub_folder_key, subfolder);
            folder_nodes.push(json!({
                "h": "SUB001",
                "p": "ROOT01",
                "t": 1,
                "a": sub_at,
                "k": format!("{DEFAULT_FOLDER_HANDLE}:{}", encrypt_node_key(&folder_master_key, &sub_folder_key)),
                "s": 0
            }));
            "SUB001"
        } else {
            "ROOT01"
        };
        folder_nodes.push(json!({
            "h": DEFAULT_HANDLE,
            "p": file_parent,
            "t": 0,
            "a": enc_attr,
            "k": format!("{DEFAULT_FOLDER_HANDLE}:{}", encrypt_node_key(&folder_master_key, &raw_key)),
            "s": plaintext_len
        }));
        let folder_payload = json!([{ "f": folder_nodes }]);

        let state = Arc::new(MegaServerState {
            addr: RwLock::new(addr),
            handle: DEFAULT_HANDLE.to_string(),
            folder_handle: DEFAULT_FOLDER_HANDLE.to_string(),
            folder_master_key,
            folder_payload,
            raw_key,
            enc_attr,
            ciphertext: Bytes::from(ciphertext),
            quota_509_after_bytes: RwLock::new(cfg.quota_509_after_bytes),
            bytes_served: AtomicUsize::new(0),
            per_chunk_delay_ms: cfg.per_chunk_delay_ms,
            ignore_range_on_cdn: cfg.ignore_range_on_cdn,
            observed_accept_encodings: Mutex::new(Vec::new()),
            api_requests: AtomicUsize::new(0),
            transient_api_503_remaining: Mutex::new(0),
            api_error_override: RwLock::new(None),
        });

        let shutdown = CancellationToken::new();
        let app = Router::new()
            .route("/cs", post(handle_cs))
            .route("/dl/{handle}", get(handle_cdn))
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
            _shutdown: Arc::new(ShutdownGuard(shutdown)),
        }
    }

    /// Returns a valid `https://mega.nz/file/<handle>#<key32>` link for this mock file.
    pub fn file_url(&self) -> String {
        format!(
            "https://mega.nz/file/{}#{}",
            self.state.handle,
            URL_SAFE_NO_PAD.encode(self.state.raw_key)
        )
    }

    /// Returns a valid `https://mega.nz/folder/<folder_handle>#<key16>` link containing this file.
    pub fn folder_url(&self) -> String {
        format!(
            "https://mega.nz/folder/{}#{}",
            self.state.folder_handle,
            URL_SAFE_NO_PAD.encode(self.state.folder_master_key)
        )
    }

    /// Returns the mock `/cs` JSON-RPC endpoint URL.
    pub fn api_url(&self) -> String {
        format!("http://{}/cs", self.addr)
    }

    /// Clears the simulated HTTP `509` bandwidth quota threshold so subsequent downloads succeed.
    pub fn clear_quota_509(&self) {
        *self
            .state
            .quota_509_after_bytes
            .write()
            .expect("mock mega quota lock") = None;
    }

    /// Returns all `Accept-Encoding` header values observed on CDN requests.
    pub fn observed_accept_encodings(&self) -> Vec<Option<String>> {
        self.state
            .observed_accept_encodings
            .lock()
            .expect("mock mega accept-encoding lock")
            .clone()
    }

    /// Configures the next `count` `/cs` API requests to fail transiently with HTTP `503`.
    pub fn fail_next_api_calls_with_503(&self, count: usize) {
        *self
            .state
            .transient_api_503_remaining
            .lock()
            .expect("mock mega 503 lock") = count;
    }

    /// Configures `/cs` API requests to return a fixed Mega API error code (e.g. `Some(-9)`).
    pub fn set_api_error_code(&self, code: Option<i64>) {
        *self
            .state
            .api_error_override
            .write()
            .expect("mock mega api error lock") = code;
    }

    /// Returns the total number of `/cs` API requests received by this mock server.
    pub fn api_request_count(&self) -> usize {
        self.state.api_requests.load(Ordering::SeqCst)
    }

    /// Returns the total number of ciphertext bytes served by the mock CDN so far.
    pub fn cdn_bytes_served(&self) -> usize {
        self.state.bytes_served.load(Ordering::SeqCst)
    }
}

async fn handle_cs(
    State(state): State<Arc<MegaServerState>>,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
    Json(body): Json<Vec<Value>>,
) -> Response {
    state.api_requests.fetch_add(1, Ordering::SeqCst);
    let fail_503 = {
        let mut remaining = state
            .transient_api_503_remaining
            .lock()
            .expect("mock mega 503 lock");
        if *remaining > 0 {
            *remaining -= 1;
            true
        } else {
            false
        }
    };
    if fail_503 {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if let Some(code) = *state
        .api_error_override
        .read()
        .expect("mock mega api error lock")
    {
        return Json(json!([code])).into_response();
    }

    let cmd = body.first().cloned().unwrap_or(Value::Null);
    let action = cmd.get("a").and_then(|v| v.as_str()).unwrap_or("");
    match action {
        "g" => {
            let requested = cmd
                .get("p")
                .or_else(|| cmd.get("n"))
                .and_then(|v| v.as_str());
            if requested != Some(state.handle.as_str()) {
                return Json(json!([-9])).into_response();
            }

            let addr = *state.addr.read().expect("mock mega addr lock");
            Json(json!([{
                "s": state.ciphertext.len(),
                "at": state.enc_attr,
                "g": format!("http://{addr}/dl/{}", state.handle),
            }]))
            .into_response()
        }
        "f" => {
            if query.get("n").map(String::as_str) == Some(state.folder_handle.as_str()) {
                Json(state.folder_payload.clone()).into_response()
            } else {
                Json(json!([-9])).into_response()
            }
        }
        _ => Json(json!([-2])).into_response(),
    }
}

async fn handle_cdn(
    State(state): State<Arc<MegaServerState>>,
    Path(handle): Path<String>,
    headers: HeaderMap,
) -> Response {
    if handle != state.handle {
        return StatusCode::NOT_FOUND.into_response();
    }

    {
        let accept_encoding = headers
            .get(ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        state
            .observed_accept_encodings
            .lock()
            .expect("mock mega accept-encoding lock")
            .push(accept_encoding);
    }

    if let Some(limit) = *state
        .quota_509_after_bytes
        .read()
        .expect("mock mega quota lock")
    {
        if state.bytes_served.load(Ordering::SeqCst) >= limit {
            return StatusCode::from_u16(509)
                .expect("509 status")
                .into_response();
        }
    }

    let total_len = state.ciphertext.len() as u64;
    let (status, range_slice, content_range) = if state.ignore_range_on_cdn {
        (StatusCode::OK, state.ciphertext.clone(), None)
    } else if let Some(range_header) = headers.get(RANGE).and_then(|v| v.to_str().ok()) {
            match parse_byte_range(range_header, total_len) {
                RangeDecision::Satisfiable { start, end } => {
                    let slice = state.ciphertext.slice(start as usize..=end as usize);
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
                RangeDecision::Ignore => (StatusCode::OK, state.ciphertext.clone(), None),
            }
        } else {
            (StatusCode::OK, state.ciphertext.clone(), None)
        };

    let response_len = range_slice.len();
    let body = Body::from_stream(build_quota_aware_stream(
        range_slice,
        Arc::clone(&state),
    ));

    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    let hdrs = resp.headers_mut();
    hdrs.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(val) = HeaderValue::from_str(&response_len.to_string()) {
        hdrs.insert(CONTENT_LENGTH, val);
    }
    if let Some(cr) = content_range {
        if let Ok(val) = HeaderValue::from_str(&cr) {
            hdrs.insert(CONTENT_RANGE, val);
        }
    }
    resp
}

struct QuotaStreamState {
    chunks: VecDeque<Bytes>,
    state: Arc<MegaServerState>,
}

fn build_quota_aware_stream(
    data: Bytes,
    state: Arc<MegaServerState>,
) -> impl futures_util::Stream<Item = Result<Bytes, io::Error>> + Send {
    let mut chunks = VecDeque::new();
    let mut offset = 0usize;
    while offset < data.len() {
        let next_end = (offset + STREAM_CHUNK_SIZE).min(data.len());
        chunks.push_back(data.slice(offset..next_end));
        offset = next_end;
    }

    let initial = QuotaStreamState { chunks, state };
    stream::unfold(initial, |mut st| async move {
        let mut chunk = st.chunks.pop_front()?;
        if st.state.per_chunk_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(st.state.per_chunk_delay_ms)).await;
        }

        let quota_limit = *st
            .state
            .quota_509_after_bytes
            .read()
            .expect("mock mega quota lock");
        if let Some(limit) = quota_limit {
            loop {
                let served = st.state.bytes_served.load(Ordering::SeqCst);
                if served >= limit {
                    st.chunks.clear();
                    return Some((
                        Err(io::Error::new(
                            io::ErrorKind::ConnectionReset,
                            "simulated 509 quota threshold reached mid-stream",
                        )),
                        st,
                    ));
                }
                let allowed = chunk.len().min(limit - served);
                if st
                    .state
                    .bytes_served
                    .compare_exchange_weak(
                        served,
                        served + allowed,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_ok()
                {
                    if allowed < chunk.len() {
                        chunk = chunk.slice(..allowed);
                    }
                    break;
                }
            }
        } else {
            st.state
                .bytes_served
                .fetch_add(chunk.len(), Ordering::SeqCst);
        }

        Some((Ok(chunk), st))
    })
}

#[derive(Clone)]
struct ProxyState {
    always_509: bool,
    strip_range: bool,
    truncate_after_bytes: Option<usize>,
    request_count: Arc<AtomicUsize>,
    forward_client: reqwest::Client,
}

/// Ephemeral local `127.0.0.1` HTTP proxy for deterministic proxy failover and forwarding tests.
pub struct MockHttpProxy {
    addr: SocketAddr,
    request_count: Arc<AtomicUsize>,
    shutdown: CancellationToken,
}

impl Drop for MockHttpProxy {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl MockHttpProxy {
    /// Starts a mock HTTP proxy that responds to every request with `509 Bandwidth Limit Exceeded`.
    pub async fn start_always_509() -> Self {
        Self::start_inner(true, false, None).await
    }

    /// Starts a mock HTTP proxy that forwards absolute-URI HTTP requests (including `Range`) cleanly.
    pub async fn start_forwarding() -> Self {
        Self::start_inner(false, false, None).await
    }

    /// Starts a mock HTTP proxy that strips the `Range` header before forwarding (forcing `200 OK`).
    pub async fn start_stripping_range() -> Self {
        Self::start_inner(false, true, None).await
    }

    /// Starts a mock HTTP proxy that forwards up to `max_bytes` of each GET response body before
    /// resetting the stream, simulating flaky proxies that make partial forward progress before dropping.
    pub async fn start_truncating_after(max_bytes: usize) -> Self {
        Self::start_inner(false, false, Some(max_bytes)).await
    }

    async fn start_inner(
        always_509: bool,
        strip_range: bool,
        truncate_after_bytes: Option<usize>,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock HTTP proxy");
        let addr = listener.local_addr().expect("mock HTTP proxy local addr");
        let request_count = Arc::new(AtomicUsize::new(0));
        let forward_client = reqwest::Client::builder()
            .no_proxy()
            .no_gzip()
            .no_deflate()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("build mock proxy forward client");

        let state = ProxyState {
            always_509,
            strip_range,
            truncate_after_bytes,
            request_count: Arc::clone(&request_count),
            forward_client,
        };

        let shutdown = CancellationToken::new();
        let app = Router::new().fallback(handle_proxy).with_state(state);
        let server_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(server_shutdown.cancelled_owned())
                .await;
        });

        Self {
            addr,
            request_count,
            shutdown,
        }
    }

    /// Returns the `http://127.0.0.1:<port>` proxy URL.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Returns the total number of HTTP requests handled by this proxy.
    pub fn request_count(&self) -> usize {
        self.request_count.load(Ordering::SeqCst)
    }
}

async fn handle_proxy(State(state): State<ProxyState>, req: Request) -> Response {
    state.request_count.fetch_add(1, Ordering::SeqCst);
    if state.always_509 {
        return (
            StatusCode::from_u16(509).expect("509 status"),
            "Bandwidth Limit Exceeded",
        )
            .into_response();
    }

    let (parts, body) = req.into_parts();
    if parts.method == Method::CONNECT {
        return StatusCode::NOT_IMPLEMENTED.into_response();
    }

    let target_url = if parts.uri.scheme().is_some() {
        parts.uri.to_string()
    } else if let Some(host) = parts.headers.get(HOST).and_then(|v| v.to_str().ok()) {
        format!("http://{host}{}", parts.uri)
    } else {
        return StatusCode::BAD_REQUEST.into_response();
    };

    let body_bytes = match axum::body::to_bytes(body, 64 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };

    let mut fwd_headers = reqwest::header::HeaderMap::new();
    let proxy_connection = HeaderName::from_static("proxy-connection");
    for (name, val) in &parts.headers {
        if *name == HOST
            || *name == CONNECTION
            || *name == proxy_connection
            || *name == PROXY_AUTHENTICATE
            || *name == PROXY_AUTHORIZATION
            || *name == TE
            || *name == TRAILER
            || *name == TRANSFER_ENCODING
            || *name == UPGRADE
            || (state.strip_range && *name == RANGE)
        {
            continue;
        }
        fwd_headers.append(name.clone(), val.clone());
    }

    let is_head = parts.method == Method::HEAD;
    let upstream = match state
        .forward_client
        .request(parts.method, &target_url)
        .headers(fwd_headers)
        .body(body_bytes)
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            return (StatusCode::BAD_GATEWAY, format!("proxy forward failed: {err}"))
                .into_response();
        }
    };

    let upstream_status = upstream.status();
    let mut resp_headers = HeaderMap::new();
    for (name, val) in upstream.headers() {
        if *name == CONNECTION
            || *name == TRANSFER_ENCODING
            || *name == TE
            || *name == TRAILER
            || *name == UPGRADE
        {
            continue;
        }
        resp_headers.append(name.clone(), val.clone());
    }

    let body = if let (false, Some(limit)) = (is_head, state.truncate_after_bytes) {
        use futures_util::StreamExt;
        resp_headers.insert(CONNECTION, HeaderValue::from_static("close"));
        let upstream_stream = upstream.bytes_stream();
        let truncated = stream::unfold(
            (upstream_stream, 0usize),
            move |(mut st, sent)| async move {
                if sent >= limit {
                    // Yield so hyper flushes the delivered bytes to the client before closing short of Content-Length.
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    return None;
                }
                match st.next().await {
                    None => None,
                    Some(Err(err)) => Some((Err(io::Error::other(err.to_string())), (st, limit))),
                    Some(Ok(chunk)) => {
                        let remaining = limit - sent;
                        if chunk.len() > remaining {
                            let head = chunk.slice(..remaining);
                            Some((Ok(head), (st, limit)))
                        } else {
                            let next_sent = sent + chunk.len();
                            Some((Ok(chunk), (st, next_sent)))
                        }
                    }
                }
            },
        );
        Body::from_stream(truncated)
    } else {
        Body::from_stream(upstream.bytes_stream())
    };
    let mut resp = Response::new(body);
    *resp.status_mut() = upstream_status;
    *resp.headers_mut() = resp_headers;
    resp
}
