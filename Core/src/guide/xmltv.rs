use chrono::{FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use flate2::read::MultiGzDecoder;
use quick_xml::{
    Reader, XmlVersion,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event},
};
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

const MAX_INPUT: u64 = 32 * 1024 * 1024;
const MAX_XML: u64 = 192 * 1024 * 1024;
const MAX_FIELD: usize = 16 * 1024;

pub(crate) enum Record {
    Station {
        id: String,
        name: String,
        aliases: Vec<String>,
    },
    Airing(Airing),
}

#[derive(Default)]
pub(crate) struct Airing {
    pub station: String,
    pub start: i64,
    pub stop: Option<i64>,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub search_tags: String,
    pub event: Option<(String, String)>,
    conflicting_event: bool,
}

enum Draft {
    Station {
        id: String,
        name: String,
        aliases: Vec<String>,
    },
    Airing(Option<Airing>),
}

enum Field {
    Name,
    Title,
    Subtitle,
    Description,
    SearchTag,
    Episode(String),
}

fn attribute(tag: &BytesStart<'_>, key: &str) -> Result<Option<String>, &'static str> {
    for item in tag.attributes() {
        let item = item.map_err(|_| "invalidGuide")?;
        if item.key.as_ref() == key {
            let value = item
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|_| "invalidGuide")?;
            if value.len() > 512 {
                return Err("guideLimit");
            }
            return Ok(Some(value.trim().to_owned()));
        }
    }
    Ok(None)
}

fn datetime(value: &str) -> Option<i64> {
    let mut fields = value.split_ascii_whitespace();
    let digits = fields.next()?;
    let zone = fields.next().unwrap_or("UTC");
    if fields.next().is_some()
        || !matches!(digits.len(), 12 | 14)
        || !digits.bytes().all(|value| value.is_ascii_digit())
    {
        return None;
    }
    let number = |from, to| digits.get(from..to)?.parse::<u32>().ok();
    let date = NaiveDate::from_ymd_opt(digits[..4].parse().ok()?, number(4, 6)?, number(6, 8)?)?;
    let time =
        NaiveTime::from_hms_opt(number(8, 10)?, number(10, 12)?, number(12, 14).unwrap_or(0))?;
    let offset = match zone {
        "UTC" | "GMT" | "Z" => FixedOffset::east_opt(0)?,
        zone if zone.len() == 5 && zone.as_bytes()[1..].iter().all(u8::is_ascii_digit) => {
            let sign = match zone.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hours = zone[1..3].parse::<i32>().ok()?;
            let minutes = zone[3..5].parse::<i32>().ok()?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            FixedOffset::east_opt(sign * (hours * 3600 + minutes * 60))?
        }
        _ => return None,
    };
    let local = NaiveDateTime::new(date, time);
    offset
        .from_local_datetime(&local)
        .single()
        .map(|dt| dt.timestamp())
}

