use super::*;
use programme_rules::{COMPILES, MATCH_CALLS};
use std::sync::Arc;

fn setup(label: &str, field: &str, alias: &str) -> Core {
    let mut core = fixture_core();
    let file = Fixture::new(label, GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack("test", vec![rule("cup", "Cup", &[alias], field)]),
    );
    core
}

fn change(core: &mut Core, input: Value) -> Result<Value, &'static str> {
    core.request(Request::EditLibrary {
        version: core.programme_version,
        edit: serde_json::from_value(input).unwrap(),
    })
}

#[test]
fn personal_edits_refresh_visible_flags_without_reopening_the_window() {
    let mut core = setup("d4-personal", "title", "Match & Cup");
    let before = programme_page(&mut core, "Match");
    let old = before["token"].as_u64().unwrap();
    let desc = core.guide_page.as_ref().unwrap().programmes[0]
        .description
        .clone();
    let id = "programme:test/cup";
    let counts = (MATCH_CALLS.get(), COMPILES.get());
    assert!(counts.0 > 0 && counts.1 > 0);
    for edit in [
        json!({"operation":"follow","id":id,"enabled":true}),
        json!({"operation":"create","name":"Group"}),
        json!({"operation":"assign","id":id,"name":"Group","enabled":true}),
        json!({"operation":"rename","name":"Group","value":"Final"}),
    ] {
        change(&mut core, edit).unwrap();
    }
    assert!(core.valid_page(old).is_err());
    assert_eq!(
        core.request(Request::ProgrammePage {
            token: old,
            offset: 0
        })
        .unwrap()["guide_page"],
        before
    );
    let after = programme_page(&mut core, "Match");
    assert_eq!(after["programmes"][0]["recognition"]["followed"], true);
    assert_eq!(
        after["programmes"][0]["recognition"]["groups"],
        json!(["Final"])
    );
    let page = core.guide_page.as_ref().unwrap();
    assert!(Arc::ptr_eq(&desc, &page.programmes[0].description));
    assert!(
        page.programmes
            .iter()
            .flat_map(|p| &p.channels)
            .filter_map(|c| c.recognition.as_ref())
            .all(|r| r.followed && r.groups.contains("Final"))
    );
    assert_eq!(counts, (MATCH_CALLS.get(), COMPILES.get()));
    change(
        &mut core,
        json!({"operation":"block","id":id,"enabled":true}),
    )
    .unwrap();
    assert_eq!(programme_page(&mut core, "Match")["total"], 0);
    assert_eq!(counts.1, COMPILES.get());
}

