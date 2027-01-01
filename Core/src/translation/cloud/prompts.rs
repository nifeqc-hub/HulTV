use super::{BAD, Input, Result};
use crate::translation::{
    counters,
    service::{PROMPTS, code, language_name, language_name_zh, source_code},
    spoken, valid_text,
};
use serde_json::{Value, json};

pub(super) fn build_ai_prompt(src: Option<&'static str>, dst: &'static str, i: &Input) -> String {
    let ctx: Vec<&str> = i
        .context
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && s.len() <= 256 && valid_text(s))
        .rev()
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let to = language_name(dst, &i.target);
    let from = src.map(|s| language_name(s, &i.source));
    if src == Some("zh") || dst == "zh" {
        let to_zh = language_name_zh(dst, &i.target);
        if ctx.is_empty() {
            PROMPTS.ai_zh.replace("{to_zh}", to_zh)
        } else {
            PROMPTS
                .ai_zh_ctx
                .replace("{ctx}", &ctx.join("\n"))
                .replace("{to_zh}", to_zh)
        }
    } else if ctx.is_empty() {
        match from {
            Some(from) => format!(
                "Translate this {from} TV subtitle into {to}. Output only the translation, with no explanation or quotes."
            ),
            None => format!(
                "Translate this TV subtitle into {to}. Output only the translation, with no explanation or quotes."
            ),
        }
    } else {
        match from {
            Some(from) => format!(
                "Context (reference only, do not translate):\n{}\n\nTranslate only the current {from} TV subtitle into {to}. Output only the translation, with no explanation.",
                ctx.join("\n")
            ),
            None => format!(
                "Context (reference only, do not translate):\n{}\n\nTranslate only the current TV subtitle into {to}. Output only the translation, with no explanation.",
                ctx.join("\n")
            ),
        }
    }
}

pub(super) fn build_instruction(name: &str, i: &Input) -> Result<Value> {
    let src = source_code(&i.source)?;
    let dst = code(&i.target)?;
    if src == Some(dst) || !valid_text(&i.text) {
        return Err(BAD);
    }
    let ctx: Vec<&str> = i
        .context
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && s.len() <= 256 && valid_text(s))
        .rev()
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let headcount = (src == Some("ja") && dst == "zh")
        .then(|| counters::model_input(&i.text))
        .flatten();
    let body = headcount.as_deref().unwrap_or(&i.text);
    let previous = i.previous_caption.trim();
    let valid_previous = !previous.is_empty() && previous.len() <= 256 && valid_text(previous);
    let spoken_line = if let Some(s) = src
        && name == "offline-hymt"
        && dst == "zh"
        && ctx.is_empty()
    {
        if valid_previous {
            spoken::model_input_after(s, body, previous)
        } else {
            spoken::model_input(s, body)
        }
    } else {
        None
    };
    let readonly_prev = if let Some(s) = src
        && name == "offline-hymt"
        && dst == "zh"
        && ctx.is_empty()
        && spoken_line.is_none()
        && valid_previous
        && needs_readonly_context(s, body, previous)
    {
        Some(trim_context_tail(previous, 64))
    } else {
        None
    };
    let to = language_name(dst, &i.target);
    let from = src.map(|s| language_name(s, &i.source));
    let prompt = if src == Some("zh") || dst == "zh" {
        let prompts = &*PROMPTS;
        let to_zh = language_name_zh(dst, &i.target);
        if ctx.is_empty() {
            // Local HY-MT can use a register hint without receiving
            // station metadata or a second caption to translate.
            let kind = if name == "offline-hymt" && dst == "zh" {
                match src {
                    Some("ja") => {
                        if prompts
                            .ja_news_phrases
                            .iter()
                            .any(|p| i.text.contains(p.as_str()))
                        {
                            prompts.kind_ja_news.as_str()
                        } else {
                            prompts.kind_ja_tv.as_str()
                        }
                    }
                    Some("en") => prompts.kind_en_tv.as_str(),
                    Some("ko") => prompts.kind_ko_tv.as_str(),
                    Some("es") => prompts.kind_es_tv.as_str(),
                    Some("fr") => prompts.kind_fr_tv.as_str(),
                    Some("de") => prompts.kind_de_tv.as_str(),
                    Some("it") => prompts.kind_it_tv.as_str(),
                    _ => prompts.kind_text.as_str(),
                }
            } else {
                prompts.kind_text.as_str()
            };
            if let Some(prev_short) = readonly_prev {
                prompts
                    .offline_zh_prev
                    .replace("{prev}", prev_short)
                    .replace("{kind}", kind)
                    .replace("{to_zh}", to_zh)
            } else {
                prompts
                    .offline_zh
                    .replace("{kind}", kind)
                    .replace("{to_zh}", to_zh)
            }
        } else {
            prompts
                .offline_zh_ctx
                .replace("{ctx}", &ctx.join("\n"))
                .replace("{to_zh}", to_zh)
        }
    } else if ctx.is_empty() {
        match from {
            Some(from) => format!(
                "Translate this {from} subtitle into {to}. Output only the translation, with no explanation. Preserve numbers and meaning."
            ),
            None => format!(
                "Translate this subtitle into {to}. Output only the translation, with no explanation. Preserve numbers and meaning."
            ),
        }
    } else {
        match from {
            Some(from) => format!(
                "Context (for reference only, do not translate):\n{}\n\nTranslate only the following {from} subtitle into {to}. Output only the translation of the current subtitle, with no explanation.",
                ctx.join("\n")
            ),
            None => format!(
                "Context (for reference only, do not translate):\n{}\n\nTranslate only the following subtitle into {to}. Output only the translation of the current subtitle, with no explanation.",
                ctx.join("\n")
            ),
        }
    };
    let mut reply = json!({"service_text": prompt});
    if let Some(line) = spoken_line.or(headcount) {
        reply["service_body"] = json!(line);
    }
    Ok(reply)
}

