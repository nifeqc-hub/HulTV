use crate::catalog::Catalog;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Deserialize, Serialize)]
pub struct Target {
    pub key: String,
    pub name: String,
    pub group: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip)]
    pub directory_position: Option<u32>,
    #[serde(
        default,
        rename = "nonRegular",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub non_regular: bool,
    #[serde(
        default,
        rename = "localizedNames",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub localized: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adult: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Domain {
    Channel,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChannelMatch {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channel_ids: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChannelRule {
    pub id: String,
    pub name: String,
    pub group: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_regular: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub localized_names: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adult: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<u32>,
    #[serde(
        default,
        rename = "match",
        skip_serializing_if = "ChannelMatch::is_empty"
    )]
    pub matcher: ChannelMatch,
}

impl ChannelMatch {
    fn is_empty(&self) -> bool {
        self.names.is_empty() && self.channel_ids.is_empty()
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupRule {
    #[serde(rename = "match")]
    pub match_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<u32>,
    pub group: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_regular: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adult: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bundle {
    #[serde(default, rename = "$schema", skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub version: u8,
    pub kind: Domain,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_version: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<ChannelRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<GroupRule>,
}

impl Bundle {
    pub fn rule_count(&self) -> usize {
        self.channels.len() + self.groups.len()
    }
}

pub struct Pack {
    pub bundle: Bundle,
    pub enabled: bool,
    pub priority: i64,
}

#[derive(Serialize)]
pub struct PackSummary {
    #[serde(skip)]
    pub priority: i64,
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub count: usize,
}

fn valid_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn valid_label(value: &str) -> bool {
    !value.is_empty()
        && value == value.trim()
        && value.chars().count() <= 200
        && !value.chars().any(char::is_control)
}

pub fn validate_bundle(text: &str) -> Result<Bundle, String> {
    if text.len() > 1024 * 1024 {
        return Err("channel rule pack exceeds 1 MiB limit".into());
    }
    let bundle: Bundle =
        serde_json::from_str(text).map_err(|e| format!("invalid channel rule JSON: {e}"))?;
    if bundle.version != 3 {
        return Err(format!(
            "unsupported channel rule version {}; expected 3",
            bundle.version
        ));
    }
    if !valid_id(&bundle.id) || bundle.id == crate::builtin::SUPPLEMENTAL_ID {
        return Err(format!("invalid pack id {:?}", bundle.id));
    }
    if !valid_label(&bundle.name) {
        return Err("pack name must be non-empty trimmed text".into());
    }
    if !bundle.content_version.is_empty() && !valid_label(&bundle.content_version) {
        return Err("invalid contentVersion".into());
    }
    if bundle.channels.is_empty() && bundle.groups.is_empty() {
        return Err("channel rule pack must define at least one channel or group rule".into());
    }
    if bundle.channels.len() > 4096 {
        return Err(format!(
            "too many channels ({} > 4096)",
            bundle.channels.len()
        ));
    }
    if bundle.groups.len() > 1024 {
        return Err(format!(
            "too many group rules ({} > 1024)",
            bundle.groups.len()
        ));
    }

    let mut seen_channel_ids = HashSet::new();
    let mut seen_exact_cid = HashMap::new();
    let mut seen_exact_name = HashMap::new();
    for (idx, ch) in bundle.channels.iter().enumerate() {
        if !valid_label(&ch.id) || ch.id.starts_with("builtin.") {
            return Err(format!("channels[{idx}]: invalid id {:?}", ch.id));
        }
        if !seen_channel_ids.insert(ch.id.as_str()) {
            return Err(format!("channels[{idx}]: duplicate channel id {:?}", ch.id));
        }
        if !valid_label(&ch.name) || !valid_label(&ch.group) {
            return Err(format!(
                "channels[{idx}] ({}): invalid name or group",
                ch.id
            ));
        }
        if ch.region.as_deref().is_some_and(|s| !valid_label(s))
            || ch.provider.as_deref().is_some_and(|s| !valid_label(s))
        {
            return Err(format!(
                "channels[{idx}] ({}): invalid region or provider",
                ch.id
            ));
        }
        if ch.position.is_some_and(|p| !(1..=9999).contains(&p)) {
            return Err(format!(
                "channels[{idx}] ({}): position must be 1..=9999",
                ch.id
            ));
        }
        if ch.source == Some(0) {
            return Err(format!(
                "channels[{idx}] ({}): source slot must be >= 1",
                ch.id
            ));
        }
        if ch
            .localized_names
            .iter()
            .any(|(tag, name)| !crate::display::supported(tag) || !valid_label(name))
        {
            return Err(format!(
                "channels[{idx}] ({}): invalid localizedNames",
                ch.id
            ));
        }
        for cid in &ch.matcher.channel_ids {
            if !valid_label(cid) {
                return Err(format!(
                    "channels[{idx}] ({}): invalid match.channelIds entry",
                    ch.id
                ));
            }
            if let Some(prev) = seen_exact_cid.insert((ch.source, cid.as_str()), ch.id.as_str())
                && prev != ch.id.as_str()
            {
                return Err(format!(
                    "channels[{idx}] ({}): channelId {:?} conflicts with {}",
                    ch.id, cid, prev
                ));
            }
        }
        for alias in std::iter::once(&ch.name).chain(&ch.matcher.names) {
            if !valid_label(alias) {
                return Err(format!(
                    "channels[{idx}] ({}): invalid match.names entry",
                    ch.id
                ));
            }
            if let Some(prev) = seen_exact_name.insert((ch.source, alias.as_str()), ch.id.as_str())
                && prev != ch.id.as_str()
            {
                return Err(format!(
                    "channels[{idx}] ({}): name {:?} conflicts with {}",
                    ch.id, alias, prev
                ));
            }
        }
    }

    let mut seen_groups = HashSet::new();
    for (idx, grp) in bundle.groups.iter().enumerate() {
        if grp.match_groups.is_empty() || !valid_label(&grp.group) {
            return Err(format!("groups[{idx}]: empty match or invalid group"));
        }
        if grp.source == Some(0) {
            return Err(format!("groups[{idx}]: source slot must be >= 1"));
        }
        if grp.region.as_deref().is_some_and(|s| !valid_label(s))
            || grp.provider.as_deref().is_some_and(|s| !valid_label(s))
        {
            return Err(format!("groups[{idx}]: invalid region or provider"));
        }
        for m in &grp.match_groups {
            if !valid_label(m) {
                return Err(format!("groups[{idx}]: invalid match label"));
            }
            if !seen_groups.insert((grp.source, m.as_str())) {
                return Err(format!("groups[{idx}]: duplicate group match {:?}", m));
            }
        }
    }

    Ok(bundle)
}

pub fn parse_bundle(text: &str) -> Result<Bundle, &'static str> {
    validate_bundle(text).map_err(|_| "invalidRules")
}

#[cfg(test)]
pub fn normalize_channel_name(value: &str) -> (String, bool) {
    channel_key(&crate::normalization::fold(value))
}

// The loose user/guide key strips punctuation and parenthetical noise. Built-ins
// instead preserve significant punctuation (notably '+' in sports channels).
// Both share delivery/line-suffix stripping so subscribed rule packs never split
// line variants (e.g. "CCTV-1 · 线路 2") away from their canonical station.
pub(crate) fn channel_key(folded: &str) -> (String, bool) {
    let (stripped, edition_before) = crate::fingerprint::strip_delivery_suffixes(folded);
    let mut cleaned = String::with_capacity(stripped.len());
    let mut depth = 0usize;
    for ch in stripped.chars() {
        match ch {
            '(' | '[' | '【' | '（' => depth += 1,
            ')' | ']' | '】' | '）' => depth = depth.saturating_sub(1),
            _ if depth == 0 => cleaned.push(ch),
            _ => {}
        }
    }
    let (cleaned, edition_after) = crate::fingerprint::strip_delivery_suffixes(cleaned.trim_end());
    let edition = if !edition_before.is_empty() {
        edition_before
    } else {
        edition_after
    };
    let mut is_4k = edition == "4k";
    let mut kept = String::with_capacity(cleaned.len());
    for token in cleaned.split(|ch: char| !ch.is_alphanumeric() && ch != '+') {
        if token.is_empty() {
            continue;
        }
        match token {
            "4k" | "uhd" | "2160p" => {
                is_4k = true;
            }
            "hd" | "fhd" | "sd" | "1080p" | "1080i" | "720p" | "600p" | "hevc" | "h265"
            | "h264" | "hdr" | "sdr" | "50fps" | "60fps" | "25fps" | "30fps" | "mcp" | "av3a"
            | "relay" | "ofiii" | "高清" | "标清" | "备用" | "备" | "测试" | "官方" | "字幕"
            | "硬字幕" | "webvtt字幕" => {}
            _ => kept.push_str(token),
        }
    }
    if let Some(prefix) = kept
        .strip_suffix("mcp")
        .and_then(|s| s.strip_prefix("cctv"))
        && !prefix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_digit())
    {
        kept.truncate(kept.len() - 3);
    }
    if edition == "8k" && !kept.ends_with("8k") {
        kept.push_str("8k");
    }
    (kept, is_4k)
}

type Rank = (i64, usize);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ExactField {
    ChannelId,
    Name,
    Group,
}

// Own only enabled match data and lightweight summaries. Exact, canonical, and
// loose normalized keys point into the same target array.
#[derive(Default)]
pub struct RuleIndex {
    pub summaries: Vec<PackSummary>,
    exact: HashMap<(Option<u32>, ExactField), HashMap<String, usize>>,
    canonical: HashMap<(Option<u32>, String), usize>,
    normalized: HashMap<(Option<u32>, String, bool), usize>,
    folded_groups: HashMap<(Option<u32>, String), usize>,
    targets: Vec<(Rank, Target)>,
}

impl RuleIndex {
    pub fn compile(packs: Vec<Pack>) -> Self {
        let mut result = Self::default();
        for pack in packs {
            let count = pack.bundle.rule_count();
            result.summaries.push(PackSummary {
                priority: pack.priority,
                id: pack.bundle.id,
                name: pack.bundle.name,
                enabled: pack.enabled,
                count,
            });
            if !pack.enabled {
                continue;
            }
            let mut order = 0usize;
            for ch in pack.bundle.channels {
                let pos = result.targets.len();
                let source = ch.source;
                let primary_name = ch.name.clone();
                let target = Target {
                    key: ch.id,
                    name: ch.name,
                    group: ch.group,
                    region: ch.region,
                    provider: ch.provider,
                    directory_position: ch.position,
                    non_regular: ch.non_regular,
                    localized: ch.localized_names,
                    adult: ch.adult,
                };
                result.targets.push(((pack.priority, order), target));
                order += 1;

                for cid in ch.matcher.channel_ids {
                    result
                        .exact
                        .entry((source, ExactField::ChannelId))
                        .or_default()
                        .entry(cid)
                        .or_insert(pos);
                }

                // Index primary name, explicit match.names, and localizedNames.
                let localized_values: Vec<String> =
                    result.targets[pos].1.localized.values().cloned().collect();
                for label in std::iter::once(primary_name)
                    .chain(ch.matcher.names)
                    .chain(localized_values)
                {
                    let folded = crate::normalization::fold(&label);
                    let canon = crate::fingerprint::channel_label(&folded);
                    if !canon.is_empty() {
                        result.canonical.entry((source, canon)).or_insert(pos);
                    }
                    let (norm, is_4k) = channel_key(&folded);
                    if !norm.is_empty() {
                        result
                            .normalized
                            .entry((source, norm, is_4k))
                            .or_insert(pos);
                    }
                    result
                        .exact
                        .entry((source, ExactField::Name))
                        .or_default()
                        .entry(label)
                        .or_insert(pos);
                }
            }

            for grp in pack.bundle.groups {
                let pos = result.targets.len();
                let source = grp.source;
                let target = Target {
                    key: format!("group:{}", grp.group),
                    name: grp.group.clone(),
                    group: grp.group,
                    region: grp.region,
                    provider: grp.provider,
                    directory_position: None,
                    non_regular: grp.non_regular,
                    localized: BTreeMap::new(),
                    adult: grp.adult,
                };
                result.targets.push(((pack.priority, order), target));
                order += 1;

                for label in grp.match_groups {
                    let folded = crate::normalization::fold(&label);
                    if !folded.is_empty() {
                        result.folded_groups.entry((source, folded)).or_insert(pos);
                    }
                    result
                        .exact
                        .entry((source, ExactField::Group))
                        .or_default()
                        .entry(label)
                        .or_insert(pos);
                }
            }
        }
        result
    }

