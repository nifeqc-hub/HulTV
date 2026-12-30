// Source-side paraphrases for the local translator. Do not change the
// subtitle, the history used by other providers, or the validation source.
use serde::Deserialize;
use std::sync::LazyLock;

#[derive(Deserialize)]
struct SpokenRules {
    ja_prev_police: String,
    ja_prev_particle: String,
    ja_prev_vehicles: Vec<String>,
    ja_next_before_prefix: String,
    ja_next_vehicles: Vec<String>,
    ja_prev_rewrite_template: String,
    hit_and_run_words: Vec<String>,
    hit_and_run_context: Vec<String>,
    hit_and_run_replacement: String,
    new_year_prefix: String,
    new_year_month: String,
    new_year_day_from: String,
    new_year_replacement_prefix: String,
    two_years_ago_prefix: String,
    two_years_ago_marker: String,
    two_years_ago_suffix: String,
    two_years_ago_prefix_rep: String,
    two_years_ago_marker_rep: String,
    national_route_prefix: String,
    national_route_driving: String,
    national_route_template: String,
    address_suffix: String,
    address_stop_chars: String,
    address_groups: Vec<String>,
    address_replacement_suffix: String,
    year_end_prefixes: Vec<String>,
    year_end_from: String,
    year_end_to: String,
    parliament_context: Vec<String>,
    minority_ruling_from: String,
    minority_ruling_to: String,
    politics_dept: String,
    report_markers: Vec<String>,
    ruling_cap_from: String,
    ruling_cap_to: String,
    opposition_cap_from: String,
    opposition_cap_to: String,
    pass_marker: String,
    reject_marker: String,
    reversal_from: String,
    reversal_to: String,
    censure_context: Vec<String>,
    censure_typos: Vec<String>,
    censure_correct: String,
    castle_context: Vec<String>,
    castle_typo: String,
    castle_correct: String,
    accident_context: Vec<String>,
    kei_car_from: String,
    kei_car_to: String,
    lying_vehicles: Vec<String>,
    lying_from_suffix: String,
    lying_to_suffix: String,
    lying_clause_stops: String,
    lying_collision: String,
    lane_from_template: String,
    lane_to_template: String,
    good_visibility_from: String,
    good_visibility_to: String,
    clock_periods: Vec<String>,
    clock_before_suffix: String,
    clock_before_to: String,
    clock_after_chars: String,
    weeks_end_trim: String,
    weeks_after_suffix: String,
    weeks_after_replacement: String,
}

static RULES: LazyLock<SpokenRules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("spoken-rules.json"))
        .expect("embedded spoken paraphrase rules")
});

pub(super) fn model_input(language: &str, text: &str) -> Option<String> {
    model_input_after(language, text, "")
}

pub(super) fn model_input_after(language: &str, text: &str, previous: &str) -> Option<String> {
    let r = &*RULES;
    let mut prepared = match language {
        "en" => english(text),
        "ja" => japanese(text),
        _ => return None,
    };
    if language == "en"
        && previous.trim_end().ends_with(", I")
        && text.trim_start().starts_with("Know that I ")
    {
        prepared = format!("I k{}", &text.trim_start()[1..]);
    }
    if language == "ja"
        && let Some((_, fragment)) = previous.trim_end().rsplit_once(r.ja_prev_police.as_str())
        && let Some(vehicle) = fragment.strip_suffix(r.ja_prev_particle.as_str())
        && r.ja_prev_vehicles.iter().any(|v| v == vehicle)
        && let Some(rest) = prepared.strip_prefix(r.ja_next_before_prefix.as_str())
        && r.ja_next_vehicles
            .iter()
            .any(|kind| rest.starts_with(kind.as_str()))
    {
        prepared = r
            .ja_prev_rewrite_template
            .replace("{vehicle}", vehicle)
            .replace("{rest}", rest);
    }
    (prepared != text && super::valid_text(&prepared)).then_some(prepared)
}

fn phrase(text: &str, from: &str, to: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut result = String::new();
    let mut start = 0;
    let word = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '\'' | '’');
    for (index, _) in lower.match_indices(from) {
        let end = index + from.len();
        if text[..index].ends_with(word) || text[end..].starts_with(word) {
            continue;
        }
        result.push_str(&text[start..index]);
        result.push_str(to);
        start = end;
    }
    result.push_str(&text[start..]);
    result
}

