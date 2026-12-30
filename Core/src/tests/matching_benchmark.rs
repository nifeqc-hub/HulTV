// Synthetic batches. Time just the in-memory projection, not input generation or teardown.
// Run each ignored test in its own release test process to compare peak RSS.
use super::*;
use std::{hint::black_box, time::Instant};

fn measure<T, U>(make: impl Fn() -> T, project: impl Fn(T) -> U) {
    let mut samples = Vec::new();
    for round in 0..15 {
        let input = make();
        let start = Instant::now();
        let result = black_box(project(input));
        let elapsed = start.elapsed().as_micros();
        if round >= 2 {
            samples.push(elapsed);
        }
        drop(result);
    }
    samples.sort_unstable();
    println!(
        "median_us={} samples={samples:?}",
        samples[samples.len() / 2]
    );
}

fn guide_batch(unique: bool, with_pack: bool) {
    let mut core = fixture_core();
    if with_pack {
        install_programme_pack(
            &mut core,
            programme_pack(
                "test",
                vec![rule("news", "Daily news", &["新闻联播"], "title")],
            ),
        );
    }
    let editorial = programme_preferences::Editorial::read(&core.catalog).unwrap();
    let key = guide::StationKey {
        feed: 1,
        station: "a".into(),
    };
    let make = || guide::Window {
        version: 1,
        refill_at: None,
        channels: std::collections::HashMap::from([(key.clone(), vec![&core.channels[0]])]),
        airings: (0..8000)
            .map(|i| guide::GuideAiring {
                search_tags: String::new(),
                id: i,
                station: key.clone(),
                start: i as i64,
                stop: Some(i as i64 + 1),
                title: if unique {
                    format!("紀錄片：第 {i} 集")
                } else {
                    ["新闻联播", "焦点访谈", "Morning show", "本地新聞"][i as usize % 4].into()
                },
                subtitle: format!("Part {i}"),
                description: "本期節目內容介紹：戶外活動和自然風光。".repeat(4),
                system: None,
                event: None,
            })
            .collect(),
    };
    measure(make, |window| {
        let (items, _) = programmes::project(window, &editorial, None, 0);
        assert_eq!(items.len(), 8000);
        assert_eq!(
            items.iter().filter(|p| p.recognition.is_some()).count(),
            if unique { 0 } else { 4000 }
        );
        items
    });
}

#[test]
#[ignore = "release benchmark"]
fn repeated() {
    guide_batch(false, true);
}

#[test]
#[ignore = "release benchmark"]
fn distinct() {
    guide_batch(true, true);
}

#[test]
#[ignore = "release benchmark"]
fn builtin_only() {
    guide_batch(false, false);
}

#[test]
#[ignore = "release benchmark"]
fn channels() {
    use std::fmt::Write;
    let mut core = Core::open(":memory:").unwrap();
    let mut text = String::from("#EXTM3U\n");
    for i in 0..6000 {
        writeln!(
            text,
            "#EXTINF:-1 tvg-id=\"{i}\",電視頻道 {i} HD\nhttps://example.invalid/{i}"
        )
        .unwrap();
    }
    for slot in 1..=2 {
        core.catalog
            .import(slot, "fixture", "fixture", &text, None)
            .unwrap();
    }
    let pack = rules::parse_bundle(
        &json!({"version":3,"kind":"channel","id":"name","name":"Name",
        "channels":[{"id":"test","name":"Test","group":"Test","match":{"names":["Example"]}}]})
        .to_string(),
    )
    .unwrap();
    let packs = rules::RuleIndex::compile(vec![rules::Pack {
        bundle: pack,
        enabled: true,
        priority: 0,
    }]);
    measure(
        || (),
        |()| {
            let result = core.catalog.project(&packs, &Default::default()).unwrap();
            assert_eq!((result.0.len(), result.1.len()), (6000, 12000));
            result
        },
    );
}

