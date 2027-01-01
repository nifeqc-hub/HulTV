use super::{Bundle, Field, Mode, Presentation, Target, fold};
use crate::programme_resources::Resources;
use aho_corasick::AhoCorasick;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

struct Claim {
    target: usize,
    field: Field,
    mode: Mode,
    length: usize,
}

pub(crate) struct Matcher {
    targets: Vec<Target>,
    excludes: Vec<Vec<String>>,
    exact_map: [HashMap<String, Option<usize>>; 4],
    has_pattern_claims: [bool; 4],
    automaton: Option<AhoCorasick>,
    claims: Vec<Vec<Claim>>,
    scoped: HashMap<u128, crate::builtin::ScheduleRules<usize>>,
}

// A row borrows its raw fields. Fold each field at most once and only if a
// matcher actually consults it. Never put subtitle/description data in the title cache.
pub(crate) struct Evidence<'a> {
    pub title: &'a str,
    subtitle: &'a str,
    description: &'a str,
    folded_subtitle: OnceCell<String>,
    folded_description: OnceCell<String>,
}

impl<'a> Evidence<'a> {
    pub fn new(title: &'a str, subtitle: &'a str, description: &'a str) -> Self {
        Self {
            title,
            subtitle,
            description,
            folded_subtitle: OnceCell::new(),
            folded_description: OnceCell::new(),
        }
    }

    pub fn subtitle(&self) -> &str {
        self.folded_subtitle.get_or_init(|| fold(self.subtitle))
    }

    fn description(&self) -> &str {
        self.folded_description
            .get_or_init(|| fold(self.description))
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static MATCH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static COMPILES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Matcher {
    pub(super) fn compile(bundle: &Bundle) -> Result<Self, &'static str> {
        Self::from_bundle(bundle, true)
    }

    pub(super) fn from_bundle(bundle: &Bundle, index_rules: bool) -> Result<Self, &'static str> {
        #[cfg(test)]
        if index_rules {
            COMPILES.with(|n| n.set(n.get() + 1));
        }
        let categories: HashMap<_, _> = bundle
            .categories
            .iter()
            .map(|item| {
                (
                    item.id.as_str(),
                    (
                        item,
                        std::sync::Arc::<str>::from(item.path.join(" \u{2192} ")),
                    ),
                )
            })
            .collect();
        let mut targets = Vec::new();
        let mut excludes = Vec::new();
        let mut exact_map = std::array::from_fn(|_| HashMap::new());
        let mut has_pattern_claims = [false; 4];
        let mut indices = HashMap::new();
        let mut patterns = Vec::new();
        let mut claims: Vec<Vec<Claim>> = Vec::new();
        let mut scoped = HashMap::<u128, crate::builtin::ScheduleRules<usize>>::new();
        for rule in &bundle.programmes {
            let (category, path) = categories
                .get(rule.category.as_str())
                .ok_or("invalidProgrammeRules")?;
            let target = targets.len();
            targets.push(Target {
                id: format!("programme:{}/{}", bundle.id, rule.id),
                name: rule.name.clone(),
                language: rule.language.clone(),
                resources: std::sync::Arc::new(Resources {
                    descriptions: rule.descriptions.clone(),
                    cover: rule.cover.clone(),
                    background: rule.background.clone(),
                    category: category.background.clone(),
                }),
                category: path.clone(),
                discovery: rule.discovery.clone().map(std::sync::Arc::new),
                hide_description: category.sports && rule.presentation == Presentation::Event,
                is_event: rule.presentation == Presentation::Event,
            });
            excludes.push(rule.matcher.exclude.iter().map(|s| fold(s)).collect());
            if !index_rules {
                continue;
            }
            let m = &rule.matcher;
            let effective_exact: &[String] = if m.has_terms() {
                &m.exact
            } else {
                std::slice::from_ref(&rule.name)
            };
            if !m.channels.is_empty() {
                for channel in &m.channels {
                    let station = crate::builtin::station_group(&fold(channel));
                    let rules = scoped.entry(station).or_default();
                    for (mode, terms) in [effective_exact, &m.prefix, &m.contains]
                        .into_iter()
                        .enumerate()
                    {
                        for title in terms {
                            if rules
                                .insert(mode, &fold(title), target)
                                .is_some_and(|old| old != target)
                            {
                                return Err("invalidProgrammeRules");
                            }
                        }
                    }
                }
                continue;
            }
            let fields = m.effective_fields();
            let mut seen_exact = HashSet::new();
            let mut seen_mode = HashSet::new();
            for (mode, terms) in [
                (Mode::Exact, effective_exact),
                (Mode::Prefix, &m.prefix),
                (Mode::Contains, &m.contains),
            ] {
                for raw_text in terms {
                    let text = fold(raw_text);
                    if seen_exact.insert(text.clone()) {
                        for &field in fields {
                            exact_map[field as usize]
                                .entry(text.clone())
                                .and_modify(|existing| {
                                    if *existing != Some(target) {
                                        *existing = None;
                                    }
                                })
                                .or_insert(Some(target));
                        }
                    }
                    if mode != Mode::Exact && seen_mode.insert((mode as u8, text.clone())) {
                        let length = text.chars().count();
                        let index = *indices.entry(text.clone()).or_insert_with(|| {
                            let index = patterns.len();
                            patterns.push(text);
                            claims.push(Vec::new());
                            index
                        });
                        for &field in fields {
                            has_pattern_claims[field as usize] = true;
                            claims[index].push(Claim {
                                target,
                                field,
                                mode,
                                length,
                            });
                        }
                    }
                }
            }
        }
        let automaton = if patterns.is_empty() {
            None
        } else {
            Some(AhoCorasick::new(&patterns).map_err(|_| "programmeRuleLimit")?)
        };
        Ok(Self {
            targets,
            excludes,
            exact_map,
            has_pattern_claims,
            automaton,
            claims,
            scoped,
        })
    }

