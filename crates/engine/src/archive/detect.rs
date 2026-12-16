//! Archive format detection and multi-part volume grouping.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Supported archive container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArchiveKind {
    Zip,
    SevenZip,
    Rar,
}

/// A detected single-volume or multi-part archive set ready for validation and extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSet {
    pub kind: ArchiveKind,
    pub stem: String,
    pub entry_volume: PathBuf,
    pub all_volumes: Vec<PathBuf>,
    pub missing_volumes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum GroupFamily {
    ZipStandalone,
    ZipSplit,
    SevenZipStandalone,
    SevenZipSplit,
    RarPart,
    RarLegacy,
}

impl GroupFamily {
    fn kind(self) -> ArchiveKind {
        match self {
            Self::ZipStandalone | Self::ZipSplit => ArchiveKind::Zip,
            Self::SevenZipStandalone | Self::SevenZipSplit => ArchiveKind::SevenZip,
            Self::RarPart | Self::RarLegacy => ArchiveKind::Rar,
        }
    }
}

#[derive(Debug)]
enum ParsedVolume<'a> {
    Standalone {
        family: GroupFamily,
        stem: &'a str,
    },
    Numbered {
        family: GroupFamily,
        stem: &'a str,
        index: usize,
        width: usize,
    },
    RarLegacyMain {
        stem: &'a str,
    },
    RarLegacyPart {
        stem: &'a str,
        index: usize,
    },
}

fn parse_volume(file_name: &str) -> Option<ParsedVolume<'_>> {
    let lower = file_name.to_ascii_lowercase();

    // 1. `.part(\d+).rar`
    if lower.ends_with(".rar") {
        let before_rar = &lower[..lower.len() - 4];
        if let Some(part_pos) = before_rar.rfind(".part") {
            let digits = &before_rar[part_pos + 5..];
            if part_pos > 0 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(index) = digits.parse::<usize>() {
                    if index >= 1 {
                        return Some(ParsedVolume::Numbered {
                            family: GroupFamily::RarPart,
                            stem: &file_name[..part_pos],
                            index,
                            width: digits.len(),
                        });
                    }
                }
            }
        }
    }

    // 2. `.7z.(\d{3,})`
    if let Some(pos) = lower.rfind(".7z.") {
        let suffix = &lower[pos + 4..];
        if pos > 0 && suffix.len() >= 3 && suffix.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(index) = suffix.parse::<usize>() {
                if index >= 1 {
                    return Some(ParsedVolume::Numbered {
                        family: GroupFamily::SevenZipSplit,
                        stem: &file_name[..pos],
                        index,
                        width: suffix.len(),
                    });
                }
            }
        }
    }

    // 3. `.zip.(\d{3,})`
    if let Some(pos) = lower.rfind(".zip.") {
        let suffix = &lower[pos + 5..];
        if pos > 0 && suffix.len() >= 3 && suffix.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(index) = suffix.parse::<usize>() {
                if index >= 1 {
                    return Some(ParsedVolume::Numbered {
                        family: GroupFamily::ZipSplit,
                        stem: &file_name[..pos],
                        index,
                        width: suffix.len(),
                    });
                }
            }
        }
    }

    // 4. Legacy `.r(\d{2})`
    if let Some(pos) = lower.rfind(".r") {
        let suffix = &lower[pos + 2..];
        if pos > 0 && suffix.len() == 2 && suffix.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(index) = suffix.parse::<usize>() {
                return Some(ParsedVolume::RarLegacyPart {
                    stem: &file_name[..pos],
                    index,
                });
            }
        }
    }

    // 5. Standalone `.zip` / `.7z` / `.rar`
    if lower.ends_with(".zip") && file_name.len() > 4 {
        return Some(ParsedVolume::Standalone {
            family: GroupFamily::ZipStandalone,
            stem: &file_name[..file_name.len() - 4],
        });
    }
    if lower.ends_with(".7z") && file_name.len() > 3 {
        return Some(ParsedVolume::Standalone {
            family: GroupFamily::SevenZipStandalone,
            stem: &file_name[..file_name.len() - 3],
        });
    }
    if lower.ends_with(".rar") && file_name.len() > 4 {
        return Some(ParsedVolume::RarLegacyMain {
            stem: &file_name[..file_name.len() - 4],
        });
    }

    None
}

#[derive(Debug)]
struct GroupAccumulator {
    family: GroupFamily,
    stem: String,
    width: usize,
    main_rar: Option<PathBuf>,
    parts: BTreeMap<usize, PathBuf>,
}