    pub fn lookup(&self, slot: u32, id: &str, name: &str, folded: &str) -> Option<(Rank, &Target)> {
        let exact = [
            (Some(slot), ExactField::ChannelId, id),
            (Some(slot), ExactField::Name, name),
            (None, ExactField::ChannelId, id),
            (None, ExactField::Name, name),
        ]
        .into_iter()
        .filter_map(|(source, field, text)| self.exact.get(&(source, field))?.get(text))
        .min_by_key(|&&i| self.targets[i].0);

        let hit = exact
            .or_else(|| {
                if self.canonical.is_empty() {
                    return None;
                }
                let canon = crate::fingerprint::channel_label(folded);
                let mut key = (Some(slot), canon);
                let scoped = self.canonical.get(&key);
                key.0 = None;
                scoped
                    .into_iter()
                    .chain(self.canonical.get(&key))
                    .min_by_key(|&&i| self.targets[i].0)
            })
            .or_else(|| {
                if self.normalized.is_empty() {
                    return None;
                }
                let (norm, is_4k) = channel_key(folded);
                let mut key = (Some(slot), norm, is_4k);
                let scoped = self.normalized.get(&key);
                key.0 = None;
                scoped
                    .into_iter()
                    .chain(self.normalized.get(&key))
                    .min_by_key(|&&i| self.targets[i].0)
            });

        hit.map(|&i| (self.targets[i].0, &self.targets[i].1))
    }