    pub fn title_only(&self) -> bool {
        self.scoped.is_empty()
            && [
                Field::Subtitle,
                Field::Description,
                Field::ChannelOriginalName,
            ]
            .into_iter()
            .all(|field| self.exact_map[field as usize].is_empty())
    }

    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    pub fn can_match_station(&self, station: u128) -> bool {
        self.scoped.contains_key(&station) || self.exact_map.iter().any(|map| !map.is_empty())
    }

    pub(crate) fn ascii_word_boundary(text: &str, start: usize, end: usize) -> bool {
        let bytes = text.as_bytes();
        if start < bytes.len()
            && bytes[start].is_ascii_alphanumeric()
            && start > 0
            && bytes[start - 1].is_ascii_alphanumeric()
        {
            return false;
        }
        if end > 0
            && bytes[end - 1].is_ascii_alphanumeric()
            && end < bytes.len()
            && bytes[end].is_ascii_alphanumeric()
        {
            return false;
        }
        true
    }

    fn is_excluded(&self, target: usize, title: &str) -> bool {
        self.excludes[target]
            .iter()
            .any(|word| title.contains(word))
    }

    pub fn resolve(
        &self,
        airing: &Evidence,
        original_name: &str,
        station: u128,
    ) -> Option<&Target> {
        #[cfg(test)]
        MATCH_CALLS.with(|n| n.set(n.get() + 1));
        if let Some(rules) = self.scoped.get(&station)
            && let Some(index) = rules.resolve(airing.title, |index| self.targets[index].is_event)
            && !self.is_excluded(index, airing.title)
        {
            return Some(&self.targets[index]);
        }
        // All prefix and contains claims have exact-map entries too.
        let fields = [
            Field::Title,
            Field::Subtitle,
            Field::Description,
            Field::ChannelOriginalName,
        ]
        .map(|field| {
            let text = if self.exact_map[field as usize].is_empty() {
                ""
            } else {
                match field {
                    Field::Title => airing.title,
                    Field::Subtitle => airing.subtitle(),
                    Field::Description => airing.description(),
                    Field::ChannelOriginalName => original_name,
                }
            };
            (field, text)
        });
        let unwrapped_title = crate::fixtures::strip_title_wrapper(airing.title);
        // Fast O(1) exact-match path across all fields (strength = 2, prefer longest).
        let mut best_exact: Option<(usize, usize)> = None;
        let mut exact_ambiguous = false;
        for (field, text) in fields {
            if text.is_empty() {
                continue;
            }
            let alt = if field == Field::Title { unwrapped_title } else { None };
            for candidate in [Some(text), alt].into_iter().flatten() {
                if let Some(entry) = self.exact_map[field as usize].get(candidate) {
                    let len = candidate.chars().count();
                    match *entry {
                        None => {
                            if best_exact.is_none_or(|(best_len, _)| len >= best_len) {
                                best_exact = Some((len, usize::MAX));
                                exact_ambiguous = true;
                            }
                        }
                        Some(target) => match best_exact {
                            None => {
                                best_exact = Some((len, target));
                                exact_ambiguous = false;
                            }
                            Some((best_len, _)) if len > best_len => {
                                best_exact = Some((len, target));
                                exact_ambiguous = false;
                            }
                            Some((best_len, old_target)) if len == best_len && old_target != target => {
                                exact_ambiguous = true;
                            }
                            _ => {}
                        },
                    }
                }
            }
        }
        if let Some((_, target)) = best_exact {
            return (!exact_ambiguous && !self.is_excluded(target, airing.title))
                .then(|| &self.targets[target]);
        }
        let Some(automaton) = &self.automaton else {
            return None;
        };
        let mut best = None;
        let mut ambiguous = false;
        for (field, text) in fields {
            if text.is_empty() || !self.has_pattern_claims[field as usize] {
                continue;
            }
            let alt = if field == Field::Title { unwrapped_title } else { None };
            for candidate in [Some(text), alt].into_iter().flatten() {
                for found in automaton.find_overlapping_iter(candidate) {
                    if !Self::ascii_word_boundary(candidate, found.start(), found.end()) {
                        continue;
                    }
                    for claim in &self.claims[found.pattern().as_usize()] {
                        if claim.field != field || self.is_excluded(claim.target, airing.title) {
                            continue;
                        }
                        let strength: u8 = match claim.mode {
                            Mode::Exact => continue,
                            Mode::Prefix if found.start() != 0 => continue,
                            Mode::Prefix => 2,
                            Mode::Contains => 1,
                        };
                        let score = (strength, claim.length);
                        match best {
                            None => best = Some((score, claim.target)),
                            Some((old, _)) if score > old => {
                                best = Some((score, claim.target));
                                ambiguous = false;
                            }
                            Some((old, target)) if score == old && target != claim.target => {
                                ambiguous = true
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        best.filter(|_| !ambiguous)
            .map(|(_, index)| &self.targets[index])
    }
}
