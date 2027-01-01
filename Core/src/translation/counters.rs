// Japanese news captions often use Arabic digits where the Chinese translator
// writes a counter in Han characters. Compare complete expressions only.
// Keep both the original caption and the model's translation unchanged.
use serde::Deserialize;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

#[derive(Deserialize)]
struct LaneRules {
    per_side: String,
    lane_word: String,
    valid_suffixes: String,
    excluded: Vec<String>,
    units: Vec<String>,
    directions: Vec<String>,
    links: Vec<String>,
    road_articles: Vec<String>,
    road_word: String,
    road_clause_stops: String,
}

#[derive(Deserialize)]
struct AbstractArticleRules {
    articles: Vec<String>,
    verbs: Vec<String>,
    de: String,
    enumeration_comma: String,
    nouns: Vec<String>,
    end_punct: String,
}

#[derive(Deserialize)]
struct NewYearRules {
    marker: String,
    one_year: String,
    year_char: String,
    replacements: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct AgePeopleRules {
    persons: Vec<String>,
    at_the_time: String,
    decade_of: String,
    person_suffix: String,
    two_years_ago_prefix: String,
    two_years_ago_zh: Vec<String>,
    age_suffixes: Vec<String>,
    ten_age_suffixes: Vec<String>,
    indefinite_articles: Vec<String>,
    person_units: Vec<String>,
    ordinal_char: String,
}

#[derive(Deserialize)]
struct DollarRules {
    yi_chars: String,
    wan_chars: String,
    million_usd: Vec<String>,
    scale_units: Vec<String>,
}

#[derive(Deserialize)]
struct CalendarRules {
    year_month_template: String,
    month_year_template: String,
    month_day_template: String,
    full_date_template: String,
    month_template: String,
    over_people_templates: Vec<String>,
    age_units: Vec<String>,
}

#[derive(Deserialize)]
struct HeadcountRules {
    wan: String,
    person: String,
    one_day_ja: String,
    one_day_zh: Vec<String>,
}

#[derive(Deserialize)]
struct CounterRules {
    ten: String,
    han_digits: String,
    two_han: String,
    two_alts: Vec<String>,
    three_alts: Vec<String>,
    one_han: String,
    compound_chars: String,
    numeric_han: String,
    standalone_forbidden_right: String,
    half_char: String,
    lane: LaneRules,
    abstract_article: AbstractArticleRules,
    new_year: NewYearRules,
    ordinal_groups: Vec<(Vec<String>, Vec<String>)>,
    fraction_ja: String,
    fraction_zh_template: String,
    counter_groups: Vec<(Vec<String>, Vec<String>)>,
    minute_ja_suffix: String,
    minute_zh_units: Vec<String>,
    age_people: AgePeopleRules,
    dollar: DollarRules,
    calendar: CalendarRules,
    headcount: HeadcountRules,
    euro_months: std::collections::HashMap<String, Vec<String>>,
    euro_million_words: Vec<String>,
}

static RULES: LazyLock<CounterRules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("counters-rules.json"))
        .expect("embedded counter validation rules")
});

fn digit(s: &str) -> Option<char> {
    if s == "10" {
        return RULES.ten.chars().next();
    }
    let [n @ b'1'..=b'9'] = s.as_bytes() else {
        return None;
    };
    RULES.han_digits.chars().nth((n - b'1') as usize)
}

fn compound(c: char) -> bool {
    RULES.compound_chars.contains(c)
}

fn standalone(text: &str, unit: &str) -> bool {
    let mut matches = text.match_indices(unit);
    let Some((i, _)) = matches.next() else {
        return false;
    };
    let left = text[..i].trim_end();
    let right = text[i + unit.len()..].trim_start();
    matches.next().is_none()
        && !left.ends_with(compound)
        && !right.starts_with(|c: char| RULES.standalone_forbidden_right.contains(c))
}

// Only a description of the whole road implies a symmetric lane count.
// A closure or a lane being added on one side has different semantics.
pub(super) fn per_direction(source: &str) -> Option<&str> {
    let lane = &RULES.lane;
    let (_, right) = source.split_once(lane.per_side.as_str())?;
    let (count, suffix) = right.split_once(lane.lane_word.as_str())?;
    (digit(count).is_some()
        && (suffix.is_empty() || suffix.starts_with(|c: char| lane.valid_suffixes.contains(c)))
        && source.matches(lane.lane_word.as_str()).count() == 1
        && !lane.excluded.iter().any(|s| source.contains(s.as_str())))
    .then_some(count)
}

// Check the qualifier even when the digit strings are identical.
pub(super) fn lane_count(
    source: &str,
    output: &str,
    src: &[String],
    dst: &[String],
) -> Option<bool> {
    let lane = &RULES.lane;
    let [n] = src else { return None };
    if !source.contains(lane.per_side.as_str()) {
        return None;
    }
    let source: String = source.nfkc().collect();
    let count = per_direction(&source)?;
    let han = digit(count)?;
    if n != count || (!dst.is_empty() && dst != src) {
        return Some(false);
    }
    let output: String = output.nfkc().collect();
    let two_han = RULES.two_han.chars().next().unwrap();
    Some(lane.directions.iter().any(|direction| {
        let Some((before, right)) = output.split_once(direction.as_str()) else {
            return false;
        };
        let right = lane
            .links
            .iter()
            .find_map(|link| right.strip_prefix(link.as_str()))
            .unwrap_or(right);
        let Some(after) = right
            .strip_prefix(count)
            .or_else(|| right.strip_prefix(han))
            .or_else(|| {
                (han == two_han)
                    .then(|| {
                        RULES
                            .two_alts
                            .iter()
                            .find_map(|alt| right.strip_prefix(alt.as_str()))
                    })
                    .flatten()
            })
        else {
            return false;
        };
        let Some(tail) = lane
            .units
            .iter()
            .find_map(|unit| after.strip_prefix(unit.as_str()))
        else {
            return false;
        };
        let numeric = |c: char| c.is_ascii_digit() || RULES.numeric_han.contains(c);
        // An indefinite article on the road does not add a second lane count.
        let extra_numbers = |text: &str| {
            for article in &lane.road_articles {
                if let Some((prefix, rest)) = text.split_once(article.as_str())
                    && let Some((description, _)) = rest.split_once(lane.road_word.as_str())
                    && description.chars().count() <= 8
                    && !description.contains(|c: char| lane.road_clause_stops.contains(c))
                {
                    return prefix.contains(numeric) || rest.contains(numeric);
                }
            }
            text.contains(numeric)
        };
        !extra_numbers(before)
            && !extra_numbers(tail)
            && !tail.starts_with(RULES.half_char.as_str())
    }))
}