    /// Match a user-authored group rule by exact or folded group name.
    /// Group rules classify channels into a region/provider without merging their identities.
    pub fn lookup_group(&self, slot: u32, group: &str) -> Option<(Rank, &Target)> {
        if group.is_empty() {
            return None;
        }
        let exact = [
            (Some(slot), ExactField::Group, group),
            (None, ExactField::Group, group),
        ]
        .into_iter()
        .filter_map(|(source, field, text)| self.exact.get(&(source, field))?.get(text))
        .min_by_key(|&&i| self.targets[i].0);
        let hit = exact.or_else(|| {
            if self.folded_groups.is_empty() {
                return None;
            }
            let folded = crate::normalization::fold(group);
            let mut key = (Some(slot), folded);
            let scoped = self.folded_groups.get(&key);
            key.0 = None;
            scoped
                .into_iter()
                .chain(self.folded_groups.get(&key))
                .min_by_key(|&&i| self.targets[i].0)
        });
        hit.map(|&i| (self.targets[i].0, &self.targets[i].1))
    }
}

pub fn insert_candidate(packs: &mut Vec<Pack>, bundle: Bundle) {
    if let Some(existing) = packs.iter_mut().find(|pack| pack.bundle.id == bundle.id) {
        existing.bundle = bundle;
    } else {
        let priority = packs.last().map_or(0, |pack| pack.priority + 1);
        packs.push(Pack {
            bundle,
            enabled: true,
            priority,
        });
    }
}

pub(crate) const ORDINARY_CHANNEL_RULES: &str = "ordinary_channel_rules_enabled";
pub(crate) const SUPPLEMENTAL_CHANNEL_RULES: &str = "supplemental_channel_rules_enabled";

#[derive(Serialize)]
pub(crate) struct BuiltinChannelRules {
    pub ordinary: bool,
    pub supplemental: bool,
}

impl Catalog {
    pub(crate) fn builtin_channel_rules(&self) -> rusqlite::Result<BuiltinChannelRules> {
        let enabled = |key| {
            self.0.query_row(
                "SELECT COALESCE((SELECT value='1' FROM preferences WHERE key=?1),1)",
                [key],
                |row| row.get(0),
            )
        };
        Ok(BuiltinChannelRules {
            ordinary: enabled(ORDINARY_CHANNEL_RULES)?,
            supplemental: enabled(SUPPLEMENTAL_CHANNEL_RULES)?,
        })
    }

