use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use ed25519_dalek::{Signer, SigningKey};
use flate2::write::GzEncoder;
use flate2::Compression;
use observerdl_resolvers::{
    build_bundle_tarball, encode_signature_hex, extract_bundle_scripts, install_verified_bundle,
    is_lgpl_license, parse_signing_key, sha256_hex, sign_manifest_bytes, validate_tool_url,
    verify_manifest_bytes, BundleError, BundleUpdater, BundleUpdaterConfig, ManifestError,
    ManifestPolicy, ResolverRegistry, ResolverOutput, SandboxConfig, ScriptEntry, ScriptSource,
    SignedManifest, ToolEntry, UpdateOutcome,
};
use tempfile::tempdir;

fn test_signing_key() -> SigningKey {
    SigningKey::from_bytes(&[7u8; 32])
}

const CUSTOM_SCRIPT: &str = r#"
meta = { id = "custom", version = "2.0.0", domains = { "custom.test" } }
function can_handle(url)
  return string.find(url, "custom.test") ~= nil
end
function resolve(url, ctx)
  return { ok = true, items = { { filename = "file?.bin", url = "https://cdn.custom.test/file.bin", size = 10 } } }
end
"#;

struct TestBundle {
    manifest: SignedManifest,
    manifest_bytes: Vec<u8>,
    signature_bytes: Vec<u8>,
    tarball: Vec<u8>,
}

fn make_bundle(version: &str, script_path: &str, script: &str) -> TestBundle {
    let manifest = SignedManifest {
        bundle_version: version.to_string(),
        scripts: vec![ScriptEntry {
            id: "custom".to_string(),
            path: script_path.to_string(),
            version: Some("2.0.0".to_string()),
            sha256: sha256_hex(script.as_bytes()),
        }],
        yt_dlp: None,
        ffmpeg_lgpl: None,
    };
    let manifest_bytes = manifest.to_json_bytes().unwrap();
    let sig = sign_manifest_bytes(&test_signing_key(), &manifest_bytes);
    let signature_bytes = encode_signature_hex(&sig).into_bytes();
    let tarball = build_bundle_tarball(&[(script_path.to_string(), script.as_bytes().to_vec())])
        .unwrap();
    TestBundle {
        manifest,
        manifest_bytes,
        signature_bytes,
        tarball,
    }
}

fn bundle_assets(bundle: &TestBundle) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    map.insert("manifest.json".to_string(), bundle.manifest_bytes.clone());
    map.insert(
        "manifest.json.sig".to_string(),
        bundle.signature_bytes.clone(),
    );
    map.insert("resolvers-bundle.tar.gz".to_string(), bundle.tarball.clone());
    map
}

