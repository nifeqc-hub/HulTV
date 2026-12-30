use super::*;
use std::sync::Arc;

fn load(core: &mut Core, slot: u32, path: &str) -> Value {
    core.request(Request::Import {
        slot,
        name: format!("Source {slot}"),
        namespace: "shared".into(),
        text: playlist("news", &format!("https://example.invalid/{path}")),
        base: None,
    })
    .unwrap()
}

#[test]
fn merged_and_raw_share_routes_while_playback_outlives_catalogue() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "a");
    let snapshot = load(&mut core, 2, "b");
    assert!(!snapshot.to_string().contains("example.invalid"));
    let channel = &core.channels[0];
    assert_eq!(channel.lines.len(), 2);
    for (i, row) in core.raw_channels.iter().enumerate() {
        assert!(Arc::ptr_eq(&row.origin, &channel.programme_origins[i]));
        assert!(Arc::ptr_eq(&row.origin.line, &channel.lines[i]));
    }
    let old_origin = Arc::downgrade(&core.raw_channels[1].origin);
    let backup = Arc::downgrade(&channel.lines[1]);
    let id = channel.id.clone();
    assert!(matches!(
        core.select(&id, 0, None).unwrap(),
        Some(Command::Start { source_slot: 1, .. })
    ));
    load(&mut core, 2, "new");
    assert!(old_origin.upgrade().is_none());
    assert!(backup.upgrade().is_none());
    assert!(matches!(
        core.playback.lock().unwrap().event(1, Event::Failure, 1),
        Some(Command::Release { attempt: 1, .. })
    ));
    let fallback = media(&mut core, 1, Event::Released, 2);
    assert_eq!(fallback["engine"], "system");
    assert_eq!(fallback["source_slot"], 1);
    assert_eq!(
        fail(&mut core, 2, 3)["address"],
        "https://example.invalid/new"
    );
    core.playback.lock().unwrap().stop(5);
    core.playback.lock().unwrap().event(3, Event::Released, 6);
    assert!(backup.upgrade().is_none());
    assert!(
        matches!(core.select(&id,5,Some(2)).unwrap(),Some(Command::Start{address,..}) if address.ends_with("/new"))
    );
}

#[test]
fn merged_dedup_does_not_steal_raw_route_or_personal_identity() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "same");
    let snapshot = load(&mut core, 2, "same");
    let id = core.raw_channels[1].id.clone();
    let canonical = core.channels[0].id.clone();
    assert_eq!(snapshot["channels"][0]["line_count"], 1);
    assert_eq!(
        snapshot["raw_channels"][1],
        json!({
            "id":id,"name":"Example HD","canonical_id":canonical,"line_count":1,"adult":false
        })
    );
    assert_eq!(
        core.request(Request::ChannelSources { id: id.clone() })
            .unwrap()["channel_sources"],
        json!([2])
    );
    assert_eq!(
        core.request(Request::Favorite {
            id: id.clone(),
            enabled: true
        })
        .unwrap()["personal"]["favorites"],
        json!([canonical])
    );
    core.request(Request::CreateGroup {
        name: "Test".into(),
    })
    .unwrap();
    let reply = core
        .request(Request::SetMember {
            name: "Test".into(),
            id: id.clone(),
            enabled: true,
        })
        .unwrap();
    assert_eq!(
        reply["personal"]["groups"][0]["channels"],
        json!([canonical])
    );
    assert_eq!(
        core.select(&id, 0, Some(1)).unwrap_err(),
        "channelUnavailable"
    );
    assert!(matches!(
        core.select(&id, 0, None).unwrap(),
        Some(Command::Start { source_slot: 2, .. })
    ));
    core.playback.lock().unwrap().event(1, Event::Failure, 1);
    assert!(matches!(
        core.playback.lock().unwrap().event(1, Event::Released, 2),
        Some(Command::End {
            reason: "exhausted",
            ..
        })
    ));
}

