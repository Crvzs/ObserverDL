//! Locked-down `mlua` sandbox with safe stdlibs, memory/instruction budgets,
//! and Rust-mediated HTTP/JSON/HTML/regex host helpers.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use mlua::{
    Debug, FromLuaMulti, Function, HookTriggers, Lua, LuaOptions, MultiValue, StdLib, Table, Value,
    Variadic, VmState,
};
use observerdl_core::sanitize::sanitize_filename;
use regex::Regex;
use scraper::{Html, Selector};
use url::Url;

use crate::host_http::{HostHttp, HostHttpError};
use crate::types::{
    ResolverFailure, ResolverFailureKind, ResolverItem, ResolverMeta, ResolverOutput,
};

const DEFAULT_MEMORY_LIMIT_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_INSTRUCTION_LIMIT: u64 = 1_000_000;
const DEFAULT_MAX_HTTP_REQUESTS: usize = 32;
const DEFAULT_MAX_REDIRECTS: usize = 5;
const DEFAULT_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const HOOK_INSTRUCTION_STEP: u32 = 1_000;
const MAX_SELECTOR_RESULTS: usize = 1_000;
const MAX_REGEX_MATCHES: usize = 1_000;
const MAX_URL_LEN: usize = 8_192;

/// Sandbox limits and host HTTP policy.
#[derive(Debug, Clone)]
pub struct SandboxConfig {
    /// Per-VM Lua allocator cap in bytes.
    pub memory_limit_bytes: usize,
    /// Maximum number of VM instructions executed per script call.
    pub instruction_limit: u64,
    /// Maximum host HTTP requests allowed per resolver call.
    pub max_http_requests: usize,
    /// Maximum redirects followed by host HTTP helpers.
    pub max_http_redirects: usize,
    /// Maximum response body size accepted by host HTTP helpers.
    pub max_response_bytes: usize,
    /// TCP connect timeout for host HTTP requests.
    pub connect_timeout: Duration,
    /// Overall request timeout for host HTTP requests.
    pub request_timeout: Duration,
    /// Test-only opt-in allowing plain `http://` to loopback hosts.
    pub allow_loopback_http: bool,
    /// Test-only host origin rewrites (e.g., production origin -> local mock server).
    pub host_rewrites: BTreeMap<String, String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            instruction_limit: DEFAULT_INSTRUCTION_LIMIT,
            max_http_requests: DEFAULT_MAX_HTTP_REQUESTS,
            max_http_redirects: DEFAULT_MAX_REDIRECTS,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            allow_loopback_http: false,
            host_rewrites: BTreeMap::new(),
        }
    }
}

/// Typed failures produced by the sandbox.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SandboxError {
    /// Script exceeded the per-call VM instruction budget (e.g., infinite loop).
    #[error("instruction budget exceeded ({0} instructions)")]
    InstructionBudgetExceeded(u64),
    /// Script exceeded the per-call VM memory limit.
    #[error("memory limit exceeded: {0}")]
    MemoryLimitExceeded(String),
    /// Host HTTP helper rejected a request by sandbox policy.
    #[error("HTTP request rejected: {0}")]
    HttpRejected(String),
    /// Script returned output that violated the resolver contract.
    #[error("invalid resolver output: {0}")]
    InvalidOutput(String),
    /// Runtime or compile error raised by Lua code.
    #[error("lua error: {0}")]
    Lua(String),
}

/// Lua sandbox factory. Each operation creates a fresh VM with fresh budgets.
#[derive(Debug, Clone)]
pub struct LuaSandbox {
    config: SandboxConfig,
}

impl LuaSandbox {
    /// Creates a sandbox using production defaults (HTTPS-only, 16 MiB, 1M instructions).
    pub fn new(config: SandboxConfig) -> Self {
        Self { config }
    }

    /// Returns the active sandbox configuration.
    pub fn config(&self) -> &SandboxConfig {
        &self.config
    }

