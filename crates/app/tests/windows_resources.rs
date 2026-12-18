//! Verifies `observerdl.exe` carries the embedded ObserverDL icon resources
//! (RT_ICON / RT_GROUP_ICON) and clean Windows version metadata from `build.rs`.

#![cfg(windows)]

use std::fs;
use std::path::Path;

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// Section table entry as (virtual_address, virtual_size, raw_size, raw_pointer).
fn rva_to_offset(rva: u32, sections: &[(u32, u32, u32, u32)]) -> Option<usize> {
    for &(virtual_address, virtual_size, raw_size, raw_pointer) in sections {
        let span = virtual_size.max(raw_size);
        if rva >= virtual_address && rva < virtual_address.saturating_add(span) {
            let offset = raw_pointer.checked_add(rva - virtual_address)?;
            return usize::try_from(offset).ok();
        }
    }
    None
}

fn resource_type_ids(bytes: &[u8]) -> Vec<(u32, u32)> {
    assert!(bytes.len() >= 0x40 && bytes.starts_with(b"MZ"));
    let pe_offset = read_u32(bytes, 0x3C) as usize;
    assert_eq!(&bytes[pe_offset..pe_offset + 4], b"PE\0\0");
    let number_of_sections = read_u16(bytes, pe_offset + 6) as usize;
    let size_of_optional_header = read_u16(bytes, pe_offset + 20) as usize;
    let optional_offset = pe_offset + 24;
    let magic = read_u16(bytes, optional_offset);
    let data_directory_offset = match magic {
        0x20B => optional_offset + 112,
        0x10B => optional_offset + 96,
        other => panic!("unknown PE magic 0x{other:X}"),
    };
    // Data directory index 2 is the Resource Table.
    let resource_rva = read_u32(bytes, data_directory_offset + 2 * 8);
    let resource_size = read_u32(bytes, data_directory_offset + 2 * 8 + 4);
    assert!(
        resource_rva != 0 && resource_size > 0,
        "observerdl.exe has no PE resource directory (icon/version resources missing)"
    );

    let section_table_offset = optional_offset + size_of_optional_header;
    let mut sections = Vec::with_capacity(number_of_sections);
    for index in 0..number_of_sections {
        let entry = section_table_offset + index * 40;
        sections.push((
            read_u32(bytes, entry + 12),
            read_u32(bytes, entry + 8),
            read_u32(bytes, entry + 16),
            read_u32(bytes, entry + 20),
        ));
    }
    let base = rva_to_offset(resource_rva, &sections).expect("resource table RVA mapped");
    let named = read_u16(bytes, base + 12) as usize;
    let ids = read_u16(bytes, base + 14) as usize;
    assert!(named + ids > 0, "resource directory is empty");

    let mut entries = Vec::new();
    for index in 0..(named + ids) {
        let entry = base + 16 + index * 8;
        let name_or_id = read_u32(bytes, entry);
        let offset_to_data = read_u32(bytes, entry + 4);
        if name_or_id & 0x8000_0000 != 0 {
            continue;
        }
        entries.push((name_or_id & 0x7fff_ffff, offset_to_data));
    }
    entries
}

fn contains_utf16le(haystack: &[u8], needle: &str) -> bool {
    let encoded: Vec<u8> = needle
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    !encoded.is_empty()
        && haystack
            .windows(encoded.len())
            .any(|window| window == encoded.as_slice())
}

#[test]
fn observerdl_exe_embeds_icon_and_version_resources() {
    let path = Path::new(env!("CARGO_BIN_EXE_observerdl"));
    let bytes = fs::read(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));

    let types = resource_type_ids(&bytes);
    for (label, id) in [
        ("RT_ICON", 3u32),
        ("RT_GROUP_ICON", 14u32),
        ("RT_VERSION", 16u32),
    ] {
        let (_, offset_to_data) = types
            .iter()
            .find(|(type_id, _)| *type_id == id)
            .unwrap_or_else(|| {
                panic!(
                    "{} is missing {label} resource (found types: {:?})",
                    path.display(),
                    types.iter().map(|(id, _)| *id).collect::<Vec<_>>()
                )
            });
        assert!(
            offset_to_data & 0x8000_0000 != 0,
            "{label} resource directory should point to a subdirectory"
        );
    }

    for needle in [
        "ObserverDL Desktop Download Manager",
        "ObserverDL",
        "Crvzs",
        "MIT License",
        "observerdl.exe",
    ] {
        assert!(
            contains_utf16le(&bytes, needle),
            "{} version metadata is missing UTF-16 string `{needle}`",
            path.display()
        );
    }
}