#[test]
fn display_updates_require_the_exact_catalog_and_visibility() {
    let mut core = Core::open(":memory:").unwrap();
    let mut snapshot = Value::Null;
    for slot in 1..=2 {
        let mut text = String::from("#EXTM3U\n");
        for i in 0..1000 {
            text.push_str(&format!("#EXTINF:-1 tvg-id=\"n{i}\" group-title=\"News\",Fixture {i}\nhttps://example.invalid/{slot}/{i}\n"));
        }
        snapshot = core
            .request(Request::Import {
                slot,
                name: format!("Source {slot}"),
                namespace: "shared".into(),
                text,
                base: None,
            })
            .unwrap();
    }
    assert_eq!(snapshot["channels"].as_array().unwrap().len(), 1000);
    assert_eq!(snapshot["raw_channels"].as_array().unwrap().len(), 2000);
    let version = core.catalog_version;
    let display = |v, show_adult| Request::ChannelDisplay {
        known_catalog: Some(v),
        language: Some("en".into()),
        show_adult,
    };
    let patch = core.request(display(version, false)).unwrap();
    assert_eq!(
        patch,
        json!({"catalog_version":version+1,"channel_names":{}})
    );
    let full = serde_json::to_vec(&snapshot).unwrap().len();
    let delta = serde_json::to_vec(&patch).unwrap().len();
    eprintln!("D5 1000 merged, 2000 raw: {full} bytes, language delta {delta} bytes");
    assert!(delta * 1000 < full);
    assert_eq!(
        core.request(display(version, false)).unwrap()["directory"],
        snapshot["directory"]
    );
    let visible = core.request(display(version + 1, true)).unwrap();
    assert!(visible["channels"].is_array() && visible.get("channel_names").is_none());
}

#[test]
fn startup_only_resolves_history_in_the_visible_projection() {
    let mut core = Core::open(":memory:").unwrap();
    let startup = |show_adult| Request::Startup {
        language: Some("en".into()),
        show_adult,
    };
    assert!(core.request(startup(false)).unwrap()["resume_channel"].is_null());
    load(&mut core, 1, "a");
    let anchor = core.channels[0].anchors[0].clone();
    core.catalog.remember_channel(&anchor).unwrap();
    for visible in [false, true, false] {
        let compact = core.request(startup(visible)).unwrap();
        let full = core.snapshot().unwrap();
        assert_eq!(compact["resume_channel"], full["channels"][0]);
        assert_eq!(
            compact["resume_channel"]["id"],
            full["personal"]["last_channel"]
        );
        assert_eq!(compact["catalog_version"], full["catalog_version"]);
        assert_eq!(compact.as_object().unwrap().len(), 4);
        assert!(!compact.to_string().contains("example.invalid"));
    }
    core.catalog.remember_channel("missing").unwrap();
    assert!(core.request(startup(false)).unwrap()["resume_channel"].is_null());
}

#[test]
fn startup_rechecks_restricted_history_before_returning_a_route() {
    let mut core = Core::open(":memory:").unwrap();
    core.request(Request::Import {
        slot: 1,
        name: "Source".into(),
        namespace: "shared".into(),
        text: playlist("news", "https://example.invalid/private")
            .replace("group-title", "adult=\"1\" group-title"),
        base: None,
    })
    .unwrap();
    let startup = |show_adult| Request::Startup {
        language: None,
        show_adult,
    };
    core.request(startup(true)).unwrap();
    let anchor = &core.channels[0].anchors[0];
    core.catalog.remember_channel(anchor).unwrap();
    assert!(core.request(startup(false)).unwrap()["resume_channel"].is_null());
    assert!(core.channels.is_empty());
    // Adult channels are visible again when show_adult is true, but never auto-resumed on startup.
    assert!(core.request(startup(true)).unwrap()["resume_channel"].is_null());
    assert_eq!(core.channels.len(), 1);
}

#[test]
fn preview_does_not_publish_a_resume_channel() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "preview");
    let id = core.channels[0].id.clone();
    core.request(Request::Select {
        id: id.clone(),
        now: 0,
    })
    .unwrap();
    for (now, event) in [(10, MediaEvent::Preview), (20, MediaEvent::Preview)] {
        let reply = core
            .request(Request::Media {
                failure_code: None,
                attempt: 1,
                event,
                now,
            })
            .unwrap();
        assert!(reply.get("history").is_none());
        assert!(core.catalog.last_anchor().unwrap().is_none());
    }
    let reply = core
        .request(Request::Media {
            failure_code: None,
            attempt: 1,
            event: MediaEvent::Output,
            now: 30,
        })
        .unwrap();
    assert_eq!(reply["history"]["last_channel"], id);
    assert_eq!(core.snapshot().unwrap()["personal"]["last_channel"], id);
}

