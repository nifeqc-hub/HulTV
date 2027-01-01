use super::*;
use crate::guide::ImportGuide;
use flate2::{Compression, write::GzEncoder};
use std::{fs, io::Write, path::PathBuf};

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str, body: &str, gzip: bool) -> Self {
        let path = std::env::temp_dir().join(format!("iptv-p3-{}-{label}.xml", std::process::id()));
        if gzip {
            let mut output =
                GzEncoder::new(fs::File::create(&path).unwrap(), Compression::default());
            output.write_all(body.as_bytes()).unwrap();
            output.finish().unwrap();
        } else {
            fs::write(&path, body).unwrap();
        }
        Self(path)
    }

    fn update(&self, id: u32, namespace: &str, revision: u64) -> ImportGuide {
        ImportGuide {
            id,
            name: format!("Fixture feed {id}"),
            namespace: namespace.into(),
            credential_ref: "test-ref".into(),
            expected_revision: revision,
            replacement_version: None,
            validation: Default::default(),
            file: self.0.to_str().unwrap().into(),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
    }
}

fn fixture_core() -> Core {
    let mut core = Core::open(":memory:").unwrap();
    core.open_guide().unwrap();
    let m3u = "#EXTM3U\n#EXTINF:-1 tvg-id=\"a\",Fixture A\nhttps://example.invalid/a\n#EXTINF:-1 tvg-id=\"b\",Fixture B\nhttps://example.invalid/b\n";
    core.request(Request::Import {
        slot: 1,
        name: "A".into(),
        namespace: "same-guide".into(),
        text: m3u.into(),
        base: None,
    })
    .unwrap();
    core.request(Request::Import {
        slot: 2,
        name: "B".into(),
        namespace: "same-guide".into(),
        text: m3u.replace("example.invalid", "backup.invalid"),
        base: None,
    })
    .unwrap();
    core.open_guide().unwrap();
    core
}

const GUIDE_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE tv SYSTEM "xmltv.dtd">
<tv>
 <channel id="a"><display-name>Guide A</display-name></channel>
 <channel id="b"><display-name>Guide B</display-name></channel>
 <programme start="20261217003000 +0800" stop="20261217013000 +0800" channel="a">
   <title>Match &amp; Cup</title><desc><![CDATA[Original <notes>]]></desc><episode-num system="event-id">match-7</episode-num>
 </programme>
 <programme start="20261216113000 -0500" stop="20261216121500 -0500" channel="b">
   <title>Match &amp; Cup</title><episode-num system="event-id">match-7</episode-num>
 </programme>
 <programme start="20261216173000 +0000" stop="20261216180000 +0000" channel="a">
   <title>Match &amp; Cup</title><episode-num system="event-id">match-7</episode-num>
 </programme>
 <programme start="20261216161500" stop="20261216164500" channel="a"><title>News</title></programme>
 <programme start="20261216161500" stop="20261216164500" channel="b"><title>News</title></programme>
 <programme start="20261216180000" channel="b"><title>Time inferred</title></programme>
 <programme start="20261216190000" channel="b"><title>End unknown</title></programme>
 <programme start="20261216160000 EST" channel="a"><title>Unknown offset</title></programme>
</tv>"#;

fn epoch(value: &str) -> i64 {
    let parts: Vec<_> = value
        .split(':')
        .map(|part| part.parse::<u8>().unwrap())
        .collect();
    let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
    day.and_hms_opt(parts[0] as u32, parts[1] as u32, 0)
        .unwrap()
        .and_utc()
        .timestamp()
}

#[test]
fn guide_binding_requires_unique_exact_id_in_the_declared_namespace() {
    let mut core = fixture_core();
    let a = core.channels[0].id.clone();
    let file = Fixture::new("binding", GUIDE_XML, true);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "other-guide", 0))
        .unwrap();
    assert_eq!(
        core.request(Request::GuideBinding { id: a.clone() })
            .unwrap()["guide_binding"]["kind"],
        "unbound"
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(2, "same-guide", 0))
        .unwrap();
    assert_eq!(
        core.request(Request::GuideBinding { id: a.clone() })
            .unwrap()["guide_binding"]["kind"],
        "automatic"
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(3, "same-guide", 0))
        .unwrap();
    assert_eq!(
        core.request(Request::GuideBinding { id: a.clone() })
            .unwrap()["guide_binding"]["kind"],
        "ambiguous"
    );

    let binding = core
        .request(Request::BindGuide {
            expected: None,
            id: a.clone(),
            feed: Some(1),
            station: Some("b".into()),
        })
        .unwrap();
    assert_eq!(binding["guide_binding"]["kind"], "manual");
    assert_eq!(binding["guide_binding"]["station"]["id"], "b");
    let updated = GUIDE_XML
        .replace("id=\"b\"", "id=\"c\"")
        .replace("channel=\"b\"", "channel=\"c\"");
    let missing = Fixture::new("missing-station", &updated, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(missing.update(1, "other-guide", 1))
        .unwrap();
    assert_eq!(
        core.request(Request::GuideBinding { id: a.clone() })
            .unwrap()["guide_binding"]["kind"],
        "missing"
    );
    let cleared = core
        .request(Request::BindGuide {
            expected: None,
            id: a,
            feed: None,
            station: None,
        })
        .unwrap();
    assert_eq!(cleared["guide_binding"]["kind"], "ambiguous");
}

#[test]
fn programme_occurrence_merges_equivalent_time_and_never_crosses_selected_channel() {
    let mut core = fixture_core();
    let file = Fixture::new("programme", GUIDE_XML, false);
    let stats = core
        .guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    assert_eq!((stats.airings, stats.skipped), (7, 1));
    let reply = core
        .request(Request::GuideWindow {
            reference: None,
            from: epoch("16:00"),
            until: epoch("20:00"),
            current: None,
            filter: discovery::Filter {
                text: "".into(),
                ..Default::default()
            },
        })
        .unwrap();
    let token = reply["guide_page"]["token"].as_u64().unwrap();
    let programmes = reply["guide_page"]["programmes"].as_array().unwrap();
    assert_eq!(programmes.len(), 6);
    assert_eq!(
        programmes
            .iter()
            .filter(|programme| programme["title"] == "News")
            .count(),
        2
    );
    let merged = programmes
        .iter()
        .find(|programme| programme["start"] == epoch("16:30"))
        .unwrap();
    assert_eq!(merged["title"], "Match & Cup");
    assert_eq!(merged["description"], "Original <notes>");
    assert_eq!(
        merged["channels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|choice| choice["id"].as_str().unwrap())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        2
    );
    let inferred = programmes
        .iter()
        .find(|programme| programme["title"] == "Time inferred")
        .unwrap();
    assert_eq!(inferred["stop"], epoch("19:00"));
    let unknown = programmes
        .iter()
        .find(|programme| programme["title"] == "End unknown")
        .unwrap();
    assert!(unknown["stop"].is_null());
    let programme = merged["id"].as_str().unwrap().to_owned();
    let channel = core.channels[1].id.clone();
    let select = |wall| Request::SelectProgramme {
        token,
        programme: programme.clone(),
        channel: channel.clone(),
        source: None,
        wall,
        now: 0,
    };
    assert_eq!(
        core.request(select(epoch("17:17"))),
        Err("programmeNotLive")
    );
    let command = core.request(select(epoch("16:40"))).unwrap();
    assert_eq!(command["command"]["address"], "https://example.invalid/b");

    let malformed = Fixture::new("malformed", "<tv><programme", false);
    assert!(
        core.guide
            .as_mut()
            .unwrap()
            .import(malformed.update(1, "same-guide", 1))
            .is_err()
    );
    assert_eq!(core.guide.as_ref().unwrap().version().unwrap(), 1);
    assert_eq!(core.guide.as_ref().unwrap().feeds().unwrap()[0].airings, 7);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 1))
        .unwrap();
    assert_eq!(core.request(select(epoch("16:40"))), Err("staleProgramme"));
    let release = core
        .request(Request::Media {
            failure_code: None,
            attempt: 1,
            event: MediaEvent::Failure,
            now: 10,
        })
        .unwrap();
    assert_eq!(release["command"]["kind"], "release");
    let fallback = core
        .request(Request::Media {
            failure_code: None,
            attempt: 1,
            event: MediaEvent::Released,
            now: 15,
        })
        .unwrap();
    // The first fallback changes decoders on the selected line. Only after both
    // fail may playback consume the backup, still on the selected channel.
    assert_eq!(command["command"]["engine"], "tvEngine");
    assert_eq!(fallback["command"]["engine"], "system");
    assert_eq!(fallback["command"]["address"], "https://example.invalid/b");
    let release = core
        .request(Request::Media {
            failure_code: None,
            attempt: 2,
            event: MediaEvent::Failure,
            now: 20,
        })
        .unwrap();
    assert_eq!(release["command"]["kind"], "release");
    let backup = core
        .request(Request::Media {
            failure_code: None,
            attempt: 2,
            event: MediaEvent::Released,
            now: 25,
        })
        .unwrap();
    assert_eq!(backup["command"]["engine"], "tvEngine");
    assert_eq!(backup["command"]["address"], "https://backup.invalid/b");
}

