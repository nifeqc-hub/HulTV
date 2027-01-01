use super::*;
use unicode_segmentation::UnicodeSegmentation;

const B: Binding = Binding {
    attempt: 1,
    session: 4,
    source_revision: 10,
    epoch: 1,
    track: 2,
    generation: 1,
};

fn send(t: &mut Timeline, b: Binding, mut event: Value) -> Result<Value, &'static str> {
    event["binding"] = json!(b);
    t.apply(serde_json::from_value(event).unwrap())
}

fn run(t: &mut Timeline, event: Value) -> Value {
    send(t, B, event).unwrap()
}

fn bound() -> Timeline {
    let mut t = Timeline::default();
    run(&mut t, json!({"action":"bind"}));
    t
}

fn clock(seq: u64, pos: i64) -> Value {
    json!({"action":"clock","position_us":pos,"sequence":seq,"running":true})
}

fn cue(id: u64, start: i64, end: i64, text: &str) -> Value {
    json!({"action":"cue","stage":"track","id":id,"revision":1,"start_us":start,
        "end_us":end,"text":text,"language":"zh-Hans"})
}

#[test]
fn virtual_clock_matches_golden_at_zero_pause_resume_and_exclusive_end() {
    let mut t = bound();
    let a = run(&mut t, cue(1, 0, 100, "第一句。"));
    assert!(a["visible"].is_null() && a["next_us"].is_null());
    let mut invalid = clock(1, 0);
    invalid["position_us"] = Value::Null;
    assert!(run(&mut t, invalid)["visible"].is_null());
    let a = run(&mut t, clock(2, 0));
    assert_eq!(a["visible"]["body"], "第一句。");
    assert_eq!(a["next_us"], 100);
    let mut pause = clock(3, 50);
    pause["running"] = json!(false);
    assert!(run(&mut t, pause)["next_us"].is_null());
    let b = run(&mut t, cue(2, 70, 190, "第二句。"));
    assert_eq!(b["visible"], a["visible"]);
    assert_eq!(b["version"], a["version"]);
    assert_eq!(run(&mut t, clock(4, 69))["next_us"], 70);
    assert_eq!(run(&mut t, clock(5, 70))["visible"]["id"], 2);
    assert_eq!(send(&mut t, B, clock(4, 65)), Err("staleClock"));
    let c = run(&mut t, clock(6, 190));
    assert!(c["visible"].is_null() && c["next_us"].is_null());
    assert!(c["version"].as_u64() > a["version"].as_u64());
}

#[test]
fn late_previous_cue_cannot_return_after_shorter_successor() {
    let mut t = bound();
    run(&mut t, cue(2, 40, 50, "新句"));
    run(&mut t, cue(1, 0, 90, "旧句"));
    assert_eq!(run(&mut t, clock(1, 5))["next_us"], 40);
    assert_eq!(run(&mut t, clock(2, 40))["visible"]["id"], 2);
    assert!(run(&mut t, clock(3, 51))["visible"].is_null());
    assert_eq!(run(&mut t, cue(1, 0, 90, "旧句"))["status"], "expired");
    assert_eq!(run(&mut t, cue(3, 55, 100, "旧句"))["next_us"], 55);
    assert_eq!(run(&mut t, clock(4, 55))["visible"]["id"], 3);
}

#[test]
fn switch_reopen_and_stop_invalidate_all_old_work() {
    for next in [
        Binding { attempt: 2, ..B },
        Binding { session: 6, ..B },
        Binding { epoch: 2, ..B },
        Binding { track: 5, ..B },
        B,
    ] {
        let b = Binding {
            generation: 2,
            ..next
        };
        let mut t = bound();
        run(&mut t, clock(1, 0));
        let old = run(&mut t, cue(1, 0, 100, "旧画面"));
        let clear = send(&mut t, b, json!({"action":"bind"})).unwrap();
        assert!(clear["visible"].is_null());
        assert!(clear["version"].as_u64() > old["version"].as_u64());
        for e in [
            clock(3, 1),
            cue(1, 1, 100, "迟到"),
            json!({"action":"close"}),
            json!({"action":"bind"}),
        ] {
            assert_eq!(send(&mut t, B, e), Err("staleSubtitle"));
        }
        assert!(send(&mut t, b, clock(1, 1)).unwrap()["visible"].is_null());
        send(&mut t, b, json!({"action":"close"})).unwrap();
        assert_eq!(
            send(&mut t, b, json!({"action":"bind"})),
            Err("staleSubtitle")
        );
        assert!(t.slots.is_empty());
    }
}

#[test]
fn explicit_continuity_only_and_clock_regression_requires_new_anchor() {
    let mut t = bound();
    run(&mut t, clock(1, 100));
    run(&mut t, cue(1, 100, 200, "继续"));
    let switch = json!({"action":"bind","continuous":true});
    let b = Binding {
        generation: 2,
        source_revision: 11,
        ..B
    };
    assert_eq!(
        send(&mut t, Binding { epoch: 2, ..b }, switch.clone()),
        Err("invalidContinuity")
    );
    assert_eq!(send(&mut t, b, switch).unwrap()["visible"]["body"], "继续");
    assert_eq!(send(&mut t, B, clock(2, 150)), Err("staleSubtitle"));
    let jump = send(&mut t, b, clock(1, 90)).unwrap();
    assert_eq!(jump["status"], "rebind");
    assert!(jump["visible"].is_null() && jump["binding"].is_null());
}

#[test]
fn hls_mapping_cross_fragment_and_transport_wrap() {
    let mut t = bound();
    let mut vtt = cue(7, 2_000_000, 3_000_000, "同一条");
    vtt["web_vtt"] = json!({"anchor_us": 5_000_000, "anchor_ticks":(1u64<<33)-90_000,
        "map":{"local_us":2_000_000, "mpegts":0}});
    run(&mut t, vtt.clone());
    vtt["id"] = json!(8);
    assert_eq!(run(&mut t, vtt)["status"], "duplicate");
    assert_eq!(run(&mut t, clock(1, 5_999_999))["next_us"], 6_000_000);
    assert_eq!(run(&mut t, clock(2, 6_000_000))["next_us"], 7_000_000);
    let map: WebVtt = serde_json::from_value(json!({"anchor_us":0,"anchor_ticks":0})).unwrap();
    assert_eq!(map.interval(0, 1_000_000), Some((0, 1_000_000)));
    assert_eq!(map.interval(i64::MIN, i64::MAX), None);
}

#[test]
fn speech_can_arrive_after_audio_but_not_flash_at_deadline() {
    let mut t = bound();
    run(&mut t, clock(1, 12_400_000));
    let mut line = utterance(1, 10_000_000, 12_000_000, "比赛尚未结束。");
    line["min_read_us"] = json!(1_200_000);
    let ready = run(&mut t, line.clone());
    assert_eq!(ready["visible"]["end_us"], 12_000_000);
    assert_eq!(ready["caption_presentation_us"], 10_000_000);
    assert!(ready.get("speech_start_by_us").is_none());
    assert_eq!(ready["next_us"], 13_600_000);
    assert!(run(&mut t, clock(2, 13_600_000))["visible"].is_null());

    let mut t = bound();
    run(&mut t, clock(1, 14_000_000));
    let late = run(&mut t, line);
    assert!(late["visible"].is_null());
    assert_eq!(late["expired"], 1);
}

#[test]
fn long_live_cue_caps_trailing_hold_without_breaking_readability() {
    let mut t = bound();
    let mut long = utterance(1, 0, 4_800_000, "这是一句较长的测试字幕。");
    long["min_read_us"] = json!(2_000_000);
    run(&mut t, long);
    assert!(run(&mut t, clock(1, 4_799_999))["visible"].is_null());
    let shown = run(&mut t, clock(2, 4_800_000));
    assert_eq!(shown["speech_end_us"], 4_800_000);
    assert_eq!(shown["next_us"], 6_300_000);
    assert!(run(&mut t, clock(3, 6_300_000))["visible"].is_null());
}

#[test]
fn stable_prefix_then_only_one_substantive_correction() {
    let mut t = bound();
    run(&mut t, clock(1, 100_000));
    let mut part = cue(1, 0, 500_000, "比分是 3:2，裁判");
    part["stage"] = json!("partial");
    assert!(run(&mut t, part.clone())["visible"].is_null());
    part["revision"] = json!(2);
    part["text"] = json!("比分是 3:2，比赛");
    assert_eq!(run(&mut t, part.clone())["visible"]["body"], "比分是 3:2，");
    assert_eq!(run(&mut t, part.clone())["status"], "superseded");
    part["stage"] = json!("final");
    part["text"] = json!("比分是 3:1，比赛结束。");
    part["revision"] = json!(3);
    let corrected = run(&mut t, part.clone());
    assert_eq!(corrected["visible"]["body"], part["text"]);
    part["revision"] = json!(4);
    part["text"] = json!("比分是 2:1。");
    let second = run(&mut t, part);
    assert_eq!(second["status"], "locked");
    assert_eq!(second["version"], corrected["version"]);
}

#[test]
fn punctuation_and_protected_runs_survive_width_changes() {
    for bad in ["，下一位", "。”", "（", "他说：“", "好（", "？!", "， \n"] {
        assert!(Text::prepare(bad).is_none(), "{bad}");
    }
    for good in [
        "“你好。”",
        "−3 °C",
        "——下一位",
        "场上比分是 3:2，比赛还没结束。",
        "العربية ٢٣",
        "今夜👨‍👩‍👧‍👦一起看。",
    ] {
        let plan = Text::prepare(good).unwrap();
        let glyphs: Vec<_> = plan.body.graphemes(true).collect();
        for i in plan.breaks {
            assert!(!"（“《【".contains(glyphs[i - 1]));
            assert!(!"，。？！、；”）》】".contains(glyphs[i]));
        }
    }
    for phrase in [
        "3:2",
        "19:30",
        "0.5 秒",
        "−3 °C",
        "Dr. Li",
        "U.S.",
        "1.5 kg",
        "e\u{301}",
        "👨‍👩‍👧‍👦",
        "……",
        "——",
        "没结束",
    ] {
        let body = format!("看{phrase}哦");
        let text = Text::prepare(&body).unwrap();
        let size = phrase.graphemes(true).count();
        for b in text.breaks {
            assert!(b <= 1 || b >= 1 + size, "{phrase} split at {b}");
        }
    }
}

#[test]
fn bounded_queue_and_invalid_input_do_not_replace_current_frame() {
    let mut t = bound();
    for n in 0..MAX_CUES {
        run(&mut t, cue(n as u64, n as i64, n as i64 + 1, "同步"));
    }
    assert_eq!(
        send(&mut t, B, cue(99, 101, 102, "未来")),
        Err("subtitleQueueFull")
    );
    assert_eq!(
        send(&mut t, B, cue(43, 45, 46, &"字".repeat(2000))),
        Err("invalidCue")
    );
    assert_eq!(
        send(&mut t, B, cue(44, 47, 48, "，错误")),
        Err("invalidSubtitleText")
    );
    assert_eq!(t.slots.len(), MAX_CUES);
    assert_eq!(run(&mut t, clock(1, 0))["visible"]["id"], 0);
}

#[test]
fn runtime_subtitle_requests_use_the_playing_attempt_without_catalog_access() {
    use crate::{Core, Runtime, requests::Request};
    let r = Runtime::new(Core::open(":memory:").unwrap());
    let request = |mut event: Value| {
        event["binding"] = json!(B);
        r.request(serde_json::from_value(json!({"kind":"subtitles","input":event})).unwrap())
    };
    let bind = json!({"action":"bind"});
    assert_eq!(request(bind.clone()), Err("stalePlayback"));
    let snapshot = r
        .request(Request::Import {
            slot: 1,
            name: "Test".into(),
            namespace: "".into(),
            base: None,
            text: "#EXTM3U\n#EXTINF:-1,Test\nhttps://example.invalid/one\n".into(),
        })
        .unwrap();
    let id = snapshot["channels"][0]["id"].as_str().unwrap().to_owned();
    let start = r.request(Request::Select { id, now: 0 }).unwrap();
    assert_eq!(start["command"]["attempt"], 1);
    request(bind).unwrap();
    request(clock(1, 0)).unwrap();
    assert_eq!(
        request(cue(1, 0, 100, "甲")).unwrap()["visible"]["body"],
        "甲"
    );
    r.request(Request::Stop { now: 1 }).unwrap();
    assert_eq!(request(clock(2, 10)), Err("stalePlayback"));
    assert!(request(json!({"action":"close"})).unwrap()["visible"].is_null());
}

#[test]
fn pending_tail_does_not_shorten_readable_content_and_gap_discards_prefix() {
    let mut t = bound();
    let mut pending = cue(2, 100_000, 450_000, "后面还有，未定");
    pending["stage"] = json!("partial");
    run(&mut t, pending.clone());
    let mut first = cue(1, 0, 900_000, "读完这一句。");
    first["min_read_us"] = json!(500_000);
    run(&mut t, first);
    let visible = run(&mut t, clock(1, 0));
    assert_eq!(visible["visible"]["id"], 1);
    assert_eq!(visible["next_us"], 900_000);
    let b = Binding {
        generation: 2,
        epoch: 2,
        ..B
    };
    send(&mut t, b, json!({"action":"bind"})).unwrap();
    send(&mut t, b, clock(1, 200_000)).unwrap();
    pending["revision"] = json!(2);
    assert_eq!(send(&mut t, b, pending).unwrap()["status"], "pending");
    let empty = send(&mut t, b, clock(2, 3_450_000)).unwrap();
    assert!(empty["visible"].is_null() && empty["next_us"].is_null());
    assert!(t.slots.is_empty());
}

#[test]
fn skip_counts_expired_cues_and_nearest_deadline_survives_capacity() {
    let mut t = bound();
    for id in (2..=33).rev() {
        run(&mut t, cue(id, id as i64 * 10, id as i64 * 10 + 5, "后来"));
    }
    let added = run(&mut t, cue(1, 10, 15, "最早"));
    assert_eq!(added["evicted"], 1);
    assert_eq!(run(&mut t, clock(1, 12))["visible"]["id"], 1);
    let after_jump = run(&mut t, clock(2, 1_000_000));
    assert_eq!(after_jump["expired"], 31);
    assert!(after_jump["visible"].is_null());
    assert!(t.slots.is_empty());
}

#[test]
fn forced_cut_waits_for_a_safe_boundary_and_preserves_partial_clusters() {
    assert_eq!(common_phrase("Dr. Li", "Dr. Lin", 0, 110_000), "");
    assert_eq!(
        common_phrase("第一句。后面", "第一句。明天", 0, 110_000),
        "第一句。"
    );
    assert_eq!(
        common_phrase("Alice is working", "Alice is reading", 500, 1_000_000),
        "Alice is"
    );
    assert_eq!(
        common_phrase("Alice is working", "Alice is reading", 0, 2_500_000),
        "Alice is"
    );
    assert_eq!(common_phrase("比分是 3:2", "比分是 3:1", 0, 1_000_000), "");
    assert_eq!(
        common_phrase("still e\u{301}", "still e\u{302}", 500, 800_000),
        "still"
    );
    let t = Text::prepare("这是第一句。接下来呢？").unwrap();
    assert!(t.phrases.contains(&6));
}

#[test]
fn stale_correction_cannot_flash_before_an_upcoming_line() {
    let mut t = bound();
    run(&mut t, clock(1, 0));
    run(&mut t, cue(1, 0, 5_000_000, "原始"));
    run(&mut t, cue(2, 1_000_000, 2_000_000, "下一句"));
    run(&mut t, clock(2, 950_000));
    let mut revision = cue(1, 0, 5_000_000, "修改");
    revision["revision"] = json!(2);
    revision["min_read_us"] = json!(600_000);
    let result = run(&mut t, revision);
    assert_eq!(result["status"], "unreadable");
    assert_eq!(result["visible"]["body"], "原始");
    assert_eq!(result["next_us"], 1_000_000);
}

#[test]
fn speaker_and_language_cannot_change_under_an_existing_id() {
    let mut t = bound();
    let mut a = cue(1, 0, 1_000_000, "现场");
    a["speaker"] = json!(1);
    run(&mut t, a.clone());
    a["revision"] = json!(2);
    a["speaker"] = json!(2);
    assert_eq!(send(&mut t, B, a.clone()), Err("invalidRevision"));
    a["speaker"] = json!(1);
    a["language"] = json!("en");
    assert_eq!(send(&mut t, B, a), Err("invalidRevision"));
}

#[test]
fn bidi_marks_must_not_hide_dangling_punctuation() {
    for body in ["\u{200f}，下一位", "开头（\u{2069}", "\u{feff}。错误"] {
        assert!(Text::prepare(body).is_none());
    }
    let rtl = "\u{2067}مرحبا ١٢٣\u{2069}";
    assert_eq!(Text::prepare(rtl).unwrap().body, rtl);
}

#[test]
fn identical_events_have_deterministic_results_and_locked_revisions_do_not_regress() {
    let replay = || {
        let mut t = bound();
        let mut frames = vec![run(&mut t, clock(1, 0))];
        for (r, body) in [(1, "原文"), (2, "更正"), (4, "又改"), (3, "更正内容")] {
            let mut c = cue(10, 0, 2_000_000, body);
            c["revision"] = json!(r);
            frames.push(run(&mut t, c));
        }
        assert_eq!(frames[3]["status"], "locked");
        assert_eq!(frames[4]["status"], "superseded");
        assert_eq!(frames[4]["visible"]["body"], "更正");
        frames
    };
    assert_eq!(replay(), replay());
}

#[test]
fn current_text_keeps_authored_order_and_clears_without_fake_end_times() {
    let mut t = bound();
    let event = |sequence, text: &str| {
        json!({"action":"snapshot","sequence":sequence,
        "primary":{"language":"zh","text":text}})
    };
    let a = run(&mut t, event(1, "Not over yet.\n比赛还没结束。"));
    assert_eq!(a["rows"][0]["body"], "Not over yet.");
    let b = run(&mut t, event(2, "比赛还没结束。\nNot over yet."));
    assert_eq!(b["rows"][0]["body"], "比赛还没结束。");
    assert_eq!(
        run(&mut t, event(3, "他赢了\n，真的吗？"))["rows"][0]["body"],
        "他赢了，真的吗？"
    );
    assert_eq!(
        run(&mut t, json!({"action":"snapshot","sequence":4}))["rows"],
        json!([])
    );
    assert_eq!(send(&mut t, B, event(2, "旧句")), Err("staleSubtitle"));
    assert_eq!(send(&mut t, B, clock(1, 0)), Err("invalidSubtitleMode"));
    let next = Binding {
        generation: 2,
        source_revision: 11,
        ..B
    };
    send(&mut t, next, json!({"action":"bind","continuous":true})).unwrap();
    let latest = event(1, "还没结束。\nIt’s not over.");
    assert_eq!(
        send(&mut t, next, latest).unwrap()["rows"][0]["body"],
        "还没结束。"
    );
    assert_eq!(send(&mut t, B, event(5, "旧句")), Err("staleSubtitle"));
}

#[test]
fn hard_breaks_rejoin_punctuation_but_keep_word_boundaries() {
    for (raw, expected) in [
        ("他问：“\r\n真的吗？\n”", "他问：“真的吗？”"),
        ("why\n  now\n?", "why now?"),
        ("（\u{2028}第 2 场\u{2029}）", "（第 2 场）"),
    ] {
        assert_eq!(Text::prepare(raw).unwrap().body, expected);
    }
}