fn media(core: &mut Core, attempt: u64, event: Event, now: u64) -> Value {
    core.request(Request::Media {
        failure_code: None,
        attempt,
        event,
        now,
    })
    .unwrap()["command"]
        .take()
}

fn fail(core: &mut Core, attempt: u64, now: u64) -> Value {
    assert_eq!(media(core, attempt, Event::Failure, now)["kind"], "release");
    media(core, attempt, Event::Released, now + 1)
}

// Each channel route gets one TVEngine attempt and one system fallback.
fn fail_route(core: &mut Core, first: u64, now: u64) -> Value {
    assert_eq!(fail(core, first, now)["engine"], "system");
    fail(core, first + 1, now + 2)
}

fn subscribe(core: &mut Core, slot: u32, version: u64, path: &str) {
    commit_m3u(
        core,
        slot,
        version,
        playlist("news", &format!("https://example.invalid/{path}")),
    )
    .unwrap();
}

#[test]
fn release_uses_latest_authorized_routes_for_system_and_tve() {
    for tve in [false, true] {
        let mut core = Core::open(":memory:").unwrap();
        load(&mut core, 1, "A1");
        load(&mut core, 2, "B1");
        let id = core.channels[0].id.clone();
        core.request(Request::RetryEngine {
            id: id.clone(),
            engine: crate::playback::Engine::System,
            now: 0,
        })
        .unwrap();
        assert_eq!(media(&mut core, 1, Event::Output, 1)["kind"], "playing");
        if tve {
            core.request(Request::SwitchEngine {
                engine: crate::playback::Engine::TvEngine,
                now: 2,
            })
            .unwrap();
            assert_eq!(
                media(&mut core, 1, Event::Released, 3)["engine"],
                "tvEngine"
            );
            media(&mut core, 2, Event::Output, 4);
        } else {
            core.request(Request::ClearPlaybackPreference { id, player: true })
                .unwrap();
        }
        let active = if tve { 2 } else { 1 };
        load(&mut core, 1, "A2");
        load(&mut core, 2, "B2");
        assert_eq!(
            core.request(Request::PlaybackBinding { original: false })
                .unwrap()["playback_binding"]["stop"],
            false
        );
        assert!(media(&mut core, active, Event::Output, 5).is_null());
        let next = fail(&mut core, active, 6);
        assert_eq!(next["engine"], if tve { "system" } else { "tvEngine" });
        assert_eq!(next["address"], "https://example.invalid/A2");
        assert!(media(&mut core, active, Event::Failure, 8).is_null());
        media(&mut core, active + 1, Event::Failure, 9);
        load(&mut core, 2, "B3");
        let mut next = media(&mut core, active + 1, Event::Released, 10);
        let mut backup = active + 2;
        if !tve {
            assert_eq!(next["engine"], "system");
            assert_eq!(next["address"], "https://example.invalid/A2");
            next = fail(&mut core, backup, 11);
            backup += 1;
        }
        assert_eq!(next["address"], "https://example.invalid/B3");
        assert_eq!(next["engine"], "tvEngine");
        assert_eq!(fail_route(&mut core, backup, 13)["reason"], "exhausted");
    }
}

