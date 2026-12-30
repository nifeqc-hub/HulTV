use super::*;

fn station(name: &str) -> u128 {
    builtin::station_group(&normalization::fold(name))
}

#[test]
fn delivery_tags_do_not_override_the_station_edition() {
    for (base, alias) in [
        ("CCTV-1综合", "ＣＣＴＶ１ＭＣＰ"),
        ("CCTV1", "cctv1-MCP"),
        ("CCTV1", "CCTV 1 综合「Relay」"),
        ("CCTV5+", "cctv5p-AV3A"),
        ("Now新闻", "NOW新聞臺「Relay」「WebVTT字幕」"),
        ("翡翠台4K", "翡翠台 4K(字幕)"),
        ("翡翠台4K", "翡翠台「字幕」[2160p]"),
        ("CCTV16 4K", "CCTV-16 [4K] [HD]"),
        ("CCTV健康", "CCTV-Health (1080p) [Not 24/7]"),
        ("卫生健康", "央视卫生健康"),
        ("上视新闻综合", "上海·新闻综合"),
        ("南京新闻综合频道", "江苏·南京新闻综合"),
    ] {
        assert!(builtin::channel(station(base)).is_some(), "{base}");
        assert_eq!(station(base), station(alias), "{base} / {alias}");
    }
    for (left, right) in [
        ("CCTV1", "CCTV1港澳版"),
        ("CCTV4欧洲", "CCTV4美洲"),
        ("CCTV5", "CCTV5+"),
        ("CCTV16", "CCTV16 [4K]"),
        ("翡翠台", "翡翠台 4K「字幕」"),
        ("华丽翡翠台", "华丽翡翠台「新加坡」"),
        ("TVB星河(粤)", "TVB星河(国)"),
        ("Now新闻", "Now财经"),
        ("Now Sports 1", "Now Sports 2"),
    ] {
        for name in [left, right] {
            assert!(builtin::channel(station(name)).is_some(), "{name}");
        }
        assert_ne!(station(left), station(right), "{left} / {right}");
    }
    for unknown in [
        "翡翠台 [8K]",
        "CCTV1 (体育解说)",
        "CCTV1MCP2",
        "CCTV1+1",
        "CCTV1「海外」",
        "健康",
        "CHTV",
    ] {
        assert!(builtin::channel(station(unknown)).is_none(), "{unknown}");
    }
}

#[test]
fn supplemental_rules_have_read_only_coverage_and_yield_to_user_packs() {
    let mut core = Core::open(":memory:").unwrap();
    for (slot, label) in [(1, "CCTV健康"), (2, "CCTV-Health (1080p)")] {
        core.request(Request::Import {
            slot,
            name: format!("source {slot}"),
            namespace: String::new(),
            text: format!("#EXTM3U\n#EXTINF:-1 tvg-id=\"news\",{label}\nhttps://example.invalid/{slot}/health\n#EXTINF:-1,Now新聞台「Relay」\nhttps://example.invalid/{slot}/now\n"),
            base: None,
        }).unwrap();
    }
    let id = builtin::SUPPLEMENTAL_ID;
    assert_eq!(core.raw_channels.len(), 4);
    assert_eq!(core.channels.len(), 2);
    assert!(
        core.channels
            .iter()
            .all(|c| c.lines.len() == 2 && !c.non_regular)
    );
    let report = core.rule_usage(false, 0).unwrap()["rule_usage"].clone();
    assert_eq!(report[""]["channels"], 1);
    assert_eq!(report[id]["groups"], json!([{"name":"生活","channels":1}]));
    let members = core.rule_members(false, 0, id, "生活").unwrap();
    assert_eq!(members["rule_members"][0]["channel"], "CCTV健康");
    assert_eq!(
        core.rule_members(false, 0, "", "生活").unwrap()["rule_members"],
        json!([])
    );
    let original = core
        .channels
        .iter()
        .find(|c| c.group == "生活")
        .unwrap()
        .id
        .clone();
    core.request(Request::Favorite {
        id: original.clone(),
        enabled: true,
    })
    .unwrap();
    install(&mut core, pack("local-health", "Local"));
    let updated = core.rule_usage(false, 0).unwrap()["rule_usage"].clone();
    assert!(updated[id].is_null());
    assert_eq!(updated["local-health"]["channels"], 1);
    assert_eq!(updated[""]["channels"], 1);
    core.set_rules_enabled("local-health".into(), false)
        .unwrap();
    assert_eq!(core.rule_usage(false, 0).unwrap()["rule_usage"], report);
    assert_eq!(
        core.request(Request::Snapshot).unwrap()["personal"]["favorites"],
        json!([original])
    );
}

