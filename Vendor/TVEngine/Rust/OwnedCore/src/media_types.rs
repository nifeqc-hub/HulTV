//! V1 core records. No record conveys platform playback or output permission.
use crate::{CoreError, Id128, RationalTime, SampleBinding, ScopeKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MediaKind { Video, Audio }

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MediaCodec { H264, Hevc, Av1, Vp9, Mpeg2, Aac, Mp2, Mp3, Ac3, Eac3, Opus, Flac, Pcm, Dts }

#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaAuthorization {
    pub key: ScopeKey,
    pub reader: Id128,
    pub reader_generation: u64,
    pub profile: Id128,
    pub requires_video: bool,
    pub requires_audio: bool,
    pub pcm_analysis: bool,
    pub translation: bool,
    pub history_store: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FetchKind { Master, VideoPlaylist, AudioPlaylist, Initialization, Media, Key }

#[derive(Debug, Clone, uniffi::Record)]
pub struct FetchRequest {
    pub id: u64,
    pub key: ScopeKey,
    pub kind: FetchKind,
    pub url: String,
    pub range_start: Option<u64>,
    pub range_length: Option<u64>,
    pub maximum_bytes: u64,
    pub deadline_ns: u64,
    pub maximum_redirects: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ContinuousHeaderReject { Budget, LedgerFull }

#[derive(Debug, Clone, uniffi::Enum)]
pub enum MediaBodyDisposition {
    Opened { buffer: u64 },
    DrainWithoutBody { key: ScopeKey, request_id: u64, expected_bytes: u64, reason: ContinuousHeaderReject },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ContinuousHeaderDrain {
    pub key: ScopeKey,
    pub request_id: u64,
    pub reason: ContinuousHeaderReject,
    pub actual_bytes: u64,
    pub completed_ns: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct HttpCompletion {
    pub request_id: u64,
    pub key: ScopeKey,
    pub final_url: String,
    pub status: u32,
    pub content_length: Option<u64>,
    pub content_range: Option<String>,
    pub actual_bytes: u64,
    pub task_returned: bool,
    pub failed: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SelectedPlaylists { pub video: String, pub audio: String }

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgrammeTimeOrigin {
    HlsDeclared = 1,
    HlsExtrapolated = 2,
    HlsRelative = 3,
    DashRelative = 4,
    DirectRelative = 5,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaPlaylist {
    pub url: String,
    pub digest: Vec<u8>,
    pub media_url: String,
    pub initialization_url: String,
    pub sequence: i64,
    pub discontinuity: i64,
    pub programme_date_time: RationalTime,
    pub duration: RationalTime,
    pub range_start: Option<u64>,
    pub range_length: Option<u64>,
    pub end_list: bool,
    pub key_uri: Option<String>,
    pub key_iv: Option<Vec<u8>>,
}

/// Source provenance stays with the row across lookahead, switches and recovery.
#[derive(Debug, Clone)]
pub(crate) struct ScheduledPlaylist {
    pub row: MediaPlaylist,
    pub initialization_range: Option<(u64, u64)>,
    pub source_programme_time: Option<RationalTime>,
    pub programme_time_origin: ProgrammeTimeOrigin,
}
impl ScheduledPlaylist {
    pub(crate) fn same_initialization(&self, other: &Self) -> bool {
        self.initialization_url == other.initialization_url
            && self.initialization_range == other.initialization_range
    }

    pub(crate) fn matches_initialization(&self, url: &str, start: Option<u64>, length: Option<u64>) -> bool {
        self.initialization_url == url && self.initialization_range == start.zip(length)
    }
}
impl std::ops::Deref for ScheduledPlaylist {
    type Target = MediaPlaylist;
    fn deref(&self) -> &Self::Target { &self.row }
}
impl std::ops::DerefMut for ScheduledPlaylist {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.row }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VideoDynamicRange { Sdr, Hdr10, Hlg, DolbyVision }

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VideoColorInfo {
    pub dynamic_range: VideoDynamicRange,
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub full_range: bool,
    pub mastering_display: Option<Vec<u8>>,
    pub content_light_level: Option<Vec<u8>>,
    pub dolby_vision_profile: Option<u8>,
    pub dolby_vision_config: Option<Vec<u8>>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaInitialization {
    pub track_id: u32,
    pub kind: MediaKind,
    pub codec: MediaCodec,
    pub timescale: u32,
    pub digest: Vec<u8>,
    pub configuration_digest: Vec<u8>,
    pub configuration: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub sample_rate: u32,
    pub channels: u32,
    pub nal_length_bytes: u32,
    pub default_duration: u32,
    pub default_size: u32,
    pub default_flags: u32,
    pub color_info: Option<VideoColorInfo>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ParsedSample {
    pub ordinal: u32,
    pub fragment: u32,
    pub run: u32,
    pub offset: u64,
    pub length: u64,
    pub dts: i64,
    pub pts: i64,
    pub duration: i64,
    pub flags: u32,
    pub independent: bool,
    pub digest: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaUnitSummary {
    pub id: u64,
    pub samples: u32,
    pub fragments: u32,
    pub presentation_anchor: RationalTime,
    pub index_anchor: RationalTime,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaPacket {
    pub token: u64,
    pub binding: SampleBinding,
    pub programme_pts: RationalTime,
    pub schedule_revision: u64,
    pub independent: bool,
    pub lease: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NativeMediaTerminal {
    pub key: ScopeKey,
    pub io_tasks: u32,
    pub consumers: u32,
    pub configure_tasks: u32,
    pub decode_in_flight: u32,
    pub output_leases: u32,
    pub ingress_slots: u32,
    pub work_joined: bool,
    pub host_detached: bool,
    pub retirement_succeeded: bool,
}

impl NativeMediaTerminal {
    /// Same production predicate, crate-only so unit vectors need no real scope.
    pub(crate) fn physical_returned(&self) -> bool {
        self.io_tasks == 0 && self.consumers == 0 && self.configure_tasks == 0
            && self.decode_in_flight == 0 && self.output_leases == 0 && self.ingress_slots == 0
            && self.work_joined && self.host_detached && self.retirement_succeeded
    }
}

/// An independent copy for speech recognition. It has no playback lease.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaAudioPreview {
    pub token: u64,
    pub pts: RationalTime,
    pub duration: RationalTime,
    pub configuration_digest: Vec<u8>,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaSnapshot {
    pub key: ScopeKey,
    pub revoked: bool,
    pub queued: u32,
    pub reserved: u32,
    pub accepted: u32,
    pub queued_bytes: u64,
    pub dynamic_metadata_bytes: u64,
    pub parsing: u32,
    pub active_fetches: u32,
    pub logical_done: bool,
    pub physical_returned: bool,
    pub native_terminal: Option<NativeMediaTerminal>,
    pub first_error: Option<CoreError>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaUnitMemberProgress {
    pub unit_id: u64, pub kind: MediaKind, pub source_revision: u64,
    pub track: Id128, pub playlist: Id128, pub resource: Id128, pub msn: i64, pub dsn: i64,
    pub expected_members: u32, pub decoded_members: u32, pub backend_members: u32,
    pub satisfied_members: u32, pub first_missing_ordinal: Option<u32>,
}
#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaMemberSnapshot {
    pub key: ScopeKey, pub binding: Option<MediaRendererBinding>, pub episode: Option<u64>,
    pub source_revision: u64, pub sealed: bool, pub stopped: bool, pub prior_tail_verified: bool,
    pub targets: Vec<MediaUnitMemberProgress>,
    pub all_members_output_complete: bool, pub recovery_logically_complete: bool,
    pub last_output_sequence: Option<u64>,
}

/// Lease and native context returns for one frozen continuation unit.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaUnitMemberReturnV1 {
    pub unit_id: u64, pub kind: MediaKind, pub source_revision: u64,
    pub track: Id128, pub playlist: Id128, pub resource: Id128, pub msn: i64, pub dsn: i64,
    pub expected_members: u32, pub returned_members: u32,
}
/// Stop-frozen continuation identity with returns observed as of the read.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaMemberReturnsV1 {
    pub key: ScopeKey, pub binding: Option<MediaRendererBinding>, pub episode: Option<u64>,
    pub source_revision: u64, pub sealed: bool, pub targets: Vec<MediaUnitMemberReturnV1>,
}

/// An immutable renderer binding for one media scope. It grants no clock write.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaRendererBinding {
    pub key: ScopeKey,
    pub renderer_generation: u64,
    pub programme_axis: Id128,
    pub schedule_revision: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaRenderMapping {
    pub binding: MediaRendererBinding,
    pub origin_programme: RationalTime,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaRenderTiming {
    pub binding: MediaRendererBinding,
    pub token: u64,
    pub pts: RationalTime,
    pub dts: RationalTime,
    pub duration: RationalTime,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MediaOutputFactKind { VideoDecoded, VideoBackendAccepted, AudioBackendAccepted }
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaOutputFact {
    pub binding: MediaRendererBinding,
    pub sequence: u64,
    pub token: u64,
    pub kind: MediaOutputFactKind,
    pub actual_pts: RationalTime,
    pub actual_duration: RationalTime,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaStartupCommand {
    pub binding: MediaRendererBinding,
    pub scope_handle: u64,
    pub command_id: u64,
    pub deadline_ns: u64,
    pub programme_target: RationalTime,
    pub render_target: RationalTime,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaStartupReceipt {
    pub binding: MediaRendererBinding,
    pub command_id: u64,
    pub actuation_sequence: u64,
    pub requested_rate_is_one: bool,
    pub returned_rate_is_one: bool,
    pub actual_target: RationalTime,
    pub native_monotonic_microseconds: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MediaStartupAck { Applied, DuplicateIgnored, LateCleanupOnly }

/// The source scheduler and recovery effects belong to the existing media scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MediaRecoveryPhase {
    Loading, Configuring, Running, HoldIssued, Held, Preparing,
    InstallPending, PublishingHeld, ResumeIssued, Resumed, Stopping, Returned,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MediaEffectKind { Hold, InstallContinuation, Resume }
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MediaRecoveryReject {
    SupplyRestored, StaleFact, MissingSourceAuthority, SelectionOutsideAuthority,
    NoCommonProgrammeCoverage, PlatformNotReady, SourceNotPublished,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaPendingSample {
    pub token: u64, pub pts: RationalTime, pub duration: RationalTime,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaPlatformFact {
    pub binding: MediaRendererBinding, pub sequence: u64,
    pub clock: RationalTime, pub rate_is_zero: bool, pub rate_is_one: bool,
    pub video_pending: Option<MediaPendingSample>, pub audio_pending: Option<MediaPendingSample>,
    pub decode_in_flight: u32, pub video_ready: bool, pub audio_ready: bool,
    pub video_failed: bool, pub audio_failed: bool, pub configuring: bool,
    pub free_video_slots: u32, pub free_audio_slots: u32, pub native_monotonic_ns: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaEffectCommand {
    pub binding: MediaRendererBinding, pub episode: u64, pub command_id: u64,
    pub kind: MediaEffectKind, pub source_revision: u64, pub deadline_ns: u64,
    pub render_target: Option<RationalTime>, pub programme_target: Option<RationalTime>,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MediaEffectReceipt {
    pub command: MediaEffectCommand, pub succeeded: bool, pub actuation_sequence: u64,
    pub actual_clock: RationalTime, pub actual_target: RationalTime,
    pub rate_is_zero: bool, pub rate_is_one: bool, pub native_monotonic_ns: u64,
}
/// Response headers are allocation facts, not a task-returned HTTP completion.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaBodyResponse {
    pub request_id: u64, pub key: ScopeKey, pub final_url: String, pub status: u32,
    pub content_length: Option<u64>, pub content_range: Option<String>,
}
#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaAdvance {
    pub phase: MediaRecoveryPhase, pub fetch: Option<FetchRequest>,
    pub effect: Option<MediaEffectCommand>, pub observe_at_ns: Option<u64>,
    pub initializations: Vec<MediaInitialization>, pub cancel_native: bool,
    pub rejected: Option<MediaRecoveryReject>,
}
#[derive(Debug, Clone, uniffi::Enum)]
pub enum MediaControlEvent {
    Wake, Platform { fact: MediaPlatformFact }, ConfigurationReturned { succeeded: bool },
    Stop { error: Option<CoreError> },
}
#[derive(Debug, Clone, uniffi::Record)]
pub struct MediaRecoverySnapshot {
    pub key: ScopeKey, pub phase: MediaRecoveryPhase, pub source_revision: u64,
    pub episode: Option<u64>, pub born_ns: Option<u64>, pub deadline_ns: u64,
    pub held_clock: Option<RationalTime>, pub programme_target: Option<RationalTime>,
    pub pending_command: Option<MediaEffectCommand>, pub claimed_effects: u32,
    pub installed: bool, pub resumed: bool, pub functional_resume_observed: bool,
    pub candidate_video_outputs: u32, pub candidate_audio_outputs: u32,
    pub first_reject: Option<MediaRecoveryReject>, pub revoked: bool,
    pub last_effect_receipt: Option<MediaEffectReceipt>, pub last_effect_ack: Option<MediaStartupAck>,
    pub last_source_error: Option<CoreError>,
}
