//! Delay estimates from a bounded window of completed utterances. The caller
//! owns the playback attempt, clocks and persistence.
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_DELAY_MS: u64 = 10_000;

#[derive(Deserialize)]
#[serde(tag = "policy", rename_all = "camelCase")]
pub(crate) enum Input {
    Calibration {
        samples_ms: Vec<u64>,
        previous_ms: Option<u64>,
    },
    Recovery {
        recognition_ms: Vec<u64>,
        translation_ms: Vec<u64>,
        previous_ms: u64,
        reopened: bool,
    },
    Rolling {
        samples_ms: Vec<u64>,
        previous_ms: u64,
    },
}

fn validate(samples: &[u64], max_ms: u64) -> Result<(), &'static str> {
    if samples.len() > 5 || samples.iter().any(|ms| !(1..=max_ms).contains(ms)) {
        return Err("invalidCaptionDelaySamples");
    }
    Ok(())
}

fn padded(ms: u64) -> u64 {
    ((ms + 350).div_ceil(250) * 250).clamp(1_000, MAX_DELAY_MS)
}

fn slowest(samples: &[u64], fallback: u64) -> u64 {
    if samples.len() >= 4 {
        samples.iter().copied().max().map_or(fallback, padded)
    } else {
        fallback
    }
}

impl Input {
    pub(super) fn estimate(self) -> Result<Value, &'static str> {
        let delay = match self {
            Self::Calibration {
                mut samples_ms,
                previous_ms,
            } => {
                validate(&samples_ms, MAX_DELAY_MS)?;
                let count = samples_ms.len();
                if count >= 4 {
                    samples_ms.sort_unstable();
                    padded(samples_ms[(count * 4).div_ceil(5) - 1])
                } else {
                    previous_ms.unwrap_or(4_000).min(MAX_DELAY_MS)
                }
            }
            Self::Recovery {
                recognition_ms,
                translation_ms,
                previous_ms,
                reopened,
            } => {
                validate(&recognition_ms, MAX_DELAY_MS)?;
                validate(&translation_ms, MAX_DELAY_MS)?;
                let current = previous_ms.min(MAX_DELAY_MS);
                let next_limit = (current + 1_000).min(MAX_DELAY_MS);
                let recognized = slowest(&recognition_ms, current);
                let baseline = current.max(if reopened {
                    recognized.min(next_limit)
                } else {
                    recognized
                });
                let translation_limit = if reopened {
                    next_limit
                } else {
                    (baseline + 750).min(MAX_DELAY_MS)
                };
                baseline.max(slowest(&translation_ms, current).min(translation_limit))
            }
            Self::Rolling {
                mut samples_ms,
                previous_ms,
            } => {
                validate(&samples_ms, u64::MAX)?;
                let previous = previous_ms.clamp(4_000, MAX_DELAY_MS);
                let count = samples_ms.len();
                if count >= 4 {
                    samples_ms.sort_unstable();
                    samples_ms[count - 2].saturating_add(500).clamp(
                        (previous - 1_000).max(4_000),
                        (previous + 1_000).min(MAX_DELAY_MS),
                    )
                } else {
                    previous
                }
            }
        };
        Ok(json!({"caption_delay_ms":delay}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translation::{Command, TextSession};

    fn estimate(mut input: Value) -> Result<Value, &'static str> {
        input["action"] = json!("captionDelay");
        TextSession::default().apply(serde_json::from_value::<Command>(input).unwrap())
    }

    #[test]
    fn calibration_preserves_fallback_and_uses_the_fourth_of_five_samples() {
        let reading = |samples: &[u64], previous| {
            estimate(json!({"policy":"calibration","samples_ms":samples,"previous_ms":previous}))
                .unwrap()["caption_delay_ms"]
                .clone()
        };
        assert_eq!(reading(&[], None), 4_000);
        assert_eq!(reading(&[3_000, 1_000, 2_000], Some(5_000)), 5_000);
        assert_eq!(reading(&[1_000, 2_000, 3_000, 4_000], None), 4_500);
        assert_eq!(reading(&[9_000, 4_000, 2_000, 3_000, 1_000], None), 4_500);
    }

    #[test]
    fn recovery_and_rolling_keep_platform_limits() {
        let recovery =
            |reopened| {
                estimate(json!({
            "policy":"recovery","recognition_ms":[2_000,3_000,4_600,5_000],
            "translation_ms":[4_000,5_000,8_000,9_000],"previous_ms":4_000,"reopened":reopened
        })).unwrap()["caption_delay_ms"].clone()
            };
        assert_eq!(recovery(false), 6_250);
        assert_eq!(recovery(true), 5_000);
        let rolling = |samples: &[u64]| {
            estimate(json!({
                "policy":"rolling","samples_ms":samples,"previous_ms":6_000
            }))
            .unwrap()["caption_delay_ms"]
                .clone()
        };
        assert_eq!(rolling(&[1_000, 2_000, 3_000]), 6_000);
        assert_eq!(rolling(&[1_000, 2_000, 3_000, 20_000]), 5_000);
        assert_eq!(rolling(&[6_000, 7_000, 8_000, 20_000]), 7_000);
        assert!(
            estimate(json!({
                "policy":"rolling","samples_ms":[1,2,3,4,5,6],"previous_ms":6_000
            }))
            .is_err()
        );
    }
}