    pub fn rule_packs(&self) -> rusqlite::Result<Vec<Pack>> {
        let mut query = self
            .0
            .prepare("SELECT document, enabled, priority FROM rule_packs ORDER BY priority, id")?;
        let rows = query.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
        })?;
        rows.map(|row| {
            let (text, enabled, priority) = row?;
            let bundle = serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            Ok(Pack {
                bundle,
                enabled,
                priority,
            })
        })
        .collect()
    }

    pub fn install_rules(&self, bundle: &Bundle) -> rusqlite::Result<()> {
        let text = serde_json::to_string(bundle).expect("serializable rule bundle");
        self.0.execute(
            "INSERT INTO rule_packs VALUES (?1, ?2, 1, (SELECT COALESCE(MAX(priority)+1, 0) FROM rule_packs))
             ON CONFLICT(id) DO UPDATE SET document=excluded.document",
            params![bundle.id, text],
        )?;
        Ok(())
    }

    pub fn set_rules_enabled(&self, id: &str, enabled: bool) -> rusqlite::Result<()> {
        self.0.execute(
            "UPDATE rule_packs SET enabled=?2 WHERE id=?1",
            params![id, enabled],
        )?;
        Ok(())
    }

    pub fn remove_rules(&self, id: &str) -> rusqlite::Result<()> {
        self.0.execute("DELETE FROM rule_packs WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn move_rules(&self, id: &str, up: bool) -> rusqlite::Result<()> {
        let packs = self.rule_packs()?;
        let Some(index) = packs.iter().position(|pack| pack.bundle.id == id) else {
            return Ok(());
        };
        let other = if up {
            index.checked_sub(1)
        } else {
            (index + 1 < packs.len()).then_some(index + 1)
        };
        let Some(other) = other else {
            return Ok(());
        };
        self.0.execute(
            "UPDATE rule_packs SET priority=?2 WHERE id=?1",
            params![packs[index].bundle.id, packs[other].priority],
        )?;
        self.0.execute(
            "UPDATE rule_packs SET priority=?2 WHERE id=?1",
            params![packs[other].bundle.id, packs[index].priority],
        )?;
        Ok(())
    }
}
