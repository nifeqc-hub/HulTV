// Build-host only. The app receives a sorted table of 32-byte lookup keys and
// opaque 16-byte group identities. Display metadata is stored separately, without names or aliases.
#[allow(dead_code)]
#[path = "src/fingerprint.rs"]
mod fingerprint;
#[path = "src/normalization.rs"]
mod normalization;

use fingerprint::digest;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
};

fn write_metadata(path: &Path, data: &[u8]) {
    let file = fs::File::create(path).unwrap();
    let mut writer = flate2::write::ZlibEncoder::new(file, flate2::Compression::best());
    writer.write_all(data).unwrap();
    writer.finish().unwrap();
}

fn main() {
    for file in [
        "build.rs",
        "src/fingerprint.rs",
        "src/normalization.rs",
        "../Rules/Builtin/channels.json",
        "../Rules/Builtin/programmes.json",
        "../Rules/Builtin/restricted-channels.json",
        "../Rules/Builtin/channel-aliases.json",
        "../Rules/Builtin/channels-2.json",
        "../Rules/Builtin/curated.json",
        "../Rules/Builtin/curated-metadata.json",
        "../Rules/local-artwork.json",
    ] {
        println!("cargo:rerun-if-changed={file}");
    }
    let mut channels: Value =
        serde_json::from_str(&fs::read_to_string("../Rules/Builtin/channels.json").unwrap())
            .unwrap();
    let programmes: Value =
        serde_json::from_str(&fs::read_to_string("../Rules/Builtin/programmes.json").unwrap())
            .unwrap();
    let read = |name: &str| -> Vec<Value> {
        serde_json::from_str(&fs::read_to_string(format!("../Rules/Builtin/{name}.json")).unwrap())
            .unwrap()
    };
    for row in read("channel-aliases") {
        let rows = channels.as_array_mut().unwrap();
        if let Some(existing) = rows.iter_mut().find(|c| c["key"] == row["key"]) {
            let aliases = existing["aliases"].as_array_mut().unwrap();
            aliases.push(row["name"].clone());
            aliases.extend(row["aliases"].as_array().unwrap().iter().cloned());
        } else {
            rows.push(row);
        }
    }
    for mut row in read("channels-2") {
        assert!(
            row["key"]
                .as_str()
                .is_some_and(|key| key.starts_with("builtin."))
        );
        row["supplemental"] = json!(true);
        channels.as_array_mut().unwrap().push(row);
    }
    let mut channel_info = BTreeMap::new();
    let mut programme_info = BTreeMap::new();
    let mut entries = BTreeMap::new();
    let mut supplemental_entries = BTreeMap::new();
    let mut groups = HashSet::new();
    for (domain, rows, field) in [
        (b'C', &channels, "key"),
        (b'P', &programmes["programmes"], "id"),
    ] {
        let rows = rows.as_array().unwrap();
        assert!(!rows.is_empty());
        for (index, row) in rows.iter().enumerate() {
            let id = row[field].as_str().unwrap();
            let group: [u8; 16] = digest(domain.to_ascii_lowercase(), id)[..16]
                .try_into()
                .unwrap();
            assert!(
                !id.is_empty() && groups.insert(group),
                "duplicate identity {id}"
            );
            let code = format!("{:032x}", u128::from_be_bytes(group));
            // Explicit allow-list. Do not pass through original IDs, names or aliases.
            if domain == b'C' {
                // Display order only. Never use it to resolve alias conflicts.
                let position = match row.get("position") {
                    Some(n) => n
                        .as_u64()
                        .filter(|p| (1..10_000).contains(p))
                        .expect("channel position"),
                    None => 10_000 + index as u64,
                };
                channel_info.insert(
                    code,
                    json!({
                        "region":row["region"],"provider":row["provider"],"group":row["group"],
                        "position":position,
                        "supplemental":row["supplemental"].as_bool().unwrap_or(false)
                    }),
                );
            } else {
                let category = programmes["categories"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["id"] == row["category"])
                    .expect("unknown category");
                let path: Vec<_> = category["path"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect();
                programme_info.insert(
                    code,
                    json!({
                        "category":path.join(" → "), "descriptions":row["descriptions"], "language":row.get("language")
                    }),
                );
            }
            let extra_labels: &[Value] = if domain == b'C' {
                row["aliases"].as_array().map(Vec::as_slice).unwrap_or(&[])
            } else {
                row.get("match")
                    .and_then(|m| m.get("exact"))
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
            };
            let labels = std::iter::once(&row["name"])
                .chain(extra_labels.iter())
                .chain(
                    row["localizedNames"]
                        .as_object()
                        .into_iter()
                        .flat_map(|names| names.values()),
                );
            for label in labels {
                let text = normalization::fold(label.as_str().unwrap());
                let text = if domain == b'C' {
                    fingerprint::channel_label(&text)
                } else {
                    text
                };
                assert!(
                    !text.is_empty() && !text.contains("://"),
                    "invalid match word: {id}"
                );
                let index = if domain == b'C' && row["supplemental"] == true {
                    &mut supplemental_entries
                } else {
                    &mut entries
                };
                let previous = index.insert(digest(domain, &text), group);
                assert!(
                    previous.is_none_or(|g| g == group),
                    "conflicting alias: {id}"
                );
            }
        }
    }
    // Reject ambiguous aliases within each tier above. Across tiers keep only
    // the first winner, so channel and programme matching share one lookup.
    for (key, group) in supplemental_entries {
        entries.entry(key).or_insert(group);
    }
    // Compile only channel-scoped evidence. A title alone cannot identify a collection item.
    let metadata: Value = serde_json::from_str(
        &fs::read_to_string("../Rules/Builtin/curated-metadata.json").unwrap(),
    )
    .unwrap();
    let artwork: Value =
        serde_json::from_str(&fs::read_to_string("../Rules/local-artwork.json").unwrap()).unwrap();
    let mut scoped = BTreeMap::new();
    for row in read("curated") {
        let id = row["id"].as_str().unwrap();
        let group = &digest(b'p', id)[..16];
        let code = format!("{:032x}", u128::from_be_bytes(group.try_into().unwrap()));
        // The editorial fields supply display data only, never matching terms.
        let info = programme_info.entry(code.clone()).or_insert_with(||json!({
            "category": row["category"], "descriptions":{}, "event":row["event"].as_bool().unwrap_or(false), "language": row.get("language")
        }));
        if info.get("language").is_none_or(Value::is_null)
            && let Some(lang) = row.get("language")
        {
            info["language"] = lang.clone();
        }
        let card = &metadata[id];
        let poster = card["poster"].as_str().expect("missing curated poster");
        let hash = artwork[poster]["sha256"].as_str().expect("unknown poster");
        assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
        info["poster"] = json!(hash);
        let descriptions = info["descriptions"].as_object_mut().unwrap();
        for (lang, text) in card["descriptions"].as_object().unwrap() {
            descriptions.entry(lang).or_insert_with(|| text.clone());
        }
        for channel in row["channels"].as_array().unwrap() {
            let folded = normalization::fold(channel.as_str().unwrap());
            let station = fingerprint::station_group(&folded, |s| {
                entries
                    .get(&digest(b'C', s))
                    .copied()
                    .map(u128::from_be_bytes)
            });
            for (mode, field) in ["exact", "prefix", "contains"].iter().enumerate() {
                for title in row[*field].as_array().into_iter().flatten() {
                    let word = normalization::fold(title.as_str().unwrap());
                    assert!(!word.is_empty() && !word.contains("://"));
                    let key = (
                        format!("{station:032x}"),
                        mode,
                        word.len(),
                        digest(b'T', &word),
                    );
                    let old = scoped.insert(key, code.clone());
                    assert!(old.is_none_or(|k| k == code), "conflicting programme {id}");
                }
            }
        }
    }
    let scoped: Vec<_> = scoped.into_iter().collect();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    write_metadata(
        &out.join("channel-labels.bin"),
        &serde_json::to_vec(&channel_info).unwrap(),
    );
    write_metadata(
        &out.join("programme-labels.bin"),
        &serde_json::to_vec(&programme_info).unwrap(),
    );
    write_metadata(
        &out.join("programme-scope.bin"),
        &serde_json::to_vec(&scoped).unwrap(),
    );
    let mut data = Vec::with_capacity(entries.len() * 48);
    for (digest, group) in entries {
        data.extend_from_slice(&digest);
        data.extend_from_slice(&group);
    }
    // Invalidate a local resume index when the channel projection or built-in rules change.
    let mut revision = Sha256::new();
    revision.update(&data);
    revision.update(serde_json::to_vec(&channel_info).unwrap());
    for path in [
        "src/channels/catalog.rs",
        "src/channels/collections.rs",
        "src/channels/display.rs",
        "src/channels/resume.rs",
        "src/channels/directory.rs",
        "src/rules/rules.rs",
        "src/fingerprint.rs",
        "src/normalization.rs",
        "src/builtin.rs",
    ] {
        println!("cargo:rerun-if-changed={path}");
        revision.update(path.as_bytes());
        revision.update(fs::read(path).unwrap());
    }
    fs::write(
        out.join("resume-revision.txt"),
        format!("{:x}", revision.finalize()),
    )
    .unwrap();
    fs::write(out.join("matches.bin"), data).unwrap();
}
