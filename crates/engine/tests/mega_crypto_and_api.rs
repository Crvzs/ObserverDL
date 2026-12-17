use std::sync::Arc;

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use axum::extract::Query;
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use observerdl_engine::backend::TransferError;
use observerdl_engine::mega::api::MegaApiClient;
use observerdl_engine::mega::crypto::{
    compute_file_mac, decrypt_attributes, decrypt_ctr_at_offset, decrypt_node_key,
    encrypt_attributes, encrypt_node_key, mega_chunk_boundaries, unfold_file_key, MegaMacVerifier,
};
use observerdl_engine::mega::link::MegaLink;
use serde::Deserialize;
use serde_json::{json, Value};
use tempfile::tempdir;

#[test]
fn test_parse_all_mega_public_link_variants() {
    let file_key_b64 = URL_SAFE_NO_PAD.encode([7u8; 32]);
    let folder_key_b64 = URL_SAFE_NO_PAD.encode([9u8; 16]);

    let modern = MegaLink::parse(&format!("https://mega.nz/file/AbCd1234#{file_key_b64}")).unwrap();
    assert!(matches!(
        modern,
        MegaLink::File {
            ref handle,
            key_bytes
        } if handle == "AbCd1234" && key_bytes == [7u8; 32]
    ));

    let legacy =
        MegaLink::parse(&format!("https://mega.co.nz/#!AbCd1234!{file_key_b64}")).unwrap();
    assert!(matches!(
        legacy,
        MegaLink::File { ref handle, .. } if handle == "AbCd1234"
    ));

    let folder = MegaLink::parse(&format!(
        "https://mega.nz/folder/FoLd5678#{folder_key_b64}/file/ChIlD99"
    ))
    .unwrap();
    assert!(matches!(
        folder,
        MegaLink::Folder {
            ref handle,
            master_key,
            ref target_node
        } if handle == "FoLd5678"
            && master_key == [9u8; 16]
            && target_node.as_deref() == Some("ChIlD99")
    ));

    let legacy_folder =
        MegaLink::parse(&format!("https://mega.nz/#F!FoLd5678!{folder_key_b64}")).unwrap();
    assert!(matches!(
        legacy_folder,
        MegaLink::Folder {
            ref handle,
            target_node: None,
            ..
        } if handle == "FoLd5678"
    ));

    let child =
        MegaLink::parse(&format!("mega-node://FoLd5678/ChIlD99#{file_key_b64}")).unwrap();
    assert!(matches!(
        child,
        MegaLink::FolderChild {
            ref folder_handle,
            ref node_handle,
            ..
        } if folder_handle == "FoLd5678" && node_handle == "ChIlD99"
    ));

    assert_eq!(
        child.to_internal_child_url().as_deref(),
        Some(format!("mega-node://FoLd5678/ChIlD99#{file_key_b64}").as_str())
    );
    assert!(modern.to_internal_child_url().is_none());
}

#[test]
fn test_ctr_offset_decryption_matches_sequential_for_unaligned_offsets() {
    let mut raw_key = [0u8; 32];
    for (i, b) in raw_key.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(13).wrapping_add(5);
    }
    let unfolded = unfold_file_key(&raw_key);
    let plaintext: Vec<u8> = (0..300_000u32).map(|i| ((i * 29) % 251) as u8).collect();

    let mut ciphertext = plaintext.clone();
    decrypt_ctr_at_offset(&unfolded.aes_key, &unfolded.nonce, 0, &mut ciphertext);
    assert_ne!(ciphertext, plaintext);

    // Decrypt in arbitrary non-16-byte-aligned slices (including offset 131_077)
    let splits = [0usize, 17, 4099, 131_077, 131_090, 262_141, plaintext.len()];
    let mut recovered = vec![0u8; plaintext.len()];
    for w in splits.windows(2) {
        let mut slice = ciphertext[w[0]..w[1]].to_vec();
        decrypt_ctr_at_offset(&unfolded.aes_key, &unfolded.nonce, w[0] as u64, &mut slice);
        recovered[w[0]..w[1]].copy_from_slice(&slice);
    }
    assert_eq!(recovered, plaintext);

    // MAC deterministic and matches across identical plaintext
    let mac = compute_file_mac(&unfolded.aes_key, &unfolded.nonce, &plaintext);
    assert_eq!(
        mac,
        compute_file_mac(&unfolded.aes_key, &unfolded.nonce, &plaintext)
    );

    // Streaming file MAC verifier matches compute_file_mac
    let dir = tempdir().unwrap();
    let file_path = dir.path().join("sample.bin");
    std::fs::write(&file_path, &plaintext).unwrap();
    assert!(
        MegaMacVerifier::verify_file(&file_path, &unfolded.aes_key, &unfolded.nonce, &mac).unwrap()
    );

    let mut bad_mac = mac;
    bad_mac[0] ^= 0xFF;
    assert!(
        !MegaMacVerifier::verify_file(&file_path, &unfolded.aes_key, &unfolded.nonce, &bad_mac)
            .unwrap()
    );
}