#[test]
fn manifest_failure_changes_line_without_a_decoder_retry_and_cools_only_that_address() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "broken");
    load(&mut core, 2, "other");
    let id = core.channels[0].id.clone();
    core.select(&id, 0, None).unwrap();
    assert_eq!(
        media(&mut core, 1, Event::SourceFailure, 1)["kind"],
        "release"
    );
    let backup = media(&mut core, 1, Event::Released, 2);
    assert_eq!(backup["source_slot"], 2);
    assert_eq!(backup["engine"], "tvEngine");
    assert_eq!(media(&mut core, 2, Event::Output, 3)["kind"], "playing");
    media(&mut core, 2, Event::SourceFailure, 4);
    assert_eq!(
        media(&mut core, 2, Event::Released, 5)["reason"],
        "exhausted"
    );

    // User retries are allowed. The recently rejected backup must not be replayed.
    core.select(&id, 6, Some(1)).unwrap();
    media(&mut core, 3, Event::SourceFailure, 7);
    assert_eq!(
        media(&mut core, 3, Event::Released, 8)["reason"],
        "exhausted"
    );
    core.select(&id, 9, Some(1)).unwrap();
    media(&mut core, 4, Event::SourceFailure, 10);
    load(&mut core, 2, "fresh");
    assert_eq!(
        media(&mut core, 4, Event::Released, 11)["address"],
        "https://example.invalid/fresh"
    );
    media(&mut core, 5, Event::SourceFailure, 12);
    assert_eq!(
        media(&mut core, 5, Event::Released, 13)["reason"],
        "exhausted"
    );
    core.select(&id, 30_020, Some(1)).unwrap();
    media(&mut core, 6, Event::SourceFailure, 30_021);
    assert_eq!(
        media(&mut core, 6, Event::Released, 30_022)["source_slot"],
        2
    );
}

#[test]
fn automatic_selection_prefers_an_expired_cooldown_to_a_fresh_rejection() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "recent");
    load(&mut core, 2, "older");
    let id = core.channels[0].id.clone();
    core.select(&id, 0, Some(2)).unwrap();
    media(&mut core, 1, Event::SourceFailure, 1);
    assert_eq!(media(&mut core, 1, Event::Released, 2)["source_slot"], 1);
    media(&mut core, 2, Event::SourceFailure, 5000);
    assert_eq!(
        media(&mut core, 2, Event::Released, 5001)["reason"],
        "exhausted"
    );
    assert!(matches!(
        core.select(&id, 30_002, None).unwrap(),
        Some(Command::Start { source_slot: 2, .. })
    ));
}

#[test]
fn fallback_already_queued_does_not_consume_next_channels_decoder_retry() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "old");
    let id = core.channels[0].id.clone();
    core.select(&id, 0, None).unwrap();
    assert_eq!(media(&mut core, 1, Event::Failure, 1)["kind"], "release");
    load(&mut core, 2, "new");
    assert!(core.select(&id, 2, Some(2)).unwrap().is_none());
    let start = media(&mut core, 1, Event::Released, 3);
    assert_eq!(start["engine"], "tvEngine");
    assert_eq!(start["source_slot"], 2);
    assert_eq!(fail(&mut core, 2, 4)["engine"], "system");
}

#[test]
fn exhausted_subscriptions_get_one_refresh_and_never_replay_old_addresses() {
    let mut core = Core::open(":memory:").unwrap();
    subscribe(&mut core, 1, 0, "A1");
    subscribe(&mut core, 2, 0, "B1");
    let id = core.channels[0].id.clone();
    core.select(&id, 0, None).unwrap();
    assert_eq!(fail_route(&mut core, 1, 1)["source_slot"], 2);
    let refresh = fail_route(&mut core, 3, 5);
    assert_eq!(
        refresh,
        json!({"kind":"refresh","slots":[1,2],"attempt":4,"timeout_ms":6000})
    );
    assert!(!core.playback.lock().unwrap().is_idle());
    subscribe(&mut core, 1, 1, "B1");
    subscribe(&mut core, 2, 1, "B2");
    assert!(media(&mut core, 1, Event::Refreshed, 9).is_null());
    assert_eq!(
        media(&mut core, 4, Event::Refreshed, 10)["address"],
        "https://example.invalid/B2"
    );
    assert_eq!(fail_route(&mut core, 5, 11)["reason"], "exhausted");
    core.select(&id, 16, None).unwrap();
    fail_route(&mut core, 7, 17);
    assert_eq!(fail_route(&mut core, 9, 21)["reason"], "exhausted");
}

#[test]
fn late_refresh_cannot_revive_cancelled_changed_or_timed_out_selection() {
    for action in 0..3 {
        let mut core = Core::open(":memory:").unwrap();
        subscribe(&mut core, 1, 0, "old");
        let id = core.channels[0].id.clone();
        core.select(&id, 0, None).unwrap();
        let refresh = fail_route(&mut core, 1, 1);
        assert_eq!(refresh["kind"], "refresh");
        assert_eq!(refresh["timeout_ms"], 4000);
        subscribe(&mut core, 1, 1, "new");
        match action {
            0 => {
                core.request(Request::Stop { now: 5 }).unwrap();
            }
            1 => {
                core.select(&id, 5, None).unwrap();
            }
            _ => assert_eq!(
                media(&mut core, 2, Event::Refreshed, 4004)["reason"],
                "exhausted"
            ),
        }
        assert!(media(&mut core, 2, Event::Refreshed, 13000).is_null());
        if action == 1 {
            assert_eq!(media(&mut core, 3, Event::Output, 13001)["kind"], "playing");
        }
    }
}

