//! Bounded lookahead for clear, split fMP4 tracks and the final audio fragment.
use super::*;
use std::collections::VecDeque;

#[derive(Default, PartialEq, Eq)]
enum CapacityRetry { #[default] Available, Waiting, Retrying }

#[derive(Default)]
pub(super) struct Follow {
    pub rows: [VecDeque<ScheduledPlaylist>; 2],
    pub blocked: bool,
    capacity_retry: CapacityRetry,
    reloadable: [bool; 2],
    ended: [bool; 2],
}

impl Follow {
    pub fn ingest(&mut self, n: usize, old: &ScheduledPlaylist, rows: &[ScheduledPlaylist]) -> Result<(), CoreError> {
        self.rows[n].clear();
        let limit = schedule::lookahead(old, 4);
        let mut future = rows.iter().filter(|p| p.sequence > old.sequence);
        self.reloadable[n] = !rows.last().is_some_and(|p| p.end_list)
            || future.clone().nth(limit).is_some();
        self.ended[n] = !self.reloadable[n];
        let ts_track = old.initialization_url.is_empty();
        let encrypted_fmp4 = !ts_track && old.key_uri.is_some();
        let mut prev = old;
        for row in future.by_ref().take(limit) {
            let format_ok = if ts_track {
                row.initialization_url.is_empty()
            } else if encrypted_fmp4 {
                !row.initialization_url.is_empty()
                    && row.same_initialization(prev)
                    && row.discontinuity == prev.discontinuity
            } else {
                !row.initialization_url.is_empty() && row.key_uri.is_none()
            };
            if !crate::media_schedule::is_next_sequence(prev.sequence, row.sequence)
                || !matches!(row.discontinuity.checked_sub(prev.discontinuity), Some(0 | 1))
                || !format_ok {
                // Never skip an epoch, a missing segment or an unsupported boundary.
                self.ended[n] = false;
                self.reloadable[n] = false;
                break;
            }
            let mut next = row.clone();
            let prior = self.rows[n].back().unwrap_or(old);
            // A new period may start its media clock at zero or declare a new
            // wall date. Retain source_programme_time; move only the render axis.
            if prior.discontinuity != next.discontinuity
                || compare_time(next.programme_date_time, prior.programme_date_time)? <= 0
                || prior.source_programme_time != Some(prior.programme_date_time) {
                next.programme_date_time = map_programme(prior.programme_date_time, prior.duration)?;
            }
            self.rows[n].push_back(next);
            prev = row;
        }
        Ok(())
    }

    pub fn exhausted(&self) -> bool {
        !self.blocked && self.ended == [true, true] && self.rows.iter().all(VecDeque::is_empty)
    }

    pub fn pair(&mut self) -> Option<[Option<ScheduledPlaylist>; 2]> {
        if !self.has_pair() { return None; }
        Some([self.rows[0].pop_front(), self.rows[1].pop_front()])
    }

    pub fn has_pair(&self) -> bool {
        !self.blocked && self.rows.iter().all(|rows| !rows.is_empty())
    }

    pub fn has_final_audio(&self, previous: &ScheduledPlaylist) -> bool {
        !self.blocked && self.ended == [true, true] && self.rows[0].is_empty()
            && self.rows[1].len() == 1 && self.rows[1].front().is_some_and(|row| {
                let split_ok = if previous.initialization_url.is_empty() {
                    row.initialization_url.is_empty()
                        && crate::media_schedule::is_next_sequence(previous.sequence, row.sequence)
                } else {
                    adjacent_split(previous, row)
                };
                split_ok && row.discontinuity == previous.discontinuity
                    && row.same_initialization(previous)
                    && previous.programme_time_origin == ProgrammeTimeOrigin::HlsRelative
                    && row.programme_time_origin == ProgrammeTimeOrigin::HlsRelative
            })
    }

    pub fn take_next(&mut self, previous_audio: Option<&ScheduledPlaylist>) -> Option<[Option<ScheduledPlaylist>; 2]> {
        if let Some(pair) = self.pair() { return Some(pair); }
        if previous_audio.is_some_and(|row| self.has_final_audio(row)) {
            return Some([None, self.rows[1].pop_front()]);
        }
        None
    }

    pub fn waiting_for_capacity(&self) -> bool {
        self.capacity_retry == CapacityRetry::Waiting
    }

    pub fn retry_on_clock(&mut self) {
        if self.waiting_for_capacity() { self.capacity_retry = CapacityRetry::Retrying; }
    }

    pub fn defer_continuation(&mut self, rows: [Option<ScheduledPlaylist>; 2]) -> bool {
        if self.capacity_retry != CapacityRetry::Available || rows[1].is_none() {
            return false;
        }
        for (queue, row) in self.rows.iter_mut().zip(rows) {
            if let Some(row) = row { queue.push_front(row); }
        }
        self.capacity_retry = CapacityRetry::Waiting;
        true
    }

    pub fn committed_continuation(&mut self) {
        self.capacity_retry = CapacityRetry::Available;
    }

