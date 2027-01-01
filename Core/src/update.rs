use flate2::read::ZlibDecoder;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::net::IpAddr;
use std::path::Path;
use url::Url;

const MAGIC: &[u8; 4] = b"HVD1";
const FLAG_ZLIB: u32 = 1;
const OP_EOF: u8 = 0x00;
const OP_COPY: u8 = 0x01;
const OP_INSERT: u8 = 0x02;
const MAX_OUTPUT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_INSERT_OP: usize = 32 * 1024 * 1024;
const COPY_BUF_SIZE: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub(crate) enum Command {
    Plan {
        manifest: String,
        current_build: u64,
        current_abi: String,
        base_sha256: String,
    },
    ApplyDelta {
        old_path: String,
        patch_path: String,
        new_path: String,
        expected_sha256: String,
    },
}

#[derive(Deserialize)]
struct Manifest {
    abi: String,
    latest_version: String,
    latest_build: u64,
    #[serde(default)]
    notes: String,
    full: FullArtifact,
    #[serde(default)]
    patches: BTreeMap<String, PatchArtifact>,
}

#[derive(Deserialize)]
struct FullArtifact {
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Deserialize)]
struct PatchArtifact {
    base_sha256: String,
    url: String,
    sha256: String,
    size: u64,
}

pub(crate) fn apply(command: Command) -> Result<Value, &'static str> {
    match command {
        Command::Plan {
            manifest,
            current_build,
            current_abi,
            base_sha256,
        } => plan(&manifest, current_build, &current_abi, &base_sha256),
        Command::ApplyDelta {
            old_path,
            patch_path,
            new_path,
            expected_sha256,
        } => apply_delta(
            Path::new(&old_path),
            Path::new(&patch_path),
            Path::new(&new_path),
            &expected_sha256,
        ),
    }
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn allowed_update_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => {
            let Some(host) = parsed.host_str() else {
                return false;
            };
            if host.eq_ignore_ascii_case("localhost")
                || host.to_ascii_lowercase().ends_with(".local")
            {
                return true;
            }
            let stripped = host.trim_start_matches('[').trim_end_matches(']');
            match stripped.parse::<IpAddr>() {
                Ok(IpAddr::V4(v4)) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
                Ok(IpAddr::V6(v6)) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
                Err(_) => false,
            }
        }
        _ => false,
    }
}

fn plan(
    manifest_json: &str,
    current_build: u64,
    current_abi: &str,
    base_sha256: &str,
) -> Result<Value, &'static str> {
    let manifest: Manifest = serde_json::from_str(manifest_json).map_err(|_| "invalidManifest")?;
    if manifest.abi != current_abi {
        return Err("abiMismatch");
    }
    if manifest.latest_build <= current_build {
        return Ok(json!({
            "status": "upToDate",
            "latestVersion": manifest.latest_version,
            "latestBuild": manifest.latest_build,
            "notes": manifest.notes,
        }));
    }
    if !allowed_update_url(&manifest.full.url) || !valid_sha256(&manifest.full.sha256) {
        return Err("invalidManifest");
    }
    let build_key = current_build.to_string();
    if valid_sha256(base_sha256)
        && let Some(patch) = manifest.patches.get(&build_key)
        && patch.base_sha256.eq_ignore_ascii_case(base_sha256)
        && allowed_update_url(&patch.url)
        && valid_sha256(&patch.sha256)
        && patch.size > 0
        && patch.size < manifest.full.size
    {
        return Ok(json!({
            "status": "updateAvailable",
            "mode": "delta",
            "latestVersion": manifest.latest_version,
            "latestBuild": manifest.latest_build,
            "notes": manifest.notes,
            "url": patch.url,
            "sha256": patch.sha256.to_ascii_lowercase(),
            "size": patch.size,
            "fullUrl": manifest.full.url,
            "fullSha256": manifest.full.sha256.to_ascii_lowercase(),
            "fullSize": manifest.full.size,
        }));
    }
    Ok(json!({
        "status": "updateAvailable",
        "mode": "full",
        "latestVersion": manifest.latest_version,
        "latestBuild": manifest.latest_build,
        "notes": manifest.notes,
        "url": manifest.full.url,
        "sha256": manifest.full.sha256.to_ascii_lowercase(),
        "size": manifest.full.size,
        "fullUrl": manifest.full.url,
        "fullSha256": manifest.full.sha256.to_ascii_lowercase(),
        "fullSize": manifest.full.size,
    }))
}

