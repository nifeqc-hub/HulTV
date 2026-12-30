//! Independent V1 expectations from the already accepted input evidence.
//! This module does not parse media, derive an oracle from production output,
//! construct a host/profile, or claim that the production V1 API exists.


pub struct FilePin {
    pub relative_path: &'static str,
    pub bytes: usize,
    pub sha256: &'static str,
}

pub const UNIT_000_ORACLE: FilePin = FilePin {
    relative_path: "verification.json",
    bytes: 290_821,
    sha256: "97b7cd532ca46960fc812f5b3aad4deeb41fb70cdaf0ebd5f561a8282c31f5b9",
};

pub const UNIT_001_ORACLE: FilePin = FilePin {
    relative_path: "QUALIFICATION.json",
    bytes: 330_920,
    sha256: "d2ca59e16578e91785bf8fd4ad0983aee5949934895c5ce619909b6ca01376ab",
};

pub const INPUTS: [FilePin; 6] = [
    FilePin { relative_path: "video/init-a1.mp4", bytes: 814,
        sha256: "bfad053f84a5f09ebb9826c2e518dfa4a6943095b329a190e7b476f91108b24d" },
    FilePin { relative_path: "audio/init.mp4", bytes: 765,
        sha256: "86d69793ac0100fd9b72bcceec8462b297ee0600d537c8839301e75204f25b11" },
    FilePin { relative_path: "video/segment-a1-000.m4s", bytes: 5_686_237,
        sha256: "f51b69da080361040099327100e24b826bb3c695b13a11d5d33cf0a3e759e9e2" },
    FilePin { relative_path: "audio/segment-000.m4s", bytes: 259_196,
        sha256: "0ad1ceb6b90110fe3bbbed6e725a30186c1d710433a4f05af3b9256a2a002057" },
    FilePin { relative_path: "video/segment-a1-001.m4s", bytes: 5_696_718,
        sha256: "412184b2ac12e14182a5bff716b96bde89e993a2fbfce2d3a27ba9ff39eb434a" },
    FilePin { relative_path: "audio/segment-001.m4s", bytes: 259_193,
        sha256: "9bc4cd022198a4fa630b3212ad07b238aa8624c6a83177ebbc630ea8b367707b" },
];

pub struct TrackExpectation {
    pub name: &'static str,
    pub samples: usize,
    pub scale: u32,
    pub step: i64,
    pub unit_000_start: i64,
    pub unit_000_end_exclusive: i64,
    pub unit_001_start: i64,
    pub unit_001_end_exclusive: i64,
    pub config_sha256: &'static str,
}

// Expected sample i is start + i * step, with DTS == PTS and duration == step.
// Compare every original oracle row as well as these independent integer facts.
pub const TRACKS: [TrackExpectation; 2] = [
    TrackExpectation { name: "video", samples: 400, scale: 12_800, step: 512,
        unit_000_start: 0, unit_000_end_exclusive: 204_800,
        unit_001_start: 204_800, unit_001_end_exclusive: 409_600,
        config_sha256: "51e2a22deb926a42f62ac62602471e6f547e574a5f0027f4012ec1f791c9a146" },
    TrackExpectation { name: "audio", samples: 750, scale: 48_000, step: 1_024,
        unit_000_start: 0, unit_000_end_exclusive: 768_000,
        unit_001_start: 768_000, unit_001_end_exclusive: 1_536_000,
        config_sha256: "b3108813350006ef07740046fab14af9c374938867d16db02fe1a8baa5e72f10" },
];

pub struct SampleExpectation {
    pub track: &'static str,
    pub ordinal: u32,
    pub dts: i64,
    pub duration: i64,
    pub media_offset: u64,
    pub bytes: u64,
    pub sha256: &'static str,
}

// These boundary literals supplement, rather than replace, all 1,150 unit001 rows.
// Offsets are relative to the media resource, not init|media concat coordinates.
pub const UNIT_001_BOUNDARIES: [SampleExpectation; 4] = [
    SampleExpectation { track: "video", ordinal: 0, dts: 204_800, duration: 512,
        media_offset: 3_384, bytes: 29_811,
        sha256: "d76d09c48d237b189445f375936af8a6fe8b542b139e6812d812dc2cbe2b9f0a" },
    SampleExpectation { track: "video", ordinal: 399, dts: 409_088, duration: 512,
        media_offset: 5_683_530, bytes: 13_188,
        sha256: "8dbb76722f836860560cce1f147097896e854347a33a57b238e81a636a437dc9" },
    SampleExpectation { track: "audio", ordinal: 0, dts: 768_000, duration: 1_024,
        media_offset: 3_184, bytes: 291,
        sha256: "8233b02c4b6c43072ad10c957ac758d11933a0bac228c1031cf3ee4948ea68a6" },
    SampleExpectation { track: "audio", ordinal: 749, dts: 1_534_976, duration: 1_024,
        media_offset: 258_851, bytes: 342,
        sha256: "7e5d45ef3e6ac71cca121f97e9e905e98344a984ce7dd287a6121d9e8a2da6fc" },
];

