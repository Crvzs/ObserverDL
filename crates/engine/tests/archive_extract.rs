use std::fs;
use std::io::Write;

use observerdl_engine::archive::detect::{ArchiveKind, ArchiveSet, detect_archive_sets};
use observerdl_engine::archive::extract::{ArchiveError, ExtractOptions, extract_archive_set};
use tempfile::tempdir;
use zip::AesMode;
use zip::write::SimpleFileOptions;

fn build_minimal_rar4(filename: &str, payload: &[u8], encrypted: bool) -> Vec<u8> {
    let mut out = Vec::new();
    // 7-byte RAR4 marker signature: Rar!\x1a\x07\x00
    out.extend_from_slice(b"Rar!\x1a\x07\x00");

    // MAIN_HEAD (0x73), 13 bytes
    let mut main_head = vec![
        0x00, 0x00, // HEAD_CRC placeholder
        0x73, // HEAD_TYPE = MAIN_HEAD
        0x00, 0x00, // HEAD_FLAGS
        0x0D, 0x00, // HEAD_SIZE = 13
        0x00, 0x00, // Reserved1
        0x00, 0x00, 0x00, 0x00, // Reserved2
    ];
    let main_crc = (crc32fast::hash(&main_head[2..]) & 0xFFFF) as u16;
    main_head[0..2].copy_from_slice(&main_crc.to_le_bytes());
    out.extend_from_slice(&main_head);

    // FILE_HEAD (0x74), 32 + filename.len() bytes
    let name_bytes = filename.as_bytes();
    let head_size = (32 + name_bytes.len()) as u16;
    let flags: u16 = 0x8000 | if encrypted { 0x0004 } else { 0x0000 };
    let pack_size = payload.len() as u32;
    let unp_size = payload.len() as u32;
    let file_crc = crc32fast::hash(payload);

    let mut file_head = Vec::with_capacity(head_size as usize);
    file_head.extend_from_slice(&[0x00, 0x00]); // HEAD_CRC placeholder
    file_head.push(0x74); // HEAD_TYPE = FILE_HEAD
    file_head.extend_from_slice(&flags.to_le_bytes());
    file_head.extend_from_slice(&head_size.to_le_bytes());
    file_head.extend_from_slice(&pack_size.to_le_bytes());
    file_head.extend_from_slice(&unp_size.to_le_bytes());
    file_head.push(0x02); // HOST_OS = Windows
    file_head.extend_from_slice(&file_crc.to_le_bytes());
    file_head.extend_from_slice(&0x5421_0000u32.to_le_bytes()); // FTIME
    file_head.push(20); // UNP_VER = 2.0
    file_head.push(0x30); // METHOD = STORE
    file_head.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    file_head.extend_from_slice(&0x0000_0020u32.to_le_bytes()); // ATTR = archive
    file_head.extend_from_slice(name_bytes);

    let fh_crc = (crc32fast::hash(&file_head[2..]) & 0xFFFF) as u16;
    file_head[0..2].copy_from_slice(&fh_crc.to_le_bytes());
    out.extend_from_slice(&file_head);
    out.extend_from_slice(payload);

    // ENDARC_HEAD (0x7B), 7 bytes
    let mut eof_head = vec![
        0x00, 0x00, // HEAD_CRC placeholder
        0x7B, // HEAD_TYPE = ENDARC_HEAD
        0x00, 0x40, // HEAD_FLAGS = 0x4000
        0x07, 0x00, // HEAD_SIZE = 7
    ];
    let eof_crc = (crc32fast::hash(&eof_head[2..]) & 0xFFFF) as u16;
    eof_head[0..2].copy_from_slice(&eof_crc.to_le_bytes());
    out.extend_from_slice(&eof_head);

    out
}

