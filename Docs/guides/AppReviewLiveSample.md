# tvOS App Review live sample

The sample contains two original synthetic live channels. The server generates their video test patterns and tones. Their English WebVTT captions and XMLTV programme titles are authored for this sample. The feed contains no broadcaster footage, brand assets, or content from a subscription service. The sample publisher authorizes App Review to import and play these feeds in the tvOS app for evaluation.

| Channel | M3U group | Expected English caption |
| --- | --- | --- |
| Review Studio | Studio | Review Studio — English test captions |
| Review Events | Events | Review Events — English test captions |

## Run and publish

Run from the repository root with Python 3 and FFmpeg built with libx264.

```sh
python3 Tests/Fixtures/AppReview/serve.py
```

The local playlist is `http://127.0.0.1:18771/review.m3u`. It links to the XMLTV feed and both HLS channels using relative URLs. The guide includes the current and upcoming programmes for each channel. The HLS playlists advance every two seconds.

For submission, keep the process running behind a publicly reachable HTTPS reverse proxy under the publisher's control. Proxy the playlist, XMLTV, and channel subpaths together, preserving relative URLs and the origin's cache headers. Keep the endpoint active throughout review. From outside the development network, import the HTTPS URL into the release build and go through the steps below before pasting it into App Store Connect. The local test endpoint in this document is for simulator checks.

When submitting an integration with a third-party content service, attach the provider documentation or permission that covers access in the app. The synthetic sample's evaluation permission applies to the two sample channels.

## App Review notes template

> This tvOS app plays live sources supplied by the user. The following no-login demo feed contains two original synthetic test channels. We authorize Apple to import and play both channels for App Review. Each channel includes a programme schedule and an authored English subtitle track.
>
> 1. Open the app, choose Add Source, choose M3U, and enter `[PUBLIC HTTPS REVIEW PLAYLIST URL]` in M3U File URL. Choose Refresh Source to preview two channels, then choose Save.
> 2. Choose Review Studio and let playback run. Press Left on the Siri Remote to open channel navigation. The original source groups are Studio and Events. You can also open them through Settings → Channels → Original Sources. Return to playback, then press Down or Up to switch between the two channels.
> 3. Press Select during playback and open the programme summary. Confirm that the selected channel has current and upcoming programmes. Programme names begin with the channel name.
> 4. If Subtitles is disabled, enable it in Settings → Playback & Features → Subtitles. In the playback menu, open Subtitles and turn on Show subtitles. The on-screen text says “Review Studio — English test captions” or “Review Events — English test captions”, depending on the channel. No model download or login is required.

## Debug simulator exercise

Run the sample server and install a Debug build on a clean tvOS simulator. Launch it with `--exercise-app-review http://127.0.0.1:18771`. The app writes `Library/Caches/app-review-qa.txt` in its simulator data container. The exercise uses the production source preview and save methods, original channel directory, automatic guide import, adjacent channel selection, and subtitle presentation data.

## Public HLS compatibility playlist

The companion [public-samples.m3u](../../Tests/Fixtures/AppReview/public-samples.m3u) links directly to two Apple developer examples and one openly licensed movie. Import the file using the app's subscription import and export page, or serve the small M3U file over HTTPS and enter its URL. Use this playlist to exercise grouping, playback and subtitle discovery with third-party video-on-demand test streams. The original live sample above provides continuous live playback and the XMLTV schedule.

- Apple Bip Bop 16:9 provides multiple renditions and WebVTT tracks. Apple Advanced HLS provides fragmented MP4 and a WebVTT rendition. [Apple HLS examples](https://developer.apple.com/streaming/examples/)
- Big Buck Bunny is © 2008 Blender Foundation, licensed under Creative Commons Attribution 3.0. The list uses Mux's HLS.js demonstration URL. [Blender attribution and terms](https://peach.blender.org/about/) · [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/) · [Mux test stream context](https://github.com/muxinc/elements/issues/915)