async fn spawn_assets(
    assets: BTreeMap<String, Vec<u8>>,
) -> (String, tokio::task::JoinHandle<()>) {
    let state = Arc::new(assets);
    let app = Router::new()
        .route(
            "/{*path}",
            get(
                |State(assets): State<Arc<BTreeMap<String, Vec<u8>>>>,
                 axum::extract::Path(path): axum::extract::Path<String>| async move {
                    match assets.get(&path) {
                        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
                        None => StatusCode::NOT_FOUND.into_response(),
                    }
                },
            ),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn test_manifest_signature_verification_roundtrip_and_tamper() {
    let key = test_signing_key();
    let bundle = make_bundle("1.2.0", "custom.lua", CUSTOM_SCRIPT);

    let verified = verify_manifest_bytes(&key.verifying_key(), &bundle.manifest_bytes, &bundle.signature_bytes);
    assert!(verified.is_ok());

    let raw_sig = key.sign(&bundle.manifest_bytes).to_bytes();
    assert!(verify_manifest_bytes(&key.verifying_key(), &bundle.manifest_bytes, &raw_sig).is_ok());

    let other_key = SigningKey::from_bytes(&[9u8; 32]);
    assert_eq!(
        verify_manifest_bytes(&other_key.verifying_key(), &bundle.manifest_bytes, &bundle.signature_bytes)
            .unwrap_err(),
        ManifestError::SignatureInvalid
    );

    let mut tampered = bundle.manifest_bytes.clone();
    tampered.extend_from_slice(b" ");
    assert_eq!(
        verify_manifest_bytes(&key.verifying_key(), &tampered, &bundle.signature_bytes).unwrap_err(),
        ManifestError::SignatureInvalid
    );
}

#[test]
fn test_seed_parser_roundtrip() {
    let seed_hex = hex::encode([7u8; 32]);
    let key = parse_signing_key(&seed_hex).unwrap();
    assert_eq!(key.to_bytes(), [7u8; 32]);
}

#[test]
fn test_manifest_rejects_gpl_ffmpeg_and_accepts_lgpl() {
    assert!(is_lgpl_license("LGPL-3.0-or-later"));
    assert!(is_lgpl_license("lgpl-2.1"));
    assert!(!is_lgpl_license("GPL-3.0-or-later"));
    assert!(!is_lgpl_license("GPL-3.0 OR LGPL-3.0"));
    assert!(!is_lgpl_license("MIT"));
    assert!(!is_lgpl_license(""));

    let mut manifest = make_bundle("1.0.0", "custom.lua", CUSTOM_SCRIPT).manifest;
    let tool = ToolEntry {
        version: "7.1".to_string(),
        url: "https://example.com/ffmpeg.zip".to_string(),
        sha256: "a".repeat(64),
        license: "GPL-3.0-or-later".to_string(),
    };
    manifest.ffmpeg_lgpl = Some(tool.clone());
    assert!(matches!(
        manifest.validate(ManifestPolicy::default()),
        Err(ManifestError::NonLgplFfmpeg(_))
    ));
    let raw = String::from_utf8(manifest.to_json_bytes().unwrap()).unwrap();
    assert!(matches!(
        SignedManifest::from_json_str(&raw, ManifestPolicy::default()),
        Err(ManifestError::NonLgplFfmpeg(_))
    ));

    manifest.ffmpeg_lgpl = Some(ToolEntry {
        license: "LGPL-3.0-or-later".to_string(),
        ..tool
    });
    assert!(manifest.validate(ManifestPolicy::default()).is_ok());
}

#[test]
fn test_manifest_rejects_traversal_script_paths_and_plain_http_tool_urls() {
    let mut manifest = make_bundle("1.0.0", "custom.lua", CUSTOM_SCRIPT).manifest;
    manifest.scripts[0].path = "../evil.lua".to_string();
    assert!(matches!(
        manifest.validate(ManifestPolicy::default()),
        Err(ManifestError::Invalid(_))
    ));

    assert!(validate_tool_url("http://example.com/tool.exe", ManifestPolicy::default()).is_err());
    assert!(validate_tool_url(
        "http://127.0.0.1:8080/tool.exe",
        ManifestPolicy {
            allow_loopback_http: true
        }
    )
    .is_ok());
    assert!(validate_tool_url(
        "http://example.com/tool.exe",
        ManifestPolicy {
            allow_loopback_http: true
        }
    )
    .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_updater_installs_newer_signed_bundle_and_registry_uses_it() {
    let bundle = make_bundle("1.2.0", "custom.lua", CUSTOM_SCRIPT);
    let (base, _handle) = spawn_assets(bundle_assets(&bundle)).await;

    let updater = BundleUpdater::new(BundleUpdaterConfig::loopback_test(
        base,
        test_signing_key().verifying_key(),
    ))
    .unwrap();

    let dir = tempdir().unwrap();
    let resolvers_dir = dir.path().join("resolvers");
    let outcome = updater.update_into(&resolvers_dir, "1.0.0").await.unwrap();
    assert_eq!(
        outcome,
        UpdateOutcome::Installed {
            version: "1.2.0".to_string(),
            scripts: vec!["custom".to_string()],
        }
    );

    assert!(resolvers_dir.join("manifest.json").exists());
    assert!(resolvers_dir.join("manifest.json.sig").exists());
    assert!(resolvers_dir.join("custom.lua").exists());

    let registry = ResolverRegistry::load_with_config(
        &resolvers_dir,
        &test_signing_key().verifying_key(),
        SandboxConfig::default(),
    )
    .unwrap();
    assert_eq!(registry.bundle_version(), "1.2.0");
    assert_eq!(registry.entries().len(), 1);
    assert_eq!(registry.entries()[0].source, ScriptSource::Updated);
    match registry
        .resolve("https://custom.test/file/abc")
        .unwrap()
    {
        ResolverOutput::Items(items) => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].filename, "file_.bin");
            assert_eq!(items[0].url, "https://cdn.custom.test/file.bin");
        }
        other => panic!("expected items, got {other:?}"),
    }

    // Running the update again with the same version reports up-to-date.
    let status = updater.update_into(&resolvers_dir, "1.2.0").await.unwrap();
    assert_eq!(
        status,
        UpdateOutcome::UpToDate {
            version: "1.2.0".to_string()
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_older_remote_bundle_is_not_installed() {
    let bundle = make_bundle("1.0.0", "custom.lua", CUSTOM_SCRIPT);
    let (base, _handle) = spawn_assets(bundle_assets(&bundle)).await;
    let updater = BundleUpdater::new(BundleUpdaterConfig::loopback_test(
        base,
        test_signing_key().verifying_key(),
    ))
    .unwrap();
    let dir = tempdir().unwrap();
    let resolvers_dir = dir.path().join("resolvers");
    let outcome = updater.update_into(&resolvers_dir, "1.1.0").await.unwrap();
    assert_eq!(
        outcome,
        UpdateOutcome::UpToDate {
            version: "1.1.0".to_string()
        }
    );
    assert!(!resolvers_dir.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_bad_signature_and_bad_script_checksum_leave_existing_scripts_untouched() {
    let valid = make_bundle("1.2.0", "custom.lua", CUSTOM_SCRIPT);
    let (base, _handle) = spawn_assets(bundle_assets(&valid)).await;
    let updater = BundleUpdater::new(BundleUpdaterConfig::loopback_test(
        base,
        test_signing_key().verifying_key(),
    ))
    .unwrap();
    let dir = tempdir().unwrap();
    let resolvers_dir = dir.path().join("resolvers");
    updater.update_into(&resolvers_dir, "1.0.0").await.unwrap();
    let original_manifest = std::fs::read(resolvers_dir.join("manifest.json")).unwrap();
    let original_script = std::fs::read(resolvers_dir.join("custom.lua")).unwrap();

    // Serve a newer bundle signed by the wrong key.
    let newer = make_bundle("1.3.0", "custom.lua", CUSTOM_SCRIPT);
    let mut bad_sig_assets = bundle_assets(&newer);
    bad_sig_assets.insert(
        "manifest.json.sig".to_string(),
        encode_signature_hex(
            &SigningKey::from_bytes(&[8u8; 32]).sign(&newer.manifest_bytes).to_bytes(),
        )
        .into_bytes(),
    );
    let (bad_sig_base, _h1) = spawn_assets(bad_sig_assets).await;
    let bad_sig_updater = BundleUpdater::new(BundleUpdaterConfig::loopback_test(
        bad_sig_base,
        test_signing_key().verifying_key(),
    ))
    .unwrap();
    let err = bad_sig_updater
        .update_into(&resolvers_dir, "1.2.0")
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        BundleError::Manifest(ManifestError::SignatureInvalid)
    ));
    assert_eq!(
        std::fs::read(resolvers_dir.join("manifest.json")).unwrap(),
        original_manifest
    );
    assert_eq!(
        std::fs::read(resolvers_dir.join("custom.lua")).unwrap(),
        original_script
    );

    // Serve a validly signed newer manifest but a tarball whose script bytes differ.
    let newer2 = make_bundle("1.4.0", "custom.lua", CUSTOM_SCRIPT);
    let mut bad_tar_assets = bundle_assets(&newer2);
    let tampered_tarball = build_bundle_tarball(&[(
        "custom.lua".to_string(),
        b"-- tampered script".to_vec(),
    )])
    .unwrap();
    bad_tar_assets.insert("resolvers-bundle.tar.gz".to_string(), tampered_tarball);
    let (bad_tar_base, _h2) = spawn_assets(bad_tar_assets).await;
    let bad_tar_updater = BundleUpdater::new(BundleUpdaterConfig::loopback_test(
        bad_tar_base,
        test_signing_key().verifying_key(),
    ))
    .unwrap();
    let err = bad_tar_updater
        .update_into(&resolvers_dir, "1.2.0")
        .await
        .unwrap_err();
    assert!(matches!(err, BundleError::ChecksumMismatch(_)), "{err:?}");
    assert_eq!(
        std::fs::read(resolvers_dir.join("manifest.json")).unwrap(),
        original_manifest
    );
    assert_eq!(
        std::fs::read(resolvers_dir.join("custom.lua")).unwrap(),
        original_script
    );
    // No staging directories left behind.
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".resolvers-"))
        .collect();
    assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
}

fn raw_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, data) in entries {
        let mut header = [0u8; 512];
        let name_bytes = name.as_bytes();
        header[..name_bytes.len()].copy_from_slice(name_bytes);
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].copy_from_slice(b"        ");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
        let chk = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(chk.as_bytes());
        tar.extend_from_slice(&header);
        tar.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        tar.extend(std::iter::repeat_n(0u8, pad));
    }
    tar.extend(std::iter::repeat_n(0u8, 1024));
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    std::io::Write::write_all(&mut gz, &tar).unwrap();
    gz.finish().unwrap()
}