#[test]
fn test_detect_single_and_multipart_archive_sets() {
    let dir = tempdir().unwrap();
    let p = |name: &str| dir.path().join(name);

    let inputs = vec![
        // Complete .part1.rar + .part2.rar + .part3.rar (out of order, mixed case)
        p("Movie.PART3.RAR"),
        p("Movie.part1.rar"),
        p("Movie.part2.rar"),
        // Incomplete .part1.rar + .part3.rar (missing part 2)
        p("Broken.part1.rar"),
        p("Broken.part3.rar"),
        // .7z.001 + .7z.002
        p("Backup.7z.002"),
        p("Backup.7z.001"),
        // .zip.001 + .zip.002
        p("Photos.zip.001"),
        p("Photos.zip.002"),
        // Legacy .rar + .r00 + .r01
        p("Legacy.r01"),
        p("Legacy.rar"),
        p("Legacy.r00"),
        // Standalone archives
        p("Single.ZIP"),
        p("Notes.7z"),
        // Non-archives (must be ignored)
        p("video.mp4"),
        p("track.flac"),
    ];

    let sets = detect_archive_sets(&inputs);

    // Expect 6 sets: Movie, Broken, Backup, Photos, Legacy, Single, Notes => 7 sets
    assert_eq!(sets.len(), 7, "unexpected sets: {sets:?}");

    let find = |stem: &str| -> &ArchiveSet {
        sets.iter()
            .find(|s| s.stem.eq_ignore_ascii_case(stem))
            .unwrap_or_else(|| panic!("missing set for stem {stem} in {sets:?}"))
    };

    let movie = find("Movie");
    assert_eq!(movie.kind, ArchiveKind::Rar);
    assert_eq!(movie.entry_volume, p("Movie.part1.rar"));
    assert_eq!(
        movie.all_volumes,
        vec![
            p("Movie.part1.rar"),
            p("Movie.part2.rar"),
            p("Movie.PART3.RAR")
        ]
    );
    assert!(movie.missing_volumes.is_empty());

    let broken = find("Broken");
    assert_eq!(broken.kind, ArchiveKind::Rar);
    assert_eq!(broken.entry_volume, p("Broken.part1.rar"));
    assert_eq!(broken.missing_volumes.len(), 1);
    assert!(broken.missing_volumes[0].contains("part2"));

    let backup = find("Backup");
    assert_eq!(backup.kind, ArchiveKind::SevenZip);
    assert_eq!(backup.entry_volume, p("Backup.7z.001"));
    assert_eq!(
        backup.all_volumes,
        vec![p("Backup.7z.001"), p("Backup.7z.002")]
    );
    assert!(backup.missing_volumes.is_empty());

    let photos = find("Photos");
    assert_eq!(photos.kind, ArchiveKind::Zip);
    assert_eq!(photos.entry_volume, p("Photos.zip.001"));
    assert_eq!(
        photos.all_volumes,
        vec![p("Photos.zip.001"), p("Photos.zip.002")]
    );
    assert!(photos.missing_volumes.is_empty());

    let legacy = find("Legacy");
    assert_eq!(legacy.kind, ArchiveKind::Rar);
    assert_eq!(legacy.entry_volume, p("Legacy.rar"));
    assert_eq!(
        legacy.all_volumes,
        vec![p("Legacy.rar"), p("Legacy.r00"), p("Legacy.r01")]
    );
    assert!(legacy.missing_volumes.is_empty());

    let single = find("Single");
    assert_eq!(single.kind, ArchiveKind::Zip);
    assert_eq!(single.entry_volume, p("Single.ZIP"));
    assert!(single.missing_volumes.is_empty());

    let notes = find("Notes");
    assert_eq!(notes.kind, ArchiveKind::SevenZip);
    assert_eq!(notes.entry_volume, p("Notes.7z"));
    assert!(notes.missing_volumes.is_empty());
}