#[test]
fn two_tracks_pair_only_during_an_unambiguous_overlap() {
    let mut t = bound();
    let track = |text: &str, language: &str, start, end| json!({"text":text,"language":language,"start_us":start,"end_us":end});
    let zh = track("开场。", "zh", 0, 100);
    let en = track("Start.", "en", 0, 50);
    let more = track("Now.", "en", 50, 150);
    let at = |time, choices: Value| {
        json!({"action":"snapshot","sequence":time,"position_us":time,
        "primary":zh,"secondary":choices})
    };
    assert_eq!(
        run(&mut t, at(1, json!([en, more])))["rows"][1]["body"],
        "Start."
    );
    assert_eq!(
        run(&mut t, at(50, json!([en, more])))["rows"][1]["body"],
        "Now."
    );
    assert_eq!(
        run(&mut t, at(51, json!([more, more])))["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    for (time, language) in [(52, "ZH-Hans"), (53, "zho"), (54, "und")] {
        let other = track("同语种或未知。", language, 0, 100);
        assert_eq!(
            run(&mut t, at(time, json!([other])))["rows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    assert_eq!(run(&mut t, at(100, json!([more])))["rows"], json!([]));
}

#[test]
fn android_offsets_do_not_cut_surrogate_pairs_or_graphemes() {
    let mut t = bound();
    let text = "家👨‍👩‍👧‍👦团聚了。";
    let r = run(
        &mut t,
        json!({"action":"snapshot","sequence":1,"primary":{"text":text,"language":"zh"}}),
    );
    let row = &r["rows"][0];
    let cuts = row["breaks"].as_array().unwrap();
    assert!(!cuts.is_empty());
    for (i, cut) in cuts.iter().enumerate() {
        let prefix = text
            .graphemes(true)
            .take(cut.as_u64().unwrap() as usize)
            .collect::<String>();
        assert_eq!(row["utf16"][i], prefix.encode_utf16().count());
    }
}

#[test]
fn independent_hls_tracks_follow_mapped_active_ranges_and_clear() {
    let src=json!({"revision":10,"epoch":1,"anchor_us":500000,"anchor_ticks":90000,
        "tracks":[{"name":"ZH","language":"zh-Hans","url":"https://example.org/v/zh.m3u8","forced":false},
        {"name":"EN","language":"en","url":"https://example.org/v/en.m3u8","forced":false},
        {"name":"Forced","language":"en","url":"https://example.org/v/forced.m3u8","forced":true}]}).to_string();
    assert_eq!(
        hls::options(&src).unwrap()["caption_names"],
        json!(["ZH", "EN", "ZH + EN"])
    );
    let mut t = bound();
    run(&mut t, json!({"action":"renditions","source":src}));
    let poll = |pos, results: Value| json!({"action":"poll","now_ms":123,"position_us":pos,"completed":results});
    let plans = run(&mut t, poll(0, json!([])));
    assert_eq!(plans["caption_fetch"].as_array().unwrap().len(), 2);
    let list = |id, url: &str| json!({"id":id,"body":format!("#EXTM3U\n#EXT-X-TARGETDURATION:8\n#EXTINF:8,\nold.vtt\n#EXT-X-DISCONTINUITY\n#EXTINF:8,\n{url}\n#EXT-X-ENDLIST\n")});
    let seg = run(
        &mut t,
        poll(0, json!([list(1, "zh.vtt"), list(2, "en.vtt")])),
    );
    assert_eq!(
        seg["caption_fetch"][0]["url"],
        "https://example.org/v/zh.vtt"
    );
    let doc = |id, end, text: &str| json!({"id":id,"body":format!("WEBVTT\nX-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:90000\n\n1\n00:00.000 --> 00:0{end}.000 align:center\n{text}\n")});
    let a = run(
        &mut t,
        poll(
            500000,
            json!([doc(3, 4, "开场。"), doc(4, 1, "<i>Go!</i>")]),
        ),
    );
    assert_eq!(a["rows"][1]["body"], "Go!");
    assert_eq!(a["rows"][0]["body"], "开场。");
    let b = run(&mut t, poll(1500000, json!([])));
    assert_eq!(b["rows"][0]["body"], "开场。");
    assert_eq!(b["rows"].as_array().unwrap().len(), 1);
    assert_eq!(run(&mut t, poll(4500000, json!([])))["rows"], json!([]));
    run(&mut t, json!({"action":"close"}));
    assert_eq!(send(&mut t, B, poll(0, json!([]))), Err("staleSubtitle"));
}

#[test]
fn live_hls_refresh_skips_repeated_segments_and_foreign_renditions() {
    let raw = json!({"revision":10, "epoch":1, "anchor_us":0, "anchor_ticks":0, "tracks":[
        {"name":"Chinese","language":"zh","url":"https://example.org/live/zh.m3u8","forced":false}
    ]})
    .to_string();
    let binding = Binding { track: 0, ..B };
    let mut t = Timeline::default();
    send(&mut t, binding, json!({"action":"bind"})).unwrap();
    send(&mut t, binding, json!({"action":"renditions","source":raw})).unwrap();
    let mut poll = |ms: u64, replies: Value| {
        send(
            &mut t,
            binding,
            json!({"action":"poll","position_us":ms*1000,"now_ms":ms,
            "completed":replies}),
        )
        .unwrap()
    };
    let list = |extra: &str| {
        format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-DISCONTINUITY-SEQUENCE:1\n#EXTINF:2,\na.vtt\n{extra}"
        )
    };
    let cue = "WEBVTT\n\n00:00.100 --> 00:03.000\n开赛。";
    let reply = |id, text: &str| json!([{"id":id,"body":text}]);
    assert_eq!(poll(0, json!([]))["caption_fetch"][0]["id"], 1);
    assert_eq!(poll(1, reply(1, &list("")))["caption_fetch"][0]["id"], 2);
    assert_eq!(poll(100, reply(2, cue))["rows"][0]["body"], "开赛。");
    assert_eq!(poll(1001, json!([]))["caption_fetch"][0]["id"], 3);
    let next = poll(1002, reply(3, &list("#EXTINF:2,\nb.vtt")));
    assert_eq!(
        next["caption_fetch"][0]["url"],
        "https://example.org/live/b.vtt"
    );
    assert_eq!(
        poll(1100, reply(4, cue))["rows"].as_array().unwrap().len(),
        1
    );
    assert_eq!(poll(2002, json!([]))["caption_fetch"][0]["id"], 5);
    let blocked = poll(2003, reply(5, &list("#EXTINF:2,\n//elsewhere.test/c.vtt")));
    assert_eq!(blocked["caption_fetch"], json!([]));
    assert_eq!(poll(3000, json!([]))["rows"], json!([]));
}

#[test]
fn speech_rows_are_gated_by_render_time_and_cleared_on_rebind() {
    let mut t = bound();
    let mut event = cue(1, 500_000, 2_000_000, "欢迎收看今天的新闻。");
    event["stage"] = json!("final");
    run(&mut t, event.clone());
    assert_eq!(run(&mut t, clock(1, 499_999))["rows"], json!([]));
    let rows = run(&mut t, clock(2, 500_000));
    assert_eq!(rows["rows"][0]["body"], event["text"]);
    assert!(rows["rows"][0]["utf16"].is_array());
    assert_eq!(run(&mut t, clock(3, 5_000_000))["rows"], json!([]));
    let next = Binding { generation: 2, ..B };
    let rebound = send(&mut t, next, json!({"action":"bind"})).unwrap();
    assert_eq!(rebound["rows"], json!([]));
    assert_eq!(send(&mut t, B, event), Err("staleSubtitle"));
}

fn utterance(id: u64, start: i64, end: i64, text: &str) -> Value {
    let mut c = cue(id, start, end, text);
    c["action"] = json!("speech");
    c["stage"] = json!("final");
    c
}

#[test]
fn late_final_has_bounded_reading_time_without_moving_audio_or_blocking_the_next_line() {
    let mut t = bound();
    run(&mut t, clock(1, 2_500_000));
    let first = run(&mut t, utterance(1, 0, 1_000_000, "第一句。"));
    assert_eq!(first["speech_end_us"], 1_000_000);
    assert_eq!(first["next_us"], 3_150_000);
    run(&mut t, utterance(2, 1_000_000, 5_000_000, "第二句。"));
    assert_eq!(run(&mut t, clock(2, 5_000_000))["visible"]["id"], 2);
    assert!(run(&mut t, clock(3, 8_000_000))["visible"].is_null());
}

#[test]
fn live_final_takes_over_when_playable_without_extending_the_previous_line() {
    for second_end in [1_100_000, 2_000_000] {
        let mut t = bound();
        run(&mut t, utterance(1, 0, 1_000_000, "One."));
        let first = run(&mut t, clock(1, 1_000_000));
        assert_eq!(first["next_us"], 1_650_000);
        let queued = run(&mut t, utterance(2, 1_000_000, second_end, "Two."));
        let until = second_end.min(1_650_000);
        assert_eq!(queued["next_us"], until);
        assert_eq!(run(&mut t, clock(2, until - 1))["visible"]["id"], 1);
        if until < second_end {
            assert_eq!(run(&mut t, clock(3, until))["rows"], json!([]));
        }
        assert_eq!(run(&mut t, clock(4, second_end))["visible"]["id"], 2);
    }
}

#[test]
fn dense_recognition_burst_replaces_one_sentence_at_a_time() {
    let mut t = bound();
    run(&mut t, utterance(1, 0, 1_000_000, "第一句。"));
    run(&mut t, utterance(2, 1_000_000, 1_200_000, "第二句。"));
    run(&mut t, utterance(3, 1_200_000, 1_400_000, "第三句。"));
    for (sequence, position, id, end, wake) in [
        (1, 1_400_000, 1, 1_000_000, 1_800_000),
        (2, 1_799_999, 1, 1_000_000, 1_800_000),
        (3, 1_800_000, 2, 1_200_000, 2_200_000),
        (4, 2_200_000, 3, 1_400_000, 2_850_000),
    ] {
        let shown = run(&mut t, clock(sequence, position));
        assert_eq!(shown["visible"]["id"], id);
        assert_eq!(shown["speech_end_us"], end);
        assert_eq!(shown["next_us"], wake);
        assert_eq!(shown["rows"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn overdue_recognition_burst_drops_its_stale_head() {
    let mut t = bound();
    run(&mut t, utterance(1, 0, 1_000_000, "旧句子。"));
    run(&mut t, utterance(2, 1_000_000, 2_500_000, "当前句子。"));
    let shown = run(&mut t, clock(1, 2_600_000));
    assert_eq!(shown["visible"]["id"], 2);
    assert_eq!(shown["expired"], 1);
}

#[test]
fn expired_or_queued_speech_cannot_acquire_a_new_reading_window() {
    let mut t = bound();
    run(&mut t, clock(1, 2_500_001));
    let mut late = utterance(1, 0, 1_000_000, "旧句。");
    late["speech_read_until"] = json!(10_000_000);
    assert!(run(&mut t, late)["visible"].is_null());
    run(&mut t, utterance(2, 1_000_000, 6_000_000, "提前到达。"));
    assert!(run(&mut t, clock(2, 9_100_000))["visible"].is_null());
}

#[test]
fn recognition_waits_for_its_audio_even_if_tap_runs_ahead() {
    let mut t = bound();
    run(&mut t, utterance(1, 0, 1_000_000, "先到的字。"));
    let early = run(&mut t, clock(1, 999_999));
    assert_eq!(early["next_us"], 1_000_000);
    assert!(early["rows"].as_array().unwrap().is_empty());
    let mut pause = clock(2, 1_000_000);
    pause["running"] = json!(false);
    assert!(run(&mut t, pause)["visible"].is_null());
    let visible = run(&mut t, clock(3, 1_000_000));
    assert_eq!(visible["speech_end_us"], 1_000_000);
    let later = utterance(2, 1_000_000, 2_000_000, "下一句话。");
    assert_eq!(run(&mut t, later)["visible"]["id"], 1);
    assert_eq!(run(&mut t, clock(4, 2_000_000))["visible"]["id"], 2);
    assert!(run(&mut t, clock(5, 5_000_000))["visible"].is_null());
}

#[test]
fn skipped_interims_do_not_discard_the_longer_final_utterance() {
    let mut t = bound();
    let mut partial = utterance(1, 0, 1_500_000, "这是草稿");
    partial["stage"] = json!("partial");
    run(&mut t, partial);
    run(&mut t, clock(1, 1_500_000));
    assert!(run(&mut t, clock(2, 4_600_000))["visible"].is_null());
    let mut final_line = utterance(1, 0, 6_000_000, "这是一句完整的新闻。");
    final_line["revision"] = json!(2);
    let mut unrelated = final_line.clone();
    unrelated["id"] = json!(2);
    run(&mut t, unrelated);
    assert!(run(&mut t, clock(3, 6_000_000))["visible"].is_null());
    assert_eq!(
        run(&mut t, final_line.clone())["rows"][0]["body"],
        final_line["text"]
    );
    run(&mut t, clock(4, 9_000_000));
    final_line["revision"] = json!(3);
    final_line["end_us"] = json!(9_000_000);
    assert!(run(&mut t, final_line)["visible"].is_null());
}

#[test]
fn pending_speech_is_bounded_and_never_crosses_a_rebind() {
    let mut t = bound();
    for i in 1..=MAX_CUES {
        run(&mut t, utterance(i as u64, 0, 1_000_000, "未播放"));
    }
    assert_eq!(
        send(&mut t, B, utterance(65, 0, 2_000_000, "满")),
        Err("subtitleQueueFull")
    );
    let b = Binding { generation: 2, ..B };
    send(&mut t, b, json!({"action":"bind"})).unwrap();
    assert!(send(&mut t, b, clock(1, 1_000_000)).unwrap()["visible"].is_null());
    assert_eq!(
        send(&mut t, B, utterance(1, 0, 1_000_000, "迟到")),
        Err("staleSubtitle")
    );
}

#[test]
fn only_trim_matching_text_across_overlapping_audio() {
    let mut t = bound();
    run(&mut t, utterance(1, 0, 6_000_000, "欢迎收看新闻。"));
    run(
        &mut t,
        utterance(2, 5_400_000, 7_000_000, "新闻，下面是天气。"),
    );
    run(&mut t, utterance(3, 7_000_000, 8_000_000, "天气预报。"));
    assert_eq!(
        run(&mut t, clock(1, 7_000_000))["rows"][0]["body"],
        "下面是天气。"
    );
    assert_eq!(
        run(&mut t, clock(2, 8_000_000))["rows"][0]["body"],
        "天气预报。"
    );
    assert_eq!(
        text::without_overlap("this is the news.", "the news today"),
        "today"
    );
    assert_eq!(
        text::without_overlap("the news", "the newspaper"),
        "the newspaper"
    );
}

fn translate(generation: u64, target: &str, layout: &str) -> Value {
    json!({"action":"translate","generation":generation,"target":target,"layout":layout})
}

// The mock is confined to tests. The production adapter never manufactures
// translations or submits private text to a network service.
fn mock_reply(frame: &Value, text: &str) -> Value {
    let job = &frame["translation_job"];
    assert!(job["ticket"].is_u64());
    json!({"action":"translated","generation":job["generation"],"ticket":job["ticket"],
           "complete":true,"text":text})
}

fn joined_timeline(enabled: bool, now: i64) -> Timeline {
    let mut t = bound();
    let mut cfg = translate(1, "zh-Hans", "translatedOnly");
    cfg["eager"] = json!(true);
    cfg["joined_speech"] = json!(enabled);
    run(&mut t, cfg);
    run(&mut t, clock(1, now));
    t
}

fn joined_part(id: u64, lang: &str, text: &str) -> Value {
    let start = 3_000_000 + id as i64 * 2_000_000;
    let mut event = cue(id, start, start + 2_000_000, text);
    event["stage"] = json!("final");
    event["language"] = json!(lang);
    event
}

#[test]
fn preview_publishes_both_rows_on_the_audio_clock_across_languages_and_services() {
    for language in ["es", "ja", "fr", "de", "en"] {
        for local in [true, false] {
            let mut t = bound();
            let mut cfg = translate(1, "it", "bilingual");
            cfg["eager"] = json!(true);
            cfg["fallback"] = json!(true);
            cfg["joined_speech"] = json!(local);
            cfg["readonly_speech"] = json!(local);
            run(&mut t, cfg);
            run(&mut t, clock(1, 1_000_000));
            let job = run(&mut t, joined_part(1, language, "Test."));
            run(&mut t, mock_reply(&job, "Prova."));
            assert_eq!(run(&mut t, clock(2, 4_999_999))["rows"], json!([]));
            let frame = run(&mut t, clock(3, 5_000_000));
            assert_eq!(frame["rows"][0]["body"], "Test.");
            assert_eq!(frame["rows"][1]["body"], "Prova.");
        }
    }
}

#[test]
fn joined_speech_keeps_first_request_and_assigns_clean_phrases_to_original_slots() {
    for (lang, a, b, expected) in [
        (
            "ja",
            "今日の会議は、",
            "午後に始まります。",
            "今日の会議は、午後に始まります。",
        ),
        (
            "en",
            "The meeting will start in the",
            "afternoon today.",
            "The meeting will start in the afternoon today.",
        ),
    ] {
        let mut t = joined_timeline(true, 1_000_000);
        let first = run(&mut t, joined_part(1, lang, a));
        assert_eq!(first["translation_job"]["text"], a);
        let waiting = run(&mut t, joined_part(2, lang, b));
        assert_eq!(waiting["translation_job"], first["translation_job"]);
        let pair = run(&mut t, mock_reply(&first, "会议即将开始。"));
        assert_eq!(pair["translation_job"]["text"], expected);
        assert_eq!(
            run(&mut t, clock(2, 2_000_000))["translation_job"],
            pair["translation_job"]
        );
        let reply = run(&mut t, mock_reply(&pair, "今天的会议，下午开始。"));
        assert_eq!(reply["status"], "queued");
        assert!(reply["translation_job"].is_null());
        let first = run(&mut t, clock(3, 5_000_000));
        assert_eq!(first["rows"][0]["body"], "今天的会议，");
        assert_eq!(first["next_us"], 7_000_000);
        let second = run(&mut t, clock(4, 7_000_000));
        assert_eq!(second["rows"][0]["body"], "下午开始。");
        assert_eq!(second["translation_id"], first["translation_id"]);
        assert_eq!(run(&mut t, clock(5, 9_000_000))["rows"], json!([]));
    }
}

#[test]
fn joined_speech_never_rewrites_visible_or_invalidates_fallback() {
    for late in [false, true] {
        let mut t = joined_timeline(true, 1_000_000);
        let first = run(
            &mut t,
            joined_part(1, "en", "He was standing at the station."),
        );
        run(&mut t, mock_reply(&first, "他站在车站。"));
        let pair = run(&mut t, joined_part(2, "en", "with his luggage."));
        assert_eq!(
            pair["translation_job"]["text"],
            "He was standing at the station with his luggage."
        );
        if late {
            assert_eq!(
                run(&mut t, clock(2, 5_000_000))["rows"][0]["body"],
                "他站在车站。"
            );
        }
        let retry = run(
            &mut t,
            mock_reply(
                &pair,
                if late {
                    "他带着行李站在车站。"
                } else {
                    "。"
                },
            ),
        );
        assert_eq!(retry["status"], "rejected");
        assert_eq!(retry["translation_job"]["text"], "with his luggage.");
        assert!(
            retry["translation_job"]["ticket"].as_u64()
                > pair["translation_job"]["ticket"].as_u64()
        );
        assert_eq!(
            send(&mut t, B, mock_reply(&pair, "重复回包。")),
            Err("staleTranslation")
        );
        run(&mut t, mock_reply(&retry, "带着行李。"));
        assert_eq!(
            run(&mut t, clock(3, 5_100_000))["rows"][0]["body"],
            "他站在车站。"
        );
        assert_eq!(
            run(&mut t, clock(4, 7_100_000))["rows"][0]["body"],
            "带着行李。"
        );
    }
}

#[test]
fn joined_speech_requires_early_local_continuation_on_the_same_axis() {
    for case in [
        "disabled", "late", "speaker", "language", "pause", "sentence", "gap", "rebind",
    ] {
        let mut t = joined_timeline(
            case != "disabled",
            if case == "late" { 4_000_000 } else { 1_000_000 },
        );
        let mut a = joined_part(1, "en", "Prices rose in the");
        let mut b = joined_part(2, "en", "first quarter.");
        match case {
            "speaker" => b["speaker"] = json!(7),
            "language" => b["language"] = json!("ja"),
            "pause" => a["pause_ms"] = json!(1000),
            "sentence" => {
                a["text"] = json!("Markets closed.");
                b["text"] = json!("Trading resumed.");
            }
            "gap" => b["start_us"] = json!(8_500_000),
            _ => {}
        }
        let req = run(&mut t, a);
        run(&mut t, mock_reply(&req, "价格上升。"));
        let job = run(&mut t, b.clone());
        if case == "rebind" {
            assert_eq!(
                job["translation_job"]["text"],
                "Prices rose in the first quarter."
            );
            let other = Binding { generation: 2, ..B };
            send(&mut t, other, json!({"action":"bind"})).unwrap();
            assert_eq!(
                send(&mut t, B, mock_reply(&job, "第一季度价格上涨。")),
                Err("staleSubtitle")
            );
        } else {
            assert_eq!(job["translation_job"]["text"], b["text"], "{case}");
        }
    }
}

#[test]
fn translation_two_directions_same_clock_and_layout_change_without_resubmission() {
    for (source, target, original, translation) in [
        ("zh-Hans", "en", "还剩 5 分钟。", "5 minutes left."),
        ("en", "zh-Hans", "5 minutes left.", "还剩 5 分钟。"),
    ] {
        let mut t = bound();
        run(&mut t, translate(1, target, "bilingual"));
        let mut line = cue(1, 2_000_000, 5_000_000, original);
        line["language"] = json!(source);
        run(&mut t, line);
        assert!(run(&mut t, clock(1, 1_999_999))["translation_job"].is_null());
        let first = run(&mut t, clock(2, 2_000_000));
        assert_eq!(first["translation_job"]["source"], source);
        assert_eq!(first["translation_job"]["target"], target);
        assert_eq!(first["reserved_rows"], 2);
        assert_eq!(first["rows"], json!([]));
        let reply = mock_reply(&first, translation);
        assert_eq!(run(&mut t, reply.clone())["status"], "queued");
        assert_eq!(send(&mut t, B, reply), Err("staleTranslation"));
        let shown = run(&mut t, clock(3, 2_100_000));
        assert_eq!(shown["rows"][0]["body"], original);
        assert_eq!(shown["rows"][1]["body"], translation);
        assert_eq!(shown["next_us"], 5_000_000);
        let only = run(
            &mut t,
            json!({"action":"translationLayout","generation":1,"layout":"translatedOnly"}),
        );
        assert!(only["translation_job"].is_null());
        assert_eq!(only["rows"].as_array().unwrap().len(), 1);
        assert_eq!(only["rows"][0]["body"], translation);
        assert_eq!(run(&mut t, clock(4, 5_000_000))["rows"], json!([]));
    }
}

#[test]
fn translation_stale_reply_and_revision_never_cross_a_sentence_or_reconfiguration() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "bilingual"));
    run(&mut t, cue(1, 0, 3_000_000, "比分 1 比 0。"));
    run(&mut t, cue(2, 3_000_000, 5_000_000, "结束。"));
    let first = run(&mut t, clock(1, 0));
    let mut updated = cue(1, 0, 3_000_000, "比分 2 比 0。");
    updated["revision"] = json!(2);
    let second = run(&mut t, updated);
    assert_eq!(
        send(&mut t, B, mock_reply(&first, "Score 1 to 0.")),
        Err("staleTranslation")
    );
    let third = run(&mut t, translate(2, "en", "bilingual"));
    assert_eq!(
        send(&mut t, B, mock_reply(&second, "Score 2 to 0.")),
        Err("staleTranslation")
    );
    run(&mut t, mock_reply(&third, "Score 2 to 0."));
    let next = run(&mut t, clock(2, 3_000_000));
    assert_eq!(next["rows"], json!([]));
    assert_eq!(next["translation_job"]["text"], next["visible"]["body"]);
    assert_eq!(next["reserved_rows"], 2);
    run(
        &mut t,
        json!({"action":"translate","generation":3,"target":null,"layout":"bilingual"}),
    );
    assert_eq!(
        send(&mut t, B, mock_reply(&next, "Finished.")),
        Err("staleTranslation")
    );
    assert_eq!(
        send(&mut t, B, translate(1, "en", "translatedOnly")),
        Err("staleTranslation")
    );
}

#[test]
fn translation_rejects_late_finals_and_honors_fallback() {
    for fallback in [false, true] {
        let mut t = bound();
        let mut setup = translate(1, "en", "translatedOnly");
        setup["fallback"] = json!(fallback);
        run(&mut t, setup);
        run(
            &mut t,
            utterance(1, 0, 2_000_000, "\u{8fdb}\u{4e86}2\u{4e2a}\u{7403}\u{3002}"),
        );
        let first = run(&mut t, clock(1, 2_000_000));
        assert_eq!(first["rows"], json!([]));
        assert_eq!(
            run(&mut t, mock_reply(&first, "。"))["status"],
            "rejected"
        );
        let shown = run(&mut t, clock(2, 2_100_000));
        assert_eq!(
            shown["rows"].as_array().unwrap().len(),
            usize::from(fallback)
        );
        let again = run(&mut t, translate(2, "en", "bilingual"));
        run(&mut t, mock_reply(&again, "2 goals."));
        let late = run(&mut t, clock(3, 3_400_000));
        assert_eq!(late["rows"].as_array().unwrap().len(), 1);
        assert_eq!(
            late["rows"][0]["body"],
            "\u{8fdb}\u{4e86}2\u{4e2a}\u{7403}\u{3002}"
        );
    }
}

#[test]
fn negation_mismatch_logs_warning_without_blocking_display() {
    let mut t = bound();
    let mut setup = translate(1, "en", "translatedOnly");
    setup["fallback"] = json!(false);
    run(&mut t, setup);
    run(
        &mut t,
        utterance(1, 0, 2_000_000, "\u{6ca1}\u{6709}\u{8fdb}\u{7403}\u{3002}"),
    );
    let first = run(&mut t, clock(1, 2_000_000));
    let reply = run(&mut t, mock_reply(&first, "Goal."));
    assert_eq!(reply["status"], "queued");
    assert_eq!(reply["translation_warning"], "negation");
    let shown = run(&mut t, clock(2, 2_100_000));
    assert_eq!(shown["rows"][0]["body"], "Goal.");
}

fn short_speech_with_translation(fallback: bool) -> (Timeline, Value) {
    let mut t = bound();
    let mut config = translate(1, "fr", "translatedOnly");
    config["eager"] = json!(true);
    config["fallback"] = json!(fallback);
    run(&mut t, config);
    run(&mut t, clock(1, 0));
    let mut line = cue(1, 1_000_000, 1_110_000, "Good morning.");
    line["language"] = json!("en");
    line["stage"] = json!("final");
    let request = run(&mut t, line);
    assert_eq!(request["rows"], json!([]));
    (t, request)
}

#[test]
fn short_speech_waits_before_fallback_and_rejects_expired_reply() {
    for fallback in [false, true] {
        let (mut t, request) = short_speech_with_translation(fallback);
        for tick in 0..=24 {
            let now = 1_000_001 + tick * 33_000;
            let shown = run(&mut t, clock(2 + tick as u64, now));
            if fallback && (1_467_000..1_750_000).contains(&now) {
                assert_eq!(shown["rows"][0]["body"], "Good morning.");
                assert_eq!(shown["speech_end_us"], 1_110_000);
                assert_eq!(shown["speech_visible_until_us"], 1_750_000);
                assert!(shown["translation_id"].is_null());
            } else {
                assert_eq!(shown["rows"], json!([]));
            }
        }
        assert_eq!(
            send(&mut t, B, mock_reply(&request, "Bonjour.")),
            Err("staleTranslation")
        );
    }
}

#[test]
fn short_speech_publishes_only_while_readable_and_retains_original_for_ui() {
    for (now, translated) in [(1_100_000, true), (1_500_000, true), (1_710_000, false)] {
        let (mut t, request) = short_speech_with_translation(true);
        let first = run(&mut t, clock(2, 1_000_000));
        assert_eq!(first["rows"], json!([]));
        run(&mut t, mock_reply(&request, "Bonjour."));
        let next = run(&mut t, clock(3, now));
        assert_eq!(next["rows"].as_array().unwrap().len(), 1);
        if translated {
            assert_eq!(next["rows"][0]["body"], "Bonjour.");
            assert_eq!(next["translation_original"]["body"], "Good morning.");
            assert_eq!(next["translation_start_by"], 1_500_000);
        } else {
            assert_eq!(next["rows"][0]["body"], "Good morning.");
            assert!(next["translation_id"].is_null());
        }
        assert_eq!(run(&mut t, clock(4, 1_750_000))["rows"], json!([]));
    }
}

#[test]
fn readable_final_translation_can_replace_the_current_speech_fallback() {
    for layout in ["bilingual", "translatedOnly"] {
        let mut t = bound();
        let mut cfg = translate(1, "fr", layout);
        cfg["fallback"] = json!(true);
        cfg["eager"] = json!(true);
        run(&mut t, cfg);
        let mut line = cue(1, 1_000_000, 4_000_000, "Good morning.");
        line["language"] = json!("en");
        line["stage"] = json!("final");
        let request = run(&mut t, line);
        let pending = run(&mut t, clock(1, 1_000_000));
        assert_eq!(pending["rows"], json!([]));
        assert_eq!(pending["next_us"], 1_800_000);
        let fallback = run(&mut t, clock(2, 1_800_000));
        assert_eq!(fallback["rows"][0]["body"], "Good morning.");
        assert_ne!(pending["version"], fallback["version"]);
        run(&mut t, mock_reply(&request, "Bonjour."));
        let late = run(&mut t, clock(3, 1_900_000));
        let translated_row = usize::from(layout == "bilingual");
        assert_eq!(late["rows"][translated_row]["body"], "Bonjour.");
        assert_eq!(late["translation_id"], request["translation_job"]["ticket"]);

        let mut next = cue(2, 4_000_000, 5_000_000, "Next sentence.");
        next["language"] = json!("en");
        run(&mut t, next);
        let following = run(&mut t, clock(4, 4_000_000));
        assert_ne!(following["translation_id"], late["translation_id"]);
    }
}

#[test]
fn timed_continuation_translates_without_waiting_for_the_next_chunk() {
    let mut t = bound();
    let mut cfg = translate(1, "fr", "translatedOnly");
    cfg["eager"] = json!(true);
    cfg["joined_speech"] = json!(true);
    cfg["fallback"] = json!(true);
    run(&mut t, cfg);
    let mut first = cue(1, 1_000_000, 4_200_000, "The reply came from...");
    first["language"] = json!("en");
    first["stage"] = json!("final");
    first["continues"] = json!(true);
    let request = run(&mut t, first);
    assert_eq!(request["translation_job"]["text"], "The reply came from");
    run(&mut t, mock_reply(&request, "La réponse est venue de."));
    assert_eq!(
        run(&mut t, clock(1, 1_000_000))["rows"][0]["body"],
        "La réponse est venue de"
    );

    let mut next = cue(2, 4_200_000, 5_400_000, "another office.");
    next["language"] = json!("en");
    next["stage"] = json!("final");
    let request = run(&mut t, next);
    assert_eq!(request["translation_job"]["text"], "another office.");
    run(&mut t, mock_reply(&request, "un autre bureau."));
    assert_eq!(
        run(&mut t, clock(2, 4_200_000))["rows"][0]["body"],
        "un autre bureau."
    );
}

#[test]
fn returned_final_cannot_replace_speech_fallback_at_the_end_of_its_window() {
    let mut t = bound();
    let mut cfg = translate(1, "fr", "translatedOnly");
    cfg["fallback"] = json!(true);
    cfg["eager"] = json!(true);
    run(&mut t, cfg);
    let mut line = cue(1, 1_000_000, 4_000_000, "Good morning.");
    line["language"] = json!("en");
    line["stage"] = json!("final");
    let request = run(&mut t, line);
    run(&mut t, clock(1, 1_000_000));
    let fallback = run(&mut t, clock(2, 1_800_000));
    run(&mut t, clock(3, 3_700_000));
    run(&mut t, mock_reply(&request, "Bonjour."));
    let late = run(&mut t, clock(4, 3_750_000));
    assert_eq!(late["rows"], fallback["rows"]);
    assert!(late["translation_id"].is_null());
}

#[test]
fn short_speech_pending_hands_off_without_extending_or_overwriting_next_cue() {
    let (mut t, request) = short_speech_with_translation(true);
    let mut next = cue(2, 1_300_000, 2_500_000, "Welcome back.");
    next["stage"] = json!("final");
    next["language"] = json!("en");
    run(&mut t, next);
    assert_eq!(run(&mut t, clock(2, 1_000_000))["rows"], json!([]));
    assert_eq!(
        run(&mut t, clock(3, 1_299_999))["rows"][0]["body"],
        "Good morning."
    );
    let shown = run(&mut t, clock(4, 1_300_000));
    assert_eq!(shown["rows"][0]["body"], "Welcome back.");
    assert_eq!(shown["visible"]["body"], "Welcome back.");
    assert_eq!(
        send(&mut t, B, mock_reply(&request, "Bonjour.")),
        Err("staleTranslation")
    );
    assert_eq!(run(&mut t, clock(5, 1_350_000))["rows"], shown["rows"]);
    run(&mut t, mock_reply(&shown, "Bon retour."));
    let translated = run(&mut t, clock(6, 1_400_000));
    assert_eq!(translated["rows"][0]["body"], "Bon retour.");
    assert_ne!(translated["version"], shown["version"]);
}

#[test]
fn eager_handoff_shows_only_permitted_source_and_preserves_gaps() {
    for (layout, fallback, onset, direct) in [
        ("bilingual", false, 1_500_000, true),
        ("translatedOnly", false, 1_500_000, false),
        ("translatedOnly", true, 2_000_000, false),
    ] {
        let mut t = bound();
        let mut config = translate(1, "fr", layout);
        config["eager"] = json!(true);
        config["fallback"] = json!(fallback);
        run(&mut t, config);
        let line = |id, start, end, text: &str| {
            let mut event = cue(id, start, end, text);
            event["stage"] = json!("final");
            event["language"] = json!("en");
            event
        };
        let request = run(&mut t, line(1, 1_000_000, 1_200_000, "Hello."));
        run(&mut t, mock_reply(&request, "Bonjour."));
        let next = run(&mut t, line(2, onset, onset + 2_000_000, "Welcome back."));
        let first = run(&mut t, clock(1, 1_000_000));
        assert_eq!(first["next_us"], onset.min(1_750_000));
        if onset > 1_750_000 {
            assert_eq!(run(&mut t, clock(2, 1_750_000))["rows"], json!([]));
        }
        let shown = run(&mut t, clock(3, onset));
        if layout == "translatedOnly" && !fallback {
            // There is no new displayable text yet. The prior translation
            // has not reached its own natural end.
            assert_eq!(first["version"], shown["version"]);
            assert_eq!(shown["rows"][0]["body"], "Bonjour.");
        } else if direct {
            assert_ne!(first["version"], shown["version"]);
            assert_eq!(shown["rows"][0]["body"], "Welcome back.");
        } else {
            assert_eq!(shown["rows"], json!([]));
        }
        run(&mut t, mock_reply(&next, "Bon retour."));
        let translated = run(&mut t, clock(4, onset + 100_000));
        assert_ne!(translated["version"], shown["version"]);
        assert_eq!(
            translated["rows"][usize::from(layout == "bilingual")]["body"],
            "Bon retour."
        );
    }
}

#[test]
fn live_speech_cannot_carry_the_last_translation_like_an_authored_track() {
    for live in [true, false] {
        let mut t = bound();
        let mut config = translate(1, "fr", "translatedOnly");
        config["fallback"] = json!(true);
        run(&mut t, config);
        let line = |id, start, text: &str| {
            let mut event = cue(id, start, start + 1_000_000, text);
            event["language"] = json!("en");
            if live {
                event["action"] = json!("speech");
                event["stage"] = json!("final");
            }
            event
        };
        run(&mut t, line(1, 0, "Hello."));
        let start = if live { 1_000_000 } else { 0 };
        let first = run(&mut t, clock(1, start));
        run(&mut t, mock_reply(&first, "Bonjour."));
        let translated = run(&mut t, clock(2, start + 100_000));
        assert_eq!(translated["rows"][0]["body"], "Bonjour.");
        run(&mut t, line(2, 1_000_000, "Welcome back."));
        let next = run(&mut t, clock(3, start + 1_000_000));
        assert_eq!(next["translation_job"]["text"], "Welcome back.");
        if live {
            assert_eq!(next["rows"], json!([]));
        } else {
            assert_eq!(next["rows"], translated["rows"]);
        }
    }
}

#[test]
fn translation_live_reply_waits_for_playback_and_uses_the_original_deadline() {
    let mut t = bound();
    assert_eq!(
        send(&mut t, B, translate(1, "123", "translatedOnly")),
        Err("invalidTranslation")
    );
    run(&mut t, translate(1, "en", "translatedOnly"));
    run(&mut t, utterance(1, 0, 2_000_000, "没有进球。"));
    let first = run(&mut t, clock(1, 2_000_000));
    let mut paused = clock(2, 2_000_000);
    paused["running"] = json!(false);
    assert_eq!(run(&mut t, paused)["rows"], json!([]));
    let reply = run(&mut t, mock_reply(&first, "No goal."));
    assert!(reply["rows"].is_null());
    assert_eq!(reply["refresh_clock"], true);
    let resumed = run(&mut t, clock(3, 2_100_000));
    assert_eq!(resumed["rows"][0]["body"], "No goal.");
    assert_eq!(resumed["next_us"], first["next_us"]);
    assert_eq!(
        run(&mut t, clock(4, first["next_us"].as_i64().unwrap()))["rows"],
        json!([])
    );
}

#[test]
fn translation_multilingual_track_rejects_stray_punctuation_and_old_bindings() {
    for (source, line) in [
        ("ja", "今日のニュース。"),
        ("es", "Las noticias de hoy."),
        ("ko", "오늘의 뉴스입니다."),
    ] {
        let mut t = bound();
        run(&mut t, translate(1, "zh-Hans", "bilingual"));
        let mut track = cue(1, 0, 4_000_000, line);
        track["language"] = json!(source);
        run(&mut t, track);
        let first = run(&mut t, clock(1, 0));
        assert_eq!(first["translation_job"]["source"], source);
        assert_eq!(
            run(&mut t, mock_reply(&first, "，今天的新闻。"))["status"],
            "rejected"
        );
        let second = run(&mut t, translate(2, "zh-Hans", "bilingual"));
        run(&mut t, mock_reply(&second, "今天的新闻。"));
        let shown = run(&mut t, clock(2, 1_000_000));
        assert_eq!(shown["rows"][1]["body"], "今天的新闻。");
        let third = run(&mut t, translate(3, "en", "translatedOnly"));
        run(&mut t, json!({"action":"close"}));
        assert_eq!(
            send(&mut t, B, mock_reply(&third, "Today's news.")),
            Err("staleSubtitle")
        );
    }
}

#[test]
fn translation_native_repaint_uses_the_same_callback_but_clear_and_repeat_revoke_it() {
    let mut t = bound();
    run(&mut t, translate(1, "zh-Hans", "bilingual"));
    let snapshot = |sequence, callback, text: &str| {
        json!({"action":"snapshot","sequence":sequence,
        "callback":callback,"primary":{"language":"eng","text":text}})
    };
    let first = run(&mut t, snapshot(1, 1, "Good morning."));
    let repaint = run(&mut t, snapshot(2, 1, "Good morning."));
    assert_eq!(first["translation_job"], repaint["translation_job"]);
    run(&mut t, mock_reply(&first, "早上好。"));
    assert_eq!(
        run(&mut t, snapshot(3, 1, "Good morning."))["rows"][1]["body"],
        "早上好。"
    );
    let repeat = run(&mut t, snapshot(4, 2, "Good morning."));
    assert_eq!(repeat["rows"], json!([]));
    assert_eq!(repeat["translation_job"]["display_budget_ms"], 800);
    assert_ne!(first["translation_job"], repeat["translation_job"]);
    run(&mut t, snapshot(5, 3, ""));
    assert_eq!(
        send(&mut t, B, mock_reply(&repeat, "早上好。")),
        Err("staleTranslation")
    );
    let pair = run(&mut t, snapshot(6, 4, "早上好。\nGood morning."));
    assert_eq!(pair["rows"].as_array().unwrap().len(), 2);
    assert!(pair["translation_job"].is_null());
}

#[test]
fn translation_hls_poll_uses_cue_deadline_and_does_not_reuse_an_identical_successor() {
    let raw = json!({"revision":10,"epoch":1,"anchor_us":0,"anchor_ticks":0,"tracks":[
        {"name":"Chinese","language":"zh","url":"https://example.org/live/zh.m3u8","forced":false}
    ]})
    .to_string();
    let b = Binding { track: 0, ..B };
    let mut t = Timeline::default();
    let mut call = |event| send(&mut t, b, event).unwrap();
    call(json!({"action":"bind"}));
    call(json!({"action":"renditions","source":raw}));
    let mut config = translate(1, "en", "translatedOnly");
    config["fallback"] = json!(true);
    call(config);
    let poll = |ms: u64, completed: Value| json!({"action":"poll","position_us":ms*1000,"now_ms":ms,"completed":completed});
    call(poll(0, json!([])));
    call(poll(
        1,
        json!([{"id":1,"body":"#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-DISCONTINUITY-SEQUENCE:1\n#EXTINF:4,\na.vtt\n#EXT-X-ENDLIST\n"}]),
    ));
    let first = call(poll(
        110,
        json!([{"id":2,"body":"WEBVTT\n\n00:00.100 --> 00:02.000\n开赛。\n\n00:02.000 --> 00:04.000\n开赛。"}]),
    ));
    assert!(first["translation_job"].is_object());
    assert_eq!(first["rows"], json!([]));
    call(mock_reply(&first, "Kickoff."));
    assert_eq!(
        call(poll(1500, json!([])))["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let next = call(poll(2000, json!([])));
    assert_ne!(first["translation_job"], next["translation_job"]);
    call(mock_reply(&next, "Kickoff."));
    let shown = call(poll(2150, json!([])));
    assert_eq!(shown["rows"][0]["body"], "Kickoff.");
    assert_eq!(shown["translation_original"]["body"], "开赛。");
    assert_eq!(call(poll(4000, json!([])))["rows"], json!([]));
}

#[test]
fn translation_speech_push_reoffers_one_ticket_on_the_clock_and_drops_old_service() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "bilingual"));
    run(&mut t, clock(1, 2_000_000));
    let pushed = run(&mut t, utterance(1, 0, 2_000_000, "早上好。"));
    let first = run(&mut t, clock(2, 2_050_000));
    assert_eq!(first["translation_job"], pushed["translation_job"]);
    assert_eq!(first["translation_generation"], 1);
    assert_eq!(first["translation_layout"], "bilingual");
    let changed = run(&mut t, translate(2, "ja", "bilingual"));
    assert_eq!(changed["translation_generation"], 2);
    assert_eq!(changed["translation_layout"], "bilingual");
    assert_eq!(
        send(&mut t, B, mock_reply(&first, "Good morning.")),
        Err("staleTranslation")
    );
    run(&mut t, mock_reply(&changed, "おはようございます。"));
    run(
        &mut t,
        json!({"action":"translate","generation":3,"target":null,"layout":"bilingual"}),
    );
    let off = run(&mut t, clock(3, 2_300_000));
    assert!(off["translation_generation"].is_null());
    assert_eq!(off["rows"].as_array().unwrap().len(), 1);
    assert_eq!(off["rows"][0]["body"], "早上好。");
}

#[test]
fn translation_defaults_to_target_only_without_flashing_the_source() {
    for (source, target, original, translated) in [
        ("zh-Hans", "en", "早上好。", "Good morning."),
        ("en", "zh-Hans", "Good morning.", "早上好。"),
    ] {
        let mut t = bound();
        run(
            &mut t,
            json!({"action":"translate","generation":1,"target":target}),
        );
        let mut track = cue(1, 0, 4_000_000, original);
        track["language"] = json!(source);
        run(&mut t, track);
        let pending = run(&mut t, clock(1, 0));
        assert_eq!(pending["rows"], json!([]));
        assert_eq!(pending["translation_layout"], "translatedOnly");
        assert!(pending["reserved_rows"].is_null());
        run(&mut t, mock_reply(&pending, translated));
        let shown = run(&mut t, clock(2, 100_000));
        assert_eq!(shown["rows"].as_array().unwrap().len(), 1);
        assert_eq!(shown["rows"][0]["body"], translated);
        let pair = run(
            &mut t,
            json!({"action":"translationLayout","generation":1,"layout":"bilingual"}),
        );
        assert!(pair["translation_job"].is_null());
        assert_eq!(pair["rows"][0]["body"], original);
        assert_eq!(pair["rows"][1]["body"], translated);
    }
}

#[test]
fn translation_selects_only_the_requested_authored_language_and_keeps_original_first() {
    for (target, original, translated) in [
        ("zh-Hans", "Good morning.", "早上好。"),
        ("en", "早上好。", "Good morning."),
    ] {
        let mut t = bound();
        run(
            &mut t,
            json!({"action":"translate","generation":1,"target":target}),
        );
        let frame = |sequence| json!({"action":"snapshot","sequence":sequence,"primary":{"text":"早上好。\nGood morning.","language":"zh"}});
        let only = run(&mut t, frame(1));
        assert_eq!(only["rows"].as_array().unwrap().len(), 1);
        assert_eq!(only["rows"][0]["body"], translated);
        assert!(only["translation_job"].is_null());
        run(
            &mut t,
            json!({"action":"translationLayout","generation":1,"layout":"bilingual"}),
        );
        let pair = run(&mut t, frame(2));
        assert_eq!(pair["rows"][0]["body"], original);
        assert_eq!(pair["rows"][1]["body"], translated);
        assert!(pair["translation_job"].is_null());
    }
}

#[test]
fn translation_default_does_not_treat_a_wrapped_sentence_as_two_languages() {
    let mut t = bound();
    run(
        &mut t,
        json!({"action":"translate","generation":1,"target":"zh-Hans"}),
    );
    let snapshot = |sequence| {
        json!({"action":"snapshot","sequence":sequence,"callback":1,
        "primary":{"language":"en","text":"Good morning,\nwelcome back."}})
    };
    let pending = run(&mut t, snapshot(1));
    assert_eq!(pending["rows"], json!([]));
    run(&mut t, mock_reply(&pending, "早上好，欢迎回来。"));
    let shown = run(&mut t, snapshot(2));
    assert_eq!(shown["rows"].as_array().unwrap().len(), 1);
    assert_eq!(shown["rows"][0]["body"], "早上好，欢迎回来。");
}

#[test]
fn translation_keeps_same_language_aliases_without_dispatching() {
    for (source, target) in [
        ("chi", "zh-Hans"),
        ("zh-CN", "zh-Hans"),
        ("eng", "en"),
        ("jpn", "ja"),
    ] {
        let mut t = bound();
        run(
            &mut t,
            json!({"action":"translate","generation":1,"target":target}),
        );
        let frame = run(
            &mut t,
            json!({"action":"snapshot","sequence":1,"callback":1,
            "primary":{"language":source,"text":"2026"}}),
        );
        assert_eq!(frame["rows"][0]["body"], "2026");
        assert!(frame.get("translation_job").is_none());
    }
}

fn scheduled_english(vtt: &str) -> (Timeline, Binding, Value) {
    let raw = json!({"revision":10,"epoch":1,"anchor_us":0,"anchor_ticks":0,"tracks":[
        {"name":"English","language":"en","url":"https://example.org/en.m3u8","forced":false}
    ]})
    .to_string();
    let b = Binding { track: 0, ..B };
    let mut t = Timeline::default();
    let mut call = |event| send(&mut t, b, event).unwrap();
    call(json!({"action":"bind"}));
    call(json!({"action":"renditions","source":raw}));
    call(translate(1, "zh-Hans", "bilingual"));
    call(hls_tick(0));
    call(
        json!({"action":"poll","now_ms":1,"position_us":1000,"completed":[{"id":1,
        "body":"#EXTM3U\n#EXT-X-TARGETDURATION:8\n#EXT-X-DISCONTINUITY-SEQUENCE:1\n#EXTINF:8,\na.vtt\n#EXT-X-ENDLIST\n"}]}),
    );
    let first = call(json!({"action":"poll","now_ms":2,"position_us":2000,
        "completed":[{"id":2,"body":format!("WEBVTT\n\n{vtt}")}]}));
    (t, b, first)
}

fn hls_tick(us: u64) -> Value {
    json!({"action":"poll","now_ms":us/1000,"position_us":us})
}

#[test]
fn scheduled_translation_prepares_one_successor_without_publishing_early() {
    let (mut t, b, early) =
        scheduled_english("00:01.000 --> 00:02.000\nReady.\n\n00:02.000 --> 00:03.000\nGo.");
    let mut call = |event| send(&mut t, b, event).unwrap();
    assert_eq!(early["rows"], json!([]));
    assert_eq!(early["translation_job"]["text"], "Ready.");
    assert_eq!(
        call(hls_tick(700_000))["translation_job"],
        early["translation_job"]
    );
    call(mock_reply(&early, "准备。"));
    assert_eq!(call(hls_tick(999_999))["rows"], json!([]));
    let first = call(hls_tick(1_000_000));
    assert_eq!(first["rows"][1]["body"], "准备。");
    assert_eq!(first["translation_start_by"], 1_366_000);
    assert_eq!(first["caption_presentation_us"], 1_000_000);
    assert_eq!(first["translation_job"]["text"], "Go.");
    call(mock_reply(&first, "开始。"));
    assert_eq!(call(hls_tick(1_999_999))["rows"], first["rows"]);
    let second = call(hls_tick(2_000_000));
    assert_eq!(second["rows"][1]["body"], "开始。");
    assert_eq!(second["caption_presentation_us"], 2_000_000);
    assert_ne!(second["translation_id"], first["translation_id"]);
    assert!(second.get("translation_job").is_none());
    assert_eq!(call(hls_tick(3_000_000))["rows"], json!([]));
}

#[test]
fn scheduled_translation_binds_inflight_work_to_exact_interval_and_consent() {
    let (mut t, b, early) =
        scheduled_english("00:01.000 --> 00:02.000\nAgain.\n\n00:02.000 --> 00:03.000\nAgain.");
    let active = send(&mut t, b, hls_tick(1_100_000)).unwrap();
    assert_eq!(early["translation_job"], active["translation_job"]);
    let next = send(&mut t, b, hls_tick(2_000_000)).unwrap();
    assert_ne!(early["translation_job"], next["translation_job"]);
    assert_eq!(
        send(&mut t, b, mock_reply(&early, "又一次。")),
        Err("staleTranslation")
    );
    send(
        &mut t,
        b,
        json!({"action":"translate","target":null,"generation":2}),
    )
    .unwrap();
    assert_eq!(
        send(&mut t, b, mock_reply(&next, "又一次。")),
        Err("staleTranslation")
    );
    let raw = send(&mut t, b, hls_tick(2_100_000)).unwrap();
    assert_eq!(raw["rows"].as_array().unwrap().len(), 1);
    assert!(raw.get("translation_job").is_none());
}

#[test]
fn scheduled_translation_skips_authored_pairs_distant_and_unreadable_intervals() {
    for vtt in [
        "00:01.000 --> 00:02.000\nReady.\n准备。",
        "00:01.000 --> 00:01.500\nReady.",
        "00:03.000 --> 00:04.000\nReady.",
    ] {
        let (_, _, first) = scheduled_english(vtt);
        assert!(first.get("translation_job").is_none());
        assert_eq!(first["rows"], json!([]));
    }
}

#[test]
fn speech_draft_wake_does_not_discard_a_readable_translation() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "bilingual"));
    run(&mut t, utterance(1, 0, 2_000_000, "没有进球。"));
    let first = run(&mut t, clock(1, 2_000_000));
    let mut draft = utterance(2, 2_000_000, 2_300_000, "目前");
    draft["stage"] = json!("partial");
    run(&mut t, draft);
    run(&mut t, mock_reply(&first, "No goal."));
    let shown = run(&mut t, clock(2, 2_200_000));
    assert_eq!(shown["next_us"], 2_300_000);
    assert_eq!(shown["rows"][1]["body"], "No goal.");
    assert_eq!(run(&mut t, clock(3, 2_300_000))["rows"], shown["rows"]);
}