fn previous_unfinished(previous: &str) -> bool {
    let prompts = &*PROMPTS;
    let core = previous
        .trim_end_matches(|c: char| c.is_whitespace() || prompts.closing_quotes.contains(c));
    let Some(last) = core.chars().next_back() else {
        return false;
    };
    if prompts.sentence_end_chars.contains(last) {
        return false;
    }
    if last == '.' {
        let word = core
            .rsplit(|c: char| {
                !(c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c)) && c != '.'
            })
            .next()
            .unwrap_or("");
        return crate::subtitles::text::PUNCT
            .abbreviations
            .iter()
            .any(|abbr| abbr == word);
    }
    true
}

pub(in crate::translation) fn needs_readonly_context(
    src: &str,
    current: &str,
    previous: &str,
) -> bool {
    let cur = current.trim();
    if cur.is_empty() || cur.chars().count() > 60 {
        return false;
    }
    if previous_unfinished(previous) {
        return true;
    }
    let prompts = &*PROMPTS;
    let stripped =
        cur.trim_start_matches(|c: char| c.is_whitespace() || prompts.opening_quotes.contains(c));
    match src {
        "en" => {
            if stripped
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase())
            {
                return true;
            }
            let first = stripped
                .split(|c: char| c.is_whitespace() || ",;:.!?\"()[]".contains(c))
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            matches!(
                first.as_str(),
                "and"
                    | "but"
                    | "or"
                    | "so"
                    | "because"
                    | "that"
                    | "that's"
                    | "this"
                    | "these"
                    | "those"
                    | "it"
                    | "it's"
                    | "its"
                    | "it'll"
                    | "they"
                    | "them"
                    | "their"
                    | "they're"
                    | "they'll"
                    | "he"
                    | "him"
                    | "his"
                    | "he's"
                    | "she"
                    | "her"
                    | "she's"
                    | "which"
                    | "who"
                    | "then"
                    | "also"
                    | "still"
                    | "yet"
                    | "however"
                    | "therefore"
                    | "instead"
                    | "otherwise"
            )
        }
        "ja" => prompts
            .ja_readonly_prefixes
            .iter()
            .any(|prefix| stripped.starts_with(prefix.as_str())),
        "ko" | "zh" => crate::subtitles::text::PUNCT
            .context_prefixes
            .get(src)
            .is_some_and(|list| list.iter().any(|p| stripped.starts_with(p.as_str()))),
        "es" | "fr" | "de" | "it" => {
            if stripped.chars().next().is_some_and(char::is_lowercase) {
                return true;
            }
            let lower = stripped.to_lowercase();
            let first = lower
                .split(|c: char| !c.is_alphabetic() && c != '\'')
                .next()
                .unwrap_or("");
            crate::subtitles::text::PUNCT
                .context_prefixes
                .get(src)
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

fn trim_context_tail(previous: &str, max_chars: usize) -> &str {
    let trimmed = previous.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed;
    }
    let start_byte = trimmed
        .char_indices()
        .nth(count - max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(0);
    let tail = &trimmed[start_byte..];
    if tail
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && let Some(space) = tail.find(char::is_whitespace)
    {
        let clean = tail[space..].trim_start();
        if !clean.is_empty() {
            return clean;
        }
    }
    tail.trim_start()
}