// In Chinese an indefinite article may introduce an abstract description.
// Only accept it after the actual duration was matched, with a governing
// verb, an attributive phrase and a complete abstract noun at a boundary.
// Never discard an unqualified classifier (a person, month, object, etc.).
fn abstract_article(remainder: &str) -> bool {
    let aa = &RULES.abstract_article;
    let Some((left, right)) = aa
        .articles
        .iter()
        .find_map(|a| remainder.split_once(a.as_str()))
    else {
        return false;
    };
    if !aa.verbs.iter().any(|v| left.ends_with(v.as_str())) {
        return false;
    }
    let Some((description, noun)) = right.split_once(aa.de.as_str()) else {
        return false;
    };
    let enum_comma = aa.enumeration_comma.chars().next().unwrap();
    let numeric = |c: char| compound(c) || c.is_numeric();
    (2..=12).contains(&description.chars().count())
        && description
            .chars()
            .all(|c| (matches!(c, '\u{3400}'..='\u{9fff}') || c == enum_comma) && !numeric(c))
        && !left.contains(numeric)
        && aa.nouns.iter().any(|head| {
            noun.strip_prefix(head.as_str()).is_some_and(|suffix| {
                suffix
                    .trim_matches(|c: char| aa.end_punct.contains(c))
                    .is_empty()
            })
        })
}

pub(super) fn equivalent(source: &str, output: &str, numbers: &[String]) -> bool {
    let r = &*RULES;
    let source: String = source.nfkc().collect();
    let mut output: String = output.nfkc().collect();
    if source.contains(r.new_year.marker.as_str()) && source.contains(r.new_year.one_year.as_str())
    {
        // A greeting can mention both a duration and the new year.
        for (from, to) in &r.new_year.replacements {
            output = output.replacen(from.as_str(), to.as_str(), 1);
        }
    }
    let no_other_numerals = |expr: &str| {
        if !standalone(&output, expr) {
            return false;
        }
        let rest = output.replacen(expr, " ", 1);
        !rest.contains(|c: char| r.numeric_han.contains(c))
            || (expr.ends_with(r.new_year.year_char.as_str()) && abstract_article(&rest))
    };
    let two_han = r.two_han.chars().next().unwrap();
    match numbers {
        [n] => {
            let Some(han) = digit(n) else { return false };
            if let Some(zh_templates) = r.ordinal_groups.iter().find_map(|(ja_suffixes, zh)| {
                ja_suffixes
                    .iter()
                    .any(|s| standalone(&source, &format!("{n}{s}")))
                    .then_some(zh.as_slice())
            }) {
                let han_str = han.to_string();
                return zh_templates
                    .iter()
                    .any(|tpl| no_other_numerals(&tpl.replace("{han}", &han_str)));
            }
            let units: Option<&[String]> = r
                .counter_groups
                .iter()
                .find_map(|(ja_units, zh_units)| {
                    ja_units
                        .iter()
                        .any(|u| standalone(&source, &format!("{n}{u}")))
                        .then_some(zh_units.as_slice())
                })
                .or_else(|| {
                    (!source.contains(&format!("{n}{}", r.fraction_ja))
                        && standalone(&source, &format!("{n}{}", r.minute_ja_suffix)))
                    .then_some(r.minute_zh_units.as_slice())
                });
            let Some(units) = units else { return false };
            units.iter().any(|unit| {
                no_other_numerals(&format!("{han}{unit}"))
                    || (han == two_han
                        && r.two_alts
                            .iter()
                            .any(|alt| no_other_numerals(&format!("{alt}{unit}"))))
            })
        }
        [den, num] => {
            let (Some(d), Some(n)) = (digit(den), digit(num)) else {
                return false;
            };
            let target = r
                .fraction_zh_template
                .replace("{d}", &d.to_string())
                .replace("{n}", &n.to_string());
            standalone(&source, &format!("{den}{}{num}", r.fraction_ja))
                && no_other_numerals(&target)
        }
        _ => false,
    }
}

