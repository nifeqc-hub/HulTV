//! Test-only consumption of the original JSON evidence. No media parsing here.
//! Call before creating a core scope so a missing input cannot leave core debt.

use super::v1_expected::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug)]
pub struct ExpectedSample {
    pub ordinal: usize,
    pub dts: i64,
    pub pts: i64,
    pub duration: i64,
    pub media_offset: Option<u64>,
    pub bytes: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Debug)]
pub struct ExpectedUnit {
    pub track: &'static str,
    pub unit: u32,
    pub scale: u32,
    pub raw_start: i64,
    pub raw_end_exclusive: i64,
    pub config_sha256: &'static str,
    pub samples: Vec<ExpectedSample>,
}

fn read_pinned(root: &Path, pin: &FilePin) -> Vec<u8> {
    let path = root.join(pin.relative_path);
    assert_eq!(fs::canonicalize(&path).expect("original evidence exists"), path,
        "original input/evidence must not resolve through a substituted symlink");
    let data = fs::read(&path).expect("read original pinned input/evidence");
    assert_eq!(data.len(), pin.bytes, "input length: {}", path.display());
    assert_eq!(super::v1_scope::hex(Sha256::digest(&data).as_ref()), pin.sha256,
        "input SHA256: {}", path.display());
    data
}

fn fixture_root(variable: &str) -> std::path::PathBuf {
    let directory = std::env::var_os(variable).expect("set the private fixture root");
    fs::canonicalize(directory).expect("resolve the private fixture root")
}

pub fn read_inputs() -> BTreeMap<&'static str, Vec<u8>> {
    INPUTS.iter().map(|pin| {
        (pin.relative_path, read_pinned(&fixture_root("TVE_QA_CANONICAL_ROOT"), pin))
    }).collect()
}

fn integer(row: &Value, key: &str) -> i64 {
    row.get(key).and_then(Value::as_i64).expect("oracle exact signed integer")
}

fn unsigned(row: &Value, key: &str) -> u64 {
    row.get(key).and_then(Value::as_u64).expect("oracle exact unsigned integer")
}

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).expect("original oracle array")
}

fn digest(row: &Value, key: &str, prefixed: bool) -> String {
    let text = row.get(key).and_then(Value::as_str).expect("oracle SHA256 string");
    let text = if prefixed {
        text.strip_prefix("SHA256:").expect("original SHA256 prefix")
    } else { text };
    assert_eq!(text.len(), 64);
    assert!(text.bytes().all(|b| b.is_ascii_hexdigit()));
    text.to_owned()
}

/// All four tracks/units use independent original tables, never parser output.
/// Optional fields preserve what the original evidence actually proves.
pub fn read_units() -> Vec<ExpectedUnit> {
    let zero: Value = serde_json::from_slice(&read_pinned(
        &fixture_root("TVE_QA_CANONICAL_ROOT"), &UNIT_000_ORACLE)).expect("original unit000 JSON");
    let one: Value = serde_json::from_slice(&read_pinned(
        &fixture_root("TVE_QA_UNIT_001_ROOT"), &UNIT_001_ORACLE)).expect("original unit001 JSON");
    let mut units = Vec::with_capacity(4);
    for track in &TRACKS {
        let zero_track = &zero[track.name]["deliveryLossUnit0"];
        let one_track = &one["tracks"][track.name];
        assert_eq!(zero_track["codecExtradataHash"].as_str(),
            Some(format!("SHA256:{}", track.config_sha256).as_str()));
        assert_eq!(one_track["extradata_hash"].as_str(),
            Some(format!("SHA256:{}", track.config_sha256).as_str()));
        for (unit, original, row_key, start, end) in [
            (0, zero_track, "rawSamples", track.unit_000_start, track.unit_000_end_exclusive),
            (1, one_track, "raw_samples", track.unit_001_start, track.unit_001_end_exclusive),
        ] {
            let original_rows = rows(original, row_key);
            assert_eq!(original_rows.len(), track.samples, "original oracle row count");
            let mut samples: Vec<ExpectedSample> = original_rows.iter().enumerate().map(|(i, row)| {
                // Literal arithmetic is independent of either media implementation.
                let ticks = start + i64::try_from(i).unwrap() * track.step;
                assert_eq!(integer(row, "dts"), ticks);
                assert_eq!(integer(row, "pts"), ticks);
                assert_eq!(integer(row, "duration"), track.step);
                if unit == 1 { assert_eq!(unsigned(row, "ordinal"), i as u64); }
                ExpectedSample {
                    ordinal: i, dts: ticks, pts: ticks, duration: track.step,
                    media_offset: if unit == 1 { Some(unsigned(row, "mediaOffset")) } else { None },
                    bytes: if unit == 1 { Some(unsigned(row, "bytes")) } else { None },
                    sha256: if unit == 1 { Some(digest(row, "sha256", false)) } else { None },
                }
            }).collect();
            if unit == 0 && track.name == "video" {
                let idrs = rows(original, "idrPackets");
                assert_eq!(idrs.len(), 25);
                for (index, row) in idrs.iter().enumerate() {
                    let ordinal = usize::try_from(unsigned(row, "index")).unwrap();
                    assert_eq!(ordinal, index * 16);
                    let sample = &mut samples[ordinal];
                    sample.media_offset = Some(unsigned(row, "pos").checked_sub(814).unwrap());
                    sample.bytes = Some(unsigned(row, "size"));
                    sample.sha256 = Some(digest(row, "dataHash", true));
                }
            } else if unit == 0 {
                let packets = rows(original, "rawPackets");
                assert_eq!(packets.len(), track.samples);
                for (sample, row) in samples.iter_mut().zip(packets) {
                    assert_eq!(integer(row, "dts"), sample.dts);
                    assert_eq!(integer(row, "pts"), sample.pts);
                    assert_eq!(integer(row, "duration"), sample.duration);
                    sample.media_offset = Some(unsigned(row, "pos").checked_sub(765).unwrap());
                    // These rows have no independent size/hash; do not invent either.
                }
            }
            assert_eq!(samples.last().unwrap().dts + track.step, end);
            units.push(ExpectedUnit {
                track: track.name, unit, scale: track.scale, raw_start: start,
                raw_end_exclusive: end, config_sha256: track.config_sha256, samples,
            });
        }
    }
    units
}

// The eventual V1 tests compare every ExpectedSample against G2's actual public
// sample fields and lease bytes, with origin subtraction performed only once.
// Extent bounds and literal layout rejection remain separate obligations where
// the original unit000 oracle has no independent offset/size/hash for a sample.
