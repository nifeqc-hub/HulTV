use super::*;

// Send the JSON used by the apps through the real catalog and runtime. These
// fixtures deliberately use two distinct routes under a single subscription.
struct Session {
    runtime: Runtime,
    channel: String,
    attempt: u64,
    now: u64,
}

impl Session {
    fn new(lines: usize, subscription: bool, engine: &str) -> Self {
        let mut core = Core::open(":memory:").unwrap();
        let mut m3u = String::from("#EXTM3U\n");
        for i in 0..lines {
            m3u.push_str(&format!(
                "#EXTINF:-1 tvg-id=\"demo\",CCTV-1\nhttps://example.invalid/{i}.m3u8\n"
            ));
        }
        if subscription {
            commit_m3u(&mut core, 1, 0, m3u).unwrap();
        } else {
            core.request(Request::Import {
                slot: 1,
                name: "Demo".into(),
                namespace: "demo".into(),
                text: m3u,
                base: None,
            })
            .unwrap();
        }
        assert_eq!(core.channels[0].lines.len(), lines);
        let mut session = Self {
            channel: core.channels[0].id.clone(),
            runtime: Runtime::new(core),
            now: 0,
            attempt: 0,
        };
        session.send(json!({"kind":"defaultPlaybackEngine", "engine":engine}));
        let start = session.send(json!({"kind":"select", "id":session.channel}));
        assert_eq!(start["engine"], engine);
        assert!(start["recovery"].is_null());
        session
    }

    fn send(&mut self, mut input: Value) -> Value {
        self.now += 1;
        input["now"] = json!(self.now);
        let request = serde_json::from_value(input).unwrap();
        let cmd = self.runtime.request(request).unwrap()["command"].take();
        if cmd["kind"] == "start" {
            self.attempt = cmd["attempt"].as_u64().unwrap();
        }
        cmd
    }

    fn media(&mut self, event: &str) -> Value {
        self.send(json!({"kind":"media", "attempt":self.attempt, "event":event}))
    }

    fn fail(&mut self, code: &str) -> Value {
        let release = self.send(
            json!({"kind":"media", "attempt":self.attempt, "event":"failure", "failure_code":code}),
        );
        assert_eq!(release["reason"], "mediaFailure");
        assert!(release["recovery"].is_null());
        self.media("released")
    }

    fn stall(&mut self) -> Value {
        self.now += 10_000;
        assert_eq!(self.media("tick")["reason"], "noOutput");
        self.media("released")
    }
}

#[test]
fn one_subscription_can_change_route_then_player_and_recover() {
    let mut s = Session::new(2, false, "tvEngine");
    assert_eq!(s.fail("http-404")["recovery"], "switch_source");
    let retry = s.fail("format-unsupported");
    assert_eq!(retry["recovery"], "switch_engine");
    assert_eq!(retry["engine"], "system");
    assert_eq!(s.media("output")["kind"], "playing");
    // A successful fallback clears earlier errors. A late error from the
    // former engine cannot change the active system attempt.
    assert!(
        s.send(json!({"kind":"media","attempt":2,"event":"failure","failure_code":"http-403"}))
            .is_null()
    );
    let end = s.fail("decode-failed");
    assert_eq!(end["failure"], "playback_fail_decode");
    assert_eq!(end["last_engine"], "system");
    assert_eq!(end["line_count"], 2);
    assert_eq!(end["engine_count"], 2);
}

#[test]
fn recover_then_stall_again_and_refresh_without_repeating_an_engine() {
    let mut s = Session::new(2, true, "tvEngine");
    assert_eq!(s.fail("http-404")["recovery"], "switch_source");
    assert_eq!(s.media("output")["kind"], "playing");
    assert_eq!(s.fail("Unsupported")["recovery"], "switch_engine");
    assert_eq!(s.media("output")["kind"], "playing");
    let reconnect = s.stall();
    assert_eq!(reconnect["recovery"], "reconnect");
    assert_eq!(reconnect["engine"], "system");
    assert_eq!(s.media("output")["kind"], "playing");
    assert_eq!(s.stall()["kind"], "refresh");
    let end = s.media("refreshed");
    assert_eq!(end["failure"], "playback_fail_reconnect");
    assert_eq!(
        (end["line_count"].as_u64(), end["engine_count"].as_u64()),
        (Some(2), Some(2))
    );
}