#[test]
fn pending_speech_final_still_limits_translation_reading_time() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "bilingual"));
    run(&mut t, utterance(1, 0, 2_000_000, "没有进球。"));
    let first = run(&mut t, clock(1, 2_000_000));
    run(&mut t, utterance(2, 2_000_000, 2_500_000, "比赛结束。"));
    run(&mut t, mock_reply(&first, "No goal."));
    let shown = run(&mut t, clock(2, 2_200_000));
    assert_eq!(shown["rows"].as_array().unwrap().len(), 1);
    let handoff = run(&mut t, clock(3, 2_500_000));
    assert_eq!(handoff["rows"], json!([]));
    assert_eq!(
        handoff["translation_job"]["text"],
        handoff["visible"]["body"]
    );
}

#[test]
fn stable_speech_prefix_can_translate_without_submitting_the_draft_tail() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "translatedOnly"));
    let mut line = utterance(1, 0, 1_500_000, "比赛结束。裁判");
    line["stage"] = json!("partial");
    run(&mut t, line.clone());
    let draft = run(&mut t, clock(1, 1_500_000));
    assert!(draft["translation_job"].is_null());
    assert_eq!(draft["rows"], json!([]));

    line["revision"] = json!(2);
    line["end_us"] = json!(2_500_000);
    line["text"] = json!("比赛结束。双方");
    run(&mut t, line.clone());
    let stable = run(&mut t, clock(2, 2_500_000));
    assert_eq!(stable["visible"]["body"], "比赛结束。");
    assert_eq!(stable["translation_job"]["text"], "比赛结束。");
    assert_eq!(stable["rows"], json!([]));
    run(&mut t, mock_reply(&stable, "The match is over."));
    let translated = run(&mut t, clock(3, 2_600_000));
    assert_eq!(translated["rows"][0]["body"], "The match is over.");

    line["stage"] = json!("final");
    line["revision"] = json!(3);
    line["end_us"] = json!(3_000_000);
    line["text"] = json!("比赛结束。双方握手。");
    run(&mut t, line);
    let final_line = run(&mut t, clock(4, 3_000_000));
    assert_ne!(
        final_line["translation_job"]["ticket"],
        stable["translation_job"]["ticket"]
    );
    assert_eq!(
        final_line["translation_job"]["text"],
        "比赛结束。双方握手。"
    );
    assert_eq!(final_line["rows"], json!([]));
}