    /// Compiles and validates a resolver script against the sandbox contract.
    pub fn load_script(&self, source: &str) -> Result<LuaScript, SandboxError> {
        let (lua, budget_hit, _counter) = self.create_vm()?;
        lua.load(source)
            .set_name("resolver")
            .into_function()
            .map_err(|err| map_lua_error(err, &budget_hit, self.config.instruction_limit))?;
        Ok(LuaScript {
            source: source.to_string(),
            sandbox: self.clone(),
        })
    }

    /// Evaluates raw Lua code in a fresh sandbox VM (with global `ctx` host helpers).
    pub fn eval<T: FromLuaMulti>(&self, source: &str) -> Result<T, SandboxError> {
        let (lua, budget_hit, _counter) = self.create_vm()?;
        lua.load(source)
            .set_name("sandbox-eval")
            .eval::<T>()
            .map_err(|err| map_lua_error(err, &budget_hit, self.config.instruction_limit))
    }

    fn create_vm(
        &self,
    ) -> Result<(Lua, Arc<AtomicBool>, Arc<AtomicU64>), SandboxError> {
        let libs = StdLib::TABLE | StdLib::STRING | StdLib::UTF8 | StdLib::MATH;
        let lua = Lua::new_with(libs, LuaOptions::default())
            .map_err(|err| SandboxError::Lua(err.to_string()))?;

        lua.set_memory_limit(self.config.memory_limit_bytes)
            .map_err(|err| SandboxError::Lua(format!("failed to set memory limit: {err}")))?;

        let exhausted = Arc::new(AtomicBool::new(false));
        let executed = Arc::new(AtomicU64::new(0));
        let limit = self.config.instruction_limit;

        let hook_exhausted = Arc::clone(&exhausted);
        let hook_executed = Arc::clone(&executed);
        let triggers = HookTriggers {
            every_nth_instruction: Some(HOOK_INSTRUCTION_STEP),
            ..Default::default()
        };
        lua.set_hook(triggers, move |_lua: &Lua, _debug: Debug| {
            if hook_exhausted.load(Ordering::SeqCst) {
                return Err(mlua::Error::RuntimeError(
                    "observerdl_instruction_budget_exceeded".to_string(),
                ));
            }
            let step = u64::from(HOOK_INSTRUCTION_STEP);
            let total = hook_executed.fetch_add(step, Ordering::Relaxed) + step;
            if total > limit {
                hook_exhausted.store(true, Ordering::SeqCst);
                Err(mlua::Error::RuntimeError(
                    "observerdl_instruction_budget_exceeded".to_string(),
                ))
            } else {
                Ok(VmState::Continue)
            }
        });

        // Defense in depth: remove any globals that could escape the sandbox even though
        // only safe stdlib subsets are opened.
        let globals = lua.globals();
        for name in [
            "io",
            "os",
            "debug",
            "package",
            "require",
            "dofile",
            "loadfile",
            "load",
            "ffi",
            "jit",
            "collectgarbage",
            "getfenv",
            "setfenv",
        ] {
            globals
                .set(name, Value::Nil)
                .map_err(|err| SandboxError::Lua(err.to_string()))?;
        }

        // Wrap `pcall` and `xpcall` so Lua scripts cannot catch and swallow sandbox
        // termination errors (instruction budget or allocator memory limit).
        for protected_name in ["pcall", "xpcall"] {
            if let Ok(orig) = globals.get::<Function>(protected_name) {
                let flag = Arc::clone(&exhausted);
                let wrapped = lua
                    .create_function(move |_lua, args: MultiValue| {
                        if flag.load(Ordering::SeqCst) {
                            return Err(mlua::Error::RuntimeError(
                                "observerdl_instruction_budget_exceeded".to_string(),
                            ));
                        }
                        let results: MultiValue = orig.call(args)?;
                        if flag.load(Ordering::SeqCst) {
                            return Err(mlua::Error::RuntimeError(
                                "observerdl_instruction_budget_exceeded".to_string(),
                            ));
                        }
                        if matches!(results.front(), Some(Value::Boolean(false))) {
                            if let Some(Value::String(err_str)) = results.get(1) {
                                let msg = err_str.to_string_lossy();
                                if msg.contains("observerdl_instruction_budget_exceeded") {
                                    flag.store(true, Ordering::SeqCst);
                                    return Err(mlua::Error::RuntimeError(
                                        "observerdl_instruction_budget_exceeded".to_string(),
                                    ));
                                }
                                if msg.contains("not enough memory") {
                                    return Err(mlua::Error::MemoryError(msg));
                                }
                            }
                        }
                        Ok(results)
                    })
                    .map_err(|err| SandboxError::Lua(err.to_string()))?;
                globals
                    .set(protected_name, wrapped)
                    .map_err(|err| SandboxError::Lua(err.to_string()))?;
            }
        }

        let requests_made = Arc::new(AtomicUsize::new(0));
        let ctx = self.build_ctx(&lua, requests_made)?;
        globals
            .set("ctx", ctx)
            .map_err(|err| SandboxError::Lua(err.to_string()))?;

        Ok((lua, exhausted, executed))
    }

