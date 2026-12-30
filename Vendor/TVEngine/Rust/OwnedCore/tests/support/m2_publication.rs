//! Private production-layer composition for the existing M2 expiry selector.
//! No second parser, runtime hook, synthetic ParseContext or native IO claim.
use super::*;
use crate::tests::v1_scope;

pub(crate) fn verify_stop_after_successful_parse() {
    v1_scope::idle();
    let mut f = v1_scope::Fixture::new(989, v1_scope::limits());
    f.activate();
    let request = f.scope.begin_media_source(v1_scope::MASTER_URL.into(), clock_now_ns()).unwrap()
        .fetch.expect("actual source-issued master request");
    assert_eq!(request.key, f.key);
    let buffer = f.scope.open_media_body(MediaBodyResponse {
        request_id: request.id, key: request.key.clone(), final_url: request.url.clone(),
        status: 200, content_length: Some(v1_scope::MASTER.len() as u64), content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buffer);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buffer, v1_scope::MASTER.as_ptr(),
        v1_scope::MASTER.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(unsafe { tve_rust_buffer_seal(1, buffer, v1_scope::MASTER.len() as u64, clock_now_ns()) }, 0);
    let completion = f.completion(&request, v1_scope::MASTER.len());
    let owner = {
        let g = ledger::lock(true).unwrap();
        let scope = g.scopes.iter().flatten().find(|s| s.key == f.key).unwrap();
        assert!(scope.media.as_ref().unwrap().source_scheduled());
        scope.id
    };
    // These are the exact private production stages called by parse_master.
    // Completion is the existing pure-core fixture input, not an HTTP receipt.
    let observed = clock_now_ns();
    let ctx = begin(owner, buffer, &completion, observed).unwrap();
    let parsed = read(&ctx, &completion, |bytes, _| crate::source::master(bytes, &completion.final_url));
    assert!(parsed.is_ok(), "actual parser must succeed before this Stop cut");
    assert_eq!(parsed.as_ref().unwrap().video, "https://v1.invalid/video.m3u8");
    assert_eq!(parsed.as_ref().unwrap().audio, "https://v1.invalid/audio.m3u8");
    let live = f.scope.media_snapshot().unwrap();
    assert_eq!(live.parsing, 1);
    assert!(live.dynamic_metadata_bytes >= 2 * 1024 * 1024);
    f.scope.stop_media(None).unwrap(); // Actual public Root Stop, after ParsedOk.
    assert_eq!(f.scope.media_snapshot().unwrap().parsing, 1,
        "Stop cannot erase the still-live parse reservation");
    let published = Cell::new(false);
    let outcome: Result<SelectedPlaylists, CoreError> = finish(owner, &ctx, parsed, observed, |_, _, _| {
        published.set(true);
        panic!("M2_POST_STOP_PUBLICATION: successful parse bypassed the final admission gate");
    });
    // Drop the real context before Fixture attempts terminal/physical return:
    // it still owns the request/backing even after finish cleared active parsing.
    drop(ctx);
    assert!(!published.get());
    assert!(matches!(outcome, Err(CoreError::Revoked)));
    assert_eq!(f.scope.snapshot().first_error, None);
    assert_eq!(f.scope.media_recovery_snapshot().unwrap().last_source_error, Some(CoreError::Revoked));
    let returned = f.scope.media_snapshot().unwrap();
    assert_eq!((returned.parsing, returned.active_fetches, returned.queued), (0, 0, 0));
    assert_eq!(returned.dynamic_metadata_bytes, 0,
        "actual scratch/request metadata must leave with the dropped context");
    f.finish();
    v1_scope::idle();
    println!("M2_CORE_PUBLICATION actualParser=Ok stopAfterRead=1 finalGate=Revoked publication=0 originalCause=None scratchRequestBody=returned nativeEffect=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn initial_fetch_preserves_unit_identity_for_late_output() {
    use v1_scope::*;

    idle();
    let assets = read_inputs();
    let mut f = Fixture::media_session(990, limits());
    let mut step = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap();
    let video_path = media_path("video", 0);
    let audio_path = media_path("audio", 0);
    let mut roles = vec![
        (FetchKind::Master, "master.m3u8"),
        (FetchKind::VideoPlaylist, "video.m3u8"),
        (FetchKind::AudioPlaylist, "audio.m3u8"),
        (FetchKind::Initialization, "video/init-a1.mp4"),
        (FetchKind::Initialization, "audio/init.mp4"),
        (FetchKind::Media, video_path),
        (FetchKind::Media, audio_path),
    ];
    for _ in 0..7 {
        let request = step.fetch.take().expect("initial source request");
        assert_eq!(request.key, f.key);
        let role = roles.iter().position(|(kind, path)| {
            request.kind == *kind && request.url.strip_prefix("https://v1.invalid/") == Some(*path)
        }).expect("distinct initial request role");
        roles.remove(role);
        let bytes = m2_source_bytes(&request, &assets, false);
        step = m2_complete(&mut f, &request, &bytes);
    }
    assert!(roles.is_empty() && step.fetch.is_none() && step.effect.is_none());

    let identities = {
        let g = ledger::lock(true).unwrap();
        let scope = g.scopes.iter().flatten().find(|s| s.key == f.key).unwrap();
        let m = scope.media.as_ref().unwrap();
        assert_eq!(m.units.len(), 2);
        [(MediaKind::Video, video_path), (MediaKind::Audio, audio_path)]
            .map(|(kind, path)| {
                let unit = m.units.iter().find(|u| u.init.kind == kind).unwrap();
                let binding = &unit.binding;
                let role = if kind == MediaKind::Video { 1 } else { 2 };
                assert_eq!(binding.source, f.key.source);
                assert_eq!(binding.generation, f.key.source_generation);
                assert_eq!(binding.track, Id128 { hi: 1, lo: role });
                assert_eq!(binding.playlist, Id128 { hi: 2, lo: role });
                assert_eq!((binding.playlist_revision, binding.msn, binding.dsn), (1, 0, 0));
                assert_eq!(binding.init_digest, unit.init.digest);
                assert_eq!(binding.config_digest, unit.init.configuration_digest);
                assert_eq!((binding.byte_origin, binding.byte_count), (0, assets[path].len() as u64));
                assert_eq!(binding.resource.hi, 1);
                assert_ne!(binding.resource.lo, 0);
                assert_ne!(unit.id, 0);
                (unit.id, binding.clone())
            })
    };
    assert_ne!(identities[0].0, identities[1].0);
    assert_ne!(identities[0].1.resource, identities[1].1.resource);

    let renderer = renderer_binding(&f);
    f.scope.bind_media_renderer(renderer.clone(), clock_now_ns()).unwrap();
    f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
    f.scope.media_ingress_supply(f.key.clone(), renderer.schedule_revision, 4, 4, clock_now_ns()).unwrap();
    let video = accept_returned(&mut f, MediaKind::Video);
    let audio = accept_returned(&mut f, MediaKind::Audio);

    let output_bits = |packets: [&MediaPacket; 2]| {
        let g = ledger::lock(true).unwrap();
        let scope = g.scopes.iter().flatten().find(|s| s.key == f.key).unwrap();
        let m = scope.media.as_ref().unwrap();
        std::array::from_fn::<_, 2, _>(|index| {
            let packet = packets[index];
            let expected = &identities[index];
            let token = m.tokens.iter().find(|t| t.id == packet.token).unwrap();
            assert!(token.state == TokenState::Returned);
            assert!(token.lease.is_none() && token.native_context_bytes == 0);
            assert_eq!(token.ordinal, packet.binding.ordinal);
            assert_eq!(token.unit, expected.0);
            let unit = m.units.iter().find(|u| u.id == token.unit).unwrap();
            for actual in [&unit.binding, &packet.binding.unit] {
                let binding = &expected.1;
                assert_eq!((actual.source, actual.generation, actual.track, actual.playlist),
                           (binding.source, binding.generation, binding.track, binding.playlist));
                assert_eq!((actual.playlist_revision, actual.msn, actual.dsn),
                           (binding.playlist_revision, binding.msn, binding.dsn));
                assert_eq!(actual.init_digest, binding.init_digest);
                assert_eq!(actual.config_digest, binding.config_digest);
                assert_eq!((actual.resource, actual.byte_origin, actual.byte_count),
                           (binding.resource, binding.byte_origin, binding.byte_count));
            }
            token.output_bits
        })
    };
    assert_eq!(output_bits([&video, &audio]), [0, 0]);

    let fact = output_fact(&f, &renderer, &video, MediaOutputFactKind::VideoDecoded, 1);
    f.scope.record_media_output(fact, clock_now_ns()).unwrap();
    assert_eq!(output_bits([&video, &audio]), [1, 0]);
    f.finish();
    idle();
}

#[test]
fn preview_reads_live_aac_on_the_render_axis_without_consuming_packets() {
    use v1_scope::*;

    let fixed = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../TestStreams/fixed");
    let mut f = Fixture::media_session(991, limits());
    let mut step = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap();
    for _ in 0..7 {
        let request = step.fetch.take().expect("initial media request");
        let path = request.url.strip_prefix("https://v1.invalid/").unwrap();
        let bytes = std::fs::read(fixed.join(path)).unwrap();
        let buffer = f.scope.open_media_body(MediaBodyResponse {
            request_id: request.id, key: request.key.clone(), final_url: request.url.clone(),
            status: 200, content_length: Some(bytes.len() as u64), content_range: None,
        }, clock_now_ns()).unwrap();
        f.buffers.push(buffer);
        assert_eq!(unsafe {
            tve_rust_buffer_append(1, buffer, bytes.as_ptr(), bytes.len() as u64, clock_now_ns())
        }, 0);
        assert_eq!(unsafe { tve_rust_buffer_seal(1, buffer, bytes.len() as u64, clock_now_ns()) }, 0);
        step = f.scope.complete_media_fetch(buffer, f.completion(&request, bytes.len()), clock_now_ns()).unwrap();
    }
    let renderer = renderer_binding(&f);
    f.scope.bind_media_renderer(renderer.clone(), clock_now_ns()).unwrap();
    f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();

    let before = f.scope.media_snapshot().unwrap();
    let preview_scope = f.scope.clone();
    let preview = |cursor, clock| preview_scope.preview_media_audio(renderer.clone(), 1, cursor, clock, clock_now_ns()).unwrap();
    let first = preview(0, time(0, 1));
    assert_eq!(first.len(), 32);
    // Exercise dispatch only. The fixture contains AAC bytes, so change just
    // the codec tag and restore it before asking the renderer to consume it.
    for codec in [MediaCodec::Mp2, MediaCodec::Mp3, MediaCodec::Ac3,
                  MediaCodec::Eac3, MediaCodec::Opus, MediaCodec::Aac] {
        {
            let mut g = ledger::lock(false).unwrap();
            let scope = g.scopes.iter_mut().flatten().find(|s| s.key == f.key).unwrap();
            for u in &mut scope.media.as_mut().unwrap().units {
                if u.init.kind == MediaKind::Audio { u.init.codec = codec; }
            }
        }
        let packets = preview(0, time(0, 1));
        assert_eq!(packets.len(), first.len());
        for (actual, expected) in packets.iter().zip(&first) {
            assert_eq!(actual.token, expected.token);
            assert_eq!(actual.pts, expected.pts);
            assert_eq!(actual.duration, expected.duration);
            assert_eq!(actual.configuration_digest, expected.configuration_digest);
            assert_eq!(actual.payload, expected.payload);
        }
    }
    assert!(first.windows(2).all(|w| w[0].token < w[1].token));
    let next = preview(first.last().unwrap().token, time(0, 1));
    assert!(next.first().unwrap().token > first.last().unwrap().token);
    let late = preview(0, time(16, 1));
    assert!(late.is_empty());
    let after = f.scope.media_snapshot().unwrap();
    assert_eq!((before.queued, before.reserved, before.accepted, before.queued_bytes),
        (after.queued, after.reserved, after.accepted, after.queued_bytes));

    let playback = f.reserve(MediaKind::Audio);
    let timing = f.scope.media_render_timing(f.key.clone(), playback.token, clock_now_ns()).unwrap();
    assert_eq!(first[0].token, playback.token);
    assert_eq!(first[0].pts, timing.pts);
    assert_eq!(first[0].duration, timing.duration);
    assert_eq!(first[0].payload, {
        let (ptr, len) = resource::view(playback.lease).unwrap();
        unsafe { std::slice::from_raw_parts(ptr, len) }
    });
    // A live window may start well beyond zero while the native clock is
    // held. Move the fixture's render origin and publish its first audio
    // output, just as an already mapped live window would.
    {
        let mut g = ledger::lock(false).unwrap();
        let index = g.scopes.iter().position(|entry| entry.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
        let mapping = g.scope_mut(index).media.as_mut().unwrap().startup.mapping.as_mut().unwrap();
        mapping.origin_programme = map_programme(mapping.origin_programme, time(-8, 1)).unwrap();
    }
    f.scope.accept_media_packet(f.key.clone(), playback.token, clock_now_ns()).unwrap();
    let shifted = f.scope.media_render_timing(f.key.clone(), playback.token, clock_now_ns()).unwrap();
    f.scope.record_media_output(MediaOutputFact {
        binding: renderer.clone(), sequence: 1, token: playback.token,
        kind: MediaOutputFactKind::AudioBackendAccepted,
        actual_pts: shifted.pts, actual_duration: shifted.duration,
    }, clock_now_ns()).unwrap();
    let shifted_preview = preview(0, time(0, 1));
    assert_eq!(shifted_preview.first().unwrap().pts, shifted.pts);

    assert!(matches!(
        f.scope.preview_media_audio(renderer, 2, 0, time(0, 1), clock_now_ns()),
        Err(CoreError::StaleAck)
    ));
    drop(preview_scope);
    f.finish();
}

#[test]
fn paired_map_audio_preview_with_stationary_video() {
    use v1_scope::*;
    let output = std::process::Command::new("ffmpeg").args([
        "-v","error","-f","lavfi","-i","testsrc2=size=160x96:rate=25",
        "-f","lavfi","-i","sine=sample_rate=48000","-t","6","-c:v","libx264","-g","25",
        "-bf","0","-c:a","aac","-movflags","+frag_keyframe+empty_moov+default_base_moof",
        "-f","mp4","pipe:1"]).output().unwrap();
    assert!(output.status.success());
    let bytes = output.stdout;
    let mut parts = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let len = u32::from_be_bytes(bytes[at..at+4].try_into().unwrap()) as usize;
        assert!(len >= 8);
        if &bytes[at+4..at+8] == b"moof" { parts.push(at); }
        at += len;
    }
    assert_eq!(parts.len(), 6);
    let map = &bytes[..parts[0]];
    let (pair, _) = crate::fmp4::paired_init(map, &|| false).unwrap();
    let mut list = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-MAP:URI=\"init.mp4\"\n");
    for n in 0..5 { list.push_str(&format!("#EXTINF:1.0,\n{n}.m4s\n")); }
    let mut f = Fixture::media_session(993, limits());
    f.scope.request_media_live_preroll(clock_now_ns()).unwrap();
    let mut step = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap();
    let mut fetched = Vec::new();
    let mut reference = Vec::new();
    for idx in 0..4 {
        let req = step.fetch.take().unwrap_or_else(|| panic!("no request at {idx}"));
        let name = req.url.strip_prefix("https://v1.invalid/").unwrap();
        assert!(!fetched.contains(&name.to_owned()));
        fetched.push(name.to_owned());
        let data = match name {
            "master.m3u8" => list.as_bytes(),
            "init.mp4" => map,
            _ => {
                let n: usize = name.strip_suffix(".m4s").unwrap().parse().unwrap();
                let fragment = &bytes[parts[n]..parts[n+1]];
                let tracks = crate::fmp4::paired_unit(fragment, 0, &pair, &|| false).unwrap();
                reference.extend_from_slice(&tracks.audio.unwrap().payload);
                fragment
            }
        };
        step = caption_fetch(&mut f, &req, data);
        if idx == 2 {
            assert_eq!(step.initializations.len(), 2);
            f.scope.bind_media_renderer(renderer_binding(&f), clock_now_ns()).unwrap();
            step = f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
        }
    }
    let before = f.scope.media_snapshot().unwrap().queued;
    let mut cursor = 0;
    let mut preview = Vec::new();
    loop {
        let packets = f.scope.preview_media_audio(renderer_binding(&f), 1, cursor, time(0,1), clock_now_ns()).unwrap();
        if packets.is_empty() { break; }
        for packet in packets {
            assert!(packet.token > cursor);
            cursor = packet.token;
            preview.extend_from_slice(&packet.payload);
        }
    }
    assert_eq!(preview.len(), reference.len());
    assert_eq!(preview, reference);
    assert_eq!(before, f.scope.media_snapshot().unwrap().queued);
    f.finish();
    idle();
}

#[test]
fn split_audio_is_readable_before_video_fetch_returns() { split_caption_order(SplitCase::Hls); }

#[test]
fn dash_audio_is_readable_before_video_fetch_returns() { split_caption_order(SplitCase::Dash); }

#[test]
fn audit_ll_follow() { split_caption_order(SplitCase::Parts); }

#[test]
fn encrypted_follow() { split_caption_order(SplitCase::Encrypted); }

#[test]
fn dash_period_follow() { split_caption_order(SplitCase::Periods); }

#[test]
fn mixed_packed_follow() { split_caption_order(SplitCase::Packed); }

#[derive(Clone,Copy)]
enum SplitCase { Hls, Dash, Parts, Encrypted, Periods, Packed }

fn split_caption_order(case: SplitCase) {
    let dash = matches!(case, SplitCase::Dash | SplitCase::Periods);
    let parts_only = matches!(case, SplitCase::Parts);
    let encrypted = matches!(case, SplitCase::Encrypted);
    let multi = matches!(case, SplitCase::Periods);
    let packed = matches!(case, SplitCase::Packed);
    use v1_scope::*;
    let mut assets = std::collections::BTreeMap::new();
    assets.insert("master.m3u8".to_owned(), MASTER.to_vec());
    for (name, input, encoding) in [
        ("video", "testsrc2=size=160x96:rate=25", vec!["-c:v","libx264","-g","25","-bf","0"]),
        ("audio", "sine=sample_rate=48000", vec!["-c:a","aac"]),
    ] {
        if packed && name == "audio" {
            let mut list = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n");
            let out = std::process::Command::new("ffmpeg").args(["-v","error","-f","lavfi","-i",input,
                "-t","4","-c:a","aac","-f","adts","pipe:1"]).output().unwrap();
            assert!(out.status.success());
            let mut frames = out.stdout.as_slice();
            for n in 0..3 {
                let mut bytes = b"ID3\x04\0\0\0\0\0\x3fPRIV\0\0\0\x35\0\0com.apple.streaming.transportStreamTimestamp\0".to_vec();
                bytes.extend_from_slice(&(n * 47u64 * 1920).to_be_bytes());
                for _ in 0..47 {
                    let size = (usize::from(frames[3] & 3) << 11) | (usize::from(frames[4]) << 3) | usize::from(frames[5] >> 5);
                    bytes.extend_from_slice(&frames[..size]);
                    frames = &frames[size..];
                }
                list.push_str(&format!("#EXTINF:1.002667,\naudio{n}.aac\n"));
                assets.insert(format!("audio{n}.aac"), bytes);
            }
            list.push_str("#EXT-X-ENDLIST\n");
            assets.insert("audio.m3u8".into(),list.into_bytes());
            continue;
        }
        let output = std::process::Command::new("ffmpeg").args(["-v","error","-f","lavfi","-i",input,"-t","4"])
            .args(encoding).args(["-movflags","+empty_moov+default_base_moof","-frag_duration","1000000",
                "-f","mp4","pipe:1"]).output().unwrap();
        assert!(output.status.success());
        let bytes = output.stdout;
        let mut at = 0;
        let mut parts = Vec::new();
        while at < bytes.len() {
            let len = u32::from_be_bytes(bytes[at..at+4].try_into().unwrap()) as usize;
            assert!(len >= 8);
            if &bytes[at+4..at+8] == b"moof" { parts.push(at); }
            at += len;
        }
        let mut list = format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-MAP:URI=\"{name}.mp4\"\n");
        assets.insert(format!("{name}.mp4"), bytes[..parts[0]].to_vec());
        if parts_only {
            list.push_str("#EXT-X-PART-INF:PART-TARGET=1.01\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=3.03\n");
        }
        let key = [71u8; 16];
        if encrypted {
            list.push_str("#EXT-X-KEY:METHOD=AES-128,URI=\"secret.key\"\n");
            assets.insert("secret.key".to_owned(),key.to_vec());
        }
        for n in 0..3 {
            let duration = if name == "audio" { "1.002667" } else { "1.0" };
            if parts_only {
                list.push_str(&format!("#EXT-X-PART:DURATION={duration},URI=\"{name}{n}.m4s\",INDEPENDENT=YES\n"));
                if n == 1 {
                    list.push_str(if name == "audio" { "#EXTINF:2.005334,\ncomplete.m4s\n" } else { "#EXTINF:2,\ncomplete.m4s\n" });
                }
            } else {
                list.push_str(&format!("#EXTINF:{duration},\n{name}{n}.m4s\n"));
            }
            let content = &bytes[parts[n]..parts[n+1]];
            let payload = if encrypted { crate::aes128::encrypt_cbc_pkcs7(content,&key,&crate::aes128::iv_from_sequence(n as i64)) }
                else { content.to_vec() };
            assets.insert(format!("{name}{n}.m4s"),payload);
        }
        if !parts_only { list.push_str("#EXT-X-ENDLIST\n"); }
        assets.insert(format!("{name}.m3u8"),list.into_bytes());
    }
    if dash {
        let mpd = r#"<MPD type="static" mediaPresentationDuration="PT3S"><Period>
            <AdaptationSet contentType="video" mimeType="video/mp4">
            <SegmentTemplate timescale="12800" initialization="video.mp4" media="video$Number$.m4s" startNumber="1">
            <SegmentTimeline><S t="0" d="12800" r="2"/></SegmentTimeline></SegmentTemplate>
            <Representation id="v" codecs="avc1.64001f"/></AdaptationSet>
            <AdaptationSet contentType="audio" mimeType="audio/mp4">
            <SegmentTemplate timescale="48000" initialization="audio.mp4" media="audio$Number$.m4s" startNumber="1">
            <SegmentTimeline><S t="0" d="48128" r="2"/></SegmentTimeline></SegmentTemplate>
            <Representation id="a" codecs="mp4a.40.2"/></AdaptationSet></Period></MPD>"#;
        let mut xml = mpd.to_string();
        if multi {
            let period = mpd.split_once("<Period>").unwrap().1.split_once("</Period>").unwrap().0;
            let first = period.replace("r=\"2\"","r=\"0\"");
            let next = period.replace("r=\"2\"","r=\"1\"").replace("startNumber=\"1\"","startNumber=\"2\"")
                .replace("t=\"0\" d=\"48128\"","t=\"128\" d=\"48128\"");
            xml = format!(r#"<MPD type="static" mediaPresentationDuration="PT3S"><Period duration="PT1S">{first}</Period><Period start="PT1S" duration="PT2S">{next}</Period></MPD>"#);
        }
        assets.insert("master.m3u8".to_owned(), xml.into_bytes());
        for name in ["video","audio"] {
            for n in [2,1,0] {
                let segment = assets.remove(&format!("{name}{n}.m4s")).unwrap();
                assets.insert(format!("{name}{}.m4s",n+1),segment);
            }
        }
    }
    let mut f = Fixture::media_session(994, limits());
    f.scope.request_media_live_preroll(clock_now_ns()).unwrap();
    let mut step = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap();
    let mut cursor = 0;
    let mut total = 0;
    let mut end = None;
    for idx in (if dash { 2 } else if packed { 1 } else { 0 })..11 {
        let req = step.fetch.take().unwrap_or_else(|| panic!("missing fetch {idx}"));
        let mut req = req;
        if req.kind == FetchKind::Key {
            step = caption_fetch(&mut f,&req,&assets["secret.key"]);
            req = step.fetch.take().unwrap();
        }
        let name = req.url.strip_prefix("https://v1.invalid/").unwrap();
        if idx == 7 { assert_eq!(name, if dash { "audio2.m4s" } else if packed { "audio1.aac" } else { "audio1.m4s" }); }
        if idx == 7 && !encrypted && !packed {
            let plan = crate::media::split_startup_plan(f.scope.resource_scope_handle(), req.id).unwrap();
            let expected = if dash { "video2.m4s" } else { "video1.m4s" };
            assert!(plan.contains(expected), "{plan}");
        }
        if idx == 8 { assert_eq!(name, if dash { "audio3.m4s" } else if packed { "audio2.aac" } else { "audio2.m4s" }); }
        if idx == 9 { assert_eq!(name, if dash { "video2.m4s" } else { "video1.m4s" }); }
        if idx == 10 { assert_eq!(name, if dash { "video3.m4s" } else { "video2.m4s" }); }
        let data = &assets[name];
        step = caption_fetch(&mut f, &req, data);
        if idx == 6 {
            f.scope.bind_media_renderer(renderer_binding(&f), clock_now_ns()).unwrap();
            step = f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
        }
        assert!(step.rejected.is_none());
        if idx >= 6 {
            if !parts_only { assert_eq!(crate::media::media_duration_ms(f.scope.resource_scope_handle()).unwrap(), 3000); }
            let before = total;
            loop {
                let packets = f.scope.preview_media_audio(renderer_binding(&f), 1, cursor, time(0,1), clock_now_ns()).unwrap();
                if packets.is_empty() { break; }
                for packet in packets {
                    assert!(packet.token > cursor);
                    if let Some(last) = end { assert_eq!(compare_time(last, packet.pts).unwrap(), 0); }
                    end = Some(map_programme(packet.pts, packet.duration).unwrap());
                    cursor = packet.token;
                    total += 1;
                }
            }
            if idx >= 9 { assert_eq!(before, total); }
            else { assert!(total > before + 40, "missing preview at {idx} total={total} reject={:?}", step.rejected); }
        }
    }
    if !parts_only { assert!(step.fetch.is_none()); }
    // Neither decoder has accepted a sample. Both playback queues remain
    // intact and can progress even with the opposite lane at zero capacity.
    f.scope.media_ingress_supply(f.key.clone(), 1, 0, 1, clock_now_ns()).unwrap();
    let a = accept_returned(&mut f, MediaKind::Audio);
    f.scope.media_ingress_supply(f.key.clone(), 2, 1, 0, clock_now_ns()).unwrap();
    let v = accept_returned(&mut f, MediaKind::Video);
    assert_eq!(compare_time(a.programme_pts, v.programme_pts).unwrap(), 0);
    f.finish();
    idle();
}

fn caption_fetch(f: &mut v1_scope::Fixture, req: &FetchRequest, data: &[u8]) -> MediaAdvance {
    let buf = f.scope.open_media_body(MediaBodyResponse {
        request_id: req.id, key: req.key.clone(), final_url: req.url.clone(),
        status: 200, content_length: Some(data.len() as u64), content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buf);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buf, data.as_ptr(), data.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(unsafe { tve_rust_buffer_seal(1, buf, data.len() as u64, clock_now_ns()) }, 0);
    f.scope.complete_media_fetch(buf, f.completion(req, data.len()), clock_now_ns())
        .unwrap_or_else(|e| panic!("fetch {}: {e:?}", req.url))
}

#[test]
fn direct_ts_and_flv_preview_without_renderer_output() {
    use v1_scope::*;
    for format in ["mpegts", "flv"] {
        let output = std::process::Command::new("ffmpeg").args([
            "-v","error","-f","lavfi","-i","testsrc2=size=160x96:rate=25",
            "-f","lavfi","-i","sine=sample_rate=48000","-t","2","-c:v","libx264","-g","25",
            "-bf","0","-c:a","aac","-f",format,"pipe:1"]).output().unwrap();
        assert!(output.status.success());
        let mut f = Fixture::media_session(995, limits());
        let req = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap().fetch.unwrap();
        let step = caption_fetch(&mut f, &req, &output.stdout);
        assert_eq!(step.initializations.len(), 2);
        f.scope.bind_media_renderer(renderer_binding(&f), clock_now_ns()).unwrap();
        f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
        let queued = f.scope.media_snapshot().unwrap().queued;
        let first = f.scope.preview_media_audio(renderer_binding(&f), 1, 0, time(0,1), clock_now_ns()).unwrap();
        assert_eq!(first.len(), 32);
        assert_eq!(f.scope.media_snapshot().unwrap().queued, queued);
        f.finish();
        idle();
    }
}

#[test]
fn hls_ts_lookahead_before_video_output() {
    use v1_scope::*;
    let output = std::process::Command::new("ffmpeg").args([
        "-v","error","-f","lavfi","-i","testsrc2=size=160x96:rate=25",
        "-f","lavfi","-i","sine=sample_rate=48000","-t","1","-c:v","libx264","-g","25",
        "-bf","0","-c:a","aac","-f","mpegts","pipe:1"]).output().unwrap();
    assert!(output.status.success());
    let list = b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1,\n0.ts\n#EXTINF:1,\n1.ts\n#EXT-X-ENDLIST\n";
    let mut f = Fixture::media_session(996, limits());
    let req = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap().fetch.unwrap();
    let first = caption_fetch(&mut f, &req, list).fetch.unwrap();
    let step = caption_fetch(&mut f, &first, &output.stdout);
    assert_eq!(step.initializations.len(), 2);
    f.scope.bind_media_renderer(renderer_binding(&f), clock_now_ns()).unwrap();
    f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
    let mut cursor = 0;
    let mut read = || {
        let mut count = 0;
        loop {
            let batch = f.scope.preview_media_audio(renderer_binding(&f), 1, cursor, time(0,1), clock_now_ns()).unwrap();
            if batch.is_empty() { break; }
            cursor = batch.last().unwrap().token;
            count += batch.len();
        }
        count
    };
    let count = read();
    assert!(count > 40);
    let next = f.scope.advance_media(MediaControlEvent::Wake, clock_now_ns()).unwrap().fetch.unwrap();
    assert!(next.url.ends_with("/1.ts"));
    caption_fetch(&mut f, &next, &output.stdout);
    let audio = f.scope.preview_media_audio(renderer_binding(&f), 1, cursor, time(0,1), clock_now_ns()).unwrap();
    assert_eq!(audio.len(), 32);
    f.finish();
    idle();
}

#[test]
fn split_ts_audio_before_video_output() {
    use v1_scope::*;
    let mut assets = std::collections::BTreeMap::new();
    assets.insert("master.m3u8".to_owned(), MASTER.to_vec());
    for (name, input, encoding) in [
        ("video", "testsrc2=size=160x96:rate=25", vec!["-c:v","libx264","-g","25","-bf","0"]),
        ("audio", "sine=sample_rate=48000", vec!["-c:a","aac"]),
    ] {
        let mut list = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n");
        for n in 0..2 {
            let output = std::process::Command::new("ffmpeg").args(["-v","error","-f","lavfi","-i",input,"-t","1"])
                .args(&encoding).args(["-output_ts_offset",&n.to_string(),"-f","mpegts","pipe:1"]).output().unwrap();
            assert!(output.status.success());
            list.push_str(&format!("#EXTINF:1.0,\n{name}{n}.ts\n"));
            assets.insert(format!("{name}{n}.ts"), output.stdout);
        }
        list.push_str("#EXT-X-ENDLIST\n");
        assets.insert(format!("{name}.m3u8"),list.into_bytes());
    }
    let mut f = Fixture::media_session(997, limits());
    f.scope.request_media_live_preroll(clock_now_ns()).unwrap();
    let mut step = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap();
    let mut cursor = 0;
    for idx in 0..7 {
        let req = step.fetch.take().unwrap_or_else(|| panic!("missing fetch {idx}"));
        let name = req.url.strip_prefix("https://v1.invalid/").unwrap();
        if idx == 5 { assert_eq!(name, "audio1.ts"); }
        if idx == 6 { assert_eq!(name, "video1.ts"); }
        step = caption_fetch(&mut f, &req, &assets[name]);
        assert!(step.rejected.is_none(), "rejected {name} {:?}",step.rejected);
        if idx == 4 {
            f.scope.bind_media_renderer(renderer_binding(&f), clock_now_ns()).unwrap();
            step = f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
        }
        if idx >= 4 {
            let mut total = 0;
            loop {
                let packets = f.scope.preview_media_audio(renderer_binding(&f), 1, cursor, time(0,1), clock_now_ns()).unwrap();
                if packets.is_empty() { break; }
                cursor = packets.last().unwrap().token;
                total += packets.len();
            }
            if idx == 6 { assert_eq!(total,0); } else { assert!(total > 40); }
        }
    }
    f.finish();
    idle();
}

// Preserve the encoder's access units and timestamps, changing only the
// single-track FLV envelope for codecs FFmpeg emits with legacy IDs.
fn enhanced_flv(input: &[u8]) -> Vec<u8> {
    let mut out = input[..13].to_vec();
    let mut at = 13;
    while at + 15 <= input.len() {
        let h = &input[at..at+11];
        let n = u32::from_be_bytes([0,h[1],h[2],h[3]]) as usize;
        let data = &input[at+11..at+11+n];
        let mut body = Vec::new();
        match h[0] {
            9 if data[0] & 15 == 7 => {
                body.push(128 | (data[0] & 0x70) | data[1]);
                body.extend_from_slice(b"avc1");
                body.extend_from_slice(&data[if data[1] == 1 { 2 } else { 5 }..]);
            }
            8 if data[0] >> 4 == 10 => {
                body.push(0x90 | data[1]);
                body.extend_from_slice(b"mp4a");
                body.extend_from_slice(&data[2..]);
            }
            8 if data[0] >> 4 == 2 => {
                body.push(0x91);
                body.extend_from_slice(b".mp3");
                body.extend_from_slice(&data[1..]);
            }
            _ => body.extend_from_slice(data),
        }
        out.push(h[0]);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        out.extend_from_slice(&h[4..]);
        out.extend_from_slice(&body);
        out.extend_from_slice(&(11 + body.len() as u32).to_be_bytes());
        at += n + 15;
    }
    out
}

fn preview_live_variant(data: &[u8], codec: MediaCodec) {
    use v1_scope::*;
    let mut f = Fixture::media_session(996, limits());
    let req = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap().fetch.unwrap();
    let step = caption_fetch(&mut f, &req, data);
    assert_eq!(step.initializations.len(), 2, "{codec:?} {:?}", step.rejected);
    let audio = step.initializations.iter().find(|i| i.kind == MediaKind::Audio).unwrap();
    assert_eq!(audio.codec, codec);
    f.scope.bind_media_renderer(renderer_binding(&f), clock_now_ns()).unwrap();
    f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
    let queued = f.scope.media_snapshot().unwrap().queued;
    let packets = f.scope.preview_media_audio(renderer_binding(&f), 1, 0, time(0,1), clock_now_ns()).unwrap();
    assert_eq!(packets.len(), 32, "{codec:?}");
    assert!(packets.iter().all(|p| p.configuration_digest == audio.configuration_digest && !p.payload.is_empty()));
    assert!(packets.windows(2).all(|w| w[0].token < w[1].token && compare_time(w[0].pts,w[1].pts).unwrap() < 0));
    assert_eq!(f.scope.media_snapshot().unwrap().queued, queued);
    f.finish();
    idle();
}

#[test]
fn enhanced_live_flv_split_tags_restore_headers_and_preview() {
    for (encoder, codec) in [("aac",MediaCodec::Aac), ("libmp3lame",MediaCodec::Mp3),
        ("libopus",MediaCodec::Opus), ("ac3",MediaCodec::Ac3), ("eac3",MediaCodec::Eac3)] {
        let output = std::process::Command::new("ffmpeg").args([
            "-v","error","-f","lavfi","-i","testsrc2=size=160x96:rate=25",
            "-f","lavfi","-i","sine=sample_rate=48000","-t","2","-c:v","libx264","-g","25",
            "-bf","0","-c:a",encoder,"-f","flv","pipe:1"]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let data = enhanced_flv(&output.stdout);
        let whole = crate::flv::demux_flv(&output.stdout, &|| false).unwrap();
        let cut = data.len()/2 + 3;
        let (first, tail) = crate::flv::stream_window(&data[..cut], None, &|| false).unwrap();
        let (last, _) = crate::flv::stream_window(&data[cut..], Some(&tail), &|| false).unwrap();
        for (all, a, b) in [(whole.audio, first.audio, last.audio), (whole.video, first.video, last.video)] {
            let (all,a,b) = (all.unwrap(),a.unwrap(),b.unwrap());
            assert_eq!(a.init.configuration_digest, b.init.configuration_digest);
            assert_eq!(all.payload.as_ref(), [a.payload.as_ref(),b.payload.as_ref()].concat());
            assert!(all.samples.iter().map(|s| (s.dts,s.pts,s.length))
                .eq(a.samples.iter().chain(&b.samples).map(|s| (s.dts,s.pts,s.length))));
        }
        preview_live_variant(&data, codec);
    }
}

#[test]
fn transport_packet_layouts_share_audio_preview() {
    let output = std::process::Command::new("ffmpeg").args([
        "-v","error","-f","lavfi","-i","testsrc2=size=160x96:rate=25",
        "-f","lavfi","-i","sine=sample_rate=48000","-t","2","-c:v","libx264","-g","25",
        "-bf","0","-c:a","aac","-f","mpegts","pipe:1"]).output().unwrap();
    assert!(output.status.success());
    for (prefix, suffix) in [(0,0),(4,0),(0,16),(0,20),(4,16)] {
        let mut wire = Vec::new();
        for pkt in output.stdout.chunks_exact(188) {
            wire.resize(wire.len()+prefix, 0);
            wire.extend_from_slice(pkt);
            wire.resize(wire.len()+suffix, 0);
        }
        preview_live_variant(&wire, MediaCodec::Aac);
    }
}

#[test]
fn enhanced_live_av1_vp9_preserve_frame_headers_and_geometry() {
    for (encoder, codec, options) in [
        ("libsvtav1", MediaCodec::Av1, vec!["-preset","12","-svtav1-params","lp=2"]),
        ("libvpx-vp9", MediaCodec::Vp9, vec!["-deadline","realtime","-threads","2"]),
    ] {
        let output = std::process::Command::new("ffmpeg").args([
            "-v","error","-f","lavfi","-i","testsrc2=size=160x96:rate=25",
            "-f","lavfi","-i","sine=sample_rate=48000","-t","2","-c:v",encoder,"-g","100",
        ]).args(options).args(["-c:a","aac","-f","flv","pipe:1"]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let wire = &output.stdout;
        let cut = wire.len()/2;
        let (first,tail) = crate::flv::stream_window(&wire[..cut],None,&|| false).unwrap();
        let (last,_) = crate::flv::stream_window(&wire[cut..],Some(&tail),&|| false).unwrap();
        let (a,b) = (first.video.unwrap(), last.video.unwrap());
        for v in [&a,&b] {
            assert_eq!(v.init.codec,codec);
            assert_eq!((v.init.width,v.init.height,v.init.nal_length_bytes),(160,96,0));
        }
        assert!(!b.samples.iter().any(|s| s.independent));
        let mut at = 13;
        let mut expected = Vec::new();
        while at + 15 <= wire.len() {
            let h = &wire[at..];
            let n = u32::from_be_bytes([0,h[1],h[2],h[3]]) as usize;
            if h[0] == 9 && h[11] & 15 == 1 { expected.extend_from_slice(&h[16..11+n]); }
            at += n + 15;
        }
        assert!(!expected.is_empty());
        assert!(a.payload.iter().chain(b.payload.iter()).eq(expected.iter()));
        preview_live_variant(wire, MediaCodec::Aac);
    }
}

fn live_flv_fixture() -> Vec<u8> {
    let result = std::process::Command::new("ffmpeg").args([
        "-v","error","-f","lavfi","-i","testsrc2=size=160x96:rate=25",
        "-f","lavfi","-i","sine=sample_rate=48000","-t","2","-c:v","libx264","-g","25",
        "-bf","0","-c:a","aac","-f","flv","pipe:1"]).output().unwrap();
    assert!(result.status.success());
    result.stdout
}

#[test]
fn flv_independent_windows_and_timestamp_wrap() {
    let mut wire = live_flv_fixture();
    let mut at = 13;
    let mut middle = None;
    let mut audio = Vec::new();
    let mut video = Vec::new();
    while at + 15 <= wire.len() {
        let h = &mut wire[at..];
        let n = u32::from_be_bytes([0,h[1],h[2],h[3]]) as usize;
        let time = u32::from_be_bytes([h[7],h[4],h[5],h[6]]);
        let stamp = time.wrapping_sub(1000).to_be_bytes();
        h[7] = stamp[0];
        h[4..7].copy_from_slice(&stamp[1..]);
        if time >= 1000 {
            middle.get_or_insert(at);
            if h[0] == 8 { audio.extend_from_slice(&h[..n+15]); }
            if h[0] == 9 { video.extend_from_slice(&h[..n+15]); }
        }
        at += n + 15;
    }
    let (first, tail) = crate::flv::stream_window(&wire[..middle.unwrap()], None, &|| false).unwrap();
    let (sound, tail) = crate::flv::stream_window(&audio, Some(&tail), &|| false).unwrap();
    assert!(sound.video.is_none());
    let (picture, _) = crate::flv::stream_window(&video, Some(&tail), &|| false).unwrap();
    assert!(picture.audio.is_none());
    for (prev, next) in [(first.audio, sound.audio), (first.video, picture.video)] {
        let prev = prev.unwrap();
        let next = next.unwrap();
        let gap = next.samples[0].dts - prev.samples.last().unwrap().dts;
        assert!((1..=41).contains(&gap), "unexpected gap: {gap}");
        assert_eq!(prev.init.configuration_digest, next.init.configuration_digest);
    }
}

#[test]
fn mux_budget_refusal_does_not_publish_either_track_or_lease() {
    use v1_scope::*;
    let data = live_flv_fixture();
    let mut f = Fixture::media_session(997, limits());
    let req = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap().fetch.unwrap();
    let _step = caption_fetch(&mut f, &req, &data);
    let tracks = crate::flv::demux_flv(&data, &|| false).unwrap();
    let (before, after, result) = {
        let mut g = ledger::lock(false).unwrap();
        let i = g.scopes.iter().position(|e| e.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
        let id = g.scope(i).id;
        let snapshot = |g: &ledger::Ledger| {
            let m = state(g,i).unwrap();
            (g.scope(i).leases, m.units.len(), m.tokens.len(), m.next_id, g.bytes)
        };
        let before = snapshot(&g);
        let m = state_mut(&mut g,i).unwrap();
        let saved = m.queued_bytes;
        m.queued_bytes = m.queue_limit() - tracks.video.as_ref().unwrap().payload.len() as u64;
        let result = publish_muxed_demuxed(&mut g,i,id,tracks,1,None);
        state_mut(&mut g,i).unwrap().queued_bytes = saved;
        (before, snapshot(&g), result)
    };
    assert!(matches!(result, Err(CoreError::Budget)));
    assert_eq!(before, after);
    f.finish();
    idle();
}

#[test]
fn direct_live_flv_audio_advances_before_next_video_window() {
    use v1_scope::*;
    let data = live_flv_fixture();
    let mut opening = data[..13].to_vec();
    let mut speech = Vec::new();
    let mut video = Vec::new();
    let mut at = 13;
    while at + 15 <= data.len() {
        let h = &data[at..];
        let n = u32::from_be_bytes([0,h[1],h[2],h[3]]) as usize;
        let t = u32::from_be_bytes([h[7],h[4],h[5],h[6]]);
        let window = if t < 700 { &mut opening } else if h[0] == 8 { &mut speech } else { &mut video };
        window.extend_from_slice(&h[..n+15]);
        at += n+15;
    }
    fn send(f: &mut Fixture, req: FetchRequest, mut bytes: Vec<u8>, size: usize) -> MediaAdvance {
        // Fill the exact live HTTP window with an ignored script tag.
        let n = size.checked_sub(bytes.len()+15).unwrap();
        bytes.push(18);
        bytes.extend_from_slice(&(n as u32).to_be_bytes()[1..]);
        bytes.resize(size-4,0);
        bytes.extend_from_slice(&(n as u32+11).to_be_bytes());
        let buf = f.scope.open_media_body(MediaBodyResponse {
            request_id: req.id, key: req.key.clone(), final_url: req.url.clone(),
            status: 200, content_length: None, content_range: None,
        }, clock_now_ns()).unwrap();
        f.buffers.push(buf);
        assert_eq!(unsafe { tve_rust_buffer_append(1,buf,bytes.as_ptr(),size as u64,clock_now_ns()) },0);
        assert_eq!(unsafe { tve_rust_buffer_seal(1,buf,size as u64,clock_now_ns()) },0);
        let mut completion = f.completion(&req,size);
        completion.content_length = None;
        f.scope.complete_media_fetch(buf,completion,clock_now_ns()).unwrap()
    }
    let mut f = Fixture::media_session(998,limits());
    let req = f.scope.begin_media_source(MASTER_URL.into(),clock_now_ns()).unwrap().fetch.unwrap();
    let step = send(&mut f,req,opening,188*512);
    assert_eq!(step.initializations.len(),2);
    f.scope.bind_media_renderer(renderer_binding(&f),clock_now_ns()).unwrap();
    let mut step = f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded:true },clock_now_ns()).unwrap();
    let mut cursor = 0;
    for (idx, window) in [speech,video].into_iter().enumerate() {
        while let Some(last) = f.scope.preview_media_audio(renderer_binding(&f),1,cursor,time(0,1),clock_now_ns()).unwrap().last() {
            assert!(last.token > cursor);
            cursor = last.token;
        }
        if step.fetch.is_none() { step = f.scope.advance_media(MediaControlEvent::Wake,clock_now_ns()).unwrap(); }
        let req = step.fetch.take().unwrap();
        let size = req.maximum_bytes as usize;
        step = send(&mut f,req,window,size);
        let next = f.scope.preview_media_audio(renderer_binding(&f),1,cursor,time(0,1),clock_now_ns()).unwrap();
        assert_eq!(next.is_empty(),idx == 1);
    }
    f.finish();
    idle();
}

#[test]
fn flv_changed_header_starts_a_new_window() {
    let data = live_flv_fixture();
    let mut input = data.clone();
    let mut at = 13;
    while at + 15 <= data.len() {
        let h = &data[at..];
        let n = u32::from_be_bytes([0,h[1],h[2],h[3]]) as usize;
        if h[0] == 8 && n > 2 {
            let mut tag = h[..n+15].to_vec();
            if tag[12] == 0 { tag[13] = 0x12; tag[14] = 0x08; }
            input.extend_from_slice(&tag);
            if tag[12] == 1 { break; }
        }
        at += n+15;
    }
    let (opening, tail) = crate::flv::stream_window(&input,None,&|| false).unwrap();
    assert_eq!(opening.audio.unwrap().init.sample_rate,48000);
    let (next,_) = crate::flv::stream_window(&[],Some(&tail),&|| false).unwrap();
    let audio = next.audio.unwrap();
    assert_eq!(audio.init.sample_rate,44100);
    assert_eq!(audio.samples.len(),1);
}