#[test]
fn buffered_final_translates_once_before_onset_and_waits_for_the_running_clock() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "bilingual"));
    run(&mut t, clock(1, 0));
    let mut line = cue(1, 5_000_000, 7_000_000, "比赛开始。");
    line["stage"] = json!("final");
    let far = run(&mut t, line);
    assert!(far["translation_job"].is_null());
    let early = run(&mut t, clock(2, 1_000_000));
    assert_eq!(early["translation_job"]["text"], "比赛开始。");
    assert!(early["version"].as_u64() > far["version"].as_u64());
    assert_eq!(early["rows"], json!([]));
    assert_eq!(
        run(&mut t, clock(3, 2_000_000))["translation_job"],
        early["translation_job"]
    );
    run(&mut t, mock_reply(&early, "Kickoff."));
    let ready = run(&mut t, clock(4, 4_999_999));
    assert!(ready["visible"].is_null() && ready["translation_job"].is_null());
    assert_eq!(ready["rows"], json!([]));
    let mut paused = clock(5, 5_000_000);
    paused["running"] = json!(false);
    assert_eq!(run(&mut t, paused)["rows"], json!([]));
    let show = run(&mut t, clock(6, 5_000_000));
    assert_eq!(show["rows"][0]["body"], "比赛开始。");
    assert_eq!(show["rows"][1]["body"], "Kickoff.");
    assert!(show["translation_job"].is_null());
    assert_eq!(run(&mut t, clock(7, 10_000_000))["rows"], json!([]));
}

#[test]
fn eager_live_translation_runs_before_clock_and_enforces_start_window() {
    // A long acoustic interval may not widen the first-display tolerance.
    for (late, expect_visible) in [
        (2_500_000, true),
        (2_500_001, false),
        (3_750_000, false),
        (3_751_000, false),
    ] {
        let mut t = bound();
        let mut config = translate(1, "en", "bilingual");
        config["eager"] = json!(true);
        run(&mut t, config);
        let mut first = cue(1, 5_000_000, 9_000_000, "比赛开始。");
        first["stage"] = json!("final");
        let mut second = cue(2, 10_000_000, 12_000_000, "双方握手。");
        second["stage"] = json!("final");
        let a = run(&mut t, first);
        let b = run(&mut t, second);
        assert_eq!(a["translation_job"]["text"], "比赛开始。");
        assert_eq!(b["translation_job"], a["translation_job"]);
        let next = run(&mut t, mock_reply(&a, "Kickoff."));
        assert_eq!(next["translation_job"]["text"], "双方握手。");
        run(&mut t, mock_reply(&next, "They shake hands."));
        assert_eq!(run(&mut t, clock(1, 4_999_999))["rows"], json!([]));
        let shown = run(&mut t, clock(2, 5_000_000 + late));
        assert_eq!(
            shown["rows"].as_array().unwrap().len(),
            if expect_visible { 2 } else { 0 }
        );
        assert_eq!(run(&mut t, clock(3, 9_000_000))["rows"], json!([]));
        assert_eq!(
            run(&mut t, clock(4, 10_000_000))["rows"][1]["body"],
            "They shake hands."
        );
    }
}

