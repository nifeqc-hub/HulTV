use super::*;

fn playlist(id: &str, address: &str) -> String {
    format!(
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"{id}\" group-title=\"News, World\",Example HD\n{address}\n"
    )
}

#[test]
fn matching_requires_shared_namespace_and_no_duplicate_claims() {
    let first = playlist("news", "https://example.invalid/a.m3u8");
    let second = playlist("news", "https://example.invalid/b.m3u8");
    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog.import(1, "A", "fixture", &first, None).unwrap();
    catalog.import(2, "B", "", &second, None).unwrap();
    assert_eq!(catalog.channels().unwrap().len(), 2);

    catalog.import(2, "B", "fixture", &second, None).unwrap();
    let channels = catalog.channels().unwrap();
    assert_eq!(channels.len(), 1);
    assert_eq!(channels[0].group, "News, World");
    assert_eq!(channels[0].lines[0].source_name.as_ref(), "A");
    assert_eq!(channels[0].lines[1].source_name.as_ref(), "B");

    let duplicate = format!("{second}{}", first.split_once('\n').unwrap().1);
    catalog.import(2, "B", "fixture", &duplicate, None).unwrap();
    assert_eq!(catalog.channels().unwrap().len(), 3);

    catalog.import(2, "B", "fixture", &first, None).unwrap();
    assert_eq!(catalog.channels().unwrap()[0].lines.len(), 1);
}

#[test]
fn failed_import_preserves_last_saved_catalog_across_reopen() {
    let path = std::env::temp_dir().join(format!("iptv-test-{}.sqlite", std::process::id()));
    let path = path.to_str().unwrap();
    {
        let mut catalog = Catalog::open(path).unwrap();
        catalog
            .import(
                1,
                "A",
                "fixture",
                &playlist("news", "https://example.invalid/a"),
                None,
            )
            .unwrap();
        assert_eq!(
            catalog.import(1, "Bad", "fixture", "#EXTM3U\n#EXTINF:-1,Missing", None),
            Err("incompletePlaylist")
        );
    }
    {
        let reopened = Catalog::open(path).unwrap();
        assert_eq!(reopened.sources().unwrap()[0].name, "A");
        assert_eq!(reopened.channels().unwrap()[0].name, "Example HD");
    }
    std::fs::remove_file(path).unwrap();
}

fn lines() -> Vec<std::sync::Arc<catalog::Line>> {
    ["A", "B"]
        .into_iter()
        .map(|name| catalog::Line {
            entry_id: 0,
            source_name: name.into(),
            agent_ref: None,
            credential_ref: None,
            source_slot: 1,
            address: format!("https://example.invalid/{name}.m3u8"),
        })
        .map(std::sync::Arc::new)
        .collect()
}

#[test]
fn switches_only_after_release_and_rejects_late_events() {
    let mut playback = Playback::default();
    assert!(matches!(
        playback.select(lines(), 0),
        Some(Command::Start { attempt: 1, .. })
    ));
    assert!(playback.event(1, Event::Tick, 11_999).is_none());
    assert!(matches!(
        playback.event(1, Event::Tick, 12_000),
        Some(Command::Release { attempt: 1, .. })
    ));
    assert!(playback.event(1, Event::Failure, 12_001).is_none());
    assert!(playback.event(1, Event::Output, 12_002).is_none());
    assert!(
        matches!(playback.event(1, Event::Released, 12_003), Some(Command::Start { attempt: 2, source, .. }) if source == "B")
    );
    assert!(playback.event(1, Event::Released, 12_004).is_none());
    assert!(matches!(
        playback.event(2, Event::Output, 12_100),
        Some(Command::Playing { attempt: 2 })
    ));
    assert!(matches!(
        playback.event(2, Event::Failure, 12_101),
        Some(Command::Release { .. })
    ));
    assert!(matches!(
        playback.event(2, Event::Released, 12_102),
        Some(Command::End {
            reason: "exhausted",
            ..
        })
    ));
}

#[test]
fn stall_budget_recovers_from_brief_buffering_and_blocks_unreleased_player() {
    let mut playback = Playback::default();
    playback.select(lines(), 0);
    playback.event(1, Event::Output, 1_000);
    assert!(playback.event(1, Event::Tick, 9_000).is_none());
    playback.event(1, Event::Output, 10_000);
    assert!(playback.event(1, Event::Tick, 19_999).is_none());
    assert!(matches!(
        playback.event(1, Event::Tick, 20_000),
        Some(Command::Release { .. })
    ));
    assert!(matches!(
        playback.event(1, Event::Tick, 23_000),
        Some(Command::End {
            reason: "releaseFailed",
            ..
        })
    ));
    assert!(matches!(
        playback.select(lines(), 24_000),
        Some(Command::End {
            reason: "releaseFailed",
            ..
        })
    ));
    assert!(playback.event(1, Event::Released, 25_000).is_none());
    assert!(matches!(
        playback.select(lines(), 26_000),
        Some(Command::Start { attempt: 2, .. })
    ));
}

#[test]
fn newest_selection_wins_and_stop_cancels_a_pending_switch() {
    let mut playback = Playback::default();
    playback.select(lines(), 0);
    playback.event(1, Event::Failure, 50);
    let mut replacement = lines();
    std::sync::Arc::get_mut(&mut replacement[0])
        .unwrap()
        .source_name = "C".into();
    assert!(playback.select(replacement, 60).is_none());
    assert!(
        matches!(playback.event(1, Event::Released, 70), Some(Command::Start { attempt: 2, source, .. }) if source == "C")
    );
    assert!(matches!(
        playback.stop(80),
        Some(Command::Release { attempt: 2, .. })
    ));
    assert!(matches!(
        playback.event(2, Event::Released, 90),
        Some(Command::End {
            reason: "stopped",
            ..
        })
    ));
    assert!(playback.event(2, Event::Failure, 100).is_none());
}

