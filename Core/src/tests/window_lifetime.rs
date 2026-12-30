use super::*;
use std::sync::Arc;

fn fixture(label: &str) -> (Core, Fixture) {
    let mut core = fixture_core();
    let file = Fixture::new(label, GUIDE_XML, false);
    let mut update = file.update(1, "same-guide", 0);
    update.validation.etag = Some("v1".into());
    core.guide.as_mut().unwrap().import(update).unwrap();
    install_programme_pack(
        &mut core,
        programme_pack(
            "cup",
            vec![rule("cup", "Cup series", &["Match & Cup"], "title")],
        ),
    );
    (core, file)
}

fn open(core: &mut Core, time: &str, until: &str) -> Value {
    let current = core
        .channels
        .iter()
        .find(|c| c.name == "Fixture B")
        .unwrap()
        .id
        .clone();
    core.request(Request::GuideWindow {
        reference: Some(epoch(time)),
        from: epoch("16:45"),
        until: epoch(until),
        current: Some(current),
        filter: Default::default(),
    })
    .unwrap()["guide_page"]
        .clone()
}

fn result(core: &Core) -> Arc<programme_preferences::Recognition> {
    core.guide_page.as_ref().unwrap().programmes[0]
        .recognition
        .clone()
        .unwrap()
}

#[test]
fn same_window_reuses_recognition_across_boundaries_rewind_and_unchanged_checks() {
    let (mut core, _file) = fixture("window-clock");
    let (mut fresh, _file2) = fixture("window-control");
    let page = open(&mut core, "16:45", "20:00");
    let token = page["token"].as_u64().unwrap();
    let matched = result(&core);
    core.guide
        .as_ref()
        .unwrap()
        .unchanged(1, 1, Default::default())
        .unwrap();
    core.guide.as_ref().unwrap().failed(1, 1).unwrap();
    for time in ["16:46", "17:15", "17:30", "19:00", "16:45"] {
        let mut reused = open(&mut core, time, "20:00");
        fresh.guide_page = None;
        let mut rebuilt = open(&mut fresh, time, "20:00");
        for p in [&mut reused, &mut rebuilt] {
            p.as_object_mut().unwrap().remove("token");
        }
        assert_eq!(reused, rebuilt, "{time}");
        assert!(Arc::ptr_eq(&matched, &result(&core)));
    }
    assert!(core.valid_page(token).is_err());
    core.request(Request::CloseProgrammes { token }).unwrap();
    assert!(core.guide_page.is_some());
    let token = core.guide_page.as_ref().unwrap().token;
    core.request(Request::CloseProgrammes { token }).unwrap();
    assert_eq!(Arc::strong_count(&matched), 1);
}

#[test]
fn changed_window_or_any_input_revision_forces_fresh_recognition() {
    let (mut core, file) = fixture("window-invalidation");
    open(&mut core, "16:45", "20:00");
    for cause in ["bounds", "guide", "catalog", "editorial"] {
        let old = result(&core);
        match cause {
            "bounds" => {}
            "guide" => {
                core.guide
                    .as_mut()
                    .unwrap()
                    .import(file.update(1, "same-guide", 1))
                    .unwrap();
            }
            "catalog" => {
                core.publish().unwrap();
            }
            _ => core.mark_programmes_changed(),
        }
        open(&mut core, "16:45", "19:00");
        assert!(!Arc::ptr_eq(&old, &result(&core)), "{cause}");
    }
}

#[test]
fn truncated_window_refills_when_omitted_airing_starts_before_the_next_known_stop() {
    let mut core = fixture_core();
    let mut xml = String::from(r#"<tv><channel id="a"><display-name>A</display-name></channel>"#);
    for i in 0..8000 {
        let stop = if i == 0 { "170000" } else { "180000" };
        xml.push_str(&format!(r#"<programme channel="a" start="20261216163000" stop="20261216{stop}"><title>Dense {i}</title></programme>"#));
    }
    xml.push_str(r#"<programme channel="a" start="20261216171500" stop="20261216173000"><title>Later</title></programme></tv>"#);
    let file = Fixture::new("refill", &xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    let page = open(&mut core, "16:45", "20:00");
    assert_eq!(page["truncated"], true);
    let advance = |token, time| Request::AdvanceProgrammes {
        token,
        reference: epoch(time),
        focus: None,
        current: None,
        filter: discovery::Filter {
            text: "Later".into(),
            ..Default::default()
        },
    };
    let first = core
        .request(advance(page["token"].as_u64().unwrap(), "17:00"))
        .unwrap();
    let next = &first["guide_page"];
    assert_eq!(next["wake_at"], epoch("17:15"));
    let second = core
        .request(advance(next["token"].as_u64().unwrap(), "17:15"))
        .unwrap();
    let refreshed = &second["guide_page"];
    assert_eq!(refreshed["truncated"], false);
    assert_eq!(refreshed["programmes"][0]["title"], "Later");
    assert_eq!(refreshed["programmes"][0]["live"], true);
    assert_eq!(refreshed["wake_at"], epoch("17:30"));
}
