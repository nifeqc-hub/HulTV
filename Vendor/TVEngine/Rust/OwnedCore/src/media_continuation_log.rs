//! Continuation diagnostics contain only fixed labels and media timing facts.
use super::*;
use std::fmt::Write as _;

#[derive(Default)]
pub(super) struct ContinuationLog(Option<String>);

impl ContinuationLog {
    pub(super) fn running(
        &mut self,
        check: &'static str,
        kind: Option<MediaKind>,
        m: &MediaState,
        source: &Recovery,
        incoming: &Unit,
    ) {
        let previous = [MediaKind::Video, MediaKind::Audio]
            .map(|kind| m.units.iter().rev().find(|u| u.init.kind == kind));
        let next = [MediaKind::Video, MediaKind::Audio].map(|kind| {
            if incoming.init.kind == kind {
                Some(incoming)
            } else {
                m.staged_continuous_track
                    .as_ref()
                    .filter(|u| u.init.kind == kind)
            }
        });
        self.0 = Some(message(
            "running",
            check,
            kind,
            previous,
            next,
            &source.continuous_rows,
        ));
    }

    pub(super) fn held(
        &mut self,
        check: &'static str,
        kind: Option<MediaKind>,
        m: &MediaState,
        source: &Recovery,
    ) {
        let units = |revision| {
            [MediaKind::Video, MediaKind::Audio].map(|kind| {
                m.units
                    .iter()
                    .rev()
                    .find(|u| u.init.kind == kind && u.binding.playlist_revision == revision)
            })
        };
        let revision = source.source_revision;
        self.0 = Some(message(
            "held",
            check,
            kind,
            units(revision.saturating_sub(1).max(1)),
            units(revision),
            &source.candidate_rows,
        ));
    }
}

fn message(
    phase: &'static str,
    check: &'static str,
    kind: Option<MediaKind>,
    previous: [Option<&Unit>; 2],
    next: [Option<&Unit>; 2],
    rows: &[Option<ScheduledPlaylist>; 2],
) -> String {
    let track = match kind {
        Some(MediaKind::Video) => "video",
        Some(MediaKind::Audio) => "audio",
        None => "pair",
    };
    let mut line = format!("continuation-reject phase={phase} check={check} track={track}");
    for (slot, label) in ["video", "audio"].into_iter().enumerate() {
        fragment(&mut line, label, "old", previous[slot], None);
        fragment(&mut line, label, "next", next[slot], rows[slot].as_ref());
    }
    line
}

fn fragment(
    line: &mut String,
    track: &str,
    position: &str,
    unit: Option<&Unit>,
    row: Option<&ScheduledPlaylist>,
) {
    let prefix = format!("{track}_{position}");
    let (msn, dsn, start, end, basis) = match (unit, row) {
        (Some(unit), _) => {
            let range = extent(unit).ok();
            (
                unit.binding.msn,
                unit.binding.dsn,
                range.map(|r| r.0),
                range.map(|r| r.1),
                "samples",
            )
        }
        (None, Some(row)) => (
            row.sequence,
            row.discontinuity,
            Some(row.programme_date_time),
            row_end(row).ok(),
            "playlist",
        ),
        (None, None) => {
            let _ = write!(line, " {prefix}=missing");
            return;
        }
    };
    let start = micros(start);
    let end = micros(end);
    let _ = write!(line,
        " {prefix}_msn={msn} {prefix}_dsn={dsn} {prefix}_start_us={start} {prefix}_end_us={end} {prefix}_basis={basis}");
}

fn micros(value: Option<RationalTime>) -> String {
    value
        .filter(|t| t.scale != 0)
        .map(|t| (i128::from(t.ticks) * 1_000_000 / i128::from(t.scale)).to_string())
        .unwrap_or_else(|| "-".into())
}

impl Drop for ContinuationLog {
    fn drop(&mut self) {
        if let Some(line) = self.0.take() {
            emit(&line);
        }
    }
}

#[cfg(target_os = "android")]
fn emit(line: &str) {
    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(
            priority: libc::c_int,
            tag: *const libc::c_char,
            text: *const libc::c_char,
        ) -> libc::c_int;
    }
    if let Ok(text) = std::ffi::CString::new(line) {
        // Android log priority WARN. The text is assembled from fixed labels and numbers.
        unsafe { __android_log_write(5, c"TVEngine".as_ptr(), text.as_ptr()) };
    }
}

#[cfg(target_vendor = "apple")]
fn emit(line: &str) {
    if let Ok(text) = std::ffi::CString::new(line) {
        unsafe { libc::syslog(libc::LOG_WARNING, c"TVEngine %s".as_ptr(), text.as_ptr()) };
    }
}

#[cfg(not(any(target_os = "android", target_vendor = "apple")))]
fn emit(line: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr().lock(), "TVEngine {line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_diagnostic_logs_timing_without_urls() {
        let time = |ticks| RationalTime {
            ticks,
            scale: 1_000,
            epoch: 0,
        };
        // Only the explicitly selected numeric fields may appear in the log.
        let mut line = String::new();
        let row = ScheduledPlaylist {
            row: MediaPlaylist {
                sequence: 19,
                discontinuity: 4,
                programme_date_time: time(1234),
                duration: time(2345),
                url: "https://example.invalid/private-subscription".into(),
                media_url: "https://example.invalid/private-media".into(),
                initialization_url: "https://example.invalid/private-map".into(),
                key_uri: Some("https://example.invalid/private-key".into()),
                digest: vec![],
                range_start: None,
                range_length: None,
                end_list: false,
                key_iv: None,
            },
            initialization_range: None,
            source_programme_time: None,
            programme_time_origin: ProgrammeTimeOrigin::HlsRelative,
        };
        fragment(&mut line, "audio", "next", None, Some(&row));
        assert_eq!(line, " audio_next_msn=19 audio_next_dsn=4 audio_next_start_us=1234000 audio_next_end_us=3579000 audio_next_basis=playlist");
    }
}