#[test]
fn replacement_does_not_assign_an_unknown_channels_identity_to_a_different_entry() {
    let mut catalog = Catalog::open(":memory:").unwrap();
    catalog
        .import(1, "A", "", &playlist("", "https://example.invalid/a"), None)
        .unwrap();
    let before = catalog.channels().unwrap()[0].id.clone();
    catalog
        .import(1, "A", "", &playlist("", "https://example.invalid/b"), None)
        .unwrap();
    assert_ne!(catalog.channels().unwrap()[0].id, before);
}

fn commit_m3u(
    core: &mut Core,
    slot: u32,
    revision: u64,
    body: String,
) -> Result<Value, &'static str> {
    core.request(Request::CommitSource {
        update: sources::SourceUpdate {
            slot,
            name: format!("Source {slot}"),
            namespace: "p2".into(),
            kind: sources::SourceKind::M3u,
            credential_ref: format!("ref-{slot}"),
            expected_revision: revision,
            etag: Some("fixture".into()),
            modified: None,
            checked_at: 10,
            body,
            base: None,
            categories: None,
        },
    })
}

#[test]
fn refresh_versions_reject_late_commits_and_preserve_valid_catalog() {
    let mut core = Core::open(":memory:").unwrap();
    commit_m3u(
        &mut core,
        1,
        0,
        playlist("news", "https://example.invalid/a"),
    )
    .unwrap();
    commit_m3u(
        &mut core,
        2,
        0,
        playlist("sports", "https://example.invalid/b"),
    )
    .unwrap();
    let saved = core.snapshot().unwrap()["channels"].clone();
    assert_eq!(
        commit_m3u(&mut core, 1, 1, String::from("#EXTM3U\n#EXTINF:-1,bad")),
        Err("incompletePlaylist")
    );
    core.request(Request::UnchangedSource {
        slot: 1,
        revision: 1,
        checked_at: 11,
    })
    .unwrap();
    assert_eq!(
        commit_m3u(
            &mut core,
            1,
            1,
            playlist("new", "https://example.invalid/a")
        ),
        Err("staleSource")
    );
    assert_eq!(core.snapshot().unwrap()["channels"], saved);
    assert_eq!(core.catalog.subscription(1).unwrap().unwrap().revision, 2);
    assert_eq!(core.catalog.subscription(2).unwrap().unwrap().revision, 1);
}