fn read_u8<R: Read>(r: &mut R) -> Result<u8, &'static str> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b).map_err(|_| "corruptPatch")?;
    Ok(b[0])
}

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32, &'static str> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|_| "corruptPatch")?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le<R: Read>(r: &mut R) -> Result<u64, &'static str> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|_| "corruptPatch")?;
    Ok(u64::from_le_bytes(b))
}

fn apply_delta(
    old_path: &Path,
    patch_path: &Path,
    new_path: &Path,
    expected_sha256: &str,
) -> Result<Value, &'static str> {
    if !valid_sha256(expected_sha256) {
        return Err("invalidRequest");
    }
    let mut old_file = File::open(old_path).map_err(|_| "missingBase")?;
    let old_len = old_file.metadata().map_err(|_| "missingBase")?.len();

    let mut patch_file = BufReader::new(File::open(patch_path).map_err(|_| "missingPatch")?);
    let mut header = [0u8; 8];
    patch_file
        .read_exact(&mut header)
        .map_err(|_| "corruptPatch")?;
    if &header[0..4] != MAGIC {
        return Err("corruptPatch");
    }
    let flags = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if flags != FLAG_ZLIB {
        return Err("corruptPatch");
    }

    if let Some(parent) = new_path.parent() {
        fs::create_dir_all(parent).map_err(|_| "ioError")?;
    }
    let out_file = File::create(new_path).map_err(|_| "ioError")?;
    let result = stream_patch(
        &mut old_file,
        old_len,
        &mut ZlibDecoder::new(patch_file),
        BufWriter::with_capacity(COPY_BUF_SIZE, out_file),
        expected_sha256,
    );
    if result.is_err() {
        let _ = fs::remove_file(new_path);
    }
    result
}