fn english(text: &str) -> String {
    let mut line = text.to_owned();
    let lower = text.to_ascii_lowercase();
    // Restrict the idiom to a standalone adverb or the end of a clause.
    for idiom in ["out of the clear blue", "out of the blue"] {
        if lower.contains(idiom)
            && !lower.contains("blue sky")
            && !lower.contains("blue water")
            && !lower.contains("blue sea")
            && let Some((before, after)) = lower.split_once(idiom)
            && after.starts_with(['.', '!', '?', ','])
            && (before.trim().is_empty()
                || before.ends_with(" came ")
                || before.ends_with(" happened ")
                || [
                    "i called ",
                    "we called ",
                    "he called ",
                    "she called ",
                    "they called ",
                ]
                .iter()
                .any(|s| before == *s || before.ends_with(&format!(" {s}"))))
        {
            line.replace_range(before.len()..before.len() + idiom.len(), "unexpectedly");
            break;
        }
    }
    // In a request to get existing photographs the model often changes
    // acquisition into taking new photos. Exclude photography sessions.
    for (a, b) in [
        ("had to get ", "had to obtain "),
        ("asked to get ", "asked to obtain "),
    ] {
        if let Some((before, object)) = lower.split_once(a)
            && before.ends_with(' ')
            && let Some((modifier, noun)) = object.trim_end_matches('.').rsplit_once(' ')
            && matches!(noun, "photos" | "photographs" | "pictures")
            && matches!(
                modifier,
                "these"
                    | "those"
                    | "the original"
                    | "the old"
                    | "archived"
                    | "the archived"
                    | "the missing"
            )
        {
            line = line.replacen(a, b, 1);
        }
    }
    if lower.starts_with("i nodded ") || lower.contains(" i nodded ") {
        for frequency in [
            "once",
            "twice",
            "several times",
            "a few times",
            "repeatedly",
        ] {
            let gesture = format!("i nodded {frequency}");
            line = phrase(&line, &gesture, &format!("I nodded my head {frequency}"));
        }
    }
    // Anchor a past school-enrolment clause in time. Bare "had my
    // son" can otherwise be translated as giving birth at school.
    if ["i had my ", "we had our "].iter().any(|prefix| {
        lower.strip_prefix(prefix).is_some_and(|rest| {
            ["son", "daughter", "kids", "children", "boys", "girls"]
                .iter()
                .any(|child| {
                    rest.strip_prefix(&format!("{child} in "))
                        .is_some_and(|level| {
                            matches!(
                                level.trim_end_matches('.'),
                                "grade school"
                                    | "elementary school"
                                    | "middle school"
                                    | "high school"
                            )
                        })
                })
        })
    }) {
        line = format!("{} at the time.", line.trim_end_matches('.'));
    }
    // An incomplete reporting clause often prompts the model to invent a
    // complement. Mark it as unfinished instead of inventing the next clause.
    if [
        "said that",
        "told me that",
        "told us that",
        "says that",
        "thought that",
    ]
    .iter()
    .any(|tail| lower.ends_with(&format!(" {tail}")))
    {
        line.push('…');
    }
    line
}

