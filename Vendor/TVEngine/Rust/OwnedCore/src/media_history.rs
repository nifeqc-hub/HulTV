//! Best-effort tuning hints. No media, URL, authorization or resume cursor is serialized.
use super::*;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const SIZE: usize = 4096;
const HEADER: usize = 32;
const END: usize = SIZE - 32;
const ROW: usize = 64;
const MAGIC: &[u8; 8] = b"TVEA8v01";
const KEEP: u64 = 7 * 86400;
const RATE_TTL: u64 = 30 * 60;
const WINDOW_TTL: u64 = 6 * 3600;
const HLS: u8 = 1;
const TS: u8 = 2;
const FLV: u8 = 3;
const DASH: u8 = 4;

#[derive(Default)]
pub(super) struct Session {
    pub(super) source: [u8; 32],
    saved: bool,
    prior: Option<Record>,
}

#[derive(Default, Clone, Copy)]
struct Record {
    time: u64,
    kind: u8,
    family: [u8; 3],
    sessions: u32,
    stable: u64,
    rate: u64,
    capacity: u64,
    window: u64,
}

fn read64(bytes: &[u8], start: usize) -> u64 {
    u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap())
}

impl Record {
    fn decode(row: &[u8]) -> Self {
        Self {
            time: read64(row, 16), kind: row[24], family: [row[25], row[26], row[27]],
            sessions: u32::from_le_bytes(row[28..32].try_into().unwrap()),
            stable: read64(row, 32), rate: read64(row, 40), capacity: read64(row, 48),
            window: read64(row, 56),
        }
    }

    fn encode(self, row: &mut [u8], key: &[u8]) {
        row[..16].copy_from_slice(key);
        row[16..24].copy_from_slice(&self.time.to_le_bytes());
        row[24] = self.kind;
        row[25..28].copy_from_slice(&self.family);
        row[28..32].copy_from_slice(&self.sessions.to_le_bytes());
        for (dst, value) in row[32..].chunks_exact_mut(8).zip([self.stable, self.rate, self.capacity, self.window]) {
            dst.copy_from_slice(&value.to_le_bytes());
        }
    }
}

impl Session {
    pub(super) fn window(&self, flv: bool) -> Option<u64> {
        let row = self.prior?;
        (row.kind == (if flv { FLV } else { TS }) && row.window != 0).then_some(row.window)
    }

    pub(super) fn start_rate(&self, top: &crate::source::MasterVariant) -> Option<u64> {
        let row = self.prior?;
        if row.kind != HLS || row.family != [top.family, top.audio_family, top.range]
            || row.stable < 10 || row.rate == 0 || row.capacity == 0 { return None; }
        // One observation may lower the first tier; raising it needs two stable sessions.
        let max = if row.sessions >= 2 { 6_400_000 } else { 3_200_000 };
        Some(row.rate.min(row.capacity.saturating_mul(7) / 10).min(max))
    }
}

fn snapshot(source: &Recovery) -> Option<Record> {
    let mut row = Record::default();
    if let Some(direct) = &source.direct {
        row.kind = match &direct.tail { StreamTail::Ts(_) | StreamTail::Audio(_) | StreamTail::Mkv(_) | StreamTail::IsoBmff(_) => TS, StreamTail::Flv(_) => FLV };
        row.window = direct.window.learned().unwrap_or(0);
    } else if source.dash.is_some() {
        row.kind = DASH;
    } else {
        let variant = source.variants.get(source.variant_idx)?;
        row.kind = HLS;
        row.family = [variant.family, variant.audio_family, variant.range];
        if source.abr.pending.is_none() && !source.format_changed && source.abr_boundary.is_none()
            && variant.selected.video == variant.selected.audio
            && source.old_rows[0].as_ref().is_some_and(|p| p.initialization_url.is_empty()) {
            if let Some(capacity) = source.abr.learned() {
                row.rate = variant.bandwidth;
                row.capacity = capacity;
            }
        }
    }
    Some(row)
}