#[test]
fn lost_source_identity_cannot_borrow_a_merged_channel() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "A1");
    load(&mut core, 2, "B1");
    let id = core.channels[0].id.clone();
    core.select(&id, 0, None).unwrap();
    core.request(Request::Import {
        slot: 1,
        name: "new".into(),
        namespace: "different".into(),
        text: playlist("news", "https://example.invalid/new"),
        base: None,
    })
    .unwrap();
    assert_eq!(
        core.request(Request::PlaybackBinding { original: false })
            .unwrap()["playback_binding"]["stop"],
        true
    );
    assert_eq!(fail(&mut core, 1, 1)["reason"], "revoked");
}

#[test]
fn rotating_url_without_tvg_id_requires_unique_source_evidence() {
    for duplicate in [false, true] {
        let mut core = Core::open(":memory:").unwrap();
        let body = |suffix: &str| {
            let mut text = playlist("", &format!("https://example.invalid/{suffix}"));
            if duplicate {
                text.push_str(
                    &playlist("", &format!("https://example.invalid/extra{suffix}"))[8..],
                );
            }
            text
        };
        commit_m3u(&mut core, 1, 0, body("old")).unwrap();
        let id = core.raw_channels[0].id.clone();
        core.select(&id, 0, None).unwrap();
        commit_m3u(&mut core, 1, 1, body("new")).unwrap();
        let next = fail(&mut core, 1, 1);
        if duplicate {
            assert_eq!(next["reason"], "revoked");
        } else {
            assert_eq!(core.raw_channels[0].id, id);
            assert_eq!(next["address"], "https://example.invalid/new");
        }
    }
}

#[test]
fn merged_channel_refresh_recovers_when_rotating_duplicate_entry_replaces_dead_line() {
    let mut core = Core::open(":memory:").unwrap();
    let initial = "#EXTM3U\n\
#EXTINF:-1 group-title=\"央视频道\",CCTV-1\n\
https://example.invalid/dead-1\n\
#EXTINF:-1 group-title=\"央视频道\",CCTV-1\n\
https://example.invalid/dead-2\n";
    commit_m3u(&mut core, 1, 0, initial.to_owned()).unwrap();
    let id = core.channels[0].id.clone();
    assert!(id.starts_with("rule:"));
    core.select(&id, 0, None).unwrap();
    // Both initial lines fail as definitive upstream 404s, triggering subscription refresh.
    assert_eq!(
        media(&mut core, 1, Event::SourceFailure, 1)["kind"],
        "release"
    );
    assert_eq!(
        media(&mut core, 1, Event::Released, 2)["address"],
        "https://example.invalid/dead-2"
    );
    assert_eq!(
        media(&mut core, 2, Event::SourceFailure, 3)["kind"],
        "release"
    );
    let refresh = media(&mut core, 2, Event::Released, 4);
    assert_eq!(refresh["kind"], "refresh");

    // Subscription refresh replaces the dead duplicate entries with a fresh working URL.
    let updated = "#EXTM3U\n\
#EXTINF:-1 group-title=\"央视频道\",CCTV-1\n\
https://example.invalid/fresh-1\n\
#EXTINF:-1 group-title=\"央视频道\",CCTV-1\n\
https://example.invalid/fresh-2\n";
    commit_m3u(&mut core, 1, 1, updated.to_owned()).unwrap();
    // Authorization check after catalog change must keep the merged session alive.
    let binding = core
        .request(Request::PlaybackBinding { original: false })
        .unwrap();
    assert_eq!(binding["playback_binding"]["stop"], false);
    assert_eq!(binding["playback_binding"]["id"], id);
    // Completing refresh must immediately start the fresh URL instead of revoking.
    let recovered = media(&mut core, 2, Event::Refreshed, 10);
    assert_eq!(recovered["kind"], "start");
    assert_eq!(recovered["address"], "https://example.invalid/fresh-1");

    // Removing the channel from slot 1 must still revoke even if slot 2 has the same merged channel.
    commit_m3u(&mut core, 2, 0, updated.to_owned()).unwrap();
    let unrelated =
        "#EXTM3U\n#EXTINF:-1 group-title=\"央视频道\",CCTV-2\nhttps://example.invalid/other\n";
    commit_m3u(&mut core, 1, 2, unrelated.to_owned()).unwrap();
    let revoked_binding = core
        .request(Request::PlaybackBinding { original: false })
        .unwrap();
    assert_eq!(revoked_binding["playback_binding"]["stop"], true);
}