#[test]
fn xtream_persists_media_number_and_opaque_reference_only() {
    let mut core = Core::open(":memory:").unwrap();
    assert!(
        core.request(Request::ValidateXtream {
            text: r#"{"user_info":{"auth":1,"status":"Disabled"}}"#.into()
        })
        .is_err()
    );
    assert!(
        core.request(Request::ValidateXtream {
            text: r#"{"user_info":{"auth":"1","status":"Active"}}"#.into()
        })
        .is_ok()
    );
    let reply = core
        .request(Request::CommitSource {
            update: sources::SourceUpdate {
                slot: 4,
                name: "Fixture Xtream".into(),
                namespace: "".into(),
                kind: sources::SourceKind::Xtream,
                credential_ref: "opaque-reference".into(),
                expected_revision: 0,
                etag: None,
                modified: None,
                checked_at: 30,
                base: None,
                body: r#"[{"stream_id":21,"name":"Fixture Sports","category_id":"4"},{"stream_id":22,"name":"Private","is_adult":"1"}]"#.into(),
                categories: Some(r#"[{"category_id":"4","category_name":"Sport"}]"#.into()),
            },
        })
        .unwrap();
    assert_eq!(reply["channels"].as_array().unwrap().len(), 1);
    assert_eq!(reply["directory"][0]["providers"][0]["name"], "体育");
    assert!(!reply.to_string().contains("opaque-reference"));
    let start = core
        .request(Request::Select {
            id: core.channels[0].id.clone(),
            now: 0,
        })
        .unwrap();
    assert_eq!(start["command"]["credential_ref"], "opaque-reference");
    assert_eq!(start["command"]["address"], "21");
}

fn pack(id: &str, channel_name: &str) -> String {
    json!({
        "version": 3, "kind": "channel", "id": id, "name": id,
        "channels": [{ "id": id, "name": channel_name, "group": "规则",
                       "match": { "channelIds": ["news"] } }]
    })
    .to_string()
}

fn install(core: &mut Core, text: String) {
    let reply = core.request(Request::PreviewRules { text }).unwrap();
    let token = reply["preview"]["token"].as_u64().unwrap();
    core.request(Request::InstallRules { token }).unwrap();
}

#[test]
fn rules_preview_priority_and_personal_data_share_current_catalog() {
    let mut core = Core::open(":memory:").unwrap();
    commit_m3u(
        &mut core,
        1,
        0,
        playlist("news", "https://example.invalid/a"),
    )
    .unwrap();
    let first = core.channels[0].id.clone();
    core.request(Request::Favorite {
        id: first.clone(),
        enabled: true,
    })
    .unwrap();
    core.request(Request::CreateGroup {
        name: "分组".into(),
    })
    .unwrap();
    core.request(Request::SetMember {
        name: "分组".into(),
        id: first.clone(),
        enabled: true,
    })
    .unwrap();
    core.request(Request::Select { id: first, now: 0 }).unwrap();
    core.request(Request::Media {
        failure_code: None,
        attempt: 1,
        event: MediaEvent::Output,
        now: 10,
    })
    .unwrap();

    let expired = core
        .request(Request::PreviewRules {
            text: pack("expired", "Expired"),
        })
        .unwrap();
    commit_m3u(
        &mut core,
        1,
        1,
        playlist("news", "https://example.invalid/new-address"),
    )
    .unwrap();
    assert_eq!(
        core.request(Request::InstallRules {
            token: expired["preview"]["token"].as_u64().unwrap()
        }),
        Err("stalePreview")
    );

    install(&mut core, pack("one", "First"));
    install(&mut core, pack("two", "Second"));
    assert_eq!(core.channels[0].name, "First");
    core.request(Request::MoveRules {
        id: "two".into(),
        up: true,
    })
    .unwrap();
    assert_eq!(core.channels[0].name, "Second");
    install(&mut core, pack("two", "Second revised"));
    assert_eq!(core.channels[0].name, "Second revised");
    let snapshot = core.snapshot().unwrap();
    assert_eq!(snapshot["packs"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["personal"]["favorites"][0], "rule:two");
    assert_eq!(snapshot["personal"]["groups"][0]["channels"][0], "rule:two");
    assert_eq!(snapshot["personal"]["last_channel"], "rule:two");
    assert_eq!(snapshot["raw_channels"][0]["name"], "Example HD");
    assert_eq!(
        core.request(Request::Search {
            text: "second 规则".into()
        })
        .unwrap()["channel_matches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    core.request(Request::SetRulesEnabled {
        id: "two".into(),
        enabled: false,
    })
    .unwrap();
    assert_eq!(core.channels[0].name, "First");
    core.request(Request::RemoveRules { id: "one".into() })
        .unwrap();
    assert_eq!(core.channels[0].name, "Example HD");
}

#[test]
fn rule_priority_cannot_split_a_shared_channel_and_personal_data_survives_reopen() {
    let path = std::env::temp_dir().join(format!("iptv-personal-{}.sqlite", std::process::id()));
    let path = path.to_str().unwrap();
    {
        let mut core = Core::open(path).unwrap();
        let first = playlist("news", "https://example.invalid/a");
        let second =
            playlist("news", "https://example.invalid/b").replace("Example HD", "Alternate");
        commit_m3u(&mut core, 1, 0, first).unwrap();
        commit_m3u(&mut core, 2, 0, second).unwrap();
        let id = core.channels[0].id.clone();
        core.request(Request::Favorite {
            id: id.clone(),
            enabled: true,
        })
        .unwrap();
        core.request(Request::CreateGroup {
            name: "Original".into(),
        })
        .unwrap();
        core.request(Request::SetMember {
            name: "Original".into(),
            id: id.clone(),
            enabled: true,
        })
        .unwrap();
        core.request(Request::RenameGroup {
            from: "Original".into(),
            to: "Renamed".into(),
        })
        .unwrap();
        core.request(Request::Select { id, now: 0 }).unwrap();
        core.request(Request::Media {
            failure_code: None,
            attempt: 1,
            event: MediaEvent::Output,
            now: 5,
        })
        .unwrap();
        install(
            &mut core,
            json!({
                "version": 3, "kind": "channel", "id": "specific", "name": "Specific",
                "channels": [{ "id": "winner", "name": "Winner", "group": "News", "source": 2,
                               "match": { "names": ["Alternate"] } }]
            })
            .to_string(),
        );
        install(&mut core, pack("generic", "Generic"));
        assert_eq!(core.channels.len(), 1);
        assert_eq!(core.channels[0].name, "Winner");
        assert_eq!(core.channels[0].lines.len(), 2);
    }
    let reopened = Core::open(path).unwrap().snapshot().unwrap();
    assert_eq!(reopened["personal"]["last_channel"], "rule:winner");
    assert_eq!(reopened["personal"]["favorites"][0], "rule:winner");
    assert_eq!(reopened["personal"]["groups"][0]["name"], "Renamed");
    assert_eq!(
        reopened["personal"]["groups"][0]["channels"][0],
        "rule:winner"
    );
    assert_eq!(reopened["raw_channels"].as_array().unwrap().len(), 2);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn library_search_returns_all_matching_channel_ids_in_directory_order() {
    let mut core = Core::open(":memory:").unwrap();
    let mut text = String::from("#EXTM3U\n");
    for i in 0..121 {
        text.push_str(&format!(
            "#EXTINF:-1 tvg-id=\"{i}\",Fixture {i}\nhttps://example.invalid/{i}\n"
        ));
    }
    core.request(Request::Import {
        slot: 1,
        name: "Test".into(),
        namespace: "test".into(),
        text,
        base: None,
    })
    .unwrap();
    let expected: Vec<_> = core.channels.iter().map(|c| c.id.clone()).collect();
    assert_eq!(expected.len(), 121);
    for (schedule, size) in [(true, 100), (false, 10)] {
        let mut actual = Vec::new();
        for offset in (0..expected.len()).step_by(size) {
            let reply = core
                .request(Request::ChannelPage {
                    text: "FIXTURE".into(),
                    offset,
                    schedule,
                })
                .unwrap();
            let page = &reply["channel_page"];
            assert_eq!(page["size"], size);
            assert_eq!(page["offset"], offset);
            assert_eq!(page["total"], expected.len());
            actual.extend(page["ids"].as_array().unwrap().iter().cloned());
        }
        assert_eq!(actual, expected);
    }
    let reply = core
        .request(Request::Search {
            text: "fixture".into(),
        })
        .unwrap();
    assert_eq!(reply["channel_matches"], serde_json::json!(expected));
    let empty = core.request(Request::Search { text: "  ".into() }).unwrap();
    assert_eq!(empty["channel_matches"], serde_json::json!([]));
}

#[test]
fn directory_rules_and_source_choice_keep_channel_identity_and_fallback() {
    let mut core = Core::open(":memory:").unwrap();
    for slot in 1..=2 {
        core.request(Request::Import {
            slot,
            name: "Same name".into(),
            namespace: "fixture".into(),
            base: None,
            text: playlist("news", &format!("https://example.invalid/{slot}")),
        })
        .unwrap();
    }
    let mut pack: Value = serde_json::from_str(&pack("sport", "Cup")).unwrap();
    let target = &mut pack["channels"][0];
    target["region"] = json!("South");
    target["provider"] = json!("League");
    target["nonRegular"] = json!(true);
    install(&mut core, pack.to_string());
    let snapshot = core.request(Request::Snapshot).unwrap();
    let directory = snapshot["directory"].as_array().unwrap();
    assert_eq!(directory.len(), 3);
    assert_eq!(directory[0]["mode"], "STREAM");
    assert_eq!(
        directory[0]["providers"],
        json!([{"name":"League","indices":[0]}])
    );
    for (i, region) in directory[1..].iter().enumerate() {
        assert_eq!(region["slot"], i + 1);
        assert_eq!(region["mode"], "RAW");
        assert_eq!(region["providers"][0]["indices"], json!([i]));
    }
    let ch = &core.channels[0];
    assert_eq!(ch.region.as_deref(), Some("South"));
    assert_eq!(ch.provider, "League");
    assert!(ch.non_regular);
    assert_eq!(core.raw_channels[0].provider, "News, World");
    let id = ch.id.clone();
    let available = core
        .request(Request::ChannelSources { id: id.clone() })
        .unwrap();
    assert_eq!(available["channel_sources"], json!([1, 2]));
    assert!(available["channel_source_details"]["pinned_slot"].is_null());
    let first = core
        .request(Request::SelectSource {
            id: id.clone(),
            source: Some(2),
            now: 0,
        })
        .unwrap();
    assert_eq!(first["command"]["source_slot"], 2);
    assert_eq!(
        core.request(Request::SelectSource {
            id: id.clone(),
            source: Some(3),
            now: 1
        }),
        Err("channelUnavailable")
    );
    let pinned = core.request(Request::ChannelSources { id }).unwrap();
    assert_eq!(pinned["channel_source_details"]["pinned_slot"], 2);
    let failed = core
        .request(Request::Media {
            failure_code: None,
            attempt: 1,
            event: MediaEvent::Failure,
            now: 2,
        })
        .unwrap();
    assert_eq!(failed["command"]["kind"], "release");
    let next = core
        .request(Request::Media {
            failure_code: None,
            attempt: 1,
            event: MediaEvent::Released,
            now: 3,
        })
        .unwrap();
    assert_eq!(next["command"]["source_slot"], 2);
    assert_eq!(next["command"]["engine"], "system");
    core.request(Request::Media {
        failure_code: None,
        attempt: 2,
        event: MediaEvent::Failure,
        now: 4,
    })
    .unwrap();
    let next = core
        .request(Request::Media {
            failure_code: None,
            attempt: 2,
            event: MediaEvent::Released,
            now: 5,
        })
        .unwrap();
    assert_eq!(next["command"]["source_slot"], 1);
}

fn backup_text(core: &mut Core) -> String {
    core.request(Request::CreateBackup {
        created: 777,
        compact: false,
    })
    .unwrap()["backup_document"]
        .as_str()
        .unwrap()
        .into()
}
fn preview_restore(core: &mut Core, doc: &str) -> Value {
    core.request(Request::PreviewBackup {
        missing: vec![],
        document: doc.into(),
    })
    .unwrap()["backup_preview"]
        .clone()
}
fn restore(core: &mut Core, preview: &Value) -> Result<Value, &'static str> {
    core.request(Request::RestoreBackup {
        token: preview["token"].as_u64().unwrap(),
    })
}
#[test]
fn backup_excludes_media_credentials_and_restores_pending_sources_after_restart() {
    let path = std::env::temp_dir().join(format!("iptv-restore-{}.sqlite", std::process::id()));
    let path = path.to_str().unwrap();
    let mut core = Core::open(path).unwrap();
    let media = playlist("news", "https://example.invalid/private?token=SECRET");
    commit_m3u(&mut core, 1, 0, media.clone()).unwrap();
    core.request(Request::Import {
        slot: 2,
        name: "Local snapshot".into(),
        namespace: "".into(),
        text: playlist("local", "https://private.invalid/media"),
        base: None,
    })
    .unwrap();
    install(&mut core, pack("tv", "News"));
    core.request(Request::Favorite {
        id: "rule:tv".into(),
        enabled: true,
    })
    .unwrap();
    core.request(Request::CreateGroup {
        name: "My group".into(),
    })
    .unwrap();
    let doc = backup_text(&mut core);
    for excluded in [
        "https://",
        "SECRET",
        "credential_ref",
        "ref-1",
        "Local snapshot",
        "etag",
        "last_success",
    ] {
        assert!(!doc.contains(excluded));
    }
    core.request(Request::Favorite {
        id: "rule:tv".into(),
        enabled: false,
    })
    .unwrap();
    commit_m3u(&mut core, 1, 1, media.clone()).unwrap();
    commit_m3u(&mut core, 3, 0, media.clone()).unwrap();
    let missing = core
        .request(Request::PreviewBackup {
            document: doc.clone(),
            missing: vec![1],
        })
        .unwrap();
    assert_eq!(missing["backup_preview"]["pending"], 1);
    let p = preview_restore(&mut core, &doc);
    assert_eq!(p["removed"], 1);
    assert_eq!(p["pending"], 0);
    let result = restore(&mut core, &p).unwrap();
    assert_eq!(result["retired_sources"], json!(["ref-3"]));
    assert_eq!(result["personal"]["favorites"], json!(["rule:tv"]));
    assert_eq!(result["sources"].as_array().unwrap().len(), 2);
    assert_eq!(core.catalog.subscription(1).unwrap().unwrap().revision, 2);
    core.catalog
        .0
        .execute(
            "UPDATE subscriptions SET credential_ref='changed' WHERE slot=1",
            [],
        )
        .unwrap();
    let p = preview_restore(&mut core, &doc);
    assert_eq!(p["pending"], 1);
    let changed = restore(&mut core, &p).unwrap();
    assert_eq!(changed["retired_sources"], json!(["changed"]));
    assert_eq!(changed["channels"].as_array().unwrap().len(), 1);
    drop(core);
    let mut core = Core::open(path).unwrap();
    assert_eq!(core.snapshot().unwrap()["sources"][0]["kind"], "m3u");
    assert!(core.catalog.subscription(1).unwrap().is_none());
    let renewed = commit_m3u(&mut core, 1, 0, media).unwrap();
    assert_eq!(renewed["personal"]["favorites"], json!(["rule:tv"]));
    drop(core);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn backup_preview_is_single_use_and_failed_write_rolls_everything_back() {
    let mut core = Core::open(":memory:").unwrap();
    let media = playlist("news", "https://example.invalid/x");
    commit_m3u(&mut core, 1, 0, media.clone()).unwrap();
    core.request(Request::CreateGroup {
        name: "Saved".into(),
    })
    .unwrap();
    let doc = backup_text(&mut core);
    let p = preview_restore(&mut core, &doc);
    core.request(Request::CancelBackup {
        token: p["token"].as_u64().unwrap(),
    })
    .unwrap();
    assert_eq!(restore(&mut core, &p), Err("staleBackup"));
    let p = preview_restore(&mut core, &doc);
    commit_m3u(&mut core, 2, 0, media.clone()).unwrap();
    assert_eq!(restore(&mut core, &p), Err("staleBackup"));
    let before = core.snapshot().unwrap();
    core.catalog.0.execute_batch("CREATE TEMP TRIGGER reject_restore BEFORE INSERT ON personal_groups BEGIN SELECT RAISE(ABORT,'forced failure'); END;").unwrap();
    let p = preview_restore(&mut core, &doc);
    assert_eq!(restore(&mut core, &p), Err("catalogUnavailable"));
    assert_eq!(restore(&mut core, &p), Err("staleBackup"));
    assert_eq!(core.snapshot().unwrap(), before);
    assert!(core.catalog.subscription(2).unwrap().is_some());
    for (document, error) in [
        ("{}".to_string(), "invalidBackup"),
        (
            doc.replace("\"version\":1", "\"version\":2"),
            "backupVersion",
        ),
        ("x".repeat(16 * 1024 * 1024 + 1), "backupLimit"),
    ] {
        assert_eq!(
            core.request(Request::PreviewBackup {
                missing: vec![],
                document
            }),
            Err(error)
        );
    }
    let p = preview_restore(&mut core, &doc);
    core.request(Request::Select {
        id: core.channels[0].id.clone(),
        now: 0,
    })
    .unwrap();
    assert_eq!(restore(&mut core, &p), Err("backupBusy"));
    let mut other = Core::open(":memory:").unwrap();
    other
        .request(Request::Import {
            slot: 1,
            name: "Local".into(),
            namespace: "".into(),
            text: media,
            base: None,
        })
        .unwrap();
    assert_eq!(
        other.request(Request::PreviewBackup {
            missing: vec![],
            document: doc
        }),
        Err("backupConflict")
    );
}

#[test]
fn display_changes_leave_identity_lines_and_favorites_intact() {
    let mut core = Core::open(":memory:").unwrap();
    for slot in 1..=2 {
        core.request(Request::Import {
            slot,
            name: format!("Source {slot}"),
            namespace: "pair".into(),
            text: playlist("news", &format!("https://example.invalid/{slot}")),
            base: None,
        })
        .unwrap();
    }
    let mut rules: Value = serde_json::from_str(&pack("sport", "Cup")).unwrap();
    rules["channels"][0]["localizedNames"] = json!({"zh-Hans":"体育台","de":"Sport"});
    install(&mut core, rules.to_string());
    let id = core.channels[0].id.clone();
    core.request(Request::Favorite {
        id: id.clone(),
        enabled: true,
    })
    .unwrap();
    let raw = core.raw_channels[0].id.clone();
    let display = |lang: Option<&str>, show_adult| Request::ChannelDisplay {
        known_catalog: None,
        language: lang.map(str::to_string),
        show_adult,
    };
    for (tag, expected) in [
        (Some("zh-Hans"), "体育台"),
        (None, "Cup"),
        (Some("fr"), "Cup"),
        (Some("de"), "Sport"),
    ] {
        let data = core.request(display(tag, false)).unwrap();
        assert_eq!(data["channels"][0]["name"], expected);
        assert_eq!(data["channels"][0]["id"], id);
        assert_eq!(data["personal"]["favorites"], json!([id]));
        assert_eq!(data["raw_channels"][0]["name"], "Example HD");
        assert_eq!(
            core.channels[0]
                .lines
                .iter()
                .map(|x| x.source_slot)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(
            core.request(Request::Search {
                text: expected.into()
            })
            .unwrap()["channel_matches"],
            json!([id])
        );
    }
    rules["channels"][0]["adult"] = json!(true);
    install(&mut core, rules.to_string());
    assert!(core.channels.is_empty() && core.raw_channels.is_empty());
    for key in [id.clone(), raw] {
        assert_eq!(
            core.request(Request::Select { id: key, now: 1 })
                .unwrap_err(),
            "channelUnavailable"
        );
    }
    let data = core.request(display(None, true)).unwrap();
    assert_eq!(data["personal"]["favorites"], json!([id]));
    assert_eq!(data["channels"][0]["line_count"], 2);
    rules["channels"][0]["localizedNames"] = json!({"en":" "});
    assert!(rules::parse_bundle(&rules.to_string()).is_err());
}

#[test]
fn restricted_line_hides_all_aliases_and_raw_without_changing_source_identity() {
    let mut core = Core::open(":memory:").unwrap();
    for (slot, flag) in [(1, ""), (2, "adult=\"1\"")] {
        let text = playlist("news", &format!("https://example.invalid/{slot}"))
            .replace("group-title", &format!("{flag} group-title"));
        core.request(Request::Import {
            slot,
            name: "Feed".into(),
            namespace: "shared".into(),
            text,
            base: None,
        })
        .unwrap();
    }
    assert!(core.channels.is_empty() && core.raw_channels.is_empty());
    core.request(Request::ChannelDisplay {
        known_catalog: None,
        language: None,
        show_adult: true,
    })
    .unwrap();
    let raw = core.raw_channels[1].id.clone();
    core.request(Request::Import {
        slot: 2,
        name: "Feed".into(),
        namespace: "shared".into(),
        text: playlist("news", "https://example.invalid/2"),
        base: None,
    })
    .unwrap();
    core.request(Request::ChannelDisplay {
        known_catalog: None,
        language: None,
        show_adult: false,
    })
    .unwrap();
    assert_eq!(core.raw_channels[1].id, raw);
    assert_eq!(core.channels[0].lines.len(), 2);
    for text in [
        "Adults",
        "ＡＤＵＬＴ",
        "成人",
        "アダルト",
        "ｱﾀﾞﾙﾄ",
        "Ádult",
        "XXX",
    ] {
        assert!(display::adult(text), "{text}");
    }
    assert!(!display::adult("News"));
}

#[test]
fn ffi_rejects_null_pointers_safely() {
    extern "C" fn never(_: *mut std::ffi::c_void) -> bool {
        false
    }
    unsafe {
        assert!(iptv_open(std::ptr::null()).is_null());
        iptv_close(std::ptr::null_mut());
        iptv_free_reply(std::ptr::null_mut());

        let reply = iptv_request(std::ptr::null_mut(), std::ptr::null());
        assert!(!reply.is_null());
        let text = CStr::from_ptr(reply).to_str().unwrap().to_owned();
        iptv_free_reply(reply);
        assert!(text.contains("\"invalidRequest\""));

        let reply = iptv_import_guide(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            never,
        );
        assert!(!reply.is_null());
        let text = CStr::from_ptr(reply).to_str().unwrap().to_owned();
        iptv_free_reply(reply);
        assert!(text.contains("\"invalidRequest\""));
    }
}

#[test]
fn disabled_source_retains_credentials_but_withdraws_channels_and_refresh() {
    let mut core = Core::open(":memory:").unwrap();
    let body = playlist("news", "https://example.invalid/live");
    let snapshot = commit_m3u(&mut core, 1, 0, body.clone()).unwrap();
    let source_id = snapshot["sources"][0]["instance"].clone();
    let channel = core.channels[0].id.clone();
    core.select(&channel, 0, None).unwrap();

    let disabled = core
        .request(Request::SetSourceEnabled {
            slot: 1,
            enabled: false,
        })
        .unwrap();
    assert_eq!(disabled["sources"][0]["enabled"], false);
    assert_eq!(disabled["sources"][0]["channel_count"], 1);
    assert_eq!(disabled["channels"], json!([]));
    assert_eq!(disabled["raw_channels"], json!([]));
    assert_eq!(
        core.request(Request::PlaybackBinding { original: false })
            .unwrap()["playback_binding"]["stop"],
        true
    );
    assert_eq!(
        core.request(Request::Subscription { slot: 1 }).unwrap()["subscription"]["credential_ref"],
        "ref-1"
    );
    assert_eq!(
        core.request(Request::RefreshPlan {
            now: 86411,
            busy: false,
            browsing: false
        })
        .unwrap()["refresh_plan"]["sources"],
        json!([])
    );

    let enabled = core
        .request(Request::SetSourceEnabled {
            slot: 1,
            enabled: true,
        })
        .unwrap();
    assert_eq!(enabled["sources"][0]["enabled"], true);
    assert_eq!(enabled["sources"][0]["instance"], source_id);
    assert_eq!(enabled["channels"][0]["id"], channel);

    core.request(Request::SetSourceEnabled {
        slot: 1,
        enabled: false,
    })
    .unwrap();
    core.request(Request::RemoveSource { slot: 1 }).unwrap();
    let recreated = commit_m3u(&mut core, 1, 0, body).unwrap();
    assert_eq!(recreated["sources"][0]["enabled"], true);
    assert_ne!(recreated["sources"][0]["instance"], source_id);
}

#[test]
fn refresh_plan_defers_during_interaction_and_respects_source_age() {
    let mut core = Core::open(":memory:").unwrap();
    commit_m3u(
        &mut core,
        1,
        0,
        playlist("news", "https://example.invalid/a"),
    )
    .unwrap();
    let mut plan = |now, busy, browsing| {
        core.request(Request::RefreshPlan {
            now,
            busy,
            browsing,
        })
        .unwrap()["refresh_plan"]
            .clone()
    };
    for now in [0, 86410] {
        assert_eq!(plan(now, false, false)["sources"], json!([]));
    }
    let due = plan(86411, false, false);
    assert_eq!(due["sources"][0]["slot"], 1);
    assert_eq!(due["check_after"], 900);
    for (busy, browsing) in [(true, false), (false, true)] {
        assert_eq!(
            plan(86411, busy, browsing),
            json!({"sources":[], "check_after":15, "check_rules":false})
        );
    }
}

#[test]
fn builtin_empty_install_has_no_content_feeds_or_exported_rules() {
    let mut core = Core::open(":memory:").unwrap();
    let snapshot = core.request(Request::Snapshot).unwrap();
    for key in ["channels", "raw_channels", "sources", "packs", "directory"] {
        assert_eq!(snapshot[key], json!([]));
    }
    assert_eq!(
        core.request(Request::ProgrammePacks).unwrap()["programme_packs"],
        json!([])
    );
    let library = core
        .request(Request::ProgrammeLibrary {
            text: "".into(),
            offset: 0,
            followed_only: false,
        })
        .unwrap();
    assert_eq!(library["programme_library"]["total"], 0);
    let feeds = core
        .rule_feed(1, String::new(), rule_feeds::Operation::List)
        .unwrap();
    assert_eq!(feeds["rule_feeds"], json!([]));
    let backup = core
        .request(Request::CreateBackup {
            created: 1,
            compact: false,
        })
        .unwrap();
    let data: Value = serde_json::from_str(backup["backup_document"].as_str().unwrap()).unwrap();
    for key in ["channels", "programmes", "subscriptions"] {
        assert_eq!(data[key], json!([]));
    }
    assert!(
        programme_rules::parse(include_str!("../../../Rules/Builtin/programmes.json")).is_err()
    );
    assert!(rules::parse_bundle(&pack("builtin.cctv1", "External")).is_err());
}

#[test]
fn builtin_channel_aliases_preserve_variants_and_user_precedence() {
    let mut core = Core::open(":memory:").unwrap();
    for (slot, alias) in [(1, "CCTV5 HD"), (2, "CCTV-5体育")] {
        core.request(Request::Import {
            slot, name: "Test".into(), namespace: format!("source-{slot}"),
            text: format!("#EXTM3U\n#EXTINF:-1 tvg-id=\"news\",{alias}\nhttps://example.invalid/{slot}/main\n#EXTINF:-1,CCTV-5+\nhttps://example.invalid/{slot}/plus\n"),
            base: None,
        }).unwrap();
    }
    assert_eq!(core.raw_channels.len(), 4);
    assert_eq!(core.channels.len(), 2);
    let main = core
        .channels
        .iter()
        .find(|c| c.name == "CCTV5 HD")
        .unwrap()
        .id
        .clone();
    assert!(main.starts_with("rule:builtin."));
    assert!(!main.contains("cctv"));
    assert!(core.channels.iter().all(|c| c.lines.len() == 2));
    assert!(core.channels.iter().any(|c| c.name == "CCTV-5+"));
    let english = core
        .request(Request::ChannelDisplay {
            known_catalog: None,
            language: Some("en".into()),
            show_adult: false,
        })
        .unwrap();
    assert!(!english.to_string().contains("CCTV-5 Sports"));
    assert_eq!(english["channels"][0]["name"], "CCTV5 HD");
    assert!(builtin::channel_from_folded("cctv-5 4k").is_none());
    assert!(builtin::channel_from_folded("bbc one scotland").is_none());
    assert!(builtin::channel_from_folded("cctv-1 体育解说").is_none());
    core.request(Request::Favorite {
        id: main.clone(),
        enabled: true,
    })
    .unwrap();
    install(&mut core, pack("my-sports", "My channel"));
    let snap = core.request(Request::Snapshot).unwrap();
    assert_eq!(snap["personal"]["favorites"], json!(["rule:my-sports"]));
    let snap = core
        .request(Request::RemoveRules {
            id: "my-sports".into(),
        })
        .unwrap();
    assert_eq!(snap["personal"]["favorites"], json!([main]));
    assert_eq!(snap["raw_channels"][0]["name"], "CCTV5 HD");
}

#[path = "channel_sharing.rs"]
mod channel_sharing;

#[path = "playback_feedback.rs"]
mod playback_feedback;

#[test]
fn history_is_a_first_output_delta_and_cannot_break_playback() {
    let mut core = Core::open(":memory:").unwrap();
    commit_m3u(
        &mut core,
        1,
        0,
        playlist("news", "https://example.invalid/a"),
    )
    .unwrap();
    let id = core.channels[0].id.clone();
    let media = |attempt, event, now| Request::Media {
        failure_code: None,
        attempt,
        event,
        now,
    };
    core.select(&id, 0, None).unwrap();
    assert!(core.select("absent", 1, None).is_err());
    let first = core.request(media(1, Event::Output, 2)).unwrap();
    assert_eq!(first["history"]["last_channel"], id);
    assert!(first.get("personal").is_none());
    core.select(&id, 3, None).unwrap();
    core.request(media(1, Event::Released, 4)).unwrap();
    let repeat = core.request(media(2, Event::Output, 5)).unwrap();
    assert_eq!(repeat["command"]["kind"], "playing");
    assert!(repeat.get("history").is_none());
    core.select(&id, 6, None).unwrap();
    core.request(media(2, Event::Released, 7)).unwrap();
    core.catalog
        .0
        .execute_batch("PRAGMA query_only=ON")
        .unwrap();
    let failed = core.request(media(3, Event::Output, 8)).unwrap();
    assert_eq!(failed["history_failed"], true);
    assert_eq!(failed["command"]["kind"], "playing");
    assert_eq!(
        core.request(media(3, Event::Failure, 9)).unwrap()["command"]["kind"],
        "release"
    );
}

#[test]
fn adult_playback_keeps_the_last_non_adult_channel_and_filters_old_memory() {
    let mut core = Core::open(":memory:").unwrap();
    let text = "#EXTM3U\n#EXTINF:-1 tvg-id=\"news\",News\nhttps://example.invalid/news\n#EXTINF:-1 tvg-id=\"private\" adult=\"1\",Restricted\nhttps://example.invalid/private\n";
    commit_m3u(&mut core, 1, 0, text.into()).unwrap();
    let public = core.channels[0].id.clone();
    core.request(Request::ChannelDisplay {
        known_catalog: None,
        language: None,
        show_adult: true,
    })
    .unwrap();
    let restricted = core.channels.iter().find(|c| c.adult).unwrap();
    let restricted_id = restricted.id.clone();
    let restricted_anchor = restricted.anchors[0].clone();
    let ordinary_anchor = core
        .channels
        .iter()
        .find(|c| c.id == public)
        .unwrap()
        .anchors[0]
        .clone();
    core.catalog.remember_channel(&restricted_anchor).unwrap();
    assert!(core.request(Request::Snapshot).unwrap()["personal"]["last_channel"].is_null());
    core.catalog.remember_channel(&ordinary_anchor).unwrap();

    let runtime = Runtime::new(core);
    runtime
        .request(Request::Select {
            id: restricted_id,
            now: 0,
        })
        .unwrap();
    let frame = runtime
        .request(Request::Media {
            failure_code: None,
            attempt: 1,
            event: Event::Output,
            now: 1,
        })
        .unwrap();
    assert_eq!(frame["command"]["kind"], "playing");
    assert!(frame.get("history").is_none());
    assert_eq!(
        runtime.request(Request::Snapshot).unwrap()["personal"]["last_channel"],
        public
    );
}

#[test]
fn playback_agent_reference_is_bound_to_the_published_route() {
    let mut core = Core::open(":memory:").unwrap();
    let snapshot = commit_m3u(
        &mut core,
        1,
        0,
        playlist("news", "https://example.invalid/1"),
    )
    .unwrap();
    assert!(!snapshot.to_string().contains("ref-1"));
    let id = core.channels[0].id.clone();
    let runtime = Runtime::new(core);
    let first = runtime.request(Request::Select { id, now: 0 }).unwrap();
    assert_eq!(first["command"]["agent_ref"], "ref-1");
    assert!(first["command"]["credential_ref"].is_null());
}

#[test]
fn projection_failure_rolls_back_source_and_rule_changes() {
    let mut core = Core::open(":memory:").unwrap();
    let saved = commit_m3u(
        &mut core,
        1,
        0,
        playlist("news", "https://example.invalid/1"),
    )
    .unwrap();
    let before = core.catalog_version;
    let preview = core
        .request(Request::PreviewRules {
            text: pack("test", "Test"),
        })
        .unwrap();
    core.catalog
        .0
        .execute_batch("ALTER TABLE favorites RENAME TO unavailable_favorites")
        .unwrap();
    assert!(
        commit_m3u(
            &mut core,
            1,
            1,
            playlist("other", "https://example.invalid/2")
        )
        .is_err()
    );
    assert!(
        core.request(Request::InstallRules {
            token: preview["preview"]["token"].as_u64().unwrap()
        })
        .is_err()
    );
    assert!(
        core.request(Request::Import {
            slot: 1,
            name: "Other".into(),
            namespace: "demo".into(),
            text: playlist("next", "https://example.invalid/3"),
            base: None
        })
        .is_err()
    );
    core.catalog
        .0
        .execute_batch("ALTER TABLE unavailable_favorites RENAME TO favorites")
        .unwrap();
    assert_eq!(core.catalog_version, before);
    assert_eq!(core.catalog.subscription(1).unwrap().unwrap().revision, 1);
    assert!(core.catalog.rule_packs().unwrap().is_empty());
    assert_eq!(core.snapshot().unwrap()["channels"], saved["channels"]);
    assert_eq!(
        core.catalog.channels().unwrap()[0].lines[0].address,
        "https://example.invalid/1"
    );
}

#[test]
fn reclassification_keeps_connection_but_hidden_channel_requires_stop() {
    let mut core = Core::open(":memory:").unwrap();
    commit_m3u(
        &mut core,
        1,
        0,
        playlist("news", "https://example.invalid/1"),
    )
    .unwrap();
    let id = core.channels[0].id.clone();
    core.select(&id, 0, None).unwrap();
    core.request(Request::Media {
        attempt: 1,
        event: Event::Output,
        failure_code: None,
        now: 1,
    })
    .unwrap();
    install(&mut core, pack("target", "Moved"));
    let binding = core
        .request(Request::PlaybackBinding { original: false })
        .unwrap();
    assert_eq!(
        binding["playback_binding"],
        json!({"id":"rule:target","stop":false})
    );
    assert!(
        core.playback
            .lock()
            .unwrap()
            .event(1, Event::Output, 2)
            .is_none()
    );
    install(&mut core, pack("target", "Adult XXX"));
    assert_eq!(
        core.request(Request::PlaybackBinding { original: false })
            .unwrap()["playback_binding"]["stop"],
        true
    );
}

#[test]
fn automatic_updates_return_summaries_until_one_final_snapshot() {
    let mut core = Core::open(":memory:").unwrap();
    for slot in 1..=2 {
        commit_m3u(
            &mut core,
            slot,
            0,
            playlist("news", "https://example.invalid/old"),
        )
        .unwrap();
    }
    let runtime = Runtime::new(core);
    for slot in 1..=2 {
        let request = json!({"kind":"refreshSource","update":{
            "slot":slot,"name":format!("Source {slot}"),"namespace":"p2","kind":"m3u",
            "credential_ref":format!("ref-{slot}"),"expected_revision":1,"checked_at":11,
            "body":playlist("news",&format!("https://example.invalid/{slot}"))
        }});
        let summary = runtime
            .request(serde_json::from_value(request).unwrap())
            .unwrap();
        assert_eq!(summary["catalog_changed"], true);
        for key in ["directory", "channels", "raw_channels", "personal", "packs"] {
            assert!(summary.get(key).is_none());
        }
    }
    let snapshot = runtime.request(Request::Snapshot).unwrap();
    assert_eq!(snapshot["catalog_version"], 4);
    assert_eq!(snapshot["channels"][0]["line_count"], 2);
    assert_eq!(snapshot["sources"][0]["last_success"], 11);
}

#[test]
fn remove_source_clears_entries_subscription_and_retires_credential() {
    let mut core = Core::open(":memory:").unwrap();
    commit_m3u(
        &mut core,
        1,
        0,
        playlist("news", "https://example.invalid/1"),
    )
    .unwrap();
    commit_m3u(
        &mut core,
        2,
        0,
        playlist("sport", "https://example.invalid/2"),
    )
    .unwrap();
    assert_eq!(core.channels.len(), 2);
    let reply = core.request(Request::RemoveSource { slot: 1 }).unwrap();
    assert_eq!(reply["retired_sources"], json!(["ref-1"]));
    assert_eq!(reply["cleared_slots"], json!([1]));
    assert_eq!(reply["sources"].as_array().unwrap().len(), 1);
    assert_eq!(reply["sources"][0]["slot"], 2);
    assert_eq!(reply["channels"].as_array().unwrap().len(), 1);
    assert!(core.catalog.subscription(1).unwrap().is_none());
    assert_eq!(
        core.request(Request::RemoveSource { slot: 0 }),
        Err("invalidSource")
    );
}

#[test]
fn snapshot_exposes_universal_default_user_agent_and_sanitizes_input() {
    let mut core = Core::open(":memory:").unwrap();
    let snap = core.request(Request::Snapshot).unwrap();
    assert_eq!(snap["default_user_agent"], sources::DEFAULT_USER_AGENT);
    assert_eq!(sources::sanitize_user_agent(None), None);
    assert_eq!(sources::sanitize_user_agent(Some("   \r\n\t  ")), None);
    assert_eq!(
        sources::sanitize_user_agent(Some("  CustomTV/1.0\r\nX-Inject: 1  ")),
        Some("CustomTV/1.0X-Inject: 1".to_string())
    );
}

mod channel_recognition;