#[test]
fn test_mega_chunk_boundaries_schedule() {
    assert!(mega_chunk_boundaries(0).is_empty());
    let boundaries = mega_chunk_boundaries(5 * 1024 * 1024);
    let sizes: Vec<u64> = boundaries.iter().map(|&(_, len)| len).collect();
    assert_eq!(
        sizes,
        vec![
            128 * 1024,
            256 * 1024,
            384 * 1024,
            512 * 1024,
            640 * 1024,
            768 * 1024,
            896 * 1024,
            1024 * 1024,
            512 * 1024,
        ]
    );
    let mut expected_start = 0;
    for (start, len) in boundaries {
        assert_eq!(start, expected_start);
        expected_start += len;
    }
    assert_eq!(expected_start, 5 * 1024 * 1024);
}

#[test]
fn test_attribute_and_node_key_roundtrip() {
    let master = [0x42u8; 16];
    let child_raw = [0x99u8; 32];
    let enc_key = encrypt_node_key(&master, &child_raw);
    assert_eq!(decrypt_node_key(&master, &enc_key).unwrap(), child_raw);

    let unfolded = unfold_file_key(&child_raw);
    let enc_attr = encrypt_attributes(&unfolded.aes_key, "track 01.flac");
    assert_eq!(
        decrypt_attributes(&unfolded.aes_key, &enc_attr).unwrap(),
        "track 01.flac"
    );
}

#[derive(Deserialize)]
struct ApiQuery {
    #[allow(dead_code)]
    id: Option<u64>,
    n: Option<String>,
}

