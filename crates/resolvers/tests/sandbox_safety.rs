use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use observerdl_core::sanitize::sanitize_filename;
use observerdl_resolvers::{
    LuaSandbox, ResolverFailureKind, ResolverOutput, SandboxConfig, SandboxError,
};

async fn spawn_mock(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn test_dangerous_globals_and_libraries_are_nil() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let result: String = sandbox
        .eval(
            r#"
            local forbidden = { "io", "os", "debug", "package", "require", "dofile", "loadfile", "load", "ffi", "jit" }
            for _, name in ipairs(forbidden) do
                if _G[name] ~= nil then
                    return name
                end
            end
            return "ok"
            "#,
        )
        .unwrap();
    assert_eq!(result, "ok");

    let libs: bool = sandbox
        .eval(
            r#"
            return type(table) == "table"
                and type(string) == "table"
                and type(utf8) == "table"
                and type(math) == "table"
                and type(io) == "nil"
                and type(os) == "nil"
                and type(debug) == "nil"
                and type(package) == "nil"
            "#,
        )
        .unwrap();
    assert!(libs);
}

#[test]
fn test_infinite_loop_hits_instruction_budget() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let err = sandbox.eval::<()>("while true do end").unwrap_err();
    match err {
        SandboxError::InstructionBudgetExceeded(limit) => {
            assert_eq!(limit, 1_000_000);
        }
        other => panic!("expected instruction budget error, got {other:?}"),
    }

    // A second call on the same sandbox still has a fresh budget.
    let ok: i64 = sandbox.eval("return 40 + 2").unwrap();
    assert_eq!(ok, 42);
}

#[test]
fn test_memory_bomb_hits_memory_limit() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let err = sandbox
        .eval::<()>(
            r#"
            local s = "xxxxxxxxxxxxxxxx"
            while true do
                s = s .. s
            end
            "#,
        )
        .unwrap_err();
    assert!(
        matches!(err, SandboxError::MemoryLimitExceeded(_)),
        "expected memory limit error, got {err:?}"
    );
}

#[test]
fn test_http_rejects_plain_http_urls_in_production_mode() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let script = sandbox
        .load_script(
            r#"
            meta = { id = "test", version = "1.0.0", domains = { "example.com" } }
            function can_handle(url) return true end
            function resolve(url, ctx)
                local r = ctx.http_get("http://example.com/file")
                return { ok = true, items = {} }
            end
            "#,
        )
        .unwrap();
    let err = script.resolve("https://example.com/file").unwrap_err();
    match err {
        SandboxError::HttpRejected(reason) => {
            assert!(reason.to_lowercase().contains("https"), "reason: {reason}");
        }
        other => panic!("expected HttpRejected, got {other:?}"),
    }
}