#[test]
#[ignore = "release benchmark"]
fn window_refresh() {
    let mut core = fixture_core();
    let rows=(0..8000).map(|i|format!(r#"<programme start="20261216163000" stop="20261216173000" channel="a"><title>Test {i}</title></programme>"#)).collect::<String>();
    let file = Fixture::new(
        "window-bench",
        &format!(r#"<tv><channel id="a"><display-name>A</display-name></channel>{rows}</tv>"#),
        false,
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    for reuse in [false, true] {
        println!("reuse={reuse}");
        let core = std::cell::RefCell::new(&mut core);
        let round = std::cell::Cell::new(0);
        measure(
            || {
                if !reuse {
                    core.borrow_mut().guide_page = None;
                }
                round.set(round.get() + 1);
                epoch("16:45") + round.get()
            },
            |now| {
                let reply = core
                    .borrow_mut()
                    .request(Request::GuideWindow {
                        reference: Some(now),
                        from: epoch("16:45"),
                        until: epoch("20:00"),
                        current: None,
                        filter: Default::default(),
                    })
                    .unwrap();
                assert_eq!(reply["guide_page"]["total"], 8000);
                reply
            },
        );
    }
}

#[test]
#[ignore = "release benchmark"]
fn shared_materials() {
    let mut core = fixture_core();
    let mut entry = rule("series", "Daily edition", &["Morning", "Evening"], "title");
    entry["presentation"] = json!("programme");
    entry["descriptions"] =
        json!({"en":"Editorial text".repeat(120),"zh-Hans":"节目介绍".repeat(120)});
    entry["cover"] = json!({"preview":"1".repeat(64),"full":"2".repeat(64)});
    install_programme_pack(&mut core, programme_pack("test", vec![entry]));
    let mut editorial = programme_preferences::Editorial::read(&core.catalog).unwrap();
    let pref = editorial
        .library
        .items
        .entry("programme:test/series".into())
        .or_default();
    pref.followed = true;
    pref.groups.extend(["Family".into(), "Daily".into()]);
    let key = guide::StationKey {
        feed: 1,
        station: "a".into(),
    };
    for unique in [false, true] {
        println!("distinct_descriptions={unique}");
        let make = || guide::Window {
            version: 1,
            refill_at: None,
            channels: std::collections::HashMap::from([(key.clone(), vec![&core.channels[0]])]),
            airings: (0..8000)
                .map(|i| guide::GuideAiring {
                    search_tags: String::new(),
                    id: i,
                    station: key.clone(),
                    start: i as i64,
                    stop: Some(i as i64 + 1),
                    title: if i % 2 == 0 { "Morning" } else { "Evening" }.into(),
                    subtitle: format!("Episode {i}"),
                    description: format!(
                        "{:04} {}",
                        if unique { i } else { i % 4 },
                        "Station description ".repeat(32)
                    ),
                    system: None,
                    event: None,
                })
                .collect(),
        };
        measure(make, |window| {
            let (items, _) = programmes::project(window, &editorial, None, 0);
            assert_eq!(items.len(), 8000);
            assert!(items.iter().all(|i| {
                i.recognition
                    .as_ref()
                    .is_some_and(|r| r.followed && r.groups.len() == 2)
            }));
            items
        });
    }
}

#[test]
#[ignore = "release benchmark"]
fn guide_revision_reuse() {
    let mut core = fixture_core();
    install_programme_pack(
        &mut core,
        programme_pack(
            "test",
            vec![rule("news", "Daily news", &["新闻联播"], "title")],
        ),
    );
    let editorial = programme_preferences::Editorial::read(&core.catalog).unwrap();
    let key = guide::StationKey {
        feed: 1,
        station: "a".into(),
    };
    let make = |changed: bool| guide::Window {
        version: if changed { 2 } else { 1 },
        refill_at: None,
        channels: std::collections::HashMap::from([(key.clone(), vec![&core.channels[0]])]),
        airings: (0..8000)
            .map(|i| guide::GuideAiring {
                search_tags: String::new(),
                id: i,
                station: key.clone(),
                start: i as i64,
                stop: Some(i as i64 + 1),
                title: if changed && i % 10 == 0 {
                    format!("New episode {i}")
                } else if i % 5 == 1 {
                    "新闻联播".into()
                } else {
                    format!("Episode {i}")
                },
                subtitle: String::new(),
                description: String::new(),
                system: None,
                event: None,
            })
            .collect(),
    };
    let (old, _) = programmes::project(make(false), &editorial, None, 0);
    for previous in [&[][..], old.as_slice()] {
        let calls = programme_rules::MATCH_CALLS.get();
        measure(
            || make(true),
            |window| {
                let (items, _) =
                    programmes::project_with_previous(window, &editorial, None, 0, previous);
                assert_eq!(items.len(), 8000);
                assert_eq!(
                    items.iter().filter(|p| p.recognition.is_some()).count(),
                    1600
                );
                items
            },
        );
        let calls = (programme_rules::MATCH_CALLS.get() - calls) / 15;
        println!("previous={} matcher_calls={calls}", previous.len());
        if !previous.is_empty() {
            assert_eq!(calls, 800);
        }
    }
}

// Same 800 rules, varying only the number of independently ordered packs.
// No downloads, compilation, or parsing in the timed part.
#[test]
#[ignore = "release benchmark"]
fn pack_scaling() {
    use std::fmt::Write;
    let mut text = String::from("#EXTM3U\n");
    for n in 0..6000 {
        writeln!(
            text,
            "#EXTINF:-1 tvg-id=\"{n}\",Station {n}\nhttps://example.invalid/{n}"
        )
        .unwrap();
    }
    let mut channels = Core::open(":memory:").unwrap();
    for slot in 1..=2 {
        channels
            .catalog
            .import(slot, "test", "shared", &text, None)
            .unwrap();
    }
    for count in [1, 2, 4, 8, 32] {
        let mut packs = Vec::new();
        let core = fixture_core();
        for p in 0..count {
            let keys = (p..800).step_by(count);
            let channels: Vec<_> = keys
                .clone()
                .map(|i| {
                    json!({
                        "id":format!("t{i}"),"name":format!("Station {i}"),"group":"Test",
                        "match":{"channelIds":[i.to_string()]}
                    })
                })
                .collect();
            let id = format!("p{p}");
            let bundle = rules::parse_bundle(
                &json!({"version":3,"kind":"channel","id":id,"name":id,"channels":channels})
                    .to_string(),
            )
            .unwrap();
            rules::insert_candidate(&mut packs, bundle);
            let shows = keys
                .map(|i| rule(&format!("t{i}"), &format!("Show {i}"), &[], "title"))
                .collect();
            let document = programme_rules::parse(&programme_pack(&id, shows)).unwrap();
            core.catalog.install_programme_pack(&document).unwrap();
        }
        let index = rules::RuleIndex::compile(packs);
        print!("channel packs={count} ");
        measure(
            || (),
            |()| {
                let result = channels
                    .catalog
                    .project(&index, &Default::default())
                    .unwrap();
                assert_eq!(
                    result
                        .0
                        .iter()
                        .filter(|c| c.rule_priority.is_some())
                        .count(),
                    800
                );
                result
            },
        );
        let editorial = programme_preferences::Editorial::read(&core.catalog).unwrap();
        let titles: Vec<_> = (0..8000).map(|i| format!("Show {}", i % 1600)).collect();
        let subject = programme_preferences::Subject {
            slot: 1,
            anchor: "test".into(),
            title: String::new(),
        };
        let before = programme_rules::MATCH_CALLS.get();
        print!("programme packs={count} ");
        measure(
            || (),
            |()| {
                let mut batch = editorial.batch();
                let hits = titles
                    .iter()
                    .filter(|title| batch.prepare(title, "", "").matched(&subject, "").is_some())
                    .count();
                assert_eq!(hits, 4000);
                hits
            },
        );

        // Half miss every pack. Hits distribute evenly across pack positions.
        let probes = (programme_rules::MATCH_CALLS.get() - before) / 15;
        println!("programme packs={count} probes={probes}");
        assert_eq!(probes, 4000 * count + 2000 * (count + 1));
    }
}
