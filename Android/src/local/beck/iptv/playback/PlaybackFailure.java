package local.beck.iptv;

import org.json.JSONObject;

// Core chooses a stable reason. Keep resource IDs until display so an interface language change applies.
final class PlaybackFailure {
    final int reason;
    final int lineCount;
    final int engineCount;

    PlaybackFailure(JSONObject command) {
        lineCount = command.optInt("line_count");
        engineCount = command.optInt("engine_count");
        reason = "releaseFailed".equals(command.optString("reason")) ? R.string.playback_fail_release
                : reasonResource(command.optString("failure"));
    }

    boolean showCounts() { return lineCount > 1 || engineCount > 1; }

    boolean singleLine() {
        return !showCounts() && (reason == R.string.playback_fail_unknown || reason == R.string.playback_fail_ended);
    }

    private static int reasonResource(String key) {
        return switch (key) {
            case "playback_fail_auth" -> R.string.playback_fail_auth;
            case "playback_fail_denied" -> R.string.playback_fail_denied;
            case "playback_fail_missing" -> R.string.playback_fail_missing;
            case "playback_fail_gone" -> R.string.playback_fail_gone;
            case "playback_fail_limited" -> R.string.playback_fail_limited;
            case "playback_fail_server" -> R.string.playback_fail_server;
            case "playback_fail_request" -> R.string.playback_fail_request;
            case "playback_fail_url" -> R.string.playback_fail_url;
            case "playback_fail_headers" -> R.string.playback_fail_headers;
            case "playback_fail_route" -> R.string.playback_fail_route;
            case "playback_fail_offline" -> R.string.playback_fail_offline;
            case "playback_fail_dns" -> R.string.playback_fail_dns;
            case "playback_fail_connect" -> R.string.playback_fail_connect;
            case "playback_fail_tls" -> R.string.playback_fail_tls;
            case "playback_fail_network_timeout" -> R.string.playback_fail_network_timeout;
            case "playback_fail_transfer" -> R.string.playback_fail_transfer;
            case "playback_fail_unsupported" -> R.string.playback_fail_unsupported;
            case "playback_fail_decode" -> R.string.playback_fail_decode;
            case "playback_fail_data" -> R.string.playback_fail_data;
            case "playback_fail_player" -> R.string.playback_fail_player;
            case "playback_fail_output" -> R.string.playback_fail_output;
            case "playback_fail_startup" -> R.string.playback_fail_startup;
            case "translation_failed" -> R.string.translation_failed;
            case "playback_fail_stream_progress" -> R.string.playback_fail_stream_progress;
            case "playback_fail_caption_progress" -> R.string.playback_fail_caption_progress;
            case "speech_failed" -> R.string.speech_failed;
            case "playback_fail_stall" -> R.string.playback_fail_stall;
            case "playback_fail_reconnect" -> R.string.playback_fail_reconnect;
            case "playback_fail_ended" -> R.string.playback_fail_ended;
            case "playback_fail_release" -> R.string.playback_fail_release;
            case "playback_fail_captions" -> R.string.playback_fail_captions;
            case "playback_fail_mixed" -> R.string.playback_fail_mixed;
            default -> R.string.playback_fail_unknown;
        };
    }
}
