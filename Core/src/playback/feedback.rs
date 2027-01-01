// Feedback is derived from accepted attempts, never from UI state or the order
// in which native callbacks happen to arrive. No URL or exception text leaves
// this boundary. Resource identifiers are shared by both clients.
use super::{Command, Engine, Event, State};
use serde::Serialize;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(super) enum Fault {
    Auth,
    Denied,
    Missing,
    Gone,
    Limited,
    Server,
    Request,
    Offline,
    Route,
    Url,
    Headers,
    Dns,
    Connect,
    Tls,
    NetworkTimeout,
    Transfer,
    Unsupported,
    Decode,
    Data,
    Player,
    Output,
    Startup,
    Stall,
    Reconnect,
    Ended,
    Release,
    Captions,
    CaptionStartup,
    SpeechRecognition,
    StreamProgress,
    CaptionProgress,
    Unknown,
    Mixed,
}

impl Fault {
    fn key(self) -> &'static str {
        use Fault::*;
        match self {
            Auth => "playback_fail_auth",
            Denied => "playback_fail_denied",
            Missing => "playback_fail_missing",
            Gone => "playback_fail_gone",
            Limited => "playback_fail_limited",
            Server => "playback_fail_server",
            Request => "playback_fail_request",
            Route => "playback_fail_route",
            Url => "playback_fail_url",
            Headers => "playback_fail_headers",
            Offline => "playback_fail_offline",
            Dns => "playback_fail_dns",
            Connect => "playback_fail_connect",
            Tls => "playback_fail_tls",
            NetworkTimeout => "playback_fail_network_timeout",
            Transfer => "playback_fail_transfer",
            Unsupported => "playback_fail_unsupported",
            Decode => "playback_fail_decode",
            Data => "playback_fail_data",
            Player => "playback_fail_player",
            Output => "playback_fail_output",
            Startup => "playback_fail_startup",
            Stall => "playback_fail_stall",
            Reconnect => "playback_fail_reconnect",
            Ended => "playback_fail_ended",
            Release => "playback_fail_release",
            Captions => "playback_fail_captions",
            CaptionStartup => "translation_failed",
            SpeechRecognition => "speech_failed",
            StreamProgress => "playback_fail_stream_progress",
            CaptionProgress => "playback_fail_caption_progress",
            Unknown => "playback_fail_unknown",
            Mixed => "playback_fail_mixed",
        }
    }

    // A transport outage does not invalidate a previously working route.
    pub(super) fn transient(self) -> bool {
        use Fault::*;
        matches!(
            self,
            Offline | Route | Dns | Connect | Tls | NetworkTimeout | Transfer | Server | Limited
        )
    }

    pub(super) fn skip_decoder_retry(self) -> bool {
        use Fault::*;
        matches!(
            self,
            Auth | Denied
                | Missing
                | Gone
                | Limited
                | Server
                | Request
                | Offline
                | Route
                | Url
                | Dns
                | Connect
                | Tls
                | NetworkTimeout
                | Transfer
        )
    }

    fn classify(code: &str, engine: Engine, timeout: Self) -> Self {
        use Fault::*;
        if code.len() > 80 || !code.is_ascii() {
            return Unknown;
        }
        let token = code.trim().to_ascii_lowercase();
        let code = token
            .strip_prefix("caption-start-media|")
            .unwrap_or(token.as_str());
        if let Some(status) = code
            .strip_prefix("http-")
            .or_else(|| code.strip_prefix("rtsp-"))
        {
            return match status {
                "401" => Auth,
                "403" | "451" => Denied,
                "404" => Missing,
                "410" => Gone,
                "408" => NetworkTimeout,
                "429" => Limited,
                value if value.len() == 3 && value.bytes().all(|b| b.is_ascii_digit()) => {
                    match value.as_bytes()[0] {
                        b'4' => Request,
                        b'5' => Server,
                        _ => Unknown,
                    }
                }
                _ => Unknown,
            };
        }
        match code {
            "authorization-required" => Auth,
            "access-denied" | "rtmp-rejected" => Denied,
            "rtmp-not-found" => Missing,
            "network-offline" => Offline,
            "network-no-route" | "network-route" => Route,
            "invalid_url" | "invalid-url" => Url,
            "unsupported_request_headers" | "unsupported-request-headers" => Headers,
            "network-dns" => Dns,
            "network-connect" => Connect,
            "network-ssl" | "network-tls" | "network-tls-handshake" => Tls,
            "network-timeout" | "udp-timeout" | "rtsp-stalled" | "rtmp-stalled" => NetworkTimeout,
            "network-protocol"
            | "network-eof"
            | "network-socket"
            | "network-io"
            | "network-interrupted-io" => Transfer,
            "expired" | "native-8" | "timeout" | "display-timeout" => timeout,
            "malformed" | "invalid-data" | "invalididentity" => Data,
            "format-unsupported" | "codec-unsupported" => Unsupported,
            "unsupported" if engine == Engine::System => Unsupported,
            "decode-failed" | "decoder-failed" => Decode,
            "surface-lost" | "unmatched-video-pts" | "videopts" => Output,
            "server-died" | "player-error" | "invalidstate" | "native-16" => Player,
            "stream-ended" => Ended,
            "release-failed" => Release,
            "caption-cache-limit" => Captions,
            // TVE's Extent/Unsupported also cover transport and ABI errors.
            // Android MEDIA_ERROR_IO alone does not establish a network failure.
            _ => Unknown,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    failure: &'static str,
    line_count: usize,
    engine_count: u32,
    last_engine: Option<Engine>,
}

#[derive(Default)]
pub(super) struct Feedback {
    // Use the same identity as the retry policy, including when two URLs
    // belong to one subscription or a second player opens the same URL.
    lines: Vec<u64>,
    engines: u8,
    last: Option<(u64, Engine)>,
    failure: Option<Fault>,
    reconnected: bool,
}

impl Feedback {
    pub(super) fn start(&mut self, line: u64, engine: Engine) -> Option<&'static str> {
        let previous = self.last.replace((line, engine));
        if !self.lines.contains(&line) {
            self.lines.push(line);
        }
        self.engines |= if engine == Engine::TvEngine { 1 } else { 2 };
        self.reconnected = false;
        let (last_line, last_engine) = previous?;
        if line != last_line {
            Some("switch_source")
        } else if engine != last_engine {
            Some("switch_engine")
        } else if self.failure.is_some() {
            self.reconnected = true;
            Some("reconnect")
        } else {
            // Caption delay restart is not a recovery.
            None
        }
    }

    pub(super) fn playing(&mut self) {
        self.failure = None;
    }

    pub(super) fn stable(&mut self) {
        if let Some((line, engine)) = self.last {
            *self = Self::default();
            self.start(line, engine);
        }
    }

    pub(super) fn failed(
        &mut self,
        engine: Engine,
        state: &State,
        event: Event,
        code: Option<&str>,
    ) -> Fault {
        use Fault::*;
        let timeout = if self.reconnected || matches!(state, State::Recovering { .. }) {
            Reconnect
        } else if matches!(state, State::Playing { .. }) {
            Stall
        } else {
            Startup
        };
        let fault = if event == Event::Tick {
            timeout
        } else {
            Fault::classify(code.unwrap_or_default(), engine, timeout)
        };
        // An earlier, unrelated error must not fill an empty detail. A
        // confirmed server response supersedes a decoder's generic failure.
        self.failure = Some(match self.failure {
            Some(previous)
                if previous != fault
                    && !fault.skip_decoder_retry()
                    && !matches!(fault, Release | Captions | Reconnect) =>
            {
                Mixed
            }
            _ => fault,
        });
        fault
    }

    pub(super) fn caption_start_failed(&mut self, code: Option<&str>) {
        let code = code.unwrap_or_default();
        let (phase, native) = code.split_once('|').unwrap_or((code, code));
        let fault = Fault::classify(native, Engine::TvEngine, Fault::Unknown);
        self.failure = Some(if fault != Fault::Unknown && fault != Fault::Ended {
            fault
        } else {
            match phase {
                "caption-start-media" => Fault::StreamProgress,
                "caption-start-unstable" => Fault::CaptionProgress,
                "caption-start-recognition" => Fault::SpeechRecognition,
                _ => Fault::CaptionStartup,
            }
        });
    }

    pub(super) fn end(&self, reason: &'static str) -> Command {
        let fault = match reason {
            "completed" => Some(Fault::Ended),
            "releaseFailed" => Some(Fault::Release),
            "caption-start-unavailable" => Some(self.failure.unwrap_or(Fault::CaptionStartup)),
            "exhausted" => Some(self.failure.unwrap_or(Fault::Unknown)),
            _ => None,
        };
        Command::End {
            reason,
            report: fault.map(|fault| Report {
                failure: fault.key(),
                line_count: self.lines.len(),
                engine_count: self.engines.count_ones(),
                last_engine: self.last.map(|(_, engine)| engine),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_start_failure_preserves_the_layer_with_evidence() {
        let mut feedback = Feedback::default();
        for (code, expected) in [
            ("caption-start-media|network-timeout", Fault::NetworkTimeout),
            ("caption-start-unavailable|http-403", Fault::Denied),
            ("caption-start-recognition|expired", Fault::SpeechRecognition),
            ("caption-start-media|expired", Fault::StreamProgress),
            ("caption-start-unavailable|expired", Fault::CaptionStartup),
        ] {
            feedback.caption_start_failed(Some(code));
            assert_eq!(feedback.failure, Some(expected));
        }
    }

    #[test]
    fn classifiers_require_evidence_and_never_echo_input() {
        use Fault::*;
        for (code, expected) in [
            ("http-401", Auth),
            ("rtsp-403", Denied),
            ("rtmp-rejected", Denied),
            ("http-404", Missing),
            ("http-410", Gone),
            ("rtsp-410", Gone),
            ("http-429", Limited),
            ("http-503", Server),
            ("http-400", Request),
            ("http-4040", Unknown),
            ("http-410?token=abc", Unknown),
            ("network-dns", Dns),
            ("network-connect", Connect),
            ("network-tls-handshake", Tls),
            ("network-no-route", Route),
            ("network-offline", Offline),
            ("network-interrupted-io", Transfer),
            ("network-timeout", NetworkTimeout),
            ("access-denied", Denied),
            ("INVALID_URL", Url),
            ("UNSUPPORTED_REQUEST_HEADERS", Headers),
            ("native-8", Startup),
            ("Expired", Startup),
            ("display-timeout", Startup),
            ("unmatched-video-pts", Output),
            ("server-died", Player),
            ("InvalidState", Player),
            ("decode-failed", Decode),
            ("malformed", Data),
            ("caption-cache-limit", Captions),
            ("release-failed", Release),
            ("stream-ended", Ended),
            ("Extent", Unknown),
            ("Unsupported", Unknown),
            ("io", Unknown),
        ] {
            assert_eq!(
                Fault::classify(code, Engine::TvEngine, Startup),
                expected,
                "{code}"
            );
        }
        assert_eq!(
            Fault::classify("unsupported", Engine::System, Startup),
            Unsupported
        );
        assert_eq!(Fault::classify("Expired", Engine::TvEngine, Stall), Stall);
    }
}