fn draft(tag: &BytesStart<'_>) -> Result<Option<Draft>, &'static str> {
    match tag.name().as_ref() {
        "channel" => {
            let id = attribute(tag, "id")?
                .filter(|id| !id.is_empty())
                .ok_or("invalidGuide")?;
            Ok(Some(Draft::Station {
                id,
                name: String::new(),
                aliases: Vec::new(),
            }))
        }
        "programme" => {
            let station = attribute(tag, "channel")?.filter(|id| !id.is_empty());
            let start = attribute(tag, "start")?.as_deref().and_then(datetime);
            let stop = attribute(tag, "stop")?;
            let parsed_stop = stop.as_deref().and_then(datetime);
            let airing = station.zip(start).and_then(|(station, start)| {
                if stop.is_some() && !parsed_stop.is_some_and(|stop| stop > start) {
                    return None;
                }
                Some(Airing {
                    station,
                    start,
                    stop: parsed_stop,
                    ..Airing::default()
                })
            });
            Ok(Some(Draft::Airing(airing)))
        }
        _ => Ok(None),
    }
}

fn field(tag: &BytesStart<'_>, draft: Option<&Draft>) -> Result<Option<Field>, &'static str> {
    Ok(match (tag.name().as_ref(), draft) {
        ("display-name", Some(Draft::Station { .. })) => Some(Field::Name),
        ("title", Some(Draft::Airing(Some(_)))) => Some(Field::Title),
        ("sub-title", Some(Draft::Airing(Some(_)))) => Some(Field::Subtitle),
        ("desc", Some(Draft::Airing(Some(_)))) => Some(Field::Description),
        ("language" | "orig-language" | "country" | "category", Some(Draft::Airing(Some(_)))) => {
            Some(Field::SearchTag)
        }
        ("episode-num", Some(Draft::Airing(Some(_)))) => {
            attribute(tag, "system")?.map(Field::Episode)
        }
        _ => None,
    })
}

fn assign(draft: &mut Draft, field: Field, content: String) {
    let content = content.trim();
    if content.is_empty() {
        return;
    }
    match (draft, field) {
        (Draft::Station { name, aliases, .. }, Field::Name) => {
            if name.is_empty() {
                *name = content.to_owned();
            } else if aliases.len() < 8
                && content.len() <= 256
                && name != content
                && content.chars().any(char::is_alphabetic)
                && !content.contains("://")
                && !aliases.iter().any(|s| s == content)
            {
                // A numbered copy of the same name is a lineup position,
                // not a second station identity.
                let numbered = content.split_once(' ').is_some_and(|(n, rest)| {
                    n.bytes().all(|c| c.is_ascii_digit() || c == b'.') && rest == name
                });
                if !numbered {
                    aliases.push(content.to_owned());
                }
            }
        }
        (Draft::Airing(Some(airing)), field) => match field {
            Field::Title if airing.title.is_empty() => airing.title = content.to_owned(),
            Field::Subtitle if airing.subtitle.is_empty() => airing.subtitle = content.to_owned(),
            Field::Description if airing.description.is_empty() => {
                airing.description = content.to_owned()
            }
            Field::SearchTag => {
                // Search hints only. Never treat a translated title's lang attribute
                // or the interface locale as proof of the broadcast language.
                if content.len() <= 80
                    && airing.search_tags.len() + content.len() < 256
                    && !content.chars().any(char::is_control)
                    && !content.contains("://")
                {
                    if !airing.search_tags.is_empty() {
                        airing.search_tags.push(' ');
                    }
                    airing.search_tags.push_str(content);
                }
            }
            Field::Episode(system) => {
                let reliable = match system.as_str() {
                    "event-id" => true,
                    "dd_progid" => {
                        (content.starts_with("EP") || content.starts_with("SP"))
                            && content.len() >= 6
                            && content[2..].chars().all(|c| c.is_ascii_digit() || c == '.')
                    }
                    "thetvdb.com" => content.strip_prefix("episode/").is_some_and(|id| {
                        !id.is_empty() && id.bytes().all(|value| value.is_ascii_digit())
                    }),
                    _ => false,
                };
                if reliable && content.len() <= 256 {
                    let value = (system, content.to_owned());
                    if let Some(old) = &airing.event {
                        if old.0 == value.0 && *old != value {
                            airing.conflicting_event = true;
                        }
                        // A provider's explicit event identifier takes priority within its feed.
                        if value.0 == "event-id" && old.0 != value.0 {
                            airing.event = Some(value);
                        }
                    } else {
                        airing.event = Some(value);
                    }
                }
            }
            _ => {}
        },
        _ => {}
    }
}

pub(crate) struct ParseSummary {
    pub skipped: usize,
    pub airings: usize,
}

// The platform owns the immutable download until import returns. Hash in
// bounded chunks before taking SQLite's write lock, even for gzip input.
pub(crate) fn file_digest(
    path: &Path,
    cancelled: &impl Fn() -> bool,
) -> Result<[u8; 32], &'static str> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(path).map_err(|_| "guideUnreadable")?;
    let mut hash = Sha256::new().chain_update(b"xmltv-v2");
    let mut total = 0;
    let mut buffer = [0u8; 32768];
    loop {
        if cancelled() {
            return Err("guideCancelled");
        }
        let n = file.read(&mut buffer).map_err(|_| "guideUnreadable")?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        total += n as u64;
        if total > MAX_INPUT {
            return Err("guideLimit");
        }
        hash.update(&buffer[..n]);
    }
}

pub(crate) fn read_file(
    path: &Path,
    emit: impl FnMut(Record) -> Result<(), &'static str>,
) -> Result<ParseSummary, &'static str> {
    let input = File::open(path).map_err(|_| "guideUnreadable")?;
    if input.metadata().map_err(|_| "guideUnreadable")?.len() > MAX_INPUT {
        return Err("guideLimit");
    }
    let mut input = BufReader::new(input);
    let gzip = input
        .fill_buf()
        .map_err(|_| "guideUnreadable")?
        .starts_with(&[0x1f, 0x8b]);
    let input: Box<dyn Read> = if gzip {
        Box::new(MultiGzDecoder::new(input))
    } else {
        Box::new(input)
    };
    let mut limited = input.take(MAX_XML + 1);
    let result = parse(BufReader::new(&mut limited), emit);
    if limited.limit() == 0 {
        return Err("guideLimit");
    }
    result
}

