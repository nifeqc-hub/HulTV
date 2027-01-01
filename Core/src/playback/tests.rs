use super::*;

#[test]
fn rank_only_after_stable_output_and_clear_on_failure() {
    let mut p = Playback {
        optimize: true,
        ..Default::default()
    };
    let line = |slot| {
        Arc::new(Line {
            entry_id: 0,
            source_slot: slot,
            source_name: "".into(),
            address: slot.to_string(),
            agent_ref: None,
            credential_ref: None,
        })
    };
    let mut lines = vec![line(1), line(2)];
    p.select(vec![line(2)], 0);
    p.event(1, Event::Output, 1);
    for t in (5001..=30001).step_by(5000) {
        p.event(1, Event::Output, t);
    }
    p.rank(&mut lines);
    assert_eq!(lines[0].source_slot, 2);
    p.event(1, Event::Failure, 30002);
    lines.reverse();
    p.rank(&mut lines);
    assert_eq!(lines[0].source_slot, 1);
}

mod engine_tests {
    use super::*;

    fn line(slot: u32) -> Arc<Line> {
        Arc::new(Line {
            entry_id: 0,
            source_slot: slot,
            source_name: slot.to_string().into(),
            address: format!("path-{slot}"),
            agent_ref: None,
            credential_ref: Some(format!("vault-{slot}").into()),
        })
    }

    #[test]
    fn retries_keep_selection_but_an_intervening_selection_cancels_it() {
        let mut p = Playback::default();
        assert!(matches!(
            p.select(vec![line(1), line(2)], 0),
            Some(Command::Start {
                continuing: false,
                ..
            })
        ));
        p.event(1, Event::Failure, 1);
        assert!(matches!(
            p.event(1, Event::Released, 2),
            Some(Command::Start {
                continuing: true,
                ..
            })
        ));
        p.event(2, Event::Failure, 3);
        p.select(vec![line(3)], 4);
        assert!(matches!(
            p.event(2, Event::Released, 5),
            Some(Command::Start {
                continuing: false,
                ..
            })
        ));
    }

    #[test]
    fn preview_and_hold_never_confirm_playback() {
        let mut p = Playback::default();
        p.select(vec![line(1)], 0);
        assert!(p.event(1, Event::Preview, 100).is_none());
        p.event(1, Event::Suspended, 101);
        for event in [Event::Tick, Event::Output, Event::Failure] {
            assert!(p.event(1, event, 20000).is_none());
        }
        assert!(p.event(1, Event::Resumed, 20001).is_none());
        assert!(p.event(1, Event::Tick, 20002).is_none());
        assert!(matches!(
            p.event(1, Event::Output, 20003),
            Some(Command::Playing { .. })
        ));
        p.event(1, Event::Suspended, 20004);
        p.event(1, Event::Resumed, 40000);
        assert!(p.event(1, Event::Tick, 40001).is_none());
        assert!(p.event(1, Event::Output, 40002).is_none());
        p.event(1, Event::Suspended, 40003);
        assert!(p.stop(40004).is_some());
        p.event(1, Event::Released, 40005);
        assert!(p.is_idle());
    }

    #[test]
    fn preview_cannot_extend_startup_deadline() {
        let mut p = Playback::default();
        p.select(vec![line(1)], 0);
        assert!(p.event(1, Event::Preview, 12000).is_some());
    }

    #[test]
    fn delayed_start_allowance_is_bounded_and_never_refreshes_the_deadline() {
        let mut p = Playback::default();
        p.next_engine = Engine::TvEngine;
        p.remaining.push(line(1));
        let _ = p.start(0);
        assert!(p.event(1, Event::DelayedStartup, 10).is_none());
        assert!(p.event(1, Event::Tick, 12_000).is_none());
        assert!(p.event(1, Event::DelayedStartup, 30_000).is_none());
        assert!(p.event(1, Event::Tick, 32_000).is_some());
    }

    #[test]
    fn source_start_excludes_model_preparation_without_extending_the_budget_twice() {
        for (delayed, budget) in [(false, 12_000), (true, 32_000)] {
            let mut p = Playback::default();
            p.next_engine = Engine::TvEngine;
            p.remaining.push(line(1));
            let _ = p.start(0);
            let source_start = 62_000;
            if delayed {
                p.event(1, Event::DelayedStartup, source_start);
            }
            assert!(p.event(1, Event::SourceStarted, source_start).is_none());
            assert!(p.event(1, Event::Tick, source_start + 500).is_none());
            assert!(
                p.event(1, Event::SourceStarted, source_start + budget - 2)
                    .is_none()
            );
            assert!(p.event(1, Event::Tick, source_start + budget - 1).is_none());
            assert!(p.event(1, Event::Tick, source_start + budget).is_some());
        }
    }

