use super::*;
use std::sync::Arc;

fn guide(label: &str, titles: &[&str]) -> Core {
    let mut core = fixture_core();
    let mut xml = String::from(r#"<tv><channel id="a"><display-name>A</display-name></channel>"#);
    for (i, title) in titles.iter().enumerate() {
        let desc = if i < 2 { "Original" } else { "ORIGINAL" };
        xml.push_str(&format!(r#"<programme start="2026121616{i:02}00" stop="2026121616{:02}00" channel="a"><title>{title}</title><sub-title>Part {i}</sub-title><desc>{desc}</desc></programme>"#,i+1));
    }
    xml.push_str("</tv>");
    let file = Fixture::new(label, &xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    core
}

fn install_series(core: &mut Core) {
    let mut series = rule("one", "Series", &["First", "Second"], "title");
    series["kind"] = json!("programme");
    series["descriptions"] = json!({"en":"Editorial"});
    let mut other = rule("two", "Other", &[], "title");
    other["kind"] = json!("programme");
    let mut pack: Value =
        serde_json::from_str(&programme_pack("test", vec![series, other])).unwrap();
    pack["categories"][0]["background"] = json!({"preview":"1".repeat(64),"full":"2".repeat(64)});
    install_programme_pack(core, pack.to_string());
}

#[test]
fn aliases_share_materials_but_keep_per_airing_evidence_and_release_on_close() {
    let mut core = guide("sharing", &["First", "Second", "Other"]);
    install_series(&mut core);
    let page = programme_page(&mut core, "");
    let rows = &core.guide_page.as_ref().unwrap().programmes;
    assert_eq!(rows.len(), 3);
    let first = rows[0].recognition.as_ref().unwrap();
    let second = rows[1].recognition.as_ref().unwrap();
    let other = rows[2].recognition.as_ref().unwrap();
    assert!(Arc::ptr_eq(first, second));
    assert!(!Arc::ptr_eq(first, other));
    assert!(Arc::ptr_eq(&first.target.category, &other.target.category));
    assert!(Arc::ptr_eq(
        first.target.resources.category.as_ref().unwrap(),
        other.target.resources.category.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(&rows[0].description, &rows[1].description));
    assert_eq!(rows[2].description.as_ref(), "ORIGINAL");
    assert_ne!(rows[0].title, rows[1].title);
    assert_ne!(rows[0].subtitle, rows[1].subtitle);
    assert_ne!(rows[0].start, rows[1].start);
    assert_ne!(
        rows[0].channels[0].subject().title,
        rows[1].channels[0].subject().title
    );
    let hit = Arc::downgrade(first);
    let desc = Arc::downgrade(&rows[0].description);
    core.request(Request::CloseProgrammes {
        token: page["token"].as_u64().unwrap(),
    })
    .unwrap();
    assert!(hit.upgrade().is_none() && desc.upgrade().is_none());
}

#[test]
fn same_target_separates_manual_evidence_and_category_override_from_other_rules() {
    let mut core = guide("sharing-manual", &["First", "Second", "Other"]);
    install_series(&mut core);
    let id = "programme:test/one";
    let origin = &core.channels[0].programme_origins[0];
    let subject = programme_preferences::Subject {
        slot: origin.slot,
        anchor: origin.anchor.clone(),
        title: programme_rules::title_key("First"),
    };
    core.catalog
        .set_programme_correction(&subject, Some(id))
        .unwrap();
    core.catalog
        .set_programme_category(id, Some("My category"))
        .unwrap();
    core.mark_programmes_changed();
    let page = programme_page(&mut core, "");
    let rows = &page["programmes"];
    assert_eq!(rows[0]["recognition"]["manual"], true);
    assert_eq!(rows[1]["recognition"]["manual"], false);
    for i in [0, 1] {
        assert_eq!(rows[i]["recognition"]["target"]["category"], "My category");
        assert!(rows[i].get("artwork").is_none());
    }
    assert_eq!(rows[2]["artwork"][0]["full"], "2".repeat(64));
}

#[test]
fn builtin_hits_keep_each_original_spelling_even_after_an_alias() {
    let titles = ["CCTV新闻联播", "cctv新聞聯播", "CCTV新闻联播"];
    let mut core = guide("sharing-alias", &titles);
    let page = programme_page(&mut core, "");
    let rows = &page["programmes"];
    let target = &rows[0]["recognition"]["target"]["id"];
    assert!(builtin::is_programme(target.as_str().unwrap()));
    for (i, title) in titles.iter().enumerate() {
        let hit = &rows[i]["recognition"]["target"];
        assert_eq!(&hit["id"], target);
        assert_eq!(hit["name"], *title);
        assert_eq!(rows[i]["title"], *title);
    }
}

#[test]
fn fanout_pages_preserve_last_choice_correction_and_shared_routes() {
    let mut core = Core::open(":memory:").unwrap();
    core.open_guide().unwrap();
    let mut playlist = String::from("#EXTM3U\n");
    for i in 0..97 {
        playlist.push_str(&format!(
            "#EXTINF:-1 tvg-id=\"id{i}\",Station {i}\nhttps://example.invalid/{i}\n"
        ));
    }
    core.request(Request::Import {
        slot: 1,
        name: "Test".into(),
        namespace: "same-guide".into(),
        text: playlist,
        base: None,
    })
    .unwrap();
    let mut xml = String::from(r#"<tv><channel id="a"><display-name>A</display-name></channel>"#);
    for i in 0..800 {
        xml.push_str(&format!(r#"<programme start="20261216160000" stop="20261216170000" channel="a"><title>Test {i}</title></programme>"#));
    }
    xml.push_str("</tv>");
    let file = Fixture::new("fanout-budget", &xml, false);
    let db = core.guide.as_mut().unwrap();
    db.import(file.update(1, "same-guide", 0)).unwrap();
    for channel in core.channels.iter() {
        db.bind(
            channel,
            Some(guide::StationKey {
                feed: 1,
                station: "a".into(),
            }),
            None,
        )
        .unwrap();
    }
    let page = programme_page(&mut core, "Station 96");
    assert_eq!(page["truncated"], true);
    assert_eq!(page["total"], 65536 / 97);
    let rows = &core.guide_page.as_ref().unwrap().programmes;
    assert_eq!(rows.len(), 65536 / 97);
    assert!(std::ptr::eq(&*rows[0].channels[0], &*rows[1].channels[0]));
    let token = page["token"].as_u64().unwrap();
    let first = &page["programmes"][0];
    assert_eq!(first["choice_total"], 97);
    let programme = first["id"].as_str().unwrap().to_owned();
    let mut choices = first["channels"].as_array().unwrap().clone();
    assert_eq!(choices.len(), 32);
    core.request(Request::TrimMemory).unwrap();
    let next = |offset| Request::ProgrammeChoices {
        token,
        programme: programme.clone(),
        offset,
    };
    for offset in [32, 64, 96] {
        let values = core.request(next(offset)).unwrap();
        choices.extend_from_slice(values["choices"].as_array().unwrap());
    }
    assert_eq!(
        choices
            .iter()
            .map(|c| c["id"].as_str().unwrap())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        97
    );
    assert!(core.request(next(97)).is_err());
    let channel = choices.last().unwrap()["id"].as_str().unwrap().to_owned();
    let menu = core
        .open_programme_correction(token, programme.clone(), channel.clone(), 1)
        .unwrap();
    let edit = menu["programme_correction"]["token"].as_u64().unwrap();
    assert_eq!(
        menu["programme_correction"]["channel"],
        choices.last().unwrap()["name"]
    );
    core.request(Request::ReleaseContext {
        channel: None,
        programme: None,
        correction: Some(edit),
    })
    .unwrap();
    assert!(core.correction.is_none());
    let selected = core
        .request(Request::SelectProgramme {
            token,
            programme: programme.clone(),
            channel,
            source: Some(1),
            wall: epoch("16:10"),
            now: 0,
        })
        .unwrap();
    assert_eq!(selected["command"]["kind"], "start");
    core.request(Request::CloseProgrammes { token }).unwrap();
    assert!(core.request(next(32)).is_err());
}

#[test]
fn closing_a_preview_cannot_clear_a_newer_one() {
    let mut core = fixture_core();
    let text = programme_pack("demo", vec![rule("one", "Demo", &[], "title")]);
    let first = core.preview_programme_pack(text.clone()).unwrap()["programme_preview"]["token"]
        .as_u64()
        .unwrap();
    let second = core.preview_programme_pack(text).unwrap()["programme_preview"]["token"]
        .as_u64()
        .unwrap();
    let close = |id| Request::ReleaseContext {
        channel: None,
        programme: Some(id),
        correction: None,
    };
    core.request(close(first)).unwrap();
    assert_eq!(core.programme_rule_preview.as_ref().unwrap().0, second);
    core.request(close(second)).unwrap();
    assert!(core.programme_rule_preview.is_none());
}