#[test]
fn eager_live_translation_warns_without_dropping_number_mismatch() {
    let mut t = bound();
    let mut config = translate(1, "fr", "bilingual");
    config["eager"] = json!(true);
    run(&mut t, config);
    let mut speech = cue(1, 5_000_000, 9_000_000, "The event starts at 7.");
    speech["language"] = json!("en");
    speech["stage"] = json!("final");
    let request = run(&mut t, speech);
    let reply = run(&mut t, mock_reply(&request, "It starts at 9."));
    assert_eq!(reply["status"], "queued");
    assert_eq!(reply["translation_warning"], "numbers");
    let rows = run(&mut t, clock(1, 5_000_000))["rows"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["body"], "It starts at 9.");
}

#[test]
fn eager_short_translation_preserves_acoustic_end_and_hands_off_on_time() {
    for successor in [1_300_000, 1_660_000, 2_000_000] {
        let mut t = bound();
        let mut config = translate(1, "en", "translatedOnly");
        config["eager"] = json!(true);
        run(&mut t, config);
        let mut first = cue(1, 1_000_000, 1_300_000, "Ciao.");
        first["stage"] = json!("final");
        first["language"] = json!("it");
        let request = run(&mut t, first);
        run(&mut t, mock_reply(&request, "Hi."));
        let mut next = cue(2, successor, successor + 1_000_000, "Arrivederci.");
        next["stage"] = json!("final");
        next["language"] = json!("it");
        let request = run(&mut t, next);
        run(&mut t, mock_reply(&request, "Bye."));
        assert!(
            run(&mut t, clock(1, 999_999))["rows"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let shown = run(&mut t, clock(2, 1_000_000));
        assert_eq!(shown["rows"][0]["body"], "Hi.");
        assert_eq!(shown["speech_end_us"], 1_300_000);
        let until = successor.min(1_750_000);
        assert_eq!(shown["next_us"], until);
        assert_eq!(run(&mut t, clock(3, 1_299_999))["rows"][0]["body"], "Hi.");
        let handoff = run(&mut t, clock(4, until));
        if successor == until {
            assert_eq!(handoff["rows"][0]["body"], "Bye.");
        } else {
            assert_eq!(handoff["rows"], json!([]));
            assert_eq!(run(&mut t, clock(5, successor))["rows"][0]["body"], "Bye.");
        }
    }
}

#[test]
fn buffered_final_respects_active_work_revision_and_rebind() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "translatedOnly"));
    run(&mut t, clock(1, 0));
    let current = run(&mut t, cue(1, 0, 2_000_000, "当前。"));
    let mut line = cue(2, 2_000_000, 4_000_000, "下一句。");
    line["stage"] = json!("final");
    assert!(run(&mut t, line.clone())["translation_job"].is_null());
    run(&mut t, mock_reply(&current, "Now."));
    let early = run(&mut t, clock(2, 200_000));
    assert_eq!(early["rows"][0]["body"], "Now.");
    assert_eq!(early["translation_job"]["text"], "下一句。");
    line["revision"] = json!(2);
    line["text"] = json!("已更正。");
    run(&mut t, line);
    let updated = run(&mut t, clock(3, 300_000));
    assert_eq!(updated["translation_job"]["text"], "已更正。");
    assert_eq!(
        send(&mut t, B, mock_reply(&early, "Next.")),
        Err("staleTranslation")
    );
    let due = run(&mut t, clock(4, 2_000_000));
    assert_eq!(due["translation_job"], updated["translation_job"]);
    assert_eq!(due["rows"], json!([]));
    let b = Binding { generation: 2, ..B };
    send(&mut t, b, json!({"action":"bind"})).unwrap();
    assert_eq!(
        send(&mut t, B, mock_reply(&updated, "Corrected.")),
        Err("staleSubtitle")
    );
}

#[test]
fn live_preroll_can_translate_before_audio_starts_but_cannot_show_rows() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "bilingual"));
    let mut line = cue(1, 400_000, 1_900_000, "比赛开始。");
    line["stage"] = json!("final");
    run(&mut t, line);
    let mut held = clock(1, 200_000);
    held["running"] = json!(false);
    held["preroll"] = json!(true);
    let prepared = run(&mut t, held.clone());
    assert_eq!(prepared["translation_job"]["text"], "比赛开始。");
    assert_eq!(prepared["rows"], json!([]));
    run(&mut t, mock_reply(&prepared, "Kickoff."));
    held["sequence"] = json!(2);
    assert_eq!(run(&mut t, held)["rows"], json!([]));
    assert_eq!(run(&mut t, clock(3, 0))["rows"], json!([]));
    let on_time = run(&mut t, clock(4, 400_000));
    assert_eq!(on_time["rows"][0]["body"], "比赛开始。");
    assert_eq!(on_time["rows"][1]["body"], "Kickoff.");
}

#[test]
fn calibration_walks_final_sentences_while_the_clock_stays_held() {
    let mut t = bound();
    run(&mut t, translate(1, "en", "bilingual"));
    for (id, start) in [(1, 900_000), (2, 2_900_000), (3, 6_900_000)] {
        let mut line = cue(id, start, start + 600_000, "新闻。");
        line["stage"] = json!("final");
        run(&mut t, line);
    }
    for (sequence, onset) in [(1, 900_000), (2, 2_900_000), (3, 6_900_000)] {
        let mut held = clock(sequence, 0);
        held["running"] = json!(false);
        held["preroll"] = json!(true);
        held["calibrating"] = json!(true);
        let request = run(&mut t, held);
        assert_eq!(request["rows"], json!([]));
        assert_eq!(request["translation_job"]["speech_onset_us"], onset);
        let reply = run(&mut t, mock_reply(&request, "News."));
        assert_eq!(reply["status"], "queued");
    }
}

#[test]
fn translation_jobs_carry_up_to_two_recent_context_sentences_and_reset_on_reconfigure() {
    let mut t = bound();
    let mut config = translate(1, "zh-Hans", "translatedOnly");
    config["eager"] = json!(true);
    run(&mut t, config);
    let mut jobs = Vec::new();
    for (id, start, body) in [
        (1, 0, "Welcome to the match."),
        (2, 2_000_000, "The home team attacks."),
        (3, 4_000_000, "He shoots from outside."),
        (4, 6_000_000, "What a save!"),
    ] {
        let mut line = cue(id, start, start + 1_500_000, body);
        line["language"] = json!("en");
        line["stage"] = json!("final");
        let queued = run(&mut t, line);
        if jobs.is_empty() {
            jobs.push(queued["translation_job"].clone());
        }
    }
    let mut current = jobs[0].clone();
    assert!(current.get("context").is_none());
    for (index, expected_ctx) in [
        json!(["Welcome to the match."]),
        json!(["Welcome to the match.", "The home team attacks."]),
        json!(["The home team attacks.", "He shoots from outside."]),
    ]
    .into_iter()
    .enumerate()
    {
        let reply = run(
            &mut t,
            json!({
                "action": "translated",
                "generation": current["generation"],
                "ticket": current["ticket"],
                "complete": true,
                "text": "译文。"
            }),
        );
        assert_eq!(
            reply["translation_preroll_ready"].as_bool(),
            (index == 1).then_some(true)
        );
        current = reply["translation_job"].clone();
        assert_eq!(current["context"], expected_ctx);
    }
    let mut reset = translate(2, "zh-Hans", "translatedOnly");
    reset["eager"] = json!(true);
    run(&mut t, reset);
    let mut fresh = cue(5, 8_000_000, 9_500_000, "Second half begins.");
    fresh["language"] = json!("en");
    fresh["stage"] = json!("final");
    let after_reset = run(&mut t, fresh);
    assert!(after_reset["translation_job"].get("context").is_none());
}

#[test]
fn caption_start_requires_the_first_sentence_even_with_concurrent_translations() {
    let mut t = bound();
    let mut config = translate(1, "fr", "translatedOnly");
    config["eager"] = json!(true);
    config["require_speech_translation"] = json!(true);
    config["max_in_flight"] = json!(3);
    run(&mut t, config);
    let final_sentence = |id, onset, phrase: &str| {
        let mut sentence = cue(id, onset, onset + 1_500_000, phrase);
        sentence["language"] = json!("en");
        sentence["stage"] = json!("final");
        sentence
    };
    let first = run(&mut t, final_sentence(1, 900_000, "Hello everyone."));
    let offered = run(&mut t, final_sentence(2, 3_000_000, "Welcome back."));
    assert!(first["caption_start_ready"].is_null());
    let later = json!({"translation_job": offered["translation_jobs"][1]});
    let later_reply = run(&mut t, mock_reply(&later, "Bon retour."));
    assert_eq!(later_reply["status"], "queued");
    assert!(later_reply["caption_start_ready"].is_null());
    let ready = run(&mut t, mock_reply(&first, "Bonjour à tous."));
    assert_eq!(ready["caption_start_ready"], true);
    assert_eq!(run(&mut t, clock(1, 900_000))["rows"][0]["body"], "Bonjour à tous.");
}

#[test]
fn caption_start_accepts_final_speech_already_in_the_target_language() {
    let mut t = bound();
    let mut config = translate(1, "en", "translatedOnly");
    config["eager"] = json!(true);
    config["require_speech_translation"] = json!(true);
    run(&mut t, config);
    let mut sentence = cue(1, 900_000, 2_400_000, "Hello everyone.");
    sentence["language"] = json!("en");
    sentence["stage"] = json!("final");
    let output = run(&mut t, sentence);
    assert!(output["translation_job"].is_null());
    assert_eq!(output["caption_start_ready"], true);
}

#[test]
fn caption_start_releases_fast_stream_and_caption_progress_without_waiting_for_a_second_cue() {
    let mut t = bound();
    let mut config = translate(1, "en", "translatedOnly");
    config["eager"] = json!(true);
    run(&mut t, config);
    let mut first = cue(1, 100_000, 1_350_000, "Welcome to the news.");
    first["language"] = json!("en");
    first["stage"] = json!("final");
    run(&mut t, first);
    let mut probe = clock(1, 0);
    probe["running"] = json!(false);
    probe["preroll"] = json!(true);
    probe["startup_probe"] = json!({"elapsed_ms": 900, "audio_end_us": 1_900_000, "expects_video": true});
    assert_eq!(run(&mut t, probe.clone())["caption_start_phase"], "caption-start-media");
    probe["sequence"] = json!(2);
    probe["startup_probe"]["expects_video"] = json!(false);
    assert_eq!(run(&mut t, probe.clone())["caption_start_phase"], "ready");
    probe["sequence"] = json!(3);
    probe["startup_probe"] = json!({
        "elapsed_ms": 1000, "audio_end_us": 2_000_000, "video_end_us": 800_000, "expects_video": true
    });
    assert_eq!(run(&mut t, probe)["caption_start_phase"], "ready");
}

#[test]
fn caption_start_waits_for_more_coverage_when_the_pipeline_is_slower() {
    let mut t = bound();
    let mut config = translate(1, "en", "translatedOnly");
    config["eager"] = json!(true);
    run(&mut t, config);
    let make_final = |id, onset, end, message| {
        let mut line = cue(id, onset, end, message);
        line["language"] = json!("en");
        line["stage"] = json!("final");
        line
    };
    let probe = |seq, elapsed, audio, video| {
        let mut clock = clock(seq, 0);
        clock["running"] = json!(false);
        clock["preroll"] = json!(true);
        clock["startup_probe"] =
            json!({"elapsed_ms":elapsed,"audio_end_us":audio,"video_end_us":video});
        clock
    };
    assert_eq!(run(&mut t, probe(1, 1100, 200_000, 200_000))["caption_start_phase"], "caption-start-media");
    assert_eq!(run(&mut t, probe(2, 1300, 1_450_000, 350_000))["caption_start_phase"], "caption-start-recognition");
    run(&mut t, make_final(1, 100_000, 1_650_000, "Welcome to the news."));
    assert_eq!(run(&mut t, probe(3, 1800, 2_000_000, 350_000))["caption_start_phase"], "caption-start-unstable");
    run(&mut t, make_final(2, 1_700_000, 3_000_000, "Here are the headlines."));
    assert_eq!(run(&mut t, probe(4, 3050, 3_300_000, -33_000))["caption_start_phase"], "caption-start-media");
    assert_eq!(run(&mut t, probe(5, 3100, 3_350_000, 400_000))["caption_start_phase"], "ready");
    let stalled = run(&mut t, probe(6, 8000, 3_350_000, 400_000));
    assert_eq!(stalled["caption_start_phase"], "caption-start-media");
    assert_eq!(stalled["caption_start_timed_out"], true);
}

#[test]
fn caption_start_releases_short_video_queue_with_a_buffered_translation() {
    let mut t = bound();
    let mut config = translate(1, "zh-Hans", "translatedOnly");
    config["eager"] = json!(true);
    config["require_speech_translation"] = json!(true);
    run(&mut t, config);

    let origin = 29_530_873_000_i64;
    let mut sentence = cue(1, origin, origin + 1_600_000, "Welcome to the news.");
    sentence["language"] = json!("en");
    sentence["stage"] = json!("final");
    let job = run(&mut t, sentence);
    let mut probe = clock(1, origin);
    probe["running"] = json!(false);
    probe["preroll"] = json!(true);
    probe["startup_probe"] = json!({
        "elapsed_ms": 5_100,
        "audio_end_us": origin + 5_050_000,
        "video_end_us": origin + 166_667,
        "expects_video": true
    });
    assert_eq!(run(&mut t, probe)["caption_start_phase"], "caption-start-unavailable");

    let translated = run(&mut t, mock_reply(&job, "欢迎收看新闻。"));
    assert_eq!(translated["caption_start_phase"], "ready");
    assert_eq!(run(&mut t, clock(2, origin))["rows"][0]["body"], "欢迎收看新闻。");
}

#[test]
fn caption_start_releases_silent_healthy_stream_at_deadline_instead_of_failing() {
    let mut t = bound();
    let mut config = translate(1, "zh-Hans", "translatedOnly");
    config["eager"] = json!(true);
    config["require_speech_translation"] = json!(true);
    run(&mut t, config);
    let mut probe = clock(1, 0);
    probe["running"] = json!(false);
    probe["preroll"] = json!(true);
    probe["startup_probe"] = json!({"elapsed_ms": 8000, "audio_end_us": 7_800_000, "video_end_us": 600_000, "expects_video": true});
    let reply = run(&mut t, probe);
    assert_eq!(reply["caption_start_phase"], "ready");
    assert!(reply["caption_start_timed_out"].is_null());
}

#[test]
fn caption_start_releases_live_stream_when_translation_caught_up_before_speaker_pause() {
    let mut t = bound();
    let mut config = translate(1, "en", "translatedOnly");
    config["eager"] = json!(true);
    run(&mut t, config);
    let mut first = cue(1, 100_000, 1_500_000, "Welcome back.");
    first["language"] = json!("en");
    first["stage"] = json!("final");
    run(&mut t, first);
    let mut probe = clock(1, 0);
    probe["running"] = json!(false);
    probe["preroll"] = json!(true);
    probe["startup_probe"] = json!({"elapsed_ms": 5100, "audio_end_us": 5_050_000, "video_end_us": 500_000, "expects_video": true});
    let reply = run(&mut t, probe);
    assert_eq!(reply["caption_start_phase"], "ready");
    assert!(reply["caption_start_timed_out"].is_null());
}

#[test]
fn buffered_speech_starts_and_ends_on_its_audio_interval() {
    let mut t = Timeline::default();
    run(&mut t, json!({"action": "bind"}));

    // A long timed cue stays visible through the last frame before its end.
    let mut long_solo = cue(1, 2_000_000, 4_400_000, "这是一句比较长的独白字幕。");
    long_solo["stage"] = json!("final");
    run(&mut t, long_solo);

    let before = run(&mut t, clock(1, 1_999_000));
    assert!(before["rows"].as_array().unwrap().is_empty());

    let at_onset = run(&mut t, clock(2, 2_000_000));
    assert_eq!(at_onset["rows"][0]["body"], "这是一句比较长的独白字幕。");
    assert_eq!(at_onset["speech_start_us"], 2_000_000);
    assert_eq!(at_onset["speech_start_by_us"], 4_500_000);
    assert_eq!(at_onset["speech_visible_until_us"], 4_400_000);
    assert_eq!(at_onset["caption_presentation_us"], 2_000_000);
    assert_eq!(at_onset["next_us"], 4_400_000);
    assert_eq!(run(&mut t, clock(3, 4_399_999))["visible"]["id"], 1);
    assert_eq!(run(&mut t, clock(4, 4_400_000))["rows"], json!([]));

    // 2. Dense dialogue: next sentence immediately replaces previous at its audio onset.
    let mut first = cue(2, 5_000_000, 5_600_000, "第一句台词");
    first["stage"] = json!("final");
    let mut second = cue(3, 5_600_000, 6_200_000, "第二句紧接着到了");
    second["stage"] = json!("final");
    run(&mut t, first);
    run(&mut t, second);

    let show_first = run(&mut t, clock(5, 5_000_000));
    assert_eq!(show_first["rows"][0]["body"], "第一句台词");
    assert_eq!(show_first["next_us"], 5_600_000);

    let show_second = run(&mut t, clock(6, 5_600_000));
    assert_eq!(show_second["rows"][0]["body"], "第二句紧接着到了");

    // 3. A timed cue that arrives past its remaining readable window never flashes late.
    let mut late = cue(4, 8_000_000, 12_000_000, "错过上屏时限的句子");
    late["stage"] = json!("final");
    run(&mut t, late);
    let too_late = run(&mut t, clock(7, 11_751_000));
    assert!(too_late["rows"].as_array().unwrap().is_empty());
}

#[test]
fn eager_reconfigure_requeues_buffered_future_finals() {
    let mut t = bound();
    let mut initial = translate(1, "zh-Hans", "translatedOnly");
    initial["eager"] = json!(true);
    run(&mut t, initial);

    for (id, start, body) in [
        (1, 1_000_000, "Already spoken sentence."),
        (2, 5_000_000, "Buffered future sentence."),
    ] {
        let mut line = cue(id, start, start + 1_500_000, body);
        line["language"] = json!("en");
        line["stage"] = json!("final");
        run(&mut t, line);
    }
    run(&mut t, clock(1, 4_000_000));

    let mut switched = translate(2, "ja", "translatedOnly");
    switched["eager"] = json!(true);
    let reconfigured = run(&mut t, switched);
    assert_eq!(reconfigured["translation_job"]["target"], "ja");
    assert_eq!(
        reconfigured["translation_job"]["text"],
        "Buffered future sentence."
    );
    run(
        &mut t,
        mock_reply(&reconfigured, "バッファされた未来の文。"),
    );
    let shown = run(&mut t, clock(2, 5_000_000));
    assert_eq!(shown["rows"][0]["body"], "バッファされた未来の文。");
}