    #[test]
    fn caption_startup_preserves_route_failover_on_media_errors() {
        let mut p = Playback::default();
        p.next_engine = Engine::TvEngine;
        p.remaining.push(line(2));
        p.remaining.push(line(1));
        assert!(matches!(p.start(0), Command::Start { source_slot: 1, .. }));
        assert!(p.event(1, Event::CaptionStartup, 10).is_none());
        assert!(p.event(1, Event::SourceStarted, 20).is_none());
        assert!(p
            .handle_event(1, Event::Failure, Some("caption-start-media|http-404"), 1_000)
            .is_some());
        assert!(matches!(
            p.event(1, Event::Released, 1_010),
            Some(Command::Start { source_slot: 2, .. })
        ));
    }

    #[test]
    fn caption_startup_stops_failover_on_recognition_or_translation_failure() {
        let mut p = Playback::default();
        p.next_engine = Engine::TvEngine;
        p.remaining.push(line(2));
        p.remaining.push(line(1));
        assert!(matches!(p.start(0), Command::Start { source_slot: 1, .. }));
        assert!(p.event(1, Event::CaptionStartup, 10).is_none());
        assert!(p
            .handle_event(1, Event::Failure, Some("caption-start-recognition"), 1_000)
            .is_some());
        assert!(matches!(
            p.event(1, Event::Released, 1_010),
            Some(Command::End {
                reason: "caption-start-unavailable",
                ..
            })
        ));
    }

    #[test]
    fn caption_startup_does_not_demote_tve_to_system_player() {
        let mut p = Playback::default();
        p.next_engine = Engine::TvEngine;
        p.remaining.push(line(1));
        assert!(matches!(
            p.start(0),
            Command::Start {
                engine: Engine::TvEngine,
                source_slot: 1,
                ..
            }
        ));
        assert!(p.event(1, Event::CaptionStartup, 10).is_none());
        assert!(p.event(1, Event::SourceStarted, 20).is_none());
        assert!(p
            .handle_event(1, Event::Failure, Some("caption-start-media"), 8_500)
            .is_some());
        assert!(matches!(
            p.event(1, Event::Released, 8_510),
            Some(Command::End {
                reason: "exhausted",
                ..
            })
        ));
    }

    fn switched(backup: bool) -> Playback {
        let mut p = Playback::default();
        let mut lines = vec![line(2)];
        if backup {
            lines.push(line(1));
        }
        p.select(lines, 0);
        assert!(p.switch_engine(Engine::TvEngine, 1).is_none());
        p.event(1, Event::Output, 2);
        assert!(p.switch_engine(Engine::System, 3).is_none());
        assert!(matches!(
            p.switch_engine(Engine::TvEngine, 4),
            Some(Command::Release {
                attempt: 1,
                reason: ReleaseReason::ManualEngine
            })
        ));
        assert!(p.switch_engine(Engine::TvEngine, 5).is_none());
        assert!(matches!(
            p.event(1, Event::Released, 6),
            Some(Command::Start {
                continuing: false,
                engine: Engine::TvEngine,
                source_slot: 2,
                attempt: 2,
                ..
            })
        ));
        assert!(p.event(1, Event::Failure, 7).is_none());
        p
    }

    #[test]
    fn reconnect_has_a_single_budget_and_does_not_republish_history() {
        let mut p = switched(false);
        assert!(matches!(
            p.event(2, Event::Output, 10),
            Some(Command::Playing { .. })
        ));
        assert!(p.event(2, Event::Recovering, 9010).is_none());
        assert!(p.event(2, Event::Tick, 10010).is_none());
        assert!(p.event(2, Event::Output, 14000).is_none());
        assert!(p.event(2, Event::Tick, 23999).is_none());
        assert!(matches!(
            p.event(2, Event::Tick, 24000),
            Some(Command::Release { .. })
        ));

        let mut p = switched(false);
        p.event(2, Event::Output, 10);
        p.event(2, Event::Recovering, 9010);
        p.event(2, Event::Recovering, 19010);
        assert!(matches!(
            p.event(2, Event::Tick, 21010),
            Some(Command::Release { .. })
        ));
        assert!(matches!(
            p.event(2, Event::Released, 21011),
            Some(Command::Start {
                source_slot: 2,
                engine: Engine::System,
                ..
            })
        ));
    }