#[test]
fn test_zip_slip_tar_entry_is_rejected_without_writing_outside_target() {
    let manifest = make_bundle("1.2.0", "custom.lua", CUSTOM_SCRIPT).manifest;
    for bad_name in ["../evil.lua", "/tmp/evil.lua", "sub/../../evil.lua", "other.lua"] {
        let tarball = raw_tar_gz(&[(bad_name, b"print('evil')")]);
        let err = extract_bundle_scripts(&manifest, &tarball).unwrap_err();
        assert!(
            matches!(err, BundleError::UnsafeArchive(_)),
            "entry {bad_name}: expected UnsafeArchive, got {err:?}"
        );
    }

    let dir = tempdir().unwrap();
    let parent = dir.path();
    let resolvers_dir = parent.join("resolvers");
    let verified = observerdl_resolvers::VerifiedManifest {
        manifest: manifest.clone(),
        manifest_bytes: manifest.to_json_bytes().unwrap(),
        signature_bytes: encode_signature_hex(
            &SigningKey::from_bytes(&[7u8; 32])
                .sign(&manifest.to_json_bytes().unwrap())
                .to_bytes(),
        )
        .into_bytes(),
    };
    let malicious = raw_tar_gz(&[("../evil.lua", b"print('evil')")]);
    let err = install_verified_bundle(&resolvers_dir, &verified, &malicious).unwrap_err();
    assert!(matches!(err, BundleError::UnsafeArchive(_)), "{err:?}");
    assert!(!parent.join("evil.lua").exists());
    assert!(!resolvers_dir.exists());
}