#[test]
fn updated_guide_reuses_automatic_title_hits_and_misses_only() {
    let mut core = setup("d4-before", "title", "Match & Cup");
    programme_page(&mut core, "");
    let next = Fixture::new(
        "d4-after",
        &GUIDE_XML.replace("Time inferred", "New title"),
        false,
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(next.update(1, "same-guide", 1))
        .unwrap();
    let n = MATCH_CALLS.get();
    let page = programme_page(&mut core, "");
    assert_eq!(MATCH_CALLS.get() - n, 1);
    core.guide_page = None;
    let fresh = programme_page(&mut core, "");
    assert_eq!(page["programmes"], fresh["programmes"]);
    let mut core = setup("d4-context", "description", "Original <notes>");
    let before = programme_page(&mut core, "Match");
    let next = Fixture::new(
        "d4-changed",
        &GUIDE_XML.replace("Original <notes>", "New evidence"),
        false,
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(next.update(1, "same-guide", 1))
        .unwrap();
    let after = programme_page(&mut core, "Match");
    assert!(
        before["programmes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| !p["recognition"].is_null())
    );
    assert!(
        after["programmes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["recognition"].is_null())
    );
}

#[test]
fn history_uses_old_bindings_but_only_classifies_removed_slots() {
    let mut core = fixture_core();
    let file = Fixture::new("d4-retained", GUIDE_XML, false);
    let update = |file: &Fixture, revision| {
        let mut request = file.update(1, "same-guide", revision);
        request.validation.checked = epoch("20:00");
        request
    };
    let guide = core.guide.as_mut().unwrap();
    guide.import(update(&file, 0)).unwrap();
    // A non-existent rule DB proves no background reader was opened.
    let source = || guide::HistorySource::Catalog("/nonexistent/d4-no-rule-catalog.sqlite");
    guide
        .publish_from(update(&file, 1), source(), || false)
        .unwrap();
    let before = guide.version().unwrap();
    let changed = Fixture::new(
        "d4-removed",
        &GUIDE_XML.replace("20261216113000 -0500", "20261216113100 -0500"),
        false,
    );
    assert!(
        guide
            .publish_from(update(&changed, 2), source(), || false)
            .is_err()
    );
    assert_eq!(guide.version().unwrap(), before);
    assert_eq!(guide.access(1).unwrap().unwrap().feed.revision, 2);
}

#[test]
fn regular_due_checks_do_not_compile_programme_rules() {
    let mut core = setup("d4-due", "title", "Match & Cup");
    assert!(core.editorial.is_none());
    let n = COMPILES.get();
    for now in [1, 3599, 7200, 9000] {
        core.request(Request::DueGuides { now }).unwrap();
    }
    assert_eq!(COMPILES.get(), n);
    for now in [3600, 3601] {
        core.request(Request::DueGuides { now }).unwrap();
    }
    assert_eq!(COMPILES.get(), n + 1);
}

#[test]
fn language_change_keeps_channel_origins_and_compiled_index() {
    let mut core = fixture_core();
    let text=json!({"version":3,"kind":"channel","id":"test","name":"Test","channels":[
        {"id":"a","name":"Default","group":"Test","localizedNames":{"zh-Hans":"测试"},"match":{"channelIds":["a"]}}
    ]}).to_string();
    let token = core.request(Request::PreviewRules { text }).unwrap()["preview"]["token"]
        .as_u64()
        .unwrap();
    core.request(Request::InstallRules { token }).unwrap();
    let origin = core.channels[0].programme_origins[0].clone();
    let summary = core.channel_rules.summaries.as_ptr();
    for (language, label) in [("zh-Hans", "测试"), ("en", "Default")] {
        let reply = core
            .request(Request::ChannelDisplay {
                known_catalog: Some(core.catalog_version),
                language: Some(language.into()),
                show_adult: false,
            })
            .unwrap();
        assert_eq!(
            reply["channel_names"],
            json!({(core.channels[0].id.clone()): label})
        );
        assert_eq!(reply["catalog_version"], core.catalog_version);
        assert!(reply.get("channels").is_none() && reply.get("directory").is_none());
        assert!(Arc::ptr_eq(&origin, &core.channels[0].programme_origins[0]));
        assert_eq!(summary, core.channel_rules.summaries.as_ptr());
    }
    core.publish().unwrap();
    assert_eq!(summary, core.channel_rules.summaries.as_ptr());
    core.request(Request::RemoveRules { id: "test".into() })
        .unwrap();
    assert_eq!(core.channels[0].name, "Fixture A");
}

#[test]
fn visible_page_ticks_preserve_airings_and_reject_late_wakes() {
    let mut core = setup("d5-clock", "title", "Match & Cup");
    let page = programme_page(&mut core, "");
    let focus = page["programmes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["title"] == "Match & Cup" && item["start"] == epoch("16:30"))
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let token = page["token"].as_u64().unwrap();
    let calls = MATCH_CALLS.get();
    let advance = |token, at| Request::AdvanceProgrammes {
        token,
        reference: epoch(at),
        focus: Some(focus.into()),
        current: None,
        filter: Default::default(),
    };
    let at_start = core.request(advance(token, "16:45")).unwrap();
    let live = &at_start["guide_page"];
    assert_eq!(live["restored"], focus);
    assert_eq!(live["programmes"][0]["live"], true);
    assert_eq!(live["wake_at"], epoch("17:15"));
    assert_eq!(core.request(advance(token, "17:15")), Err("staleProgramme"));
    let at_stop = core.request(advance(token + 1, "17:15")).unwrap();
    let later = &at_stop["guide_page"];
    assert!(later["wake_at"].as_i64().unwrap() > epoch("17:15"));
    assert!(
        later["programmes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == later["restored"])
    );
    let rewind = core.request(advance(token + 2, "16:00")).unwrap();
    assert_eq!(rewind["guide_page"]["programmes"], page["programmes"]);
    assert_eq!(MATCH_CALLS.get(), calls);
    let rolled = core.request(advance(token + 3, "20:00")).unwrap();
    assert_eq!(rolled["guide_page"]["from"], epoch("20:00"));
    assert_eq!(rolled["guide_page"]["until"], epoch("20:00") + 14400);
    core.request(Request::CloseProgrammes { token: token + 4 })
        .unwrap();
    assert_eq!(
        core.request(advance(token + 4, "20:01")),
        Err("staleProgramme")
    );
}

#[test]
fn expired_focus_falls_back_to_a_visible_row_without_selecting_it() {
    let mut core = setup("d5-expired", "title", "Match & Cup");
    let page = programme_page(&mut core, "");
    let news = &page["programmes"][0];
    assert_eq!(news["title"], "News");
    let result = core
        .request(Request::AdvanceProgrammes {
            token: page["token"].as_u64().unwrap(),
            reference: epoch("16:45"),
            focus: Some(news["id"].as_str().unwrap().into()),
            current: None,
            filter: Default::default(),
        })
        .unwrap();
    let refreshed = &result["guide_page"];
    assert_ne!(refreshed["restored"], news["id"]);
    assert_eq!(refreshed["restored"], refreshed["programmes"][0]["id"]);
    assert!(refreshed["current"].is_null());
}