#[test]
fn eager_late_arriving_final_stays_readable_until_successor() {
    let mut t = bound();
    let mut config = translate(1, "zh-Hans", "translatedOnly");
    config["eager"] = json!(true);
    run(&mut t, config);
    // A delayed ASR final must still have a usable first-display window.
    run(&mut t, clock(1, 21_000_000));
    let mut expired = cue(99, 17_000_000, 21_200_000, "Already too late.");
    expired["language"] = json!("en");
    expired["stage"] = json!("final");
    let skipped = run(&mut t, expired);
    assert!(skipped["translation_job"].is_null());
    assert_eq!(skipped["rows"], json!([]));
    let mut late = cue(1, 19_000_000, 21_200_000, "First late English sentence.");
    late["language"] = json!("en");
    late["stage"] = json!("final");
    let req = run(&mut t, late);
    assert_eq!(
        req["translation_job"]["text"],
        "First late English sentence."
    );
    run(&mut t, mock_reply(&req, "第一句迟到的英文字幕。"));
    // Translation finishes at 21.3s (past raw end_us 21.2s): still displays smoothly!
    let shown = run(&mut t, clock(2, 21_300_000));
    assert_eq!(shown["rows"][0]["body"], "第一句迟到的英文字幕。");
    // Remains visible at 23.0s (no blank gap) until the next sentence takes over.
    assert_eq!(
        run(&mut t, clock(3, 23_000_000))["rows"][0]["body"],
        "第一句迟到的英文字幕。"
    );
    // Next cue arrives at 23.5s and immediately replaces it once translated.
    let mut next = cue(2, 21_500_000, 26_000_000, "Second late English sentence.");
    next["language"] = json!("en");
    next["stage"] = json!("final");
    let req2 = run(&mut t, next);
    assert_eq!(
        req2["translation_job"]["text"],
        "Second late English sentence."
    );
    run(&mut t, mock_reply(&req2, "第二句紧接着的字幕。"));
    let handoff = run(&mut t, clock(4, 23_800_000));
    assert_eq!(handoff["rows"][0]["body"], "第二句紧接着的字幕。");
}

#[test]
fn short_buffered_reply_does_not_need_a_measured_pause() {
    for (pause, next, until) in [
        (0, 2_000_000, 1_750_000),
        (599, 2_000_000, 1_750_000),
        (680, 2_000_000, 1_750_000),
        (1100, 1_400_000, 1_400_000),
    ] {
        let mut t = bound();
        let mut config = translate(1, "zh-Hans", "translatedOnly");
        config["eager"] = json!(true);
        run(&mut t, config);
        let mut first = cue(1, 1_000_000, 1_200_000, "Really?");
        first["stage"] = json!("final");
        first["language"] = json!("en");
        first["pause_ms"] = json!(pause);
        let job = run(&mut t, first);
        run(&mut t, mock_reply(&job, "真的吗？"));
        let mut second = cue(2, next, next + 1_000_000, "Yes.");
        second["stage"] = json!("final");
        second["language"] = json!("en");
        let job = run(&mut t, second);
        run(&mut t, mock_reply(&job, "是的。"));
        let shown = run(&mut t, clock(1, 1_000_000));
        assert_eq!(shown["rows"][0]["body"], "真的吗？");
        assert_eq!(shown["speech_end_us"], 1_200_000);
        assert_eq!(shown["next_us"], until);
        assert_eq!(shown["speech_visible_until_us"], until);
        assert_eq!(
            run(&mut t, clock(2, until - 1))["rows"][0]["body"],
            "真的吗？"
        );
        if until < next {
            assert_eq!(run(&mut t, clock(3, until))["rows"], json!([]));
        }
        assert_eq!(run(&mut t, clock(4, next))["rows"][0]["body"], "是的。");
    }
}

#[test]
fn buffered_window_split_survives_real_clock_jitter_without_delaying_onset() {
    // Replay the timing of a 110 ms final at an ASR window limit. The service
    // answered 274 ms after submission, well ahead of the render clock.
    const START: i64 = 977_473_400;
    for offset in [0, 1, 1_000, 16_000, 33_000, 110_000] {
        for joined in [false, true] {
            let mut t = joined_timeline(joined, START - 11_841_000);
            let mut first = cue(100, START, START + 110_000, "Go.");
            first["stage"] = json!("final");
            first["language"] = json!("en");
            first["pause_ms"] = json!(0);
            let job = run(&mut t, first);
            run(&mut t, clock(2, START - 11_567_000));
            assert_eq!(run(&mut t, mock_reply(&job, "出发。"))["status"], "queued");
            let before = run(&mut t, clock(3, START - 1));
            assert_eq!(before["rows"], json!([]));
            assert_eq!(before["next_us"], START);
            let frame = run(&mut t, clock(4, START + offset));
            assert_eq!(frame["rows"][0]["body"], "出发。");
            assert_eq!(frame["caption_presentation_us"], START);
            assert_eq!(frame["speech_end_us"], START + 110_000);
            assert_eq!(frame["speech_visible_until_us"], START + 750_000);
            assert_eq!(frame["unreadable"], 0);
            assert_eq!(frame["expired"], 0);
            assert!(frame.get("speech_drops").is_none());
            let end = run(&mut t, clock(5, START + 750_000));
            assert_eq!(end["rows"], json!([]));
            assert!(end.get("speech_drops").is_none());
        }
    }
}

#[test]
fn short_speech_yields_to_a_close_successor_or_channel_change() {
    for known in [true, false] {
        let mut t = joined_timeline(false, 0);
        let mut first = cue(1, 1_000_000, 1_110_000, "Ready?");
        first["stage"] = json!("final");
        first["language"] = json!("en");
        let job = run(&mut t, first);
        run(&mut t, mock_reply(&job, "准备好了吗？"));
        let add_next = |t: &mut Timeline| {
            let mut next = cue(2, 1_150_000, 1_360_000, "Yes.");
            next["stage"] = json!("final");
            next["language"] = json!("en");
            let job = run(t, next);
            run(t, mock_reply(&job, "好了。"));
        };
        if known {
            add_next(&mut t);
        }
        let first_tick = run(&mut t, clock(2, 1_033_000));
        assert_eq!(first_tick["rows"][0]["body"], "准备好了吗？");
        if !known {
            add_next(&mut t);
        }
        assert_eq!(run(&mut t, clock(3, 1_149_999))["next_us"], 1_150_000);
        assert_eq!(
            run(&mut t, clock(4, 1_150_000))["rows"][0]["body"],
            "好了。"
        );
        let channel = Binding {
            generation: 2,
            epoch: 2,
            ..B
        };
        let rebound = send(&mut t, channel, json!({"action":"bind"})).unwrap();
        assert_eq!(rebound["rows"], json!([]));
        assert_eq!(send(&mut t, B, clock(5, 1_200_000)), Err("staleSubtitle"));
        assert_eq!(
            send(&mut t, channel, clock(1, 1_200_000)).unwrap()["rows"],
            json!([])
        );
    }
}

#[test]
fn speech_drop_diagnostics_are_per_request_and_exclude_text_and_tracks() {
    let mut t = bound();
    let mut first = cue(1, 1_000_000, 1_500_000, "Private speech.");
    first["stage"] = json!("final");
    run(&mut t, first);
    let missed = run(&mut t, clock(1, 1_300_000));
    assert_eq!(
        missed["speech_drops"],
        json!([{
            "cue_id":1, "cue_revision":1, "reason":"unreadable", "clock_us":1_300_000,
            "start_us":1_000_000, "end_us":1_500_000, "deadline_us":1_500_000
        }])
    );
    assert!(
        run(&mut t, clock(2, 1_500_000))
            .get("speech_drops")
            .is_none()
    );
    run(&mut t, cue(2, 2_000_000, 2_100_000, "Track."));
    assert!(
        run(&mut t, clock(3, 2_500_000))
            .get("speech_drops")
            .is_none()
    );
    for id in 3..=5 {
        let start = id * 1_000_000;
        let mut c = cue(id as u64, start, start + 2_000_000, "Audio.");
        c["stage"] = json!("final");
        run(&mut t, c);
    }
    let jumped = run(&mut t, clock(4, 5_100_000));
    let drops = jumped["speech_drops"].as_array().unwrap();
    assert_eq!(drops.len(), 2);
    assert_eq!(drops[0]["reason"], "expired");
    assert_eq!(drops[1]["reason"], "superseded");
    assert_eq!(jumped["visible"]["id"], 5);
    let live = run(&mut t, utterance(9, 0, 1_000_000, "Live."));
    assert_eq!(live["speech_drops"][0]["reason"], "expired");
    assert_eq!(live["speech_drops"][0]["deadline_us"], 2_500_000);
}

#[test]
fn caption_feedback_preserves_rejection_reason_and_cue_identity() {
    for (output, reason) in [
        ("今年は学生が3人です。", "copied_source"),
        ("。", "invalid_text"),
        ("，今年入学的是3名学生。", "layout"),
    ] {
        let mut t = joined_timeline(false, 1_000_000);
        let first = run(&mut t, joined_part(1, "ja", "今年は学生が3人です。"));
        assert_eq!(first["translation_job"]["cue_id"], 1);
        assert!(first["translation_job"]["cue_revision"].is_u64());
        let reply = run(&mut t, mock_reply(&first, output));
        assert_eq!(reply["status"], "rejected");
        assert_eq!(reply["translation_rejection"], reason);
        assert!(reply["translation_job"].is_null());
    }
    let mut t = joined_timeline(false, 1_000_000);
    let first = run(&mut t, joined_part(1, "ja", "今年は学生が3人です。"));
    let reply = run(&mut t, mock_reply(&first, "今年入学的是两名学生。"));
    assert_eq!(reply["status"], "queued");
    assert_eq!(reply["translation_warning"], "numbers");
}

#[test]
fn joined_speech_respects_service_budget_and_keeps_duration_cap() {
    for case in [
        "ok",
        "cold",
        "slow",
        "different",
        "long",
        "reset",
        "expired_sample",
    ] {
        let mut t = joined_timeline(true, 1_000_000);
        if case != "cold" {
            for ms in [4100, 800, 900, 700] {
                t.translation.note_service(
                    if matches!(case, "slow" | "expired_sample" | "reset") {
                        ms
                    } else {
                        800
                    },
                );
            }
        }
        if case == "expired_sample" {
            for _ in 0..5 {
                t.translation.note_service(800);
            }
        }
        if case == "reset" {
            let mut cfg = translate(2, "zh-Hans", "translatedOnly");
            cfg["eager"] = json!(true);
            cfg["joined_speech"] = json!(true);
            run(&mut t, cfg);
        }
        let mut a = joined_part(1, "ja", "参加者が公園の木を");
        a["end_us"] = json!(7_100_000);
        let mut b = joined_part(2, "ja", "力を合わせて植えました。");
        b["start_us"] = json!(7_300_000);
        b["end_us"] = json!(if case == "long" {
            10_800_000
        } else {
            10_200_000
        });
        if case == "different" {
            b["speaker"] = json!(2);
        }
        let first = run(&mut t, a);
        let mut r = mock_reply(&first, "参加者在公园。");
        r["service_ms"] = json!(750);
        run(&mut t, r);
        let pair = run(&mut t, b);
        assert_eq!(
            pair["translation_job"]["joined_from_us"].is_number(),
            matches!(case, "ok" | "cold" | "reset" | "expired_sample"),
            "{case}"
        );
    }
}

#[test]
fn eager_drops_context_when_backlog_or_headroom_is_tight() {
    // 1. Ample headroom + single pending job -> keeps previous-sentence context.
    let mut t = joined_timeline(false, 1_000_000);
    let first = run(&mut t, joined_part(1, "en", "The stadium was rebuilt."));
    run(&mut t, mock_reply(&first, "体育场重建了。"));
    let mut second = joined_part(2, "en", "It now holds sixty thousand fans.");
    second["start_us"] = json!(6_000_000);
    second["end_us"] = json!(8_000_000);
    let calm = run(&mut t, second);
    assert_eq!(
        calm["translation_job"]["context"],
        json!(["The stadium was rebuilt."])
    );

    // 2. Tight headroom (<2.7s before calibration) -> strips context to protect speed.
    let mut t_tight = joined_timeline(false, 4_500_000);
    let first = run(
        &mut t_tight,
        joined_part(1, "en", "The stadium was rebuilt."),
    );
    run(&mut t_tight, mock_reply(&first, "体育场重建了。"));
    let mut second = joined_part(2, "en", "It now holds sixty thousand fans.");
    second["start_us"] = json!(6_000_000);
    second["end_us"] = json!(8_000_000);
    let tight = run(&mut t_tight, second);
    assert!(tight["translation_job"].get("context").is_none());

    // 3. Fast speech backlog (>1 pending jobs in queue) -> strips context immediately.
    let mut t_fast = joined_timeline(false, 1_000_000);
    let first = run(&mut t_fast, joined_part(1, "en", "First sentence."));
    let mut second = joined_part(2, "en", "It continues quickly.");
    second["start_us"] = json!(7_000_000);
    second["end_us"] = json!(8_500_000);
    let mut third = joined_part(3, "en", "And another arrives.");
    third["start_us"] = json!(9_000_000);
    third["end_us"] = json!(10_500_000);
    run(&mut t_fast, second);
    run(&mut t_fast, third);
    let next_job = run(&mut t_fast, mock_reply(&first, "第一句。"));
    assert_eq!(next_job["translation_job"]["text"], "It continues quickly.");
    assert!(next_job["translation_job"].get("context").is_none());
}

#[test]
fn prepared_line_marks_sentence_boundaries_without_splitting_abbreviations_or_decimals() {
    let zh = super::text::Text::prepare("第一句结束了。第二句在这里！第三句？").unwrap();
    let zh_row = super::source::prepared_line(&zh);
    let zh_body = zh_row["body"].as_str().unwrap();
    let zh_cuts: Vec<usize> = zh_row["sentences_utf16"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as usize)
        .collect();
    assert_eq!(zh_cuts.len(), 2);
    let utf16: Vec<u16> = zh_body.encode_utf16().collect();
    assert_eq!(
        String::from_utf16(&utf16[..zh_cuts[0]]).unwrap(),
        "第一句结束了。"
    );
    assert_eq!(
        String::from_utf16(&utf16[zh_cuts[0]..zh_cuts[1]]).unwrap(),
        "第二句在这里！"
    );
    assert_eq!(
        String::from_utf16(&utf16[zh_cuts[1]..]).unwrap(),
        "第三句？"
    );

    let en = super::text::Text::prepare("Dr. Smith scored 3.14 points. Next sentence starts here.")
        .unwrap();
    let en_row = super::source::prepared_line(&en);
    let en_cuts: Vec<usize> = en_row["sentences_utf16"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_u64().unwrap() as usize)
        .collect();
    assert_eq!(en_cuts.len(), 1);
    let en_utf16: Vec<u16> = en_row["body"].as_str().unwrap().encode_utf16().collect();
    assert_eq!(
        String::from_utf16(&en_utf16[..en_cuts[0]]).unwrap().trim(),
        "Dr. Smith scored 3.14 points."
    );
    assert_eq!(
        String::from_utf16(&en_utf16[en_cuts[0]..]).unwrap().trim(),
        "Next sentence starts here."
    );
}

fn context_timeline(enabled: bool, now: i64) -> Timeline {
    let mut t = bound();
    let mut cfg = translate(1, "zh-Hans", "translatedOnly");
    cfg["eager"] = json!(true);
    cfg["joined_speech"] = json!(true);
    cfg["readonly_speech"] = json!(enabled);
    run(&mut t, cfg);
    run(&mut t, clock(1, now));
    t
}

#[test]
fn graded_cues_translate_and_display_independently_at_both_history_boundaries() {
    for grade in [2, 3] {
        for eager in [true, false] {
            let mut t = bound();
            let mut config = translate(1, "it", "bilingual");
            config["eager"] = json!(eager);
            run(&mut t, config);
            run(&mut t, clock(1, 1_000_000));
            for (id, text) in [
                (1, "Opening line."),
                (2, "An isolated line."),
                (3, "A new sentence."),
                (4, "A continuation."),
            ] {
                let mut event = joined_part(id, "en", text);
                // Keep enough lead for the ordinary eager history policy.
                let start = 1_000_000 + id as i64 * 4_000_000;
                event["start_us"] = json!(start);
                event["end_us"] = json!(start + 2_000_000);
                event["cue_grade"] = json!(if id == 2 { grade } else { 1 });
                let queued = run(&mut t, event);
                let offer = if eager {
                    queued
                } else {
                    run(&mut t, clock(2 * id, start))
                };
                let job = &offer["translation_job"];
                assert_eq!(job["text"], text);
                if id == 4 {
                    assert_eq!(
                        job["context"],
                        json!(["A new sentence."]),
                        "{grade} {eager}"
                    );
                } else {
                    assert!(job.get("context").is_none());
                }
                let reply = run(&mut t, mock_reply(&offer, "Rendering."));
                assert_eq!(reply["status"], "queued");
                let shown = run(&mut t, clock(2 * id + 1, start));
                assert_eq!(shown["rows"][0]["body"], text);
                assert_eq!(shown["rows"][1]["body"], "Rendering.");
            }
        }
    }
}

#[test]
fn graded_cues_prevent_local_join_repair_and_readonly_context_on_either_side() {
    for (previous, next, mode) in [
        ("Prices rose in the", "first quarter.", "joined"),
        ("The gallery was rebuilt.", "It opens tomorrow.", "readonly"),
        ("So I agreed, I", "Know that I won't see him.", "repair"),
    ] {
        for (left, right) in [(0, 1), (1, 0), (1, 2), (1, 3), (2, 1), (3, 1)] {
            let mut t = context_timeline(true, 1_000_000);
            let mut first = joined_part(1, "en", previous);
            first["cue_grade"] = json!(left);
            let offer = run(&mut t, first);
            run(&mut t, mock_reply(&offer, "First rendering."));
            let mut second = joined_part(2, "en", next);
            second["cue_grade"] = json!(right);
            let request = run(&mut t, second);
            let job = &request["translation_job"];
            if left > 1 || right > 1 {
                assert_eq!(job["text"], next);
                assert!(job.get("joined_from_us").is_none());
                assert!(job.get("context").is_none());
                assert!(job.get("context_mode").is_none());
            } else if mode == "joined" {
                assert_eq!(job["text"], format!("{previous} {next}"));
                assert_eq!(job["joined_from_us"], 5_000_000);
            } else {
                assert_eq!(job["context_mode"], mode);
            }
        }
    }
}

#[test]
fn graded_live_cues_cannot_trim_the_next_speakers_opening() {
    for (left, right) in [(0, 1), (1, 3), (2, 1)] {
        let mut t = bound();
        let mut a = utterance(1, 0, 2_000_000, "This is the news.");
        let mut b = utterance(2, 1_600_000, 3_000_000, "the news today");
        a["cue_grade"] = json!(left);
        b["cue_grade"] = json!(right);
        run(&mut t, a);
        run(&mut t, b);
        run(&mut t, clock(1, 2_000_000));
        let shown = run(&mut t, clock(2, 3_000_000));
        let expected = if left > 1 || right > 1 {
            "the news today"
        } else {
            "today"
        };
        assert_eq!(shown["rows"][0]["body"], expected);
    }
}