#[test]
fn test_malformed_or_tampered_installed_dir_falls_back_to_embedded_baseline() {
    let dir = tempdir().unwrap();
    let resolvers_dir = dir.path().join("resolvers");

    // Missing directory.
    let registry = ResolverRegistry::load_with_config(
        &resolvers_dir,
        &test_signing_key().verifying_key(),
        SandboxConfig::default(),
    )
    .unwrap();
    assert_eq!(registry.entries().len(), 5);
    assert_eq!(registry.entries()[0].source, ScriptSource::Embedded);

    // Valid signed manifest, but tampered script contents.
    let bundle = make_bundle("9.9.9", "custom.lua", CUSTOM_SCRIPT);
    std::fs::create_dir_all(&resolvers_dir).unwrap();
    std::fs::write(resolvers_dir.join("manifest.json"), &bundle.manifest_bytes).unwrap();
    std::fs::write(
        resolvers_dir.join("manifest.json.sig"),
        &bundle.signature_bytes,
    )
    .unwrap();
    std::fs::write(resolvers_dir.join("custom.lua"), b"-- tampered").unwrap();

    let registry = ResolverRegistry::load_with_config(
        &resolvers_dir,
        &test_signing_key().verifying_key(),
        SandboxConfig::default(),
    )
    .unwrap();
    assert_eq!(registry.entries().len(), 5);
    assert_eq!(registry.entries()[0].source, ScriptSource::Embedded);

    // Garbage manifest bytes with garbage sig also ignored.
    std::fs::write(resolvers_dir.join("manifest.json"), b"{not json").unwrap();
    std::fs::write(resolvers_dir.join("manifest.json.sig"), b"deadbeef").unwrap();
    let registry = ResolverRegistry::load_with_config(
        &resolvers_dir,
        &test_signing_key().verifying_key(),
        SandboxConfig::default(),
    )
    .unwrap();
    assert_eq!(registry.entries().len(), 5);
}

#[test]
fn test_embedded_baseline_loads_five_scripts_with_matching_manifest_hashes() {
    let registry = ResolverRegistry::load_embedded().unwrap();
    let ids: Vec<&str> = registry.entries().iter().map(|e| e.meta.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["mediafire", "gofile", "pixeldrain", "google_drive", "1fichier"]
    );
    for entry in registry.entries() {
        assert_eq!(entry.source, ScriptSource::Embedded);
        assert_eq!(entry.sha256.len(), 64);
    }
    let config = SandboxConfig::default();
    let embedded_manifest =
        SignedManifest::from_json_str(observerdl_resolvers::EMBEDDED_MANIFEST_JSON, ManifestPolicy::default())
            .unwrap();
    assert!(embedded_manifest.yt_dlp.is_some());
    assert!(embedded_manifest.ffmpeg_lgpl.is_some());
    assert!(config.max_response_bytes == 4 * 1024 * 1024);
}

