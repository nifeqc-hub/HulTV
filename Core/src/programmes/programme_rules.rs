pub(crate) use crate::normalization::fold;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::programme_resources::{Artwork, Descriptions, Resources, valid_descriptions};

#[path = "programme_rules/favorites.rs"]
mod favorites;
#[path = "programme_rules/matcher.rs"]
mod matcher;
#[path = "programme_rules/store.rs"]
mod store;

pub use favorites::programme_favorite_candidates;
#[cfg(test)]
pub(crate) use matcher::{COMPILES, MATCH_CALLS};
pub(crate) use matcher::{Evidence, Matcher};

pub const USER_PROGRAMME_PACK_ID: &str = "user.programmes";

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Bundle {
    #[serde(default, rename = "$schema", skip_serializing_if = "Option::is_none")]
    schema: Option<String>,
    version: u8,
    kind: Domain,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub content_version: String,
    categories: Vec<Category>,
    pub programmes: Vec<Rule>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Domain {
    Programme,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Category {
    id: String,
    path: Vec<String>,
    #[serde(default)]
    sports: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background: Option<std::sync::Arc<Artwork>>,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Field {
    Title,
    Subtitle,
    Description,
    ChannelOriginalName,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Exact,
    Prefix,
    Contains,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Presentation {
    #[default]
    Programme,
    Event,
}

impl Presentation {
    fn is_programme(&self) -> bool {
        *self == Presentation::Programme
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MatchSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    channels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fields: Vec<Field>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    exact: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prefix: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    contains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    exclude: Vec<String>,
}

impl MatchSpec {
    fn is_empty(&self) -> bool {
        self.channels.is_empty()
            && self.fields.is_empty()
            && self.exact.is_empty()
            && self.prefix.is_empty()
            && self.contains.is_empty()
            && self.exclude.is_empty()
    }

    fn has_terms(&self) -> bool {
        !self.exact.is_empty() || !self.prefix.is_empty() || !self.contains.is_empty()
    }

    fn effective_fields(&self) -> &[Field] {
        if self.fields.is_empty() {
            &[Field::Title]
        } else {
            &self.fields
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rule {
    id: String,
    name: String,
    category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(
        default,
        rename = "kind",
        skip_serializing_if = "Presentation::is_programme"
    )]
    presentation: Presentation,
    #[serde(default, rename = "match", skip_serializing_if = "MatchSpec::is_empty")]
    matcher: MatchSpec,
    #[serde(default, skip_serializing_if = "Descriptions::is_empty")]
    descriptions: Descriptions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cover: Option<Artwork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background: Option<Artwork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    discovery: Option<crate::guide::DiscoveryPlan>,
}

impl Rule {
    fn matches_favorite_key(&self, key: &str) -> bool {
        title_key(&self.name) == key
            || self.matcher.exact.iter().any(|t| title_key(t) == key)
            || self.matcher.contains.iter().any(|t| title_key(t) == key)
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Target {
    pub id: String,
    pub name: String,
    pub category: std::sync::Arc<str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip)]
    pub resources: std::sync::Arc<Resources>,
    #[serde(skip)]
    pub hide_description: bool,
    #[serde(skip)]
    pub is_event: bool,
    #[serde(skip)]
    pub discovery: Option<std::sync::Arc<crate::guide::DiscoveryPlan>>,
}

#[derive(Serialize)]
pub(crate) struct Summary {
    id: String,
    name: String,
    content_version: String,
    enabled: bool,
    count: usize,
}

pub(crate) fn title_key(value: &str) -> String {
    folded_title_key(&fold(value))
}

pub(crate) fn folded_title_key(value: &str) -> String {
    value.chars().filter(|ch| ch.is_alphanumeric()).collect()
}

fn valid_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(crate) fn valid_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value == value.trim()
        && !value.chars().any(char::is_control)
}

pub(crate) fn parse(text: &str) -> Result<Bundle, &'static str> {
    let pack = parse_document(text)?;
    if pack.id == crate::builtin::PACK {
        return Err("invalidProgrammeRules");
    }
    Ok(pack)
}

pub(crate) fn validate_document(text: &str) -> Result<Bundle, (&'static str, String)> {
    if text.len() > 2 * 1024 * 1024 {
        return Err((
            "programmeRuleLimit",
            "programme rule pack exceeds 2 MiB limit".into(),
        ));
    }
    let mut pack: Bundle = serde_json::from_str(text).map_err(|e| {
        (
            "invalidProgrammeRules",
            format!("invalid programme rule JSON: {e}"),
        )
    })?;
    if pack.version != 3 {
        return Err((
            "invalidProgrammeRules",
            format!(
                "unsupported programme rule version {}; expected 3",
                pack.version
            ),
        ));
    }
    if !valid_id(&pack.id) {
        return Err((
            "invalidProgrammeRules",
            format!("invalid pack id {:?}", pack.id),
        ));
    }
    if !valid_label(&pack.name) {
        return Err((
            "invalidProgrammeRules",
            "pack name must be non-empty trimmed text".into(),
        ));
    }
    if pack.content_version.is_empty() {
        let digest = crate::fingerprint::digest(b'V', text);
        pack.content_version = digest.iter().map(|b| format!("{b:02x}")).collect();
    } else if !valid_label(&pack.content_version) {
        return Err(("invalidProgrammeRules", "invalid contentVersion".into()));
    }
    if !(1..=256).contains(&pack.categories.len()) || !(1..=4096).contains(&pack.programmes.len()) {
        return Err((
            "programmeRuleLimit",
            format!(
                "categories ({}) or programmes ({}) out of bounds",
                pack.categories.len(),
                pack.programmes.len()
            ),
        ));
    }
    let mut categories = HashSet::new();
    for (idx, category) in pack.categories.iter().enumerate() {
        if !valid_id(&category.id)
            || category
                .background
                .as_ref()
                .is_some_and(|image| !image.valid())
            || !categories.insert(category.id.as_str())
            || !(1..=2).contains(&category.path.len())
            || !category.path.iter().all(|label| valid_label(label))
        {
            return Err((
                "invalidProgrammeRules",
                format!(
                    "categories[{idx}] ({:?}): invalid category definition",
                    category.id
                ),
            ));
        }
    }
    let mut ids = HashSet::new();
    let mut declared = HashMap::new();
    for (idx, rule) in pack.programmes.iter().enumerate() {
        if !valid_id(&rule.id)
            || !valid_descriptions(&rule.descriptions)
            || rule.cover.as_ref().is_some_and(|image| !image.valid())
            || rule.background.as_ref().is_some_and(|image| !image.valid())
            || rule
                .discovery
                .as_ref()
                .is_some_and(|d| rule.presentation != Presentation::Event || !d.valid())
            || !ids.insert(rule.id.as_str())
            || !valid_label(&rule.name)
            || !categories.contains(rule.category.as_str())
            || rule.matcher.exclude.len() > 32
            || rule
                .matcher
                .exclude
                .iter()
                .any(|s| !valid_label(s) || fold(s).is_empty())
        {
            return Err((
                "invalidProgrammeRules",
                format!(
                    "programmes[{idx}] ({:?}): invalid metadata or category",
                    rule.id
                ),
            ));
        }
        let m = &rule.matcher;
        if m.fields.iter().collect::<HashSet<_>>().len() != m.fields.len() {
            return Err((
                "invalidProgrammeRules",
                format!("programmes[{idx}] ({}): duplicate match.fields", rule.id),
            ));
        }
        let term_count = m.exact.len() + m.prefix.len() + m.contains.len();
        if term_count > 96 {
            return Err((
                "invalidProgrammeRules",
                format!(
                    "programmes[{idx}] ({}): too many match terms ({term_count} > 96)",
                    rule.id
                ),
            ));
        }
        if !m.channels.is_empty() {
            if m.channels.len() > 32
                || !m
                    .channels
                    .iter()
                    .all(|s| valid_label(s) && !fold(s).is_empty())
                || (!m.fields.is_empty() && m.fields.as_slice() != [Field::Title])
            {
                return Err((
                    "invalidProgrammeRules",
                    format!(
                        "programmes[{idx}] ({}): invalid channel-scoped match",
                        rule.id
                    ),
                ));
            }
            let effective_exact: &[String] = if m.has_terms() {
                &m.exact
            } else {
                std::slice::from_ref(&rule.name)
            };
            for (mode_idx, terms) in [effective_exact, &m.prefix, &m.contains]
                .into_iter()
                .enumerate()
            {
                for value in terms {
                    let folded = fold(value);
                    if !valid_label(value)
                        || !folded.chars().any(char::is_alphanumeric)
                        || (mode_idx > 0 && folded.chars().count() < 2)
                    {
                        return Err((
                            "invalidProgrammeRules",
                            format!(
                                "programmes[{idx}] ({}): invalid match term {:?}",
                                rule.id, value
                            ),
                        ));
                    }
                }
            }
            continue;
        }
        let fields = m.effective_fields();
        let effective_exact: &[String] = if m.has_terms() {
            &m.exact
        } else {
            std::slice::from_ref(&rule.name)
        };
        for (mode_idx, terms) in [effective_exact, &m.prefix, &m.contains]
            .into_iter()
            .enumerate()
        {
            for value in terms {
                let folded = fold(value);
                if !valid_label(value)
                    || !folded.chars().any(char::is_alphanumeric)
                    || (mode_idx > 0 && folded.chars().count() < 2)
                {
                    return Err((
                        "invalidProgrammeRules",
                        format!(
                            "programmes[{idx}] ({}): invalid match term {:?}",
                            rule.id, value
                        ),
                    ));
                }
                for &field in fields {
                    if *declared
                        .entry((field, mode_idx, folded.clone()))
                        .or_insert(rule.id.as_str())
                        != rule.id.as_str()
                    {
                        return Err((
                            "invalidProgrammeRules",
                            format!(
                                "programmes[{idx}] ({}): duplicate global term {:?}",
                                rule.id, value
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(pack)
}

fn parse_document(text: &str) -> Result<Bundle, &'static str> {
    validate_document(text).map_err(|(code, _)| code)
}

// Build-time only. Exercise the exact parser, normalization and matching used on TV.
#[cfg(feature = "authoring")]
pub fn verify_examples(document: &str, examples: &str) -> Result<(), String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Example {
        id: String,
        expected: bool,
        title: String,
        #[serde(default)]
        subtitle: String,
        #[serde(default)]
        description: String,
        #[serde(default)]
        channel: String,
    }
    let bundle = validate_document(document).map_err(|(_, msg)| msg)?;
    let matcher = Matcher::compile(&bundle)?;
    let cases: Vec<Example> = serde_json::from_str(examples).map_err(|e| e.to_string())?;
    for case in cases {
        let title = fold(&case.title);
        let evidence = Evidence::new(&title, &case.subtitle, &case.description);
        let channel = fold(&case.channel);
        let actual = matcher.resolve(&evidence, &channel, crate::builtin::station_group(&channel));
        let id = format!("programme:{}/{}", bundle.id, case.id);
        if actual.is_some_and(|target| target.id == id) != case.expected {
            return Err(format!(
                "{} {:?}: expected match={}, got {:?}",
                case.id,
                case.title,
                case.expected,
                actual.map(|target| &target.id)
            ));
        }
    }
    Ok(())
}