/// Groups archive paths into single or multi-part [`ArchiveSet`]s and records any missing volumes.
pub fn detect_archive_sets(paths: &[PathBuf]) -> Vec<ArchiveSet> {
    type GroupKey = (PathBuf, String, GroupFamily);

    let mut order: Vec<GroupKey> = Vec::new();
    let mut groups: HashMap<GroupKey, GroupAccumulator> = HashMap::new();

    for path in paths {
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(parsed) = parse_volume(file_name) else {
            continue;
        };
        let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();

        match parsed {
            ParsedVolume::Standalone { family, stem } => {
                let key = (parent, stem.to_ascii_lowercase(), family);
                let acc = groups.entry(key.clone()).or_insert_with(|| {
                    order.push(key);
                    GroupAccumulator {
                        family,
                        stem: stem.to_string(),
                        width: 0,
                        main_rar: None,
                        parts: BTreeMap::new(),
                    }
                });
                acc.parts.entry(1).or_insert_with(|| path.clone());
            }
            ParsedVolume::Numbered {
                family,
                stem,
                index,
                width,
            } => {
                let key = (parent, stem.to_ascii_lowercase(), family);
                let acc = groups.entry(key.clone()).or_insert_with(|| {
                    order.push(key);
                    GroupAccumulator {
                        family,
                        stem: stem.to_string(),
                        width,
                        main_rar: None,
                        parts: BTreeMap::new(),
                    }
                });
                if acc.width == 0 || width < acc.width {
                    // Prefer the narrowest natural width (or keep observed padded width);
                    // e.g. part1 (1) vs part10 (2) -> width 1 formats missing part2 cleanly,
                    // while part01 (2) + part03 (2) keeps width 2.
                    acc.width = width;
                }
                acc.parts.entry(index).or_insert_with(|| path.clone());
            }
            ParsedVolume::RarLegacyMain { stem } => {
                let family = GroupFamily::RarLegacy;
                let key = (parent, stem.to_ascii_lowercase(), family);
                let acc = groups.entry(key.clone()).or_insert_with(|| {
                    order.push(key);
                    GroupAccumulator {
                        family,
                        stem: stem.to_string(),
                        width: 2,
                        main_rar: None,
                        parts: BTreeMap::new(),
                    }
                });
                if acc.main_rar.is_none() {
                    acc.main_rar = Some(path.clone());
                }
            }
            ParsedVolume::RarLegacyPart { stem, index } => {
                let family = GroupFamily::RarLegacy;
                let key = (parent, stem.to_ascii_lowercase(), family);
                let acc = groups.entry(key.clone()).or_insert_with(|| {
                    order.push(key);
                    GroupAccumulator {
                        family,
                        stem: stem.to_string(),
                        width: 2,
                        main_rar: None,
                        parts: BTreeMap::new(),
                    }
                });
                acc.parts.entry(index).or_insert_with(|| path.clone());
            }
        }
    }

    let mut sets = Vec::with_capacity(order.len());
    for key in order {
        let Some(acc) = groups.remove(&key) else {
            continue;
        };

        let kind = acc.family.kind();
        let stem = acc.stem;
        let mut all_volumes = Vec::new();
        let mut missing_volumes = Vec::new();

        match acc.family {
            GroupFamily::ZipStandalone | GroupFamily::SevenZipStandalone => {
                if let Some(p) = acc.parts.into_values().next() {
                    all_volumes.push(p);
                }
            }
            GroupFamily::RarLegacy => {
                let has_r_parts = !acc.parts.is_empty();
                if let Some(main_rar) = acc.main_rar {
                    all_volumes.push(main_rar);
                } else if has_r_parts {
                    missing_volumes.push(format!("{stem}.rar"));
                }

                if has_r_parts {
                    let max_idx = *acc.parts.keys().last().unwrap_or(&0);
                    for idx in 0..=max_idx {
                        if let Some(p) = acc.parts.get(&idx) {
                            all_volumes.push(p.clone());
                        } else {
                            missing_volumes.push(format!("{stem}.r{idx:02}"));
                        }
                    }
                }
            }
            GroupFamily::RarPart | GroupFamily::SevenZipSplit | GroupFamily::ZipSplit => {
                let max_idx = *acc.parts.keys().last().unwrap_or(&0);
                let width = acc.width;
                for idx in 1..=max_idx {
                    if let Some(p) = acc.parts.get(&idx) {
                        all_volumes.push(p.clone());
                    } else {
                        let missing = match acc.family {
                            GroupFamily::RarPart => format!("{stem}.part{idx:0width$}.rar"),
                            GroupFamily::SevenZipSplit => format!("{stem}.7z.{idx:0width$}"),
                            GroupFamily::ZipSplit => format!("{stem}.zip.{idx:0width$}"),
                            _ => unreachable!(),
                        };
                        missing_volumes.push(missing);
                    }
                }
            }
        }

        if let Some(entry_volume) = all_volumes.first().cloned() {
            sets.push(ArchiveSet {
                kind,
                stem,
                entry_volume,
                all_volumes,
                missing_volumes,
            });
        }
    }

    sets
}
