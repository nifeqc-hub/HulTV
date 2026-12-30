// Artwork references are SHA-256 digests, never contributor-supplied URLs or paths.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) type Descriptions = BTreeMap<String, String>;

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Artwork {
    pub preview: String,
    pub full: String,
}

impl Artwork {
    pub fn valid(&self) -> bool {
        [&self.preview, &self.full].iter().all(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        })
    }
}

pub(crate) fn valid_descriptions(values: &Descriptions) -> bool {
    values.iter().all(|(language, value)| {
        crate::display::supported(language)
            && !value.is_empty()
            && value == value.trim()
            && value.len() <= 4096
            && !value.chars().any(char::is_control)
    })
}

#[derive(Default)]
pub(crate) struct Resources {
    pub descriptions: Descriptions,
    pub cover: Option<Artwork>,
    pub background: Option<Artwork>,
    pub category: Option<std::sync::Arc<Artwork>>,
}

impl Resources {
    fn description(&self, language: &str) -> Option<&str> {
        let base = crate::language_tags::language_alias(language);
        let language = if base == "zh" {
            if crate::language_tags::traditional_chinese(language) {
                "zh-Hant"
            } else {
                "zh-Hans"
            }
        } else {
            base.as_str()
        };
        let fallback = match language {
            "zh-Hant" => "zh-Hans",
            "zh-Hans" => "zh-Hant",
            _ => "en",
        };
        [language, fallback, "en"]
            .into_iter()
            .find_map(|key| self.descriptions.get(key).map(String::as_str))
    }
}

// Only project selected text and hashes for visible rows. Never copy all translations
// into the guide, or use editorial copy as evidence for a match.
#[derive(Serialize)]
pub(super) struct Card<'a> {
    #[serde(flatten)]
    item: &'a crate::programmes::Programme,
    channels: Vec<ChoiceCard<'a>>,
    channel_count: usize,
    default_choice: Option<&'a crate::programmes::Choice>,
    can_play_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    poster: Option<PosterCopy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    choice_total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    editorial_description: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    artwork: Vec<&'a Artwork>,
}

#[derive(Serialize)]
struct PosterCopy {
    title: String,
    summary: String,
    category: String,
}

#[derive(Serialize)]
pub(super) struct ChoiceCard<'a> {
    #[serde(flatten)]
    choice: &'a crate::programmes::Choice,
    distinguish_source: bool,
}

pub(super) fn choice_cards<'a>(
    choices: &[&'a crate::programmes::Choice],
    offset: usize,
    size: usize,
) -> Vec<ChoiceCard<'a>> {
    let mut names = std::collections::HashMap::new();
    for &choice in choices {
        *names.entry(choice.name.as_str()).or_insert(0usize) += 1;
    }
    choices
        .iter()
        .skip(offset)
        .take(size)
        .map(|&choice| ChoiceCard {
            choice,
            distinguish_source: names[choice.name.as_str()] > 1,
        })
        .collect()
}

fn cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0x20000..=0x323af)
}

fn poster_text(value: &str, narrow: usize, wide: usize, omit_period: bool) -> String {
    let value = value.trim();
    let value = if omit_period {
        value.trim_end_matches(['\u{3002}', '.']).trim_end()
    } else {
        value
    };
    let mut text = String::new();
    let mut previous = None;
    let mut wide_characters = 0;
    for c in value.chars() {
        if c.is_whitespace() {
            if previous.is_some_and(|last| last != ' ') {
                text.push(' ');
            }
            previous = Some(' ');
            continue;
        }
        if previous.is_some_and(|last: char| {
            (cjk(last) && c.is_ascii_alphanumeric()) || (last.is_ascii_alphanumeric() && cjk(c))
        }) {
            text.push(' ');
        }
        if cjk(c) {
            wide_characters += 1;
        }
        text.push(c);
        previous = Some(c);
    }
    let limit = if wide_characters > text.chars().count() / 3 {
        wide
    } else {
        narrow
    };
    let mut graphemes = text.grapheme_indices(true);
    if let Some((end, next)) = graphemes.nth(limit.saturating_sub(1))
        && graphemes.next().is_some()
    {
        let mut stop = end;
        if next
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() && !cjk(c))
        {
            for c in text[..end]
                .chars()
                .rev()
                .take_while(|&c| c.is_alphanumeric() && !cjk(c))
            {
                stop -= c.len_utf8();
            }
        }
        text.truncate(stop);
        text = format!("{}…", text.trim_end());
    }
    text
}

impl<'a> Card<'a> {
    pub fn for_item(
        item: &'a crate::programmes::Programme,
        language: &str,
        curated: bool,
        channels: Vec<&'a crate::programmes::Choice>,
        can_play_default: bool,
    ) -> Self {
        let channel_count = channels.len();
        let mut card = Self {
            item,
            channels: choice_cards(&channels, 0, crate::programmes::CHOICE_PAGE),
            channel_count,
            default_choice: if curated {
                channels.first().copied()
            } else {
                None
            },
            can_play_default,
            poster: None,
            choice_total: (channel_count > crate::programmes::CHOICE_PAGE).then_some(channel_count),
            editorial_description: None,
            artwork: vec![],
        };
        if let Some(recognition) = &item.recognition {
            let target = &recognition.target;
            let resources = &target.resources;
            if !target.hide_description {
                card.editorial_description = resources
                    .description(language)
                    .filter(|text| *text != item.description.as_ref());
            }
            let category = resources
                .category
                .as_deref()
                .filter(|_| !recognition.category_overridden)
                .filter(|_| curated || !crate::builtin::is_programme(&target.id));
            for image in [
                resources.cover.as_ref(),
                resources.background.as_ref(),
                category,
            ]
            .into_iter()
            .flatten()
            {
                if !card.artwork.contains(&image) {
                    card.artwork.push(image);
                }
            }
        }
        if curated {
            let title = if item.subtitle.trim().is_empty() {
                &item.title
            } else {
                &item.subtitle
            };
            let summary = if item.description.trim().is_empty() {
                card.editorial_description.unwrap_or_default()
            } else {
                item.description.as_ref()
            };
            let category = item
                .recognition
                .as_ref()
                .and_then(|hit| hit.target.category.rsplit(" → ").next())
                .unwrap_or_default();
            let summary = if summary.trim() == title.trim() {
                ""
            } else {
                summary
            };
            card.poster = Some(PosterCopy {
                title: poster_text(title, 48, 26, true),
                summary: poster_text(
                    summary,
                    78,
                    38,
                    !summary
                        .trim_end_matches(['\u{3002}', '.'])
                        .contains(['\u{3002}', '.', '!', '?', '\u{ff01}', '\u{ff1f}']),
                ),
                category: poster_text(category, 14, 6, true),
            });
        }
        card
    }
}
