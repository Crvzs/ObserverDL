//! Verifies the desktop binary statically links the MSVC runtime so a fresh
//! Windows 10/11 install needs no Visual C++ Redistributable.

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

fn pe_import_names(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    assert!(
        bytes.len() >= 0x40,
        "{} is too small to be a PE image",
        path.display()
    );
    assert!(
        bytes.starts_with(b"MZ"),
        "{} lacks an MZ signature",
        path.display()
    );

    let pe_offset = read_u32(&bytes, 0x3C) as usize;
    assert!(
        pe_offset + 24 <= bytes.len(),
        "{} has an invalid PE header offset",
        path.display()
    );
    assert_eq!(
        &bytes[pe_offset..pe_offset + 4],
        &b"PE\0\0"[..],
        "{} lacks a PE signature",
        path.display()
    );

    let number_of_sections = read_u16(&bytes, pe_offset + 6) as usize;
    let size_of_optional_header = read_u16(&bytes, pe_offset + 20) as usize;
    let optional_offset = pe_offset + 24;
    assert!(
        optional_offset + size_of_optional_header <= bytes.len(),
        "{} has a truncated optional header",
        path.display()
    );

    let magic = read_u16(&bytes, optional_offset);
    let data_directory_offset = match magic {
        0x20B => optional_offset + 112,
        0x10B => optional_offset + 96,
        other => panic!("{} has unknown PE magic 0x{other:X}", path.display()),
    };
    let import_directory_rva = read_u32(&bytes, data_directory_offset + 8);
    if import_directory_rva == 0 {
        return Vec::new();
    }

    let section_table_offset = optional_offset + size_of_optional_header;
    assert!(
        section_table_offset + number_of_sections * 40 <= bytes.len(),
        "{} has a truncated section table",
        path.display()
    );
    let mut sections = Vec::with_capacity(number_of_sections);
    for index in 0..number_of_sections {
        let entry = section_table_offset + index * 40;
        sections.push((
            read_u32(&bytes, entry + 12),
            read_u32(&bytes, entry + 8),
            read_u32(&bytes, entry + 16),
            read_u32(&bytes, entry + 20),
        ));
    }

    let mut names = Vec::new();
    let mut descriptor_offset = rva_to_offset(import_directory_rva, &sections)
        .unwrap_or_else(|| panic!("{} import directory RVA is unmapped", path.display()));
    loop {
        assert!(
            descriptor_offset + 20 <= bytes.len(),
            "{} has a truncated import descriptor",
            path.display()
        );
        let original_first_thunk = read_u32(&bytes, descriptor_offset);
        let name_rva = read_u32(&bytes, descriptor_offset + 12);
        let first_thunk = read_u32(&bytes, descriptor_offset + 16);
        if original_first_thunk == 0 && name_rva == 0 && first_thunk == 0 {
            break;
        }
        let name_offset = rva_to_offset(name_rva, &sections)
            .unwrap_or_else(|| panic!("{} import DLL name RVA is unmapped", path.display()));
        let end = bytes[name_offset..]
            .iter()
            .position(|&byte| byte == 0)
            .map(|position| name_offset + position)
            .unwrap_or_else(|| panic!("{} has an unterminated DLL name", path.display()));
        names.push(String::from_utf8_lossy(&bytes[name_offset..end]).into_owned());
        descriptor_offset += 20;
    }
    names
}

fn is_forbidden_msvc_runtime(dll: &str) -> bool {
    let lower = dll.to_ascii_lowercase();
    const PREFIXES: [&str; 7] = [
        "vcruntime",
        "msvcp",
        "msvcr",
        "concrt",
        "vccorlib",
        "vcomp",
        "mfc",
    ];
    PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

#[test]
fn observerdl_binary_imports_no_msvc_runtime_dlls() {
    let path = Path::new(env!("CARGO_BIN_EXE_observerdl"));
    let imports = pe_import_names(path);
    assert!(
        imports.iter().any(|dll| dll.eq_ignore_ascii_case("kernel32.dll")),
        "{} import table did not include kernel32.dll (parsed: {imports:?})",
        path.display()
    );
    let offending: Vec<&str> = imports
        .iter()
        .map(String::as_str)
        .filter(|dll| is_forbidden_msvc_runtime(dll))
        .collect();
    assert!(
        offending.is_empty(),
        "{} imports MSVC runtime DLL(s) {offending:?}; rebuild with +crt-static (see .cargo/config.toml)",
        path.display()
    );
}