#[test]
fn readonly_speech_has_a_single_budgeted_context_free_retry() {
    for case in [
        "repeat",
        "instruction",
        "too_slow",
        "no_elapsed",
        "valid",
    ] {
        let mut t = context_timeline(true, 1_000_000);
        let first = run(&mut t, joined_part(1, "en", "The gallery was rebuilt."));
        run(&mut t, mock_reply(&first, "美术馆已经重建完毕。"));
        let current = run(&mut t, joined_part(2, "en", "It opens tomorrow."));
        assert_eq!(current["translation_job"]["context_mode"], "readonly");
        let poll = run(&mut t, clock(2, 1_200_000));
        assert_eq!(poll["translation_job"], current["translation_job"]);
        let later = run(&mut t, joined_part(3, "en", "Markets closed."));
        assert_eq!(later["translation_job"], current["translation_job"]);
        let mut reply = mock_reply(
            &current,
            match case {
                "valid" => "明天开放。",
                "numbers" => "明天9点开放。",
                "instruction" => {
                    "Previous caption (context only, do not translate): It opens tomorrow."
                }
                _ => "美术馆已经重建完毕，明天开放。",
            },
        );
        if case != "no_elapsed" {
            reply["service_ms"] = json!(if case == "too_slow" { 5200 } else { 800 });
        }
        let result = run(&mut t, reply.clone());
        assert_eq!(send(&mut t, B, reply), Err("staleTranslation"));
        if case == "valid" {
            assert_eq!(result["status"], "queued");
        } else {
            let reason = match case {
                "numbers" => "numbers",
                "instruction" => "instruction",
                _ => "context_mismatch",
            };
            assert_eq!(result["translation_rejection"], reason);
        }
        if matches!(case, "repeat" | "numbers" | "instruction") {
            assert_eq!(result["translation_job"]["context_mode"], "retry");
            assert!(result["translation_job"].get("context").is_none());
            let next = run(
                &mut t,
                mock_reply(
                    &result,
                    if case == "numbers" {
                        "明天9点开放。"
                    } else {
                        "明天开放。"
                    },
                ),
            );
            assert_eq!(next["translation_job"]["text"], "Markets closed.");
            assert!(
                next["translation_job"]["ticket"].as_u64()
                    > result["translation_job"]["ticket"].as_u64()
            );
        } else {
            assert_eq!(result["translation_job"]["text"], "Markets closed.");
        }
    }
}

#[test]
fn readonly_speech_skips_untrusted_boundaries_and_survives_reconfiguration() {
    for case in [
        "disabled",
        "gap",
        "speaker",
        "numeric",
        "unrelated",
        "late",
        "rebind",
        "busy",
        "language",
        "repeat",
        "unknown_clock",
    ] {
        let mut t = context_timeline(
            case != "disabled",
            if case == "late" { 5_100_000 } else { 1_000_000 },
        );
        let mut first = joined_part(1, "en", "The gallery was rebuilt.");
        if case == "numeric" {
            first["text"] = json!("The gallery was rebuilt in 1999.");
        }
        let req = run(&mut t, first);
        let mut second = joined_part(2, "en", "It opens tomorrow.");
        match case {
            "gap" => {
                second["start_us"] = json!(8_500_000);
                second["end_us"] = json!(10_000_000);
            }
            "speaker" => second["speaker"] = json!(8),
            "language" => second["language"] = json!("ja"),
            "unrelated" => second["text"] = json!("Traffic has resumed."),
            "repeat" => second["text"] = json!("The gallery was rebuilt."),
            "unknown_clock" => t.position = None,
            _ => {}
        }
        let reply = mock_reply(
            &req,
            if case == "numeric" {
                "美术馆于1999年重建。"
            } else {
                "美术馆已经重建完毕。"
            },
        );
        let next = if case == "busy" {
            run(&mut t, second);
            run(&mut t, joined_part(3, "en", "Other news."));
            run(&mut t, reply)
        } else {
            run(&mut t, reply);
            run(&mut t, second)
        };
        if case == "rebind" {
            assert_eq!(next["translation_job"]["context_mode"], "readonly");
            send(
                &mut t,
                Binding { generation: 2, ..B },
                json!({"action":"bind"}),
            )
            .unwrap();
            assert_eq!(
                send(&mut t, B, mock_reply(&next, "明天开放。")),
                Err("staleSubtitle")
            );
        } else {
            assert!(next["translation_job"].get("context").is_none(), "{case}");
        }
    }
}

#[test]
fn readonly_context_observes_japanese_references_without_losing_source_repairs() {
    for (prev, current, mode) in [
        ("公園は開園しました。", "そこには木があります。", None),
        (
            "公園は開園しました。",
            "この公園は駅の近くです。",
            Some("readonly"),
        ),
        (
            "公園は開園しました。",
            "この公園には木が12本あります。",
            None,
        ),
        ("公園を訪れた人は、", "その後駅に戻りました。", None),
        ("警察はバスの", "の前に別の車がいました。", Some("repair")),
    ] {
        let mut t = context_timeline(mode != Some("repair"), 1_000_000);
        let first = run(&mut t, joined_part(1, "ja", prev));
        run(&mut t, mock_reply(&first, "公园已经开放了。"));
        let next = run(&mut t, joined_part(2, "ja", current));
        let job = &next["translation_job"];
        assert_eq!(job["context_mode"].as_str(), mode, "{prev} {current}");
        assert_eq!(job["context"][0].as_str(), mode.map(|_| prev));
    }
}

#[test]
fn joined_speech_recovers_failed_short_fragment_and_mid_clause_window_cut() {
    // 1. A short window_limit fragment whose standalone translation fails can still
    // be recovered when the continuation arrives before the display clock.
    let mut t = joined_timeline(true, 1_000_000);
    let mut first_cue = joined_part(1, "en", "20% of the");
    first_cue["end_us"] = json!(5_400_000);
    let first = run(&mut t, first_cue);
    let failed = run(
        &mut t,
        json!({
            "action": "translated",
            "generation": first["translation_job"]["generation"],
            "ticket": first["translation_job"]["ticket"],
            "complete": false,
            "text": Value::Null,
        }),
    );
    assert_eq!(failed["status"], "rejected");
    let mut second_cue = joined_part(2, "en", "population is affected.");
    second_cue["start_us"] = json!(5_400_000);
    second_cue["end_us"] = json!(7_200_000);
    let pair = run(&mut t, second_cue);
    assert_eq!(
        pair["translation_job"]["text"],
        "20% of the population is affected."
    );
    let reply = run(
        &mut t,
        mock_reply(
            &pair,
            "20%\u{7684}\u{4eba}\u{53e3}\u{53d7}\u{5230}\u{5f71}\u{54cd}\u{3002}",
        ),
    );
    assert_eq!(reply["status"], "queued");

    // 2. A mid-clause window cut ending in a content word with no period and
    // brief pause joins with a lowercase continuation.
    let mut t2 = joined_timeline(true, 1_000_000);
    let first2 = run(
        &mut t2,
        joined_part(1, "en", "whether or not they're prepared"),
    );
    run(
        &mut t2,
        mock_reply(
            &first2,
            "\u{4ed6}\u{4eec}\u{662f}\u{5426}\u{505a}\u{597d}\u{4e86}\u{51c6}\u{5907}\u{3002}",
        ),
    );
    let pair2 = run(&mut t2, joined_part(2, "en", "to negotiate now."));
    assert_eq!(
        pair2["translation_job"]["text"],
        "whether or not they're prepared to negotiate now."
    );

    // 3. Forced-cut (continues=true) short tails across EN, ES, and ZH->EN join
    // safely before display so 300-600ms tails are never translated in isolation.
    let mut t_en = joined_timeline(true, 1_000_000);
    let mut en_a = joined_part(1, "en", "Styles in the West could lag behind by 25.");
    en_a["continues"] = json!(true);
    en_a["end_us"] = json!(7_000_000);
    let req_en = run(&mut t_en, en_a);
    run(
        &mut t_en,
        mock_reply(
            &req_en,
            "\u{897f}\u{65b9}\u{98ce}\u{683c}\u{53ef}\u{80fd}\u{843d}\u{540e}25\u{5e74}\u{3002}",
        ),
    );
    let mut en_b = joined_part(2, "en", "to 30 years.");
    en_b["start_us"] = json!(7_000_000);
    en_b["end_us"] = json!(7_900_000);
    let pair_en = run(&mut t_en, en_b);
    assert_eq!(
        pair_en["translation_job"]["text"],
        "Styles in the West could lag behind by 25 to 30 years."
    );
    let queued_en = run(
        &mut t_en,
        mock_reply(
            &pair_en,
            "\u{897f}\u{65b9}\u{98ce}\u{683c}\u{53ef}\u{80fd}\u{843d}\u{540e}25\u{5230}30\u{5e74}\u{3002}",
        ),
    );
    assert_eq!(queued_en["status"], "queued");

    let mut t_es = joined_timeline(true, 1_000_000);
    let mut es_a = joined_part(
        1,
        "es",
        "causo una buena impresion a Miller que le relato la",
    );
    es_a["continues"] = json!(true);
    es_a["end_us"] = json!(7_000_000);
    let req_es = run(&mut t_es, es_a);
    run(
        &mut t_es,
        mock_reply(
            &req_es,
            "\u{7ed9}\u{7c73}\u{52d2}\u{7559}\u{4e0b}\u{4e86}\u{597d}\u{5370}\u{8c61}\u{3002}",
        ),
    );
    let mut es_b = joined_part(2, "es", "historia.");
    es_b["start_us"] = json!(7_000_000);
    es_b["end_us"] = json!(7_540_000);
    let pair_es = run(&mut t_es, es_b);
    assert_eq!(
        pair_es["translation_job"]["text"],
        "causo una buena impresion a Miller que le relato la historia."
    );

    let mut t_zh = bound();
    let mut cfg_zh = translate(1, "en", "translatedOnly");
    cfg_zh["eager"] = json!(true);
    cfg_zh["joined_speech"] = json!(true);
    run(&mut t_zh, cfg_zh);
    run(&mut t_zh, clock(1, 1_000_000));
    let mut zh_a = joined_part(
        1,
        "zh-Hans",
        "\u{8fd9}\u{662f}\u{65b0}\u{7bc7}\u{7ae0}\u{7684}\u{5f00}\u{3002}",
    );
    zh_a["continues"] = json!(true);
    zh_a["end_us"] = json!(7_000_000);
    let req_zh = run(&mut t_zh, zh_a);
    run(
        &mut t_zh,
        mock_reply(&req_zh, "This is the start of a new chapter."),
    );
    let mut zh_b = joined_part(2, "zh-Hans", "\u{59cb}\u{3002}");
    zh_b["start_us"] = json!(7_000_000);
    zh_b["end_us"] = json!(7_310_000);
    let pair_zh = run(&mut t_zh, zh_b);
    assert_eq!(
        pair_zh["translation_job"]["text"],
        "\u{8fd9}\u{662f}\u{65b0}\u{7bc7}\u{7ae0}\u{7684}\u{5f00}\u{59cb}\u{3002}"
    );
    let queued_zh = run(
        &mut t_zh,
        mock_reply(&pair_zh, "This marks the beginning of a new chapter."),
    );
    assert_eq!(queued_zh["status"], "queued");

    // 4. Remote ASR returning language="auto" with a -1 us sample-rounding overlap
    // still joins short tails while preserving outgoing source="auto".
    let mut t_auto = joined_timeline(true, 1_000_000);
    let mut auto_a = joined_part(1, "auto", "How acidic, basic, alkaline, the");
    auto_a["continues"] = json!(true);
    auto_a["end_us"] = json!(7_241_667);
    let req_auto = run(&mut t_auto, auto_a);
    run(
        &mut t_auto,
        mock_reply(
            &req_auto,
            "\u{9178}\u{6027}\u{8fd8}\u{662f}\u{78b1}\u{6027}\u{3002}",
        ),
    );
    let mut auto_b = joined_part(2, "auto", "chemical is.");
    auto_b["start_us"] = json!(7_241_666);
    auto_b["end_us"] = json!(7_861_666);
    let pair_auto = run(&mut t_auto, auto_b);
    assert_eq!(pair_auto["translation_job"]["source"], "auto");
    assert_eq!(
        pair_auto["translation_job"]["text"],
        "How acidic, basic, alkaline, the chemical is."
    );
}

#[test]
fn forced_cut_open_holds_only_short_fragments_and_dispatches_full_clauses_immediately() {
    let setup = || {
        let mut t = bound();
        let mut cfg = translate(1, "zh-Hans", "translatedOnly");
        cfg["eager"] = json!(true);
        cfg["semantic_hold"] = json!(true);
        run(&mut t, cfg);
        run(&mut t, clock(1, 1_000_000));
        t
    };

    // Short forced-cut fragment without strong stop is still held briefly.
    let mut t_short = setup();
    let mut short_cue = joined_part(1, "en", "We talked about the plan");
    short_cue["continues"] = json!(true);
    short_cue["pause_ms"] = json!(0);
    short_cue["end_us"] = json!(6_500_000);
    let short_res = run(&mut t_short, short_cue);
    assert!(short_res["translation_job"].is_null());
    assert_eq!(short_res["semantic_decision"]["action"], "hold");
    assert_eq!(short_res["semantic_decision"]["reason"], "forced_cut_open");

    // Full-length forced-cut clause without a grammatical connector dispatches immediately.
    let mut t_long = setup();
    let mut long_cue = joined_part(
        1,
        "en",
        "We talked about the schedule for the entire upcoming weekend broadcast",
    );
    long_cue["continues"] = json!(true);
    long_cue["pause_ms"] = json!(0);
    long_cue["end_us"] = json!(7_500_000);
    let long_res = run(&mut t_long, long_cue);
    assert!(long_res["translation_job"].is_object());
    assert!(long_res["semantic_decision"].is_null());

    // Acoustic pause >= 250ms without a grammatical connector dispatches immediately.
    let mut t_pause = setup();
    let mut paused_cue = joined_part(1, "en", "We talked about the plan");
    paused_cue["continues"] = json!(true);
    paused_cue["pause_ms"] = json!(300);
    paused_cue["end_us"] = json!(6_500_000);
    let pause_res = run(&mut t_pause, paused_cue);
    assert!(pause_res["translation_job"].is_object());
    assert!(pause_res["semantic_decision"].is_null());
}

#[test]
fn semantic_hold_buffers_incomplete_clauses_merges_and_releases_on_deadline() {
    let setup = |target: &str| {
        let mut t = bound();
        let mut cfg = translate(1, target, "translatedOnly");
        cfg["eager"] = json!(true);
        cfg["semantic_hold"] = json!(true);
        run(&mut t, cfg);
        run(&mut t, clock(1, 1_000_000));
        t
    };

    // 1. EN numeric tail held before dispatch, then merged into a single request.
    let mut t_en = setup("zh-Hans");
    let mut en1 = joined_part(1, "en", "Styles in the West could lag behind by 25.");
    en1["continues"] = json!(true);
    en1["end_us"] = json!(7_000_000);
    let held = run(&mut t_en, en1);
    assert!(held["translation_job"].is_null());
    assert_eq!(held["semantic_decision"]["action"], "hold");
    assert_eq!(held["semantic_decision"]["reason"], "numeric_tail");
    assert!(held["next_us"].as_i64().unwrap() < 5_000_000);

    let mut en2 = joined_part(2, "en", "to 30 years.");
    en2["start_us"] = json!(7_000_000);
    en2["end_us"] = json!(8_200_000);
    let merged = run(&mut t_en, en2);
    assert_eq!(merged["semantic_decision"]["action"], "merged");
    assert_eq!(
        merged["translation_job"]["text"],
        "Styles in the West could lag behind by 25 to 30 years."
    );
    let queued = run(
        &mut t_en,
        mock_reply(
            &merged,
            "\u{897f}\u{65b9}\u{98ce}\u{683c}\u{53ef}\u{80fd}\u{843d}\u{540e}25\u{5230}30\u{5e74}\u{3002}",
        ),
    );
    assert_eq!(queued["status"], "queued");
    assert_eq!(
        run(&mut t_en, clock(2, 5_100_000))["rows"][0]["body"],
        "\u{897f}\u{65b9}\u{98ce}\u{683c}\u{53ef}\u{80fd}\u{843d}\u{540e}25\u{5230}30\u{5e74}"
    );
    assert_eq!(
        run(&mut t_en, clock(3, 7_100_000))["rows"][0]["body"],
        "\u{897f}\u{65b9}\u{98ce}\u{683c}\u{53ef}\u{80fd}\u{843d}\u{540e}25\u{5230}30\u{5e74}\u{3002}"
    );

    // 2. JA clause connector held and merged cleanly.
    let mut t_ja = setup("zh-Hans");
    let mut ja1 = joined_part(
        1,
        "ja",
        "\u{7fbd}\u{3092}\u{6301}\u{3061}\u{7a7a}\u{3092}\u{98db}\u{3079}\u{308b}\u{306e}\u{3067}",
    );
    ja1["end_us"] = json!(7_000_000);
    let ja_held = run(&mut t_ja, ja1);
    assert!(ja_held["translation_job"].is_null());
    assert_eq!(ja_held["semantic_decision"]["reason"], "clause_connector");
    let mut ja2 = joined_part(
        2,
        "ja",
        "\u{6050}\u{7adc}\u{3060}\u{3068}\u{601d}\u{3063}\u{3066}\u{3044}\u{306a}\u{3044}\u{4eba}\u{3082}\u{3044}\u{307e}\u{3059}\u{3002}",
    );
    ja2["start_us"] = json!(7_000_000);
    ja2["end_us"] = json!(9_000_000);
    let ja_merged = run(&mut t_ja, ja2);
    assert_eq!(ja_merged["semantic_decision"]["action"], "merged");
    assert_eq!(
        ja_merged["translation_job"]["text"],
        "\u{7fbd}\u{3092}\u{6301}\u{3061}\u{7a7a}\u{3092}\u{98db}\u{3079}\u{308b}\u{306e}\u{3067}\u{6050}\u{7adc}\u{3060}\u{3068}\u{601d}\u{3063}\u{3066}\u{3044}\u{306a}\u{3044}\u{4eba}\u{3082}\u{3044}\u{307e}\u{3059}\u{3002}"
    );

    // 3. ZH complete sentence dispatches immediately; incomplete sentence releases at deadline.
    let mut t_zh = setup("en");
    let zh_done = run(
        &mut t_zh,
        joined_part(
            1,
            "zh-Hans",
            "\u{4eca}\u{5929}\u{7684}\u{5929}\u{6c14}\u{975e}\u{5e38}\u{597d}\u{3002}",
        ),
    );
    assert!(zh_done["translation_job"].is_object());
    run(
        &mut t_zh,
        mock_reply(&zh_done, "Today's weather is very nice."),
    );

    let mut zh_inc = joined_part(2, "zh-Hans", "\u{56e0}\u{4e3a}\u{4eca}\u{5929}\u{7684}");
    zh_inc["start_us"] = json!(8_000_000);
    zh_inc["end_us"] = json!(9_500_000);
    let zh_held = run(&mut t_zh, zh_inc);
    assert!(zh_held["translation_job"].is_null());
    assert_eq!(zh_held["semantic_decision"]["action"], "hold");
    let deadline = zh_held["semantic_decision"]["deadline_us"]
        .as_i64()
        .unwrap();
    let released = run(&mut t_zh, clock(2, deadline));
    assert_eq!(released["semantic_decision"]["action"], "release_budget");
    assert_eq!(
        released["translation_job"]["text"],
        "\u{56e0}\u{4e3a}\u{4eca}\u{5929}\u{7684}"
    );

    // 4. ES connector releases cleanly on speaker switch without cross-speaker merge.
    let mut t_es = setup("zh-Hans");
    let mut es1 = joined_part(1, "es", "El gobierno anuncio que");
    es1["speaker"] = json!(1);
    es1["end_us"] = json!(7_000_000);
    let es_held = run(&mut t_es, es1);
    assert!(es_held["translation_job"].is_null());
    assert_eq!(es_held["semantic_decision"]["reason"], "clause_connector");

    let mut es2 = joined_part(2, "es", "Buenas noches.");
    es2["speaker"] = json!(2);
    es2["start_us"] = json!(7_000_000);
    es2["end_us"] = json!(8_200_000);
    let es_rel = run(&mut t_es, es2);
    assert_eq!(es_rel["semantic_decision"]["action"], "release_boundary");
    assert_eq!(es_rel["translation_job"]["text"], "El gobierno anuncio que");

    // 5. Optional local semantic model hint ("continue" / "complete") refines ambiguous clauses.
    let mut t_model = setup("zh-Hans");
    let mut m1 = joined_part(1, "en", "The committee reviewed the proposal");
    m1["semantic_hint"] = json!("continue");
    m1["end_us"] = json!(7_000_000);
    let m1_res = run(&mut t_model, m1);
    assert!(m1_res["translation_job"].is_null());
    assert_eq!(m1_res["semantic_decision"]["action"], "hold");
    assert_eq!(m1_res["semantic_decision"]["reason"], "model_continue");

    let mut m2 = joined_part(2, "en", "before voting against it.");
    m2["start_us"] = json!(7_000_000);
    m2["end_us"] = json!(8_500_000);
    let m2_res = run(&mut t_model, m2);
    assert_eq!(m2_res["semantic_decision"]["action"], "merged");
    assert_eq!(
        m2_res["translation_job"]["text"],
        "The committee reviewed the proposal before voting against it."
    );

    // 6. P1 #1: Failed pre-merged translation must re-issue fallback retries with
    // tickets strictly greater than any later-dispatched job (no dropped retries).
    let mut t_retry = bound();
    let mut cfg_retry = translate(1, "zh-Hans", "bilingual");
    cfg_retry["eager"] = json!(true);
    cfg_retry["semantic_hold"] = json!(true);
    cfg_retry["max_in_flight"] = json!(3);
    run(&mut t_retry, cfg_retry);
    run(&mut t_retry, clock(1, 5_000_000));
    let mut r1 = joined_part(1, "en", "We should not");
    r1["start_us"] = json!(8_000_000);
    r1["end_us"] = json!(9_000_000);
    run(&mut t_retry, r1);
    let mut r2 = joined_part(2, "en", "accept this deal.");
    r2["start_us"] = json!(9_000_000);
    r2["end_us"] = json!(10_200_000);
    let merged_req = run(&mut t_retry, r2);
    let merged_ticket = merged_req["translation_job"]["ticket"].as_u64().unwrap();
    let mut r3 = joined_part(3, "en", "Another line arrives.");
    r3["start_us"] = json!(11_500_000);
    r3["end_us"] = json!(13_000_000);
    let later_req = run(&mut t_retry, r3);
    let later_jobs = later_req["translation_jobs"].as_array().unwrap();
    let highest_dispatched = later_jobs
        .iter()
        .filter_map(|j| j["ticket"].as_u64())
        .max()
        .unwrap();
    assert!(highest_dispatched > merged_ticket);
    let mut fail_reply = mock_reply(&merged_req, "");
    fail_reply["complete"] = json!(false);
    fail_reply["text"] = Value::Null;
    let after_fail = run(&mut t_retry, fail_reply);
    let retry_jobs = after_fail["translation_jobs"].as_array().unwrap();
    let retry_tickets: Vec<u64> = retry_jobs
        .iter()
        .filter_map(|j| {
            let text = j["text"].as_str()?;
            (text == "We should not" || text == "accept this deal.")
                .then(|| j["ticket"].as_u64().unwrap())
        })
        .collect();
    assert_eq!(retry_tickets.len(), 2);
    assert!(
        retry_tickets.iter().all(|&tk| tk > highest_dispatched),
        "fallback retry tickets {retry_tickets:?} must exceed highest dispatched {highest_dispatched}"
    );

    // 7. Merged two-cue pairs dispatch immediately without a secondary hold so long
    // merged sentences never consume the remaining headroom before audio onset.
    let mut t_two = setup("zh-Hans");
    let mut w1 = joined_part(1, "en", "Styles could lag behind by");
    w1["start_us"] = json!(8_000_000);
    w1["end_us"] = json!(9_000_000);
    assert_eq!(run(&mut t_two, w1)["semantic_decision"]["action"], "hold");
    let mut w2 = joined_part(2, "en", "25 to");
    w2["start_us"] = json!(9_000_000);
    w2["end_us"] = json!(10_000_000);
    let w2_res = run(&mut t_two, w2);
    assert_eq!(w2_res["semantic_decision"]["action"], "merged");
    assert_eq!(w2_res["translation_job"]["text"], "Styles could lag behind by 25 to");

    // 7b. Long single cues (>= 90 Latin chars) are never held for merging.
    let mut t_long = setup("zh-Hans");
    let mut long_es = joined_part(
        1,
        "es",
        "En las proximas horas esperamos cambios importantes en las temperaturas y viento fuerte en toda la costa",
    );
    long_es["start_us"] = json!(8_000_000);
    long_es["end_us"] = json!(12_000_000);
    let long_res = run(&mut t_long, long_es);
    assert!(long_res["semantic_decision"].is_null());
    assert!(long_res["translation_job"]["ticket"].is_u64());

    // 8. P2 #5: Auto-language Latin text (e.g. Spanish) is NOT misclassified as English.
    let mut t_auto = setup("zh-Hans");
    let mut auto_es = joined_part(1, "auto", "El presidente dijo que no");
    auto_es["start_us"] = json!(8_000_000);
    auto_es["end_us"] = json!(9_500_000);
    let auto_res = run(&mut t_auto, auto_es);
    // English negation list contains "no" or "not", so if misclassified as "en" it would hold.
    assert!(
        auto_res["semantic_decision"]["reason"].as_str() != Some("negation_tail"),
        "auto Latin text must not apply English negation list"
    );
}

