//! Bounded inspection of the same backing that the parser will consume.
use crate::{ledger, CoreError};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind { Hls, Dash, Ts, Flv, IsoBmff, Mkv, ElementaryAudio, Unknown }

fn identify(input: &[u8]) -> Kind {
    let bytes = &input[..input.len().min(4608)];
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).trim_ascii_start();
    if text.starts_with(b"#EXTM3U") { return Kind::Hls; }
    if text.starts_with(b"<") && crate::dash::is_mpd(text) { return Kind::Dash; }
    if crate::flv::is_flv(bytes) { return Kind::Flv; }
    if crate::mkv::is_mkv(bytes) { return Kind::Mkv; }
    if crate::ts::is_mpeg_ts(bytes) { return Kind::Ts; }
    if bytes.len() >= 8 {
        let size = u32::from_be_bytes(bytes[..4].try_into().unwrap());
        if (size >= 8 || size == 1) && matches!(&bytes[4..8], b"ftyp" | b"styp" | b"moof" | b"moov") {
            return Kind::IsoBmff;
        }
    }
    if crate::ts::audio_signature(bytes) { return Kind::ElementaryAudio; }
    Kind::Unknown
}

pub(crate) fn buffer(handle: u64, owner: Option<u64>) -> Result<Kind, CoreError> {
    let backing = {
        let g = ledger::lock(false)?;
        g.handles.buffer(handle)?
    };
    if owner.is_some_and(|id| backing.owner != id) { return Err(CoreError::ForeignScope); }
    let bytes = backing.bytes.lock().map_err(|_| CoreError::Poisoned)?;
    if owner.is_some() && !bytes.sealed { return Err(CoreError::InvalidState); }
    let data = bytes.data.as_ref().ok_or(CoreError::InvalidState)?.bytes(bytes.count);
    Ok(identify(&data[..bytes.count]))
}