#[test]
fn release_timeout_overrides_previous_failure_and_new_selection_resets_evidence() {
    let mut s = Session::new(1, false, "tvEngine");
    assert_eq!(
        s.send(json!({"kind":"media","attempt":1,"event":"failure","failure_code":"http-403"}))["kind"],
        "release"
    );
    s.now += 3_000;
    assert_eq!(s.media("tick")["failure"], "playback_fail_release");
    assert!(s.media("released").is_null());
    let start = s.send(json!({"kind":"select","id":s.channel}));
    assert!(start["recovery"].is_null());
    assert_eq!(s.fail("network-dns")["failure"], "playback_fail_dns");
}

#[test]
fn failure_without_detail_does_not_inherit_earlier_denial() {
    let mut s = Session::new(2, false, "tvEngine");
    assert_eq!(s.fail("http-403")["recovery"], "switch_source");
    assert_eq!(s.fail("Extent")["recovery"], "switch_engine");
    let end = s.fail("unknown");
    assert_eq!(end["failure"], "playback_fail_mixed");
    assert!(!end.to_string().contains("example.invalid"));

    let mut s = Session::new(2, false, "tvEngine");
    assert_eq!(s.fail("http-403")["recovery"], "switch_source");
    assert_eq!(s.fail("network-no-route")["failure"], "playback_fail_route");
}

#[test]
fn transient_outage_does_not_demote_a_working_player_or_source() {
    let mut s = Session::new(1, false, "tvEngine");
    s.media("output");
    s.send(json!({"kind":"flushRecentRoutes"}));
    let end = s.fail("network-connect");
    assert_eq!(end["failure"], "playback_fail_connect");
    let details = s
        .runtime
        .request(Request::ChannelSources {
            id: s.channel.clone(),
        })
        .unwrap();
    assert_eq!(
        details["channel_source_details"]["items"][0]["status"],
        "ready"
    );
    let start = s.send(json!({"kind":"select","id":s.channel}));
    assert_eq!(start["engine"], "tvEngine");
    assert!(start["recovery"].is_null());
}

#[test]
fn finite_end_is_not_a_failure_or_a_reason_to_open_another_route() {
    let mut s = Session::new(2, true, "system");
    s.media("output");
    let cmd = s.send(
        json!({"kind":"media","event":"failure","failure_code":"stream-complete","attempt":1}),
    );
    assert_eq!(cmd["reason"], "completed");
    let end = s.media("released");
    assert_eq!(end["reason"], "completed");
    assert_eq!(end["failure"], "playback_fail_ended");
    assert!(s.media("tick").is_null());
}

#[test]
fn stale_code_cannot_override_watchdog_or_refresh_timeout() {
    let mut s = Session::new(1, true, "tvEngine");
    s.now += 12_000;
    let release =
        s.send(json!({"kind":"media","event":"tick","failure_code":"http-410","attempt":1}));
    assert_eq!(release["reason"], "noOutput");
    assert_eq!(s.media("released")["recovery"], "switch_engine");
    s.now += 12_000;
    assert_eq!(s.media("tick")["reason"], "noOutput");
    let refresh = s.media("released");
    assert_eq!(refresh["kind"], "refresh");
    s.now += refresh["timeout_ms"].as_u64().unwrap();
    let end = s.media("tick");
    assert_eq!(end["failure"], "playback_fail_startup");
    assert!(s.media("refreshed").is_null());
}

fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split_ascii_whitespace()
        .find_map(|part| part.strip_prefix(key))
        .unwrap()
}

