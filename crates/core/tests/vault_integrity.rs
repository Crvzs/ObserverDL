use std::collections::HashSet;
use std::path::Path;

#[test]
fn test_vault_canvas_bases_and_wikilinks_are_valid() {
    let vault = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vault");
    assert!(vault.join("00-Home.md").exists(), "00-Home.md missing");

    // 1. Validate Architecture.canvas JSON Canvas 1.0 structure & edge integrity
    let canvas_raw = std::fs::read_to_string(vault.join("01-Architecture/Architecture.canvas"))
        .expect("Architecture.canvas must exist");
    let canvas: serde_json::Value = serde_json::from_str(&canvas_raw).expect("valid JSON");
    let nodes = canvas["nodes"].as_array().expect("nodes array");
    let edges = canvas["edges"].as_array().expect("edges array");
    assert!(nodes.len() >= 6, "canvas must depict core subsystems");
    assert!(!edges.is_empty(), "canvas must link subsystems");

    let mut ids = HashSet::new();
    for node in nodes {
        let id = node["id"].as_str().expect("node id");
        assert!(ids.insert(id.to_string()), "duplicate node id: {id}");
        if node["type"] == "file" {
            let rel = node["file"].as_str().expect("file node path");
            assert!(vault.join(rel).exists(), "canvas file node missing: {rel}");
        }
    }
    for edge in edges {
        let id = edge["id"].as_str().expect("edge id");
        assert!(ids.insert(id.to_string()), "duplicate edge id: {id}");
        let from = edge["fromNode"].as_str().expect("fromNode");
        let to = edge["toNode"].as_str().expect("toNode");
        assert!(ids.contains(from), "dangling fromNode: {from}");
        assert!(ids.contains(to), "dangling toNode: {to}");
    }

    // 2. Validate .base files parse as valid YAML with views[] and note.-prefixed properties
    for rel in ["02-Resolvers/Resolvers.base", "04-Build-Log/Roadmap.base"] {
        let raw = std::fs::read_to_string(vault.join(rel)).expect(rel);
        let doc: serde_yaml::Value = serde_yaml::from_str(&raw).expect("valid YAML");
        assert!(doc["views"].as_sequence().is_some_and(|v| !v.is_empty()), "{rel} views");
        if let Some(props) = doc["properties"].as_mapping() {
            for k in props.keys() {
                let key = k.as_str().unwrap_or("");
                assert!(
                    key.starts_with("note.") || key.starts_with("file.") || key.starts_with("formula."),
                    "{rel} property key '{key}' must be prefixed with note./file./formula."
                );
            }
        }
    }

    // 3. Validate every [[Target]] wikilink in vault markdown resolves to a file in vault/
    let mut existing_stems = HashSet::new();
    let mut md_files = Vec::new();
    for entry in walkdir::WalkDir::new(&vault).into_iter().filter_map(Result::ok) {
        if entry.file_type().is_file() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                existing_stems.insert(name.to_string());
            }
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                existing_stems.insert(stem.to_string());
            }
            if p.extension().and_then(|s| s.to_str()) == Some("md") {
                md_files.push(p.to_path_buf());
            }
        }
    }
    let link_re = regex::Regex::new(r"\[\[([^\]|#]+)").unwrap();
    for md in md_files {
        let body = std::fs::read_to_string(&md).unwrap();
        for cap in link_re.captures_iter(&body) {
            let target = cap[1].trim();
            let leaf = target.rsplit('/').next().unwrap_or(target);
            assert!(
                existing_stems.contains(leaf),
                "broken wikilink [[{target}]] in {}",
                md.display()
            );
        }
    }
}
