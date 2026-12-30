use super::*;

fn seeded(name: &str) -> (Core, String, i64) {
    let mut core = fixture_core();
    let file = Fixture::new(name, GUIDE_XML, false);
    let now = epoch("16:45");
    let mut update = file.update(1, "same-guide", 0);
    update.validation.checked = now;
    update.validation.etag = Some("v1".into());
    let store = core.guide.as_mut().unwrap();
    store.import(update).unwrap();
    let id = core
        .channels
        .iter()
        .find(|c| c.name == "Fixture A")
        .unwrap()
        .id
        .clone();
    (core, id, now)
}
fn insert(core: &Core, start: i64, stop: i64, title: &str) {
    core.guide
        .as_ref()
        .unwrap()
        .0
        .execute(
            "INSERT INTO airings(feed,station,start,stop,title,subtitle,description)
      VALUES(1,'a',?1,?2,?3,'','')",
            rusqlite::params![start, stop, title],
        )
        .unwrap();
}
#[test]
fn rolling_demand_crosses_three_days_without_download_and_expires_misses() {
    let (mut core, id, now) = seeded("rolling");
    let end = now + guide_policy::HORIZON;
    insert(&core, end, end + 3600, "edge");
    insert(&core, now + 7 * 86400, now + 7 * 86400 + 3600, "weekly");
    let warm = |at| Request::PrepareGuideWindow {
        now: at,
        current: Some(id.clone()),
    };
    assert_eq!(core.request(warm(now)).unwrap()["matched"], 1);
    assert_eq!(core.request(warm(now)).unwrap()["matched"], 0);
    assert_eq!(core.request(warm(now + 1)).unwrap()["matched"], 1);
    assert_eq!(
        core.request(warm(now + 4 * 86400 + 1)).unwrap()["matched"],
        1
    );
    assert_eq!(
        core.request(warm(now + 4 * 86400 + 2)).unwrap()["matched"],
        0
    );
    core.request(Request::TrimMemory).unwrap();
    assert_eq!(
        core.request(warm(now + 4 * 86400 + 3)).unwrap()["matched"],
        1
    );
    assert_eq!(
        core.guide.as_ref().unwrap().feeds().unwrap()[0].checked,
        Some(now)
    );
    assert!(core.guide_page.is_none());
    let page = |index, text: &str| Request::ProgrammeWindow {
        index,
        reference: now,
        current: None,
        filter: discovery::Filter {
            text: text.into(),
            ..Default::default()
        },
    };
    assert_eq!(
        core.request(page(0, "")).unwrap()["guide_page"]["window_count"],
        12
    );
    assert!(core.request(page(28, "")).is_err());
    assert_eq!(
        core.request(page(0, "weekly")).unwrap()["guide_page"]["window_count"],
        29
    );
    assert_eq!(
        core.request(page(28, "weekly")).unwrap()["guide_page"]["total"],
        1
    );
    assert!(core.request(page(27, "")).is_ok());
    assert!(core.request(page(28, "")).is_err());
}