#[derive(Debug, Clone, Copy)]
pub enum PdtExpectation {
    Exact { utc_seconds: i64, fraction: u32, fraction_scale: u32,
        reduced_ticks: i64, reduced_scale: u32 },
    InvalidTime,
    Overflow,
}

pub struct PdtVector {
    pub token: &'static str,
    pub expected: PdtExpectation,
}

// UTC seconds are floored; the fraction is nonnegative even before Unix epoch.
// These are literal calendar/time expectations, never production parser results.
pub const PDT_VECTORS: &[PdtVector] = &[
    PdtVector { token: "1970-01-01T00:00:00Z", expected: PdtExpectation::Exact {
        utc_seconds: 0, fraction: 0, fraction_scale: 1, reduced_ticks: 0, reduced_scale: 1 } },
    PdtVector { token: "1970-01-01T14:00:00+14:00", expected: PdtExpectation::Exact {
        utc_seconds: 0, fraction: 0, fraction_scale: 1, reduced_ticks: 0, reduced_scale: 1 } },
    PdtVector { token: "1969-12-31T10:00:00-14:00", expected: PdtExpectation::Exact {
        utc_seconds: 0, fraction: 0, fraction_scale: 1, reduced_ticks: 0, reduced_scale: 1 } },
    PdtVector { token: "1970-01-01T00:00:00.1Z", expected: PdtExpectation::Exact {
        utc_seconds: 0, fraction: 1, fraction_scale: 10, reduced_ticks: 1, reduced_scale: 10 } },
    PdtVector { token: "1970-01-01T00:00:00.000000001Z", expected: PdtExpectation::Exact {
        utc_seconds: 0, fraction: 1, fraction_scale: 1_000_000_000,
        reduced_ticks: 1, reduced_scale: 1_000_000_000 } },
    PdtVector { token: "1969-12-31T23:59:59.5Z", expected: PdtExpectation::Exact {
        utc_seconds: -1, fraction: 5, fraction_scale: 10, reduced_ticks: -1, reduced_scale: 2 } },
    PdtVector { token: "2000-02-29T00:00:00Z", expected: PdtExpectation::Exact {
        utc_seconds: 951_782_400, fraction: 0, fraction_scale: 1,
        reduced_ticks: 951_782_400, reduced_scale: 1 } },
    PdtVector { token: "0001-01-01T00:00:00Z", expected: PdtExpectation::Exact {
        utc_seconds: -62_135_596_800, fraction: 0, fraction_scale: 1,
        reduced_ticks: -62_135_596_800, reduced_scale: 1 } },
    PdtVector { token: "9999-12-31T23:59:59Z", expected: PdtExpectation::Exact {
        utc_seconds: 253_402_300_799, fraction: 0, fraction_scale: 1,
        reduced_ticks: 253_402_300_799, reduced_scale: 1 } },
    PdtVector { token: "9999-12-31T23:59:59.000000001Z", expected: PdtExpectation::Overflow },
    PdtVector { token: "0000-01-01T00:00:00Z", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1900-02-29T00:00:00Z", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "2000-02-30T00:00:00Z", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01T24:00:00Z", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01T00:00:60Z", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01T00:00:00+14:01", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01T00:00:00+15:00", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01T00:00:00.0000000001Z", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01T00:00:00.Z", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01T00:00:00", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01t00:00:00z", expected: PdtExpectation::InvalidTime },
    PdtVector { token: "1970-01-01T00:00:00Z ", expected: PdtExpectation::InvalidTime },
];

// v1_core.rs consumes G2's actual public parser/command/snapshot interfaces:
// * all oracle rows, declared layouts, truncation/extent/overflow/config rejection;
// * actual media activation versus contract-smoke and unsupported capabilities;
// * unique queued/reserved/accepted credit and budget rejection without publish;
// * Stop and late completion, held lease versus logical/physical return, last Drop;
// * disabled derived construction through the complete real command/caller closure.
// HTTP, platform startup/clock/output and a real native retirement are later gates.