    #[test]
    fn recovery_cannot_extend_initial_start_system_playback_or_release() {
        let mut p = switched(false);
        p.event(2, Event::Recovering, 11000);
        assert!(p.event(2, Event::Tick, 12006).is_some());
        p.event(2, Event::Recovering, 14000);
        assert!(matches!(
            p.event(2, Event::Tick, 15006),
            Some(Command::End {
                reason: "releaseFailed",
                ..
            })
        ));

        let mut p = Playback::default();
        p.select(vec![line(1)], 0);
        p.event(1, Event::Output, 10);
        p.event(1, Event::Recovering, 9010);
        assert!(p.event(1, Event::Tick, 10010).is_some());
    }

    #[test]
    fn reconnect_preroll_allowance_requires_confirmation_for_each_attempt() {
        let mut p = switched(false);
        p.event(2, Event::DelayedStartup, 9);
        p.event(2, Event::Output, 10);
        p.event(2, Event::Recovering, 9010);
        assert!(matches!(
            p.event(2, Event::Tick, 21010),
            Some(Command::Release { .. })
        ));

        let mut p = switched(false);
        p.event(2, Event::Output, 10);
        p.event(2, Event::Recovering, 9010);
        p.event(2, Event::DelayedStartup, 9011);
        assert!(p.event(2, Event::Tick, 21010).is_none());
        p.event(2, Event::DelayedStartup, 30_000);
        assert!(p.event(2, Event::Tick, 31_009).is_none());
        assert!(matches!(
            p.event(2, Event::Tick, 31_010),
            Some(Command::Release { .. })
        ));

        let mut p = switched(false);
        p.event(2, Event::Output, 10);
        p.event(2, Event::Recovering, 9010);
        p.event(2, Event::DelayedStartup, 9011);
        assert!(matches!(
            p.event(2, Event::Failure, 9012),
            Some(Command::Release { .. })
        ));
    }

    #[test]
    fn engine_failure_retries_same_line_once_before_backup() {
        for (playing, event) in [
            (false, Event::Failure),
            (false, Event::Tick),
            (true, Event::Tick),
        ] {
            let mut p = switched(true);
            if playing {
                p.event(2, Event::Output, 8);
            }
            assert!(matches!(
                p.event(2, event, 12006),
                Some(Command::Release { attempt: 2, .. })
            ));
            assert!(matches!(
                p.event(2, Event::Released, 12007),
                Some(Command::Start {
                    attempt: 3,
                    engine: Engine::System,
                    source_slot: 2,
                    address,
                    credential_ref: Some(key),
                    ..
                }) if address == "path-2" && key == "vault-2"
            ));
            p.event(3, Event::Failure, 12008);
            assert!(matches!(
                p.event(3, Event::Released, 12009),
                Some(Command::Start {
                    engine: Engine::System,
                    source_slot: 1,
                    ..
                })
            ));
        }
    }

    #[test]
    fn single_line_never_expands_and_stop_cancels_pending_return() {
        let mut p = switched(false);
        p.event(2, Event::Output, 8);
        p.switch_engine(Engine::System, 9);
        p.event(2, Event::Released, 10);
        p.event(3, Event::Failure, 11);
        assert!(matches!(
            p.event(3, Event::Released, 12),
            Some(Command::End {
                reason: "exhausted",
                ..
            })
        ));
        let mut p = switched(true);
        p.event(2, Event::Failure, 8);
        p.stop(9);
        assert!(matches!(
            p.event(2, Event::Released, 10),
            Some(Command::End { .. })
        ));
        assert!(p.is_idle());
    }