#[test]
fn recent_channel_candidates_survive_timetable_refresh_without_reusing_programmes() {
    let (mut core, id, now) = seeded("recent-guide");
    let request = |now| Request::ChannelGuide {
        id: id.clone(),
        compact: true,
        now,
        until: None,
        feed: None,
        station: None,
    };
    let saved_at = |core: &Core| -> i64 {
        core.guide
            .as_ref()
            .unwrap()
            .0
            .query_row(
                "SELECT MAX(saved_at) FROM recent_channel_guide",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    let first = core.request(request(now)).unwrap();
    assert_eq!(saved_at(&core), now);

    let refresh = Fixture::new(
        "recent-guide-refreshed",
        &GUIDE_XML.replace("Match &amp; Cup", "Updated Match"),
        false,
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(refresh.update(1, "same-guide", 1))
        .unwrap();
    core.guide.as_ref().unwrap().clear_station_cache();
    let updated = core.request(request(now + 1)).unwrap();
    assert_ne!(
        updated["channel_guide"]["version"],
        first["channel_guide"]["version"]
    );
    assert_eq!(
        updated["channel_guide"]["station"],
        first["channel_guide"]["station"]
    );
    assert!(
        updated["channel_guide"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["title"] == "Updated Match")
    );
    assert_eq!(saved_at(&core), now);

    let channel = core
        .channels
        .iter()
        .find(|channel| channel.id == id)
        .unwrap();
    core.guide
        .as_mut()
        .unwrap()
        .bind(
            channel,
            Some(crate::guide::StationKey {
                feed: 1,
                station: "a".into(),
            }),
            None,
        )
        .unwrap();
    let manual = core.request(request(now + 2)).unwrap();
    assert_eq!(manual["channel_guide"]["kind"], "manual");
    assert_eq!(saved_at(&core), now + 2);
}

#[test]
fn source_list_reads_the_last_scheduled_coverage_snapshot() {
    let (mut core, _, now) = seeded("coverage-snapshot");
    let open =
        |core: &mut Core| core.request(Request::GuideSourceList).unwrap()["guide_report"].clone();
    assert!(open(&mut core)["coverage_snapshot"].is_null());
    assert_eq!(open(&mut core)["feeds"].as_array().unwrap().len(), 1);

    let first = core
        .request(Request::UpdateGuideCoverageSnapshot { now })
        .unwrap()["guide_coverage_snapshot"]
        .clone();
    assert_eq!(first["checked"], now);
    assert_eq!(open(&mut core)["coverage_snapshot"], first);

    let _ = core
        .request(Request::GuideReport { now: now + 3600 })
        .unwrap();
    assert_eq!(open(&mut core)["coverage_snapshot"], first);
    let repeated = core
        .request(Request::UpdateGuideCoverageSnapshot { now: now + 1 })
        .unwrap();
    assert_eq!(repeated["guide_coverage_snapshot"], first);

    let later = now + 3600;
    let _ = core
        .request(Request::UpdateGuideCoverageSnapshot { now: later })
        .unwrap();
    assert_eq!(open(&mut core)["coverage_snapshot"]["checked"], later);
}

#[test]
fn coverage_merges_overlaps_excludes_unbound_and_keeps_validation_distinct() {
    let (mut core, _, now) = seeded("coverage");
    let store = core.guide.as_ref().unwrap();
    store.0.execute("DELETE FROM airings", []).unwrap();
    insert(&core, now - 10, now + 50, "current");
    insert(&core, now + 25, now + 60, "overlap");
    insert(&core, now + 120, now + 180, "next");
    insert(&core, now + 4 * 86400, now + 5 * 86400, "far");
    store
        .unchanged(
            1,
            1,
            guide::Validation {
                checked: now + 1,
                ..Default::default()
            },
        )
        .unwrap();
    store.failed(1, 1).unwrap();
    let data = core.request(Request::GuideCoverage { now }).unwrap();
    let feed = &data["guide_coverage"]["feeds"][0];
    assert_eq!(feed["checked"], now + 1);
    assert_eq!(feed["changed"], now);
    assert_eq!(feed["samples"], 2);
    assert_eq!(feed["changes"], 1);
    assert_eq!(feed["coverage"]["covered_seconds"], 120);
    assert_eq!(feed["coverage"]["stations"], 2);
    assert_eq!(feed["coverage"]["gaps"], 3);
    assert_eq!(feed["coverage"]["live"], 1);
    assert_eq!(feed["coverage"]["last_end"], now + 180);
}

#[test]
fn channel_rolls_on_start_end_and_entry_without_polling() {
    let (mut core, id, now) = seeded("channel-clock");
    let ask = |now, compact| Request::ChannelGuide {
        id: id.clone(),
        feed: None,
        station: None,
        until: None,
        now,
        compact,
    };
    let view = core.request(ask(now, true)).unwrap();
    assert_eq!(view["channel_guide"]["wake_at"], epoch("17:30"));
    assert_eq!(view["channel_guide"]["rows"].as_array().unwrap().len(), 2);
    let next = core.request(ask(epoch("17:30"), true)).unwrap();
    assert_eq!(next["channel_guide"]["wake_at"], epoch("18:00"));
    let end = now + guide_policy::HORIZON;
    insert(&core, end, end + 3600, "edge");
    assert_eq!(
        core.request(ask(now, false)).unwrap()["channel_guide"]["wake_at"],
        now + 1
    );
    assert!(
        core.request(ask(now + 1, false)).unwrap()["channel_guide"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["title"] == "edge")
    );
}

#[test]
fn warm_decisions_skip_repeated_rules_and_never_outlive_rule_changes() {
    let (mut core, id, now) = seeded("warm-rules");
    let warm = || Request::PrepareGuideWindow {
        now,
        current: Some(id.clone()),
    };
    let page = || Request::ProgrammeWindow {
        index: 0,
        reference: now,
        current: None,
        filter: Default::default(),
    };
    // Limit to the selected station so any matcher calls are attributable to it.
    core.guide
        .as_ref()
        .unwrap()
        .0
        .execute("DELETE FROM airings WHERE station='b'", [])
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack("sport", vec![rule("cup", "Cup", &["Match & Cup"], "title")]),
    );
    insert(&core, now + 4000, now + 4200, "unknown");
    assert_eq!(core.request(warm()).unwrap()["matched"], 2);
    programme_rules::MATCH_CALLS.with(|n| n.set(0));
    let result = core.request(page()).unwrap();
    assert_eq!(result["guide_page"]["total"], 3);
    assert_eq!(programme_rules::MATCH_CALLS.with(|n| n.get()), 0);
    install_programme_pack(
        &mut core,
        programme_pack("sport", vec![rule("new", "New", &["unknown"], "title")]),
    );
    assert_eq!(core.request(warm()).unwrap()["matched"], 2);
    core.request(page()).unwrap();
    assert!(
        core.guide_page
            .as_ref()
            .unwrap()
            .programmes
            .iter()
            .any(|p| p.title == "unknown" && p.recognition.is_some())
    );
    install_programme_pack(
        &mut core,
        programme_pack(
            "sport",
            vec![rule(
                "complex",
                "Complex",
                &["Original <notes>"],
                "description",
            )],
        ),
    );
    assert_eq!(core.request(warm()).unwrap()["matched"], 0);
    programme_rules::MATCH_CALLS.with(|n| n.set(0));
    core.request(page()).unwrap();
    assert!(programme_rules::MATCH_CALLS.with(|n| n.get()) > 0);
}

#[test]
fn activity_reorders_only_due_sources_after_three_samples() {
    let mut core = fixture_core();
    let db = core.guide.as_mut().unwrap();
    for (id, key) in [(1, "a"), (2, "b")] {
        for round in 0..3 {
            let title = if id == 1 { 0 } else { round };
            let file = Fixture::new(
                "activity",
                &format!(
                    "<tv><channel id='{key}'><display-name>{key}</display-name></channel><programme start='20261216163000' stop='20261216173000' channel='{key}'><title>Test {title}</title></programme></tv>"
                ),
                false,
            );
            let mut update = file.update(id, "same-guide", round);
            update.validation.checked = 100 + round as i64;
            db.import(update).unwrap();
            if id == 2 && round == 1 {
                assert_eq!(db.due(&core.channels, 8000, None).unwrap(), vec![1, 2]);
            }
        }
    }
    assert!(db.due(&core.channels, 7301, None).unwrap().is_empty());
    assert_eq!(db.due(&core.channels, 7302, None).unwrap(), vec![2, 1]);
    db.automatic(2, false).unwrap();
    assert_eq!(db.due(&core.channels, 7302, None).unwrap(), vec![1]);
}