    fn build_ctx(
        &self,
        lua: &Lua,
        requests_made: Arc<AtomicUsize>,
    ) -> Result<Table, SandboxError> {
        let ctx = lua
            .create_table()
            .map_err(|err| SandboxError::Lua(err.to_string()))?;

        let http = Arc::new(HostHttp::new(self.config.clone(), requests_made));

        let http_get = {
            let http = Arc::clone(&http);
            lua.create_function(move |lua, args: Variadic<Value>| {
                let url = arg_string(&args, 0, "http_get url")?;
                let headers = parse_headers_arg(args.get(1))?;
                let resp = http
                    .request("GET", &url, None, &headers)
                    .map_err(host_http_to_lua)?;
                response_to_table(lua, resp)
            })
            .map_err(|err| SandboxError::Lua(err.to_string()))?
        };

        let http_post = {
            let http = Arc::clone(&http);
            lua.create_function(move |lua, args: Variadic<Value>| {
                let url = arg_string(&args, 0, "http_post url")?;
                let body = arg_string(&args, 1, "http_post body")?;
                let headers = parse_headers_arg(args.get(2))?;
                let resp = http
                    .request("POST", &url, Some(&body), &headers)
                    .map_err(host_http_to_lua)?;
                response_to_table(lua, resp)
            })
            .map_err(|err| SandboxError::Lua(err.to_string()))?
        };

        let json_decode_fn = lua
            .create_function(|lua, text: String| {
                let value: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|err| mlua::Error::RuntimeError(format!("json_decode: {err}")))?;
                json_to_lua(lua, &value)
            })
            .map_err(|err| SandboxError::Lua(err.to_string()))?;

        let html_select_fn = lua
            .create_function(|lua, args: Variadic<Value>| {
                let html = arg_string(&args, 0, "html_select html")?;
                let css = arg_string(&args, 1, "html_select css_selector")?;
                let selector = Selector::parse(&css).map_err(|err| {
                    mlua::Error::RuntimeError(format!("html_select invalid selector: {err:?}"))
                })?;
                let document = Html::parse_document(&html);
                let results = lua.create_table()?;
                for (idx, element) in document.select(&selector).take(MAX_SELECTOR_RESULTS).enumerate() {
                    let item = lua.create_table()?;
                    item.set("tag", element.value().name())?;
                    let text = element
                        .text()
                        .collect::<Vec<_>>()
                        .join("")
                        .trim()
                        .to_string();
                    item.set("text", text)?;
                    item.set("html", element.html())?;
                    let attrs = lua.create_table()?;
                    for (name, value) in element.value().attrs() {
                        attrs.set(name, value)?;
                    }
                    item.set("attrs", attrs)?;
                    results.set(idx + 1, item)?;
                }
                Ok(results)
            })
            .map_err(|err| SandboxError::Lua(err.to_string()))?;