#[test]
fn rotating_addresses_cannot_extend_failover_forever() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "first");
    let id = core.channels[0].id.clone();
    core.select(&id, 0, None).unwrap();
    for attempt in 1..=8 {
        let fallback = fail(&mut core, attempt * 2 - 1, attempt * 10);
        assert_eq!(fallback["engine"], "system");
        load(&mut core, 1, &format!("generation-{attempt}"));
        let next = fail(&mut core, attempt * 2, attempt * 10 + 2);
        if attempt < 8 {
            assert_eq!(next["kind"], "start");
        } else {
            assert_eq!(next["reason"], "exhausted");
        }
    }
}

#[test]
fn failed_update_and_unchanged_rescue_preserve_routes_without_replay() {
    let mut core = Core::open(":memory:").unwrap();
    subscribe(&mut core, 1, 0, "primary");
    subscribe(&mut core, 2, 0, "spare");
    let id = core.channels[0].id.clone();
    core.select(&id, 0, None).unwrap();
    assert!(commit_m3u(&mut core, 2, 1, "broken".to_owned()).is_err());
    assert_eq!(media(&mut core, 1, Event::Output, 1)["kind"], "playing");
    assert_eq!(
        fail_route(&mut core, 1, 2)["address"],
        "https://example.invalid/spare"
    );
    assert_eq!(fail_route(&mut core, 3, 6)["kind"], "refresh");
    assert_eq!(
        media(&mut core, 4, Event::Refreshed, 10)["reason"],
        "exhausted"
    );
    core.select(&id, 60_010, None).unwrap();
    fail_route(&mut core, 5, 60_011);
    assert_eq!(fail_route(&mut core, 7, 60_015)["kind"], "refresh");
}

#[test]
fn repeated_playlist_validates_without_republishing_but_base_and_missing_rows_rebuild() {
    let mut core = Core::open(":memory:").unwrap();
    let update = |revision, base: &str| Request::RefreshSource {
        update: sources::SourceUpdate {
            slot: 1,
            name: "A".into(),
            namespace: "same".into(),
            kind: sources::SourceKind::M3u,
            credential_ref: "test-ref".into(),
            expected_revision: revision,
            checked_at: 10 + revision,
            etag: Some(format!("tag-{revision}")),
            modified: None,
            base: Some(base.into()),
            body: playlist("news", "live.m3u8").replacen(
                "#EXTM3U",
                "#EXTM3U x-tvg-url=\"guide.xml\"",
                1,
            ),
            categories: None,
        },
    };
    let first = "https://example.invalid/old/";
    let moved = "https://example.invalid/new/";
    core.request(update(0, first)).unwrap();
    let before = core.channels.clone();
    let repeated = core.request(update(1, first)).unwrap();
    assert_eq!(repeated["unchanged"], true);
    assert_eq!(
        repeated["guide_links"],
        json!({"slot":1,"addresses":["https://example.invalid/old/guide.xml"]})
    );
    assert!(Arc::ptr_eq(&before, &core.channels));
    let access = core.catalog.subscription(1).unwrap().unwrap();
    assert_eq!(
        (access.last_success, access.etag),
        (11, Some("tag-1".into()))
    );
    assert_eq!(core.request(update(1, first)), Err("staleSource"));
    assert_eq!(
        core.request(update(2, moved)).unwrap()["catalog_changed"],
        true
    );
    assert!(core.channels[0].lines[0].address.ends_with("new/live.m3u8"));
    core.catalog
        .0
        .execute("DELETE FROM entries WHERE slot=1", [])
        .unwrap();
    assert!(
        core.catalog
            .subscription(1)
            .unwrap()
            .unwrap()
            .etag
            .is_none()
    );
    assert!(core.catalog.unchanged_subscription(1, 3, 14).is_err());
    assert_eq!(
        core.request(update(3, moved)).unwrap()["catalog_changed"],
        true
    );
}