#[test]
fn test_known_insecure_public_keys_are_rejected() {
    let rfc8032_seed =
        parse_signing_key("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
            .unwrap();
    let zero_seed = SigningKey::from_bytes(&[0u8; 32]);
    let bundle = make_bundle("1.2.0", "custom.lua", CUSTOM_SCRIPT);

    for insecure_key in [&rfc8032_seed, &zero_seed] {
        let insecure_pub = insecure_key.verifying_key();
        assert!(observerdl_resolvers::is_known_insecure_public_key(&insecure_pub));

        let forged_sig = sign_manifest_bytes(insecure_key, &bundle.manifest_bytes);
        let err = verify_manifest_bytes(
            &insecure_pub,
            &bundle.manifest_bytes,
            encode_signature_hex(&forged_sig).as_bytes(),
        )
        .unwrap_err();
        assert_eq!(err, ManifestError::InsecurePublicKey);

        let updater_err = BundleUpdater::new(BundleUpdaterConfig::loopback_test(
            "http://127.0.0.1:9",
            insecure_pub,
        ))
        .unwrap_err();
        assert!(
            matches!(
                updater_err,
                BundleError::Manifest(ManifestError::InsecurePublicKey)
            ),
            "expected InsecurePublicKey, got {updater_err:?}"
        );
    }

    if observerdl_resolvers::EMBEDDED_PUBLIC_KEY_HEX.is_none() {
        assert_eq!(
            observerdl_resolvers::compiled_public_key().unwrap_err(),
            ManifestError::UnprovisionedPublicKey
        );
    }
}

#[test]
fn test_gzip_bomb_tar_archive_is_rejected() {
    // 35 valid 500 KiB scripts = 17.5 MiB decompressed (> 16 MiB cap), while each script
    // stays under the 512 KiB per-script cap and compresses to a tiny .tar.gz payload.
    let body = vec![b'-'; 500 * 1024];
    let body_hash = sha256_hex(&body);
    let mut entries = Vec::new();
    let mut files = Vec::new();
    for idx in 0..35 {
        let path = format!("script_{idx:02}.lua");
        entries.push(ScriptEntry {
            id: format!("script_{idx:02}"),
            path: path.clone(),
            version: Some("1.0.0".to_string()),
            sha256: body_hash.clone(),
        });
        files.push((path, body.clone()));
    }
    let manifest = SignedManifest {
        bundle_version: "1.2.0".to_string(),
        scripts: entries,
        yt_dlp: None,
        ffmpeg_lgpl: None,
    };
    let bomb = build_bundle_tarball(&files).unwrap();
    assert!(bomb.len() < 128 * 1024, "compressed bomb should be small, was {} bytes", bomb.len());

    let err = extract_bundle_scripts(&manifest, &bomb).unwrap_err();
    assert!(
        matches!(err, BundleError::UnsafeArchive(ref msg) if msg.contains("cap") || msg.contains("invalid tar entry") || msg.contains("failed to read")),
        "expected UnsafeArchive for gzip bomb, got {err:?}"
    );
}

#[test]
fn test_invalid_lua_script_in_signed_bundle_rejected_before_swap() {
    let dir = tempdir().unwrap();
    let resolvers_dir = dir.path().join("resolvers");

    // Install a valid baseline bundle first.
    let valid = make_bundle("1.2.0", "custom.lua", CUSTOM_SCRIPT);
    let verified_valid = observerdl_resolvers::VerifiedManifest {
        manifest: valid.manifest,
        manifest_bytes: valid.manifest_bytes.clone(),
        signature_bytes: valid.signature_bytes,
    };
    install_verified_bundle(&resolvers_dir, &verified_valid, &valid.tarball).unwrap();

    // Now attempt to install a validly signed bundle containing a script with a mismatched meta.id.
    let mismatched_script = r#"
    meta = { id = "wrong_id", version = "2.1.0", domains = { "custom.test" } }
    function can_handle(url) return true end
    function resolve(url, ctx) return { ok = true, items = {} } end
    "#;
    let bad = make_bundle("1.3.0", "custom.lua", mismatched_script);
    let verified_bad = observerdl_resolvers::VerifiedManifest {
        manifest: bad.manifest,
        manifest_bytes: bad.manifest_bytes,
        signature_bytes: bad.signature_bytes,
    };
    let err = install_verified_bundle(&resolvers_dir, &verified_bad, &bad.tarball).unwrap_err();
    assert!(
        matches!(err, BundleError::InvalidScript(_)),
        "expected InvalidScript, got {err:?}"
    );
    // Existing valid bundle must remain completely intact.
    assert_eq!(
        std::fs::read(resolvers_dir.join("manifest.json")).unwrap(),
        valid.manifest_bytes
    );
}