#[test]
fn eager_timeout_advances_without_clock_and_paints_only_at_onset() {
    let mut t = bound();
    let mut config = translate(1, "fr", "bilingual");
    config["eager"] = json!(true);
    run(&mut t, config);
    let mut first = Value::Null;
    for (id, start, text) in [
        (1, 5, "Good morning."),
        (2, 8, "Thank you."),
        (3, 11, "Good night."),
    ] {
        let mut speech = cue(id, start * 1_000_000, (start + 2) * 1_000_000, text);
        speech["language"] = json!("en");
        speech["stage"] = json!("final");
        let reply = run(&mut t, speech);
        if id == 1 {
            first = reply;
        }
    }
    let mut timeout = mock_reply(&first, "");
    timeout["complete"] = json!(false);
    timeout["text"] = Value::Null;
    let second = run(&mut t, timeout);
    assert_eq!(second["translation_job"]["text"], "Thank you.");
    let third = run(&mut t, mock_reply(&second, "Merci."));
    assert_eq!(third["translation_job"]["text"], "Good night.");
    run(&mut t, mock_reply(&third, "Bonne nuit."));
    assert_eq!(run(&mut t, clock(1, 7_999_999))["rows"], json!([]));
    assert_eq!(
        run(&mut t, clock(2, 8_000_000))["rows"][1]["body"],
        "Merci."
    );
    assert_eq!(
        run(&mut t, clock(3, 11_000_000))["rows"][1]["body"],
        "Bonne nuit."
    );
}

#[test]
fn preview_reading_preserves_audio_and_hands_off_at_successor() {
    let mut t = bound();
    run(&mut t, clock(1, 5_586_393));
    let mut line = cue(1, 5_025_000, 5_945_000, "depending on how acidic");
    line["stage"] = json!("final");
    line["language"] = json!("en");
    line["readable_preview"] = json!(true);
    assert_eq!(run(&mut t, line.clone())["status"], "ready");
    let shown = run(&mut t, clock(2, 5_586_393));
    assert_eq!(shown["speech_end_us"], 5_945_000);
    assert_eq!(shown["speech_start_us"], 5_025_000);
    assert!(shown["next_us"].as_i64().unwrap() >= 6_586_393);
    assert_eq!(run(&mut t, clock(3, 5_970_470))["visible"]["id"], 1);
    line["start_us"] = json!(6_275_000);
    line["end_us"] = json!(7_745_000);
    line["id"] = json!(2);
    line["text"] = json!("or basic a chemical is");
    assert_eq!(run(&mut t, line)["next_us"], 6_275_000);
    assert_eq!(run(&mut t, clock(4, 6_275_000))["visible"]["id"], 2);
}

#[test]
fn preview_reading_allows_recent_results_but_never_replays_stale_speech() {
    let mut line = cue(1, 5_023_667, 5_943_667, "color depends on acidity");
    line["stage"] = json!("final");
    line["language"] = json!("en");
    line["readable_preview"] = json!(true);
    let mut t = bound();
    run(&mut t, clock(1, 5_991_118));
    assert_eq!(run(&mut t, line.clone())["status"], "ready");
    let shown = run(&mut t, clock(2, 5_991_118));
    assert_eq!(shown["visible"]["id"], 1);
    assert_eq!(shown["speech_start_by_us"], 6_443_667);
    assert_eq!(shown["next_us"], 7_191_118);
    assert!(run(&mut t, clock(3, 7_191_118))["visible"].is_null());
    let mut t = bound();
    run(&mut t, clock(1, 6_443_668));
    assert_eq!(
        run(&mut t, line.clone())["speech_drops"][0]["reason"],
        "late_start"
    );
    let mut t = bound();
    run(&mut t, clock(1, 5_991_118));
    line["stage"] = json!("track");
    assert_eq!(run(&mut t, line)["status"], "expired");
}

fn timed_line(id: u64, start: i64, end: i64, text: &str) -> Value {
    let mut line = cue(id, start, end, text);
    line["stage"] = json!("final");
    line["language"] = json!("en");
    line
}

#[test]
fn handoff_uses_the_next_actual_display_tick_or_the_current_natural_end() {
    for end in [10_150_000, 11_000_000] {
        for at in [10_300_000, 10_500_000, 10_500_001, 10_600_000] {
            let mut t = bound();
            run(&mut t, timed_line(1, 9_000_000, end, "First."));
            let first = run(&mut t, clock(1, 9_000_000));
            assert_eq!(first["speech_natural_until_us"], end);
            let prior = if end > at { json!(1) } else { Value::Null };
            assert_eq!(run(&mut t, clock(2, at - 1))["visible"]["id"], prior);
            let mut next = timed_line(2, 10_000_000, 14_000_000, "Next.");
            next["latest_start_us"] = json!(10_500_000);
            // A worker result and a UI poll can straddle the admission limit.
            assert_eq!(run(&mut t, next)["visible"]["id"], prior);
            let shown = run(&mut t, clock(3, at));
            if at <= 10_500_000 {
                assert_eq!(shown["visible"]["id"], 2);
                assert_eq!(shown["speech_start_us"], 10_000_000);
                assert_eq!(shown["speech_start_by_us"], 10_500_000);
                assert_eq!(run(&mut t, clock(4, 11_000_000))["visible"]["id"], 2);
            } else {
                assert_eq!(shown["visible"]["id"], prior);
                assert_eq!(run(&mut t, clock(4, 11_000_000))["rows"], json!([]));
            }
            assert_eq!(run(&mut t, clock(5, 14_000_000))["rows"], json!([]));
        }
    }
}

#[test]
fn missed_short_successor_does_not_evict_readable_line() {
    for middle_end in [10_025_000, 10_700_000] {
        let mut t = bound();
        run(&mut t, timed_line(1, 9_000_000, 11_000_000, "First."));
        run(&mut t, timed_line(2, 10_000_000, middle_end, "Middle."));
        run(&mut t, timed_line(3, 10_180_000, 12_000_000, "Last."));
        let first = run(&mut t, clock(1, 9_000_000));
        assert_eq!(first["next_us"], 10_000_000);
        assert_eq!(first["speech_natural_until_us"], 11_000_000);
        let late = run(&mut t, clock(2, 10_050_000));
        assert_eq!(late["visible"]["id"], 1);
        assert_eq!(late["next_us"], 10_180_000);
        assert_eq!(run(&mut t, clock(3, 10_180_000))["visible"]["id"], 3);
    }
}

#[test]
fn translation_must_be_displayable_before_it_can_replace_a_line() {
    for at in [10_300_000, 10_500_000, 10_500_001] {
        let mut t = bound();
        let mut config = translate(1, "fr", "translatedOnly");
        config["eager"] = json!(true);
        config["fallback"] = json!(false);
        run(&mut t, config);
        let a = run(
            &mut t,
            timed_line(1, 9_000_000, 11_000_000, "Good morning."),
        );
        run(&mut t, mock_reply(&a, "Bonjour."));
        let mut b = timed_line(2, 10_000_000, 14_000_000, "See you.");
        b["latest_start_us"] = json!(10_500_000);
        let b = run(&mut t, b);
        for (n, now) in [(1, 9_000_000), (2, 10_000_000), (3, at - 1)] {
            assert_eq!(run(&mut t, clock(n, now))["rows"][0]["body"], "Bonjour.");
        }
        run(&mut t, mock_reply(&b, "Au revoir."));
        let shown = run(&mut t, clock(4, at));
        let accepted = at <= 10_500_000;
        assert_eq!(
            shown["rows"][0]["body"],
            if accepted { "Au revoir." } else { "Bonjour." }
        );
        assert_eq!(
            run(&mut t, clock(5, 11_000_000))["rows"][0].is_object(),
            accepted
        );
    }
}

#[test]
fn concurrent_eager_translation_offers_multiple_jobs_and_accepts_out_of_order_replies() {
    let mut t = bound();
    let mut config = translate(1, "fr", "translatedOnly");
    config["eager"] = json!(true);
    config["fallback"] = json!(false);
    config["max_in_flight"] = json!(3);
    run(&mut t, config);

    let first = run(&mut t, timed_line(1, 3_000_000, 5_000_000, "Good morning."));
    assert_eq!(first["translation_jobs"].as_array().unwrap().len(), 1);
    let second = run(&mut t, timed_line(2, 5_500_000, 7_500_000, "How are you?"));
    let jobs = second["translation_jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0]["ticket"], 1);
    assert_eq!(jobs[1]["ticket"], 2);

    // Reply for ticket 2 arrives before ticket 1.
    let reply2 = run(
        &mut t,
        json!({
            "action": "translated",
            "generation": 1,
            "ticket": 2,
            "complete": true,
            "text": "Comment allez-vous?"
        }),
    );
    assert_eq!(reply2["status"], "queued");

    let reply1 = run(
        &mut t,
        json!({
            "action": "translated",
            "generation": 1,
            "ticket": 1,
            "complete": true,
            "text": "Bonjour."
        }),
    );
    assert_eq!(reply1["status"], "queued");

    assert_eq!(
        run(&mut t, clock(1, 3_000_000))["rows"][0]["body"],
        "Bonjour."
    );
    assert_eq!(
        run(&mut t, clock(2, 5_500_000))["rows"][0]["body"],
        "Comment allez-vous?"
    );
}

#[test]
fn caption_start_skips_terminally_rejected_first_cue_when_second_is_ready() {
    let mut t = bound();
    let mut config = translate(1, "zh-Hans", "translatedOnly");
    config["eager"] = json!(true);
    config["require_speech_translation"] = json!(true);
    config["max_in_flight"] = json!(2);
    run(&mut t, config);

    let mut first = timed_line(1, 1_000_000, 3_000_000, "\u{4eca}\u{5e74}\u{306f}\u{5b66}\u{751f}\u{304c}3\u{4eba}\u{3067}\u{3059}\u{3002}");
    first["language"] = json!("ja");
    let first_reply = run(&mut t, first);
    let mut second = timed_line(2, 3_100_000, 5_200_000, "\u{516c}\u{5712}\u{306f}\u{660e}\u{65e5}\u{306e}\u{671d}\u{306b}\u{958b}\u{304d}\u{307e}\u{3059}\u{3002}");
    second["language"] = json!("ja");
    let second_reply = run(&mut t, second);

    let probe = json!({
        "action": "clock",
        "binding": B,
        "sequence": 1,
        "running": false,
        "preroll": true,
        "position_us": 1_000_000,
        "startup_probe": {
            "elapsed_ms": 3000,
            "audio_end_us": 5_500_000,
            "video_end_us": 3_000_000,
            "expects_video": true
        }
    });
    assert_eq!(run(&mut t, probe.clone())["caption_start_phase"], "caption-start-unavailable");

    // First cue is terminally rejected (copied source), second cue succeeds.
    let rej = run(&mut t, mock_reply(&first_reply, "\u{4eca}\u{5e74}\u{306f}\u{5b66}\u{751f}\u{304c}3\u{4eba}\u{3067}\u{3059}\u{3002}"));
    assert_eq!(rej["status"], "rejected");
    assert_eq!(rej["translation_rejection"], "copied_source");

    let t2 = second_reply["translation_jobs"][1]["ticket"].as_u64().unwrap();
    let ok = run(
        &mut t,
        json!({
            "action": "translated",
            "generation": 1,
            "ticket": t2,
            "complete": true,
            "text": "\u{516c}\u{56ed}\u{660e}\u{65e9}\u{5f00}\u{653e}\u{3002}"
        }),
    );
    assert_eq!(ok["status"], "queued");
    assert_eq!(ok["caption_start_ready"], true);
    assert_eq!(ok["caption_start_phase"], "ready");
}

#[test]
fn preview_speech_reveals_up_to_200ms_early_without_cutting_previous_cue() {
    let mut t = bound();
    let mut c1 = cue(1, 2_000_000, 3_500_000, "First sentence ready early.");
    c1["stage"] = json!("final");
    c1["language"] = json!("en");
    c1["readable_preview"] = json!(true);
    let mut c2 = cue(2, 3_600_000, 4_800_000, "Second sentence after 100ms gap.");
    c2["stage"] = json!("final");
    c2["language"] = json!("en");
    c2["readable_preview"] = json!(true);
    let mut c3 = cue(3, 4_800_000, 5_800_000, "Third sentence back to back.");
    c3["stage"] = json!("final");
    c3["language"] = json!("en");
    c3["readable_preview"] = json!(true);

    assert_eq!(run(&mut t, c1)["status"], "ready");
    assert_eq!(run(&mut t, c2)["status"], "ready");
    assert_eq!(run(&mut t, c3)["status"], "ready");

    // Before the 200ms lead window: nothing visible, wakes at 1_800_000.
    let before = run(&mut t, clock(1, 1_799_000));
    assert!(before["visible"].is_null());
    assert_eq!(before["next_us"], 1_800_000);

    // At 200ms before onset: c1 appears early, preserving acoustic speech_start_us.
    let lead = run(&mut t, clock(2, 1_800_000));
    assert_eq!(lead["visible"]["id"], 1);
    assert_eq!(lead["speech_start_us"], 2_000_000);
    assert_eq!(lead["caption_presentation_us"], 1_800_000);
    // Next wakeup is c1's end (3_500_000), clamping c2's 200ms lead to the 100ms gap.
    assert_eq!(lead["next_us"], 3_500_000);

    // At 3_450_000 (50ms before c1 ends): c1 is still visible, never cut short by c2.
    assert_eq!(run(&mut t, clock(3, 3_450_000))["visible"]["id"], 1);

    // At 3_500_000 (c1 ends, 100ms before c2 onset): c2 reveals cleanly in the gap.
    let second = run(&mut t, clock(4, 3_500_000));
    assert_eq!(second["visible"]["id"], 2);
    assert_eq!(second["speech_start_us"], 3_600_000);
    assert_eq!(second["caption_presentation_us"], 3_500_000);
    // Back-to-back c3 has 0ms gap, so it waits until 4_800_000.
    assert_eq!(second["next_us"], 4_800_000);

    assert_eq!(run(&mut t, clock(5, 4_799_000))["visible"]["id"], 2);
    let third = run(&mut t, clock(6, 4_800_000));
    assert_eq!(third["visible"]["id"], 3);
    assert_eq!(third["caption_presentation_us"], 4_800_000);
}