// Preserve an age band, a head count, and a relative year even when
// the Chinese caption writes one count in Han characters.
pub(super) fn age_and_people(source: &str, output: &str, numbers: &[String]) -> Option<bool> {
    let ap = &RULES.age_people;
    let [decade, count] = numbers else {
        return None;
    };
    let source: String = source.nfkc().collect();
    let person_count = digit(count)?;
    if decade.len() != 2
        || !decade.ends_with('0')
        || decade.starts_with('0')
        || !ap.persons.iter().any(|person| {
            source.contains(&format!(
                "{}{decade}{}{person}",
                ap.at_the_time, ap.decade_of
            ))
        })
        || !standalone(&source, &format!("{count}{}", ap.person_suffix))
    {
        return None;
    }
    let mut output: String = output.nfkc().collect();
    if source.starts_with(ap.two_years_ago_prefix.as_str()) {
        let year = ap
            .two_years_ago_zh
            .iter()
            .find(|year| standalone(&output, year.as_str()));
        let Some(year) = year else { return Some(false) };
        output = output.replacen(year.as_str(), "", 1);
    }
    let ten_han = digit(&decade[..1])?;
    let one_han = RULES.one_han.chars().next().unwrap();
    let two_han = RULES.two_han.chars().next().unwrap();
    let mut ages: Vec<String> = ap
        .age_suffixes
        .iter()
        .map(|s| format!("{decade}{s}"))
        .collect();
    if ten_han != one_han {
        for s in &ap.ten_age_suffixes {
            ages.push(format!("{ten_han}{s}"));
        }
    }
    let Some(age) = ages.iter().find(|age| standalone(&output, age)) else {
        return Some(false);
    };
    // Allow an optional singular indefinite article immediately preceding the
    // age band (e.g. a male police officer in his twenties).
    let age_with_article = ap
        .indefinite_articles
        .iter()
        .map(|article| format!("{article}{age}"))
        .find(|phrase| standalone(&output, phrase));
    if let Some(phrase) = age_with_article {
        output = output.replacen(&phrase, "", 1);
    } else {
        output = output.replacen(age, "", 1);
    }
    let mut digits = vec![count.as_str().to_owned(), person_count.to_string()];
    if person_count == two_han {
        digits.extend(RULES.two_alts.iter().cloned());
    }
    let ord_char = ap.ordinal_char.chars().next().unwrap();
    Some(digits.iter().any(|number| {
        ap.person_units.iter().any(|unit| {
            let term = format!("{number}{unit}");
            standalone(&output, &term)
                && !output.replacen(&term, "", 1).contains(|c: char| {
                    c.is_ascii_digit() || compound(c) && c != ord_char && c != '.' && c != '-'
                })
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::super::{Job, same_numbers};

    #[test]
    fn mixed_age_band_and_people_keep_the_year_and_both_quantities() {
        let job = Job::new(
            1,
            1,
            "ja",
            "zh-Hans",
            "おととし、当時20代の男性が上司2人から、",
        )
        .unwrap();
        assert!(same_numbers(
            &job,
            "两年前，当时20多岁的男性遭到两位上司的……"
        ));
        assert!(same_numbers(
            &job,
            "两年前，一名二十多岁的男警官被两名警督告知："
        ));
        for output in [
            "去年，20多岁的男性遭到两位上司的……",
            "两年前，20岁的男性遭到两位上司的……",
            "两年前，20多岁的男性遭到三位上司的……",
            "两年前，20多岁的男性遭到两位上司和一名同事的……",
            "两年前，一名三十多岁的男警官被两名警督告知：",
        ] {
            assert!(!same_numbers(&job, output), "{output}");
        }
    }

    #[test]
    fn abstract_classifiers_do_not_mask_added_quantities() {
        let job = Job::new(1, 1, "ja", "zh-Hans", "3年を経て").unwrap();
        for good in [
            "三年后迎来一个崭新的时代。",
            "經過三年，開啟一個美好的未來！",
            "三年后开创一个和平、稳定的局面",
        ] {
            assert!(same_numbers(&job, good), "{good}");
        }
        for bad in [
            "两年后迎来一个崭新的时代",
            "三年后迎来一个新的年度",
            "三年后迎来一个优秀的学生",
            "三年后迎来一个三十人的时代",
            "三年后迎来一个美好的未来和两名学生",
            "三年后迎来一个月的假期",
            "三年后迎来一个为期一年的时代",
            "三年后迎来一个人",
            "三年半后迎来一个美好的未来",
            "三年中一个美好的未来",
        ] {
            assert!(!same_numbers(&job, bad), "{bad}");
        }
    }

    #[test]
    fn equivalent_japanese_counters_only() {
        for (source, good, bad) in [
            ("1年後に新年", "一年后迎来新的一年", "两年后迎来新的一年"),
            (
                "今年1年と新年",
                "让我们一起告别这一年，迎接新的一年",
                "让我们一起告别两年，迎接新的一年",
            ),
            ("1年の間", "在一年内", "在两年内"),
            ("片側2車線", "各个方向都有两条车道", "双向两条车道"),
            ("片側3車線", "每個方向有三條車道", "每侧两条车道"),
            ("片側2車線の道路", "双向各2条车道的道路", "双向共2条车道"),
            ("片側２車線", "每个方向2条车道", "共有2条车道"),
            (
                "片側2車線の道路",
                "这是一条道路，各个方向都有两条车道",
                "每侧两条车道和一条车道",
            ),
            (
                "現場は片側2車線の見通しがいい道路上です",
                "现场是一条视野开阔的道路，各个方向各设有两条车道。",
                "现场是一条视野开阔的道路，各个方向各设有三条车道。",
            ),
            (
                "片側3車線",
                "这是一条视野开阔的道路，每个方向都有三条车道",
                "一条道路，每侧都有两条车道",
            ),
            ("警官２人が", "两名警官", "三名警官"),
            ("職員2人から", "两位职员", "十二位职员"),
            ("到着の3週間後", "抵達三週後", "抵达三天后"),
            ("3回目の調査", "第三次调查", "十三次调查"),
            ("3分の2を超え", "超过三分之二", "超过二分之三"),
            (
                "今年も残すところあと6日、成田空港は出国のピークを",
                "距离年底仅剩六天，成田机场正值出发高峰期。",
                "距离年底仅剩七天，成田机场正值出发高峰期。",
            ),
            (
                "与党で過半数まで4議席足りません",
                "执政党距离多数席位还差四个席位。",
                "执政党距离多数席位还差五个席位。",
            ),
            ("2時間後に開始", "两小时后开始", "三小时后开始"),
            ("3か月間の調査", "三个月的调查", "四个月的调查"),
            ("5件の事故", "五起事故", "六起事故"),
            ("10日間の休暇", "十天假期", "十一天假期"),
        ] {
            let job = Job::new(1, 1, "ja", "zh-Hans", source).unwrap();
            assert!(same_numbers(&job, good), "{source}");
            assert!(!same_numbers(&job, bad), "{source}");
        }
        for (source, bad) in [
            ("2年生", "两年"),
            ("1年", "十一年"),
            ("1年", "一年半"),
            ("職員2人", "两位数"),
            ("警官2人", "两名警官和三名司机"),
            ("第2人目", "两人"),
            ("2週間", "两周年"),
            ("可決から3週間後。", "在通过后的第三周"),
            ("2人分", "两人"),
            ("2週間半", "两周"),
            ("-2人", "两人"),
            ("2冊", "两个人"),
            ("2人", "两万人"),
            ("2人", "两周"),
            ("5万7000人", "57万人"),
            ("3分の2", "三分之一"),
        ] {
            let job = Job::new(1, 1, "ja", "zh-Hans", source).unwrap();
            assert!(!same_numbers(&job, bad), "{source} {bad}");
        }
    }
}

// Compare a single explicit dollar amount in millions with its exact Chinese
// denomination. Check the scale even if the raw digit groups happen to match.
pub(super) fn dollar_millions(
    source: &str,
    output: &str,
    src: &[String],
    dst: &[String],
) -> Option<bool> {
    let ([n], [reported]) = (src, dst) else {
        return None;
    };
    let value = n.parse::<u32>().ok()?;
    if value == 0 || value.to_string() != *n {
        return None;
    }
    let (before, after) = source.split_once(&format!("${n} million"))?;
    if after.starts_with(char::is_alphanumeric) {
        return None;
    }
    // An explicit foreign currency prefix must not silently become USD.
    let prefix = before.strip_suffix("US").unwrap_or(before);
    if prefix.ends_with(char::is_alphabetic) || prefix.trim_end().ends_with(['-', '−', '+', '$'])
    {
        return None;
    }
    let output: String = output.nfkc().collect();
    let (left, right) = output.split_once(reported)?;
    let right = right.trim_start();
    let dollar = &RULES.dollar;
    let expected = if right.starts_with(|c: char| dollar.yi_chars.contains(c)) {
        let scaled = format!("{}.{:02}", value / 100, value % 100);
        scaled
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    } else if right.starts_with(|c: char| dollar.wan_chars.contains(c)) {
        (u64::from(value) * 100).to_string()
    } else if dollar
        .million_usd
        .iter()
        .any(|u| right.starts_with(u.as_str()))
    {
        return Some(reported == n && !left.trim_end().ends_with(compound));
    } else {
        return Some(false);
    };
    Some(
        !left
            .trim_end()
            .ends_with(|c: char| compound(c) || c == '\u{2212}')
            && dollar
                .scale_units
                .iter()
                .any(|unit| right.starts_with(unit.as_str()))
            && *reported == expected,
    )
}

// Match plain "<N> million" (without a currency sign) translated to Chinese
// wan/yi scale ("20 million" -> "2000 wan"), while rejecting currency fabrication.
pub(super) fn en_scale_millions(
    source: &str,
    output: &str,
    src: &[String],
    dst: &[String],
) -> bool {
    let ([n], [reported]) = (src, dst) else {
        return false;
    };
    let Ok(value) = n.parse::<u32>() else {
        return false;
    };
    if value == 0 || value.to_string() != *n {
        return false;
    }
    let lower = source.to_ascii_lowercase();
    let Some((before, after)) = lower.split_once(&format!("{n} million")) else {
        return false;
    };
    if before.ends_with('$')
        || before.ends_with(char::is_alphanumeric)
        || after.starts_with(char::is_alphanumeric)
    {
        return false;
    }
    let output: String = output.nfkc().collect();
    let Some((left, right)) = output.split_once(reported) else {
        return false;
    };
    let right = right.trim_start();
    let dollar = &RULES.dollar;
    // Do not allow plain "<N> million" to fabricate a USD currency unit.
    if dollar
        .scale_units
        .iter()
        .any(|unit| right.starts_with(unit.as_str()))
    {
        return false;
    }
    let expected = if right.starts_with(|c: char| dollar.yi_chars.contains(c)) {
        let scaled = format!("{}.{:02}", value / 100, value % 100);
        scaled
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    } else if right.starts_with(|c: char| dollar.wan_chars.contains(c)) {
        (u64::from(value) * 100).to_string()
    } else {
        return false;
    };
    !left
        .trim_end()
        .ends_with(|c: char| compound(c) || c == '\u{2212}')
        && *reported == expected
}

fn en_small_word_value(word: &str) -> Option<u32> {
    match word {
        "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        "seven" => Some(7),
        "eight" => Some(8),
        "nine" => Some(9),
        "ten" => Some(10),
        _ => None,
    }
}

// Spoken English word quantities ("one and a half million" -> "150 wan",
// "seven decades" -> "70 years") introduce one Arabic digit group in Chinese.
pub(super) fn en_word_quantities(
    source: &str,
    output: &str,
    src: &[String],
    dst: &[String],
) -> bool {
    if !src.is_empty() {
        return false;
    }
    let [reported] = dst else {
        return false;
    };
    let lower = source.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    let output: String = output.nfkc().collect();
    let Some((left, right)) = output.split_once(reported) else {
        return false;
    };
    if left
        .trim_end()
        .ends_with(|c: char| compound(c) || c == '\u{2212}')
    {
        return false;
    }
    let right = right.trim_start();
    // "<word> and a half million" -> "<w*100 + 50> wan"
    for w in tokens.windows(5) {
        if w[1] == "and"
            && w[2] == "a"
            && w[3] == "half"
            && w[4] == "million"
            && let Some(v) = en_small_word_value(w[0])
            && right.starts_with(|c: char| RULES.dollar.wan_chars.contains(c))
            && *reported == (v * 100 + 50).to_string()
        {
            return true;
        }
    }
    // "<word> decade(s)" -> "<w*10> years"
    for w in tokens.windows(2) {
        if matches!(w[1], "decade" | "decades")
            && let Some(v) = en_small_word_value(w[0])
            && right.starts_with(RULES.new_year.year_char.as_str())
            && *reported == (v * 10).to_string()
        {
            return true;
        }
    }
    false
}

// Convert an integer 1..=99 to all natural Chinese Han spellings (e.g. 2 -> ["二", "两", "兩"], 80 -> ["八十"]).
fn han_number_forms(n: u32) -> Vec<String> {
    let ten = RULES.ten.as_str();
    let two_han = RULES.two_han.chars().next().unwrap();
    let d = |v: u32| -> Option<char> {
        if (1..=9).contains(&v) {
            RULES.han_digits.chars().nth((v - 1) as usize)
        } else {
            None
        }
    };
    match n {
        1..=9 => {
            let mut forms = vec![d(n).unwrap().to_string()];
            if n == 2 {
                for alt in &RULES.two_alts {
                    forms.push(alt.clone());
                }
            } else if n == 3 {
                for alt in &RULES.three_alts {
                    forms.push(alt.clone());
                }
            }
            forms
        }
        10 => vec![ten.to_owned()],
        11..=19 => {
            let ones = d(n % 10).unwrap();
            let one = RULES.one_han.as_str();
            vec![format!("{ten}{ones}"), format!("{one}{ten}{ones}")]
        }
        20..=99 => {
            let tens = d(n / 10).unwrap();
            let rem = n % 10;
            if rem == 0 {
                let mut forms = vec![format!("{tens}{ten}")];
                if tens == two_han {
                    for alt in &RULES.two_alts {
                        forms.push(format!("{alt}{ten}"));
                    }
                }
                forms
            } else {
                let ones = d(rem).unwrap();
                vec![format!("{tens}{ten}{ones}")]
            }
        }
        _ => vec![],
    }
}

// English captions often translate small Arabic numbers or ordinals ("2 or 3",
// "80th") into Chinese Han numerals ("两到三", "八十"). Match each source number
// in order against standalone Han numeral forms in the Chinese output.
pub(super) fn en_han_numbers(source: &str, output: &str, src: &[String]) -> bool {
    if src.is_empty() || src.len() > 4 {
        return false;
    }
    let output: String = output.nfkc().collect();
    let mut cursor = 0usize;
    for raw in src {
        let Ok(value) = raw.parse::<u32>() else {
            return false;
        };
        if !(1..=99).contains(&value) {
            return false;
        }
        // Only match pure integers (or English ordinals like "80th" in source).
        if !source.contains(raw.as_str()) {
            return false;
        }
        let forms = han_number_forms(value);
        let found = forms
            .iter()
            .filter_map(|form| {
                output[cursor..].find(form.as_str()).map(|rel| {
                    let start = cursor + rel;
                    let end = start + form.len();
                    (start, end)
                })
            })
            .filter(|&(start, end)| {
                let left = &output[..start];
                let right = &output[end..];
                !left.ends_with(|c: char| c.is_ascii_digit() || compound(c))
                    && !right
                        .starts_with(|c: char| c.is_ascii_digit() || RULES.numeric_han.contains(c))
            })
            .min_by_key(|&(start, _)| start);
        let Some((_, end)) = found else {
            return false;
        };
        cursor = end;
    }
    true
}

fn has_month_context(before: &str) -> bool {
    let trimmed = before.trim_end();
    if trimmed.ends_with('-') {
        return true;
    }
    let word = trimmed
        .rsplit(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        word.as_str(),
        "in" | "of"
            | "since"
            | "until"
            | "till"
            | "by"
            | "from"
            | "before"
            | "after"
            | "during"
            | "through"
            | "early"
            | "late"
            | "mid"
            | "last"
            | "next"
            | "this"
            | "every"
    )
}

fn month_and_headcount(before: &str, after: &str, left: &str, right: &str) -> Option<bool> {
    let counts = super::numbers(before);
    let [count] = counts.as_slice() else {
        return None;
    };
    if !count.bytes().all(|c| c.is_ascii_digit())
        || !super::numbers(after).is_empty()
        || !has_month_context(before)
    {
        return None;
    }
    let before = super::strip_thousand_separators(&before.to_ascii_lowercase());
    let phrase = format!("more than {count} people");
    let (prefix, suffix) = before.split_once(&phrase)?;
    if prefix.ends_with(char::is_alphanumeric)
        || suffix.starts_with(char::is_alphanumeric)
        || prefix
            .split_whitespace()
            .next_back()
            .is_some_and(|word| matches!(word, "no" | "not"))
    {
        return None;
    }
    let left = super::strip_thousand_separators(left);
    let right = super::strip_thousand_separators(right);
    Some(
        super::numbers(&format!("{left} {right}")) == counts
            && !right
                .trim_start()
                .starts_with(|c: char| c.is_ascii_digit() || RULES.numeric_han.contains(c))
            && RULES.calendar.over_people_templates.iter().any(|template| {
                let count = template.replace("{count}", count);
                standalone(&left, &count) || standalone(&right, &count)
            }),
    )
}

pub(super) fn en_hyphenated_age(
    source: &str,
    output: &str,
    src: &[String],
    dst: &[String],
) -> bool {
    let ([age_with_dash], [age]) = (src, dst) else {
        return false;
    };
    if age_with_dash.strip_suffix('-') != Some(age.as_str())
        || !age.parse::<u8>().is_ok_and(|n| (1..=125).contains(&n))
    {
        return false;
    }
    let source: String = source.nfkc().collect::<String>().to_ascii_lowercase();
    let phrase = format!("{age}-year-old");
    let Some((left, right)) = source.split_once(&phrase) else {
        return false;
    };
    if left.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '+'))
        || right.starts_with(char::is_alphanumeric)
    {
        return false;
    }
    let output: String = output.nfkc().collect();
    RULES.calendar.age_units.iter().any(|unit| {
        let token = format!("{age}{unit}");
        let mut matches = output.match_indices(&token);
        let Some((i, _)) = matches.next() else {
            return false;
        };
        let left = output[..i].trim_end();
        let right = output[i + token.len()..].trim_start();
        matches.next().is_none()
            && !left.ends_with(compound)
            && !right.starts_with(RULES.half_char.as_str())
            && !right.starts_with(|c: char| c.is_ascii_digit() || RULES.numeric_han.contains(c))
    })
}

// A named month adds one digit group when translated to Chinese. Recognize
// explicit month + day, month + year, or standalone named months (with
// context required for "May" to avoid matching the modal verb).
fn parse_en_ordinal_day(after: &str) -> Option<(usize, &str)> {
    let trimmed = after.strip_prefix(' ')?.trim_start();
    let trimmed = trimmed
        .strip_prefix("the ")
        .or_else(|| trimmed.strip_prefix("The "))
        .unwrap_or(trimmed);
    let end = trimmed
        .find(|c: char| !c.is_ascii_alphabetic() && c != '-')
        .unwrap_or(trimmed.len());
    let word = &trimmed[..end];
    let day = match word.to_ascii_lowercase().as_str() {
        "first" => 1,
        "second" => 2,
        "third" => 3,
        "fourth" => 4,
        "fifth" => 5,
        "sixth" => 6,
        "seventh" => 7,
        "eighth" => 8,
        "ninth" => 9,
        "tenth" => 10,
        "eleventh" => 11,
        "twelfth" => 12,
        "thirteenth" => 13,
        "fourteenth" => 14,
        "fifteenth" => 15,
        "sixteenth" => 16,
        "seventeenth" => 17,
        "eighteenth" => 18,
        "nineteenth" => 19,
        "twentieth" => 20,
        "twenty-first" => 21,
        "twenty-second" => 22,
        "twenty-third" => 23,
        "twenty-fourth" => 24,
        "twenty-fifth" => 25,
        "twenty-sixth" => 26,
        "twenty-seventh" => 27,
        "twenty-eighth" => 28,
        "twenty-ninth" => 29,
        "thirtieth" => 30,
        "thirty-first" => 31,
        _ => return None,
    };
    Some((day, &trimmed[end..]))
}

pub(super) fn calendar(source: &str, output: &str) -> bool {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let output: String = output.nfkc().collect();
    for (index, month) in MONTHS.iter().enumerate() {
        let Some((before, after)) = source.split_once(month) else {
            continue;
        };
        if before.ends_with(char::is_alphanumeric) || after.starts_with(char::is_alphanumeric) {
            continue;
        }
        let month_num = index + 1;
        let trimmed_after = after.trim_start();
        let of_year = trimmed_after.strip_prefix("of ");
        let num_part = of_year.unwrap_or(trimmed_after);
        let digits = if after.starts_with(' ') {
            num_part.bytes().take_while(u8::is_ascii_digit).count()
        } else {
            0
        };
        let cal = &RULES.calendar;
        let (expected, replacement, rest) = if digits > 0
            && let Ok(value) = num_part[..digits].parse::<usize>()
        {
            let rest = &num_part[digits..];
            if digits == 4
                && (1000..=2999).contains(&value)
                && !rest.starts_with(char::is_alphanumeric)
            {
                (
                    cal.year_month_template
                        .replace("{value}", &value.to_string())
                        .replace("{month}", &month_num.to_string()),
                    cal.month_year_template
                        .replace("{month}", &month_num.to_string())
                        .replace("{value}", &value.to_string()),
                    rest,
                )
            } else if of_year.is_none() && digits <= 2 && (1..=31).contains(&value) {
                let suffix = match value {
                    1 | 21 | 31 => "st",
                    2 | 22 => "nd",
                    3 | 23 => "rd",
                    _ => "th",
                };
                let rest = rest.strip_prefix(suffix).unwrap_or(rest);
                if rest.starts_with(char::is_alphanumeric) {
                    continue;
                }
                if let Some(year_and_rest) = rest.strip_prefix(',').map(str::trim_start)
                    && let Some(year) = year_and_rest.get(..4)
                    && year.bytes().all(|c| c.is_ascii_digit())
                    && year
                        .parse::<usize>()
                        .is_ok_and(|y| (1000..=2999).contains(&y))
                    && !year_and_rest[4..].starts_with(char::is_alphanumeric)
                {
                    let date = cal
                        .full_date_template
                        .replace("{year}", year)
                        .replace("{month}", &month_num.to_string())
                        .replace("{value}", &value.to_string());
                    let Some((left, right)) = output.split_once(&date) else {
                        continue;
                    };
                    if !left.ends_with(|c: char| c.is_ascii_digit() || compound(c))
                        && super::numbers(&format!("{before}{date}{}", &year_and_rest[4..]))
                            == super::numbers(&format!("{left}{date}{right}"))
                    {
                        return true;
                    }
                    continue;
                }
                let md = cal
                    .month_day_template
                    .replace("{month}", &month_num.to_string())
                    .replace("{value}", &value.to_string());
                (md.clone(), md, rest)
            } else {
                continue;
            }
        } else if let Some((day, rest)) = parse_en_ordinal_day(after) {
            let md = cal
                .month_day_template
                .replace("{month}", &month_num.to_string())
                .replace("{value}", &day.to_string());
            let md_hao = format!("{month_num}\u{6708}{day}\u{53f7}");
            if output.contains(&md) {
                (md.clone(), md, rest)
            } else if output.contains(&md_hao) {
                (md_hao.clone(), md_hao, rest)
            } else {
                continue;
            }
        } else {
            if *month == "May" && !has_month_context(before) {
                continue;
            }
            let m = cal
                .month_template
                .replace("{month}", &month_num.to_string());
            (m.clone(), m, after)
        };
        let Some((left, right)) = output.split_once(&expected) else {
            continue;
        };
        if left.ends_with(|c: char| c.is_ascii_digit() || compound(c)) {
            continue;
        }
        if digits == 0
            && let Some(valid) = month_and_headcount(before, rest, left, right)
        {
            return valid;
        }
        // Compare all other numbers in order, retaining the calendar fields
        // as anchors even when a Chinese date moves the year to the front.
        let source = format!("{before} {replacement}{rest}");
        let target = format!("{left}{replacement}{right}");
        if super::numbers(&source) == super::numbers(&target) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod dates {
    use super::calendar;
    #[test]
    fn exact_dollar_scale() {
        use super::super::{Job, same_numbers};
        for (source, good, bad) in [
            (
                "earned $437 million.",
                "收入4.37亿美元。",
                "收入437亿美元。",
            ),
            ("$12 million", "1200萬美元", "1200万日元"),
            ("$540 million", "5.4億美元", "5.04亿美元"),
            ("$100 million", "1亿美元", "1亿人民币"),
            ("US$100 million", "1億美元", "100美元"),
            ("$30 million", "30百万美元", "30美元"),
            ("$5 million", "0.05亿美元", "10.05亿美元"),
        ] {
            let job = Job::new(1, 1, "en", "zh-Hans", source).unwrap();
            assert!(same_numbers(&job, good), "{source} -> {good}");
            assert!(!same_numbers(&job, bad), "{source} -> {bad}");
        }
        for source in [
            "-$437 million",
            "HK$437 million",
            "A$437 million",
            "$437 millionaire",
            "$437 million and 2 cars",
            "437 million",
        ] {
            let job = Job::new(1, 1, "en", "zh-Hans", source).unwrap();
            assert!(!same_numbers(&job, "4.37亿美元"), "{source}");
        }
    }

    #[test]
    fn matching_dates_only() {
        assert!(calendar("on October 28th.", "在10月28日。"));
        assert!(calendar("May 2009, at 4", "2009年5月底的4点"));
        assert!(calendar("June 2", "６月２日"));
        assert!(calendar("in mid-March of 2020.", "在2020年3月中旬。"));
        assert!(calendar(
            "on October 7th, 2023.",
            "\u{5728}2023\u{5e74}10\u{6708}7\u{65e5}\u{3002}"
        ));
        assert!(calendar(
            "More than 5,000 people have died since the outbreak started in May.",
            "\u{81ea}5\u{6708}\u{4efd}\u{75ab}\u{60c5}\u{7206}\u{53d1}\u{4ee5}\u{6765}\u{ff0c}\u{5df2}\u{6709}\u{8d85}\u{8fc7}5000\u{4eba}\u{6b7b}\u{4ea1}\u{3002}",
        ));
        for (a, b) in [
            ("March of 2020", "2020年4月"),
            ("March of 10", "3月10日"),
            ("May 2009", "2009年6月"),
            ("May 2009", "2009年15月"),
            ("October 28th", "10月27日"),
            ("May I help?", "5月"),
            ("October 28th 12", "10月28日11"),
            ("October 28th", "10个28日"),
            ("May 2nd", "12月2日"),
            ("June 3pm", "6月3日"),
            ("October 7th, 2023", "2024\u{5e74}10\u{6708}7\u{65e5}"),
            (
                "More than 5000 people have died since May.",
                "5\u{6708}\u{8d85}\u{8fc7}5000\u{8f86}",
            ),
            (
                "More than 5000 people have died since May.",
                "\u{8d85}\u{8fc7}5000\u{8f86}\u{81ea}5\u{6708}",
            ),
            (
                "More than 5000 people have died since May.",
                "5\u{6708}\u{4ec5}5000\u{4eba}",
            ),
            (
                "More than 5000 people have died since May.",
                "5\u{6708}\u{8d85}\u{8fc7}5001\u{4eba}",
            ),
        ] {
            assert!(!calendar(a, b), "{a} -> {b}");
        }
    }
}

// Convert only an unambiguous composite head count. Keep the unit, other
// quantities, and the source in the original cue intact.
fn headcount(text: &str) -> Option<(&str, &str, String)> {
    let hc = &RULES.headcount;
    let (left, right) = text.split_once(hc.wan.as_str())?;
    let rest = left.trim_end_matches(|c: char| c.is_ascii_digit());
    let high = &left[rest.len()..];
    if high.is_empty()
        || high.len() > 4
        || high.starts_with('0')
        || rest.ends_with(|c: char| compound(c) || c == ',')
    {
        return None;
    }
    let (low, suffix) = right.split_once(hc.person.as_str())?;
    if low.len() != 4 || !low.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((rest, suffix, format!("{high}{low}")))
}

pub(super) fn model_input(source: &str) -> Option<String> {
    let (left, right, digits) = headcount(source)?;
    Some(format!("{left}{digits}{}{right}", RULES.headcount.person))
}

fn parse_decimal_tenths(s: &str) -> Option<u64> {
    if let Some((whole, frac)) = s.split_once('.') {
        if frac.len() == 1 && frac.bytes().all(|b| b.is_ascii_digit()) {
            let w: u64 = whole.parse().ok()?;
            let f: u64 = frac.parse().ok()?;
            return Some(w * 10 + f);
        }
        return None;
    }
    let w: u64 = s.parse().ok()?;
    Some(w * 10)
}

fn en_billion_or_thousand(source: &str, output: &str, src: &[String], dst: &[String]) -> bool {
    let ([n], [reported]) = (src, dst) else {
        return false;
    };
    let lower = source.to_ascii_lowercase();
    let output: String = output.nfkc().collect();
    let Some((left, right)) = output.split_once(reported) else {
        return false;
    };
    if left
        .trim_end()
        .ends_with(|c: char| compound(c) || c == '\u{2212}')
    {
        return false;
    }
    let right = right.trim_start();
    let dollar = &RULES.dollar;
    // "<N> billion" or "$<N> billion" -> "<N*10> yi (USD)"
    if let Some((before, after)) = lower.split_once(&format!("{n} billion"))
        && !after.starts_with(char::is_alphanumeric)
        && let Some(tenths) = parse_decimal_tenths(n)
        && tenths > 0
        && right.starts_with(|c: char| dollar.yi_chars.contains(c))
    {
        let has_usd = before.ends_with('$');
        let dst_usd = dollar
            .scale_units
            .iter()
            .any(|u| right.starts_with(u.as_str()));
        if !has_usd && dst_usd {
            return false;
        }
        if *reported == tenths.to_string() {
            return true;
        }
    }
    // "<N> thousand" -> "<N/10> wan" (e.g. "50 thousand" -> "5 wan", "25 thousand" -> "2.5 wan")
    if let Some((_, after)) = lower.split_once(&format!("{n} thousand"))
        && !after.starts_with(char::is_alphanumeric)
        && let Ok(val) = n.parse::<u64>()
        && val >= 10
        && right.starts_with(|c: char| dollar.wan_chars.contains(c))
    {
        let expected = if val % 10 == 0 {
            (val / 10).to_string()
        } else {
            format!("{}.{}", val / 10, val % 10)
        };
        if *reported == expected {
            return true;
        }
    }
    false
}

fn en_ampm_to_24h(source: &str, output: &str, src: &[String], dst: &[String]) -> bool {
    let ([h_str], [dst_str]) = (src, dst) else {
        return false;
    };
    let Ok(h) = h_str.parse::<u32>() else {
        return false;
    };
    if !(1..=11).contains(&h) {
        return false;
    }
    let lower = source.to_ascii_lowercase();
    let is_pm = lower.contains(&format!("{h} p.m."))
        || lower.contains(&format!("{h} pm"))
        || lower.contains(&format!("{h}pm"));
    if !is_pm {
        return false;
    }
    let h24 = (h + 12).to_string();
    *dst_str == h24 || *dst_str == format!("{h24}:00") || output.contains(&format!("{h24}\u{70b9}"))
}

fn euro_scale_millions(source: &str, output: &str, src: &[String], dst: &[String]) -> bool {
    let ([n], [reported]) = (src, dst) else {
        return false;
    };
    let Ok(value) = n.parse::<u64>() else {
        return false;
    };
    if value == 0 {
        return false;
    }
    let lower = source.to_lowercase();
    let has_million = RULES
        .euro_million_words
        .iter()
        .any(|w| lower.contains(&format!("{n} {w}")));
    if !has_million {
        return false;
    }
    let output: String = output.nfkc().collect();
    let Some((left, right)) = output.split_once(reported) else {
        return false;
    };
    if left
        .trim_end()
        .ends_with(|c: char| compound(c) || c == '\u{2212}')
    {
        return false;
    }
    let right = right.trim_start();
    let dollar = &RULES.dollar;
    if right.starts_with(|c: char| dollar.wan_chars.contains(c)) {
        return *reported == (value * 100).to_string();
    }
    if right.starts_with(|c: char| dollar.yi_chars.contains(c)) {
        let scaled = format!("{}.{:02}", value / 100, value % 100);
        return *reported == scaled.trim_end_matches('0').trim_end_matches('.');
    }
    false
}

fn euro_calendar_zh(
    source_lang: &str,
    source: &str,
    output: &str,
    src: &[String],
    dst: &[String],
) -> bool {
    let Some(months) = RULES.euro_months.get(source_lang) else {
        return false;
    };
    let lower = source.to_lowercase();
    let output: String = output.nfkc().collect();
    for (idx, name) in months.iter().enumerate() {
        let Some((before, after)) = lower.split_once(name.as_str()) else {
            continue;
        };
        if before.ends_with(char::is_alphabetic) || after.starts_with(char::is_alphabetic) {
            continue;
        }
        let month_num = (idx + 1).to_string();
        let m_token = format!("{month_num}\u{6708}");
        if !output.contains(&m_token) {
            continue;
        }
        // Check that removing one occurrence of month_num from dst yields src.
        if let Some(pos) = dst.iter().position(|d| d == &month_num) {
            let mut rest = dst.to_vec();
            rest.remove(pos);
            if rest == src {
                return true;
            }
        }
    }
    false
}

// Allow partial conversion of small Arabic integers (1..=99) into Chinese Han
// numerals when the remaining Arabic numbers match in order.
fn partial_han_numbers(output: &str, src: &[String], dst: &[String]) -> bool {
    if src.len() <= dst.len() {
        return false;
    }
    let mut missing = Vec::new();
    let mut di = 0;
    for s in src {
        if di < dst.len() && dst[di] == *s {
            di += 1;
        } else {
            missing.push(s.as_str());
        }
    }
    if di != dst.len() || missing.is_empty() {
        return false;
    }
    let output: String = output.nfkc().collect();
    let mut cursor = 0;
    for raw in missing {
        let Ok(value) = raw.parse::<u32>() else {
            return false;
        };
        if !(1..=99).contains(&value) {
            return false;
        }
        let forms = han_number_forms(value);
        let found = forms
            .iter()
            .filter_map(|form| {
                output[cursor..]
                    .find(form.as_str())
                    .map(|r| (cursor + r, cursor + r + form.len()))
            })
            .filter(|&(start, end)| {
                let left = &output[..start];
                let right = &output[end..];
                !left.ends_with(|c: char| c.is_ascii_digit() || compound(c))
                    && !right
                        .starts_with(|c: char| c.is_ascii_digit() || RULES.numeric_han.contains(c))
            })
            .min_by_key(|&(start, _)| start);
        let Some((_, end)) = found else {
            return false;
        };
        cursor = end;
    }
    true
}

fn en_word_to_number(word: &str) -> Option<u32> {
    match word {
        "one" | "first" => Some(1),
        "two" | "second" => Some(2),
        "three" | "third" => Some(3),
        "four" | "fourth" => Some(4),
        "five" | "fifth" => Some(5),
        "six" | "sixth" => Some(6),
        "seven" | "seventh" => Some(7),
        "eight" | "eighth" => Some(8),
        "nine" | "ninth" => Some(9),
        "ten" | "tenth" => Some(10),
        "eleven" | "eleventh" => Some(11),
        "twelve" | "twelfth" => Some(12),
        "thirteen" => Some(13),
        "fourteen" => Some(14),
        "fifteen" => Some(15),
        "sixteen" => Some(16),
        "seventeen" => Some(17),
        "eighteen" => Some(18),
        "nineteen" => Some(19),
        "twenty" => Some(20),
        "thirty" => Some(30),
        "forty" => Some(40),
        "fifty" => Some(50),
        "sixty" => Some(60),
        "seventy" => Some(70),
        "eighty" => Some(80),
        "ninety" => Some(90),
        _ => None,
    }
}

// Match spoken number words in source against Arabic integers in output
// (e.g. "two hours" -> "2 hours", Han numerals -> Arabic digits).
fn spoken_words_to_digits(source_lang: &str, source: &str, src: &[String], dst: &[String]) -> bool {
    if !src.is_empty() || dst.is_empty() {
        return false;
    }
    match source_lang {
        "en" => {
            let lower = source.to_ascii_lowercase();
            let tokens: Vec<&str> = lower
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|w| !w.is_empty())
                .collect();
            let mut cursor = 0;
            for d in dst {
                let Ok(val) = d.parse::<u32>() else {
                    return false;
                };
                if let Some(rel) = tokens[cursor..]
                    .iter()
                    .position(|w| en_word_to_number(w) == Some(val))
                {
                    cursor += rel + 1;
                } else {
                    return false;
                }
            }
            true
        }
        "zh" | "ja" => {
            let source: String = source.nfkc().collect();
            let mut cursor = 0;
            for d in dst {
                let Ok(val) = d.parse::<u32>() else {
                    return false;
                };
                if !(1..=99).contains(&val) {
                    return false;
                }
                let forms = han_number_forms(val);
                let found = forms
                    .iter()
                    .filter_map(|form| {
                        source[cursor..]
                            .find(form.as_str())
                            .map(|r| cursor + r + form.len())
                    })
                    .min();
                let Some(end) = found else {
                    return false;
                };
                cursor = end;
            }
            true
        }
        _ => false,
    }
}

pub(super) fn semantic_numbers_equivalent(
    source_lang: &str,
    target_lang: &str,
    source: &str,
    output: &str,
    src: &[String],
    dst: &[String],
) -> bool {
    if target_lang == "zh" {
        if source_lang == "en"
            && (en_billion_or_thousand(source, output, src, dst)
                || en_ampm_to_24h(source, output, src, dst))
        {
            return true;
        }
        if matches!(source_lang, "es" | "fr" | "de" | "it")
            && (euro_scale_millions(source, output, src, dst)
                || euro_calendar_zh(source_lang, source, output, src, dst))
        {
            return true;
        }
        // Keep ja->zh counter/book checks authoritative when output has no digits;
        // use partial_han_numbers for mixed sentences or other source languages.
        if (source_lang != "ja" || !dst.is_empty()) && partial_han_numbers(output, src, dst) {
            return true;
        }
    }
    spoken_words_to_digits(source_lang, source, src, dst)
}

pub(super) fn same_headcount(source: &str, output: &str) -> bool {
    let hc = &RULES.headcount;
    let Some((before, after, digits)) = headcount(source) else {
        return false;
    };
    let (left, right) = digits.split_at(digits.len() - 3);
    for token in [
        format!("{digits}{}", hc.person),
        format!("{digits} {}", hc.person),
        format!("{left},{right}{}", hc.person),
        format!("{left},{right} {}", hc.person),
    ] {
        let Some((prefix, suffix)) = output.split_once(&token) else {
            continue;
        };
        if prefix.ends_with(|c: char| compound(c) || c.is_numeric() || c == ',') {
            continue;
        }
        if standalone(before, hc.one_day_ja.as_str())
            && super::numbers(before) == ["1"]
            && super::numbers(after).is_empty()
        {
            let amounts =
                |s: &str| s.contains(|c: char| c.is_ascii_digit() || RULES.numeric_han.contains(c));
            // Allow either word order, but do not equate a day with
            // a month or "every day" just because the headcount matched.
            return hc.one_day_zh.iter().any(|day| {
                (standalone(prefix, day.as_str()) || standalone(suffix, day.as_str()))
                    && !amounts(&prefix.replacen(day.as_str(), "", 1))
                    && !amounts(&suffix.replacen(day.as_str(), "", 1))
            });
        }
        if super::numbers(after) != super::numbers(suffix) {
            return false;
        }
        return super::numbers(before) == super::numbers(prefix);
    }
    false
}

#[cfg(test)]
mod headcounts {
    use super::{model_input, same_headcount};

    #[test]
    fn retain_people_and_orders_of_magnitude() {
        let original = "1日でおよそ5万7000人が";
        assert_eq!(model_input(original).unwrap(), "1日でおよそ57000人が");
        for good in [
            "预计有57000人在这一天内离开",
            "预计有57000人在1天内离开",
            "1天有57,000人",
            "1天有57000人",
            "一天约有 57,000 人离开该国。",
            "单日约有 57,000 人出境。",
            "最多的一天，预计有大约57,000人将在这一天出境",
        ] {
            assert!(same_headcount(original, good));
        }
        for bad in [
            "每天约有 57,000 人离开该国。",
            "1天有57万人",
            "1天有57000万人",
            "1个月有57000人",
            "1天有57000人和两辆车",
            "1天有157000人",
            "1天有57,001人",
            "2天有57000人",
            "两天有57000人",
            "十一天有57000人",
            "一天有57万人",
            "一天半有57000人",
            "57000人在两天内离开",
            "57000人在2天内离开",
            "一天有57000人和两辆车",
            "1天有57000辆",
            "1天有5,7000人",
        ] {
            assert!(!same_headcount(original, bad));
        }
        for raw in [
            "約5万人",
            "5万7人",
            "1.5万7000人",
            "5万7000円",
            "5万70000人",
        ] {
            assert!(model_input(raw).is_none());
        }
    }

    #[test]
    fn colloquial_chinese_two_and_three_match_digits() {
        assert!(super::han_number_forms(2).iter().any(|f| f == "\u{4FE9}"));
        assert!(super::han_number_forms(2).iter().any(|f| f == "\u{5006}"));
        assert!(super::han_number_forms(3).iter().any(|f| f == "\u{4EE8}"));
    }
}