fn japanese(text: &str) -> String {
    let r = &*RULES;
    let mut line = text.to_owned();
    for word in &r.hit_and_run_words {
        if line.contains(word.as_str())
            && r.hit_and_run_context
                .iter()
                .any(|s| text.contains(s.as_str()))
        {
            line = line.replace(word.as_str(), &r.hit_and_run_replacement);
        }
    }
    if let Some(rest) = line.strip_prefix(r.new_year_prefix.as_str())
        && rest.starts_with(|c: char| c.is_ascii_digit())
        && rest.contains(r.new_year_month.as_str())
        && rest.contains(r.new_year_day_from.as_str())
    {
        line = format!("{}{rest}", r.new_year_replacement_prefix);
    }
    if text.starts_with(r.two_years_ago_prefix.as_str())
        && text.contains(r.two_years_ago_marker.as_str())
        && text.ends_with(r.two_years_ago_suffix.as_str())
    {
        line = line
            .replacen(
                r.two_years_ago_prefix.as_str(),
                &r.two_years_ago_prefix_rep,
                1,
            )
            .replacen(
                r.two_years_ago_marker.as_str(),
                &r.two_years_ago_marker_rep,
                1,
            );
        line.pop();
        line.push('\u{2026}');
    }
    if let Some((prefix, road)) = line.split_once(r.national_route_prefix.as_str()) {
        let digits = road.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0
            && let Some(end) = road[digits..].strip_prefix(r.national_route_driving.as_str())
        {
            line = r
                .national_route_template
                .replace("{prefix}", prefix)
                .replace("{digits}", &road[..digits])
                .replace("{end}", end);
        }
    }
    // A bare, unfinished address is not a statement of gratitude.
    if let Some(group) = text.strip_suffix(r.address_suffix.as_str())
        && !group.contains(|c: char| r.address_stop_chars.contains(c))
        && r.address_groups
            .iter()
            .any(|noun| group.ends_with(noun.as_str()))
    {
        line = format!("{group}{}", r.address_replacement_suffix);
    }
    // A year-end duration should not turn into an ordinal ("the first year").
    for year in &r.year_end_prefixes {
        let from = format!("{year}{}", r.year_end_from);
        if line.contains(&from) {
            line = line.replace(&from, &format!("{year}{}", r.year_end_to));
        }
    }
    if r.parliament_context
        .iter()
        .any(|w| text.contains(w.as_str()))
    {
        line = line.replace(r.minority_ruling_from.as_str(), &r.minority_ruling_to);
        if text.contains(r.politics_dept.as_str())
            && r.report_markers.iter().any(|m| text.contains(m.as_str()))
        {
            line = line
                .replace(r.ruling_cap_from.as_str(), &r.ruling_cap_to)
                .replace(r.opposition_cap_from.as_str(), &r.opposition_cap_to);
        }
        if text.contains(r.pass_marker.as_str()) && text.contains(r.reject_marker.as_str()) {
            line = line.replace(r.reversal_from.as_str(), &r.reversal_to);
        }
        if r.censure_context.iter().any(|w| text.contains(w.as_str())) {
            for term in &r.censure_typos {
                line = line.replace(term.as_str(), &r.censure_correct);
            }
        }
    }
    if r.castle_context.iter().any(|w| text.contains(w.as_str())) {
        line = line.replace(r.castle_typo.as_str(), &r.castle_correct);
    }
    if r.accident_context.iter().any(|w| text.contains(w.as_str())) {
        line = line.replace(r.kei_car_from.as_str(), &r.kei_car_to);
    }
    // A vehicle hitting somebody lying in the road. Do not rewrite
    // the road noun or make an assumption about the road from another sentence.
    for vehicle in &r.lying_vehicles {
        let from = format!("{vehicle}{}", r.lying_from_suffix);
        if let Some((_, tail)) = text.split_once(&from)
            && tail
                .split(|c: char| r.lying_clause_stops.contains(c))
                .next()
                .is_some_and(|clause| clause.contains(r.lying_collision.as_str()))
        {
            line = line.replacen(&from, &format!("{vehicle}{}", r.lying_to_suffix), 1);
            break;
        }
    }
    if let Some(count) = super::counters::per_direction(text) {
        let lane_from = r.lane_from_template.replace("{count}", count);
        if text.contains(&lane_from) {
            let lane_to = r.lane_to_template.replace("{count}", count);
            line = line
                .replacen(&lane_from, &lane_to, 1)
                .replace(r.good_visibility_from.as_str(), &r.good_visibility_to);
        }
    }
    // In Japanese a clock time followed by mae is before the hour, not
    // approximately that hour. Do not touch durations or zengo (around).
    for period in &r.clock_periods {
        if let Some((_, rest)) = line.split_once(period.as_str()) {
            let hours = rest.bytes().take_while(u8::is_ascii_digit).count();
            let digits = &rest[..hours];
            if hours <= 2
                && digits.parse::<u8>().is_ok_and(|h| h <= 12)
                && let Some(after) = rest[hours..].strip_prefix(r.clock_before_suffix.as_str())
                && (after.is_empty()
                    || after.starts_with(|c: char| r.clock_after_chars.contains(c)))
            {
                line = line.replacen(
                    &format!("{period}{digits}{}", r.clock_before_suffix),
                    &format!("{period}{digits}{}", r.clock_before_to),
                    1,
                );
            }
        }
    }
    let ending = line.trim_end_matches(|c: char| r.weeks_end_trim.contains(c));
    if let Some(prefix) = ending.strip_suffix(r.weeks_after_suffix.as_str())
        && prefix.ends_with(|c: char| c.is_ascii_digit())
    {
        line = format!(
            "{prefix}{}{}",
            r.weeks_after_replacement,
            &line[ending.len()..]
        );
    }
    line
}