#[test]
fn compiled_index_returns_first_owner_for_each_normalized_alias() {
    use std::collections::HashMap;
    let mut expected = HashMap::new();
    for (rank, source) in [
        (
            builtin::PRIMARY,
            include_str!("../../../Rules/Builtin/channels.json"),
        ),
        (
            builtin::PRIMARY,
            include_str!("../../../Rules/Builtin/channel-aliases.json"),
        ),
        (
            builtin::SUPPLEMENTAL,
            include_str!("../../../Rules/Builtin/channels-2.json"),
        ),
    ] {
        for row in serde_json::from_str::<Vec<Value>>(source).unwrap() {
            let key = row["key"].as_str().unwrap();
            let group =
                u128::from_be_bytes(fingerprint::digest(b'c', key)[..16].try_into().unwrap());
            for name in std::iter::once(&row["name"]).chain(row["aliases"].as_array().unwrap()) {
                let name = name.as_str().unwrap();
                let label = fingerprint::channel_label(&normalization::fold(name));
                let (winner, identity) = *expected.entry(label).or_insert((rank, group));
                let matched = station(name);
                assert_eq!(matched, identity, "{name}");
                let ((priority, _), _) = builtin::channel(matched).unwrap();
                assert_eq!(priority, winner, "{name}");
            }
        }
    }
}

fn collection_fixture(source: &str, rows: &[(&str, &str)]) -> Core {
    let mut core = Core::open(":memory:").unwrap();
    let mut text = String::from("#EXTM3U\n");
    for (i, (group, name)) in rows.iter().enumerate() {
        text.push_str(&format!("#EXTINF:-1 tvg-id=\"fixture-{i}\" group-title=\"{group}\",{name}\nhttps://example.invalid/{i}\n"));
    }
    core.request(Request::Import {
        slot: 1,
        name: source.to_owned(),
        namespace: String::new(),
        text,
        base: None,
    })
    .unwrap();
    core
}

#[test]
fn named_stations_win_before_platform_and_local_group_fallbacks() {
    let mut core = collection_fixture(
        "Test",
        &[
            ("地方频道", "Now Sports Prime"),
            ("香港", "Now630"),
            ("香港", "Now Sports Premier League 2"),
            ("香港", "Now英超2"),
            ("香港", "Now英超2粤"),
            ("香港", "Now英超2英"),
            ("Music", "NOW 70s UK"),
            ("地方", "Jilin City Channel"),
            ("地方", "吉林都市频道"),
            ("地方频道", "少儿频道"),
            ("地方频道", "少儿频道"),
            ("湖南", "生活频道"),
            ("综合", "少儿频道"),
        ],
    );
    let channels = &core.channels;
    assert_eq!(channels.len(), 10);
    assert_eq!(channels[0].provider, "Now TV");
    assert_eq!(channels[0].lines.len(), 2);
    assert_eq!(channels[1].lines.len(), 2);
    assert_eq!(channels[2].provider, "Now TV");
    assert_ne!(channels[2].id, channels[3].id);
    assert_eq!(channels[4].region.as_deref(), Some("英国"));
    assert_eq!(channels[5].view().region, Some("中国大陆地方台"));
    assert_eq!(channels[5].view().provider, "吉林");
    assert_eq!(channels[5].lines.len(), 2);
    assert_eq!(channels[6].view().region, Some("中国大陆地方台"));
    assert_eq!(channels[6].view().provider, "其他");
    assert_ne!(channels[6].id, channels[7].id);
    assert_eq!(channels[8].view().region, Some("中国大陆地方台"));
    assert_eq!(channels[8].view().provider, "湖南");
    assert_eq!(channels[9].rule_priority, None);
    assert!(channels.iter().all(|c| !c.non_regular));
    assert_eq!(
        core.rule_usage(false, 0).unwrap()["rule_usage"][""]["channels"],
        1
    );
}

#[test]
fn platform_metadata_never_merges_names_across_markets_or_steals_stations() {
    let mut core = collection_fixture(
        "Samsung TV Plus",
        &[
            ("United Kingdom", "Example FAST"),
            ("Canada", "Example FAST"),
            ("Canada", "CCTV1MCP"),
            ("Canada", "卫生健康"),
            ("Movies", "Batman vs Superman"),
        ],
    );
    assert_eq!(core.raw_channels.len(), 5);
    assert_eq!(core.channels.len(), 5);
    let first = &core.channels[0];
    assert_eq!(first.region.as_deref(), Some("Samsung TV Plus"));
    assert_eq!(first.provider, "英国");
    assert_eq!(core.channels[1].provider, "加拿大");
    assert_ne!(first.id, core.channels[1].id);
    assert!(first.non_regular && !first.id.starts_with("rule:"));
    assert_eq!(core.channels[4].group, "Samsung TV Plus");
    assert!(!core.channels[2].non_regular && !core.channels[3].non_regular);
    let snapshot = core.request(Request::Snapshot).unwrap();
    assert_eq!(snapshot["directory"][0]["mode"], "TV");
    assert_eq!(snapshot["directory"][1]["mode"], "STREAM");
    assert_eq!(snapshot["directory"][2]["mode"], "RAW");
    let report = core.rule_usage(false, 0).unwrap();
    assert_eq!(report["rule_usage"][""]["channels"], 1);
    assert_eq!(
        report["rule_usage"][builtin::SUPPLEMENTAL_ID]["channels"],
        4
    );
    let text = pack("user-rule", "Pinned").replace("\"news\"", "\"fixture-0\"");
    install(&mut core, text);
    assert_eq!(core.channels[0].name, "Pinned");
    assert!(!core.channels[0].non_regular);
    let lg = collection_fixture("LG FR", &[("", "192 Example")]);
    assert_eq!(lg.channels[0].region.as_deref(), Some("LG Channels"));
    assert_eq!(lg.channels[0].provider, "法国");
}