#[test]
fn repeated_large_playlist_keeps_the_active_route_and_shared_directory() {
    use std::{fmt::Write, time::Instant};
    let mut body = String::from("#EXTM3U\n");
    for i in 0..6000 {
        writeln!(
            body,
            "#EXTINF:-1 tvg-id=\"s{i}\",Station {i}\nhttps://example.invalid/{i}"
        )
        .unwrap();
    }
    let mut core = Core::open(":memory:").unwrap();
    let start = Instant::now();
    commit_m3u(&mut core, 1, 0, body.clone()).unwrap();
    let initial = start.elapsed();
    assert_eq!(core.channels.len(), 6000);
    let id = core.channels[0].id.clone();
    core.select(&id, 0, None).unwrap();
    let route = core.channels[0].lines[0].clone();
    let mut samples = Vec::new();
    for revision in 1..=5 {
        let start = Instant::now();
        let reply = commit_m3u(&mut core, 1, revision, body.clone()).unwrap();
        samples.push(start.elapsed());
        assert_eq!(reply["unchanged"], true);
        assert!(reply.get("channels").is_none());
        assert!(Arc::ptr_eq(&route, &core.channels[0].lines[0]));
    }
    assert_eq!(media(&mut core, 1, Event::Output, 1)["kind"], "playing");
    samples.sort();
    println!(
        "6000 stations initial={initial:?} repeated_median={:?}",
        samples[2]
    );
}

#[test]
fn explicit_engine_retry_requires_idle_and_falls_back_once() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "A1");
    let id = core.channels[0].id.clone();
    let retry = |now| Request::RetryEngine {
        id: id.clone(),
        engine: crate::playback::Engine::TvEngine,
        now,
    };
    core.request(Request::RetryEngine {
        id: id.clone(),
        engine: crate::playback::Engine::System,
        now: 0,
    })
    .unwrap();
    assert!(core.request(retry(1)).unwrap()["command"].is_null());
    assert_eq!(fail(&mut core, 1, 2)["kind"], "end");
    let start = core.request(retry(4)).unwrap()["command"].take();
    assert_eq!(start["engine"], "tvEngine");
    let fallback = fail(&mut core, 2, 5);
    assert_eq!(fallback["engine"], "system");
    assert_eq!(fallback["address"], start["address"]);
    assert_eq!(fail(&mut core, 3, 7)["kind"], "end");
    assert!(
        core.request(Request::RetryEngine {
            id: "absent".into(),
            engine: crate::playback::Engine::TvEngine,
            now: 9,
        })
        .is_err()
    );
}

#[test]
fn personal_navigation_uses_watch_days_then_duration_and_expires() {
    let mut core = Core::open(":memory:").unwrap();
    load(&mut core, 1, "a");
    let mut rows = core.channels.as_ref().clone();
    let mut other = rows[0].clone();
    other.id = "second".into();
    other.anchors = vec!["other".into()];
    rows.push(other);
    let first = &rows[0].anchors[0];
    let now = 100 * 86400;
    let db = &core.catalog;
    assert!(db.frequent_channels(&rows, now).unwrap().is_empty());
    db.record_watch(first, now - 86400).unwrap();
    for _ in 0..3 {
        db.record_watch("other", now).unwrap();
    }
    assert_eq!(db.frequent_channels(&rows, now).unwrap()[0], "second");
    db.record_watch(first, now).unwrap();
    assert_eq!(db.frequent_channels(&rows, now).unwrap()[0], rows[0].id);
    assert_eq!(
        db.frequent_channels(&rows, now + 29 * 86400).unwrap()[0],
        "second"
    );
    assert!(
        db.frequent_channels(&rows, now + 30 * 86400)
            .unwrap()
            .is_empty()
    );
    assert!(db.frequent_channels(&[], now).unwrap().is_empty());
    assert!(db.favorite_anchors().unwrap().is_empty());
}
