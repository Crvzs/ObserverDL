use std::collections::BTreeMap;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use observerdl_resolvers::{
    ResolverFailureKind, ResolverOutput, ResolverRegistry, SandboxConfig,
};
use serde_json::json;

async fn spawn(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), handle)
}

fn config_for(base: &str, origins: &[&str]) -> SandboxConfig {
    let mut host_rewrites = BTreeMap::new();
    for origin in origins {
        host_rewrites.insert((*origin).to_string(), base.to_string());
    }
    SandboxConfig {
        allow_loopback_http: true,
        host_rewrites,
        ..Default::default()
    }
}

fn registry_for(base: &str, origins: &[&str]) -> ResolverRegistry {
    ResolverRegistry::load_embedded_with_config(config_for(base, origins)).unwrap()
}

async fn resolve(registry: ResolverRegistry, url: &'static str) -> ResolverOutput {
    tokio::task::spawn_blocking(move || registry.resolve(url).unwrap())
        .await
        .unwrap()
}

fn expect_items(output: ResolverOutput) -> Vec<observerdl_resolvers::ResolverItem> {
    match output {
        ResolverOutput::Items(items) => items,
        other => panic!("expected items, got {other:?}"),
    }
}

fn expect_failure(output: ResolverOutput, kind: ResolverFailureKind) {
    match output {
        ResolverOutput::Failure(failure) => {
            assert_eq!(failure.kind, kind, "message: {}", failure.message);
        }
        other => panic!("expected {kind:?} failure, got {other:?}"),
    }
}