    #[test]
    fn system_playing_stall_reconnects_once_and_resets_after_stable_playback() {
        let mut p = Playback::default();
        assert!(matches!(
            p.select(vec![line(1)], 0),
            Some(Command::Start {
                attempt: 1,
                engine: Engine::System,
                source_slot: 1,
                ..
            })
        ));
        assert!(matches!(
            p.event(1, Event::Output, 1_000),
            Some(Command::Playing { attempt: 1 })
        ));
        // Mid-stream stall reconnects once on the same line instead of exhausting.
        assert!(matches!(
            p.event(1, Event::Tick, 11_000),
            Some(Command::Release {
                attempt: 1,
                reason: ReleaseReason::NoOutput
            })
        ));
        assert!(matches!(
            p.event(1, Event::Released, 11_010),
            Some(Command::Start {
                attempt: 2,
                engine: Engine::System,
                source_slot: 1,
                ..
            })
        ));
        assert!(matches!(
            p.event(2, Event::Output, 12_000),
            Some(Command::Playing { attempt: 2 })
        ));
        // A second stall before 30s of stable playback does not loop forever.
        assert!(matches!(
            p.event(2, Event::Tick, 22_000),
            Some(Command::Release {
                attempt: 2,
                reason: ReleaseReason::NoOutput
            })
        ));
        assert!(matches!(
            p.event(2, Event::Released, 22_010),
            Some(Command::End {
                reason: "exhausted",
                ..
            })
        ));

        // After 30s of stable playback, the reconnect allowance resets.
        let mut p = Playback::default();
        p.select(vec![line(1)], 0);
        p.event(1, Event::Output, 1_000);
        p.event(1, Event::Tick, 11_000);
        assert!(matches!(
            p.event(1, Event::Released, 11_010),
            Some(Command::Start { attempt: 2, .. })
        ));
        p.event(2, Event::Output, 12_000);
        for t in (17_000..=42_000).step_by(5_000) {
            p.event(2, Event::Output, t);
        }
        assert!(matches!(
            p.event(2, Event::Tick, 52_000),
            Some(Command::Release {
                attempt: 2,
                reason: ReleaseReason::NoOutput
            })
        ));
        assert!(matches!(
            p.event(2, Event::Released, 52_010),
            Some(Command::Start {
                attempt: 3,
                engine: Engine::System,
                source_slot: 1,
                ..
            })
        ));
    }

    #[test]
    fn tvengine_network_startup_failure_skips_system_fallback() {
        for code in ["Expired", "network-timeout", "network-io"] {
            let mut p = switched(true);
            assert!(matches!(
                p.handle_event(2, Event::Failure, Some(code), 9_752),
                Some(Command::Release { attempt: 2, .. })
            ));
            assert!(
                matches!(
                    p.event(2, Event::Released, 9_760),
                    Some(Command::Start {
                        attempt: 3,
                        engine: Engine::TvEngine,
                        source_slot: 1,
                        ..
                    })
                ),
                "code={code} should skip system fallback and try backup on TvEngine"
            );
        }
    }

    #[test]
    fn tvengine_reopens_a_rejected_live_binding_once() {
        let mut p = switched(true);
        p.event(2, Event::CaptionStartup, 9);
        assert!(matches!(
            p.event(2, Event::Output, 10),
            Some(Command::Playing { .. })
        ));
        assert!(matches!(
            p.handle_event(2, Event::Failure, Some("InvalidIdentity"), 500),
            Some(Command::Release { attempt: 2, .. })
        ));
        assert!(matches!(
            p.event(2, Event::Released, 510),
            Some(Command::Start {
                attempt: 3,
                engine: Engine::TvEngine,
                source_slot: 2,
                ..
            })
        ));
        p.event(3, Event::CaptionStartup, 520);
        p.event(3, Event::Output, 530);
        assert!(matches!(
            p.handle_event(3, Event::Failure, Some("InvalidIdentity"), 550),
            Some(Command::Release { attempt: 3, .. })
        ));
        assert!(!matches!(
            p.event(3, Event::Released, 560),
            Some(Command::Start {
                engine: Engine::TvEngine,
                source_slot: 2,
                ..
            })
        ));
    }

    #[test]
    fn tvengine_decoder_failure_switches_to_system_with_shorter_fallback_timeout() {
        let mut p = switched(true);
        assert!(matches!(
            p.handle_event(2, Event::Failure, Some("decode-failed"), 500),
            Some(Command::Release { attempt: 2, .. })
        ));
        assert!(matches!(
            p.event(2, Event::Released, 510),
            Some(Command::Start {
                attempt: 3,
                engine: Engine::System,
                source_slot: 2,
                ..
            })
        ));
        // System fallback uses a shorter 7s startup watchdog instead of 12s.
        assert!(p.event(3, Event::Tick, 7_509).is_none());
        assert!(matches!(
            p.event(3, Event::Tick, 7_510),
            Some(Command::Release {
                attempt: 3,
                reason: ReleaseReason::NoOutput,
            })
        ));
    }

    #[test]
    fn latest_channel_wins_unless_release_times_out() {
        for timeout in [false, true] {
            let mut p = switched(true);
            p.event(2, Event::Failure, 8);
            p.select(vec![line(3)], 9);
            if timeout {
                assert!(matches!(
                    p.event(2, Event::Tick, 3008),
                    Some(Command::End {
                        reason: "releaseFailed",
                        ..
                    })
                ));
                assert!(p.event(2, Event::Released, 3010).is_none());
                assert!(p.is_idle());
            } else {
                assert!(matches!(
                    p.event(2, Event::Released, 10),
                    Some(Command::Start {
                        engine: Engine::System,
                        source_slot: 3,
                        ..
                    })
                ));
            }
        }
    }
}