#[test]
fn test_zip_extract_smart_subfolder_vs_single_top_dir() {
    let dir = tempdir().unwrap();

    // Case 1: Loose root files -> extract into <dest>/<stem>/
    let loose_zip = dir.path().join("LoosePack.zip");
    {
        let f = fs::File::create(&loose_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = SimpleFileOptions::default();
        zw.start_file("a.txt", opts).unwrap();
        zw.write_all(b"alpha").unwrap();
        zw.start_file("b.txt", opts).unwrap();
        zw.write_all(b"beta").unwrap();
        zw.finish().unwrap();
    }

    let dest1 = dir.path().join("out1");
    let sets1 = detect_archive_sets(std::slice::from_ref(&loose_zip));
    assert_eq!(sets1.len(), 1);
    let res1 = extract_archive_set(
        &sets1[0],
        &ExtractOptions {
            dest_dir: dest1.clone(),
            password: None,
            delete_archives_after_extract: false,
        },
    )
    .unwrap();

    assert_eq!(res1.output_dir, dest1.join("LoosePack"));
    assert_eq!(
        fs::read(dest1.join("LoosePack").join("a.txt")).unwrap(),
        b"alpha"
    );
    assert_eq!(
        fs::read(dest1.join("LoosePack").join("b.txt")).unwrap(),
        b"beta"
    );

    // Case 2: Single top-level folder -> extract directly into <dest>/Album/
    let album_zip = dir.path().join("Release2026.zip");
    {
        let f = fs::File::create(&album_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = SimpleFileOptions::default();
        zw.add_directory("Album/", opts).unwrap();
        zw.start_file("Album/01.txt", opts).unwrap();
        zw.write_all(b"track1").unwrap();
        zw.finish().unwrap();
    }

    let dest2 = dir.path().join("out2");
    let sets2 = detect_archive_sets(std::slice::from_ref(&album_zip));
    let res2 = extract_archive_set(
        &sets2[0],
        &ExtractOptions {
            dest_dir: dest2.clone(),
            password: None,
            delete_archives_after_extract: false,
        },
    )
    .unwrap();

    assert_eq!(res2.output_dir, dest2.join("Album"));
    assert_eq!(
        fs::read(dest2.join("Album").join("01.txt")).unwrap(),
        b"track1"
    );
}

#[test]
fn test_zip_slip_rejected_and_encrypted_archive_never_deleted() {
    let dir = tempdir().unwrap();

    // 1. Zip-slip archive with ../../escape.txt and CON.txt
    let evil_zip = dir.path().join("evil.zip");
    {
        let f = fs::File::create(&evil_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = SimpleFileOptions::default();
        zw.start_file("CON.txt", opts).unwrap();
        zw.write_all(b"reserved").unwrap();
        zw.start_file("../../escape.txt", opts).unwrap();
        zw.write_all(b"pwned").unwrap();
        zw.finish().unwrap();
    }

    let nested_dest = dir.path().join("nested").join("dest");
    fs::create_dir_all(&nested_dest).unwrap();
    let evil_set = ArchiveSet {
        kind: ArchiveKind::Zip,
        stem: "evil".to_string(),
        entry_volume: evil_zip.clone(),
        all_volumes: vec![evil_zip.clone()],
        missing_volumes: Vec::new(),
    };

    let err = extract_archive_set(
        &evil_set,
        &ExtractOptions {
            dest_dir: nested_dest.clone(),
            password: None,
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();

    assert!(
        matches!(err, ArchiveError::PathTraversal(_)),
        "expected PathTraversal, got {err:?}"
    );
    assert!(!dir.path().join("escape.txt").exists());
    assert!(!dir.path().join("nested").join("escape.txt").exists());
    assert!(!nested_dest.join("evil").join("_CON.txt").exists());
    assert!(evil_zip.exists(), "evil.zip must NOT be deleted on error");

    // 2. AES-encrypted zip
    let enc_zip = dir.path().join("secret.zip");
    {
        let f = fs::File::create(&enc_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = SimpleFileOptions::default().with_aes_encryption(AesMode::Aes256, "hunter2");
        zw.start_file("payload.txt", opts).unwrap();
        zw.write_all(b"top secret bytes").unwrap();
        zw.finish().unwrap();
    }

    let enc_dest = dir.path().join("enc_out");
    let enc_set = ArchiveSet {
        kind: ArchiveKind::Zip,
        stem: "secret".to_string(),
        entry_volume: enc_zip.clone(),
        all_volumes: vec![enc_zip.clone()],
        missing_volumes: Vec::new(),
    };

    // Missing password -> PasswordRequired, zip preserved
    let err_missing = extract_archive_set(
        &enc_set,
        &ExtractOptions {
            dest_dir: enc_dest.clone(),
            password: None,
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();
    assert!(
        matches!(err_missing, ArchiveError::PasswordRequired),
        "expected PasswordRequired, got {err_missing:?}"
    );
    assert!(enc_zip.exists(), "zip must NOT be deleted when password missing");

    // Wrong password -> WrongPassword, zip preserved
    let err_wrong = extract_archive_set(
        &enc_set,
        &ExtractOptions {
            dest_dir: enc_dest.clone(),
            password: Some("wrong".to_string()),
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();
    assert!(
        matches!(err_wrong, ArchiveError::WrongPassword),
        "expected WrongPassword, got {err_wrong:?}"
    );
    assert!(enc_zip.exists(), "zip must NOT be deleted on wrong password");

    // Correct password -> Ok, content matches, zip deleted
    let ok_res = extract_archive_set(
        &enc_set,
        &ExtractOptions {
            dest_dir: enc_dest.clone(),
            password: Some("hunter2".to_string()),
            delete_archives_after_extract: true,
        },
    )
    .unwrap();
    assert_eq!(ok_res.deleted_volumes, vec![enc_zip.clone()]);
    assert!(!enc_zip.exists(), "zip should be deleted after successful extraction");
    assert_eq!(
        fs::read(ok_res.output_dir.join("payload.txt")).unwrap(),
        b"top secret bytes"
    );
}

#[test]
fn test_7z_and_minimal_rar4_extract_cleanly() {
    let dir = tempdir().unwrap();

    // 1. Valid .7z built with sevenz-rust2
    let sz_path = dir.path().join("bundle.7z");
    {
        let mut sz = sevenz_rust2::ArchiveWriter::create(&sz_path).unwrap();
        let data: &[u8] = b"hello from 7z archive";
        sz.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("folder/hello.txt"),
            Some(data),
        )
        .unwrap();
        sz.finish().unwrap();
    }

    let sz_dest = dir.path().join("sz_out");
    let sz_set = detect_archive_sets(std::slice::from_ref(&sz_path))
        .into_iter()
        .next()
        .unwrap();
    let sz_res = extract_archive_set(
        &sz_set,
        &ExtractOptions {
            dest_dir: sz_dest.clone(),
            password: None,
            delete_archives_after_extract: false,
        },
    )
    .unwrap();
    assert_eq!(sz_res.output_dir, sz_dest.join("folder"));
    assert_eq!(
        fs::read(sz_dest.join("folder").join("hello.txt")).unwrap(),
        b"hello from 7z archive"
    );

    // 2. Minimal valid STORE RAR4
    let rar_path = dir.path().join("minimal.rar");
    let rar_payload = b"hello from minimal rar4 store!";
    fs::write(&rar_path, build_minimal_rar4("note.txt", rar_payload, false)).unwrap();

    let rar_dest = dir.path().join("rar_out");
    let rar_set = detect_archive_sets(std::slice::from_ref(&rar_path))
        .into_iter()
        .next()
        .unwrap();
    let rar_res = extract_archive_set(
        &rar_set,
        &ExtractOptions {
            dest_dir: rar_dest.clone(),
            password: None,
            delete_archives_after_extract: false,
        },
    )
    .unwrap();
    assert_eq!(rar_res.output_dir, rar_dest.join("minimal"));
    assert_eq!(
        fs::read(rar_dest.join("minimal").join("note.txt")).unwrap(),
        rar_payload
    );

    // 3. Encrypted-flag RAR4 returns PasswordRequired and does not delete .rar
    let enc_rar_path = dir.path().join("locked.rar");
    fs::write(
        &enc_rar_path,
        build_minimal_rar4("secret.bin", b"ciphertext", true),
    )
    .unwrap();

    let enc_rar_set = detect_archive_sets(std::slice::from_ref(&enc_rar_path))
        .into_iter()
        .next()
        .unwrap();
    let rar_err = extract_archive_set(
        &enc_rar_set,
        &ExtractOptions {
            dest_dir: dir.path().join("rar_locked_out"),
            password: None,
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();
    assert!(
        matches!(rar_err, ArchiveError::PasswordRequired),
        "expected PasswordRequired for encrypted RAR4, got {rar_err:?}"
    );
    assert!(enc_rar_path.exists(), "locked.rar must NOT be deleted");
}

#[test]
fn test_multipart_split_7z_and_zip_and_incomplete_rejected() {
    let dir = tempdir().unwrap();

    // Multi-part .zip.001 + .zip.002 (split raw archive bytes across 2 files)
    let mut zip_buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut zip_buf);
        let opts = SimpleFileOptions::default();
        zw.start_file("split_a.txt", opts).unwrap();
        zw.write_all(b"part one and part two content").unwrap();
        zw.finish().unwrap();
    }
    let zip_bytes = zip_buf.into_inner();
    let mid = zip_bytes.len() / 2;
    let z1 = dir.path().join("split.zip.001");
    let z2 = dir.path().join("split.zip.002");
    fs::write(&z1, &zip_bytes[..mid]).unwrap();
    fs::write(&z2, &zip_bytes[mid..]).unwrap();

    let zip_sets = detect_archive_sets(&[z2.clone(), z1.clone()]);
    assert_eq!(zip_sets.len(), 1);
    let zres = extract_archive_set(
        &zip_sets[0],
        &ExtractOptions {
            dest_dir: dir.path().join("split_zip_out"),
            password: None,
            delete_archives_after_extract: true,
        },
    )
    .unwrap();
    assert_eq!(
        fs::read(zres.output_dir.join("split_a.txt")).unwrap(),
        b"part one and part two content"
    );
    assert!(!z1.exists() && !z2.exists());

    // Multi-part .7z.001 + .7z.002
    let mut sz_buf = std::io::Cursor::new(Vec::new());
    {
        let mut sz = sevenz_rust2::ArchiveWriter::new(&mut sz_buf).unwrap();
        let data: &[u8] = b"multi volume seven zip payload!";
        sz.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("doc.txt"),
            Some(data),
        )
        .unwrap();
        sz.finish().unwrap();
    }
    let sz_bytes = sz_buf.into_inner();
    let sz_mid = sz_bytes.len() / 2;
    let s1 = dir.path().join("multi.7z.001");
    let s2 = dir.path().join("multi.7z.002");
    fs::write(&s1, &sz_bytes[..sz_mid]).unwrap();
    fs::write(&s2, &sz_bytes[sz_mid..]).unwrap();

    let sz_sets = detect_archive_sets(&[s1.clone(), s2.clone()]);
    assert_eq!(sz_sets.len(), 1);
    let sres = extract_archive_set(
        &sz_sets[0],
        &ExtractOptions {
            dest_dir: dir.path().join("split_7z_out"),
            password: None,
            delete_archives_after_extract: false,
        },
    )
    .unwrap();
    assert_eq!(
        fs::read(sres.output_dir.join("doc.txt")).unwrap(),
        b"multi volume seven zip payload!"
    );

    // Incomplete set rejected immediately without deleting existing volume
    let broken_set = ArchiveSet {
        kind: ArchiveKind::SevenZip,
        stem: "broken".to_string(),
        entry_volume: s1.clone(),
        all_volumes: vec![s1.clone()],
        missing_volumes: vec!["multi.7z.002".to_string()],
    };
    let inc_err = extract_archive_set(
        &broken_set,
        &ExtractOptions {
            dest_dir: dir.path().join("broken_out"),
            password: None,
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();
    assert!(matches!(inc_err, ArchiveError::IncompleteVolumes(_)));
    assert!(s1.exists(), "existing volume must NOT be deleted when incomplete");
}

#[test]
fn test_encrypted_7z_and_rar_path_traversal_safety() {
    let dir = tempdir().unwrap();

    // 1. Encrypted .7z
    let enc_7z = dir.path().join("vault.7z");
    {
        let mut sz = sevenz_rust2::ArchiveWriter::create(&enc_7z).unwrap();
        sz.set_content_methods(vec![
            sevenz_rust2::encoder_options::AesEncoderOptions::new(
                sevenz_rust2::Password::from("s3cr3t"),
            )
            .into(),
            sevenz_rust2::EncoderMethod::LZMA2.into(),
        ]);
        let data: &[u8] = b"7z encrypted payload";
        sz.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("secret.txt"),
            Some(data),
        )
        .unwrap();
        sz.finish().unwrap();
    }

    let sz_set = detect_archive_sets(std::slice::from_ref(&enc_7z))
        .into_iter()
        .next()
        .unwrap();

    let err_no_pw = extract_archive_set(
        &sz_set,
        &ExtractOptions {
            dest_dir: dir.path().join("sz_enc_out"),
            password: None,
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();
    assert!(
        matches!(err_no_pw, ArchiveError::PasswordRequired),
        "expected PasswordRequired, got {err_no_pw:?}"
    );
    assert!(enc_7z.exists(), "vault.7z must NOT be deleted without password");

    let err_bad_pw = extract_archive_set(
        &sz_set,
        &ExtractOptions {
            dest_dir: dir.path().join("sz_enc_out"),
            password: Some("nope".to_string()),
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();
    assert!(
        matches!(err_bad_pw, ArchiveError::WrongPassword),
        "expected WrongPassword, got {err_bad_pw:?}"
    );
    assert!(enc_7z.exists(), "vault.7z must NOT be deleted on wrong password");

    let ok_sz = extract_archive_set(
        &sz_set,
        &ExtractOptions {
            dest_dir: dir.path().join("sz_enc_out"),
            password: Some("s3cr3t".to_string()),
            delete_archives_after_extract: true,
        },
    )
    .unwrap();
    assert!(!enc_7z.exists(), "vault.7z should be deleted on success");
    assert_eq!(
        fs::read(ok_sz.output_dir.join("secret.txt")).unwrap(),
        b"7z encrypted payload"
    );

    // 1b. Encrypted .7z with unencrypted header (set_encrypt_header(false))
    let plain_hdr_7z = dir.path().join("vault_plain_hdr.7z");
    {
        let mut sz = sevenz_rust2::ArchiveWriter::create(&plain_hdr_7z).unwrap();
        sz.set_encrypt_header(false);
        sz.set_content_methods(vec![
            sevenz_rust2::encoder_options::AesEncoderOptions::new(
                sevenz_rust2::Password::from("s3cr3t"),
            )
            .into(),
            sevenz_rust2::EncoderMethod::LZMA2.into(),
        ]);
        let data: &[u8] = b"7z unencrypted-header payload";
        sz.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("secret.txt"),
            Some(data),
        )
        .unwrap();
        sz.finish().unwrap();
    }
    let plain_hdr_set = detect_archive_sets(std::slice::from_ref(&plain_hdr_7z))
        .into_iter()
        .next()
        .unwrap();
    let plain_hdr_dest = dir.path().join("sz_plain_hdr_out");
    let err_plain_bad_pw = extract_archive_set(
        &plain_hdr_set,
        &ExtractOptions {
            dest_dir: plain_hdr_dest.clone(),
            password: Some("wrong-pass".to_string()),
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();
    assert!(
        matches!(err_plain_bad_pw, ArchiveError::WrongPassword),
        "expected WrongPassword for unencrypted-header 7z, got {err_plain_bad_pw:?}"
    );
    assert!(
        plain_hdr_7z.exists(),
        "vault_plain_hdr.7z must NOT be deleted on wrong password"
    );
    let ok_plain_hdr = extract_archive_set(
        &plain_hdr_set,
        &ExtractOptions {
            dest_dir: plain_hdr_dest,
            password: Some("s3cr3t".to_string()),
            delete_archives_after_extract: true,
        },
    )
    .unwrap();
    assert!(!plain_hdr_7z.exists());
    assert_eq!(
        fs::read(ok_plain_hdr.output_dir.join("secret.txt")).unwrap(),
        b"7z unencrypted-header payload"
    );

    // 2. RAR4 path traversal rejected before writing or deleting
    let evil_rar = dir.path().join("evil_rar.rar");
    fs::write(
        &evil_rar,
        build_minimal_rar4("../escaped.txt", b"bad", false),
    )
    .unwrap();
    let evil_rar_set = detect_archive_sets(std::slice::from_ref(&evil_rar))
        .into_iter()
        .next()
        .unwrap();
    let rar_dest = dir.path().join("rar_safe_dest");
    let rar_err = extract_archive_set(
        &evil_rar_set,
        &ExtractOptions {
            dest_dir: rar_dest.clone(),
            password: None,
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();
    assert!(
        matches!(rar_err, ArchiveError::PathTraversal(_)),
        "expected PathTraversal for RAR4, got {rar_err:?}"
    );
    assert!(!dir.path().join("escaped.txt").exists());
    assert!(evil_rar.exists(), "evil_rar.rar must NOT be deleted on traversal");
}

#[test]
fn test_zip_symlink_rejected_and_preserves_archive() {
    let dir = tempdir().unwrap();
    let sym_zip = dir.path().join("symlink.zip");
    {
        let f = fs::File::create(&sym_zip).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let normal_opts = SimpleFileOptions::default();
        zw.start_file("normal.txt", normal_opts).unwrap();
        zw.write_all(b"harmless").unwrap();

        zw.add_symlink("link.txt", "/etc/passwd", SimpleFileOptions::default())
            .unwrap();
        zw.finish().unwrap();
    }

    let dest = dir.path().join("sym_out");
    fs::create_dir_all(&dest).unwrap();
    let set = detect_archive_sets(std::slice::from_ref(&sym_zip))
        .into_iter()
        .next()
        .unwrap();

    let err = extract_archive_set(
        &set,
        &ExtractOptions {
            dest_dir: dest.clone(),
            password: None,
            delete_archives_after_extract: true,
        },
    )
    .unwrap_err();

    assert!(
        matches!(err, ArchiveError::PathTraversal(_)),
        "expected PathTraversal for symlink entry, got {err:?}"
    );
    assert_eq!(
        fs::read_dir(&dest).unwrap().count(),
        0,
        "zero files or folders may be written to dest_dir when symlink is rejected"
    );
    assert!(sym_zip.exists(), "symlink.zip must NOT be deleted on rejection");
}
