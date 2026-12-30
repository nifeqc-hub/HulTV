"""Run against a dedicated booted tvOS simulator, Debug IPTV and TVEngine/Tests/live_recovery.py."""
import os
from pathlib import Path
import re
from subprocess import check_output, run
from sys import argv
from time import monotonic, sleep

device = argv[1]
app = "local.beck.iptvrebuild"
sim = ["xcrun", "simctl"]
data = check_output(sim + ["get_app_container", device, app, "data"], text=True).strip()
log = Path(data) / "Library/Caches/IPTV/tve-live.log"
fixture = "#EXTM3U\n#EXTINF:-1,Live\nhttp://127.0.0.1:18765/steady/master.m3u8\n"


def check(scenario):
    startup = scenario in ("startup", "rotate", "noheaders", "keytls", "cdntls")
    page = "live" if startup else scenario
    playlist = fixture.replace("/steady/", f"/{scenario}/") if startup else fixture
    offset = log.stat().st_size if log.exists() else 0

    def trace():
        return log.read_bytes()[offset:].decode(errors="replace") if log.exists() else ""

    def wait(pattern):
        until = monotonic() + 25
        while monotonic() < until:
            if re.search(pattern, trace()):
                return
            sleep(0.2)
        raise RuntimeError((page, pattern, trace()[-1800:]))

    args = [] if page == "live" else ["--show-" + page]
    pid = check_output(sim + ["launch", "--terminate-running-process", device, app, "--verify-foreground"] + args,
                       env=dict(os.environ, SIMCTL_CHILD_IPTV_REMOTE_FIXTURE=playlist), text=True).strip()
    try:
        wait(r"status=playing .*displayed=[1-9]")
        if scenario == "noheaders":
            events = trace()
            for kind in ("master", "videoPlaylist", "key"):
                marker = f"kind={kind} retry=no-headers pool=fresh"
                assert events.count(marker) == 1, events[-2000:]
                retry = events.split(marker, 1)[1]
                old = re.match(r" oldPoolGen=(\d+) gen=\d+ remainingMS=\d+", retry)
                assert old, retry[-2000:]
                new = re.search(rf"\[NET\] req=\d+ kind={kind} reused=false .* status=200 .* poolGen=(\d+)", retry)
                assert new and int(new[1]) > int(old[1]), retry[-2000:]
            assert re.search(r"\[PHASE\] gen=\d+ clockAppliedMS=\d+", events)
            assert re.search(r"\[DISPLAY\] gen=\d+ firstFrameMS=\d+", events)
            assert events.count("startSession") == 1 and "TVE_ERROR" not in events
            print(scenario, "PASS", flush=True)
            return
        check_output(sim + ["launch", device, "com.apple.TVSettings"])
        wait("background resumeLive=" + ("true" if page == "live" else "false"))
        wait("release id=")
        sleep(1)
        returned = check_output(sim + ["launch", device, app], text=True).strip()
        assert pid == returned, (pid, returned)
        wait("foreground panel=")
        if page == "live":
            wait(r"(?s)foreground panel=nil selected=true.*status=playing .*displayed=[1-9]")
        else:
            wait(r"foreground panel=.*" + page + r".* selected=false")
            sleep(1)
        events = trace()
        assert events.count("[ADAPTER] start") == (2 if page == "live" else 1), events[-1500:]
        assert "TVE_ERROR" not in events
        if startup:
            cold, warm = events.split("background resumeLive=true")
            for session in (cold, warm):
                assert re.search(r"req=4 kind=media .*?(?:prefetched|stream_prefix)=1", session), session[-2000:]
                assert "early=ciphertext" in session, session[-2000:]
            if scenario == "cdntls":
                assert "child changed=true" in warm and "pathChanged=false fileChanged=false queryChanged=true queryNamesChanged=false" in warm
                for session in (cold, warm):
                    assert re.search(r"req=4 kind=media .*bytes=96256 .*stream_prefix=1", session)
                    assert "stream_tail=chunk" in session and "stream_tail=final" in session
                assert "mediaOrigin warmed=true match=true" in warm and "early=ciphertext reused=true proto=h2" in warm
                assert "early=mediaOrigin" in warm
                # Another return to the same channel must skip the stale child
                # while continuing to fetch the new master and chosen child.
                check_output(sim + ["launch", device, "com.apple.TVSettings"])
                wait("release id=2")
                sleep(1)
                assert check_output(sim + ["launch", device, app], text=True).strip() == pid
                wait(r"(?s)release id=2.*status=playing .*displayed=[1-9]")
                last = trace().split("release id=2")[-1]
                assert "child changed=true" in last and "skipped=true" in last
                assert "early=child " not in last and "TVE_ERROR" not in last
                assert "mediaOrigin warmed=true match=true" in last
                events = trace()
            if scenario == "keytls":
                assert "keySample=1 sameMaster=false samePrevious=false warmed=true match=true" in warm
                for session in (cold, warm):
                    if "early=keyOrigin" in session:
                        assert session.count("early=keyOrigin") == 1
                        assert re.search(r"req=3 kind=key reused=true proto=h2", session)
                        assert "redirect-accepted" not in session
                assert "early=keyOrigin" in warm
            if scenario in ("startup", "keytls"):
                assert re.search(r"req=2 kind=videoPlaylist .*?prefetched=1", warm), warm[-2000:]
            else:
                assert "child fallback match=false" in warm, warm[-2000:]
                assert not re.search(r"req=2 kind=videoPlaylist .*?prefetched=1", warm)
        print(scenario, "PASS", *[line for line in events.splitlines() if re.search(
            r"sceneActive=|foreground panel=|background resumeLive=|ADAPTER|STARTUP|NET|stream_tail=|req=[1-4] ", line)], sep="\n", flush=True)
    finally:
        run(sim + ["terminate", device, app], check=False)


for case in argv[2:] or ["live", "channels", "settings"]:
    check(case)
