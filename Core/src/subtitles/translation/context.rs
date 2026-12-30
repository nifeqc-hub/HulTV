// Select only the actual predecessor on this timeline. Never fall back to an
// older history entry if an intervening cue was skipped, revised or repeated.
use super::{Frame, Identity, Job, Overlay, Rejection, Slot, Stage, language_code};

pub(super) struct Context {
    previous: String,
    translated: String,
    source_key: Identity,
    fallback: Option<Job>,
    headroom: i64,
}

fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn repeats(previous: &str, output: &str) -> bool {
    let prior = normalized(previous);
    let current = normalized(output);
    let n = prior.chars().count();
    n >= 6
        && (current.contains(&prior) || (current.chars().count() >= 8 && prior.contains(&current)))
}

fn dependent(language: &str, current: &str) -> bool {
    let current = current.trim();
    match language {
        "en" => {
            let word = current
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("");
            matches!(
                word.to_ascii_lowercase().as_str(),
                "it" | "its"
                    | "he"
                    | "she"
                    | "they"
                    | "their"
                    | "this"
                    | "that"
                    | "these"
                    | "those"
                    | "and"
                    | "but"
                    | "so"
                    | "because"
                    | "however"
                    | "then"
                    | "also"
            )
        }
        "ja" => crate::subtitles::text::PUNCT
            .ja_context_prefixes
            .iter()
            .any(|s| current.starts_with(s.as_str())),
        "ko" | "zh" => crate::subtitles::text::PUNCT
            .context_prefixes
            .get(language)
            .is_some_and(|list| list.iter().any(|s| current.starts_with(s.as_str()))),
        "es" | "fr" | "de" | "it" => {
            let lower = current.to_lowercase();
            let first = lower
                .split(|c: char| !c.is_alphabetic() && c != '\'')
                .next()
                .unwrap_or("");
            crate::subtitles::text::PUNCT
                .context_prefixes
                .get(language)
                .is_some_and(|list| {
                    list.iter().any(|p| {
                        if p.contains(' ') {
                            lower.starts_with(p.as_str())
                        } else {
                            first == p.as_str()
                        }
                    })
                })
        }
        _ => false,
    }
}

fn predecessor<'a>(slots: &'a [Slot], key: &Identity) -> Option<(&'a Frame, &'a Frame, u32)> {
    slots.windows(2).find_map(|w| {
        let a = w[0].frame.as_deref()?;
        let b = w[1].frame.as_deref()?;
        (Identity::Cue(b.id, b.revision, b.start_us) == *key
            && !a.isolated
            && !b.isolated
            && a.stage == Stage::Final
            && b.stage == Stage::Final
            && a.language == b.language
            && a.speaker == b.speaker
            && a.text.body != b.text.body
            && a.text.body.len() <= 256
            && w.iter()
                .all(|s| s.latest.revision == s.frame.as_ref().unwrap().revision))
        .then_some((a, b, w[0].latest.pause_ms))
    })
}

impl Overlay {
    pub(super) fn select_context(&mut self, i: usize, slots: &[Slot], now: Option<i64>) {
        let Some(cfg) = &self.config else { return };
        if !cfg.joined_speech
            || self.ahead[i].1.joined.is_some()
            || cfg.target.as_deref().map(language_code).as_deref() != Some("zh")
        {
            return;
        }
        let Some((a, b, pause)) = predecessor(slots, &self.ahead[i].0) else {
            return;
        };
        let gap = b.start_us.saturating_sub(a.end_us);
        let lang = language_code(&b.language);
        let prev = a.text.body.trim();
        let text = b.text.body.trim();
        if !(0..=2_500_000).contains(&gap) || pause >= 800 {
            return;
        }
        let source_key = Identity::Cue(a.id, a.revision, a.start_us);
        // Deterministic source repair does not put a second sentence in the prompt.
        if crate::translation::repairs_source(&lang, text, prev) {
            self.ahead[i].1.context = Some(Context {
                previous: prev.into(),
                translated: String::new(),
                source_key,
                fallback: None,
                headroom: 0,
            });
            return;
        }
        let Some(now) = now else { return };
        let lead = b.start_us.saturating_sub(now);
        let budget = self.join_budget().unwrap_or(1_500_000);
        if !cfg.readonly_speech
            || i == 0
            || i + 1 != self.ahead.len()
            || self.ahead[i - 1].0 != source_key
            || self.ahead[i - 1].1.paired
            || gap > 1_100_000
            || lead < 2 * budget
            || prev.chars().count() > 96
            || prev.chars().count() < 6
            || prev.chars().chain(text.chars()).any(char::is_numeric)
            || !prev
                .ends_with(|c: char| crate::subtitles::text::PUNCT.context_prev_ends.contains(c))
            || prev.ends_with("...")
            || !dependent(&lang, text)
            || !crate::translation::uses_readonly(&lang, text, prev)
        {
            return;
        }
        let Some((_, prior)) = &self.ahead[i - 1].1.staged else {
            return;
        };
        let Some(id) = self.ticket.checked_add(1) else {
            return;
        };
        let Ok(fallback) = Job::new(
            cfg.generation,
            id,
            &b.language,
            cfg.target.as_deref().unwrap(),
            text,
        ) else {
            return;
        };
        self.ticket = id;
        self.ahead[i].1.context = Some(Context {
            previous: prev.into(),
            translated: prior.body.clone(),
            source_key,
            fallback: Some(fallback),
            headroom: lead,
        });
    }

    pub(super) fn check_context(
        &mut self,
        i: usize,
        slots: &[Slot],
        now: Option<i64>,
        elapsed: Option<u32>,
        mut reason: Option<Rejection>,
    ) -> Option<Rejection> {
        let budget = self.join_budget().unwrap_or(1_500_000);
        let (key, work) = &mut self.ahead[i];
        let Some(ctx) = work.context.take() else {
            return reason;
        };
        let current = predecessor(slots, key)
            .is_some_and(|(a, _, _)| Identity::Cue(a.id, a.revision, a.start_us) == ctx.source_key);
        if reason.is_none()
            && (!current
                || work
                    .staged
                    .as_ref()
                    .is_some_and(|(_, t)| repeats(&ctx.translated, &t.body)))
        {
            work.staged = None;
            reason = Some(Rejection::ContextMismatch);
        }
        if reason.is_some()
            && let Some(fallback) = ctx.fallback
            && let Identity::Cue(_, _, onset) = *key
            && now.is_some_and(|t| onset.saturating_sub(t) >= budget)
            && elapsed.is_some_and(|ms| ctx.headroom - i64::from(ms) * 1000 >= budget)
        {
            work.staged = None;
            work.pending = Some(fallback);
            work.context_retry = true;
        }
        reason
    }
}

impl super::Work {
    pub(super) fn context_payload(&self, payload: &mut serde_json::Value) {
        if let Some(ctx) = &self.context {
            payload["context"] = serde_json::json!([ctx.previous]);
            payload["context_mode"] = serde_json::json!(if ctx.fallback.is_some() {
                "readonly"
            } else {
                "repair"
            });
        } else if self.context_retry {
            payload["context_mode"] = serde_json::json!("retry");
        }
    }
}