#[cfg(test)]
mod tests {
    use super::{model_input, model_input_after};

    #[test]
    fn split_report_keeps_the_vehicle_mentioned_in_the_previous_caption() {
        let next = "の前に別のトラックが歩行者をひき逃げした可能性があります";
        let previous = "運転手の話をもとに、警察はバスの";
        assert_eq!(
            model_input_after("ja", next, previous).as_deref(),
            Some(
                "警察は、そのバスよりも前に、別のトラックが歩行者をはねた後に現場から逃げた可能性があります"
            )
        );
        assert!(
            !model_input_after("ja", next, "目撃者はバイクの")
                .is_some_and(|s| s.contains("警察は"))
        );
    }

    #[test]
    fn preserve_literal_readings() {
        for line in [
            "He came out of the blue sky.",
            "They came out of the blue car.",
            "It's called Out of the Blue.",
            "It became out of the blue.",
            "She came out of the blue",
            "I had to get new passport photos.",
            "He asked to get better pictures.",
            "She said that was wrong.",
            "She nodded several times.",
        ] {
            assert_eq!(model_input("en", line), None);
        }
        assert_eq!(
            model_input("en", "He called out of the blue!").unwrap(),
            "He called unexpectedly!"
        );
        assert_eq!(
            model_input("en", "They said that").unwrap(),
            "They said that…"
        );
        assert_eq!(
            model_input("en", "We had to get the archived photographs.").unwrap(),
            "We had to obtain the archived photographs."
        );
    }

    #[test]
    fn clock_and_duration() {
        for line in [
            "午後11時前後",
            "2時間前",
            "午前14時前に",
            "午後3時前ごろ",
            "2週間後半",
        ] {
            assert_eq!(model_input("ja", line), None);
        }
        assert_eq!(
            model_input("ja", "午後11時前に").unwrap(),
            "午後11時より前に"
        );
        assert_eq!(
            model_input("ja", "会合から6週間後").unwrap(),
            "会合から6週間が経過した後"
        );
        assert_eq!(
            model_input("ja", "審議入りできたのは可決から3週間後。").unwrap(),
            "審議入りできたのは可決から3週間が経過した後。"
        );
        assert_eq!(
            model_input("ja", "昨年1年の締めくくり").unwrap(),
            "昨年一年の終わり"
        );
        assert_eq!(model_input("ja", "2021年の締めくくり"), None);
    }

    #[test]
    fn terminology_requires_context() {
        for line in [
            "本日の文石展",
            "店主が話す",
            "文石決議案",
            "逆権可決",
            "剣守閣",
            "車の事故。自転車専用道路上に横たわる",
            "自動車が路上に横たわる。別の車が衝突",
            "片側2車線の反対側は1車線",
            "片側2車線のうち1車線を規制",
            "市民の皆様に感謝します",
            "口調を変えてご来場の皆様に",
            "与党キャップを買う",
        ] {
            assert_eq!(model_input("ja", line), None);
        }
        assert_eq!(
            model_input("ja", "参議院で文石決議案").unwrap(),
            "参議院で問責決議案"
        );
        assert_eq!(
            model_input("ja", "片側3車線の国道").unwrap(),
            "各方向にそれぞれ3車線ずつある国道"
        );
        assert_eq!(
            model_input("ja", "関係者の皆様に").unwrap(),
            "関係者の皆様へ："
        );
        assert_eq!(
            model_input("ja", "軽乗用車の事故").unwrap(),
            "乗用の軽自動車の事故"
        );
        assert_eq!(
            model_input("ja", "少数与党").unwrap(),
            "過半数を持たない与党"
        );
    }
}