#[tokio::test]
async fn test_mega_api_resolves_file_and_nested_folder_tree_neutralizing_traversal() {
    let file_raw_key: [u8; 32] = core::array::from_fn(|i| (i as u8).wrapping_add(11));
    let file_unfolded = unfold_file_key(&file_raw_key);
    let file_at = encrypt_attributes(&file_unfolded.aes_key, "archive:part1?.zip");

    let master_key: [u8; 16] = [0x55u8; 16];
    let root_folder_key: [u8; 16] = [0x11u8; 16];
    let sub_folder_key: [u8; 16] = [0x22u8; 16];
    let child1_raw_key: [u8; 32] = core::array::from_fn(|i| (i as u8).wrapping_add(30));
    let child2_raw_key: [u8; 32] = core::array::from_fn(|i| (i as u8).wrapping_add(70));

    let child1_unfolded = unfold_file_key(&child1_raw_key);
    let child2_unfolded = unfold_file_key(&child2_raw_key);

    let root_at = encrypt_attributes(&root_folder_key, "Release Pack");
    let sub_at = encrypt_attributes(&sub_folder_key, "Disc/01");
    let child1_at = encrypt_attributes(&child1_unfolded.aes_key, "../CON.txt");
    let child2_at = encrypt_attributes(&child2_unfolded.aes_key, "readme.md");

    let folder_payload = Arc::new(json!([{
        "f": [
            {
                "h": "VAULT0",
                "p": "",
                "t": 2
            },
            {
                "h": "ROOT01",
                "p": "",
                "t": 1,
                "a": root_at,
                "k": format!("FoLd5678:{}", encrypt_node_key(&master_key, &root_folder_key)),
                "s": 0
            },
            {
                "h": "SUB001",
                "p": "ROOT01",
                "t": 1,
                "a": sub_at,
                "k": format!("FoLd5678:{}", encrypt_node_key(&master_key, &sub_folder_key)),
                "s": 0
            },
            {
                "h": "FILE01",
                "p": "SUB001",
                "t": 0,
                "a": child1_at,
                "k": format!("FoLd5678:{}", encrypt_node_key(&master_key, &child1_raw_key)),
                "s": 1234
            },
            {
                "h": "FILE02",
                "p": "ROOT01",
                "t": 0,
                "a": child2_at,
                "k": format!("FoLd5678:{}", encrypt_node_key(&master_key, &child2_raw_key)),
                "s": 42
            }
        ]
    }]));

    let folder_payload_clone = folder_payload.clone();
    let observed_g_ssl = Arc::new(std::sync::Mutex::new(Vec::<Option<i64>>::new()));
    let observed_g_ssl_clone = Arc::clone(&observed_g_ssl);
    let app = Router::new().route(
        "/cs",
        post(
            move |Query(query): Query<ApiQuery>, Json(body): Json<Vec<Value>>| {
                let folder_payload = folder_payload_clone.clone();
                let observed_g_ssl = Arc::clone(&observed_g_ssl_clone);
                async move {
                    let cmd = body.first().cloned().unwrap_or(Value::Null);
                    let action = cmd.get("a").and_then(|v| v.as_str()).unwrap_or("");
                    match action {
                        "g" => {
                            observed_g_ssl
                                .lock()
                                .unwrap()
                                .push(cmd.get("ssl").and_then(|v| v.as_i64()));
                            if let Some(p) = cmd.get("p").and_then(|v| v.as_str()) {
                                if p == "MISSING1" {
                                    return Json(json!([-9]));
                                }
                                return Json(json!([{
                                    "s": 98765,
                                    "at": file_at,
                                    "g": "https://gfs.example.invalid/dl/file1"
                                }]));
                            }
                            if cmd.get("n").and_then(|v| v.as_str()) == Some("FILE01")
                                && query.n.as_deref() == Some("FoLd5678")
                            {
                                return Json(json!([{
                                    "s": 1234,
                                    "at": child1_at,
                                    "g": "https://gfs.example.invalid/dl/child1"
                                }]));
                            }
                            Json(json!([-9]))
                        }
                        "f" => {
                            if query.n.as_deref() == Some("FoLd5678") {
                                Json((*folder_payload).clone())
                            } else {
                                Json(json!([-9]))
                            }
                        }
                        _ => Json(json!([-2])),
                    }
                }
            },
        ),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = MegaApiClient::with_base_url(format!("http://{addr}/cs"));

    // 1. Single file resolution + filename sanitization
    let resolved_file = client.resolve_file("AbCd1234", &file_raw_key).await.unwrap();
    assert_eq!(resolved_file.filename, "archive_part1_.zip");
    assert_eq!(resolved_file.size, 98765);
    assert_eq!(resolved_file.download_url, "https://gfs.example.invalid/dl/file1");
    assert_eq!(resolved_file.key.aes_key, file_unfolded.aes_key);

    // 2. Folder resolution + nested path reconstruction + traversal neutralization
    let resolved_folder = client
        .resolve_folder("FoLd5678", &master_key, None)
        .await
        .unwrap();
    assert_eq!(resolved_folder.root_name, "Release Pack");
    assert_eq!(resolved_folder.files.len(), 2);

    let f1 = resolved_folder
        .files
        .iter()
        .find(|e| e.node_handle == "FILE01")
        .unwrap();
    assert_eq!(
        f1.relative_path,
        std::path::PathBuf::from("Disc_01").join("_CON.txt")
    );
    assert_eq!(f1.size, 1234);
    assert_eq!(f1.raw_key, child1_raw_key);
    assert_eq!(
        f1.internal_url,
        format!("mega-node://FoLd5678/FILE01#{}", URL_SAFE_NO_PAD.encode(child1_raw_key))
    );

    let f2 = resolved_folder
        .files
        .iter()
        .find(|e| e.node_handle == "FILE02")
        .unwrap();
    assert_eq!(f2.relative_path, std::path::PathBuf::from("readme.md"));

    // 3. Folder child resolution
    let child_file = client
        .resolve_folder_child("FoLd5678", "FILE01", &child1_raw_key)
        .await
        .unwrap();
    assert_eq!(child_file.filename, "_CON.txt");
    assert_eq!(child_file.size, 1234);
    assert_eq!(child_file.download_url, "https://gfs.example.invalid/dl/child1");

    // 4. Target node filter
    let targeted = client
        .resolve_folder("FoLd5678", &master_key, Some("FILE01"))
        .await
        .unwrap();
    assert_eq!(targeted.files.len(), 1);
    assert_eq!(targeted.files[0].node_handle, "FILE01");

    // 5. -9 ENOENT mapping
    let err = client.resolve_file("MISSING1", &file_raw_key).await.unwrap_err();
    assert!(matches!(err, TransferError::Network(ref msg) if msg.contains("-9") || msg.to_lowercase().contains("not found")));

    // 6. Verify every `a=g` RPC (file + folder child) requested HTTPS CDN URLs via `"ssl": 2`
    let ssl_values = observed_g_ssl.lock().unwrap().clone();
    assert_eq!(ssl_values, vec![Some(2), Some(2), Some(2)]);
}

#[test]
fn test_zero_byte_file_mac_and_padded_b64_links() {
    let key = [0x33u8; 32];
    let unfolded = unfold_file_key(&key);
    assert_eq!(compute_file_mac(&unfolded.aes_key, &unfolded.nonce, &[]), [0u8; 8]);

    let dir = tempdir().unwrap();
    let empty_path = dir.path().join("empty.bin");
    std::fs::write(&empty_path, b"").unwrap();
    assert!(
        MegaMacVerifier::verify_file(&empty_path, &unfolded.aes_key, &unfolded.nonce, &[0u8; 8])
            .unwrap()
    );

    let padded_file_key = base64::engine::general_purpose::URL_SAFE.encode([7u8; 32]);
    let parsed = MegaLink::parse(&format!("https://www.mega.nz/file/AbCd1234#{padded_file_key}")).unwrap();
    assert!(matches!(parsed, MegaLink::File { ref handle, key_bytes } if handle == "AbCd1234" && key_bytes == [7u8; 32]));
}

#[tokio::test]
async fn test_mega_api_rejects_folder_parent_cycle() {
    let master_key = [0x77u8; 16];
    let k1 = [0x11u8; 16];
    let k2 = [0x22u8; 16];
    let payload = json!([{
        "f": [
            {
                "h": "NODE_A",
                "p": "NODE_B",
                "t": 1,
                "a": encrypt_attributes(&k1, "dir_a"),
                "k": format!("FoLdCycle:{}", encrypt_node_key(&master_key, &k1)),
                "s": 0
            },
            {
                "h": "NODE_B",
                "p": "NODE_A",
                "t": 1,
                "a": encrypt_attributes(&k2, "dir_b"),
                "k": format!("FoLdCycle:{}", encrypt_node_key(&master_key, &k2)),
                "s": 0
            }
        ]
    }]);

    let app = Router::new().route(
        "/cs",
        post(move || {
            let payload = payload.clone();
            async move { Json(payload) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = MegaApiClient::with_base_url(format!("http://{addr}/cs"));
    let err = client
        .resolve_folder("FoLdCycle", &master_key, None)
        .await
        .unwrap_err();
    assert!(matches!(err, TransferError::Network(ref msg) if msg.contains("cycle")));
}

#[test]
fn test_mega_link_rejects_utf8_and_unsafe_handles() {
    let file_key_b64 = URL_SAFE_NO_PAD.encode([7u8; 32]);

    // Multi-byte UTF-8 where byte index 12 lands inside a codepoint must fail cleanly without panicking.
    assert!(MegaLink::parse("a日本語テスト").is_err());
    assert!(MegaLink::parse("日本語mega-node://FoLd/NoDe#key").is_err());

    // Handles with query/fragment/percent/whitespace characters must be rejected.
    for bad_handle in ["AbCd&n=evil", "AbCd?x=1", "AbCd%20", "AbCd;1"] {
        assert!(
            MegaLink::parse(&format!("https://mega.nz/file/{bad_handle}#{file_key_b64}")).is_err(),
            "handle {bad_handle} must be rejected"
        );
        assert!(
            MegaLink::parse(&format!("mega-node://{bad_handle}/ChIlD99#{file_key_b64}")).is_err(),
            "mega-node folder handle {bad_handle} must be rejected"
        );
    }
}

#[test]
fn test_ctr_counter_block_layout_known_answer() {
    let aes_key = [0x11u8; 16];
    let nonce = [0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
    let cipher = Aes128::new((&aes_key).into());

    let mut expected_block0 = [0u8; 16];
    expected_block0[..8].copy_from_slice(&nonce);
    expected_block0[8..].copy_from_slice(&0u64.to_be_bytes());
    cipher.encrypt_block((&mut expected_block0).into());

    let mut expected_block1 = [0u8; 16];
    expected_block1[..8].copy_from_slice(&nonce);
    expected_block1[8..].copy_from_slice(&1u64.to_be_bytes());
    cipher.encrypt_block((&mut expected_block1).into());

    let mut actual_block0 = [0u8; 16];
    decrypt_ctr_at_offset(&aes_key, &nonce, 0, &mut actual_block0);
    assert_eq!(actual_block0, expected_block0);

    let mut actual_block1 = [0u8; 16];
    decrypt_ctr_at_offset(&aes_key, &nonce, 16, &mut actual_block1);
    assert_eq!(actual_block1, expected_block1);

    let mut actual_unaligned = [0u8; 11];
    decrypt_ctr_at_offset(&aes_key, &nonce, 21, &mut actual_unaligned);
    assert_eq!(actual_unaligned, expected_block1[5..16]);
}

#[tokio::test]
async fn test_mega_folder_decrypts_multi_key_nodes_keyed_by_root_handle() {
    let share_master_key = [0x44u8; 16];
    let other_master_key = [0x99u8; 16];
    let root_key = [0x12u8; 16];
    let sub_key = [0x34u8; 16];
    let file_raw_key = [0x56u8; 32];
    let file_unfolded = unfold_file_key(&file_raw_key);

    // Public share handle ("7L4UzJyT") differs from the root node's own handle ("iegCmKTL"),
    // and subfolder "7f4WAQBD" carries multiple `/`-separated keys where foreign keys come first.
    let payload = json!([{
        "f": [
            {
                "h": "iegCmKTL",
                "p": "GahDlCzB",
                "t": 1,
                "a": encrypt_attributes(&root_key, "RootShare"),
                "k": format!("iegCmKTL:{}", encrypt_node_key(&share_master_key, &root_key)),
                "s": 0
            },
            {
                "h": "7f4WAQBD",
                "p": "iegCmKTL",
                "t": 1,
                "a": encrypt_attributes(&sub_key, "Bonus"),
                "k": format!(
                    "ffQTFRaB:{}/SKgUHTba:{}/iegCmKTL:{}",
                    encrypt_node_key(&other_master_key, &[0xAAu8; 32]),
                    encrypt_node_key(&other_master_key, &[0xBBu8; 32]),
                    encrypt_node_key(&share_master_key, &sub_key)
                ),
                "s": 0
            },
            {
                "h": "FILE9999",
                "p": "7f4WAQBD",
                "t": 0,
                "a": encrypt_attributes(&file_unfolded.aes_key, "pack.7z"),
                "k": format!(
                    "ffQTFRaB:{}/iegCmKTL:{}",
                    encrypt_node_key(&other_master_key, &[0xCCu8; 32]),
                    encrypt_node_key(&share_master_key, &file_raw_key)
                ),
                "s": 4096
            }
        ]
    }]);

    let app = Router::new().route(
        "/cs",
        post(move || {
            let payload = payload.clone();
            async move { Json(payload) }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = MegaApiClient::with_base_url(format!("http://{addr}/cs"));
    let resolved = client
        .resolve_folder("7L4UzJyT", &share_master_key, None)
        .await
        .expect("multi-key Mega folder should decrypt cleanly using root node handle");
    assert_eq!(resolved.root_name, "RootShare");
    assert_eq!(resolved.files.len(), 1);
    assert_eq!(
        resolved.files[0].relative_path,
        std::path::PathBuf::from("Bonus/pack.7z")
    );
    assert_eq!(resolved.files[0].size, 4096);
}