        let regex_captures_fn = lua
            .create_function(|lua, args: Variadic<Value>| {
                let pattern = arg_string(&args, 0, "regex_captures pattern")?;
                let text = arg_string(&args, 1, "regex_captures text")?;
                let regex = Regex::new(&pattern).map_err(|err| {
                    mlua::Error::RuntimeError(format!("regex_captures invalid pattern: {err}"))
                })?;
                let results = lua.create_table()?;
                for (idx, caps) in regex.captures_iter(&text).take(MAX_REGEX_MATCHES).enumerate() {
                    let row = lua.create_table()?;
                    for group in 0..caps.len() {
                        let value = caps
                            .get(group)
                            .map(|m| m.as_str().to_string())
                            .unwrap_or_default();
                        row.set(group + 1, value)?;
                    }
                    results.set(idx + 1, row)?;
                }
                Ok(results)
            })
            .map_err(|err| SandboxError::Lua(err.to_string()))?;

        ctx.set("http_get", http_get)
            .and_then(|()| ctx.set("http_post", http_post))
            .and_then(|()| ctx.set("json_decode", json_decode_fn))
            .and_then(|()| ctx.set("html_select", html_select_fn))
            .and_then(|()| ctx.set("regex_captures", regex_captures_fn))
            .map_err(|err| SandboxError::Lua(err.to_string()))?;

        Ok(ctx)
    }
}

/// A compiled resolver script bound to a [`LuaSandbox`] configuration.
#[derive(Debug, Clone)]
pub struct LuaScript {
    source: String,
    sandbox: LuaSandbox,
}

impl LuaScript {
    /// Reads the declared `meta = { id, version, domains }` table from the script.
    pub fn meta(&self) -> Result<ResolverMeta, SandboxError> {
        let (lua, budget_hit, _) = self.sandbox.create_vm()?;
        lua.load(&self.source)
            .set_name("resolver")
            .exec()
            .map_err(|err| map_lua_error(err, &budget_hit, self.sandbox.config.instruction_limit))?;
        let result = (|| {
            let globals = lua.globals();
            let meta_val: Value = globals
                .get("meta")
                .map_err(|err| SandboxError::InvalidOutput(format!("missing meta table: {err}")))?;
            let Value::Table(meta) = meta_val else {
                return Err(SandboxError::InvalidOutput(
                    "meta must be a table".to_string(),
                ));
            };
            parse_meta(&meta)
        })();
        result.map_err(|err| match err {
            SandboxError::InvalidOutput(_) => err,
            other => other,
        })
    }

    /// Calls the script's `can_handle(url) -> boolean` function.
    pub fn can_handle(&self, url: &str) -> Result<bool, SandboxError> {
        let (lua, budget_hit, _) = self.sandbox.create_vm()?;
        let result = (|| -> mlua::Result<bool> {
            lua.load(&self.source).set_name("resolver").exec()?;
            let globals = lua.globals();
            let can_handle: mlua::Function = globals.get("can_handle").map_err(|_| {
                mlua::Error::RuntimeError("resolver script is missing can_handle(url)".to_string())
            })?;
            let value: Value = can_handle.call(url)?;
            match value {
                Value::Boolean(b) => Ok(b),
                other => Err(mlua::Error::RuntimeError(format!(
                    "can_handle must return a boolean, got {}",
                    other.type_name()
                ))),
            }
        })();
        result.map_err(|err| map_lua_error(err, &budget_hit, self.sandbox.config.instruction_limit))
    }

    /// Calls `resolve(url, ctx)` and validates/sanitizes the returned items or typed failure.
    pub fn resolve(&self, url: &str) -> Result<ResolverOutput, SandboxError> {
        let (lua, budget_hit, _) = self.sandbox.create_vm()?;
        let outcome = (|| -> Result<ResolverOutput, SandboxError> {
            lua.load(&self.source)
                .set_name("resolver")
                .exec()
                .map_err(|err| map_lua_error(err, &budget_hit, self.sandbox.config.instruction_limit))?;
            let globals = lua.globals();
            let resolve: mlua::Function = globals.get("resolve").map_err(|_| {
                SandboxError::InvalidOutput("resolver script is missing resolve(url, ctx)".to_string())
            })?;
            let ctx: Table = globals
                .get("ctx")
                .map_err(|err| SandboxError::InvalidOutput(format!("missing ctx table: {err}")))?;
            let value: Value = resolve
                .call((url, ctx))
                .map_err(|err| map_lua_error(err, &budget_hit, self.sandbox.config.instruction_limit))?;
            parse_resolve_output(value)
        })();
        outcome
    }
}

