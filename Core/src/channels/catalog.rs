use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

#[path = "catalog/parse.rs"]
mod parser;
#[path = "catalog/projection.rs"]
mod projection;
#[path = "resume.rs"]
mod resume;
#[path = "catalog/store.rs"]
mod store;

pub use parser::parse;
pub(crate) use parser::{guide_links, guide_url};
pub use store::replace_entries;

pub struct Line {
    pub entry_id: i64,
    pub source_name: Arc<str>,
    pub address: String,
    pub credential_ref: Option<Arc<str>>,
    pub agent_ref: Option<Arc<str>>,
    pub source_slot: u32,
}

#[derive(Clone)]
pub struct Channel {
    pub rule_priority: Option<i64>,
    pub directory_position: u32,
    pub restricted_region: bool,
    pub adult: bool,
    labels: Option<Box<(String, std::collections::BTreeMap<String, String>)>>,
    pub id: String,
    pub name: String,
    pub group: String,
    pub region: Option<String>,
    pub provider: String,
    pub non_regular: bool,
    pub lines: Vec<Arc<Line>>,
    pub anchors: Vec<String>,
    pub guide_keys: Vec<(String, String)>,
    pub guide_ids: Vec<String>,
    pub programme_origins: Vec<Arc<ProgrammeOrigin>>,
}

// Each source entry keeps its own route even when the merged channel
// deduplicates equivalent addresses or identical programme evidence.
pub type Projection = (Vec<Channel>, Vec<RawChannel>);

pub struct RawChannel {
    pub id: String,
    pub provider: String,
    pub canonical_id: String,
    pub adult: bool,
    pub origin: Arc<ProgrammeOrigin>,
}

pub struct ProgrammeOrigin {
    pub slot: u32,
    pub anchor: String,
    pub name: String,
    pub station_group: u128,
    folded_name: OnceLock<Box<str>>,
    pub line: Arc<Line>,
}

impl ProgrammeOrigin {
    pub(crate) fn folded_name(&self) -> &str {
        self.folded_name
            .get_or_init(|| crate::normalization::fold(&self.name).into_boxed_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_only_projection_defers_programme_name_normalization() {
        let mut catalogue = Catalog::open(":memory:").unwrap();
        catalogue
            .import(
                1,
                "Fixture",
                "test",
                "#EXTM3U\n#EXTINF:-1,\u{00c9}xample TV\nhttps://example.invalid/live\n",
                None,
            )
            .unwrap();
        let rules = crate::rules::RuleIndex::compile(Vec::new());
        for enabled in [false, true] {
            catalogue
                .set_feature_preference("programme_rules_enabled", enabled)
                .unwrap();
            let (channels, _) = catalogue
                .project(&rules, &crate::display::Display::default())
                .unwrap();
            let origin = &channels[0].programme_origins[0];
            assert_eq!(origin.folded_name.get().is_some(), enabled);
            assert_eq!(
                origin.folded_name(),
                crate::normalization::fold(&origin.name).as_str()
            );
            assert!(origin.folded_name.get().is_some());
        }
    }
}

// Borrow only public fields at the wire boundary. Routes never enter a snapshot.
#[derive(Serialize)]
pub struct ChannelView<'a> {
    id: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder_region: Option<&'a str>,
    #[serde(skip)]
    pub region: Option<&'a str>,
    #[serde(skip)]
    pub provider: &'a str,
    #[serde(skip)]
    pub non_regular: bool,
    line_count: usize,
    adult: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    canonical_id: Option<&'a str>,
    #[serde(skip)]
    pub source_slot: Option<u32>,
}

impl<'a> ChannelView<'a> {
    pub(crate) fn compact(self) -> impl Serialize + 'a {
        (
            self.id,
            self.name,
            self.adult,
            self.canonical_id,
            self.category,
            self.folder,
            self.folder_region,
        )
    }
}

impl Channel {
    pub fn has_live_line(&self, slot: u32) -> bool {
        self.lines
            .iter()
            .any(|line| line.source_slot == slot && !line.address.trim().is_empty())
    }

    pub fn changed_label(&self, language: Option<&str>) -> Option<&str> {
        let (default, translated) = self.labels.as_deref()?;
        let next = language
            .and_then(|lang| translated.get(lang))
            .unwrap_or(default);
        (self.name != *next).then_some(next.as_str())
    }

    pub fn relabel(&mut self, language: Option<&str>) -> bool {
        let Some(next) = self.changed_label(language) else {
            return false;
        };
        self.name = next.to_owned();
        true
    }

    pub fn view(&self) -> ChannelView<'_> {
        let (region, provider) = crate::directory::location(self);
        ChannelView {
            id: &self.id,
            name: &self.name,
            category: Some(self.group.trim()).filter(|name| !name.is_empty()),
            folder: Some(provider.trim()).filter(|name| !name.is_empty()),
            folder_region: region,
            region,
            provider,
            non_regular: self.non_regular,
            line_count: self.lines.len(),
            adult: self.adult,
            canonical_id: None,
            source_slot: None,
        }
    }
}

impl RawChannel {
    pub fn view(&self) -> ChannelView<'_> {
        let source = self.origin.line.source_name.as_ref();
        ChannelView {
            id: &self.id,
            name: &self.origin.name,
            category: None,
            folder: None,
            folder_region: None,
            region: Some(source),
            provider: &self.provider,
            non_regular: false,
            line_count: 1,
            adult: self.adult,
            canonical_id: Some(&self.canonical_id),
            source_slot: Some(self.origin.slot),
        }
    }
}

impl Serialize for Channel {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.view().serialize(serializer)
    }
}

impl Serialize for RawChannel {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.view().serialize(serializer)
    }
}

pub struct Selection<'a> {
    pub id: &'a str,
    pub original: bool,
    pub origins: &'a [Arc<ProgrammeOrigin>],
    pub anchors: &'a [String],
    pub lines: &'a [Arc<Line>],
}

pub fn lookup<'a>(
    channels: &'a [Channel],
    raw: &'a [RawChannel],
    id: &str,
) -> Result<Selection<'a>, &'static str> {
    if id.starts_with("raw:") {
        raw.iter().find(|row| row.id == id).map(|row| Selection {
            id: &row.id,
            original: true,
            origins: std::slice::from_ref(&row.origin),
            anchors: std::slice::from_ref(&row.origin.anchor),
            lines: std::slice::from_ref(&row.origin.line),
        })
    } else {
        channels
            .iter()
            .find(|row| row.id == id)
            .map(|row| Selection {
                id: &row.id,
                original: false,
                origins: &row.programme_origins,
                anchors: &row.anchors,
                lines: &row.lines,
            })
    }
    .ok_or("channelUnavailable")
}

#[derive(Serialize)]
pub struct Source {
    pub slot: u32,
    pub name: String,
    pub namespace: String,
    pub kind: Option<String>,
    pub last_success: Option<u64>,
    pub channel_count: usize,
    pub enabled: bool,
    pub instance: String,
}

#[derive(PartialEq, Eq, Hash)]
pub struct Entry {
    pub adult: bool,
    pub name: String,
    pub id: String,
    pub group: String,
    pub address: String,
}

pub struct Catalog(pub(crate) Connection);