#[test]
fn test_http_post_rejects_plain_http_urls_in_production_mode() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let err = sandbox
        .eval::<()>(r#"return ctx.http_post("http://example.com/api", "a=1")"#)
        .unwrap_err();
    assert!(matches!(err, SandboxError::HttpRejected(_)), "{err:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_oversized_body_and_valid_loopback_http_request() {
    let router = Router::new()
        .route("/small", get(|| async { "hello world" }))
        .route("/big", get(|| async { vec![b'x'; 4096] }))
        .route("/missing", get(|| async { StatusCode::NOT_FOUND }))
        .route(
            "/post",
            post(|body: String| async move { format!("echo:{body}") }),
        );
    let (base, _handle) = spawn_mock(router).await;

    let config = SandboxConfig {
        allow_loopback_http: true,
        max_response_bytes: 1024,
        ..Default::default()
    };
    let sandbox = Arc::new(LuaSandbox::new(config));
    let base_owned = base.clone();

    let outcome = tokio::task::spawn_blocking(move || {
        let small: String = sandbox
            .eval(&format!(
                r#"
                local r = ctx.http_get("{base_owned}/small")
                return tostring(r.ok) .. "|" .. tostring(r.status) .. "|" .. r.body
                "#
            ))
            .unwrap();

        let big = sandbox
            .eval::<()>(&format!(r#"return ctx.http_get("{base_owned}/big")"#))
            .unwrap_err();

        let missing: String = sandbox
            .eval(&format!(
                r#"
                local r = ctx.http_get("{base_owned}/missing")
                return tostring(r.ok) .. "|" .. tostring(r.status)
                "#
            ))
            .unwrap();

        let posted: String = sandbox
            .eval(&format!(
                r#"
                local r = ctx.http_post("{base_owned}/post", "a=1", {{ ["Content-Type"] = "application/x-www-form-urlencoded" }})
                return r.body
                "#
            ))
            .unwrap();

        (small, big, missing, posted)
    })
    .await
    .unwrap();

    assert_eq!(outcome.0, "true|200|hello world");
    assert!(
        matches!(outcome.1, SandboxError::HttpRejected(_)),
        "expected body cap rejection, got {:?}",
        outcome.1
    );
    assert_eq!(outcome.2, "false|404");
    assert_eq!(outcome.3, "echo:a=1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_redirect_loop_is_capped() {
    let router = Router::new().route(
        "/loop",
        get(|| async {
            let mut headers = HeaderMap::new();
            headers.insert(header::LOCATION, header::HeaderValue::from_static("/loop"));
            (StatusCode::FOUND, headers, Body::empty()).into_response()
        }),
    );
    let (base, _handle) = spawn_mock(router).await;

    let config = SandboxConfig {
        allow_loopback_http: true,
        max_http_redirects: 2,
        ..Default::default()
    };
    let sandbox = Arc::new(LuaSandbox::new(config));
    let base_owned = base.clone();
    let err = tokio::task::spawn_blocking(move || {
        sandbox
            .eval::<()>(&format!(r#"return ctx.http_get("{base_owned}/loop")"#))
            .unwrap_err()
    })
    .await
    .unwrap();
    match err {
        SandboxError::HttpRejected(reason) => {
            assert!(reason.contains("redirect limit"), "reason: {reason}");
        }
        other => panic!("expected redirect limit rejection, got {other:?}"),
    }
}

#[test]
fn test_valid_script_returns_sanitized_items_and_typed_failures() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let script = sandbox
        .load_script(
            r#"
            meta = { id = "demo", version = "1.2.3", domains = { "Demo.Example", "*.alt.example" } }

            function can_handle(url)
                return string.find(url, "example") ~= nil
            end

            function resolve(url, ctx)
                if string.find(url, "offline") then
                    return { ok = false, error = "Offline", message = "file removed" }
                elseif string.find(url, "login") then
                    return { ok = false, error = "LoginRequired" }
                elseif string.find(url, "captcha") then
                    return { ok = false, error = "CaptchaRequired", message = "solve captcha" }
                elseif string.find(url, "rate") then
                    return { ok = false, error = "RateLimited", message = "429" }
                elseif string.find(url, "unsupported") then
                    return { ok = false, error = "Unsupported", message = "bad link" }
                end
                return {
                    ok = true,
                    items = {
                        {
                            filename = "../../evil?.exe",
                            url = "https://cdn.example.com/files/evil.exe",
                            size = 12345,
                            headers = { Referer = "https://demo.example/" },
                            group = "Folder/One",
                        },
                        {
                            filename = "CON",
                            url = "https://cdn.example.com/CON",
                        },
                    },
                }
            end
            "#,
        )
        .unwrap();

    let meta = script.meta().unwrap();
    assert_eq!(meta.id, "demo");
    assert_eq!(meta.version, "1.2.3");
    assert_eq!(meta.domains, vec!["demo.example", "alt.example"]);

    assert!(script.can_handle("https://demo.example/file/1").unwrap());
    assert!(!script.can_handle("https://other.invalid/file/1").unwrap());

    match script.resolve("https://demo.example/file/1").unwrap() {
        ResolverOutput::Items(items) => {
            assert_eq!(items.len(), 2);
            let raw = "../../evil?.exe";
            assert_eq!(items[0].filename, sanitize_filename(raw));
            assert_eq!(items[0].url, "https://cdn.example.com/files/evil.exe");
            assert_eq!(items[0].size, Some(12345));
            assert_eq!(
                items[0].headers.get("Referer").map(String::as_str),
                Some("https://demo.example/")
            );
            assert_eq!(items[0].group.as_deref(), Some("Folder_One"));
            assert_eq!(items[1].filename, "_CON");
            assert_eq!(items[1].size, None);
            assert!(items[1].headers.is_empty());
            assert_eq!(items[1].group, None);
        }
        other => panic!("expected items, got {other:?}"),
    }

    match script.resolve("https://demo.example/offline").unwrap() {
        ResolverOutput::Failure(f) => {
            assert_eq!(f.kind, ResolverFailureKind::Offline);
            assert_eq!(f.message, "file removed");
        }
        other => panic!("expected failure, got {other:?}"),
    }
    for (needle, kind) in [
        ("login", ResolverFailureKind::LoginRequired),
        ("captcha", ResolverFailureKind::CaptchaRequired),
        ("rate", ResolverFailureKind::RateLimited),
        ("unsupported", ResolverFailureKind::Unsupported),
    ] {
        match script
            .resolve(&format!("https://demo.example/{needle}"))
            .unwrap()
        {
            ResolverOutput::Failure(f) => assert_eq!(f.kind, kind),
            other => panic!("expected {kind:?} failure, got {other:?}"),
        }
    }
}

#[test]
fn test_json_decode_html_select_and_regex_captures_host_helpers() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let result: String = sandbox
        .eval(
            r#"
            local data = ctx.json_decode('{"name":"clip.mp4","size":2048,"files":[{"id":"a"},{"id":"b"}]}')
            local doc = ctx.html_select('<html><body><a id="dl" class="btn primary" href="https://cdn.example/f.zip">Download now</a></body></html>', 'a#dl.btn')
            local caps = ctx.regex_captures('file/([a-z0-9]+)', 'x file/abc123 y file/zz9')
            return data.name .. "|" .. tostring(data.size) .. "|" .. data.files[2].id
                .. "|" .. tostring(#doc) .. "|" .. doc[1].tag .. "|" .. doc[1].attrs.href .. "|" .. doc[1].text
                .. "|" .. tostring(#caps) .. "|" .. caps[2][2]
            "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "clip.mp4|2048|b|1|a|https://cdn.example/f.zip|Download now|2|zz9"
    );
}

#[test]
fn test_request_budget_is_enforced() {
    let config = SandboxConfig {
        max_http_requests: 0,
        ..Default::default()
    };
    let sandbox = LuaSandbox::new(config);
    let err = sandbox
        .eval::<()>(r#"return ctx.http_get("https://example.com/")"#)
        .unwrap_err();
    match err {
        SandboxError::HttpRejected(reason) => {
            assert!(reason.contains("request limit"), "reason: {reason}");
        }
        other => panic!("expected request limit rejection, got {other:?}"),
    }
}

#[test]
fn test_invalid_output_is_rejected() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let script = sandbox
        .load_script(
            r#"
            meta = { id = "bad", version = "1.0.0", domains = { "example.com" } }
            function can_handle(url) return true end
            function resolve(url, ctx)
                return { ok = true, items = { { filename = "a.bin", url = "file:///etc/passwd" } } }
            end
            "#,
        )
        .unwrap();
    assert!(matches!(
        script.resolve("https://example.com/x").unwrap_err(),
        SandboxError::InvalidOutput(_)
    ));
}

#[test]
fn test_host_rewrites_map_production_origin_to_mock_origin() {
    let mut rewrites = BTreeMap::new();
    rewrites.insert(
        "https://example.com".to_string(),
        "http://127.0.0.1:9".to_string(),
    );
    let config = SandboxConfig {
        host_rewrites: rewrites,
        ..Default::default()
    };
    let sandbox = LuaSandbox::new(config);
    // Rewritten URL is plain http loopback but allow_loopback_http is false, so it must be rejected
    // with an HTTPS error rather than attempting a connection.
    let err = sandbox
        .eval::<()>(r#"return ctx.http_get("https://example.com/path?q=1")"#)
        .unwrap_err();
    assert!(matches!(err, SandboxError::HttpRejected(_)), "{err:?}");
}

#[test]
fn test_pcall_and_xpcall_cannot_bypass_instruction_budget() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());

    // Normal pcall still catches ordinary Lua errors.
    let ok: String = sandbox
        .eval(
            r#"
            local ok, err = pcall(function() error("ordinary") end)
            return tostring(ok) .. ":" .. tostring(err)
            "#,
        )
        .unwrap();
    assert!(ok.starts_with("false:") && ok.contains("ordinary"), "got: {ok}");

    // Malicious pcall loop cannot swallow the instruction budget hook.
    let err = sandbox
        .eval::<()>(
            r#"
            while true do
                pcall(function()
                    while true do end
                end)
            end
            "#,
        )
        .unwrap_err();
    assert!(
        matches!(err, SandboxError::InstructionBudgetExceeded(_)),
        "expected InstructionBudgetExceeded, got {err:?}"
    );

    // Malicious xpcall loop with custom error-swallowing handler cannot bypass either.
    let err = sandbox
        .eval::<()>(
            r#"
            while true do
                xpcall(
                    function() while true do end end,
                    function() return "swallowed" end
                )
            end
            "#,
        )
        .unwrap_err();
    assert!(
        matches!(err, SandboxError::InstructionBudgetExceeded(_)),
        "expected InstructionBudgetExceeded, got {err:?}"
    );
}

#[test]
fn test_pcall_cannot_bypass_memory_limit() {
    let sandbox = LuaSandbox::new(SandboxConfig::default());
    let err = sandbox
        .eval::<()>(
            r#"
            while true do
                pcall(function()
                    local s = "xxxxxxxxxxxxxxxx"
                    while true do
                        s = s .. s
                    end
                end)
            end
            "#,
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            SandboxError::MemoryLimitExceeded(_) | SandboxError::InstructionBudgetExceeded(_)
        ),
        "expected memory or instruction termination, got {err:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_cross_origin_redirect_strips_auth_and_cookie_headers() {
    let target_router = Router::new().route(
        "/landing",
        get(|headers: HeaderMap| async move {
            let auth = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("NONE");
            let cookie = headers
                .get(header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("NONE");
            let safe = headers
                .get("x-safe")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("NONE");
            format!("auth={auth}|cookie={cookie}|safe={safe}")
        }),
    );
    let (target_base, _target_handle) = spawn_mock(target_router).await;
    let target_url = format!("{target_base}/landing");

    let start_router = Router::new().route(
        "/start",
        get(move || {
            let loc = target_url.clone();
            async move {
                let mut headers = HeaderMap::new();
                headers.insert(header::LOCATION, header::HeaderValue::from_str(&loc).unwrap());
                (StatusCode::FOUND, headers, Body::empty()).into_response()
            }
        }),
    );
    let (start_base, _start_handle) = spawn_mock(start_router).await;

    let config = SandboxConfig {
        allow_loopback_http: true,
        ..Default::default()
    };
    let sandbox = Arc::new(LuaSandbox::new(config));
    let body: String = tokio::task::spawn_blocking(move || {
        sandbox
            .eval(&format!(
                r#"
                local r = ctx.http_get("{start_base}/start", {{
                    ["Authorization"] = "Bearer secret-token",
                    ["Cookie"] = "accountToken=secret-cookie",
                    ["X-Safe"] = "keep-me"
                }})
                return r.body
                "#
            ))
            .unwrap()
    })
    .await
    .unwrap();

    assert_eq!(body, "auth=NONE|cookie=NONE|safe=keep-me");
}