fn arg_string(args: &Variadic<Value>, index: usize, label: &str) -> mlua::Result<String> {
    match args.get(index) {
        Some(Value::String(s)) => Ok(s.to_string_lossy()),
        Some(other) => Err(mlua::Error::RuntimeError(format!(
            "{label} must be a string, got {}",
            other.type_name()
        ))),
        None => Err(mlua::Error::RuntimeError(format!("{label} is required"))),
    }
}

fn parse_headers_arg(value: Option<&Value>) -> mlua::Result<Vec<(String, String)>> {
    match value {
        None | Some(Value::Nil) => Ok(Vec::new()),
        Some(Value::Table(table)) => {
            let mut headers = Vec::new();
            for pair in table.pairs::<Value, Value>() {
                let (key, val) = pair?;
                let Value::String(key) = key else {
                    return Err(mlua::Error::RuntimeError(
                        "headers keys must be strings".to_string(),
                    ));
                };
                let Value::String(val) = val else {
                    return Err(mlua::Error::RuntimeError(
                        "headers values must be strings".to_string(),
                    ));
                };
                headers.push((key.to_string_lossy(), val.to_string_lossy()));
            }
            Ok(headers)
        }
        Some(other) => Err(mlua::Error::RuntimeError(format!(
            "headers must be a table, got {}",
            other.type_name()
        ))),
    }
}

fn host_http_to_lua(err: HostHttpError) -> mlua::Error {
    match err {
        HostHttpError::Rejected(reason) => {
            mlua::Error::RuntimeError(format!("observerdl_http_rejected: {reason}"))
        }
        HostHttpError::Transport(reason) => {
            mlua::Error::RuntimeError(format!("observerdl_http_error: {reason}"))
        }
    }
}

fn response_to_table(lua: &Lua, resp: crate::host_http::HostHttpResponse) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("ok", (200..300).contains(&resp.status))?;
    table.set("status", i64::from(resp.status))?;
    table.set("body", resp.body)?;
    table.set("url", resp.final_url)?;
    let headers = lua.create_table()?;
    for (name, value) in resp.headers {
        headers.set(name, value)?;
    }
    table.set("headers", headers)?;
    Ok(table)
}

fn json_to_lua(lua: &Lua, value: &serde_json::Value) -> mlua::Result<Value> {
    match value {
        serde_json::Value::Null => Ok(Value::Nil),
        serde_json::Value::Bool(b) => Ok(Value::Boolean(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::Integer(i))
            } else if let Some(u) = n.as_u64() {
                match i64::try_from(u) {
                    Ok(i) => Ok(Value::Integer(i)),
                    Err(_) => n.as_f64().map(Value::Number).ok_or_else(|| {
                        mlua::Error::RuntimeError("json number out of range".to_string())
                    }),
                }
            } else {
                n.as_f64()
                    .map(Value::Number)
                    .ok_or_else(|| mlua::Error::RuntimeError("json number out of range".to_string()))
            }
        }
        serde_json::Value::String(s) => Ok(Value::String(lua.create_string(s)?)),
        serde_json::Value::Array(items) => {
            let table = lua.create_table()?;
            for (idx, item) in items.iter().enumerate() {
                table.set(idx + 1, json_to_lua(lua, item)?)?;
            }
            Ok(Value::Table(table))
        }
        serde_json::Value::Object(map) => {
            let table = lua.create_table()?;
            for (key, val) in map {
                table.set(key.as_str(), json_to_lua(lua, val)?)?;
            }
            Ok(Value::Table(table))
        }
    }
}

