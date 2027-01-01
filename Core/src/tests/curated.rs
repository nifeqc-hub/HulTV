use super::*;

fn catalogue(names: &[&str]) -> Core {
    let mut core = Core::open(":memory:").unwrap();
    core.open_guide().unwrap();
    for (i, name) in names.iter().enumerate() {
        core.request(Request::Import {
            slot: i as u32 + 1,
            name: format!("source {i}"),
            namespace: String::new(),
            text: format!("#EXTM3U\n#EXTINF:-1,{name}\nhttps://example.invalid/{i}\n"),
            base: None,
        })
        .unwrap();
    }
    core
}

fn install(core: &mut Core, label: &str, feed: u32, name: &str, rows: &[(u8, &str)]) {
    let mut xml =
        format!(r#"<tv><channel id="s{feed}"><display-name>{name}</display-name></channel>"#);
    for (hour, title) in rows {
        xml.push_str(&format!(r#"<programme start="20261216{hour:02}0000 +0000" stop="20261216{:02}0000 +0000" channel="s{feed}"><title>{title}</title></programme>"#,hour+1));
    }
    xml.push_str("</tv>");
    let fixture = Fixture::new(&format!("{label}-{feed}"), &xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(feed, &format!("provider-{feed}"), 0))
        .unwrap();
}

fn titles(core: &mut Core) -> Vec<String> {
    let result = core
        .request(Request::ProgrammeWindow {
            reference: epoch("16:10"),
            index: 0,
            current: None,
            filter: discovery::Filter {
                curated: true,
                ..Default::default()
            },
        })
        .unwrap();
    result["guide_page"]["programmes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["title"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn programme_rule_states_gate_import_and_allow_the_default_pack_to_be_disabled() {
    let mut core = catalogue(&[]);
    let settings = |core: &mut Core, enabled, ordinary_enabled| {
        core.request(Request::ProgrammeRulesSettings {
            enabled,
            ordinary_enabled,
        })
        .unwrap()["programme_rules_settings"]["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(settings(&mut core, None, None), "ready");
    assert_eq!(settings(&mut core, None, Some(false)), "missing");
    assert_eq!(settings(&mut core, Some(false), None), "disabled");
    assert_eq!(
        core.request(Request::PreviewProgrammePack { text: "{}".into() })
            .unwrap_err(),
        "programmeRulesDisabled"
    );
    assert_eq!(settings(&mut core, Some(true), None), "missing");
    assert!(
        core.request(Request::PreviewProgrammePack { text: "{}".into() })
            .is_err()
    );
    assert_eq!(settings(&mut core, None, None), "error");
}

#[test]
fn empty_personal_programme_window_reports_the_full_three_day_interval() {
    let mut core = catalogue(&[]);
    let reference = epoch("16:10");
    let reply = core
        .request(Request::ProgrammeWindow {
            reference,
            index: 0,
            current: None,
            filter: discovery::Filter {
                curated: true,
                personal_picks: true,
                ..Default::default()
            },
        })
        .unwrap();
    let page = &reply["guide_page"];
    assert_eq!(page["until"], reference + crate::guide_policy::HORIZON);
    assert_eq!(page["total"], 0);
    assert_eq!(page["truncated"], false);
}

#[test]
fn shared_guide_ids_cross_namespaces_only_for_explicit_owners() {
    let mut core = catalogue(&[]);
    for (slot, namespace, name) in [
        (1, "provider-1", "Original Channel"),
        (2, "partner", "Partner Channel"),
        (3, "unrelated", "Unrelated Channel"),
    ] {
        core.request(Request::Import {
            slot,
            name: name.into(),
            namespace: namespace.into(),
            text: format!(
                "#EXTM3U\n#EXTINF:-1 tvg-id=\"s1\",{name}\nhttps://example.invalid/{slot}\n"
            ),
            base: None,
        })
        .unwrap();
    }
    install(&mut core, "shared-guide", 1, "XMLTV Label", &[(16, "News")]);
    let access = core.guide.as_ref().unwrap().access(1).unwrap().unwrap();
    let check = access.feed.checked.unwrap_or_default().max(1);
    let staged = json!({"id":1,"name":access.feed.name,"namespace":access.feed.namespace,
        "credential_ref":access.credential_ref,"expected_revision":access.feed.revision,
        "file":"unused.xml","validation":{"checked":check}});
    for (now, expected) in [(check - 1, false), (check, true), (check + 900, false)] {
        let reply = core
            .request(
                serde_json::from_value(json!({
                    "kind":"reuseStagedGuide", "update":staged, "now":now
                }))
                .unwrap(),
            )
            .unwrap();
        assert_eq!(reply["reuse_staged_guide"], expected);
    }
    let sources = core.catalog.sources().unwrap();
    let report = |core: &mut Core| {
        core.guide_report(epoch("16:10")).unwrap()["guide_report"]["live"].clone()
    };
    let version = core.guide.as_ref().unwrap().version().unwrap();
    assert_eq!(
        core.guide_owners(
            vec![(1, sources[0].instance.clone())],
            Some(guide::OwnerVersion {
                catalog: core.catalog_version + 1,
                guide: version
            })
        ),
        Err("staleGuideSource"),
    );
    core.guide_owners(vec![(1, sources[0].instance.clone())], None)
        .unwrap();
    assert_eq!(report(&mut core), 1);
    core.guide_owners(
        vec![
            (1, sources[0].instance.clone()),
            (1, sources[1].instance.clone()),
        ],
        None,
    )
    .unwrap();
    assert_eq!(report(&mut core), 2);
}

#[test]
fn curated_owners_rank_per_channel_and_fill_only_uncovered_times() {
    let mut core = catalogue(&["CCTV-2 财经 HD", "Other"]);
    install(
        &mut core,
        "rank",
        1,
        "CCTV2",
        &[
            (16, "对话-其他"),
            (17, "对话-其他"),
            (18, "对话-其他"),
            (19, "对话-其他"),
        ],
    );
    install(
        &mut core,
        "rank",
        2,
        "CCTV2财经",
        &[(16, "对话-独立"), (17, "对话-独立"), (19, "对话-独立")],
    );
    install(
        &mut core,
        "rank",
        3,
        "央视2套",
        &[(16, "对话-自带"), (19, "普通节目")],
    );
    let sources = core.catalog.sources().unwrap();
    let own = sources[0].instance.clone();
    let other = sources[1].instance.clone();
    core.request(
        serde_json::from_value(json!({"kind":"guideOwners","owners":[[1,other],[3,own]]})).unwrap(),
    )
    .unwrap();
    let library = core
        .programme_library_at(String::new(), 0, epoch("16:10"), false)
        .unwrap();
    assert_eq!(library["programme_library"]["total"], 1);
    assert!(core.guide_page.is_none());
    assert_eq!(titles(&mut core), ["对话-自带", "对话-独立", "对话-其他"]);
    let before = core.guide_page.as_ref().unwrap().token;
    let details=core.request(serde_json::from_value(json!({"kind":"ruleMembers","curated":true,"programme":true,"wall":epoch("16:10"),"id":"","group":"财经"})).unwrap()).unwrap();
    assert_eq!(details["rule_members"].as_array().unwrap().len(), 3);
    assert!(!details.to_string().contains("普通节目"));
    assert_eq!(core.guide_page.as_ref().unwrap().token, before);
    core.guide_owners(vec![(1, own), (3, other)], None).unwrap();
    assert_eq!(titles(&mut core), ["对话-其他"; 4]);
    let id = core
        .channels
        .iter()
        .find(|c| c.name.contains("CCTV"))
        .unwrap()
        .id
        .clone();
    core.request(Request::BindGuide {
        expected: None,
        id,
        feed: Some(2),
        station: Some("s2".into()),
    })
    .unwrap();
    assert_eq!(titles(&mut core), ["对话-独立"; 3]);
}

#[test]
fn curated_titles_require_their_designated_station_even_after_a_cache_hit() {
    let mut core = catalogue(&["CCTV-9 纪录", "CCTV10科教"]);
    install(
        &mut core,
        "context",
        1,
        "CCTV9",
        &[
            (16, "探索·发现-2026-352"),
            (17, "故事中国2026-310"),
            (18, "普通节目"),
        ],
    );
    install(
        &mut core,
        "context",
        2,
        "CCTV-10",
        &[
            (16, "探索·发现-2026-352"),
            (17, "故事中国2026-310"),
            (18, "新闻联播"),
        ],
    );
    assert_eq!(
        titles(&mut core),
        ["探索·发现-2026-352", "故事中国2026-310"]
    );
    let all = core
        .guide_window(
            None,
            epoch("16:10"),
            epoch("22:10"),
            Default::default(),
            None,
        )
        .unwrap();
    assert!(all.to_string().contains("普通节目"));
    assert_eq!(
        titles(&mut core),
        ["探索·发现-2026-352", "故事中国2026-310"]
    );
    for p in &core.guide_page.as_ref().unwrap().programmes {
        assert_eq!(p.channels.len(), 1);
    }
}

#[test]
fn curated_window_does_not_lose_a_late_hit_behind_8000_ordinary_shows() {
    let mut core = catalogue(&["CCTV-2 财经"]);
    install(&mut core, "cap", 1, "CCTV2", &[(20, "对话-本期")]);
    let db = &core.guide.as_ref().unwrap().0;
    db.execute(
        "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<8001)
        INSERT INTO airings(feed,station,start,stop,title,subtitle,description)
        SELECT 1,'s1',?1+n,?1+n+1,'普通节目','','' FROM seq",
        [epoch("16:10")],
    )
    .unwrap();
    assert_eq!(titles(&mut core), ["对话-本期"]);
}

#[test]
fn curated_channel_aliases_preserve_versions_and_context() {
    let group = |s: &str| builtin::station_group(&normalization::fold(s));
    assert_eq!(group("重慶衛視 HD"), group("重庆卫视"));
    assert_ne!(group("CCTV-5"), group("CCTV5+"));
    assert_ne!(group("湖南卫视"), group("湖南卫视4K"));
    assert_ne!(group("CCTV-4欧洲"), group("CCTV4"));
    let target = |name: &str, title: &str| {
        builtin::curated(group(name), &normalization::fold(title)).map(|t| &t.id)
    };
    assert_ne!(
        target("ABC TV", "Q+A").unwrap(),
        target("TVNZ 1", "Q+A").unwrap()
    );
    assert!(target("CCTV-5+", "天下足球").is_none());
    assert!(target("CCTV5", "天下足球-本周").is_some());
    assert!(target("CCTV1", "新闻联播").is_none());
    assert!(target("CCTV1", "焦点访谈").is_some());
    assert!(target("Das Erste", "Tagesschau").is_none());
    assert!(target("CCTV-2", "访谈中的对话").is_none());
    assert!(target("Das Erste", "Tagesschaubar").is_none());
    assert_ne!(
        rules::normalize_channel_name("CCTV5"),
        rules::normalize_channel_name("CCTV5+")
    );
    assert_ne!(
        rules::normalize_channel_name("Sport 8K"),
        rules::normalize_channel_name("Sport")
    );
    assert_eq!(group("重慶衛視 FHD 50fps"), group("重庆卫视"));
}

#[test]
fn ambiguous_station_in_one_feed_does_not_poison_an_independent_match() {
    let mut core = catalogue(&["CCTV9"]);
    let xml = r#"<tv><channel id="x"><display-name>CCTV9</display-name></channel>
        <channel id="y"><display-name>CCTV9</display-name></channel>
        <programme start="20261216160000 +0000" stop="20261216170000 +0000" channel="x"><title>故事中国甲</title></programme>
        <programme start="20261216160000 +0000" stop="20261216170000 +0000" channel="y"><title>故事中国乙</title></programme></tv>"#;
    let fixture = Fixture::new("curated-ambiguous", xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "", 0))
        .unwrap();
    install(
        &mut core,
        "fallback",
        2,
        "CCTV-9 纪录",
        &[(16, "故事中国丙")],
    );
    let owner = core.catalog.sources().unwrap()[0].instance.clone();
    core.guide_owners(vec![(1, owner)], None).unwrap();
    assert_eq!(titles(&mut core), ["故事中国丙"]);
    let fixture = Fixture::new(
        "curated-simulcast",
        &xml.replace("故事中国乙", "故事中国甲"),
        false,
    );
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "", 1))
        .unwrap();
    assert_eq!(titles(&mut core), ["故事中国甲"]);
    let guide = core.guide.as_mut().unwrap();
    guide
        .change(
            1,
            guide.version().unwrap(),
            guide::Change::Enable { enabled: false },
        )
        .unwrap();
    assert_eq!(titles(&mut core), ["故事中国丙"]);
}

#[test]
fn curated_posters_follow_the_recognized_show_without_epg_descriptions() {
    let mut core = catalogue(&["CCTV2财经", "France 5", "CCTV9纪录"]);
    let cases = [
        ("CCTV2财经", "对话-2026-48", "economy"),
        ("France 5", "Science grand format", "science"),
        ("CCTV9纪录", "故事中国 2026-310", "documentary"),
    ];
    for (i, (channel, title, _)) in cases.iter().enumerate() {
        install(&mut core, "posters", i as u32 + 1, channel, &[(16, title)]);
    }
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../Rules/local-artwork.json")).unwrap();
    for language in ["zh-Hant", "zh-Hans", "en", "ja"] {
        let result = core
            .request(Request::ProgrammeWindow {
                reference: epoch("16:10"),
                index: 0,
                current: None,
                filter: discovery::Filter {
                    language: language.into(),
                    curated: true,
                    ..Default::default()
                },
            })
            .unwrap();
        let rows = result["guide_page"]["programmes"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (channel, title, art) in cases {
            let row = rows.iter().find(|r| r["title"] == title).unwrap();
            assert_eq!(
                row["artwork"][0]["full"], manifest[art]["sha256"],
                "{channel}"
            );
            let intro = row["editorial_description"].as_str().unwrap();
            assert!(!intro.is_empty());
            if art == "economy" && language == "zh-Hant" {
                assert!(intro.contains("財經"));
            }
        }
    }
}

#[test]
fn curated_current_channel_is_marked_without_displacing_earlier_live_shows() {
    let mut core = catalogue(&["CCTV2财经", "France 5"]);
    let xml = r#"<tv>
        <channel id="a"><display-name>CCTV2财经</display-name></channel>
        <channel id="b"><display-name>France 5</display-name></channel>
        <programme channel="a" start="20261216160500 +0000" stop="20261216170000 +0000"><title>对话</title></programme>
        <programme channel="a" start="20261216170000 +0000" stop="20261216180000 +0000"><title>第一时间</title></programme>
        <programme channel="a" start="20261216180000 +0000" stop="20261216190000 +0000"><title>央视财经评论</title></programme>
        <programme channel="b" start="20261216160000 +0000" stop="20261216173000 +0000"><title>Science grand format</title></programme>
        </tv>"#;
    let fixture = Fixture::new("poster-order", xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "order", 0))
        .unwrap();
    let current = core.channels[0].id.clone();
    let result = core
        .request(Request::ProgrammeWindow {
            reference: epoch("16:10"),
            index: 0,
            current: Some(current),
            filter: discovery::Filter {
                curated: true,
                ..Default::default()
            },
        })
        .unwrap();
    let page = &result["guide_page"];
    let rows = page["programmes"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row["title"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Science grand format", "对话", "央视财经评论"]
    );
    assert_eq!(page["current"], rows[1]["id"]);
    assert_eq!(rows[2]["live"], false);
}

#[test]
fn curated_preparation_reuses_coverage_but_never_reopens_closed_pages() {
    let mut core = catalogue(&["CCTV2财经"]);
    let now = epoch("16:10");
    let prepare = || Request::PrepareCurated { now };
    assert_eq!(core.request(prepare()).unwrap()["curated_reused"], false);
    assert_eq!(core.request(prepare()).unwrap()["curated_reused"], true);
    assert!(core.guide_page.is_none());
    install(
        &mut core,
        "reuse",
        1,
        "CCTV2财经",
        &[(16, "对话-1"), (17, "对话-2")],
    );
    let refreshed = core.request(prepare()).unwrap();
    assert_eq!(refreshed["curated_ready"], true);
    assert_eq!(refreshed["curated_reused"], false);
    let page = |reference, index| Request::ProgrammeWindow {
        reference,
        index,
        current: None,
        filter: discovery::Filter {
            curated: true,
            ..Default::default()
        },
    };
    let first = core.request(page(now, 0)).unwrap();
    assert_eq!(first["curated_reused"], true);
    assert_eq!(first["guide_page"]["total"], 2);
    let token = first["guide_page"]["token"].as_u64().unwrap();
    core.request(Request::CloseProgrammes { token }).unwrap();
    assert!(core.guide_page.is_none());
    let next = core.request(page(now + 3600, 0)).unwrap();
    assert_ne!(next["guide_page"]["token"], token);
    assert_eq!(next["curated_reused"], true);
    assert_eq!(next["guide_page"]["total"], 1);
    assert_eq!(next["guide_page"]["programmes"][0]["live"], true);
    for index in [1, 11] {
        assert_eq!(
            core.request(page(now + 3600, index)).unwrap()["curated_reused"],
            false
        );
        assert_eq!(
            core.request(page(now + 3600, index)).unwrap()["curated_reused"],
            true
        );
    }
    assert_eq!(
        core.request(page(now + 3600, 12)).unwrap_err(),
        "invalidWindow"
    );
    core.request(Request::TrimMemory).unwrap();
    assert_eq!(core.request(prepare()).unwrap()["curated_reused"], false);
}

#[test]
fn curated_auxiliary_fields_search_matched_shows_only() {
    let mut core = catalogue(&["CCTV2财经"]);
    let xml = r#"<tv><channel id="c"><display-name>CCTV2财经</display-name></channel>
        <programme start="20261216160000 +0000" stop="20261216170000 +0000" channel="c"><title lang="en">对话-2026-48</title><language>Mandarin</language><country>CN</country><category>访谈</category></programme>
        <programme start="20261216170000 +0000" stop="20261216180000 +0000" channel="c"><title>普通节目</title><language>Mandarin</language><country>CN</country><category>访谈</category></programme></tv>"#;
    let fixture = Fixture::new("search-tags", xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "search-hints", 0))
        .unwrap();
    let mut search = |text: &str| {
        core.request(Request::ProgrammeWindow {
            reference: epoch("16:10"),
            index: 0,
            current: None,
            filter: discovery::Filter {
                curated: true,
                text: text.into(),
                ..Default::default()
            },
        })
        .unwrap()
    };
    let page = search("Mandarin CN 访谈 财经");
    assert_eq!(page["guide_page"]["total"], 1);
    assert!(!page.to_string().contains("Mandarin"));
    assert_eq!(search("Korean")["guide_page"]["total"], 0);
    assert_eq!(search("")["guide_page"]["total"], 1);
}

#[test]
fn cached_windows_keep_simulcast_evidence_separate_and_crossing_rows_unique() {
    let mut core = catalogue(&["CCTV2财经"]);
    let xml = r#"<tv>
    <channel id="a"><display-name>CCTV2财经</display-name></channel>
    <channel id="b"><display-name>CCTV2财经</display-name></channel>
    <programme start="20261216120000 +0000" stop="20261216130000 +0000" channel="a"><title>甲</title></programme>
    <programme start="20261216120000 +0000" stop="20261216130000 +0000" channel="b"><title>乙</title></programme>
    <programme start="20261216161500 +0000" stop="20261216170000 +0000" channel="a"><title>对话</title></programme>
    <programme start="20261216161500 +0000" stop="20261216170000 +0000" channel="b"><title>对话</title></programme></tv>"#;
    let fixture = Fixture::new("split-simulcast", xml, false);
    core.guide
        .as_mut()
        .unwrap()
        .import(fixture.update(1, "simulcast", 0))
        .unwrap();
    core.request(Request::PrepareCurated {
        now: epoch("10:10"),
    })
    .unwrap();
    assert_eq!(titles(&mut core), ["对话"]);

    let mut core = catalogue(&["CCTV2财经"]);
    install(&mut core, "cross-block", 1, "CCTV2财经", &[(16, "对话")]);
    core.request(Request::PrepareCurated {
        now: epoch("10:10"),
    })
    .unwrap();
    let page = core
        .request(Request::ProgrammeWindow {
            reference: epoch("10:30"),
            index: 0,
            current: None,
            filter: discovery::Filter {
                curated: true,
                ..Default::default()
            },
        })
        .unwrap();
    assert_eq!(page["curated_reused"], true);
    assert_eq!(page["guide_page"]["total"], 1);
}

#[test]
fn sports_names_require_station_and_exclude_highlights() {
    let lookup = |station: &str, title: &str| {
        builtin::curated(
            builtin::station_group(&normalization::fold(station)),
            &normalization::fold(title),
        )
    };
    let a = lookup("CCTV5", "2026/2027英格兰足球超级联赛-第16轮 (蓝队—红队)").unwrap();
    let b = lookup("CCTV5", "国际足球赛场-26-27赛季英超联赛第16轮 蓝队—红队").unwrap();
    assert!(a.is_event && a.id == b.id);
    assert!(
        lookup(
            "CCTV5",
            "2026/2027赛季中国男子篮球职业联赛 第15轮 蓝队—红队"
        )
        .unwrap()
        .is_event
    );
    assert!(lookup("CCTV5", "2026/2027英超联赛第7轮集锦").is_none());
    assert!(lookup("CCTV5", "赛前分析 蓝队 vs 红队").is_none());
    assert!(
        lookup(
            "CCTV2财经",
            "2026/2027英格兰足球超级联赛-第16轮 (蓝队—红队)"
        )
        .is_none()
    );
}

#[test]
fn subscription_fixture_hints_do_not_invent_airings_or_routes() {
    let mut core = catalogue(&["CCTV5"]);
    core.request(Request::Import {slot:2,name:"sports".into(),namespace:String::new(),
        text:concat!("#EXTM3U\n",
            "#EXTINF:-1 group-title=\"五大联赛·备用\",英超-英超 蓝队 vs 红队 - 原声12\nhttps://example.invalid/s1\n",
            "#EXTINF:-1 group-title=\"咪咕体育·光影\",00:10蓝队VS红队解说·甲\nhttps://example.invalid/s2\n",
            "#EXTINF:-1 group-title=\"咪咕体育·光影\",01:00蓝队vs黄队智能解说\nhttps://example.invalid/s3\n",
            "#EXTINF:-1 group-title=\"咪咕体育·光影\",02:00白队对阵青队\nhttps://example.invalid/s4\n"
        ).into(),base:None}).unwrap();
    assert!(titles(&mut core).is_empty());
    install(
        &mut core,
        "hint-timing",
        1,
        "CCTV5",
        &[
            (16, "2026/2027英格兰足球超级联赛-第16轮 (蓝队—红队)"),
            (17, "英超第16轮 蓝队—红队"),
            (18, "英超第16轮 蓝队—黄队"),
            (19, "实况录像-英超第16轮 白队—青队"),
        ],
    );
    let page = core
        .request(Request::ProgrammeWindow {
            reference: epoch("16:10"),
            index: 0,
            current: None,
            filter: discovery::Filter {
                curated: true,
                text: "五大联赛 英超 咪咕体育".into(),
                ..Default::default()
            },
        })
        .unwrap();
    assert_eq!(page["guide_page"]["total"], 1);
    let rows = &core.guide_page.as_ref().unwrap().programmes;
    assert_eq!(rows.len(), 4);
    assert!(rows[0].search_tags.contains("咪咕体育"));
    assert!(
        rows[1..]
            .iter()
            .all(|p| !p.search_tags.contains("咪咕体育"))
    );
    assert!(
        rows.iter()
            .all(|p| p.channels.len() == 1 && p.channels[0].source_slot == 1)
    );
}

#[test]
fn user_terms_select_any_league_or_team_without_a_roster() {
    let mut core = catalogue(&["CCTV5"]);
    install(
        &mut core,
        "personal-teams",
        1,
        "CCTV5",
        &[
            (16, "2026/2027英格兰足球超级联赛-第16轮 (蓝鲸—红狐)"),
            (17, "Premier League: West Coast vs North Stars"),
            (18, "德甲第6轮 蓝鲸—白鹭"),
            (19, "英超第7轮 小蓝鲸—红狐"),
            (20, "英超第8轮"),
            (21, "天下足球"),
        ],
    );
    let mut rows = |terms: &str| {
        let r = core
            .request(
                serde_json::from_value(json!({
                    "kind":"programmeWindow","reference":epoch("16:10"),"index":0,
                    "filter":{"curated":true,"fixtureTerms":terms}
                }))
                .unwrap(),
            )
            .unwrap();
        r["guide_page"]["programmes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["start"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(rows("蓝鲸"), [epoch("16:00"), epoch("18:00")]);
    assert_eq!(rows("蓝鲸、 NORTH Stars").len(), 3);
    assert_eq!(rows("红狐，West Coast").len(), 3);
    assert_eq!(rows("英超").len(), 4);
    assert_eq!(rows("德甲,英超,蓝鲸").len(), 5);
    assert!(rows("不存在").is_empty());
}

#[test]
fn user_terms_match_direct_entries_and_airings_without_inferring_a_league() {
    let mut core = catalogue(&["CCTV5"]);
    core.request(Request::Import{slot:2,name:"sports".into(),namespace:String::new(),text:concat!(
        "#EXTM3U\n",
        "#EXTINF:-1 group-title=\"咪咕体育·光影\",22:45蓝鲸VS红狐智能解说\nhttps://example.invalid/a\n",
        "#EXTINF:-1 group-title=\"五大联赛·备用\",英超-英超 蓝鲸 vs 红狐 - 原声4\nhttps://example.invalid/b\n",
        "#EXTINF:-1 group-title=\"五大联赛·备用\",蓝鲸 vs 白鹭\nhttps://example.invalid/c\n",
        "#EXTINF:-1 group-title=\"五大联赛·备用\",赛事回放-蓝鲸 vs 黑豹\nhttps://example.invalid/d\n",
        "#EXTINF:-1 group-title=\"咪咕体育·光影\",22:45小蓝鲸vs红狐\nhttps://example.invalid/e\n"
    ).into(),base:None}).unwrap();
    install(
        &mut core,
        "no-label",
        1,
        "CCTV5",
        &[(16, "蓝鲸 VS 红狐"), (17, "英超第7轮 蓝鲸—红狐")],
    );
    for (terms, count, listings) in [("蓝鲸", 2, 4), ("英超", 1, 1), ("红狐、英超", 2, 3)]
    {
        let reply = core
            .request(
                serde_json::from_value(json!({"kind":"fixtureChannels","terms":terms})).unwrap(),
            )
            .unwrap();
        assert_eq!(
            reply["fixture_channels"].as_array().unwrap().len(),
            listings,
            "{terms}"
        );
        assert!(!reply.to_string().contains("https:"));
        let page=core.request(serde_json::from_value(json!({"kind":"programmeWindow","reference":epoch("16:10"),"index":0,"filter":{"curated":true,"fixtureTerms":terms}})).unwrap()).unwrap();
        assert_eq!(page["guide_page"]["total"], count);
        if terms == "蓝鲸" {
            assert!(page["guide_page"]["programmes"][0]["recognition"].is_null());
        }
    }
    assert_eq!(titles(&mut core), ["英超第7轮 蓝鲸—红狐"]);
}

#[test]
fn indexed_team_aliases_preserve_priority_and_match_the_legacy_scan() {
    let mut core = catalogue(&["CCTV5"]);
    install(
        &mut core,
        "priority",
        1,
        "CCTV5",
        &[
            (16, "Sports News"),
            (17, "Manchester United vs Arsenal"),
            (18, "New Manchester United vs Liverpool"),
            (19, "Premier League Live"),
        ],
    );
    install(
        &mut core,
        "fallback",
        2,
        "CCTV5",
        &[(16, "Man Utd vs Liverpool"), (20, "Man Utd vs Liverpool")],
    );
    let query = |core: &mut Core, terms: &str| {
        core.request(Request::ProgrammeWindow {
            reference: epoch("16:10"),
            index: 0,
            current: None,
            filter: discovery::Filter {
                curated: true,
                fixture_terms: terms.into(),
                ..Default::default()
            },
        })
        .unwrap()["guide_page"]["programmes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["start"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    let indexed = query(&mut core, "Man United");
    assert_eq!(indexed, [epoch("17:00"), epoch("20:00")]);
    assert_eq!(query(&mut core, "Arsenal"), [epoch("17:00")]);
    core.guide.as_ref().unwrap().0.execute(
        "DELETE FROM guide_meta WHERE key='fixture_postings_v1'",
        [],
    ).unwrap();
    assert_eq!(query(&mut core, "Man United"), indexed);
}

#[test]
fn curated_requires_an_address_even_when_station_and_title_match() {
    for blank in [true, false] {
        let mut core = catalogue(&["CCTV-2 财经 HD"]);
        install(&mut core, "empty-route", 1, "CCTV2", &[(16, "对话-独立")]);
        let lines = &mut std::sync::Arc::make_mut(&mut core.channels)[0].lines;
        if blank {
            lines[0] = std::sync::Arc::new(crate::catalog::Line {
                entry_id: 0,
                address: " ".into(),
                source_slot: lines[0].source_slot,
                source_name: "empty".into(),
                credential_ref: None,
                agent_ref: None,
            });
        } else {
            lines.clear();
        }
        assert!(titles(&mut core).is_empty());
    }
}

#[test]
fn independent_source_order_beats_alias_spelling_and_retains_fallbacks() {
    let mut core = catalogue(&["CCTV-2 财经 HD"]);
    install(&mut core, "first-alt", 1, "央视2套", &[(16, "对话-优先")]);
    install(
        &mut core,
        "second-alt",
        2,
        "CCTV-2 财经 HD",
        &[(16, "对话-备选"), (17, "对话-补充")],
    );
    assert_eq!(titles(&mut core), ["对话-优先", "对话-补充"]);
    let db = core.guide.as_mut().unwrap();
    db.change(2, db.version().unwrap(), guide::Change::Move { up: true })
        .unwrap();
    assert_eq!(titles(&mut core), ["对话-备选", "对话-补充"]);
}

#[test]
fn channel_without_attached_epg_uses_independent_names_and_refreshed_aliases() {
    let mut core = catalogue(&["東京地域放送", "76", "東岸頻道"]);
    let xml = r#"<tv>
      <channel id="Tokyo.jp"><display-name>Local Broadcast</display-name><display-name>東京地域放送</display-name><display-name>76</display-name></channel>
      <channel id="13.tw"><display-name>東岸頻道.tw</display-name></channel>
      <programme channel="Tokyo.jp" start="20261216160000 +0000" stop="20261216170000 +0000"><title>Local bulletin</title></programme>
      <programme channel="13.tw" start="20261216160000 +0000" stop="20261216170000 +0000"><title>Weather</title></programme>
    </tv>"#;
    let file = Fixture::new("independent-names", xml, true);
    let db = core.guide.as_mut().unwrap();
    db.import(file.update(1, "", 0)).unwrap();
    let now = epoch("16:20");
    let read = |db: &guide::GuideStore, n: usize| {
        let c = &core.channels[n];
        assert!(c.guide_keys.is_empty() && c.guide_ids.is_empty());
        db.schedule(c, None, now, now + 3600, now).unwrap()
    };
    assert_eq!(read(db, 0)["rows"][0]["title"], "Local bulletin");
    assert_eq!(read(db, 1)["kind"], "unbound");
    assert_eq!(read(db, 2)["rows"][0]["title"], "Weather");
    assert_eq!(
        db.stations("东京地域放送", None, 0).unwrap()[0].id,
        "Tokyo.jp"
    );
    assert!(db.stations("东京地域放送", Some(2), 0).unwrap().is_empty());
    db.0.execute_batch("DROP INDEX airings_start; CREATE INDEX airings_start ON airings(start);")
        .unwrap();
    let replacement = Fixture::new(
        "changed-names",
        &xml.replace("東京地域放送", "大阪地域放送"),
        true,
    );
    db.import(replacement.update(1, "", 1)).unwrap();
    assert_eq!(
        db.0.query_row(
            "SELECT count(*) FROM pragma_index_info('airings_start')",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        3
    );
    assert!(db.stations("东京地域放送", None, 0).unwrap().is_empty());
    assert_eq!(db.stations("大阪地域放送", None, 0).unwrap().len(), 1);
    assert_eq!(read(db, 0)["kind"], "unbound");
    db.change(
        1,
        db.version().unwrap(),
        guide::Change::Enable { enabled: false },
    )
    .unwrap();
    assert!(db.stations("大阪地域放送", None, 0).unwrap().is_empty());
}

#[test]
fn current_and_next_fill_only_gaps_and_honor_manual_selection() {
    let mut core = catalogue(&["Community"]);
    install(
        &mut core,
        "attached-gap",
        1,
        "Community",
        &[(17, "Local bulletin")],
    );
    install(
        &mut core,
        "independent-gap",
        2,
        "Community",
        &[(16, "Weather"), (17, "Duplicate"), (18, "Music")],
    );
    let own = core.catalog.sources().unwrap()[0].instance.clone();
    core.guide_owners(vec![(1, own)], None).unwrap();
    let db = core.guide.as_mut().unwrap();
    let channel = &core.channels[0];
    let now = epoch("16:20");
    let read = |db: &guide::GuideStore, from| {
        db.schedule(channel, None, from, epoch("20:00"), now)
            .unwrap()
    };
    let compact = read(db, now);
    assert_eq!(compact["station"]["feed"], 2);
    assert_eq!(compact["current"], compact["rows"][0]["id"]);
    assert_eq!(compact["next"], compact["rows"][1]["id"]);
    assert_eq!(compact["rows"][0]["title"], "Weather");
    assert_eq!(compact["rows"][1]["title"], "Local bulletin");
    assert_eq!(compact["rows"].as_array().unwrap().len(), 2);
    let full = read(db, epoch("15:00"));
    assert_eq!(full["rows"].as_array().unwrap().len(), 3);
    assert_eq!(full["rows"][2]["title"], "Music");
    assert_eq!(db.report(&core.channels, now).unwrap()["live"], 1);
    db.bind(
        channel,
        Some(guide::StationKey {
            feed: 1,
            station: "s1".into(),
        }),
        None,
    )
    .unwrap();
    assert!(read(db, now)["current"].is_null());
    db.bind(channel, None, None).unwrap();
    assert!(read(db, now)["current"].is_number());
    db.change(
        2,
        db.version().unwrap(),
        guide::Change::Enable { enabled: false },
    )
    .unwrap();
    assert!(read(db, now)["current"].is_null());
}

#[test]
fn compact_search_refreshes_boundaries_and_drops_old_names() {
    let mut core = catalogue(&["新闻频道"]);
    install(
        &mut core,
        "search-clock",
        1,
        "新闻频道",
        &[
            (16, "晚间新闻"),
            (17, "天气"),
            (18, "新聞"),
            (22, "深夜新闻"),
        ],
    );
    let search = |core: &mut Core, now: i64, q: &str| {
        let reply = core
            .request(Request::ProgrammeWindow {
                index: 0,
                reference: now,
                current: None,
                filter: discovery::Filter {
                    compact: true,
                    text: q.into(),
                    ..Default::default()
                },
            })
            .unwrap();
        reply["guide_page"]["programmes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["title"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let now = epoch("16:00");
    assert_eq!(search(&mut core, now, "新闻"), ["新聞", "晚间新闻", "天气"]);
    assert_eq!(search(&mut core, now + 1, "深夜"), ["深夜新闻"]);
    let page = core.guide_page.as_ref().unwrap().programmes.as_ptr();
    assert_eq!(search(&mut core, now + 2, "天气 新闻频道"), ["天气"]);
    assert_eq!(core.guide_page.as_ref().unwrap().programmes.as_ptr(), page);
    core.request(Request::TrimMemory).unwrap();
    assert_eq!(search(&mut core, now + 3, "深夜"), ["深夜新闻"]);
    assert!(search(&mut core, epoch("17:00"), "晚间新闻").is_empty());
    assert_eq!(search(&mut core, now, "晚间新闻"), ["晚间新闻"]);
    let count = |core: &mut Core, q: &str| {
        core.request(Request::ChannelPage {
            schedule: false,
            offset: 0,
            text: q.into(),
        })
        .unwrap()["channel_page"]["total"]
            .clone()
    };
    assert_eq!(count(&mut core, "新聞頻道"), 1);
    core.request(Request::Import {
        slot: 1,
        name: "source 0".into(),
        namespace: String::new(),
        text: "#EXTM3U\n#EXTINF:-1,動畫\nhttps://example.invalid/1\n".into(),
        base: None,
    })
    .unwrap();
    assert_eq!(count(&mut core, "新聞頻道"), 0);
    assert_eq!(count(&mut core, "動畫"), 1);
}

#[test]
fn station_search_ranks_across_chunks_before_paginating() {
    let mut core = catalogue(&["Example"]);
    install(&mut core, "chunk-search", 1, "Example", &[(16, "News")]);
    install(&mut core, "chunk-search", 2, "News", &[(16, "Late")]);
    let db = core.guide.as_mut().unwrap();
    db.0.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<19999)
        INSERT INTO stations SELECT 1,printf('id%05d',i),printf('News %05d',i) FROM n;",
    )
    .unwrap();
    let first = db.stations("news", None, 0).unwrap();
    assert_eq!(first.len(), 101);
    assert_eq!(first[0].feed, 2);
    assert_eq!(first[1].id, "id00001");
    assert_eq!(db.stations("news", None, 100).unwrap()[0].id, first[100].id);
    assert_eq!(db.stations("news", Some(1), 100).unwrap()[0].id, "id00101");
}