    pub fn reload(&self, polls: &[schedule::Poll; 2], now: u64) -> Option<Job> {
        if self.blocked || (0..2).any(|n| self.rows[n].is_empty() && !self.reloadable[n] && !self.ended[n]) {
            return None;
        }
        // Keep the leading track queued. Only poll a track with no usable row.
        (0..2).filter(|&n| self.rows[n].is_empty() && self.reloadable[n] && now >= polls[n].due)
            .min_by_key(|&n| polls[n].due)
            .map(|n| if n == 0 { Job::FollowVideo } else { Job::FollowAudio })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_backpressure_restores_the_exact_pair_without_skipping() {
        let rows = crate::source::playlist_rows(
            b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXT-X-PROGRAM-DATE-TIME:2026-01-01T00:00:00Z\n#EXTINF:2,\na.m4s\n#EXTINF:2,\nb.m4s\n",
            "https://test.invalid/track/playlist.m3u8",
        ).unwrap();
        let mut follow = Follow {
            rows: [rows.clone().into(), rows.into()],
            ..Follow::default()
        };
        let original = follow.pair().unwrap();
        assert_eq!(original.each_ref().map(|row| row.as_ref().unwrap().sequence), [7, 7]);
        assert!(follow.defer_continuation(original));
        assert!(follow.waiting_for_capacity());
        assert!(!follow.blocked);
        follow.retry_on_clock();
        let retried = follow.pair().unwrap();
        assert_eq!(retried.each_ref().map(|row| row.as_ref().unwrap().sequence), [7, 7]);
        assert!(!follow.defer_continuation(retried));
        follow.committed_continuation();
        let next = follow.pair().unwrap();
        assert_eq!(next.each_ref().map(|row| row.as_ref().unwrap().sequence), [8, 8]);
        assert!(follow.defer_continuation(next));
    }

    #[test]
    fn split_retry_restores_only_the_outstanding_picture() {
        let rows = crate::source::playlist_rows(
            b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXT-X-PROGRAM-DATE-TIME:2026-01-01T00:00:00Z\n#EXTINF:2,\na.m4s\n#EXTINF:2,\nb.m4s\n",
            "https://test.invalid/track/playlist.m3u8",
        ).unwrap();
        let mut source = Recovery::new(0, 0);
        source.follow = Some(Follow { rows: [rows.into(), VecDeque::new()], ..Follow::default() });
        source.audio_ahead = 2;
        let first = source.split_queue_mut().unwrap()[0].pop_front();
        source.restore_split([first, None]).unwrap();
        assert_eq!(source.retry_after_fact, Some(0));
        let queue = source.split_queue().unwrap();
        assert!(queue[1].is_empty());
        assert_eq!(queue[0].iter().map(|r| r.sequence).collect::<Vec<_>>(), [7, 8]);
        let retry = source.split_queue_mut().unwrap()[0].pop_front();
        assert!(matches!(source.restore_split([retry, None]), Err(CoreError::Budget)));
    }

    #[test]
    fn finite_video_allows_one_adjacent_audio_tail() {
        let playlist = |ending: &str| crate::source::playlist_rows(
            format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:6,\nfirst.m4s\n{ending}")
                .as_bytes(), "https://test.invalid/track/playlist.m3u8",
        ).unwrap();
        let video = playlist("#EXT-X-ENDLIST\n");
        let audio = playlist("#EXTINF:0.576,\nlast.m4s\n#EXT-X-ENDLIST\n");
        let mut follow = Follow::default();
        follow.ingest(0, &video[0], &video).unwrap();
        follow.ingest(1, &audio[0], &audio).unwrap();
        assert!(!follow.exhausted());
        let tail = follow.take_next(Some(&audio[0])).unwrap();
        assert!(tail[0].is_none());
        assert_eq!(tail[1].as_ref().unwrap().sequence, 8);
        assert!(follow.defer_continuation(tail));
        assert!(!follow.exhausted());
        follow.retry_on_clock();
        let tail = follow.take_next(Some(&audio[0])).unwrap();
        follow.committed_continuation();
        assert!(follow.exhausted());

        let mut source = Recovery::new(0, 0);
        source.phase = MediaRecoveryPhase::Running;
        source.next_job = None;
        source.follow = Some(follow);
        source.continuous_rows = tail;
        assert!(source.continuation_ready());
        assert!(source.final_hls_audio());
        assert!(!final_input(&source));
        source.continuous_rows = [None, None];
        assert!(final_input(&source));

        let video_live = playlist("");
        let mut follow = Follow::default();
        follow.ingest(0, &video_live[0], &video_live).unwrap();
        follow.ingest(1, &audio[0], &audio).unwrap();
        assert!(follow.take_next(Some(&audio[0])).is_none());
        assert!(!follow.exhausted());

        let changed = playlist("#EXT-X-MAP:URI=\"other.mp4\"\n#EXTINF:0.576,\nlast.m4s\n#EXT-X-ENDLIST\n");
        follow.ingest(0, &video[0], &video).unwrap();
        follow.ingest(1, &changed[0], &changed).unwrap();
        assert!(follow.take_next(Some(&changed[0])).is_none());
        assert!(!follow.exhausted());
    }
}