fn parse_meta(meta: &Table) -> Result<ResolverMeta, SandboxError> {
    let id: String = meta
        .get("id")
        .map_err(|e| SandboxError::InvalidOutput(format!("meta.id must be a string: {e}")))?;
    let version: String = meta
        .get("version")
        .map_err(|e| SandboxError::InvalidOutput(format!("meta.version must be a string: {e}")))?;
    if id.trim().is_empty() {
        return Err(SandboxError::InvalidOutput("meta.id is empty".to_string()));
    }
    if version.trim().is_empty() {
        return Err(SandboxError::InvalidOutput(
            "meta.version is empty".to_string(),
        ));
    }
    let domains_val: Value = meta
        .get("domains")
        .map_err(|e| SandboxError::InvalidOutput(format!("meta.domains must be a table: {e}")))?;
    let Value::Table(domains_table) = domains_val else {
        return Err(SandboxError::InvalidOutput(
            "meta.domains must be a table".to_string(),
        ));
    };
    let mut domains = Vec::new();
    for domain in domains_table.sequence_values::<String>() {
        let domain =
            domain.map_err(|e| SandboxError::InvalidOutput(format!("meta.domains entry: {e}")))?;
        let normalized = domain.trim().trim_start_matches('*').trim_start_matches('.').to_ascii_lowercase();
        if !normalized.is_empty() {
            domains.push(normalized);
        }
    }
    if domains.is_empty() {
        return Err(SandboxError::InvalidOutput(
            "meta.domains must contain at least one domain".to_string(),
        ));
    }
    Ok(ResolverMeta {
        id,
        version,
        domains,
    })
}

fn parse_resolve_output(value: Value) -> Result<ResolverOutput, SandboxError> {
    let Value::Table(out) = value else {
        return Err(SandboxError::InvalidOutput(
            "resolve must return a table".to_string(),
        ));
    };
    let ok = match out
        .get::<Value>("ok")
        .map_err(|e| SandboxError::InvalidOutput(format!("invalid ok field: {e}")))?
    {
        Value::Boolean(b) => b,
        other => {
            return Err(SandboxError::InvalidOutput(format!(
                "ok must be a boolean, got {}",
                other.type_name()
            )))
        }
    };

    if !ok {
        let error_kind: String = out
            .get("error")
            .map_err(|e| SandboxError::InvalidOutput(format!("failure error must be a string: {e}")))?;
        let kind: ResolverFailureKind = error_kind.parse().map_err(SandboxError::InvalidOutput)?;
        let message = match out.get::<Value>("message") {
            Ok(Value::String(s)) => s.to_string_lossy(),
            Ok(Value::Nil) | Err(_) => kind.as_str().to_string(),
            Ok(other) => {
                return Err(SandboxError::InvalidOutput(format!(
                    "failure message must be a string, got {}",
                    other.type_name()
                )))
            }
        };
        return Ok(ResolverOutput::Failure(ResolverFailure { kind, message }));
    }

    let items_val: Value = out
        .get("items")
        .map_err(|e| SandboxError::InvalidOutput(format!("items must be a table: {e}")))?;
    let Value::Table(items_table) = items_val else {
        return Err(SandboxError::InvalidOutput(
            "items must be a table".to_string(),
        ));
    };

    let mut items = Vec::new();
    for item_val in items_table.sequence_values::<Value>() {
        let item_val = item_val.map_err(|e| SandboxError::InvalidOutput(format!("items entry: {e}")))?;
        let Value::Table(item) = item_val else {
            return Err(SandboxError::InvalidOutput(
                "each item must be a table".to_string(),
            ));
        };

        let raw_filename: String = item
            .get("filename")
            .map_err(|e| SandboxError::InvalidOutput(format!("item.filename must be a string: {e}")))?;
        let filename = sanitize_filename(&raw_filename);

        let raw_url: String = item
            .get("url")
            .map_err(|e| SandboxError::InvalidOutput(format!("item.url must be a string: {e}")))?;
        let url = raw_url.trim().to_string();
        if url.is_empty() || url.len() > MAX_URL_LEN {
            return Err(SandboxError::InvalidOutput(
                "item.url is empty or too long".to_string(),
            ));
        }
        let parsed = Url::parse(&url)
            .map_err(|e| SandboxError::InvalidOutput(format!("item.url is invalid: {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(SandboxError::InvalidOutput(format!(
                "item.url must use http or https, got '{}'",
                parsed.scheme()
            )));
        }

        let size = parse_optional_size(&item, "size")?;

        let mut headers = BTreeMap::new();
        match item.get::<Value>("headers") {
            Ok(Value::Table(table)) => {
                for pair in table.pairs::<Value, Value>() {
                    let (key, val) = pair
                        .map_err(|e| SandboxError::InvalidOutput(format!("item.headers: {e}")))?;
                    let (Value::String(key), Value::String(val)) = (key, val) else {
                        return Err(SandboxError::InvalidOutput(
                            "item.headers must map strings to strings".to_string(),
                        ));
                    };
                    let key = key.to_string_lossy();
                    let val = val.to_string_lossy();
                    if key.is_empty()
                        || key.contains(['\r', '\n', ':'])
                        || val.contains(['\r', '\n', '\0'])
                    {
                        return Err(SandboxError::InvalidOutput(
                            "item.headers contains an invalid header".to_string(),
                        ));
                    }
                    headers.insert(key, val);
                }
            }
            Ok(Value::Nil) | Err(_) => {}
            Ok(other) => {
                return Err(SandboxError::InvalidOutput(format!(
                    "item.headers must be a table, got {}",
                    other.type_name()
                )))
            }
        }

        let group = match item.get::<Value>("group") {
            Ok(Value::String(s)) => {
                let raw = s.to_string_lossy();
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(sanitize_filename(trimmed))
                }
            }
            Ok(Value::Nil) | Err(_) => None,
            Ok(other) => {
                return Err(SandboxError::InvalidOutput(format!(
                    "item.group must be a string, got {}",
                    other.type_name()
                )))
            }
        };

        items.push(ResolverItem {
            filename,
            url,
            size,
            headers,
            group,
        });
    }

    Ok(ResolverOutput::Items(items))
}