// Hosts serialize file transactions. Only snapshot and attach touch the scope ledger.
pub(crate) fn update(handle: u64, stable: u64, bytes: &mut [u8]) -> Result<(), CoreError> {
    if bytes.len() != SIZE || (stable != 0 && stable < 10) { return Err(CoreError::Extent); }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| CoreError::InvalidTime)?.as_secs();
    let (digest, nonce, mut record, saved) = {
        let g = ledger::lock(false)?;
        let i = g.scope_from_handle(handle)?;
        if g.scope(i).revoked { return Err(CoreError::Revoked); }
        let m = state(&g, i)?;
        let s = r(&g, i)?;
        let record = if stable == 0 { Record::default() } else {
            if !startup::applied(m) || !matches!(s.phase, MediaRecoveryPhase::Running | MediaRecoveryPhase::Resumed)
                || s.effect.is_some() { return Err(CoreError::InvalidState); }
            snapshot(s).ok_or(CoreError::InvalidState)?
        };
        (s.history.source, g.scope(i).key.request.clone(), record, s.history.saved)
    };
    if &bytes[..8] != MAGIC || Sha256::digest(&bytes[..END])[..] != bytes[END..] {
        if stable == 0 { return Ok(()); }
        bytes.fill(0);
        bytes[..8].copy_from_slice(MAGIC);
        // The request identity is independently randomized by each native host.
        let salt = Sha256::new().chain_update(nonce.hi.to_le_bytes()).chain_update(nonce.lo.to_le_bytes()).finalize();
        bytes[8..24].copy_from_slice(&salt[..16]);
    }
    let key = Sha256::new().chain_update(&bytes[8..24]).chain_update(digest).finalize();
    let mut pruned = false;
    let mut found = None;
    let mut oldest = (u64::MAX, HEADER);
    for (index, row) in bytes[HEADER..END].chunks_exact_mut(ROW).enumerate() {
        let offset = HEADER + index * ROW;
        let time = read64(row, 16);
        if time == 0 || time > now || now - time > KEEP {
            pruned |= row.iter().any(|&byte| byte != 0);
            row.fill(0);
            oldest = (0, offset);
        } else if row[..16] == key[..16] {
            found = Some((offset, Record::decode(row)));
        } else if time < oldest.0 {
            oldest = (time, offset);
        }
    }
    if stable == 0 {
        // A restore can remove stale rows even if this session never reaches a checkpoint.
        if pruned {
            let checksum = Sha256::digest(&bytes[..END]);
            bytes[END..].copy_from_slice(&checksum);
        }
        let Some((_, prior)) = found else { return Ok(()); };
        let ttl = if prior.kind == HLS { RATE_TTL } else { WINDOW_TTL };
        if now - prior.time > ttl { return Ok(()); }
        let mut g = ledger::lock(false)?;
        let i = g.scope_from_handle(handle)?;
        if g.scope(i).revoked { return Err(CoreError::Revoked); }
        let source = rm(&mut g, i)?;
        if source.history.source == digest && source.phase == MediaRecoveryPhase::Loading {
            source.history.prior = Some(prior);
        }
        return Ok(());
    }
    record.time = now;
    record.stable = stable;
    record.sessions = 1;
    if let Some((_, old)) = found {
        if old.kind == record.kind && old.family == record.family && now - old.time <= RATE_TTL {
            record.sessions = old.sessions.saturating_add(u32::from(!saved)).max(1);
        }
    }
    let start = found.map_or(oldest.1, |v| v.0);
    record.encode(&mut bytes[start..start + ROW], &key[..16]);
    let checksum = Sha256::digest(&bytes[..END]);
    bytes[END..].copy_from_slice(&checksum);
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(handle)?;
    if g.scope(i).revoked { return Err(CoreError::Revoked); }
    let source = rm(&mut g, i)?;
    if source.history.source != digest { return Err(CoreError::StaleAck); }
    source.history.saved = true;
    Ok(())
}