#[test]
fn fixtures_keep_each_match_commentary_and_replay_separate() {
    let core = collection_fixture(
        "Test",
        &[
            ("咪咕体育·光影", "20:15甲vs乙英文原声"),
            ("咪咕体育·光影", "20:15甲vs乙智能字幕"),
            ("光影体育·腾讯", "2026-12-19 20:00:00_NBA_公牛vs马刺"),
            ("五大联赛·备用", "赛事回放-12-19 17:00 甲 vs 乙"),
            ("Formula 1", "法拉利：车手"),
            ("体育", "咪視界 𝟜𝕂-𝟙「Relay」"),
            ("体育", "咪咕直播2"),
            ("体育", "腾讯体育3"),
            ("Sports", "ViuTVsix"),
            ("影视", "Batman vs Superman"),
            ("Sports - EU", "Sky Sports Racing UK"),
            ("Sports", "Eurosport 2"),
            ("体育", "20:00A队vsB队"),
            ("体育", "NBA TV"),
        ],
    );
    let rows = &core.channels;
    assert_eq!(rows.len(), 14);
    assert!(
        rows.iter()
            .take(5)
            .all(|c| c.region.as_deref() == Some("体育赛事") && c.non_regular)
    );
    assert_ne!(rows[0].id, rows[1].id);
    assert_eq!(rows[0].name, "20:15甲vs乙英文原声");
    assert_eq!(rows[2].provider, "NBA");
    assert_eq!(rows[2].group, "腾讯");
    assert_eq!(rows[3].provider, "赛事回放");
    assert_eq!(rows[4].provider, "F1 车手视角");
    assert_eq!(rows[5].group, "咪咕");
    assert_eq!(rows[6].group, "咪咕");
    assert_eq!(rows[7].group, "腾讯");
    assert!(rows[8..12].iter().all(|c| !c.non_regular));
    assert!(rows[12].non_regular);
    assert!(!rows[13].non_regular);
}

#[test]
fn numbers_require_explicit_network_context() {
    let core = collection_fixture(
        "Example",
        &[
            ("Now TV", "332"),
            ("香港", "Now新聞台"),
            ("Other", "332"),
            ("Other", "Now TV 332"),
            ("Other", "Now 332台"),
            ("Now TV", "999"),
        ],
    );
    assert_eq!(core.channels.len(), 3);
    assert_eq!(core.channels[0].provider, "Now TV");
    assert_eq!(core.channels[0].lines.len(), 4);
    assert!(core.channels[1..].iter().all(|c| c.rule_priority.is_none()));
}

#[test]
fn navigation_has_one_path_per_channel_and_report_has_one_owner() {
    use std::collections::HashSet;
    let mut core = collection_fixture(
        "Test",
        &[
            ("中国香港", "Now Sports 1"),
            ("香港", "Now 631"),
            ("香港", "TVB Plus"),
            ("香港", "翡翠台4K"),
            ("其他", "CGTN Français"),
            ("其他", "CGTN"),
            ("江苏", "南京科教"),
            ("江苏", "南京教育科技"),
            ("光影体育·咪咕", "英超 甲 vs 乙"),
            ("五大联赛·备用", "英超 丙 vs 丁"),
            ("United Kingdom", "Example UK"),
            ("英国", "Example England"),
            ("歌曲轮播·赠送", "Example music"),
        ],
    );
    let snapshot = core.request(Request::Snapshot).unwrap();
    let mut paths = HashSet::new();
    let mut main = HashSet::new();
    let mut raw = HashSet::new();
    for region in snapshot["directory"].as_array().unwrap() {
        for provider in region["providers"].as_array().unwrap() {
            let path = (
                region["mode"].as_str().unwrap(),
                region["name"].as_str().unwrap(),
                provider["name"].as_str().unwrap(),
            );
            assert!(paths.insert(path));
            let indices = if path.0 == "RAW" { &mut raw } else { &mut main };
            for i in provider["indices"].as_array().unwrap() {
                assert!(indices.insert(i.as_u64().unwrap()));
            }
        }
    }
    assert_eq!(main.len(), 11);
    assert_eq!(raw.len(), 13);
    for path in [
        ("TV", "香港", "TVB"),
        ("TV", "香港", "Now TV"),
        ("TV", "中国大陆", "CGTN"),
        ("TV", "中国大陆地方台", "江苏"),
        ("TV", "英国", "其他频道"),
        ("STREAM", "体育赛事", "英超"),
        ("STREAM", "主题轮播", "音乐"),
    ] {
        assert!(paths.contains(&path), "{path:?}");
    }
    let usage = core.rule_usage(false, 0).unwrap();
    let total: u64 = usage["rule_usage"]
        .as_object()
        .unwrap()
        .values()
        .map(|pack| {
            let n = pack["channels"].as_u64().unwrap();
            assert_eq!(
                pack["groups"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|g| g["channels"].as_u64().unwrap())
                    .sum::<u64>(),
                n
            );
            n
        })
        .sum();
    assert_eq!(total, main.len() as u64);
}