#[test]
fn test_can_handle_routing_for_first_party_hosters() {
    let registry = ResolverRegistry::load_embedded().unwrap();
    let cases: &[(&str, Option<&str>)] = &[
        (
            "https://www.mediafire.com/file/abc123/My_File.zip/file",
            Some("mediafire"),
        ),
        ("https://www.mediafire.com/?abc123", Some("mediafire")),
        ("https://mediafire.com/download/abc123/My_File.zip", Some("mediafire")),
        ("https://gofile.io/d/AbC12345", Some("gofile")),
        ("https://www.gofile.io/d/AbC12345", Some("gofile")),
        ("https://pixeldrain.com/u/abc12345", Some("pixeldrain")),
        ("https://pixeldrain.com/l/list1234", Some("pixeldrain")),
        (
            "https://drive.google.com/file/d/abcDEF123/view?usp=sharing",
            Some("google_drive"),
        ),
        ("https://drive.google.com/open?id=abcDEF123", Some("google_drive")),
        ("https://drive.google.com/uc?id=abcDEF123&export=download", Some("google_drive")),
        ("https://1fichier.com/?abc123", Some("1fichier")),
        ("https://1fichier.com/file/abc123", Some("1fichier")),
        ("https://example.com/file/abc123", None),
        ("https://notmediafire.com/file/abc123/x/file", None),
        ("https://pixeldrain.com/about", None),
    ];
    for (url, expected) in cases {
        let actual = registry.find_for_url(url).map(|entry| entry.meta.id.as_str());
        assert_eq!(actual, *expected, "url: {url}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_pixeldrain_single_album_and_errors() {
    let router = Router::new()
        .route(
            "/api/file/{id}/info",
            get(|Path(id): Path<String>| async move {
                match id.as_str() {
                    "good1234" => (
                        StatusCode::OK,
                        Json(json!({
                            "id": "good1234",
                            "name": "report?.pdf",
                            "size": 2048
                        })),
                    )
                        .into_response(),
                    "missing" => StatusCode::NOT_FOUND.into_response(),
                    "limited" => StatusCode::TOO_MANY_REQUESTS.into_response(),
                    _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                }
            }),
        )
        .route(
            "/api/list/{id}",
            get(|Path(id): Path<String>| async move {
                match id.as_str() {
                    "list1234" => (
                        StatusCode::OK,
                        Json(json!({
                            "id": "list1234",
                            "title": "Project Files",
                            "files": [
                                { "id": "file1", "name": "alpha.txt", "size": 100 },
                                { "id": "file2", "name": "beta?.bin", "size": 250 }
                            ]
                        })),
                    )
                        .into_response(),
                    "missing" => StatusCode::NOT_FOUND.into_response(),
                    "limited" => StatusCode::TOO_MANY_REQUESTS.into_response(),
                    _ => StatusCode::BAD_GATEWAY.into_response(),
                }
            }),
        );
    let (base, _handle) = spawn(router).await;
    let reg = registry_for(&base, &["https://pixeldrain.com"]);

    let items = expect_items(
        resolve(reg.clone(), "https://pixeldrain.com/u/good1234").await,
    );
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].filename, "report_.pdf");
    assert_eq!(items[0].url, format!("{base}/api/file/good1234?download"));
    assert_eq!(items[0].size, Some(2048));
    assert_eq!(
        items[0].headers.get("Referer").map(String::as_str),
        Some("https://pixeldrain.com/")
    );

    let items = expect_items(
        resolve(reg.clone(), "https://pixeldrain.com/l/list1234").await,
    );
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].filename, "alpha.txt");
    assert_eq!(items[0].group.as_deref(), Some("Project Files"));
    assert_eq!(items[0].url, format!("{base}/api/file/file1?download"));
    assert_eq!(items[1].filename, "beta_.bin");
    assert_eq!(items[1].size, Some(250));
    assert_eq!(items[1].group.as_deref(), Some("Project Files"));

    expect_failure(
        resolve(reg.clone(), "https://pixeldrain.com/u/missing").await,
        ResolverFailureKind::Offline,
    );
    expect_failure(
        resolve(reg.clone(), "https://pixeldrain.com/u/limited").await,
        ResolverFailureKind::RateLimited,
    );
    expect_failure(
        resolve(reg, "https://pixeldrain.com/u/broken").await,
        ResolverFailureKind::Offline,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_gofile_guest_token_folder_and_errors() {
    let state = std::sync::Arc::new("guest-token-123".to_string());

    async fn contents(
        State(token): State<std::sync::Arc<String>>,
        Path(id): Path<String>,
        RawQuery(query): RawQuery,
        headers: HeaderMap,
    ) -> axum::response::Response {
        let wt = query.as_deref().and_then(|q| {
            q.split('&')
                .find_map(|pair| pair.strip_prefix("wt="))
                .map(ToString::to_string)
        });
        let auth_ok = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(|v| v == format!("Bearer {token}"))
            .unwrap_or(false);
        let cookie_ok = headers
            .get("cookie")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.contains(&format!("accountToken={token}")))
            .unwrap_or(false);
        let wt_ok = headers
            .get("x-website-token")
            .and_then(|v| v.to_str().ok())
            .map(|v| v == "4fd6sg89d7s6")
            .unwrap_or(false)
            && wt.as_deref() == Some("4fd6sg89d7s6");
        if !(auth_ok && cookie_ok && wt_ok) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        match id.as_str() {
            "folder1" => Json(json!({
                "status": "ok",
                "data": {
                    "id": "folder1",
                    "type": "folder",
                    "name": "My Folder",
                    "children": {
                        "f1": {
                            "id": "f1",
                            "type": "file",
                            "name": "clip?.mp4",
                            "size": 4096,
                            "link": "https://store.gofile.io/download/abc/clip.mp4"
                        },
                        "sub1": {
                            "id": "sub1",
                            "type": "folder",
                            "name": "Sub Folder",
                            "children": {
                                "f2": {
                                    "id": "f2",
                                    "type": "file",
                                    "name": "notes.txt",
                                    "size": 12,
                                    "link": "https://store.gofile.io/download/def/notes.txt"
                                }
                            }
                        }
                    }
                }
            }))
            .into_response(),
            "file1" => Json(json!({
                "status": "ok",
                "data": {
                    "id": "file1",
                    "type": "file",
                    "name": "single?.mkv",
                    "size": 9000,
                    "link": "https://store.gofile.io/download/ghi/single.mkv"
                }
            }))
            .into_response(),
            "missing" => Json(json!({ "status": "error-notFound" })).into_response(),
            "limited" => StatusCode::TOO_MANY_REQUESTS.into_response(),
            "locked" => StatusCode::FORBIDDEN.into_response(),
            _ => StatusCode::BAD_GATEWAY.into_response(),
        }
    }

    let app = Router::new()
        .route(
            "/accounts",
            post(|State(token): State<std::sync::Arc<String>>| async move {
                Json(json!({ "status": "ok", "data": { "token": *token } }))
            }),
        )
        .route("/contents/{id}", get(contents))
        .with_state(state);
    let (base, _handle) = spawn(app).await;
    let reg = registry_for(
        &base,
        &["https://api.gofile.io", "https://store.gofile.io"],
    );

    let items = expect_items(resolve(reg.clone(), "https://gofile.io/d/folder1").await);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].filename, "clip_.mp4");
    assert_eq!(items[0].url, format!("{base}/download/abc/clip.mp4"));
    assert_eq!(items[0].size, Some(4096));
    assert_eq!(items[0].group.as_deref(), Some("My Folder"));
    assert_eq!(
        items[0].headers.get("Referer").map(String::as_str),
        Some("https://gofile.io/")
    );
    assert_eq!(
        items[0].headers.get("Cookie").map(String::as_str),
        Some("accountToken=guest-token-123")
    );
    assert_eq!(items[1].filename, "notes.txt");
    assert_eq!(items[1].group.as_deref(), Some("Sub Folder"));

    let items = expect_items(resolve(reg.clone(), "https://gofile.io/d/file1").await);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].filename, "single_.mkv");
    assert_eq!(items[0].size, Some(9000));
    assert_eq!(items[0].group, None);
    assert_eq!(items[0].url, format!("{base}/download/ghi/single.mkv"));

    expect_failure(
        resolve(reg.clone(), "https://gofile.io/d/missing").await,
        ResolverFailureKind::Offline,
    );
    expect_failure(
        resolve(reg.clone(), "https://gofile.io/d/limited").await,
        ResolverFailureKind::RateLimited,
    );
    expect_failure(
        resolve(reg.clone(), "https://gofile.io/d/locked").await,
        ResolverFailureKind::LoginRequired,
    );
    expect_failure(
        resolve(reg, "https://gofile.io/d/broken").await,
        ResolverFailureKind::Offline,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_mediafire_page_parse_and_errors() {
    let router = Router::new().route(
        "/file/{key}/{name}/file",
        get(|Path((key, _name)): Path<(String, String)>| async move {
            match key.as_str() {
                "good" => Html(
                    r#"<html><head><title>Ignored Title - MediaFire</title></head><body>
                    <div class="filename">My File?.zip</div>
                    <span class="file-size">2.5 MB</span>
                    <a id="downloadButton" class="btn" href="https://download.mediafire.com/abc123/My_File.zip">Download</a>
                    </body></html>"#,
                )
                .into_response(),
                "mib" => Html(
                    r#"<html><body>
                    <div class="filename">Binary.iso</div>
                    <span class="file-size">12.5 MiB</span>
                    <a id="downloadButton" class="btn" href="https://download.mediafire.com/mib123/Binary.iso">Download</a>
                    </body></html>"#,
                )
                .into_response(),
                "captcha" => Html(
                    r#"<html><body><div>Please complete the captcha to continue</div></body></html>"#,
                )
                .into_response(),
                "removed" => Html(
                    r#"<html><body><div>This file has been removed or is no longer available.</div></body></html>"#,
                )
                .into_response(),
                "limited" => StatusCode::TOO_MANY_REQUESTS.into_response(),
                "auth" => StatusCode::FORBIDDEN.into_response(),
                _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }),
    );
    let (base, _handle) = spawn(router).await;
    let reg = registry_for(
        &base,
        &["https://www.mediafire.com", "https://download.mediafire.com"],
    );

    let items = expect_items(
        resolve(
            reg.clone(),
            "https://www.mediafire.com/file/good/My_File.zip/file",
        )
        .await,
    );
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].filename, "My File_.zip");
    assert_eq!(items[0].url, format!("{base}/abc123/My_File.zip"));
    assert_eq!(items[0].size, Some(2 * 1024 * 1024 + 512 * 1024));
    assert_eq!(
        items[0].headers.get("Referer").map(String::as_str),
        Some("https://www.mediafire.com/")
    );

    let mib_items = expect_items(
        resolve(
            reg.clone(),
            "https://www.mediafire.com/file/mib/Binary.iso/file",
        )
        .await,
    );
    assert_eq!(mib_items.len(), 1);
    assert_eq!(mib_items[0].size, Some(12 * 1024 * 1024 + 512 * 1024));

    expect_failure(
        resolve(
            reg.clone(),
            "https://www.mediafire.com/file/captcha/File.zip/file",
        )
        .await,
        ResolverFailureKind::CaptchaRequired,
    );
    expect_failure(
        resolve(
            reg.clone(),
            "https://www.mediafire.com/file/removed/File.zip/file",
        )
        .await,
        ResolverFailureKind::Offline,
    );
    expect_failure(
        resolve(
            reg.clone(),
            "https://www.mediafire.com/file/limited/File.zip/file",
        )
        .await,
        ResolverFailureKind::RateLimited,
    );
    expect_failure(
        resolve(
            reg.clone(),
            "https://www.mediafire.com/file/auth/File.zip/file",
        )
        .await,
        ResolverFailureKind::LoginRequired,
    );
    expect_failure(
        resolve(
            reg,
            "https://www.mediafire.com/file/broken/File.zip/file",
        )
        .await,
        ResolverFailureKind::Offline,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_google_drive_form_tokens_and_errors() {
    let router = Router::new().route(
        "/file/d/{id}/view",
        get(|Path(id): Path<String>| async move {
            match id.as_str() {
                "confirm1" => Html(
                    r#"<html><head><title>My Video - Google Drive</title></head><body>
                    <form id="download-form" method="get" action="https://drive.usercontent.google.com/download">
                      <input type="hidden" name="id" value="confirm1">
                      <input type="hidden" name="export" value="download">
                      <input type="hidden" name="confirm" value="CONF123">
                      <input type="hidden" name="uuid" value="UUID456">
                    </form>
                    <p>This file was too large to scan for viruses.</p>
                    </body></html>"#,
                )
                .into_response(),
                "small1" => Html(
                    r#"<html><head><title>Small Doc - Google Drive</title></head><body><p>Preview</p></body></html>"#,
                )
                .into_response(),
                "quota1" => (
                    StatusCode::FORBIDDEN,
                    Html("<html><body>Too many users have viewed or downloaded this file recently.</body></html>"),
                )
                    .into_response(),
                "private1" => (
                    StatusCode::FORBIDDEN,
                    Html("<html><body>You need access. Request access to this file.</body></html>"),
                )
                    .into_response(),
                "missing1" => StatusCode::NOT_FOUND.into_response(),
                "captcha1" => Html(
                    "<html><body>Our systems have detected unusual traffic from your computer network.</body></html>",
                )
                .into_response(),
                _ => StatusCode::BAD_GATEWAY.into_response(),
            }
        }),
    );
    let (base, _handle) = spawn(router).await;
    let reg = registry_for(&base, &["https://drive.google.com"]);

    let items = expect_items(
        resolve(
            reg.clone(),
            "https://drive.google.com/file/d/confirm1/view?usp=sharing",
        )
        .await,
    );
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].filename, "My Video");
    assert_eq!(
        items[0].url,
        format!("{base}/uc?export=download&id=confirm1&confirm=CONF123&uuid=UUID456")
    );

    let items = expect_items(
        resolve(reg.clone(), "https://drive.google.com/file/d/small1/view").await,
    );
    assert_eq!(items[0].filename, "Small Doc");
    assert_eq!(
        items[0].url,
        format!("{base}/uc?export=download&id=small1")
    );

    let items = expect_items(
        resolve(reg.clone(), "https://drive.google.com/open?id=small1").await,
    );
    assert_eq!(items[0].filename, "Small Doc");
    assert_eq!(
        items[0].url,
        format!("{base}/uc?export=download&id=small1")
    );

    expect_failure(
        resolve(
            reg.clone(),
            "https://drive.google.com/file/d/quota1/view",
        )
        .await,
        ResolverFailureKind::RateLimited,
    );
    expect_failure(
        resolve(
            reg.clone(),
            "https://drive.google.com/file/d/private1/view",
        )
        .await,
        ResolverFailureKind::LoginRequired,
    );
    expect_failure(
        resolve(
            reg.clone(),
            "https://drive.google.com/file/d/missing1/view",
        )
        .await,
        ResolverFailureKind::Offline,
    );
    expect_failure(
        resolve(
            reg.clone(),
            "https://drive.google.com/file/d/captcha1/view",
        )
        .await,
        ResolverFailureKind::CaptchaRequired,
    );
    expect_failure(
        resolve(
            reg,
            "https://drive.google.com/file/d/broken1/view",
        )
        .await,
        ResolverFailureKind::Offline,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_onefichier_form_flow_and_errors() {
    let router = Router::new()
        .route(
            "/",
            get(|RawQuery(query): RawQuery| async move {
                match query.as_deref() {
                    Some("good123") => Html(
                        r#"<html><head><title>Archive?.7z - 1fichier.com</title></head><body>
                        <form action="/" method="post">
                          <input type="hidden" name="adz" value="AZ1">
                          <input type="hidden" name="dl" value="DL2">
                          <button type="submit">Download</button>
                        </form>
                        </body></html>"#,
                    )
                    .into_response(),
                    Some("js123") => Html(
                        r#"<html><head><title>JsFallback.7z - 1fichier.com</title></head><body>
                        <form action="/" method="post">
                          <input type="hidden" name="adz" value="JS1">
                          <button type="submit">Download</button>
                        </form>
                        </body></html>"#,
                    )
                    .into_response(),
                    Some("captcha123") => Html(
                        "<html><body>Please solve the captcha (g-recaptcha)</body></html>",
                    )
                    .into_response(),
                    Some("removed123") => Html(
                        "<html><body>This file does not exist.</body></html>",
                    )
                    .into_response(),
                    Some("limited123") => StatusCode::TOO_MANY_REQUESTS.into_response(),
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            })
            .post(|body: String| async move {
                if body.contains("adz=AZ1") && body.contains("dl=DL2") {
                    Html(
                        r#"<html><body>
                        <a href="https://1fichier.com/login">Login</a>
                        <a class="ok" href="https://cdn.1fichier.com/dl/Archive.7z">Download</a>
                        </body></html>"#,
                    )
                    .into_response()
                } else if body.contains("adz=JS1") {
                    Html(
                        r#"<html><body>
                        <a href="https://1fichier.com/register">Register</a>
                        <script>window.location.href = "https://cdn.1fichier.com/dl/JsFallback.7z";</script>
                        </body></html>"#,
                    )
                    .into_response()
                } else {
                    StatusCode::BAD_REQUEST.into_response()
                }
            }),
        );
    let (base, _handle) = spawn(router).await;
    let reg = registry_for(
        &base,
        &["https://1fichier.com", "https://cdn.1fichier.com"],
    );

    let items = expect_items(resolve(reg.clone(), "https://1fichier.com/?good123").await);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].filename, "Archive_.7z");
    assert_eq!(items[0].url, format!("{base}/dl/Archive.7z"));
    assert_eq!(
        items[0].headers.get("Referer").map(String::as_str),
        Some("https://1fichier.com/?good123")
    );

    let js_items = expect_items(resolve(reg.clone(), "https://1fichier.com/?js123").await);
    assert_eq!(js_items.len(), 1);
    assert_eq!(js_items[0].filename, "JsFallback.7z");
    assert_eq!(js_items[0].url, format!("{base}/dl/JsFallback.7z"));

    expect_failure(
        resolve(reg.clone(), "https://1fichier.com/?captcha123").await,
        ResolverFailureKind::CaptchaRequired,
    );
    expect_failure(
        resolve(reg.clone(), "https://1fichier.com/?removed123").await,
        ResolverFailureKind::Offline,
    );
    expect_failure(
        resolve(reg.clone(), "https://1fichier.com/?limited123").await,
        ResolverFailureKind::RateLimited,
    );
    expect_failure(
        resolve(reg, "https://1fichier.com/?unknown1").await,
        ResolverFailureKind::Offline,
    );
}

