//! The subtitle timeline owns no credentials or network connections. Hosts
//! dispatch jobs outside the playback lock. Provider setup lives in cloud.
mod cloud;
mod counters;
mod delay;
mod service;
mod spoken;
use serde::Deserialize;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub(crate) enum Command {
    CaptionPlan {
        tracks: Vec<String>,
        source: String,
        audio: Option<String>,
        target: Option<String>,
        bilingual: bool,
    },
    Service(service::Service),
    Cloud(cloud::Input),
    CaptionDelay(delay::Input),
    Submit {
        generation: u64,
        source: String,
        target: String,
        text: String,
    },
    Reply(Reply),
    Clear {
        generation: u64,
    },
}

#[derive(Deserialize)]
pub(crate) struct Reply {
    pub generation: u64,
    pub ticket: u64,
    #[serde(default)]
    complete: bool,
    text: Option<String>,
}

#[derive(Default)]
pub(crate) struct TextSession {
    pool: cloud::Pool,
    generation: u64,
    pending: Option<Job>,
}

impl TextSession {
    pub fn apply(&mut self, cmd: Command) -> Result<Value, &'static str> {
        let generation = match cmd {
            Command::CaptionPlan {
                tracks,
                source,
                audio,
                target,
                bilingual,
            } => {
                return Ok(caption_plan(
                    &tracks,
                    &source,
                    audio.as_deref(),
                    target.as_deref(),
                    bilingual,
                ));
            }
            Command::Cloud(input) => return self.pool.run(input),
            Command::Service(service) => return service.run(),
            Command::CaptionDelay(input) => return input.estimate(),
            Command::Reply(reply) => {
                let current = self.pending.as_ref().ok_or("staleTranslation")?;
                if !current.matches(&reply) {
                    return Err("staleTranslation");
                }
                let text = current.validate(reply);
                self.pending = None;
                return Ok(json!({"generation": self.generation, "text": text?}));
            }
            Command::Submit { generation, .. } | Command::Clear { generation } => generation,
        };
        if generation <= self.generation {
            return Err("staleTranslation");
        }
        self.generation = generation;
        self.pending = None;
        if let Command::Submit {
            source,
            target,
            text,
            ..
        } = cmd
        {
            let job = Job::new(generation, 0, &source, &target, &text)?;
            let output = job.payload();
            self.pending = Some(job);
            Ok(output)
        } else {
            Ok(json!({"status":"cleared"}))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Rejection {
    Stale,
    Unavailable,
    Incomplete,
    InvalidText,
    Instruction,
    CopiedSource,
    Numbers,
    Negation,
    Layout,
    JoinExpired,
    JoinPartition,
    ContextMismatch,
}

pub(crate) fn repairs_source(lang: &str, text: &str, previous: &str) -> bool {
    spoken::model_input_after(lang, text, previous) != spoken::model_input(lang, text)
}

pub(crate) fn uses_readonly(lang: &str, text: &str, previous: &str) -> bool {
    cloud::needs_readonly_context(lang, text, previous) && spoken::model_input(lang, text).is_none()
}

pub(crate) struct Job {
    generation: u64,
    pub(crate) ticket: u64,
    source: String,
    target: String,
    text: String,
    context: Vec<String>,
}

fn language(tag: &str) -> &str {
    crate::language_tags::language_base(tag)
}

// Prefer authored text. Never substitute a different original for an explicit language.
// An absent index lets the host fall back to speech if the player exposes PCM.
fn caption_plan(
    tracks: &[String],
    source: &str,
    audio: Option<&str>,
    target: Option<&str>,
    bilingual: bool,
) -> Value {
    let manual = source != "auto";
    let audio = audio.and_then(|tag| service::code(tag).ok());
    let preferred = if manual {
        source
    } else {
        audio.unwrap_or("auto")
    };
    let selected = tracks
        .iter()
        .enumerate()
        .filter_map(|(i, track)| {
            if let Some((a, b)) = track.split_once('+') {
                let target = target?;
                let original = if same_language(a, target) {
                    b
                } else if same_language(b, target) {
                    a
                } else {
                    return None;
                };
                return (bilingual && (preferred == "auto" || same_language(original, preferred)))
                    .then_some((0, i, original));
            }
            let matches = same_language(track, preferred);
            let score = if !bilingual && target.is_some_and(|t| same_language(track, t)) {
                1
            } else if matches {
                2
            } else if manual {
                return None;
            } else if service::code(track).is_ok()
                && !target.is_some_and(|t| same_language(track, t))
            {
                3
            } else if target.is_some_and(|t| same_language(track, t)) {
                4
            } else if target.is_none() {
                5
            } else {
                return None;
            };
            Some((score, i, track.as_str()))
        })
        .min_by_key(|(rank, i, _)| (*rank, *i));
    // A target-language rendition does not establish the language of the audio.
    let language = match selected {
        Some((1, _, _)) | None => preferred,
        Some((_, _, tag)) => service::code(tag).unwrap_or("auto"),
    };
    json!({"caption_index":selected.map(|(_, i, _)| i), "service_text":language})
}

// A regional or ISO-639-2 track for the target language already has
// usable text. Script conversion is a separate display feature.
pub(crate) fn same_language(source: &str, target: &str) -> bool {
    source.eq_ignore_ascii_case(target)
        || service::code(source).is_ok_and(|src| Ok(src) == service::code(target))
}

pub(crate) fn valid_language(tag: &str) -> bool {
    (2..=32).contains(&tag.len())
        && (2..=8).contains(&language(tag).len())
        && language(tag).bytes().all(|b| b.is_ascii_alphabetic())
        && tag.split(['-', '_']).all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

fn valid_text(s: &str) -> bool {
    s.len() <= 4096
        && s.chars().any(char::is_alphanumeric)
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

// Strip only valid ASCII thousand separators (e.g. 57,000 -> 57000,
// 1,234,567 -> 1234567) while leaving lists (1,2,3) and malformed
// groupings (5,7000) intact so genuine numeric errors are still caught.
fn strip_thousand_separators(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b','
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && i + 3 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 3].is_ascii_digit()
            && !(i + 4 < bytes.len() && bytes[i + 4].is_ascii_digit())
        {
            i += 1;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// Conservative checks shared by the independent and caption paths. Never
// attempt to rewrite a provider's score or guess a missing number.
fn numbers(s: &str) -> Vec<String> {
    let normalized: String = s.nfkc().collect();
    let normalized = strip_thousand_separators(&normalized);
    // Ellipses (including Chinese "……" which NFKC expands to "......") are
    // punctuation separators, not decimal points gluing adjacent numbers.
    let mut separated = String::with_capacity(normalized.len());
    let mut dots = 0usize;
    for ch in normalized.chars() {
        if ch == '.' {
            dots += 1;
        } else {
            if dots == 1 {
                separated.push('.');
            } else if dots > 1 {
                separated.push(' ');
            }
            dots = 0;
            separated.push(ch);
        }
    }
    if dots == 1 {
        separated.push('.');
    }
    separated
        .split(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ':' | '%' | '-'))
        .filter(|n| n.bytes().any(|b| b.is_ascii_digit()))
        .map(|n| n.trim_matches(['.', ':']).to_owned())
        .collect()
}

fn strip_euro_thousand_dots(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'.'
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && i + 3 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 3].is_ascii_digit()
            && !(i + 4 < bytes.len() && bytes[i + 4].is_ascii_digit())
        {
            i += 1;
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn zh_scaled_numbers_match(src: &[String], dst: &[String], output: &str, euro_dots: bool) -> bool {
    if src.len() != dst.len() || src.is_empty() {
        return false;
    }
    let output_nfkc: String = output.nfkc().collect();
    src.iter().zip(dst.iter()).all(|(s, d)| {
        if s == d {
            return true;
        }
        let normalized_s = if euro_dots {
            strip_euro_thousand_dots(s)
        } else {
            s.clone()
        };
        if normalized_s == *d {
            return true;
        }
        let (Ok(sv), Ok(dv)) = (normalized_s.parse::<u64>(), d.parse::<u64>()) else {
            return false;
        };
        if dv == 0 {
            return false;
        }
        let follows_unit = |units: &[char]| {
            output_nfkc.match_indices(d.as_str()).any(|(pos, m)| {
                output_nfkc[pos + m.len()..]
                    .trim_start()
                    .starts_with(|c: char| units.contains(&c))
            })
        };
        (sv == dv.saturating_mul(10_000) && follows_unit(&['\u{4e07}', '\u{842c}']))
            || (sv == dv.saturating_mul(100_000_000) && follows_unit(&['\u{4ebf}', '\u{5104}']))
    })
}

fn normalize_euro_numbers(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        // European thousands separator: "1.500" or "1.234.567"
        if bytes[i] == b'.'
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && i + 3 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 3].is_ascii_digit()
            && !(i + 4 < bytes.len() && bytes[i + 4].is_ascii_digit())
        {
            i += 1;
            continue;
        }
        // European decimal comma: "3,5" or "12,75%" (not a 3-digit thousands group)
        if bytes[i] == b','
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && i + 1 < bytes.len()
            && bytes[i + 1].is_ascii_digit()
        {
            let three_after = i + 3 < bytes.len()
                && bytes[i + 1].is_ascii_digit()
                && bytes[i + 2].is_ascii_digit()
                && bytes[i + 3].is_ascii_digit()
                && !(i + 4 < bytes.len() && bytes[i + 4].is_ascii_digit());
            if !three_after {
                out.push('.');
                i += 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn numbers_for(s: &str, lang: &str) -> Vec<String> {
    if matches!(
        language(lang).to_ascii_lowercase().as_str(),
        "es" | "fr" | "de" | "it"
    ) {
        let normalized: String = s.nfkc().collect();
        numbers(&normalize_euro_numbers(&normalized))
    } else {
        numbers(s)
    }
}

fn same_numbers(job: &Job, output: &str) -> bool {
    let source_numbers = numbers_for(&job.text, &job.source);
    let output_numbers = numbers_for(output, &job.target);
    if language(&job.source) == "en"
        && language(&job.target) == "zh"
        && let Some(equal) =
            counters::dollar_millions(&job.text, output, &source_numbers, &output_numbers)
    {
        return equal;
    }
    if language(&job.source) == "ja"
        && language(&job.target) == "zh"
        && let Some(equal) =
            counters::lane_count(&job.text, output, &source_numbers, &output_numbers)
    {
        return equal;
    }
    if language(&job.source) == "ja"
        && language(&job.target) == "zh"
        && let Some(equal) = counters::age_and_people(&job.text, output, &source_numbers)
    {
        return equal;
    }
    if source_numbers == output_numbers {
        return true;
    }
    if language(&job.target) == "zh"
        && zh_scaled_numbers_match(
            &source_numbers,
            &output_numbers,
            output,
            matches!(language(&job.source), "es" | "de" | "it" | "fr"),
        )
    {
        return true;
    }
    // Spoken speech often repeats the same number in a stutter or repair
    // ("7 a.m. Havana time, 7 a.m") which translations naturally deduplicate.
    if !output_numbers.is_empty() && source_numbers.len() > output_numbers.len() {
        let mut deduped = source_numbers.clone();
        deduped.dedup();
        if deduped == output_numbers {
            return true;
        }
    }
    if language(&job.source) == "en"
        && language(&job.target) == "zh"
        && (counters::calendar(&job.text, output)
            || counters::en_hyphenated_age(&job.text, output, &source_numbers, &output_numbers)
            || counters::en_scale_millions(&job.text, output, &source_numbers, &output_numbers)
            || counters::en_word_quantities(&job.text, output, &source_numbers, &output_numbers)
            || (output_numbers.is_empty()
                && counters::en_han_numbers(&job.text, output, &source_numbers)))
    {
        return true;
    }
    if language(&job.source) == "ja"
        && language(&job.target) == "zh"
        && (counters::same_headcount(&job.text, output)
            || (output_numbers.is_empty()
                && counters::equivalent(&job.text, output, &source_numbers)))
    {
        return true;
    }
    if counters::semantic_numbers_equivalent(
        language(&job.source),
        language(&job.target),
        &job.text,
        output,
        &source_numbers,
        &output_numbers,
    ) {
        return true;
    }
    // Book counts additionally require the noun, not just the classifier.
    let [number] = source_numbers.as_slice() else {
        return false;
    };
    if language(&job.source) != "ja"
        || language(&job.target) != "zh"
        || !output_numbers.is_empty()
        || number.len() != 1
    {
        return false;
    }
    let value = (number.as_bytes()[0] - b'0') as usize;
    let digits = [
        '\u{96f6}', '\u{4e00}', '\u{4e8c}', '\u{4e09}', '\u{56db}', '\u{4e94}', '\u{516d}',
        '\u{4e03}', '\u{516b}', '\u{4e5d}',
    ];
    let source: String = job.text.nfkc().collect();
    let counter = format!("{number}\u{518a}");
    if value == 0
        || !source.match_indices(&counter).any(|(offset, count)| {
            !source[..offset].trim_end().ends_with('\u{7b2c}')
                && !source[offset + count.len()..].starts_with(['\u{76ee}', '\u{534a}'])
        })
    {
        return false;
    }
    let mut counts = output.match_indices(['\u{672c}']).filter_map(|(offset, unit)| {
        let noun = &output[offset + unit.len()..];
        if !noun.starts_with(['\u{4e66}', '\u{66f8}']) {
            return None;
        }
        let mut preceding = output[..offset].chars().rev();
        let digit = preceding.next()?;
        let matches = digit == digits[value] || value == 2 && matches!(digit, '\u{4e24}' | '\u{5169}');
        let compound = preceding.find(|ch| !ch.is_whitespace()).is_some_and(|prior| {
            digits.contains(&prior) || "\u{7b2c}\u{5341}\u{767e}\u{5343}\u{4e07}\u{842c}\u{4ebf}\u{5104}\u{4e24}\u{5169}\u{8d1f}\u{8ca0}".contains(prior)
        });
        Some(matches && !compound)
    });
    counts.next() == Some(true) && counts.next().is_none()
}

#[derive(Deserialize)]
struct EuroNegation {
    words: Vec<String>,
    ambiguous: Vec<String>,
    #[serde(default)]
    restrictive_starts: Vec<String>,
    #[serde(default)]
    restrictive_ends: Vec<String>,
    #[serde(default)]
    restrictive_blockers: Vec<String>,
}

#[derive(Deserialize)]
struct ValidationPhrases {
    chinese_output_directives: Vec<String>,
    context_instruction_prefixes: Vec<String>,
    chinese_translation_words: Vec<String>,
    chinese_instruction_objects: Vec<String>,
    chinese_destination_markers: Vec<String>,
    english_output_directives: Vec<String>,
    english_instruction_openers: Vec<String>,
    translation_dialogue_markers: Vec<String>,
    chinese_negative_replies: Vec<String>,
    chinese_negative_phrases: Vec<String>,
    chinese_non_negative_phrases: Vec<String>,
    chinese_ambiguous_negation: Vec<String>,
    ja_negative_phrases: Vec<String>,
    ja_non_negative_phrases: Vec<String>,
    ja_ambiguous_negation: Vec<String>,
    ko_negative_phrases: Vec<String>,
    ko_non_negative_phrases: Vec<String>,
    euro_negation: std::collections::HashMap<String, EuroNegation>,
}

static VALIDATION_PHRASES: std::sync::LazyLock<ValidationPhrases> =
    std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("translation/validation-phrases.json"))
            .expect("embedded translation validation phrases")
    });

fn contains_any(text: &str, phrases: &[String]) -> bool {
    phrases.iter().any(|phrase| text.contains(phrase.as_str()))
}

fn leaked_translation_instruction(source: &str, output: &str) -> bool {
    let phrases = &*VALIDATION_PHRASES;
    let output: String = output.nfkc().flat_map(char::to_lowercase).collect();
    let output = output.split_whitespace().collect::<Vec<_>>().join(" ");
    let chinese = contains_any(&output, &phrases.chinese_output_directives)
        || (contains_any(&output, &phrases.chinese_translation_words)
            && contains_any(&output, &phrases.chinese_instruction_objects)
            && contains_any(&output, &phrases.chinese_destination_markers));
    let english = contains_any(&output, &phrases.english_output_directives)
        || (contains_any(&output, &phrases.english_instruction_openers)
            && output.contains(" into "));
    let context = contains_any(&output, &phrases.context_instruction_prefixes);
    if !chinese && !english && !context {
        return false;
    }
    // Dialogue can itself ask for a translation. Keep that dialogue eligible.
    let source: String = source.nfkc().flat_map(char::to_lowercase).collect();
    !contains_any(&source, &phrases.translation_dialogue_markers)
}

fn untranslated_source_text(job: &Job, text: &str) -> bool {
    match (service::code(&job.source), service::code(&job.target)) {
        (Ok("ja"), Ok("zh")) => {
            let source: Vec<_> = job.text.nfkc().filter(|c| c.is_alphanumeric()).collect();
            let output: Vec<_> = text.nfkc().filter(|c| c.is_alphanumeric()).collect();
            let kana = |c: char| matches!(c, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}');
            if source == output && output.iter().copied().any(kana) {
                return true;
            }
            // Shared Han characters and katakana names alone do not identify a copied clause.
            output.windows(5).any(|part| {
                part.iter()
                    .filter(|&&c| matches!(c, '\u{3041}'..='\u{3096}'))
                    .count()
                    >= 2
                    && source.windows(5).any(|original| original == part)
            })
        }
        (Ok("en" | "es" | "it" | "fr" | "de"), Ok("zh" | "ja" | "ko")) => {
            let source: String = job.text.nfkc().flat_map(char::to_lowercase).collect();
            let output: String = text.nfkc().flat_map(char::to_lowercase).collect();
            let word_boundary = |c: char| !c.is_alphabetic();
            let source: Vec<_> = source
                .split(word_boundary)
                .filter(|word| !word.is_empty())
                .collect();
            let output: Vec<_> = output
                .split(word_boundary)
                .filter(|word| !word.is_empty())
                .collect();
            // Require a run of words to avoid treating a retained name as untranslated dialogue.
            output.windows(5).any(|part| {
                part.iter().all(|word| {
                    word.chars()
                        .all(|c| c.is_ascii_alphabetic() || matches!(c, '\u{00c0}'..='\u{024f}'))
                }) && source.windows(5).any(|original| original == part)
            })
        }
        _ => false,
    }
}

fn negated(s: &str, lang: &str) -> Option<bool> {
    match language(lang).to_ascii_lowercase().as_str() {
        "zh" => {
            let phrases = &*VALIDATION_PHRASES;
            let phrase = s
                .trim()
                .trim_end_matches(['\u{3002}', '\u{ff01}', '\u{ff1f}', '.', '!', '?'])
                .trim_end();
            if phrases
                .chinese_negative_replies
                .iter()
                .any(|reply| reply.as_str() == phrase)
            {
                return Some(true);
            }
            // Strip double-negation idioms (e.g. "不得不") and A-not-A polar
            // questions (e.g. "是不是", "有没有") before checking negative
            // phrases, while keeping any real negation elsewhere in the sentence.
            let mut cleaned = s.to_owned();
            let mut has_non_negative = false;
            for idiom in &phrases.chinese_non_negative_phrases {
                if cleaned.contains(idiom.as_str()) {
                    has_non_negative = true;
                    cleaned = cleaned.replace(idiom.as_str(), " ");
                }
            }
            if contains_any(&cleaned, &phrases.chinese_negative_phrases) {
                Some(true)
            } else if has_non_negative
                || contains_any(&cleaned, &phrases.chinese_ambiguous_negation)
            {
                // Double-negation idioms, polar questions, or lone characters
                // have context-dependent polarity and must not reject a subtitle.
                None
            } else {
                Some(false)
            }
        }
        "en" => {
            let normalized = s.to_ascii_lowercase().replace('\u{2019}', "'");
            let tokens: Vec<&str> = normalized
                .split(|c: char| !c.is_ascii_alphabetic() && c != '\'')
                .filter(|w| !w.is_empty())
                .collect();
            let is_tag_question_at = |idx: usize| -> bool {
                tokens.get(idx).is_some_and(|w| w.ends_with("n't"))
                    && tokens.get(idx + 1).is_some_and(|next| {
                        matches!(
                            *next,
                            "you" | "it" | "he" | "she" | "we" | "they" | "there" | "i"
                        )
                    })
                    && normalized.contains('?')
            };
            let mut has_ambiguous = false;
            let mut explicit = false;
            for (i, &w) in tokens.iter().enumerate() {
                if w == "not" && i >= 2 && tokens[i - 2] == "whether" && tokens[i - 1] == "or" {
                    has_ambiguous = true;
                    continue;
                }
                if matches!(
                    w,
                    "no" | "not"
                        | "never"
                        | "without"
                        | "neither"
                        | "nor"
                        | "none"
                        | "nothing"
                        | "nobody"
                        | "nowhere"
                        | "cannot"
                ) {
                    explicit = true;
                    break;
                }
                if w.ends_with("n't") {
                    if is_tag_question_at(i) {
                        has_ambiguous = true;
                    } else {
                        explicit = true;
                        break;
                    }
                }
            }
            if explicit {
                return Some(true);
            }
            if has_ambiguous {
                return None;
            }
            // Comparative/alternative and implicit-negative phrases
            // ("rather than", "instead of", "stop short", "very little",
            // "far from", "other than", "anything but", "free of", "out of")
            // commonly translate with explicit Chinese negation.
            if tokens.windows(2).any(|pair| {
                matches!(
                    pair,
                    ["rather", "than"]
                        | ["instead", "of"]
                        | ["stop" | "stops" | "stopped" | "stopping", "short"]
                        | ["very" | "too", "little" | "few"]
                        | ["far", "from"]
                        | ["other", "than"]
                        | ["anything", "but"]
                        | ["free", "of" | "from"]
                        | ["short", "of"]
                        | ["out", "of"]
                )
            }) {
                return None;
            }
            // Implicitly negative English affixes and semantic negatives
            // (e.g. "uncontested", "inability", "unless", "withheld", "few", "little")
            // frequently translate with explicit Chinese negation.
            if tokens.iter().any(|&w| {
                (w.len() >= 5
                    && w.starts_with("un")
                    && !matches!(
                        w,
                        "under"
                            | "union"
                            | "units"
                            | "unite"
                            | "united"
                            | "unity"
                            | "until"
                            | "uncle"
                            | "unique"
                            | "universal"
                            | "universe"
                            | "understand"
                            | "understanding"
                            | "university"
                            | "underway"
                            | "undergo"
                            | "undertake"
                    ))
                    || (w.len() >= 6 && w.ends_with("less") && w != "bless")
                    || matches!(
                        w,
                        "unless"
                            | "few"
                            | "little"
                            | "except"
                            | "unable"
                            | "inability"
                            | "incapable"
                            | "insufficient"
                            | "invalid"
                            | "inadequate"
                            | "incorrect"
                            | "inactive"
                            | "irrelevant"
                            | "improbable"
                            | "impractical"
                            | "impossible"
                            | "illegal"
                            | "incomplete"
                            | "invisible"
                            | "nonexistent"
                            | "withhold"
                            | "withheld"
                            | "withholding"
                            | "lack"
                            | "lacks"
                            | "lacked"
                            | "lacking"
                            | "fail"
                            | "fails"
                            | "failed"
                            | "failing"
                            | "refuse"
                            | "refuses"
                            | "refused"
                            | "refusing"
                            | "deny"
                            | "denies"
                            | "denied"
                            | "denying"
                            | "prevent"
                            | "prevents"
                            | "prevented"
                            | "preventing"
                            | "avoid"
                            | "avoids"
                            | "avoided"
                            | "avoiding"
                            | "miss"
                            | "misses"
                            | "missed"
                            | "missing"
                            | "doubt"
                            | "doubts"
                            | "doubted"
                            | "doubtful"
                            | "skip"
                            | "skips"
                            | "skipped"
                            | "quit"
                            | "ceased"
                            | "disagree"
                            | "dislike"
                            | "disappear"
                            | "disable"
                            | "disconnect"
                            | "distrust"
                            | "hardly"
                            | "barely"
                            | "scarcely"
                            | "seldom"
                            | "rarely"
                    )
            }) {
                return None;
            }
            // "Too tired to drive" can express inability without a negative
            // word. Keep explicit negations above authoritative. Do not
            // match unrelated uses of "too" across punctuation.
            let mut words = normalized.split_ascii_whitespace();
            while let Some(word) = words.next() {
                if word != "too" {
                    continue;
                }
                let mut following = words.clone();
                if !matches!(
                    following.next(),
                    Some(
                        "afraid"
                            | "scared"
                            | "frightened"
                            | "weak"
                            | "tired"
                            | "young"
                            | "old"
                            | "late"
                            | "far"
                            | "busy"
                            | "small"
                            | "large"
                            | "expensive"
                            | "dangerous"
                            | "sick"
                    )
                ) {
                    continue;
                }
                let mut next = following.next();
                if next == Some("even") {
                    next = following.next();
                }
                if next == Some("to") && following.next().is_some() {
                    return None;
                }
            }
            Some(false)
        }
        "ja" => {
            let phrases = &*VALIDATION_PHRASES;
            if contains_any(s, &phrases.ja_non_negative_phrases) {
                return None;
            }
            if contains_any(s, &phrases.ja_negative_phrases) {
                Some(true)
            } else if contains_any(s, &phrases.ja_ambiguous_negation) {
                None
            } else {
                Some(false)
            }
        }
        "ko" => {
            let phrases = &*VALIDATION_PHRASES;
            if contains_any(s, &phrases.ko_non_negative_phrases) {
                return None;
            }
            if contains_any(s, &phrases.ko_negative_phrases) {
                Some(true)
            } else {
                Some(false)
            }
        }
        code @ ("es" | "fr" | "de" | "it") => {
            let Some(rules) = VALIDATION_PHRASES.euro_negation.get(code) else {
                return None;
            };
            let lower = s.to_lowercase().replace('\u{2019}', "'");
            if rules.ambiguous.iter().any(|p| lower.contains(p.as_str())) {
                return None;
            }
            let euro_tokens: Vec<&str> = lower
                .split(|c: char| !c.is_alphabetic() && c != '\'')
                .filter(|w| !w.is_empty())
                .collect();
            // Restrictive split negation (e.g. French "ne ... que") wraps a verb
            // and expresses an affirmative meaning unless a strong negator appears.
            if !rules.restrictive_starts.is_empty() && !rules.restrictive_ends.is_empty() {
                let matches_marker = |token: &str, markers: &[String]| {
                    markers.iter().any(|m| {
                        if m.ends_with('\'') {
                            token.starts_with(m.as_str())
                        } else {
                            token == m
                        }
                    })
                };
                let start_pos = euro_tokens
                    .iter()
                    .position(|w| matches_marker(w, &rules.restrictive_starts));
                let has_end = start_pos.is_some_and(|i| {
                    euro_tokens[i + 1..]
                        .iter()
                        .any(|w| matches_marker(w, &rules.restrictive_ends))
                });
                let has_blocker = euro_tokens
                    .iter()
                    .any(|w| rules.restrictive_blockers.iter().any(|b| b == w));
                if has_end && !has_blocker {
                    return None;
                }
            }
            let explicit = euro_tokens.iter().any(|&w| {
                let stem = w.strip_prefix("n'").unwrap_or(w);
                rules.words.iter().any(|neg| neg == w || neg == stem)
            });
            Some(explicit)
        }
        _ => None,
    }
}

impl Job {
    pub fn new(
        generation: u64,
        ticket: u64,
        source: &str,
        target: &str,
        text: &str,
    ) -> Result<Self, &'static str> {
        if !valid_text(text)
            || !valid_language(source)
            || !valid_language(target)
            || source.eq_ignore_ascii_case(target)
        {
            return Err("invalidTranslation");
        }
        Ok(Self {
            generation,
            ticket,
            source: source.into(),
            target: target.into(),
            text: text.into(),
            context: Vec::new(),
        })
    }

    pub fn with_context(mut self, context: Vec<String>) -> Self {
        self.context = context
            .into_iter()
            .filter(|s| valid_text(s) && s.len() <= 256)
            .rev()
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        self
    }

    pub fn payload(&self) -> Value {
        let mut out = json!({"generation":self.generation,"ticket":self.ticket,
               "source":self.source,"target":self.target,"text":self.text});
        if !self.context.is_empty() {
            out["context"] = json!(self.context);
        }
        out
    }

    pub fn matches(&self, reply: &Reply) -> bool {
        (self.generation, self.ticket) == (reply.generation, reply.ticket)
    }

    pub fn validate(&self, reply: Reply) -> Result<String, &'static str> {
        self.validate_detail(reply).map_err(|reason| match reason {
            Rejection::Stale => "staleTranslation",
            Rejection::Unavailable => "translationUnavailable",
            _ => "invalidTranslation",
        })
    }

    pub(crate) fn validate_detail(&self, reply: Reply) -> Result<String, Rejection> {
        let (text, warning) = self.validate_for_display(reply)?;
        if let Some(reason) = warning {
            return Err(reason);
        }
        Ok(text)
    }

    pub(crate) fn validate_for_display(
        &self,
        reply: Reply,
    ) -> Result<(String, Option<Rejection>), Rejection> {
        if !self.matches(&reply) {
            return Err(Rejection::Stale);
        }
        let text = reply.text.ok_or(Rejection::Unavailable)?;
        if !reply.complete {
            return Err(Rejection::Incomplete);
        }
        if !valid_text(&text) {
            return Err(Rejection::InvalidText);
        }
        if leaked_translation_instruction(&self.text, &text) {
            return Err(Rejection::Instruction);
        }
        if untranslated_source_text(self, &text) {
            return Err(Rejection::CopiedSource);
        }
        let warning = if !same_numbers(self, &text) {
            Some(Rejection::Numbers)
        } else {
            negated(&self.text, &self.source)
                .zip(negated(&text, &self.target))
                .is_some_and(|(a, b)| a != b)
                .then_some(Rejection::Negation)
        };
        Ok((text.trim().to_owned(), warning))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Core, runtime::Runtime};

    #[test]
    fn equivalent_book_count_preserves_unit_and_cardinality() {
        let job = Job::new(1, 1, "ja", "zh-Hans", "2\u{518a}\u{5b50}").unwrap();
        assert!(same_numbers(&job, "\u{4e24}\u{672c}\u{4e66}"));
        assert!(same_numbers(&job, "\u{5169}\u{672c}\u{66f8}"));
        for invalid in [
            "\u{4e09}\u{672c}\u{4e66}",
            "\u{4e24}\u{4e2a}\u{4eba}",
            "\u{7b2c}\u{4e8c}\u{672c}\u{4e66}",
            "\u{5341}\u{4e8c}\u{672c}\u{4e66}",
            "\u{4e24}\u{672c}\u{4e66}\u{548c}\u{4e00}\u{672c}\u{4e66}",
        ] {
            assert!(!same_numbers(&job, invalid));
        }
        for source in [
            "\u{7b2c}2\u{518a}",
            "2\u{518a}\u{76ee}",
            "-2\u{518a}",
            "2\u{56de}\u{6226}",
        ] {
            let job = Job::new(1, 1, "ja", "zh-Hans", source).unwrap();
            assert!(!same_numbers(&job, "\u{4e24}\u{672c}\u{4e66}"));
        }
    }

    #[test]
    fn japanese_tsu_and_tsume_counters_accept_idiomatic_chinese_and_reject_mismatches() {
        let generic = Job::new(
            1,
            1,
            "ja",
            "zh-Hans",
            "\u{8010}\u{6c34}\u{6027}\u{661f}2\u{3064}\u{3042}\u{308b}\u{3044}\u{306f}\u{30b9}\u{30dd}\u{30fc}\u{30c4}\u{30ec}\u{30b8}\u{30e3}\u{30fc}\u{5411}\u{3051}\u{306a}\u{3069}\u{3002}",
        )
        .unwrap();
        assert!(same_numbers(
            &generic,
            "\u{5177}\u{6709}\u{4e24}\u{79cd}\u{9632}\u{6c34}\u{6027}\u{80fd}\u{ff0c}\u{9002}\u{5408}\u{7528}\u{4e8e}\u{4f53}\u{80b2}\u{4f11}\u{95f2}\u{6d3b}\u{52a8}\u{7b49}\u{9886}\u{57df}\u{3002}"
        ));
        assert!(!same_numbers(
            &generic,
            "\u{5177}\u{6709}\u{4e09}\u{79cd}\u{9632}\u{6c34}\u{6027}\u{80fd}\u{ff0c}\u{9002}\u{5408}\u{7528}\u{4e8e}\u{4f53}\u{80b2}\u{4f11}\u{95f2}\u{6d3b}\u{52a8}\u{7b49}\u{9886}\u{57df}\u{3002}"
        ));

        let ordinal = Job::new(
            1,
            2,
            "ja",
            "zh-Hans",
            "\u{3055}\u{3042}\u{7d9a}\u{3044}\u{3066}3\u{3064}\u{76ee}\u{306e}\u{7591}\u{554f}\u{3053}\u{3061}\u{3089}\u{3002}",
        )
        .unwrap();
        assert!(same_numbers(
            &ordinal,
            "\u{63a5}\u{4e0b}\u{6765}\u{662f}\u{7b2c}\u{4e09}\u{4e2a}\u{95ee}\u{9898}\u{3002}"
        ));
        assert!(!same_numbers(
            &ordinal,
            "\u{63a5}\u{4e0b}\u{6765}\u{662f}\u{7b2c}\u{4e8c}\u{4e2a}\u{95ee}\u{9898}\u{3002}"
        ));
    }

    #[test]
    fn implicit_inability_does_not_cancel_explicit_negation() {
        let accepts = |source: &str, output: &str| {
            Job::new(1, 2, "en", "zh-Hans", source)
                .unwrap()
                .validate(Reply {
                    generation: 1,
                    ticket: 2,
                    complete: true,
                    text: Some(output.to_string()),
                })
                .is_ok()
        };
        assert!(accepts(
            "Too afraid even to call.",
            "连打电话的勇气都没有。"
        ));
        assert!(accepts(
            "She was too tired to walk.",
            "她太累了，无法走路。"
        ));
        assert!(!accepts(
            "He never said he was too tired to walk.",
            "他说他很累。"
        ));
        assert!(!accepts("He was afraid.", "他没有害怕。"));
        assert!(!accepts("He came too. Late to dinner.", "他没有来吃饭。"));
        assert!(!accepts("We didn't leave.", "我们离开了。"));
    }

    #[test]
    fn chinese_double_negation_and_polar_questions_do_not_trigger_false_negation() {
        let accepts = |source: &str, output: &str| {
            Job::new(1, 2, "en", "zh-Hans", source)
                .unwrap()
                .validate(Reply {
                    generation: 1,
                    ticket: 2,
                    complete: true,
                    text: Some(output.to_string()),
                })
                .is_ok()
        };
        // Double-negation affirmative idioms and A-not-A polar questions must pass.
        assert!(accepts(
            "Because there was something I could do and I had to play patty cake with this guy for six months",
            "因为有些事我可以做但我不得不和这家伙玩了六个月的馅饼蛋糕"
        ));
        assert!(accepts("Can you help me?", "你能不能帮帮我？"));
        assert!(accepts("Is this true?", "这是不是真的？"));
        assert!(accepts("Do you have time?", "你有没有时间？"));
        assert!(accepts("I can't bear to leave.", "我舍不得离开。"));
        // Real negation elsewhere in the same sentence must still be caught.
        assert!(!accepts("He had to leave.", "他不得不离开，但没有回头。"));
        assert!(!accepts("The train arrives.", "火车没有到站。"));
        // Thousand separators normalize cleanly without masking malformed groupings.
        assert!(accepts(
            "3500 violations were recorded.",
            "共记录了 3,500 起违规事件。"
        ));
        assert!(accepts("About 57,000 passengers.", "大约57000名乘客。"));
        assert!(!accepts("About 57,000 passengers.", "大约5,7000名乘客。"));
    }

    #[test]
    fn caption_selection_respects_source_and_authored_translations() {
        let tracks = ["zh-Hans", "eng", "zh-Hans+eng"].map(String::from);
        let pair = caption_plan(&tracks, "auto", Some("en-US"), Some("zh-Hans"), true);
        assert_eq!(pair["caption_index"], 2);
        assert_eq!(pair["service_text"], "en");
        let direct = caption_plan(&tracks, "auto", Some("jpn"), Some("zh-Hans"), false);
        assert_eq!(direct["caption_index"], 0);
        assert_eq!(direct["service_text"], "ja");
        let manual = caption_plan(&tracks, "ja", Some("en"), Some("zh-Hans"), true);
        assert!(manual["caption_index"].is_null());
        assert_eq!(manual["service_text"], "ja");
        assert_eq!(
            caption_plan(&tracks, "auto", Some("eng"), None, false)["caption_index"],
            1
        );
        assert_eq!(
            caption_plan(&[], "auto", None, None, false)["service_text"],
            "auto"
        );
    }

    #[test]
    fn independent_text_rejects_stale_and_unsafe_output_without_playback() {
        let runtime = Runtime::new(Core::open(":memory:").unwrap());
        let call = |input: Value| {
            runtime.request(
                serde_json::from_value(json!({"kind":"translation","input":input})).unwrap(),
            )
        };
        let source = validation_fixtures().independent_source;
        let start = |g| json!({"action":"submit","generation":g,"source":"zh-Hans","target":"en","text":source});
        let reply = |g, text: &str| json!({"action":"reply","generation":g,"ticket":0,"complete":true,"text":text});
        assert_eq!(call(start(1)).unwrap()["text"], source);
        call(start(2)).unwrap();
        assert_eq!(call(reply(1, "5 minutes left.")), Err("staleTranslation"));
        assert_eq!(
            call(reply(2, "5 minutes left.")).unwrap()["text"],
            "5 minutes left."
        );
        assert_eq!(call(reply(2, "5 minutes left.")), Err("staleTranslation"));
        for (i, bad) in [
            "6 minutes left.",
            "No more than 5 minutes.",
            "...",
            &"5".repeat(4097),
        ]
        .iter()
        .enumerate()
        {
            let g = i + 3;
            call(start(g)).unwrap();
            assert_eq!(call(reply(g, bad)), Err("invalidTranslation"));
        }
        call(start(7)).unwrap();
        let mut incomplete = reply(7, "5 min");
        incomplete["complete"] = json!(false);
        assert_eq!(call(incomplete), Err("invalidTranslation"));
        call(start(8)).unwrap();
        call(json!({"action":"clear","generation":9})).unwrap();
        assert_eq!(call(reply(8, "5 minutes left.")), Err("staleTranslation"));
    }

    #[derive(Deserialize)]
    struct ValidationFixtures {
        independent_source: String,
        cases: Vec<ValidationCase>,
    }

    #[derive(Deserialize)]
    struct ValidationCase {
        group: String,
        source_language: String,
        target_language: String,
        source: String,
        output: String,
        accepted: bool,
    }

    fn validation_fixtures() -> ValidationFixtures {
        serde_json::from_str(include_str!("translation/validation-cases.json")).unwrap()
    }

    #[test]
    fn rejects_invalid_translation_replies_and_preserves_valid_dialogue() {
        for (index, case) in validation_fixtures().cases.into_iter().enumerate() {
            let job = Job::new(
                1,
                1,
                &case.source_language,
                &case.target_language,
                &case.source,
            )
            .unwrap();
            let result = job.validate(Reply {
                generation: 1,
                ticket: 1,
                complete: true,
                text: Some(case.output),
            });
            assert_eq!(
                result.is_ok(),
                case.accepted,
                "{} fixture {}",
                case.group,
                index + 1
            );
        }
    }
}

#[cfg(test)]
#[test]
fn replay_caption_validation() {
    // Supply an opt-in QA capture without embedding any news in this crate.
    let Some(path) = std::env::var_os("IPTV_CAPTION_REPLAY") else {
        return;
    };
    let events: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut pending = std::collections::HashMap::new();
    let mut accepted = 0;
    let mut reviewed = 0;
    for e in events {
        let field = |k: &str| e[k].as_str().unwrap();
        match e["event"].as_str() {
            Some("translation_requested") => {
                let key = (
                    field("generation").parse().unwrap(),
                    field("ticket").parse().unwrap(),
                );
                let job = Job::new(
                    key.0,
                    key.1,
                    field("source"),
                    field("target"),
                    field("text"),
                )
                .unwrap();
                assert!(pending.insert(key, job).is_none());
            }
            Some("translation_finished") => {
                let generation = field("generation").parse().unwrap();
                let ticket = field("ticket").parse().unwrap();
                let job = pending.remove(&(generation, ticket)).unwrap();
                let complete = field("outcome") == "returned";
                let reply = Reply {
                    generation,
                    ticket,
                    complete,
                    text: complete.then(|| field("text").to_owned()),
                };
                reviewed += 1;
                match job.validate_detail(reply) {
                    Ok(_) => accepted += 1,
                    Err(reason) => {
                        println!("generation={generation} ticket={ticket} reason={reason:?}")
                    }
                }
            }
            _ => {}
        }
    }
    println!(
        "validation accepted={accepted} reviewed={reviewed} unfinished={}",
        pending.len()
    );
    assert!(reviewed > 0);
}