// Opt-in regression for the 26 Dec diagnostic export. No customer addresses,
// channel identifiers, request hashes or logs are checked into the repository.
// Only attempt order, normalized error codes and output evidence are replayed.
// Historical elapsed times are mapped onto the current watchdog deadlines.
#[test]
#[ignore = "Set HULTV_CHANGHONG_LOG to the original Android diagnostic export"]
fn changhong_live_log() {
    let text = std::fs::read_to_string(std::env::var("HULTV_CHANGHONG_LOG").unwrap()).unwrap();
    let (_, live) = text.split_once("=== LIVE LOG (app-live.log) ===").unwrap();
    let mut missing = 0;
    let mut legacy_extent = 0;
    let mut connect = 0;
    let mut interrupted = 0;
    let mut recovered = 0;
    for selection in live.split("[PLAYBACK] request kind=select ").skip(1) {
        let exhausted = selection.contains("reason=exhausted");
        let records: Vec<_> = selection
            .split("[PLAYBACK] start attempt=")
            .skip(1)
            .collect();
        let switch_then_play = records.len() == 3
            && records[0].contains("code=http-404")
            && records[1].contains("state=FAILED")
            && records[2].contains("[PLAYBACK] playing attempt=");
        let single_switch = records.len() == 2
            && records[0].contains("code=http-404")
            && records[1].contains("[PLAYBACK] playing attempt=");
        if !exhausted && !switch_then_play && !single_switch {
            continue;
        }
        // Compare the request fingerprints only within this selection. A new
        // address in the same subscription is a route change.
        let routes: Vec<_> = records
            .iter()
            .map(|part| {
                let route = part
                    .lines()
                    .find(|line| line.contains(" route mode="))
                    .unwrap();
                (
                    field(route, "host="),
                    field(route, "path="),
                    field(route, "queryId="),
                )
            })
            .collect();
        let count = routes
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len();
        let engine = |part: &str| match field(part, "engine=") {
            "TVEngine" => "tvEngine",
            "MediaPlayer" => "system",
            _ => panic!("unexpected player"),
        };
        let mut s = Session::new(
            count,
            selection.contains("[PLAYBACK] refresh attempt="),
            engine(records[0]),
        );
        let mut next = Value::Null;
        for (i, part) in records.iter().enumerate() {
            if i > 0 {
                let expected = if routes[i - 1] != routes[i] {
                    "switch_source"
                } else if engine(records[i - 1]) != engine(part) {
                    "switch_engine"
                } else {
                    "reconnect"
                };
                assert_eq!(next["recovery"], expected);
                assert_eq!(next["engine"], engine(part));
            }
            if part.contains("[PLAYBACK] playing attempt=") {
                next = s.media("output");
                assert_eq!(next["kind"], "playing");
                if i + 1 == records.len() && !exhausted {
                    break;
                }
            }
            next = if part.contains("reason=noOutput") {
                assert!(part.contains("buffering=true"));
                s.stall()
            } else if part.contains("onError what=1 extra=-1010") {
                s.fail("unsupported")
            } else {
                let terminal = part.lines().find(|l| l.contains("state=FAILED")).unwrap();
                let code = field(terminal, "code=");
                // The current transport preserves manifest status even when
                // the old native ABI reduced that response to Extent.
                let status = part.lines().any(|l| {
                    l.contains("status=404 ")
                        && (l.contains("kind=MASTER ") || l.contains("kind=VIDEO_PLAYLIST "))
                });
                if code == "Extent" && status {
                    legacy_extent += 1;
                    s.fail("http-404")
                } else {
                    s.fail(code)
                }
            };
            // A preserved 404 now skips a redundant decoder retry in older traces.
            if next["kind"] == "end" || next["kind"] == "refresh" {
                break;
            }
        }
        if !exhausted {
            assert_eq!(next["kind"], "playing");
            assert!(next["failure"].is_null());
            recovered += 1;
            continue;
        }
        if next["kind"] == "refresh" {
            next = s.media("refreshed");
        }
        assert_eq!(next["reason"], "exhausted");
        assert_eq!(next["line_count"], count);
        if selection.contains("reason=noOutput") {
            assert_eq!(next["failure"], "playback_fail_reconnect");
            assert_eq!(next["engine_count"], 2);
            interrupted += 1;
        } else if selection.contains("code=network-connect") {
            assert_eq!(next["failure"], "playback_fail_connect");
            connect += 1;
        } else {
            assert_eq!(next["failure"], "playback_fail_missing");
            missing += 1;
        }
    }
    println!(
        "ChangHong LIVE LOG: missing={missing} (legacy Extent={legacy_extent}), connect={connect}, interrupted={interrupted}, recovered={recovered}"
    );
    assert_eq!(
        (missing, legacy_extent, connect, interrupted),
        (14, 10, 2, 1)
    );
    assert!(recovered >= 2);
}