fn parse_optional_size(item: &Table, key: &str) -> Result<Option<u64>, SandboxError> {
    match item.get::<Value>(key) {
        Ok(Value::Nil) | Err(_) => Ok(None),
        Ok(Value::Integer(i)) if i >= 0 => Ok(Some(i as u64)),
        Ok(Value::Number(n)) if n.is_finite() && n >= 0.0 => Ok(Some(n as u64)),
        Ok(Value::String(s)) => {
            let text = s.to_string_lossy();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                trimmed
                    .parse::<u64>()
                    .map(Some)
                    .map_err(|_| SandboxError::InvalidOutput(format!("{key} is not a valid size")))
            }
        }
        Ok(other) => Err(SandboxError::InvalidOutput(format!(
            "{key} must be a non-negative number, got {}",
            other.type_name()
        ))),
    }
}

fn map_lua_error(err: mlua::Error, budget_hit: &AtomicBool, limit: u64) -> SandboxError {
    if budget_hit.load(Ordering::SeqCst) {
        return SandboxError::InstructionBudgetExceeded(limit);
    }
    if let mlua::Error::MemoryError(msg) = &err {
        return SandboxError::MemoryLimitExceeded(msg.clone());
    }
    let text = err.to_string();
    if text.contains("observerdl_instruction_budget_exceeded") {
        return SandboxError::InstructionBudgetExceeded(limit);
    }
    if text.contains("memory error") || text.contains("memory limit") || text.contains("not enough memory")
    {
        return SandboxError::MemoryLimitExceeded(text);
    }
    if let Some(idx) = text.find("observerdl_http_rejected:") {
        let reason = text[idx + "observerdl_http_rejected:".len()..]
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        return SandboxError::HttpRejected(reason);
    }
    if let Some(idx) = text.find("observerdl_http_error:") {
        let reason = text[idx + "observerdl_http_error:".len()..]
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        return SandboxError::Lua(format!("HTTP request failed: {reason}"));
    }
    SandboxError::Lua(text)
}