#[test]
fn market_and_thematic_labels_normalize_without_merging_channel_identity() {
    let core = collection_fixture(
        "Test",
        &[
            ("ニュース／報道", "Example Japan News"),
            ("スポーツ", "Example Japan Sports"),
            ("影视记录·微云", "Example Show"),
            ("影视记录·大云", "Example Show"),
            ("法国", "Example International"),
            ("France", "Example International"),
        ],
    );
    assert_eq!(core.channels.len(), 6);
    assert_eq!(core.channels[0].provider, "新闻");
    assert_eq!(core.channels[1].provider, "体育");
    assert_eq!(core.channels[2].provider, core.channels[3].provider);
    assert_eq!(core.channels[4].region, core.channels[5].region);
    assert!(
        core.channels
            .iter()
            .all(|r| r.lines.len() == 1 && r.rule_priority == Some(builtin::SUPPLEMENTAL))
    );
}

fn directory_names(snapshot: &Value, region: &str) -> Vec<String> {
    snapshot["directory"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == region)
        .unwrap()["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn fixed_stations_keep_the_same_navigation_when_the_feed_reverses() {
    use std::collections::HashSet;
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for source in [
        include_str!("../../../Rules/Builtin/channels.json"),
        include_str!("../../../Rules/Builtin/channel-aliases.json"),
        include_str!("../../../Rules/Builtin/channels-2.json"),
    ] {
        for row in serde_json::from_str::<Vec<Value>>(source).unwrap() {
            if seen.insert(row["key"].as_str().unwrap().to_owned()) {
                names.push(row["name"].as_str().unwrap().to_owned());
            }
        }
    }
    // Compare the actual indexed paths and station IDs, independent of input offsets.
    let paths = |labels: &[String]| {
        let rows: Vec<_> = labels.iter().map(|n| ("input", n.as_str())).collect();
        let mut core = collection_fixture("All", &rows);
        let snapshot = core.request(Request::Snapshot).unwrap();
        let mut result = Vec::new();
        let mut ids = HashSet::new();
        for r in snapshot["directory"].as_array().unwrap() {
            if r["mode"] == "RAW" {
                let raw = r["providers"][0]["indices"].as_array().unwrap();
                assert_eq!(raw.len(), labels.len());
                for (i, index) in raw.iter().enumerate() {
                    assert_eq!(index, i);
                    assert_eq!(snapshot["raw_channels"][i]["name"], labels[i]);
                }
                continue;
            }
            assert_eq!(r["mode"], "TV");
            let mut groups = HashSet::new();
            for p in r["providers"].as_array().unwrap() {
                let region = r["name"].as_str().unwrap();
                let group = p["name"].as_str().unwrap();
                assert!(groups.insert(group));
                let indices = p["indices"].as_array().unwrap();
                assert!(!indices.is_empty());
                for i in indices {
                    let channel = &core.channels[i.as_u64().unwrap() as usize];
                    assert!(ids.insert(channel.id.clone()));
                    result.push((region.to_owned(), group.to_owned(), channel.id.clone()));
                }
            }
        }
        assert_eq!(ids.len(), core.channels.len());
        result
    };
    let forward = paths(&names);
    names.reverse();
    let reverse = paths(&names);
    assert_eq!(forward.len(), reverse.len());
    for (a, b) in forward.iter().zip(&reverse) {
        assert_eq!(a, b);
    }
}

#[test]
fn major_groups_and_station_numbers_precede_specialties_and_fallbacks() {
    let mut core = collection_fixture(
        "Test",
        &[
            ("香港", "Example unknown"),
            ("地方", "Example local"),
            ("feed", "CGTN"),
            ("feed", "财富天下"),
            ("feed", "CHC家庭影院"),
            ("feed", "欢笑剧场"),
            ("feed", "南京新闻综合"),
            ("feed", "第一财经"),
            ("feed", "上海新闻综合"),
            ("feed", "东方卫视"),
            ("feed", "CCTV10"),
            ("feed", "CCTV5+"),
            ("feed", "CCTV5"),
            ("feed", "CCTV1MCP"),
            ("feed", "ViuTV"),
            ("feed", "Now Sports 7"),
            ("feed", "Now Sports 1"),
            ("feed", "Now新聞"),
            ("feed", "明珠台"),
            ("feed", "翡翠台4K"),
            ("feed", "翡翠台"),
            ("feed", "NHK BS"),
            ("feed", "NHK综合"),
            ("feed", "NHK教育"),
            ("feed", "Unclassified"),
            ("歌曲轮播", "Example music"),
            ("体育", "腾讯体育2"),
            ("体育", "咪咕直播1"),
            ("赛事回放", "A vs B"),
            ("比赛直播", "A vs C"),
            ("比赛直播", "NBA A vs D"),
            ("比赛直播", "英超 A vs E"),
        ],
    );
    let snapshot = core.request(Request::Snapshot).unwrap();
    let directory = snapshot["directory"].as_array().unwrap();
    assert_eq!(
        directory
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "中国大陆",
            "中国大陆地方台",
            "香港",
            "日本",
            "",
            "体育赛事",
            "咪咕",
            "腾讯",
            "主题轮播",
            "Test"
        ]
    );
    assert_eq!(
        directory_names(&snapshot, "中国大陆"),
        ["央视", "省级频道", "分类·影视", "分类·财经", "CGTN",]
    );
    assert_eq!(
        directory[0]["providers"][0]["indices"],
        json!([13, 12, 11, 10])
    );
    assert_eq!(
        directory_names(&snapshot, "中国大陆地方台"),
        ["上海", "江苏", "其他"]
    );
    assert_eq!(directory[1]["providers"][0]["indices"], json!([8, 7]));
    assert_eq!(core.channels[7].region.as_deref(), Some("中国大陆"));
    assert_eq!(
        directory[0]["providers"][2]["indices"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        directory_names(&snapshot, "香港"),
        ["TVB", "Now TV", "ViuTV", "其他频道"]
    );
    assert_eq!(directory[2]["providers"][0]["indices"], json!([20, 19, 18]));
    assert_eq!(directory[2]["providers"][1]["indices"], json!([17, 16, 15]));
    assert_eq!(directory_names(&snapshot, "日本"), ["NHK"]);
    assert_eq!(directory[3]["providers"][0]["indices"], json!([22, 23, 21]));
    assert_eq!(
        directory_names(&snapshot, "体育赛事"),
        ["英超", "NBA", "比赛直播", "赛事回放"]
    );
    assert_eq!(core.channels[7].group, "上海地方台");
    assert_eq!(core.channels[0].name, "Example unknown");
}

#[test]
fn explicit_provider_and_restricted_regions_survive_navigation_order() {
    let mut core = collection_fixture("Test", &[("a", "CCTV5"), ("b", "翡翠台"), ("c", "CCTV1")]);
    let mut custom: Value = serde_json::from_str(&pack("custom", "Local")).unwrap();
    custom["channels"][0]["match"]["channelIds"] = json!(["fixture-0"]);
    let target = &mut custom["channels"][0];
    target["region"] = json!("中国大陆");
    target["provider"] = json!("卫视");
    target["group"] = json!("影视");
    install(&mut core, custom.to_string());
    let snapshot = core.request(Request::Snapshot).unwrap();
    assert_eq!(directory_names(&snapshot, "中国大陆"), ["央视", "卫视"]);
    let display = display::Display {
        language: None,
        show_adult: true,
    };
    let restricted = [core.channels[0].id.clone(), core.channels[2].id.clone()]
        .into_iter()
        .collect();
    let mut channels = core.channels.to_vec();
    display.filter(&mut channels, &mut Vec::new(), &restricted);
    let snapshot = json!({"directory":directory::project(&channels,&[])});
    assert_eq!(snapshot["directory"][0]["name"], "香港");
    assert_eq!(snapshot["directory"][1]["name"], "中国大陆");
}

#[test]
fn local_stations_have_one_top_level_entry_and_no_empty_parent() {
    let mut core = collection_fixture(
        "Test",
        &[("地方", "上海新闻综合"), ("地方", "南京新闻综合")],
    );
    let snapshot = core.request(Request::Snapshot).unwrap();
    assert_eq!(snapshot["directory"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["directory"][0]["name"], "中国大陆地方台");
    assert_eq!(
        directory_names(&snapshot, "中国大陆地方台"),
        ["上海", "江苏"]
    );
    assert_eq!(snapshot["directory"][1]["mode"], "RAW");
    assert_eq!(directory_names(&snapshot, "Test"), ["地方"]);

    // A user-defined provider that looks like a local group keeps its own path.
    let mut custom: Value = serde_json::from_str(&pack("custom-local", "Local")).unwrap();
    custom["channels"][0]["match"]["channelIds"] = json!(["fixture-0"]);
    let target = &mut custom["channels"][0];
    target["region"] = json!("中国大陆");
    target["provider"] = json!("上海地方台");
    install(&mut core, custom.to_string());
    let snapshot = core.request(Request::Snapshot).unwrap();
    assert_eq!(directory_names(&snapshot, "中国大陆"), ["上海地方台"]);
    assert_eq!(directory_names(&snapshot, "中国大陆地方台"), ["江苏"]);
}

#[test]
fn navigation_removes_empty_groups_regions_and_modes_until_channels_return() {
    let mut core = Core::open(":memory:").unwrap();
    let import = |core: &mut Core, slot: u32, rows: &[(&str, &str)]| {
        let mut text = String::from("#EXTM3U\n");
        for (index, (group, name)) in rows.iter().enumerate() {
            text.push_str(&format!(
                "#EXTINF:-1 group-title=\"{group}\",{name}\nhttps://example.invalid/{slot}/{index}\n"
            ));
        }
        core.request(Request::Import {
            slot,
            name: format!("source {slot}"),
            namespace: String::new(),
            text,
            base: None,
        })
        .unwrap();
    };
    let check = |core: &mut Core, expected: &[(&str, &str)]| {
        let snapshot = core.request(Request::Snapshot).unwrap();
        let mut paths = Vec::new();
        for region in snapshot["directory"].as_array().unwrap() {
            let groups = region["providers"].as_array().unwrap();
            assert!(!groups.is_empty());
            for group in groups {
                assert!(!group["indices"].as_array().unwrap().is_empty());
                if region["mode"] != "RAW" {
                    paths.push((
                        region["name"].as_str().unwrap(),
                        group["name"].as_str().unwrap(),
                    ));
                }
            }
        }
        assert_eq!(paths, expected);
        let usage = core.rule_usage(false, 0).unwrap();
        for report in usage["rule_usage"].as_object().unwrap().values() {
            assert!(report["channels"].as_u64().unwrap() > 0);
            for group in report["groups"].as_array().unwrap() {
                assert!(group["channels"].as_u64().unwrap() > 0);
            }
        }
    };

    let cctv = ("中国大陆", "央视");
    let shanghai = ("中国大陆地方台", "上海");
    let jiangsu = ("中国大陆地方台", "江苏");
    let event = ("体育赛事", "英超");
    let platform = ("咪咕", "直播");
    import(&mut core, 1, &[("a", "CCTV1"), ("a", "第一财经")]);
    import(
        &mut core,
        2,
        &[
            ("b", "第一财经"),
            ("b", "南京新闻综合"),
            ("比赛直播", "英超 A vs B"),
            ("体育", "咪咕直播1"),
        ],
    );
    check(&mut core, &[cctv, shanghai, jiangsu, event, platform]);
    core.request(Request::SetSourceEnabled {
        slot: 2,
        enabled: false,
    })
    .unwrap();
    check(&mut core, &[cctv, shanghai]);
    core.request(Request::SetSourceEnabled {
        slot: 2,
        enabled: true,
    })
    .unwrap();
    check(&mut core, &[cctv, shanghai, jiangsu, event, platform]);
    import(&mut core, 2, &[("b", "南京新闻综合")]);
    check(&mut core, &[cctv, shanghai, jiangsu]);
    import(&mut core, 1, &[("a", "CCTV1")]);
    check(&mut core, &[cctv, jiangsu]);
    core.request(Request::RemoveSource { slot: 2 }).unwrap();
    check(&mut core, &[cctv]);
    let usage = core.rule_usage(false, 0).unwrap();
    assert!(usage["rule_usage"][builtin::SUPPLEMENTAL_ID].is_null());
    let empty = core
        .request(Request::SetSourceEnabled {
            slot: 1,
            enabled: false,
        })
        .unwrap();
    assert_eq!(empty["directory"], json!([]));
    assert_eq!(core.rule_usage(false, 0).unwrap()["rule_usage"], json!({}));
    core.request(Request::SetSourceEnabled {
        slot: 1,
        enabled: true,
    })
    .unwrap();
    check(&mut core, &[cctv]);
}

#[test]
fn channel_controls_builtin_rules_can_be_disabled_independently() {
    let mut core = collection_fixture("Test", &[("综合", "CCTV1"), ("地方", "吉林都市频道")]);
    assert!(
        core.channels
            .iter()
            .any(|channel| channel.rule_priority == Some(builtin::PRIMARY))
    );
    assert!(
        core.channels
            .iter()
            .any(|channel| channel.rule_priority == Some(builtin::SUPPLEMENTAL))
    );
    let disabled = core
        .request(Request::SetRulesEnabled {
            id: String::new(),
            enabled: false,
        })
        .unwrap();
    assert_eq!(disabled["builtin_channel_rules"]["ordinary"], false);
    assert_eq!(disabled["builtin_channel_rules"]["supplemental"], true);
    assert!(
        core.channels
            .iter()
            .all(|channel| channel.rule_priority != Some(builtin::PRIMARY))
    );
    assert!(
        core.channels
            .iter()
            .any(|channel| channel.rule_priority == Some(builtin::SUPPLEMENTAL))
    );
    let disabled = core
        .request(Request::SetRulesEnabled {
            id: builtin::SUPPLEMENTAL_ID.to_owned(),
            enabled: false,
        })
        .unwrap();
    assert_eq!(disabled["has_classified_channels"], false);
    let restored = core
        .request(Request::SetRulesEnabled {
            id: String::new(),
            enabled: true,
        })
        .unwrap();
    assert_eq!(restored["has_classified_channels"], true);
    assert_eq!(restored["builtin_channel_rules"]["supplemental"], false);
}

#[test]
fn channel_controls_batch_preserves_partial_favourites_and_rejects_stale_ids() {
    let mut core = collection_fixture(
        "Test",
        &[
            ("Test folder 1", "Fixture A"),
            ("Test folder 1", "Fixture B"),
            ("Test folder 2", "Fixture C"),
        ],
    );
    let ids: Vec<_> = core
        .channels
        .iter()
        .map(|channel| channel.id.clone())
        .collect();
    assert_eq!(ids.len(), 3);
    let selected = core
        .request(Request::FavoriteBatch {
            ids: ids.clone(),
            enabled: true,
        })
        .unwrap();
    assert_eq!(
        selected["personal"]["favorites"].as_array().unwrap().len(),
        3
    );
    let removed = core
        .request(Request::FavoriteBatch {
            ids: ids[..2].to_vec(),
            enabled: false,
        })
        .unwrap();
    assert_eq!(removed["personal"]["favorites"], json!([ids[2]]));
    assert!(
        core.request(Request::FavoriteBatch {
            ids: vec![ids[2].clone(), "removed-id".into()],
            enabled: false
        })
        .is_err()
    );
    assert_eq!(
        core.personal().unwrap()["personal"]["favorites"],
        json!([ids[2]])
    );
}

#[test]
fn channel_controls_playback_binding_preserves_the_exact_original_entry() {
    let mut core = collection_fixture("Test", &[("Source A", "CCTV1"), ("Source B", "CCTV-1综合")]);
    assert_eq!(core.channels.len(), 1);
    assert_eq!(core.raw_channels.len(), 2);
    let original = core.raw_channels[1].id.clone();
    let regular = core.channels[0].id.clone();
    core.select(&original, 0, None).unwrap();
    let binding = core
        .request(Request::PlaybackBinding { original: true })
        .unwrap();
    assert_eq!(binding["playback_binding"]["id"], original);

    core.select(&regular, 1, None).unwrap();
    let binding = core
        .request(Request::PlaybackBinding { original: false })
        .unwrap();
    assert_eq!(binding["playback_binding"]["id"], regular);
}

#[test]
fn line_and_node_delivery_tags_merge_with_canonical_station() {
    for (base, tagged) in [
        ("CCTV-1", "CCTV-1 · 线路 2"),
        ("CCTV-1", "CCTV-1 ・ 线路 2"),
        ("CCTV-1", "CCTV-1 ‧ 线路 2"),
        ("CCTV-1", "CCTV-1 · 线路 2 (1080p)"),
        ("CCTV-3 综艺", "CCTV-3 综艺 · 线路 2"),
        ("CCTV-5+ 体育赛事", "CCTV-5+ 体育赛事 · 线路 2"),
        ("厦门卫视", "厦门卫视 · 线路 2"),
        ("NHK WORLD-JAPAN", "NHK WORLD-JAPAN · 线路 2"),
        ("NHK WORLD-JAPAN", "NHK WORLD-JAPAN · 线路 3"),
        ("BBC One", "BBC One · 线路 2"),
        ("港台电视31", "港台电视 31 [中国香港节点]"),
        ("HOY TV", "HOY 77 [中国香港节点]"),
        ("镜新闻", "镜新闻 [中国台湾节点]"),
        ("BBC 苏格兰", "BBC 苏格兰 [英国节点]"),
    ] {
        assert!(builtin::channel(station(base)).is_some(), "{base}");
        assert_eq!(station(base), station(tagged), "{base} / {tagged}");
    }
}

#[test]
fn external_rule_pack_merges_line_suffix_variants_without_splitting_cctv1() {
    let mut core = Core::open(":memory:").unwrap();
    let pack = json!({
        "version": 3,
        "kind": "channel",
        "id": "hultv.channels",
        "name": "HulTV 频道规则",
        "channels": [
            {
                "id": "hultv.cctv1",
                "name": "CCTV-1 综合",
                "group": "综合",
                "region": "中国大陆",
                "provider": "央视",
                "position": 10,
                "match": {
                    "names": ["CCTV-1", "CCTV1"]
                }
            },
            {
                "id": "hultv.cctv5plus",
                "name": "CCTV-5+ 体育赛事",
                "group": "体育",
                "region": "中国大陆",
                "provider": "央视",
                "position": 20
            }
        ]
    })
    .to_string();
    let preview = core.request(Request::PreviewRules { text: pack }).unwrap();
    let token = preview["preview"]["token"].as_u64().unwrap();
    core.request(Request::InstallRules { token }).unwrap();
    let m3u = "#EXTM3U\n\
#EXTINF:-1 tvg-id=\"CCTV1.cn\" group-title=\"央视\",CCTV-1\n\
https://example.invalid/cctv1-a.m3u8\n\
#EXTINF:-1 tvg-id=\"CCTV1.cn\" group-title=\"央视\",CCTV-1 · 线路 2\n\
https://example.invalid/cctv1-b.m3u8\n\
#EXTINF:-1 tvg-id=\"CCTV1.cn\" group-title=\"央视\",CCTV-1 ・ 线路 3\n\
https://example.invalid/cctv1-c.m3u8\n\
#EXTINF:-1 tvg-id=\"CCTV1.cn\" group-title=\"央视\",cctv1-MCP\n\
https://example.invalid/cctv1-d.m3u8\n\
#EXTINF:-1 tvg-id=\"CCTV5Plus.cn\" group-title=\"央视\",CCTV-5+ 体育赛事 · 线路 2\n\
https://example.invalid/cctv5p.m3u8\n";
    core.request(Request::Import {
        slot: 1,
        name: "国内自制".into(),
        namespace: String::new(),
        text: m3u.into(),
        base: None,
    })
    .unwrap();

    // Even with both the external rule pack and built-in rules active, all CCTV-1
    // line variants merge into one rule:hultv.cctv1 channel with 4 lines.
    assert_eq!(core.channels.len(), 2);
    let cctv1 = core
        .channels
        .iter()
        .find(|c| c.id == "rule:hultv.cctv1")
        .unwrap();
    assert_eq!(cctv1.provider, "央视");
    assert_eq!(cctv1.directory_position, 10);
    assert_eq!(cctv1.lines.len(), 4);
    let cctv5p = core
        .channels
        .iter()
        .find(|c| c.id == "rule:hultv.cctv5plus")
        .unwrap();
    assert_eq!(cctv5p.provider, "央视");
    assert_eq!(cctv5p.directory_position, 20);
    assert_eq!(cctv5p.lines.len(), 1);

    // Turning off built-in primary rules still keeps every line variant merged under 央视
    // instead of leaking "CCTV-1 · 线路 2" into 其他频道.
    core.request(Request::SetRulesEnabled {
        id: String::new(),
        enabled: false,
    })
    .unwrap();
    assert_eq!(core.channels.len(), 2);
    let cctv1 = core
        .channels
        .iter()
        .find(|c| c.id == "rule:hultv.cctv1")
        .unwrap();
    assert_eq!(cctv1.provider, "央视");
    assert_eq!(cctv1.lines.len(), 4);

    // Pinpoint validation diagnostics identify the exact offending channel and reason.
    let err = rules::validate_bundle(
        &json!({
            "version": 3, "kind": "channel", "id": "bad", "name": "Bad",
            "channels": [{"id": "builtin.bad", "name": "X", "group": "G"}]
        })
        .to_string(),
    )
    .err()
    .unwrap();
    assert!(
        err.contains("channels[0]") && err.contains("builtin.bad"),
        "{err}"
    );
}

#[test]
fn unclaimed_same_region_channels_merge_by_normalized_name() {
    let mut core = Core::open(":memory:").unwrap();
    let m3u = concat!(
        "#EXTM3U\n",
        "#EXTINF:-1 group-title=\"Italy\",Canale 5 \u{00b7} \u{7ebf}\u{8def} 2\n",
        "https://cdn-b.example/canale5-b.m3u8\n",
        "#EXTINF:-1 group-title=\"Italy\",Canale 5\n",
        "https://cdn-a.example/canale5-a.m3u8\n",
        "#EXTINF:-1 group-title=\"Italy\",Italia 1\n",
        "https://cdn-a.example/italia1-a.m3u8\n",
        "#EXTINF:-1 group-title=\"Italy\",Italia 1 \u{00b7} \u{7ebf}\u{8def} 2\n",
        "https://cdn-b.example/italia1-b.m3u8\n",
        "#EXTINF:-1 group-title=\"Italy\",LA7\n",
        "https://cdn-a.example/la7-a.m3u8\n",
        "#EXTINF:-1 group-title=\"Italy\",LA7 4K\n",
        "https://cdn-a.example/la7-4k.m3u8\n",
    );
    core.request(Request::Import {
        slot: 1,
        name: "Europe".into(),
        namespace: String::new(),
        text: m3u.into(),
        base: None,
    })
    .unwrap();

    let canale5: Vec<_> = core
        .channels
        .iter()
        .filter(|c| c.name.starts_with("Canale 5"))
        .collect();
    assert_eq!(canale5.len(), 1);
    assert_eq!(canale5[0].name, "Canale 5");
    assert_eq!(canale5[0].lines.len(), 2);

    let italia1: Vec<_> = core
        .channels
        .iter()
        .filter(|c| c.name.starts_with("Italia 1"))
        .collect();
    assert_eq!(italia1.len(), 1);
    assert_eq!(italia1[0].name, "Italia 1");
    assert_eq!(italia1[0].lines.len(), 2);

    // 4K stays separate from regular HD/SD channel.
    let la7: Vec<_> = core
        .channels
        .iter()
        .filter(|c| c.name.starts_with("LA7"))
        .collect();
    assert_eq!(la7.len(), 2);
}