#[test]
fn xmltv_distinguishes_dst_repetition_and_rejects_embedded_entities_and_depth() {
    let repeated = r#"<tv>
       <programme start="20261101013000 -0400" stop="20261101014500 -0400" channel="a"><title>Show</title></programme>
       <programme start="20261101013000 -0500" stop="20261101014500 -0500" channel="a"><title>Show</title></programme>
       </tv>"#;
    let mut values = Vec::new();
    crate::xmltv::parse(repeated.as_bytes(), |record| {
        if let crate::xmltv::Record::Airing(airing) = record {
            values.push(airing.start);
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(values[1] - values[0], 3600);
    assert!(
        crate::xmltv::parse(
            br#"<!DOCTYPE tv [<!ENTITY custom "opaque">]><tv/>"#.as_slice(),
            |_| Ok(())
        )
        .is_err()
    );
    let nested = format!("<tv>{}</tv>", "<x>".repeat(25) + &"</x>".repeat(25));
    assert_eq!(
        crate::xmltv::parse(nested.as_bytes(), |_| Ok(())).err(),
        Some("guideLimit")
    );
}

#[test]
fn saved_manual_binding_is_available_after_reopen_and_late_import_cannot_replace_guide() {
    let file = Fixture::new("reopen", GUIDE_XML, false);
    let mut path = file.0.clone();
    path.set_extension("sqlite");
    let db = path.to_str().unwrap();
    {
        let mut core = Core::open(db).unwrap();
        core.request(Request::Import {
            slot: 1,
            name: "Live".into(),
            namespace: "".into(),
            base: None,
            text: "#EXTM3U\n#EXTINF:-1 tvg-id=\"a\",Fixture A\nhttps://example.invalid/a\n".into(),
        })
        .unwrap();
        core.open_guide().unwrap();
        core.guide
            .as_mut()
            .unwrap()
            .import(file.update(1, "", 0))
            .unwrap();
        let channel = core.channels[0].id.clone();
        core.request(Request::BindGuide {
            expected: None,
            id: channel,
            feed: Some(1),
            station: Some("a".into()),
        })
        .unwrap();
        assert!(matches!(
            core.guide.as_mut().unwrap().import(file.update(1, "", 0)),
            Err("staleGuideSource")
        ));
    }
    {
        let mut core = Core::open(db).unwrap();
        let channel = core.channels[0].id.clone();
        let binding = core.request(Request::GuideBinding { id: channel }).unwrap();
        assert_eq!(binding["guide_binding"]["kind"], "manual");
        assert_eq!(binding["guide_binding"]["station"]["id"], "a");
    }
    fs::remove_file(guide::database_path(db)).unwrap();
    fs::remove_file(path).unwrap();
}

fn rule(id: &str, name: &str, aliases: &[&str], field: &str) -> Value {
    let mut exact = vec![name];
    exact.extend_from_slice(aliases);
    let mut m = serde_json::Map::new();
    m.insert("exact".into(), json!(exact));
    if field != "title" {
        m.insert("fields".into(), json!([field]));
    }
    json!({"id": id, "name": name, "category": "sports", "kind": "event", "match": m})
}

fn programme_pack(id: &str, programmes: Vec<Value>) -> String {
    json!({"version":3,"kind":"programme","id":id,"name":id,"contentVersion":"r1",
           "categories":[{"id":"sports","path":["体育","比赛"],"sports":true}], "programmes": programmes})
    .to_string()
}

fn install_programme_pack(core: &mut Core, text: String) {
    let preview = core
        .request(Request::PreviewProgrammePack { text })
        .unwrap();
    let token = preview["programme_preview"]["token"].as_u64().unwrap();
    core.request(Request::InstallProgrammePack { token })
        .unwrap();
}

fn programme_page(core: &mut Core, text: &str) -> Value {
    core.request(Request::GuideWindow {
        reference: None,
        from: epoch("16:00"),
        until: epoch("20:00"),
        current: None,
        filter: discovery::Filter {
            text: text.into(),
            ..Default::default()
        },
    })
    .unwrap()["guide_page"]
        .clone()
}

fn correction(core: &mut Core, channel: &str, source: u32) -> Value {
    core.request(Request::NowProgrammeCorrection {
        channel: channel.into(),
        source,
        wall: epoch("16:50"),
    })
    .unwrap()["programme_correction"]
        .clone()
}

fn edit(core: &mut Core, menu: &Value, edit: ProgrammeCorrection) -> Result<Value, &'static str> {
    core.request(Request::ApplyProgrammeCorrection {
        token: menu["token"].as_u64().unwrap(),
        wall: epoch("16:50"),
        edit,
    })
}

#[test]
fn right_key_schedule_uses_rule_visibility_without_requiring_follow() {
    let mut core = fixture_core();
    let fixture = Fixture::new("right-key-rule-selection", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    let pack = "right-key-selection";
    let target = "programme:right-key-selection/cup";
    install_programme_pack(
        &mut core,
        programme_pack(pack, vec![rule("cup", "Cup", &["Match & Cup"], "title")]),
    );
    let reference = epoch("16:20");
    let matching_airings = |core: &mut Core, followed| {
        let reply = core
            .request(Request::ProgrammeWindow {
                reference,
                index: 0,
                current: None,
                filter: discovery::Filter {
                    curated: true,
                    personal_picks: true,
                    followed,
                    ..Default::default()
                },
            })
            .unwrap();
        let page = &reply["guide_page"];
        assert_eq!(page["until"], reference + crate::guide_policy::HORIZON);
        page["programmes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["recognition"]["target"]["id"] == target)
            .count()
    };

    let selection = core
        .pack_programme_selection(Some(pack.into()), reference)
        .unwrap();
    assert_eq!(selection["visible_count"], 1);
    assert!(matching_airings(&mut core, false) > 0);
    assert_eq!(matching_airings(&mut core, true), 0);

    for visible in [false, true] {
        core.request(Request::SetPackProgrammeVisibility {
            pack_id: pack.into(),
            rule_ids: vec!["cup".into()],
            visible,
        })
        .unwrap();
        assert_eq!(matching_airings(&mut core, false) > 0, visible);
    }
}

#[test]
fn right_key_station_probes_keep_ongoing_and_future_airings() {
    let mut core = fixture_core();
    let xml = r#"<tv>
      <channel id="a"><display-name>Guide A</display-name></channel>
      <channel id="b"><display-name>Guide B</display-name></channel>
      <programme start="20261215010000 +0000" stop="20261216163000 +0000" channel="a"><title>Ongoing Match</title></programme>
      <programme start="20261216150000 +0000" stop="20261216162000 +0000" channel="b"><title>Expired Match</title></programme>
      <programme start="20261216170000 +0000" stop="20261216180000 +0000" channel="b"><title>Future Match</title></programme>
    </tv>"#;
    let fixture = Fixture::new("station-window-probes", xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack(
            "station-window-probes",
            vec![
                rule("ongoing", "Ongoing Match", &["Ongoing Match"], "title"),
                rule("expired", "Expired Match", &["Expired Match"], "title"),
                rule("future", "Future Match", &["Future Match"], "title"),
            ],
        ),
    );
    let reply = core
        .request(Request::ProgrammeWindow {
            reference: epoch("16:20"),
            index: 0,
            current: None,
            filter: discovery::Filter {
                curated: true,
                personal_picks: true,
                progressive_schedule: true,
                ..Default::default()
            },
        })
        .unwrap();
    let titles: Vec<_> = reply["guide_page"]["programmes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Ongoing Match", "Future Match"]);
}

#[test]
fn right_key_opens_cached_window_and_loads_later_windows_only_when_browsed() {
    let mut core = fixture_core();
    let xml = r#"<tv>
      <channel id="a"><display-name>Guide A</display-name></channel>
      <programme start="20261216170000 +0000" stop="20261216180000 +0000" channel="a"><title>Early Cup</title></programme>
      <programme start="20261217090000 +0000" stop="20261217100000 +0000" channel="a"><title>Late Cup</title></programme>
    </tv>"#;
    let fixture = Fixture::new("quick-programme-windows", xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack(
            "quick-programme-windows",
            vec![
                rule("early", "Early Cup", &["Early Cup"], "title"),
                rule("late", "Late Cup", &["Late Cup"], "title"),
            ],
        ),
    );
    let reference = epoch("16:20");
    core.request(Request::PrepareCurated { now: reference }).unwrap();
    let mut open = |index, previous| {
        core.request(Request::ProgrammeWindow {
            reference,
            index,
            current: None,
            filter: discovery::Filter {
                curated: true,
                personal_picks: true,
                progressive_schedule: true,
                previous_schedule_window: previous,
                ..Default::default()
            },
        })
        .unwrap()
    };
    let first = open(0, false);
    assert_eq!(first["curated_reused"], true);
    assert_eq!(first["guide_page"]["schedule_window"], 0);
    assert_eq!(first["guide_page"]["until"], reference + crate::guide_policy::SPAN);
    assert_eq!(first["guide_page"]["total"], 1);
    assert_eq!(first["guide_page"]["programmes"][0]["title"], "Early Cup");

    let later = open(1, false);
    assert_eq!(later["guide_page"]["schedule_window"], 2);
    assert_eq!(later["guide_page"]["programmes"][0]["title"], "Late Cup");
    let end = open(3, false);
    assert_eq!(end["guide_page"]["schedule_window"], 2);
    assert_eq!(end["guide_page"]["token"], later["guide_page"]["token"]);
    let previous = open(1, true);
    assert_eq!(previous["guide_page"]["schedule_window"], 0);
    assert_eq!(previous["guide_page"]["programmes"][0]["title"], "Early Cup");
}

#[test]
fn programme_packs_preview_priority_replace_remove_and_display_real_airings() {
    let mut core = fixture_core();
    let fixture = Fixture::new("rule-pack", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    let original = programme_page(&mut core, "Match & Cup");
    assert_eq!(original["programmes"].as_array().unwrap().len(), 2);

    let alpha = programme_pack(
        "alpha",
        vec![rule("cup", "Alpha", &["Ｍatch & Cúp"], "title")],
    );
    let beta = programme_pack("beta", vec![rule("cup", "Beta", &["Match & Cup"], "title")]);
    let preview = core
        .request(Request::PreviewProgrammePack {
            text: alpha.clone(),
        })
        .unwrap();
    assert_eq!(
        programme_page(&mut core, "Alpha")["programmes"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    install_programme_pack(&mut core, beta);
    assert!(matches!(
        core.request(Request::InstallProgrammePack {
            token: preview["programme_preview"]["token"].as_u64().unwrap()
        }),
        Err("staleProgrammeRules")
    ));
    install_programme_pack(&mut core, alpha);
    assert_eq!(
        programme_page(&mut core, "Beta")["programmes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    core.request(Request::MoveProgrammePack {
        id: "alpha".into(),
        up: true,
    })
    .unwrap();
    let matched = programme_page(&mut core, "Alpha");
    assert_eq!(matched["programmes"].as_array().unwrap().len(), 2);
    assert_eq!(matched["programmes"][0]["title"], "Match & Cup");
    assert_eq!(matched["programmes"][0]["description"], "");
    assert_eq!(
        matched["programmes"][0]["recognition"]["target"]["category"],
        "体育 → 比赛"
    );
    assert_ne!(
        matched["programmes"][0]["start"],
        matched["programmes"][1]["start"]
    );
    core.request(Request::EnableProgrammePack {
        id: "alpha".into(),
        enabled: false,
    })
    .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack(
            "alpha",
            vec![rule("cup", "Alpha updated", &["Match & Cup"], "title")],
        ),
    );
    let packs = core.request(Request::ProgrammePacks).unwrap();
    assert_eq!(packs["programme_packs"][0]["id"], "alpha");
    assert_eq!(packs["programme_packs"][0]["enabled"], false);
    core.request(Request::RemoveProgrammePack { id: "beta".into() })
        .unwrap();
    assert!(programme_page(&mut core, "Match & Cup")["programmes"][0]["recognition"].is_null());
    assert!(
        programme_rules::parse(r#"{"version":1,"id":"ch","name":"Channel","rules":[]}"#).is_err()
    );
}

#[test]
fn programme_rule_tie_falls_to_next_package_and_channel_name_does_not_make_an_airing() {
    let mut core = fixture_core();
    let a = core.channels[0].id.clone();
    let body = GUIDE_XML.replace(
        "<title>News</title>",
        "<title>News</title><sub-title>Also</sub-title>",
    );
    let fixture = Fixture::new("rule-tie", &body, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack(
            "ambiguous",
            vec![
                rule("title", "Title choice", &["News"], "title"),
                rule("subtitle", "Subtitle choice", &["Also"], "subtitle"),
            ],
        ),
    );
    install_programme_pack(
        &mut core,
        programme_pack(
            "fallback",
            vec![rule("news", "Fallback", &["News"], "title")],
        ),
    );
    let result = programme_page(&mut core, "Fallback");
    assert_eq!(result["programmes"].as_array().unwrap().len(), 2);
    let news = core
        .request(Request::NowProgrammeCorrection {
            channel: a,
            source: 1,
            wall: epoch("16:20"),
        })
        .unwrap();
    assert_eq!(
        news["programme_correction"]["current"]["target"]["id"],
        "programme:fallback/news"
    );
    install_programme_pack(
        &mut core,
        programme_pack(
            "original",
            vec![rule(
                "live",
                "Channel only",
                &["Fixture A"],
                "channelOriginalName",
            )],
        ),
    );
    let empty = core
        .request(Request::GuideWindow {
            reference: None,
            from: epoch("20:00"),
            until: epoch("21:00"),
            current: None,
            filter: discovery::Filter {
                text: "Channel only".into(),
                ..Default::default()
            },
        })
        .unwrap();
    assert!(
        empty["guide_page"]["programmes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn source_scoped_correction_categories_restore_and_feature_lifecycle_preserve_occurrences() {
    let mut core = fixture_core();
    let a = core.channels[0].id.clone();
    let b = core.channels[1].id.clone();
    let fixture = Fixture::new("correction", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack(
            "cup",
            vec![
                rule("automatic", "Automatic", &["Match & Cup"], "title"),
                rule("chosen", "Chosen", &["Manual anchor"], "title"),
            ],
        ),
    );
    let primary = correction(&mut core, &a, 1);
    assert_eq!(
        primary["current"]["target"]["id"],
        "programme:cup/automatic"
    );
    edit(
        &mut core,
        &primary,
        ProgrammeCorrection::Assign {
            target: "programme:cup/chosen".into(),
        },
    )
    .unwrap();
    let manual = correction(&mut core, &a, 1);
    assert_eq!(manual["current"]["manual"], true);
    assert_eq!(manual["current"]["target"]["id"], "programme:cup/chosen");
    assert_eq!(
        correction(&mut core, &a, 2)["current"]["target"]["id"],
        "programme:cup/automatic"
    );
    assert_eq!(
        correction(&mut core, &b, 1)["current"]["target"]["id"],
        "programme:cup/automatic"
    );
    let projected = programme_page(&mut core, "Chosen");
    let items = projected["programmes"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .all(|item| item["channels"][0]["source_slot"] == 1 && item["title"] == "Match & Cup")
    );

    let manual = correction(&mut core, &a, 1);
    edit(
        &mut core,
        &manual,
        ProgrammeCorrection::Category {
            value: Some("自定义".into()),
        },
    )
    .unwrap();
    let manual = correction(&mut core, &a, 1);
    assert_eq!(manual["current"]["target"]["category"], "自定义");
    edit(
        &mut core,
        &manual,
        ProgrammeCorrection::Category { value: None },
    )
    .unwrap();
    let manual = correction(&mut core, &a, 1);
    assert_eq!(manual["current"]["target"]["category"], "体育 → 比赛");
    edit(&mut core, &manual, ProgrammeCorrection::Automatic).unwrap();
    assert_eq!(
        correction(&mut core, &a, 1)["current"]["target"]["id"],
        "programme:cup/automatic"
    );

    let page = programme_page(&mut core, "News");
    let news = &page["programmes"][0];
    let menu = core
        .request(Request::OpenProgrammeCorrection {
            token: page["token"].as_u64().unwrap(),
            programme: news["id"].as_str().unwrap().into(),
            channel: news["channels"][0]["id"].as_str().unwrap().into(),
            source: 1,
        })
        .unwrap()["programme_correction"]
        .clone();
    edit(
        &mut core,
        &menu,
        ProgrammeCorrection::Feature {
            category: "精选".into(),
        },
    )
    .unwrap();
    let page = programme_page(&mut core, "精选");
    let featured = &page["programmes"][0];
    assert_eq!(featured["recognition"]["featured"], true);
    let menu = core
        .request(Request::OpenProgrammeCorrection {
            token: page["token"].as_u64().unwrap(),
            programme: featured["id"].as_str().unwrap().into(),
            channel: featured["channels"][0]["id"].as_str().unwrap().into(),
            source: 1,
        })
        .unwrap()["programme_correction"]
        .clone();
    edit(&mut core, &menu, ProgrammeCorrection::RemoveFeatured).unwrap();
    assert!(
        programme_page(&mut core, "精选")["programmes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        programme_page(&mut core, "News")["programmes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn live_correction_rejects_late_actions_and_guide_replacements() {
    let mut core = fixture_core();
    let a = core.channels[0].id.clone();
    let fixture = Fixture::new("expired-correction", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    assert!(matches!(
        core.request(Request::NowProgrammeCorrection {
            channel: a.clone(),
            source: 1,
            wall: epoch("16:40")
        }),
        Err("ambiguousProgrammeCorrection")
    ));
    let menu = correction(&mut core, &a, 1);
    assert!(matches!(
        core.request(Request::ApplyProgrammeCorrection {
            token: menu["token"].as_u64().unwrap(),
            wall: epoch("17:31"),
            edit: ProgrammeCorrection::Feature {
                category: "错过原时间".into()
            },
        }),
        Err("staleProgramme")
    ));
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 1))
        .unwrap();
    assert!(matches!(
        edit(&mut core, &menu, ProgrammeCorrection::Automatic),
        Err("staleProgramme")
    ));
}

#[test]
fn manual_programme_preference_and_category_survive_reopen() {
    let fixture = Fixture::new("editorial-reopen", GUIDE_XML, false);
    let mut path = fixture.0.clone();
    path.set_extension("sqlite");
    let db = path.to_str().unwrap();
    {
        let mut core = Core::open(db).unwrap();
        core.request(Request::Import {
            slot: 1,
            name: "Live".into(),
            namespace: "same-guide".into(),
            base: None,
            text: "#EXTM3U\n#EXTINF:-1 tvg-id=\"a\",Fixture A\nhttps://example.invalid/a\n".into(),
        })
        .unwrap();
        core.open_guide().unwrap();
        core.guide
            .as_mut()
            .unwrap()
            .import(fixture.update(1, "same-guide", 0))
            .unwrap();
        let id = core.channels[0].id.clone();
        let menu = correction(&mut core, &id, 1);
        edit(
            &mut core,
            &menu,
            ProgrammeCorrection::Feature {
                category: "自选节目".into(),
            },
        )
        .unwrap();
        let menu = correction(&mut core, &id, 1);
        edit(
            &mut core,
            &menu,
            ProgrammeCorrection::Category {
                value: Some("归档分类".into()),
            },
        )
        .unwrap();
    }
    {
        let mut core = Core::open(db).unwrap();
        let id = core.channels[0].id.clone();
        let menu = correction(&mut core, &id, 1);
        assert_eq!(menu["has_manual"], true);
        assert_eq!(menu["current"]["featured"], true);
        assert_eq!(menu["current"]["target"]["category"], "归档分类");
        let original = core
            .guide
            .as_ref()
            .unwrap()
            .window(&core.channels, epoch("16:50"), epoch("16:51"))
            .unwrap();
        assert_eq!(original.airings[0].title, "Match & Cup");
        assert_eq!(original.airings[0].start, epoch("16:30"));
    }
    fs::remove_file(guide::database_path(db)).unwrap();
    fs::remove_file(path).unwrap();
}

#[test]
fn discovery_freezes_time_and_uses_the_current_channels_own_stop() {
    let mut core = fixture_core();
    let file = Fixture::new("discover", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack(
            "match",
            vec![rule("cup", "Cup series", &["Match & Cup"], "title")],
        ),
    );
    let channel = core
        .channels
        .iter()
        .find(|c| c.name == "Fixture B")
        .unwrap()
        .id
        .clone();
    let open = |time| Request::GuideWindow {
        reference: None,
        from: epoch(time),
        until: epoch("20:00"),
        current: Some(channel.clone()),
        filter: Default::default(),
    };
    let page = core.request(open("16:45")).unwrap()["guide_page"].clone();
    assert_eq!(page["total"], 4);
    assert_eq!(page["current"], page["programmes"][0]["id"]);
    assert_eq!(page["categories"], json!(["体育 → 比赛"]));
    assert_eq!(page["branches"]["体育"], page["categories"]);
    assert_eq!(page["next_change"], epoch("17:15"));
    assert_eq!(page["programmes"][0]["live"], true);
    let token = page["token"].as_u64().unwrap();
    let select_root = |root: &str| Request::FilterProgrammes {
        token,
        filter: discovery::Filter {
            category_root: Some(root.into()),
            ..Default::default()
        },
    };
    assert_eq!(
        core.request(select_root("体")).unwrap()["guide_page"]["total"],
        0
    );
    assert!(
        core.request(select_root("体育")).unwrap()["guide_page"]["total"]
            .as_u64()
            .unwrap()
            > 0
    );
    let filter = |scope| Request::FilterProgrammes {
        token,
        filter: discovery::Filter {
            scope,
            category: Some("体育 → 比赛".into()),
            text: "Cup series Fixture B".into(),
            featured: false,
            ..Default::default()
        },
    };
    assert_eq!(
        core.request(filter(discovery::Scope::Live)).unwrap()["guide_page"]["total"],
        1
    );
    assert_eq!(
        core.request(filter(discovery::Scope::Upcoming)).unwrap()["guide_page"]["total"],
        0
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 1))
        .unwrap();
    assert_eq!(
        core.request(Request::FilterProgrammes {
            token,
            filter: Default::default()
        })
        .unwrap()["guide_page"],
        page
    );
    assert!(matches!(core.valid_page(token), Err("staleProgramme")));
    let later = core.request(open("17:15")).unwrap();
    assert!(later["guide_page"]["current"].is_null());
    let merged = &later["guide_page"]["programmes"][0];
    assert_eq!(merged["live"], true);
    for choice in merged["channels"].as_array().unwrap() {
        assert_eq!(choice["live"], choice["id"] != channel);
    }
    assert_eq!(later["guide_page"]["programmes"][0]["title"], "Match & Cup");
    assert!(matches!(
        core.request(filter(discovery::Scope::All)),
        Err("staleProgramme")
    ));
}

#[test]
fn discovery_pages_without_gaps_and_releases_only_the_requested_snapshot() {
    let mut core = fixture_core();
    let rows = (0..251).map(|i| format!(r#"<programme start="20261216163000" stop="20261216173000" channel="a"><title>Test {i}</title></programme>"#)).collect::<String>();
    let file = Fixture::new(
        "paging",
        &format!(r#"<tv><channel id="a"><display-name>A</display-name></channel>{rows}</tv>"#),
        false,
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    let page = programme_page(&mut core, "Test");
    let token = page["token"].as_u64().unwrap();
    assert_eq!(page["total"], 251);
    assert_eq!(page["truncated"], false);
    core.request(Request::CloseProgrammes { token: token - 1 })
        .unwrap();
    let mut names = BTreeSet::new();
    for offset in (0..251).step_by(50) {
        let result = core
            .request(Request::ProgrammePage { token, offset })
            .unwrap();
        let items = result["guide_page"]["programmes"].as_array().unwrap();
        assert_eq!(result["guide_page"]["wake_at"].is_number(), offset == 0);
        assert_eq!(items.len(), 50.min(251 - offset));
        for item in items {
            assert!(names.insert(item["title"].as_str().unwrap().to_string()));
        }
    }
    assert_eq!(names.len(), 251);
    let compact = core
        .request(Request::FilterProgrammes {
            token,
            filter: discovery::Filter {
                compact: true,
                text: "Test".into(),
                ..Default::default()
            },
        })
        .unwrap();
    assert_eq!(compact["guide_page"]["size"], 10);
    assert_eq!(compact["guide_page"]["total"], 251);
    let mut compact_names = BTreeSet::new();
    for offset in (0..251).step_by(10) {
        let page = core
            .request(Request::ProgrammePage { token, offset })
            .unwrap();
        for item in page["guide_page"]["programmes"].as_array().unwrap() {
            assert!(compact_names.insert(item["title"].as_str().unwrap().to_owned()));
        }
    }
    assert_eq!(names, compact_names);
    for offset in [1, 300, usize::MAX] {
        assert!(matches!(
            core.request(Request::ProgrammePage { token, offset }),
            Err("staleProgramme")
        ));
    }
    let result = core
        .request(Request::FilterProgrammes {
            token,
            filter: discovery::Filter {
                text: "Test 250".into(),
                ..Default::default()
            },
        })
        .unwrap();
    assert_eq!(result["guide_page"]["total"], 1);
    assert_eq!(result["guide_page"]["offset"], 0);
    core.request(Request::CloseProgrammes { token }).unwrap();
    assert!(core.guide_page.is_none());
}

#[test]
fn discovery_reports_a_partial_window_even_when_search_finds_nothing() {
    let mut core = fixture_core();
    let rows = r#"<programme start="20261216163000" stop="20261216173000" channel="a"><title>Bound</title></programme>"#.repeat(8001);
    let file = Fixture::new(
        "window-limit",
        &format!(r#"<tv><channel id="a"><display-name>A</display-name></channel>{rows}</tv>"#),
        false,
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    let page = programme_page(&mut core, "missing");
    assert_eq!(page["total"], 0);
    assert_eq!(page["truncated"], true);
    let token = page["token"].as_u64().unwrap();
    let result = core
        .request(Request::FilterProgrammes {
            token,
            filter: Default::default(),
        })
        .unwrap();
    assert_eq!(result["guide_page"]["total"], 8000);
    assert_eq!(result["guide_page"]["truncated"], true);
}

#[test]
fn automatic_checks_only_used_feeds_and_preserves_validation_across_restart() {
    let mut core = fixture_core();
    let file = Fixture::new("automatic", GUIDE_XML, false);
    let path = file.0.with_extension("sqlite");
    let validation = |checked| guide::Validation {
        checked,
        etag: Some("v1".into()),
        modified: Some("date".into()),
    };
    {
        let mut db = guide::GuideStore::open(path.to_str().unwrap()).unwrap();
        let mut update = file.update(1, "same-guide", 0);
        update.validation = validation(100);
        db.import(update).unwrap();
        db.import(file.update(2, "unused", 0)).unwrap();
        assert!(db.due(&core.channels, 7299, None).unwrap().is_empty());
        assert_eq!(db.due(&core.channels, 7300, None).unwrap(), vec![1]);
        let before = db.version().unwrap();
        db.failed(1, 1).unwrap();
        assert!(db.access(1).unwrap().unwrap().feed.failed);
        assert_eq!(db.due(&core.channels, 7300, None).unwrap(), vec![1]);
        assert!(db.unchanged(1, 2, validation(7300)).is_err());
        assert!(db.unchanged(2, 1, validation(7300)).is_err());
        db.unchanged(
            1,
            1,
            guide::Validation {
                checked: 7300,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(db.version().unwrap(), before);
        db.automatic(1, false).unwrap();
    }
    {
        let db = guide::GuideStore::open(path.to_str().unwrap()).unwrap();
        let stored = db.access(1).unwrap().unwrap();
        assert_eq!(stored.feed.checked, Some(7300));
        assert_eq!(stored.feed.revision, 1);
        assert!(!stored.feed.automatic && !stored.feed.failed);
        assert_eq!(stored.etag.as_deref(), Some("v1"));
        assert_eq!(stored.modified.as_deref(), Some("date"));
        assert!(db.due(&core.channels, 14500, None).unwrap().is_empty());
        assert!(db.playback_due(&[1], 14500).unwrap().is_empty());
        db.automatic(1, true).unwrap();
        assert_eq!(db.due(&core.channels, 14500, None).unwrap(), vec![1]);
        assert!(db.playback_due(&[1], 14499).unwrap().is_empty());
        assert_eq!(db.playback_due(&[1, 999, 1], 14500).unwrap(), vec![1]);
        Arc::make_mut(&mut core.channels).clear();
        assert!(db.due(&core.channels, 14500, None).unwrap().is_empty());
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn cancelled_import_cannot_publish_rows_or_advance_deadlines() {
    let mut core = fixture_core();
    let file = Fixture::new("cancel", GUIDE_XML, false);
    let db = core.guide.as_mut().unwrap();
    db.import(file.update(1, "same-guide", 0)).unwrap();
    let before = db.version().unwrap();
    let mut update = file.update(1, "changed", 1);
    update.validation.checked = 9000;
    let calls = std::cell::Cell::new(0);
    assert!(matches!(
        db.import_checked(update, || {
            calls.set(calls.get() + 1);
            calls.get() == 5
        }),
        Err("guideCancelled")
    ));
    assert_eq!(db.version().unwrap(), before);
    let feed = db.access(1).unwrap().unwrap().feed;
    assert_eq!(
        (feed.revision, feed.checked, feed.namespace.as_str()),
        (1, Some(0), "same-guide")
    );
    assert_eq!(
        db.window(&core.channels, epoch("16:00"), epoch("20:00"))
            .unwrap()
            .airings
            .len(),
        7
    );
}

#[test]
fn disabled_guide_does_not_mask_an_enabled_guide_for_the_same_channel() {
    let mut core = fixture_core();
    let file = Fixture::new("disabled-duplicate", GUIDE_XML, false);
    let guide = core.guide.as_mut().unwrap();
    let channel = &core.channels[0];
    guide.import(file.update(1, "same-guide", 0)).unwrap();
    guide.import(file.update(2, "same-guide", 0)).unwrap();
    assert_eq!(guide.binding(channel).unwrap().kind, "ambiguous");

    guide
        .change(
            2,
            guide.version().unwrap(),
            guide::Change::Enable { enabled: false },
        )
        .unwrap();
    let binding = guide.binding(channel).unwrap();
    assert_eq!(binding.kind, "automatic");
    assert_eq!(binding.station.unwrap().feed, 1);

    guide
        .change(
            1,
            guide.version().unwrap(),
            guide::Change::Enable { enabled: false },
        )
        .unwrap();
    assert_eq!(guide.binding(channel).unwrap().kind, "suspended");
    let window = guide
        .window(&core.channels, epoch("16:00"), epoch("20:00"))
        .unwrap();
    assert!(window.airings.is_empty());
}

#[test]
fn management_checks_coverage_replacement_stale_preview_suspend_and_delete() {
    let mut core = fixture_core();
    let file = Fixture::new("manage", GUIDE_XML, false);
    let db = core.guide.as_mut().unwrap();
    db.import(file.update(1, "same-guide", 0)).unwrap();
    db.import(file.update(2, "other", 0)).unwrap();
    let ch = &core.channels[0];
    let report = db.report(&core.channels, epoch("16:45")).unwrap();
    assert_eq!(report["live"], 2);
    assert_eq!(report["counts"]["automatic"], 2);
    assert_eq!(report["affected"]["1"], 2);
    let schedule = db
        .schedule(ch, None, epoch("16:00"), epoch("20:00"), epoch("16:45"))
        .unwrap();
    assert!(schedule["current"].is_number() && schedule["next"].is_number());
    assert_eq!(schedule["rows"][1]["description"], "Original <notes>");
    let key = guide::StationKey {
        feed: 2,
        station: "b".into(),
    };
    let preview = db
        .schedule(
            ch,
            Some(key.clone()),
            epoch("16:00"),
            epoch("20:00"),
            epoch("16:35"),
        )
        .unwrap();
    assert!(preview["current"].is_null());
    let old = preview["version"].as_u64().unwrap();
    db.change(2, old, guide::Change::Move { up: true }).unwrap();
    assert_eq!(db.feeds().unwrap()[0].id, 2);
    assert!(db.bind(ch, Some(key.clone()), Some(old)).is_err());
    assert!(db.change(2, old, guide::Change::Delete).is_err());
    db.bind(ch, Some(key), Some(db.version().unwrap())).unwrap();
    for (enabled, kind) in [(false, "suspended"), (true, "manual")] {
        db.change(2, db.version().unwrap(), guide::Change::Enable { enabled })
            .unwrap();
        assert_eq!(db.binding(ch).unwrap().kind, kind);
    }
    let mut update = file.update(2, "other", 1);
    update.replacement_version = Some(old);
    assert!(db.import(update).is_err());
    let broken = Fixture::new("broken-replace", "<tv>", false);
    let mut update = broken.update(2, "other", 1);
    update.replacement_version = Some(db.version().unwrap());
    assert!(db.import(update).is_err());
    assert_eq!(db.binding(ch).unwrap().kind, "manual");
    let mut update = file.update(2, "other", 1);
    update.replacement_version = Some(db.version().unwrap());
    db.import(update).unwrap();
    assert_eq!(db.binding(ch).unwrap().kind, "review");
    db.change(2, db.version().unwrap(), guide::Change::Delete)
        .unwrap();
    assert!(db.access(2).unwrap().is_none());
    assert!(db.import(file.update(2, "other", 0)).is_err());
    assert_eq!(
        db.report(&core.channels, epoch("16:45")).unwrap()["next"],
        3
    );
    db.bind(ch, None, None).unwrap();
    assert_eq!(db.binding(ch).unwrap().kind, "automatic");
}

#[test]
fn programme_preferences_filter_only_discovery_and_survive_reload() {
    let mut core = fixture_core();
    let file = Fixture::new("library", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack(
            "game",
            vec![rule("cup", "Final", &["Match & Cup"], "title")],
        ),
    );
    let id = "programme:game/cup";
    let change = |core: &mut Core, edit: Value| {
        core.request(Request::EditLibrary {
            version: core.programme_version,
            edit: serde_json::from_value(edit).unwrap(),
        })
    };
    change(&mut core, json!({"operation":"create","name":"赛事"})).unwrap();
    change(
        &mut core,
        json!({"operation":"assign","id":id,"name":"赛事","enabled":true}),
    )
    .unwrap();
    change(
        &mut core,
        json!({"operation":"follow","id":id,"enabled":true}),
    )
    .unwrap();
    change(
        &mut core,
        json!({"operation":"rename","name":"赛事","value":"比赛"}),
    )
    .unwrap();
    core.editorial = None;
    let filter = || Request::GuideWindow {
        reference: None,
        from: epoch("16:00"),
        until: epoch("20:00"),
        current: None,
        filter: discovery::Filter {
            followed: true,
            group: Some("比赛".into()),
            ..Default::default()
        },
    };
    assert_eq!(core.request(filter()).unwrap()["guide_page"]["total"], 2);
    change(
        &mut core,
        json!({"operation":"block","id":id,"enabled":true}),
    )
    .unwrap();
    assert_eq!(programme_page(&mut core, "Final")["total"], 0);
    let ch = &core.channels[0];
    assert_eq!(
        core.guide
            .as_ref()
            .unwrap()
            .schedule(ch, None, epoch("16:00"), epoch("20:00"), epoch("16:50"))
            .unwrap()["rows"][1]["title"],
        "Match & Cup"
    );
    change(
        &mut core,
        json!({"operation":"block","id":id,"enabled":false}),
    )
    .unwrap();
    let channel = core.channels[0].id.clone();
    let mut plan = json!({"zone":"Asia/Shanghai","weekdays":[5],"frequency":"weekly","minute":30,"duration":60,"channels":[channel]});
    change(
        &mut core,
        json!({"operation":"schedule","id":id,"value":plan}),
    )
    .unwrap();
    let page = core.request(filter()).unwrap();
    assert_eq!(page["guide_page"]["total"], 1);
    assert_eq!(
        page["guide_page"]["programmes"][0]["channels"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    plan["zone"] = json!("Bad/Zone");
    assert!(
        change(
            &mut core,
            json!({"operation":"schedule","id":id,"value":plan})
        )
        .is_err()
    );
    assert_eq!(core.request(filter()).unwrap()["guide_page"]["total"], 1);
    change(&mut core, json!({"operation":"schedule","id":id})).unwrap();
    assert_eq!(core.request(filter()).unwrap()["guide_page"]["total"], 2);
    change(&mut core, json!({"operation":"delete","name":"比赛"})).unwrap();
    assert_eq!(core.request(filter()).unwrap()["guide_page"]["total"], 0);
    assert_eq!(programme_page(&mut core, "Final")["total"], 2);
}

#[test]
fn guide_hints_are_scoped_to_the_import_and_xtream_station_is_not_stream_id() {
    assert_eq!(
        catalog::guide_links(
            "#EXTM3U x-tvg-url=\"../a.xml,../a.xml\" url-tvg=\"file:///no\" tvg-url=\"https://guide.invalid/b\" epg-url=\"/c\"",
            Some("https://live.invalid/test/live.m3u")
        ),
        vec![
            "https://live.invalid/a.xml",
            "https://guide.invalid/b",
            "https://live.invalid/c"
        ]
    );
    let mut core = Core::open(":memory:").unwrap();
    core.open_guide().unwrap();
    core.request(Request::CommitSource {
        update: sources::SourceUpdate {
            slot: 1,
            name: "Xtream".into(),
            namespace: "domain".into(),
            kind: sources::SourceKind::Xtream,
            credential_ref: "ref".into(),
            expected_revision: 0,
            etag: None,
            modified: None,
            checked_at: 1,
            base: None,
            body:
                r#"[{"stream_id":99,"name":"A","epg_channel_id":"a"},{"stream_id":98,"name":"B"}]"#
                    .into(),
            categories: None,
        },
    })
    .unwrap();
    assert_eq!(
        core.channels[0].guide_keys,
        vec![("domain".into(), "a".into())]
    );
    assert!(core.channels[1].guide_keys.is_empty());
    assert_eq!(core.channels[0].lines[0].address, "99");
    assert!(core.snapshot().unwrap().get("guide_links").is_none());
}

#[test]
fn reader_pages_keep_one_generation_while_writer_is_mid_transaction() {
    use std::sync::mpsc;
    use std::time::Duration;
    let mut core = fixture_core();
    let dataset = |label: &str| {
        let rows=(0..75).map(|n|format!(r#"<programme start="20261216163000" stop="20261216173000" channel="a"><title>{label}{n}</title></programme>"#)).collect::<String>();
        Fixture::new(
            label,
            &format!(r#"<tv><channel id="a"><display-name>A</display-name></channel>{rows}</tv>"#),
            false,
        )
    };
    let before = dataset("before");
    let after = dataset("after");
    let path = before.0.with_extension("wal-test.sqlite");
    let db = path.to_str().unwrap().to_owned();
    core.guide = Some(guide::GuideStore::open(&db).unwrap());
    core.guide
        .as_mut()
        .unwrap()
        .import(before.update(1, "same-guide", 0))
        .unwrap();
    let (started, ready) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let task = std::thread::spawn(move || {
        let mut writer = guide::GuideStore::open(&db).unwrap();
        let calls = std::cell::Cell::new(0);
        writer
            .import_checked(after.update(1, "same-guide", 1), || {
                calls.set(calls.get() + 1);
                if calls.get() == 10 {
                    started.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                false
            })
            .unwrap();
    });
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    let page = programme_page(&mut core, "before");
    assert_eq!(page["total"], 75);
    let token = page["token"].as_u64().unwrap();
    resume.send(()).unwrap();
    task.join().unwrap();
    let tail = core
        .request(Request::ProgrammePage { token, offset: 50 })
        .unwrap();
    assert_eq!(tail["guide_page"]["programmes"][24]["title"], "before74");
    assert!(core.valid_page(token).is_err());
    assert_eq!(programme_page(&mut core, "after")["total"], 75);
    drop(core);
    fs::remove_file(path).unwrap();
}

#[test]
fn missing_or_corrupt_guide_never_blocks_direct_tuning() {
    for corrupt in [false, true] {
        let mut core = fixture_core();
        let file = Fixture::new(
            if corrupt { "bad-db" } else { "unused-db" },
            "not a database",
            false,
        );
        if corrupt {
            core.guide = None;
            core.guide_path = file.0.to_str().unwrap().into();
            assert!(core.request(Request::GuideFeeds).is_err());
        } else {
            assert_eq!(programme_page(&mut core, "")["total"], 0);
        }
        let result = core
            .request(Request::Select {
                id: core.channels[0].id.clone(),
                now: 10,
            })
            .unwrap();
        assert_eq!(result["command"]["address"], "https://example.invalid/a");
    }
}

#[test]
fn personal_schedule_requires_known_duration_within_tolerance() {
    let plan: programme_library::Schedule = serde_json::from_value(json!({
        "zone":"UTC","frequency":"daily","weekdays":[1,2,3,4,5,6,7],
        "duration":100,"channels":["A"]
    }))
    .unwrap();
    let start = epoch("16:00");
    assert!(!plan.accepts("A", start, None));
    assert!(!plan.accepts("B", start, Some(start + 6000)));
    for (seconds, expected) in [(5399, false), (5400, true), (6600, true), (6601, false)] {
        assert_eq!(plan.accepts("A", start, Some(start + seconds)), expected);
    }
}

#[test]
fn personal_schedule_uses_local_weekday_including_midnight_and_dst_fold() {
    let plan = |zone: &str, day: i32, minute: i32| {
        serde_json::from_value::<programme_library::Schedule>(
        json!({"zone":zone,"frequency":"weekly","weekdays":[day],"minute":minute,"channels":[]})
    ).unwrap()
    };
    let midnight = plan("Asia/Shanghai", 4, 23 * 60 + 55);
    assert!(midnight.accepts("ch", epoch("16:05"), None));
    assert!(!midnight.accepts("ch", epoch("16:06"), None));
    let fold = plan("America/New_York", 1, 90);
    for hour in [5, 6] {
        let utc = chrono::NaiveDate::from_ymd_opt(2026, 11, 1)
            .unwrap()
            .and_hms_opt(hour as u32, 30, 0)
            .unwrap()
            .and_utc()
            .timestamp();
        assert!(fold.accepts("ch", utc, None));
    }
}

#[test]
#[ignore = "explicit XMLTV capacity run"]
fn xmltv_capacity_keeps_last_good_snapshot() {
    use std::fmt::Write;
    let mut xml = String::from("<tv>");
    for i in 0..1000 {
        write!(
            xml,
            "<channel id=\"{i}\"><display-name>Station {i}</display-name></channel>"
        )
        .unwrap();
        for j in 0..250 {
            let stamp = |n: usize| {
                format!(
                    "202612{:02}{:02}{:02}00 +0000",
                    1 + n / 48,
                    n / 2 % 24,
                    n % 2 * 30
                )
            };
            write!(xml,"<programme channel=\"{i}\" start=\"{}\" stop=\"{}\"><title>Show {j}</title></programme>",stamp(j),stamp(j+1)).unwrap();
        }
    }
    xml.push_str("</tv>");
    let file = Fixture::new("capacity", &xml, true);
    xml.truncate(xml.len() - 5);
    xml.push_str("<programme channel=\"0\" start=\"20261207150000 +0000\"><title>Extra</title></programme></tv>");
    let excess = Fixture::new("excess", &xml, true);
    drop(xml);
    let path = file.0.with_extension("sqlite");
    let mut db = guide::GuideStore::open(path.to_str().unwrap()).unwrap();
    let start = std::time::Instant::now();
    let feed = db.import(file.update(1, "test", 0)).unwrap();
    eprintln!("250000 rows: {:?}", start.elapsed());
    assert_eq!(feed.airings, 250000);
    let version = db.version().unwrap();
    assert_eq!(
        db.import(excess.update(1, "test", 1)).err(),
        Some("guideLimit")
    );
    assert_eq!(db.version().unwrap(), version);
    drop(db);
    let db = guide::GuideStore::open(path.to_str().unwrap()).unwrap();
    let feed = db.feeds().unwrap().remove(0);
    assert_eq!((feed.airings, feed.revision), (250000, 1));
    drop(db);
    fs::remove_file(path).unwrap();
}

fn weekly_xml(day: u8) -> String {
    format!(
        r#"<tv><channel id="a"><display-name>A</display-name></channel>
    <programme channel="a" start="202612{day:02}163000 +0000" stop="202612{day:02}173000 +0000"><title>Cup</title></programme></tv>"#
    )
}

#[test]
fn weekly_history_is_atomic_scoped_and_reopened() {
    let mut core = fixture_core();
    install_programme_pack(
        &mut core,
        programme_pack("game", vec![rule("cup", "Cup", &[], "title")]),
    );
    let obs = guide::Observers {
        channels: Arc::unwrap_or_clone(fixture_core().channels),
        editorial: programme_preferences::Editorial::read(&core.catalog).unwrap(),
    };
    let first = Fixture::new("week1", &weekly_xml(2), false);
    let second = Fixture::new("week2", &weekly_xml(9), false);
    let third = Fixture::new("week3", &weekly_xml(16), false);
    let broken = Fixture::new("week-invalid", "<tv>", false);
    let path = first.0.with_extension("sqlite");
    let path = path.to_str().unwrap();
    let now = epoch("16:45");
    let update = |f: &Fixture, rev| {
        let mut u = f.update(1, "same-guide", rev);
        u.validation.checked = now;
        u
    };
    let mut db = guide::GuideStore::open(path).unwrap();
    db.import(update(&first, 0)).unwrap();
    db.publish(update(&first, 1), Some(&obs), || false).unwrap();
    db.publish(update(&second, 2), Some(&obs), || false)
        .unwrap();
    assert!(
        db.publish(update(&broken, 3), Some(&obs), || false)
            .is_err()
    );
    let calls = std::cell::Cell::new(0);
    assert_eq!(
        db.publish(update(&third, 3), Some(&obs), || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        })
        .err(),
        Some("guideCancelled")
    );
    let count = || {
        rusqlite::Connection::open(path)
            .unwrap()
            .query_row("SELECT COUNT(DISTINCT start) FROM observations", [], |r| {
                r.get::<_, usize>(0)
            })
            .unwrap()
    };
    assert_eq!(count(), 1);
    db.publish(update(&third, 3), Some(&obs), || false).unwrap();
    drop(db);
    core.guide = Some(guide::GuideStore::open(path).unwrap());
    let page = programme_page(&mut core, "Cup");
    let item = &page["programmes"][0];
    let choice = &item["channels"][0];
    let result = core
        .request(Request::ProgrammePattern {
            token: page["token"].as_u64().unwrap(),
            programme: item["id"].as_str().unwrap().into(),
            channel: choice["id"].as_str().unwrap().into(),
            source: choice["source_slot"].as_u64().unwrap() as u32,
            now,
        })
        .unwrap();
    let stats = &result["programme_pattern"];
    assert_eq!(stats["kind"], "stable");
    assert_eq!(stats["count"], 3);
    assert_eq!(stats["interval"], 604800.);
    assert_eq!(count(), 2);
    let mut db = core.guide.take().unwrap();
    let mut changed = update(&first, 4);
    changed.replacement_version = Some(db.version().unwrap());
    changed.credential_ref = "new-ref".into();
    db.publish(changed, Some(&obs), || false).unwrap();
    assert_eq!(count(), 0);
    db.publish(update(&second, 5), Some(&obs), || false)
        .unwrap();
    assert_eq!(count(), 1);
    db.change(1, db.version().unwrap(), guide::Change::Delete)
        .unwrap();
    assert_eq!(count(), 0);
    drop(db);
    fs::remove_file(path).unwrap();
}

#[test]
fn event_checks_respect_preferences_and_archived_results() {
    let mut core = fixture_core();
    let mut cup = rule("cup", "Cup", &[], "title");
    cup["discovery"] = json!({"namespace":"same-guide","stations":["a"],"zone":"UTC","months":[12],"cadenceHours":1});
    for (k, v) in [
        ("zone", json!("bad")),
        ("stations", json!([])),
        ("months", json!([13])),
        ("cadenceHours", json!(0)),
        ("url", json!("no")),
    ] {
        let mut bad = cup.clone();
        bad["discovery"][k] = v;
        assert!(programme_rules::parse(&programme_pack("game", vec![bad])).is_err());
    }
    install_programme_pack(&mut core, programme_pack("game", vec![cup]));
    let checked = epoch("15:00");
    let file = Fixture::new("event-now", &weekly_xml(16), false);
    let mut update = file.update(1, "same-guide", 0);
    update.validation.checked = checked;
    core.guide.as_mut().unwrap().import(update).unwrap();
    let due = |core: &mut Core, age| {
        core.request(Request::DueGuides { now: checked + age })
            .unwrap()["due_guides"]
            .clone()
    };
    assert_eq!(due(&mut core, 3599), json!([]));
    assert_eq!(due(&mut core, 3600), json!([1]));
    core.guide.as_ref().unwrap().automatic(1, false).unwrap();
    assert_eq!(due(&mut core, 3600), json!([]));
    core.guide.as_ref().unwrap().automatic(1, true).unwrap();
    for enabled in [false, true] {
        let db = core.guide.as_mut().unwrap();
        db.change(1, db.version().unwrap(), guide::Change::Enable { enabled })
            .unwrap();
        assert_eq!(
            due(&mut core, 3600),
            if enabled { json!([1]) } else { json!([]) }
        );
    }
    for blocked in [true, false] {
        core.request(Request::EditLibrary {
            version: core.programme_version,
            edit: serde_json::from_value(
                json!({"operation":"block","id":"programme:game/cup","enabled":blocked}),
            )
            .unwrap(),
        })
        .unwrap();
        assert_eq!(
            due(&mut core, 3600),
            if blocked { json!([]) } else { json!([1]) }
        );
        assert_eq!(due(&mut core, 7200), json!([1]));
    }
    let obs = guide::Observers {
        channels: Arc::unwrap_or_clone(fixture_core().channels),
        editorial: programme_preferences::Editorial::read(&core.catalog).unwrap(),
    };
    let after = Fixture::new(
        "event-after-later",
        &weekly_xml(17).replace("Cup", "News"),
        false,
    );
    let mut next = after.update(1, "same-guide", 1);
    next.validation.checked = checked + 10800;
    core.guide
        .as_mut()
        .unwrap()
        .publish(next, Some(&obs), || false)
        .unwrap();
    assert_eq!(due(&mut core, 14400), json!([]));
    assert_eq!(due(&mut core, 18000), json!([1]));
}

#[test]
fn history_excludes_unfinished_revoked_and_other_origins() {
    let mut core = fixture_core();
    install_programme_pack(
        &mut core,
        programme_pack("game", vec![rule("cup", "Cup", &[], "title")]),
    );
    let mut obs = guide::Observers {
        channels: Arc::unwrap_or_clone(fixture_core().channels),
        editorial: programme_preferences::Editorial::read(&core.catalog).unwrap(),
    };
    let old = Fixture::new(
        "revoked",
        &format!(
            "{}{}{}{}",
            weekly_xml(16).trim_end_matches("</tv>"),
            r#"<programme channel="a" start="20261217163000 +0000" stop="20261217173000 +0000"><title>Cup</title></programme>"#,
            r#"<programme channel="b" start="20261202163000 +0000" stop="20261202173000 +0000"><title>Cup</title></programme>"#,
            r#"<programme channel="b" start="20261209163000 +0000"><title>Cup</title></programme></tv>"#
        ),
        false,
    );
    let current = Fixture::new("revoked-next", &weekly_xml(23), false);
    let db = core.guide.as_mut().unwrap();
    db.import(old.update(1, "same-guide", 0)).unwrap();
    let mut next = current.update(1, "same-guide", 1);
    next.validation.checked = epoch("16:45");
    for ch in &mut obs.channels {
        ch.lines.retain(|l| l.source_slot == 1);
    }
    db.publish(next, Some(&obs), || false).unwrap();
    assert_eq!(
        db.observation_keys(),
        vec![("b".into(), 1, epoch("16:30") - 14 * 86400)]
    );
}

#[test]
fn locate_airing_uses_the_new_page_and_refuses_ambiguous_or_missing_slots() {
    let mut core = fixture_core();
    let rows=(0..103).map(|i|format!(r#"<programme start="20261216163000" stop="20261216173000" channel="a"><title>Item {i}</title></programme>"#)).collect::<String>();
    let file = Fixture::new(
        "restore",
        &format!(
            r#"<tv><channel id="a"><display-name>A</display-name></channel>{rows}<programme start="20261216163000" stop="20261216173000" channel="a"><title>Item 0</title></programme></tv>"#
        ),
        false,
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    let page = programme_page(&mut core, "Item");
    let token = page["token"].as_u64().unwrap();
    let last = core
        .request(Request::ProgrammePage { token, offset: 100 })
        .unwrap();
    let item = &last["guide_page"]["programmes"][0];
    let channel = &item["channels"][0];
    let locate = |token: u64, title: &str| {
        Request::LocateAiring{token,anchor:serde_json::from_value(json!({
        "title":title,"channel":channel["id"],"source":channel["source_slot"],"start":channel["start"],"stop":channel["stop"]
    })).unwrap()}
    };
    let result = core
        .request(locate(token, item["title"].as_str().unwrap()))
        .unwrap();
    assert_eq!(result["guide_page"]["restored"], item["id"]);
    assert_eq!(result["guide_page"]["offset"], 100);
    for title in ["Item 0", "Missing"] {
        assert_eq!(core.request(locate(token, title)), Err("staleProgramme"));
    }
    let new_page = programme_page(&mut core, "Missing");
    assert_eq!(core.request(locate(token, "Item 1")), Err("staleProgramme"));
    assert_eq!(
        core.request(locate(new_page["token"].as_u64().unwrap(), "Item 1")),
        Err("staleProgramme")
    );
}

#[test]
fn restored_programme_rules_preferences_and_corrections_use_fresh_pages() {
    let mut core = fixture_core();
    let fixture = Fixture::new("restore-programmes", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    install_programme_pack(
        &mut core,
        programme_pack("game", vec![rule("cup", "Cup", &[], "title")]),
    );
    let channel = core.channels[0].id.clone();
    let menu = correction(&mut core, &channel, 1);
    edit(
        &mut core,
        &menu,
        ProgrammeCorrection::Assign {
            target: "programme:game/cup".into(),
        },
    )
    .unwrap();
    core.request(Request::EditLibrary {
        version: core.programme_version,
        edit: serde_json::from_value(
            json!({"operation":"follow","id":"programme:game/cup","enabled":true}),
        )
        .unwrap(),
    })
    .unwrap();
    let document = core
        .request(Request::CreateBackup {
            created: 1,
            compact: true,
        })
        .unwrap()["backup_document"]
        .as_str()
        .unwrap()
        .to_owned();
    let menu = correction(&mut core, &channel, 1);
    edit(&mut core, &menu, ProgrammeCorrection::Automatic).unwrap();
    core.request(Request::RemoveProgrammePack { id: "game".into() })
        .unwrap();
    let page = programme_page(&mut core, "Match");
    let token = core
        .request(Request::PreviewBackup {
            missing: vec![],
            document,
        })
        .unwrap()["backup_preview"]["token"]
        .as_u64()
        .unwrap();
    core.request(Request::RestoreBackup { token }).unwrap();
    assert!(core.valid_page(page["token"].as_u64().unwrap()).is_err());
    let current = correction(&mut core, &channel, 1);
    assert_eq!(current["current"]["manual"], true);
    assert_eq!(current["current"]["followed"], true);
}

#[test]
fn display_policy_filters_guide_choices_and_invalidates_old_pages() {
    let mut core = fixture_core();
    let file = Fixture::new("visibility", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    let pack = json!({"version":3,"kind":"channel","id":"display","name":"Display","channels":[
        {"id":"a","name":"Station","group":"News","localizedNames":{"zh-Hans":"体育台"},"match":{"channelIds":["a"]}},
        {"id":"b","name":"Other","group":"News","adult":true,"match":{"channelIds":["b"]}}
    ]});
    let token = core
        .request(Request::PreviewRules {
            text: pack.to_string(),
        })
        .unwrap()["preview"]["token"]
        .as_u64()
        .unwrap();
    core.request(Request::InstallRules { token }).unwrap();
    let window = || Request::GuideWindow {
        reference: None,
        from: epoch("16:00"),
        until: epoch("20:00"),
        current: None,
        filter: discovery::Filter::default(),
    };
    for (visible, count) in [(true, 2), (false, 1)] {
        core.request(Request::ChannelDisplay {
            known_catalog: None,
            language: Some("zh-Hans".into()),
            show_adult: visible,
        })
        .unwrap();
        assert!(core.guide_page.is_none());
        let reply = core.request(window()).unwrap();
        let choices = &reply["guide_page"]["programmes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["start"] == epoch("16:30"))
            .unwrap()["channels"];
        let choices = choices.as_array().unwrap();
        assert_eq!(choices.len(), count);
        assert!(choices.iter().any(|ch| ch["name"] == "体育台"));
    }
}

#[test]
fn stable_matching_handles_default_namespace_normalization_boundaries_and_event_merge() {
    // 1. Channel normalization: quality suffix stripping + CJK Trad->Simp + 4K isolation
    assert_eq!(
        crate::rules::normalize_channel_name("CCTV-1 HD (备用)"),
        ("cctv1".into(), false)
    );
    assert_eq!(
        crate::rules::normalize_channel_name("衛視中文臺 FHD 50fps"),
        ("卫视中文台".into(), false)
    );
    assert_eq!(
        crate::rules::normalize_channel_name("CCTV-1 4K UHD"),
        ("cctv1".into(), true)
    );

    // 2. Empty-namespace auto-binding + priority arbitration across multiple EPG feeds
    let mut core = Core::open(":memory:").unwrap();
    core.open_guide().unwrap();
    core.request(Request::Import {
        slot: 1,
        name: "LeTian".into(),
        namespace: "".into(),
        text: "#EXTM3U\n#EXTINF:-1 tvg-id=\"rakuten.jp.101\" group-title=\"News\",Sky Sports HD\nhttp://example.invalid/a.m3u8\n#EXTINF:-1 tvg-id=\"rakuten.jp.102\" group-title=\"Sports\",Sky Sports 2\nhttp://example.invalid/b.m3u8\n".into(),
        base: None,
    })
    .unwrap();
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tv>
  <channel id="RAKUTEN.JP.101"><display-name>Sky Sports 1</display-name></channel>
  <channel id="rakuten.jp.102"><display-name>Sky Sports 2</display-name></channel>
  <programme start="20261216160000 +0000" stop="20261216170000 +0000" channel="RAKUTEN.JP.101">
    <title>英格蘭超級聯賽</title>
    <sub-title>Arsenal vs Chelsea</sub-title>
  </programme>
  <programme start="20261216160000 +0000" stop="20261216170000 +0000" channel="rakuten.jp.102">
    <title>英格兰超级联赛</title>
    <sub-title>Arsenal vs Chelsea</sub-title>
  </programme>
  <programme start="20261216170000 +0000" stop="20261216180000 +0000" channel="RAKUTEN.JP.101">
    <title>Party SF1 Special</title>
  </programme>
</tv>"#;
    let f1 = Fixture::new("default-epg-1", xml, false);
    let f2 = Fixture::new("default-epg-2", xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(f1.update(1, "", 0))
        .unwrap();
    let ch1 = core.channels[0].id.clone();
    assert_eq!(
        core.request(Request::GuideBinding { id: ch1.clone() })
            .unwrap()["guide_binding"]["kind"],
        "automatic"
    );
    // Adding a second empty-namespace EPG feed must NOT break existing auto-binding into ambiguous
    core.guide
        .as_mut()
        .unwrap()
        .import(f2.update(2, "", 0))
        .unwrap();
    let binding = core.request(Request::GuideBinding { id: ch1 }).unwrap();
    assert_eq!(binding["guide_binding"]["kind"], "automatic");
    assert_eq!(binding["guide_binding"]["station"]["feed"], 1);

    // 3. Programme rule: Trad->Simp, ChannelOriginalName folding, ASCII word boundary, exclude, and sports matchup merge
    let pack = json!({
        "version": 3,
        "kind": "programme",
        "id": "stable-pack",
        "name": "Stable Pack",
        "categories": [{"id": "sports", "path": ["体育", "比赛"], "sports": true}],
        "programmes": [
            {"id": "epl", "name": "英格兰超级联赛", "category": "sports", "kind": "event"},
            {"id": "f1", "name": "F1", "category": "sports", "match": {"contains": ["F1", "Art"]}},
            {"id": "sky", "name": "Sky Sports", "category": "sports", "match": {"fields": ["channelOriginalName"], "prefix": ["Sky Sports"]}}
        ]
    })
    .to_string();
    install_programme_pack(&mut core, pack);

    let page = core
        .request(Request::GuideWindow {
            reference: None,
            from: epoch("16:00"),
            until: epoch("19:00"),
            current: None,
            filter: discovery::Filter::default(),
        })
        .unwrap();
    let progs = page["guide_page"]["programmes"].as_array().unwrap();
    // Arsenal vs Chelsea on both channels merges into ONE event with 2 channels!
    let epl = progs
        .iter()
        .find(|p| p["recognition"]["target"]["id"] == "programme:stable-pack/epl")
        .expect("Trad/Simp EPL matched");
    assert_eq!(epl["channels"].as_array().unwrap().len(), 2);

    // "Party SF1 Special" must NOT match "Art" or "F1" (word boundary), and MUST match "Sky Sports" (folded ChannelOriginalName)!
    let special = progs
        .iter()
        .find(|p| p["title"] == "Party SF1 Special")
        .expect("Party SF1 Special present");
    assert_eq!(
        special["recognition"]["target"]["id"],
        "programme:stable-pack/sky"
    );
}

#[test]
fn editorial_resources_follow_identity_and_never_replace_epg_evidence() {
    let mut core = fixture_core();
    let fixture = Fixture::new("editorial-resources", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    let image = |c: &str| json!({"full":c.repeat(64),"preview":"0".repeat(64)});
    let mut entry = rule("cup", "Cup", &["Match & Cup"], "title");
    entry["kind"] = json!("programme");
    entry["descriptions"] = json!({"zh-Hans":"中文介绍","en":"Editorial"});
    entry["cover"] = image("a");
    let mut pack: Value = serde_json::from_str(&programme_pack("guide", vec![entry])).unwrap();
    pack["categories"][0]["background"] = image("b");
    let get = |core: &mut Core, language: &str| {
        core.request(Request::GuideWindow {
            reference: None,
            from: epoch("16:45"),
            until: epoch("20:00"),
            current: None,
            filter: discovery::Filter {
                language: language.into(),
                ..Default::default()
            },
        })
        .unwrap()["guide_page"]["programmes"][0]
            .clone()
    };
    let original = get(&mut core, "zh-Hant");
    install_programme_pack(&mut core, pack.to_string());
    let card = get(&mut core, "zh-Hant-HK");
    assert_eq!(card["editorial_description"], "中文介绍");
    assert_eq!(card["description"], original["description"]);
    assert_eq!(card["artwork"], json!([image("a"), image("b")]));
    assert_eq!(
        get(&mut core, "de-DE")["editorial_description"],
        "Editorial"
    );
    assert_eq!(programme_page(&mut core, "Editorial")["total"], 0);

    pack["programmes"][0]["name"] = json!("Updated Cup");
    pack["programmes"][0]["cover"] = image("c");
    pack["contentVersion"] = json!("r2");
    install_programme_pack(&mut core, pack.to_string());
    let updated = get(&mut core, "en");
    assert_eq!(
        updated["recognition"]["target"]["id"],
        "programme:guide/cup"
    );
    assert_eq!(updated["artwork"][0], image("c"));
    pack["programmes"][0]["cover"]["full"] = json!("../../private");
    assert!(
        core.request(Request::PreviewProgrammePack {
            text: pack.to_string()
        })
        .is_err()
    );
    assert_eq!(get(&mut core, "en")["artwork"][0], image("c"));
    pack["programmes"][0]["cover"] = image("c");
    pack["programmes"][0]["kind"] = json!("event");
    pack["contentVersion"] = json!("r3");
    install_programme_pack(&mut core, pack.to_string());
    assert!(get(&mut core, "en")["editorial_description"].is_null());
}

#[test]
fn builtin_programmes_require_guide_evidence_and_respect_user_choices() {
    let mut core = fixture_core();
    let library = |core: &mut Core| {
        core.request(Request::ProgrammeLibrary {
            text: String::new(),
            offset: 0,
            followed_only: false,
        })
        .unwrap()["programme_library"]
            .clone()
    };
    let favorites = |core: &mut Core| {
        core.request(Request::ProgrammeLibrary {
            text: String::new(),
            offset: 0,
            followed_only: true,
        })
        .unwrap()["programme_library"]
            .clone()
    };
    assert_eq!(library(&mut core)["total"], 0);
    let xml = GUIDE_XML.replace("Match &amp; Cup", "CCTV新闻联播");
    let file = Fixture::new("builtin", &xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    let page = programme_page(&mut core, "CCTV新闻联播");
    let item = &page["programmes"][0];
    let identity = item["recognition"]["target"]["id"].clone();
    assert!(builtin::is_programme(identity.as_str().unwrap()));
    assert!(!identity.as_str().unwrap().contains("xinwen"));
    assert_eq!(item["recognition"]["target"]["name"], "CCTV新闻联播");
    assert_eq!(
        library(&mut core)["rows"][0]["target"]["name"],
        "CCTV新闻联播"
    );
    assert_eq!(item["description"], "Original <notes>");
    assert!(
        item["editorial_description"]
            .as_str()
            .unwrap()
            .contains("news")
    );
    assert!(item.get("artwork").is_none());
    assert_eq!(library(&mut core)["total"], 1);
    let empty_favorites = favorites(&mut core);
    assert_eq!(empty_favorites["total"], 0);
    core.request(Request::EditLibrary {
        version: empty_favorites["version"].as_u64().unwrap(),
        edit: programme_library::Edit::Follow {
            id: identity.as_str().unwrap().into(),
            enabled: true,
        },
    })
    .unwrap();
    assert_eq!(favorites(&mut core)["rows"][0]["target"]["id"], identity);
    let channel = core.channels[0].id.clone();
    install_programme_pack(
        &mut core,
        programme_pack(
            "mine",
            vec![
                rule("news", "Custom news", &["CCTV新闻联播"], "title"),
                rule("other", "My own title", &[], "title"),
            ],
        ),
    );
    let menu = correction(&mut core, &channel, 1);
    assert_eq!(menu["current"]["target"]["id"], "programme:mine/news");
    assert_eq!(menu["current"]["target"]["name"], "Custom news");
    assert!(!menu.to_string().contains("焦点访谈"));
    let other = builtin::programme("焦点访谈").unwrap().id.clone();
    assert_eq!(
        edit(
            &mut core,
            &menu,
            ProgrammeCorrection::Assign { target: other }
        ),
        Err("invalidProgrammeCorrection")
    );
    let menu = correction(&mut core, &channel, 1);
    edit(
        &mut core,
        &menu,
        ProgrammeCorrection::Assign {
            target: "programme:mine/other".into(),
        },
    )
    .unwrap();
    let menu = correction(&mut core, &channel, 1);
    assert_eq!(menu["current"]["manual"], true);
    assert_eq!(menu["current"]["target"]["id"], "programme:mine/other");
    assert_eq!(menu["current"]["target"]["name"], "My own title");
    edit(&mut core, &menu, ProgrammeCorrection::Automatic).unwrap();
    core.request(Request::RemoveProgrammePack { id: "mine".into() })
        .unwrap();
    assert_eq!(
        correction(&mut core, &channel, 1)["current"]["target"]["id"],
        identity
    );
    programme_page(&mut core, "");
    let next = Fixture::new("builtin-changed", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(next.update(1, "same-guide", 1))
        .unwrap();
    assert_eq!(library(&mut core)["total"], 0);
    assert_eq!(favorites(&mut core)["rows"][0]["target"]["id"], identity);
}

#[path = "matching_benchmark.rs"]
mod matching_benchmark;

#[path = "window_lifetime.rs"]
mod window_lifetime;

#[path = "programme_sharing.rs"]
mod programme_sharing;

#[path = "invalidation.rs"]
mod invalidation;

#[test]
fn validated_xmltv_preserves_generation_and_recovers_after_eviction() {
    let mut core = fixture_core();
    let store = core.guide.as_mut().unwrap();
    let file = Fixture::new("validate-body", GUIDE_XML, true);
    let update = |revision| {
        let mut input = file.update(1, "same-guide", revision);
        input.validation.checked = 100 + revision as i64;
        input.validation.etag = Some("v".into());
        input
    };
    store.import(update(0)).unwrap();
    let version = store.version().unwrap();
    let feed = store.import(update(1)).unwrap();
    assert_eq!(feed.checked, Some(101));
    assert_eq!(store.version().unwrap(), version);
    store
        .0
        .execute("DELETE FROM airings WHERE feed=1", [])
        .unwrap();
    assert!(store.access(1).unwrap().unwrap().etag.is_none());
    assert!(store.unchanged(1, 2, Default::default()).is_err());
    assert!(store.import(update(2)).unwrap().airings > 0);
    assert!(store.version().unwrap() > version);
}

#[path = "horizon.rs"]
mod horizon;

#[test]
fn rule_usage_channel_counts_follow_winners_not_raw_entries() {
    let mut core = fixture_core();
    let install = |core: &mut Core, id: &str, keys: &[&str]| {
        let channels: Vec<_> = keys
            .iter()
            .map(|k| {
                json!({
                    "id":format!("{id}-{k}"),"name":k,"group":id,
                    "match":{"channelIds":[k]}
                })
            })
            .collect();
        let text =
            json!({"version":3,"kind":"channel","id":id,"name":id,"channels":channels}).to_string();
        let preview = core.preview_rules(text).unwrap();
        assert_eq!(preview["preview"]["id"], id);
        core.install_rules(preview["preview"]["token"].as_u64().unwrap())
            .unwrap();
    };
    let usage = |core: &mut Core| core.rule_usage(false, 0).unwrap()["rule_usage"].clone();
    install(&mut core, "local", &["a"]);
    install(&mut core, "base", &["a", "b"]);
    let report = usage(&mut core);
    assert_eq!(report["local"]["channels"], 1);
    let details = core.rule_members(false, 0, "local", "local").unwrap();
    assert_eq!(
        details["rule_members"],
        json!([{"title":"a","channel":"a"}])
    );
    assert_eq!(
        report["base"]["groups"],
        json!([{"name":"base","channels":1}])
    );
    core.request(Request::MoveRules {
        id: "base".into(),
        up: true,
    })
    .unwrap();
    assert_eq!(usage(&mut core)["base"]["channels"], 2);
    assert!(usage(&mut core)["local"].is_null());
    core.set_rules_enabled("base".into(), false).unwrap();
    install(&mut core, "base", &["a"]);
    assert_eq!(usage(&mut core)["local"]["channels"], 1);
    assert!(usage(&mut core)["base"].is_null());
}

#[test]
fn rule_usage_programme_counts_deduplicate_categories_and_preserve_browser() {
    let mut core = fixture_core();
    let fixture = Fixture::new("usage", GUIDE_XML, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "same-guide", 0))
        .unwrap();
    let cup = rule("cup", "Match & Cup", &[], "title");
    let mut news = rule("news", "News", &[], "title");
    news["category"] = json!("news");
    let mut pack: Value =
        serde_json::from_str(&programme_pack("alpha", vec![cup.clone(), news])).unwrap();
    pack["categories"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"news", "path":["News"]}));
    install_programme_pack(&mut core, pack.to_string());
    install_programme_pack(&mut core, programme_pack("beta", vec![cup]));
    let page = programme_page(&mut core, "");
    let usage = |core: &mut Core, wall| core.rule_usage(true, wall).unwrap()["rule_usage"].clone();
    let report = usage(&mut core, epoch("16:20"));
    assert_eq!(report["alpha"]["channels"], 2);
    assert_eq!(
        report["alpha"]["groups"],
        json!([
            {"name":"News","channels":2}, {"name":"体育 → 比赛","channels":2}
        ])
    );
    assert!(report["beta"].is_null());
    let members = core
        .rule_members(true, epoch("16:20"), "alpha", "体育 → 比赛")
        .unwrap();
    assert_eq!(members["rule_members"].as_array().unwrap().len(), 2);
    assert_eq!(members["rule_members"][0]["title"], "Match & Cup");
    assert_eq!(page["token"], core.guide_page.as_ref().unwrap().token);
    core.move_programme_pack("beta".into(), true).unwrap();
    let report = usage(&mut core, epoch("16:50"));
    assert_eq!(report["beta"]["channels"], 2);
    assert!(report["alpha"].is_null());
    assert_eq!(usage(&mut core, epoch("18:00")), json!({}));
}

#[test]
fn rule_usage_builtin_scope_only_exposes_matched_epg_titles() {
    let mut core = fixture_core();
    let xml = GUIDE_XML.replace("Match &amp; Cup", "新闻联播");
    let file = Fixture::new("usage-builtin", &xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(file.update(1, "same-guide", 0))
        .unwrap();
    let report = core.rule_usage(true, epoch("16:20")).unwrap();
    assert_eq!(report["rule_usage"][""]["channels"], 2);
    assert!(report["rule_categories"][""].as_array().unwrap().len() > 1);
    assert!(!report.to_string().contains("新闻联播"));
    let members = core.rule_members(true, epoch("16:20"), "", "新闻").unwrap();
    assert_eq!(members["rule_members"].as_array().unwrap().len(), 2);
    assert_eq!(members["rule_members"][0]["title"], "新闻联播");
    assert!(!members.to_string().contains("焦点访谈"));
}

#[path = "curated.rs"]
mod curated;

#[test]
fn personal_guides_register_atomically_and_correct_time_once() {
    let mut db = guide::GuideStore::open(":memory:").unwrap();
    let items = (0..18)
        .map(|i| (format!("feed{i}"), format!("key{i}")))
        .collect();
    db.register(0, items).unwrap();
    assert_eq!(
        db.due(&[], 1000, None).unwrap(),
        (1..=18).collect::<Vec<_>>()
    );
    assert!(
        db.register(
            1,
            vec![("ok".into(), "key".into()), ("".into(), "key".into())]
        )
        .is_err()
    );
    assert_eq!(db.feeds().unwrap().len(), 18);
    let xml = Fixture::new("offsets", GUIDE_XML, true);
    for id in [1, 2] {
        db.import(xml.update(id, "", 1)).unwrap();
    }
    let start = |db: &guide::GuideStore, id: u32| {
        db.0.query_row("SELECT min(start) FROM airings WHERE feed=?1", [id], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    let base = start(&db, 1);
    for minutes in [480, 480, -15, 0, 60] {
        db.change(
            1,
            db.version().unwrap(),
            guide::Change::TimeOffset { minutes },
        )
        .unwrap();
        assert_eq!(start(&db, 1), base + i64::from(minutes) * 60);
        assert_eq!(start(&db, 2), base);
    }
    assert!(
        db.change(
            1,
            db.version().unwrap(),
            guide::Change::TimeOffset { minutes: 1441 }
        )
        .is_err()
    );
    assert_eq!(db.access(1).unwrap().unwrap().feed.offset_minutes, 60);
    db.import(xml.update(1, "", 2)).unwrap();
    assert_eq!(start(&db, 1), base + 3600);
    assert!(
        db.0.query_row(
            "SELECT stop IS NULL FROM airings WHERE feed=1 ORDER BY start DESC LIMIT 1",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
}

#[test]
#[ignore = "Optional benchmark: point XMLTV_SAMPLES at numbered files in a scratch directory"]
fn independent_schedule_benchmark() {
    use std::time::Instant;
    let folder = PathBuf::from(std::env::var_os("XMLTV_SAMPLES").unwrap());
    let now = std::env::var("XMLTV_NOW").unwrap().parse::<i64>().unwrap();
    let db = folder.join("benchmark.sqlite");
    let mut store = guide::GuideStore::open(db.to_str().unwrap()).unwrap();
    for (number, path) in (0..64)
        .map(|i| (i, folder.join(i.to_string())))
        .take_while(|(_, p)| p.is_file())
    {
        let id = number + 1;
        if store.access(id).unwrap().is_none() {
            let feed = store
                .import(ImportGuide {
                    id,
                    name: format!("feed {id}"),
                    namespace: String::new(),
                    credential_ref: format!("key-{id}"),
                    expected_revision: 0,
                    replacement_version: None,
                    validation: Default::default(),
                    file: path.to_str().unwrap().to_owned(),
                })
                .unwrap();
            println!("feed {id} {}", feed.airings);
        }
    }
    let names: Vec<String> = store
        .0
        .prepare("SELECT DISTINCT name FROM stations WHERE length(name)>3 ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut m3u = String::from("#EXTM3U\n");
    for (i, n) in names.iter().enumerate() {
        m3u.push_str(&format!("#EXTINF:-1,{n}\nhttps://example.invalid/{i}\n"));
    }
    let mut core = Core::open(":memory:").unwrap();
    core.request(Request::Import {
        slot: 1,
        name: "live".to_string(),
        namespace: String::new(),
        text: m3u,
        base: None,
    })
    .unwrap();
    let channels = &core.channels;
    let mut timings = Vec::new();
    let mut hits = 0;
    for i in 0..41 {
        let c = &channels[(i * 173) % channels.len()];
        let start = Instant::now();
        let result = store.schedule(c, None, now, now + 72 * 3600, now).unwrap();
        timings.push(start.elapsed().as_micros());
        hits += usize::from(!result["current"].is_null());
    }
    let cold = timings.remove(0);
    timings.sort();
    println!(
        "stations={} channels={} current={hits}/41 cold_us={cold} warm_median_us={} p95_us={}",
        names.len(),
        channels.len(),
        timings[20],
        timings[37]
    );
    if std::env::var_os("IPTV_SEARCH_BENCH").is_none() {
        return;
    }
    core.guide = Some(store);
    let terms = [
        "新闻", "Sports", "BBC", "news", "TVB", "Disney", "综合", "地方", "CCTV", "财经",
        "football", "電影",
    ];
    let measure = |name: &str, mut query: Box<dyn FnMut(&str) -> usize + '_>| {
        let mut times = vec![];
        let mut total = 0;
        for term in terms.iter().cycle().take(61) {
            let start = Instant::now();
            total += query(term);
            times.push(start.elapsed().as_micros());
        }
        let first = times.remove(0);
        times.sort();
        println!(
            "{name}: first={first}us median={}us p95={}us hits={total}",
            times[30], times[56]
        );
    };
    measure(
        "channel",
        Box::new(|q| {
            core.request(Request::ChannelPage {
                text: q.to_owned(),
                offset: 0,
                schedule: false,
            })
            .unwrap()["channel_page"]["total"]
                .as_u64()
                .unwrap() as usize
        }),
    );
    measure(
        "station",
        Box::new(|q| {
            core.guide
                .as_ref()
                .unwrap()
                .stations(q, None, 0)
                .unwrap()
                .len()
        }),
    );
    let start = Instant::now();
    core.guide_window(Some(now), now, now + 21600, Default::default(), None)
        .unwrap();
    println!(
        "window: {}us items={}",
        start.elapsed().as_micros(),
        core.guide_page.as_ref().unwrap().programmes.len()
    );
    let token = core.guide_page.as_ref().unwrap().token;
    measure(
        "programme",
        Box::new(|q| {
            core.filter_programmes(
                token,
                discovery::Filter {
                    text: q.to_owned(),
                    compact: true,
                    ..Default::default()
                },
            )
            .unwrap()["guide_page"]["total"]
                .as_u64()
                .unwrap() as usize
        }),
    );
}

#[test]
fn programme_selection_lists_categories_and_pages_exact_matches() {
    let mut core = fixture_core();
    let mut rules: Vec<Value> = (0..52)
        .map(|i| {
            let name = format!("Match {i:02}");
            rule(&format!("match-{i}"), &name, &[&name], "title")
        })
        .collect();
    let mut culture = rule("museum", "Museum", &["Museum"], "title");
    culture["category"] = json!("culture");
    rules.push(culture);
    let mut pack: Value = serde_json::from_str(&programme_pack("selection", rules)).unwrap();
    pack["categories"].as_array_mut().unwrap().push(json!({
        "id": "culture",
        "path": ["文化"]
    }));
    install_programme_pack(&mut core, pack.to_string());

    let selection = |core: &mut Core, category: Option<&str>, offset, followed_only| {
        core.request(Request::ProgrammeSelection {
            category: category.map(str::to_owned),
            offset,
            followed_only,
        })
        .unwrap()["programme_library"]
            .clone()
    };
    let categories = selection(&mut core, None, 0, false);
    assert_eq!(categories["rows"], json!([]));
    assert_eq!(
        categories["categories"],
        json!([{"name":"体育 → 比赛","count":52},{"name":"文化","count":1}])
    );

    let sports = selection(&mut core, Some("体育 → 比赛"), 50, false);
    assert_eq!(sports["total"], 52);
    assert_eq!(sports["rows"].as_array().unwrap().len(), 2);
    assert_eq!(sports["rows"][0]["target"]["name"], "Match 50");
    assert_eq!(selection(&mut core, Some("体育"), 0, false)["total"], 0);
    let identity = sports["rows"][1]["target"]["id"].as_str().unwrap();
    core.request(Request::EditLibrary {
        version: sports["version"].as_u64().unwrap(),
        edit: programme_library::Edit::Follow {
            id: identity.to_owned(),
            enabled: true,
        },
    })
    .unwrap();
    let selected = selection(&mut core, None, 0, true);
    assert_eq!(selected["total"], 1);
    assert_eq!(selected["rows"][0]["target"]["id"], identity);
}