fn stream_patch<R: Read, W: Write>(
    old_file: &mut File,
    old_len: u64,
    stream: &mut R,
    mut writer: W,
    expected_sha256: &str,
) -> Result<Value, &'static str> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; COPY_BUF_SIZE];
    let mut total: u64 = 0;

    loop {
        let op = read_u8(stream)?;
        match op {
            OP_EOF => break,
            OP_COPY => {
                let offset = read_u64_le(stream)?;
                let len = u64::from(read_u32_le(stream)?);
                let end = offset.checked_add(len).ok_or("corruptPatch")?;
                if end > old_len {
                    return Err("corruptPatch");
                }
                total = total.checked_add(len).ok_or("corruptPatch")?;
                if total > MAX_OUTPUT_BYTES {
                    return Err("corruptPatch");
                }
                old_file
                    .seek(SeekFrom::Start(offset))
                    .map_err(|_| "ioError")?;
                let mut left = len;
                while left > 0 {
                    let take = (left as usize).min(buf.len());
                    old_file
                        .read_exact(&mut buf[..take])
                        .map_err(|_| "ioError")?;
                    writer.write_all(&buf[..take]).map_err(|_| "ioError")?;
                    hasher.update(&buf[..take]);
                    left -= take as u64;
                }
            }
            OP_INSERT => {
                let len = read_u32_le(stream)? as usize;
                if len > MAX_INSERT_OP {
                    return Err("corruptPatch");
                }
                total = total.checked_add(len as u64).ok_or("corruptPatch")?;
                if total > MAX_OUTPUT_BYTES {
                    return Err("corruptPatch");
                }
                let mut left = len;
                while left > 0 {
                    let take = left.min(buf.len());
                    stream
                        .read_exact(&mut buf[..take])
                        .map_err(|_| "corruptPatch")?;
                    writer.write_all(&buf[..take]).map_err(|_| "ioError")?;
                    hasher.update(&buf[..take]);
                    left -= take;
                }
            }
            _ => return Err("corruptPatch"),
        }
    }

    writer.flush().map_err(|_| "ioError")?;
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err("checksumMismatch");
    }
    Ok(json!({
        "ok": true,
        "bytesWritten": total,
        "sha256": actual,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    fn sha256_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn plan_selects_delta_for_matching_lan_base_and_falls_back_otherwise() {
        let base_sha = "a".repeat(64);
        let patch_sha = "b".repeat(64);
        let full_sha = "c".repeat(64);
        let manifest = json!({
            "abi": "arm64-v8a",
            "latest_version": "1.0.9",
            "latest_build": 74,
            "notes": "Delta update test",
            "full": {
                "url": "http://192.168.1.20:8787/arm64-v8a/HulTV-1.0.9.apk",
                "sha256": full_sha,
                "size": 50_000_000u64,
            },
            "patches": {
                "73": {
                    "base_sha256": base_sha,
                    "url": "http://192.168.1.20:8787/arm64-v8a/73-to-74.hvd1",
                    "sha256": patch_sha,
                    "size": 1_500_000u64,
                }
            }
        })
        .to_string();

        let delta = plan(&manifest, 73, "arm64-v8a", &base_sha).unwrap();
        assert_eq!(delta["status"], "updateAvailable");
        assert_eq!(delta["mode"], "delta");
        assert_eq!(delta["size"], 1_500_000);

        // Wrong base hash falls back to full APK.
        let fallback = plan(&manifest, 73, "arm64-v8a", &"d".repeat(64)).unwrap();
        assert_eq!(fallback["mode"], "full");
        assert_eq!(fallback["size"], 50_000_000);

        // Already up to date.
        let current = plan(&manifest, 74, "arm64-v8a", &base_sha).unwrap();
        assert_eq!(current["status"], "upToDate");

        // Wrong ABI rejected.
        assert_eq!(
            plan(&manifest, 73, "armeabi-v7a", &base_sha),
            Err("abiMismatch")
        );
    }

    #[test]
    fn url_validation_allows_https_and_lan_http_only() {
        assert!(allowed_update_url("https://updates.example.com/app.apk"));
        assert!(allowed_update_url("http://192.168.1.20:8787/a.hvd1"));
        assert!(allowed_update_url("http://10.0.0.5:8080/a.hvd1"));
        assert!(allowed_update_url("http://127.0.0.1:8787/a.hvd1"));
        assert!(allowed_update_url("http://macbook.local:8787/a.hvd1"));
        assert!(!allowed_update_url("http://example.com/app.apk"));
        assert!(!allowed_update_url("file:///etc/passwd"));
    }

    #[test]
    fn apply_delta_reconstructs_exact_bytes_and_rejects_tampering() {
        let dir = std::env::temp_dir().join(format!("hvd1-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let old_bytes: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let mut new_bytes = Vec::new();
        new_bytes.extend_from_slice(&old_bytes[0..20_000]);
        new_bytes.extend_from_slice(b"UPDATED_ANDROID_DEX_PAYLOAD_1234567890");
        new_bytes.extend_from_slice(&old_bytes[25_000..90_000]);
        new_bytes.extend_from_slice(b"TAIL_PATCH_BYTES");

        let old_path = dir.join("old.apk");
        let patch_path = dir.join("delta.hvd1");
        let new_path = dir.join("new.apk");
        fs::write(&old_path, &old_bytes).unwrap();

        // Encode HVD1 patch.
        let mut raw_ops = Vec::new();
        raw_ops.push(OP_COPY);
        raw_ops.extend_from_slice(&0u64.to_le_bytes());
        raw_ops.extend_from_slice(&20_000u32.to_le_bytes());
        let ins1 = b"UPDATED_ANDROID_DEX_PAYLOAD_1234567890";
        raw_ops.push(OP_INSERT);
        raw_ops.extend_from_slice(&(ins1.len() as u32).to_le_bytes());
        raw_ops.extend_from_slice(ins1);
        raw_ops.push(OP_COPY);
        raw_ops.extend_from_slice(&25_000u64.to_le_bytes());
        raw_ops.extend_from_slice(&65_000u32.to_le_bytes());
        let ins2 = b"TAIL_PATCH_BYTES";
        raw_ops.push(OP_INSERT);
        raw_ops.extend_from_slice(&(ins2.len() as u32).to_le_bytes());
        raw_ops.extend_from_slice(ins2);
        raw_ops.push(OP_EOF);

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw_ops).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut patch_bytes = Vec::new();
        patch_bytes.extend_from_slice(MAGIC);
        patch_bytes.extend_from_slice(&FLAG_ZLIB.to_le_bytes());
        patch_bytes.extend_from_slice(&compressed);
        fs::write(&patch_path, &patch_bytes).unwrap();

        let expected = sha256_hex(&new_bytes);
        let ok = apply_delta(&old_path, &patch_path, &new_path, &expected).unwrap();
        assert_eq!(ok["ok"], true);
        assert_eq!(ok["bytesWritten"], new_bytes.len() as u64);
        assert_eq!(fs::read(&new_path).unwrap(), new_bytes);

        // Wrong expected hash fails and removes output file.
        let bad_path = dir.join("bad.apk");
        assert_eq!(
            apply_delta(&old_path, &patch_path, &bad_path, &"0".repeat(64)),
            Err("checksumMismatch")
        );
        assert!(!bad_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