pub(crate) fn parse(
    input: impl BufRead,
    mut emit: impl FnMut(Record) -> Result<(), &'static str>,
) -> Result<ParseSummary, &'static str> {
    let mut reader = Reader::from_reader(input);
    let mut scratch = Vec::new();
    let mut depth = 0;
    let mut has_root = false;
    let mut item = None;
    let mut capture: Option<(Field, String)> = None;
    let mut station_count = 0;
    let mut programmes = 0;
    let mut airings = 0;
    loop {
        let event = reader
            .read_event_into(&mut scratch)
            .map_err(|_| "invalidGuide")?;
        match event {
            Event::Start(tag) => {
                match depth {
                    0 if has_root || tag.name().as_ref() != "tv" => return Err("invalidGuide"),
                    0 => has_root = true,
                    1 => {
                        item = draft(&tag)?;
                        match item {
                            Some(Draft::Station { .. }) => station_count += 1,
                            Some(Draft::Airing(_)) => programmes += 1,
                            None => {}
                        }
                    }
                    2 => capture = field(&tag, item.as_ref())?.map(|value| (value, String::new())),
                    _ => {}
                }
                depth += 1;
                if depth > 24 || station_count > 20_000 || programmes > 250_000 {
                    return Err("guideLimit");
                }
            }
            Event::Empty(tag) if depth == 1 => match draft(&tag)? {
                Some(Draft::Station { id, name, aliases }) => {
                    station_count += 1;
                    if station_count > 20_000 {
                        return Err("guideLimit");
                    }
                    emit(Record::Station { id, name, aliases })?;
                }
                Some(Draft::Airing(_)) => {
                    programmes += 1;
                    if programmes > 250_000 {
                        return Err("guideLimit");
                    }
                }
                None => {}
            },
            Event::End(_) => {
                if depth == 0 {
                    return Err("invalidGuide");
                }
                depth -= 1;
                if depth == 2 {
                    if let (Some(draft), Some((field, content))) = (item.as_mut(), capture.take()) {
                        assign(draft, field, content);
                    }
                } else if depth == 1 {
                    match item.take() {
                        Some(Draft::Station { id, name, aliases }) => {
                            emit(Record::Station { id, name, aliases })?
                        }
                        Some(Draft::Airing(Some(mut airing))) if !airing.title.is_empty() => {
                            if airing.conflicting_event {
                                airing.event = None;
                            }
                            emit(Record::Airing(airing))?;
                            airings += 1;
                        }
                        _ => {}
                    }
                }
            }
            Event::Text(text) => {
                let text = text.xml10_content();
                if depth == 0 && !text.trim().is_empty() {
                    return Err("invalidGuide");
                }
                if let Some((_, content)) = capture.as_mut() {
                    content.push_str(&text);
                }
            }
            Event::CData(text) => {
                if let Some((_, content)) = capture.as_mut() {
                    content.push_str(&text.xml10_content());
                }
            }
            Event::GeneralRef(reference) => {
                let symbol = reference.as_ref();
                let character = reference.resolve_char_ref().map_err(|_| "invalidGuide")?;
                if let Some(value) = character {
                    if let Some((_, content)) = capture.as_mut() {
                        content.push(value);
                    }
                } else {
                    let value = resolve_predefined_entity(symbol).ok_or("invalidGuide")?;
                    if let Some((_, content)) = capture.as_mut() {
                        content.push_str(value);
                    }
                }
            }
            Event::DocType(declaration) => {
                if has_root || declaration.as_ref().contains('[') {
                    return Err("invalidGuide");
                }
            }
            Event::Eof => break,
            _ => {}
        }
        if scratch.len() > 1024 * 1024
            || capture
                .as_ref()
                .is_some_and(|(_, content)| content.len() > MAX_FIELD)
        {
            return Err("guideLimit");
        }
        scratch.clear();
    }
    if !has_root || depth != 0 || airings == 0 {
        return Err("invalidGuide");
    }
    Ok(ParseSummary {
        skipped: programmes - airings,
        airings,
    })
}
