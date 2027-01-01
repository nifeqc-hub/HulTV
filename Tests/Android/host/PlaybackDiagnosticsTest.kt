package local.beck.iptv

import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.net.URI
import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import tve.engine.core.*
import tve.rust.v0.*

// Use the real Android HTTP transport and a host Rust build. No video should reach the renderer.
internal class NoVideo : TVEMediaOutputBackend {
    override var onStatsUpdate: ((ScopeKey, TVEPlaybackStats) -> Unit)? = null
    override fun prepareForNewSession(host: TVERustMediaHost) {}
    override fun configureRust(host: TVERustMediaHost, initializations: List<MediaInitialization>, completion: (Result<Unit>) -> Unit) = error("unexpected video")
    override fun withRustCapacity(completion: (List<MediaKind>) -> Unit) = completion(emptyList())
    override fun requestRustInput(kind: MediaKind, host: TVERustMediaHost) = error("unexpected input")
    override fun observeRustMedia(expectedRustKey: ScopeKey, completion: (Result<MediaPlatformFact?>) -> Unit) = completion(Result.success(null))
    override fun executeRustMediaEffect(command: MediaEffectCommand, host: TVERustMediaHost, completion: (Result<MediaEffectReceipt?>) -> Unit) = completion(Result.success(null))
    override fun muteOutput() {}
    override fun stop(completion: (TVERendererBackendCloseResult) -> Unit) = completion(TVERendererBackendCloseResult.Succeeded)
    override fun rustPhysicalFacts() = TVEPhysicalFacts(0, true)
    override fun detachRustHost() {}
}

private fun expectManifestFailure(uri: URI, headers: TVERequestHeaders, status: Int) {
    val done = CountDownLatch(1)
    val controller = TVEPlayerController(rendererFactory = { NoVideo() }, onStateChanged = {
        if (it is TVEPlayerController.State.Failed) done.countDown()
    })
    try {
        controller.play(uri, headers)
        check(done.await(8, TimeUnit.SECONDS)) { "no terminal event" }
        val message = (controller.state as TVEPlayerController.State.Failed).message
        check(message == "http-$status" && EngineSession.isDefinitiveSourceError(message)) { message }
        check(controller.generation == 1L)
    } finally { controller.stop() }
}

fun main(args: Array<String>) {
    val dir = Files.createTempDirectory(java.io.File(args.single()).toPath(), "log-")
    AppLogStore::class.java.getDeclaredField("logDir").apply { isAccessible = true }.set(null, dir.toFile())
    TVEAndroidLog.sink = { AppLogStore.recordEngine(it) }
    val server = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    val origin = "http://127.0.0.1:${server.address.port}"
    val master = URI("$origin/privateRoot/master.m3u8?token=privateToken")
    val other = HttpServer.create(InetSocketAddress("127.0.0.1", 0), 0)
    val target = "http://127.0.0.1:${other.address.port}/target.m3u8"
    other.createContext("/") { exchange ->
        exchange.use {
            check(it.requestURI.rawQuery == null)
            check(it.requestHeaders.getFirst("Cookie") == null && it.requestHeaders.getFirst("Referer") == null)
            check(it.requestHeaders.getFirst("User-Agent") == "privateAgent")
            it.sendResponseHeaders(410, -1)
        }
    }
    val seen = java.util.concurrent.CopyOnWriteArrayList<String>()
    server.createContext("/") { exchange ->
        exchange.use {
            val route = it.requestURI.path.substringAfterLast('/')
            seen.add(route)
            check(it.requestHeaders.getFirst("User-Agent") == "privateAgent")
            when (route) {
                "auth.m3u8" -> {
                    check(it.requestHeaders.getFirst("Referer") == "privateReferer")
                    if (it.requestURI.rawQuery == "old") {
                        check(it.requestHeaders.getFirst("Cookie") == null)
                        it.responseHeaders.add("Set-Cookie", "session=privateCookie; Path=/")
                        it.responseHeaders.add("Location", "?new")
                    } else {
                        check(it.requestURI.rawQuery == "new")
                        check(it.requestHeaders.getFirst("Cookie") == "session=privateCookie")
                        it.responseHeaders.add("Location", target)
                    }
                    it.sendResponseHeaders(302, -1)
                }
                "denied.m3u8" -> {
                    check(it.requestHeaders.getFirst("Cookie") == null)
                    it.sendResponseHeaders(403, 1)
                    it.responseBody.write(0)
                }
                "slow.m3u8" -> {
                    if (seen.count { name -> name == route } == 1) Thread.sleep(2100)
                    it.sendResponseHeaders(404, -1)
                }
                "master.m3u8" -> {
                    val body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\nchild.m3u8?sig=privateQuery\n".toByteArray()
                    it.responseHeaders.add("Content-Type", "application/vnd.apple.mpegurl")
                    it.sendResponseHeaders(200, body.size.toLong())
                    it.responseBody.write(body)
                }
                "child.m3u8" -> {
                    it.responseHeaders.add("Location", "/privateFinal/final.m3u8")
                    it.responseHeaders.add("Set-Cookie", "session=privateCookie")
                    it.sendResponseHeaders(302, -1)
                }
                else -> it.sendResponseHeaders(404, -1)
            }
        }
    }
    try {
        server.start()
        other.start()
        val headers = TVERequestHeaders("privateAgent", origin = master, diagnosticAttempt = 19)
        expectManifestFailure(master, headers, 404)
        check(seen == listOf("master.m3u8", "child.m3u8", "final.m3u8")) { seen }
        expectManifestFailure(URI("$origin/slow.m3u8"), headers.copy(diagnosticAttempt = 20), 404)
        check(seen.takeLast(2) == listOf("slow.m3u8", "slow.m3u8")) { seen }
        expectManifestFailure(URI("$origin/auth.m3u8?old"), headers.copy(referer = "privateReferer", diagnosticAttempt = 21), 410)
        expectManifestFailure(URI("$origin/denied.m3u8"), headers.copy(diagnosticAttempt = 22), 403)
        check(!EngineSession.isDefinitiveSourceError("Extent"))
        check(EngineSession.isDefinitiveSourceError("network-connect"))
        check(EngineSession.isDefinitiveSourceError("network-tls-handshake"))
        check(EngineSession.isDefinitiveSourceError("http-401"))
        check(EngineSession.isDefinitiveSourceError("http-451"))
        check(!EngineSession.isDefinitiveSourceError("http-503"))
        check(EngineSession.bypassCaptionRetry("http-503"))
        check(EngineSession.bypassCaptionRetry("rtsp-429"))
        for (code in listOf("network-dns", "network-route", "network-timeout", "network-socket",
                            "network-io", "network-eof", "network-interrupted-io")) {
            check(EngineSession.bypassCaptionRetry(code)) { code }
        }
        check(!EngineSession.bypassCaptionRetry("http-4040"))
        check(!EngineSession.bypassCaptionRetry("status=403"))
        check(TVEPlaybackHttp.redirect(URI("http://127.0.0.1:8080/live/ch.m3u8?a=1"), "  http://127.0.0.1:8080/live/new ch.m3u8?k=a|b  ").toString() ==
            "http://127.0.0.1:8080/live/new%20ch.m3u8?k=a%7Cb")
        check(TVEPlaybackHttp.redirect(URI("http://[::1]:8080/live/ch.m3u8"), "http://[::1]:8080/live/new ch.m3u8").toString() ==
            "http://[::1]:8080/live/new%20ch.m3u8")
    } finally {
        server.stop(0)
        other.stop(0)
    }
    checkVideoRecovery(java.io.File(args.single()))
    checkLiveProtocols()
    RecoveryDownloadTest.run()
    repeat(19) { AppLogStore.triggerIncident("PLAYBACK", "release attempt=${it+1} reason=mediaFailure") }
    AppLogStore::class.java.getDeclaredMethod("flushBatches").apply { isAccessible = true }.invoke(null)
    val live = dir.resolve("app-live.log").toFile().readText()
    val incidents = dir.resolve("app-incidents.log").toFile().readText()
    check("private" !in live && "private" !in incidents)
    check("status=200" in live && "status=302" in live && "hop=1 status=404" in live)
    check("error=NoResponse" in live && "retry=no-headers" in live && "attempt=20 req=1 kind=MASTER hop=0 status=404" in live)
    check("error=http-404 rawError=Extent" in live && "sentCookie=true" in live && "sameOrigin=false" in live)
    check("queryChange=removed" in live && "setCookie=true" in live)
    check("attempt=19 req=2 kind=VIDEO_PLAYLIST" in live && "firstReadMS=" in live)
    check(">>> " in incidents && incidents.lineSequence().count { it.startsWith("=== INCIDENT") } == 1)
    for (log in listOf(live, incidents)) check(log.lineSequence().count { "release attempt=" in it } == 19)
    val old = "hls-speculative-start url=privateTail\nAuthorization: Basic privateSecret\nCookie: privateCookie\n$master\nretry_channel=privateChannel"
    check("private" !in AppLogStore.sanitize(old))
    check("private" !in AppLogStore.sanitize("""{"password":"privatePass","token":"privateSignature"}"""))
    check(AppLogStore.sanitize(live) == live)
    val read = AppLogStore::class.java.getDeclaredMethod("readAppLogcat").apply { isAccessible = true }
    val logcat = read.invoke(null) as String
    check("system-code" in logcat && "other-process" !in logcat)
    check("private" !in AppLogStore.sanitize(logcat))
    check(MediaAdapter.mediaError(1, -1004) == "io" && MediaAdapter.mediaError(1, -110) == "timeout")
    check(TVERustMediaFailure.Platform("decoder-resource-private").diagnosticCode() == "decode-failed")
    check(TVERustMediaFailure.Platform("video-surface-changed").diagnosticCode() == "surface-lost")
    check(TVERustMediaFailure.Platform("hvcc-parse").diagnosticCode() == "invalid-data")
    check(TVERustMediaFailure.Platform("private").diagnosticCode() == "unknown")
    check(MediaAdapter.setupFailureCode("start", java.net.NoRouteToHostException()) == "network-no-route")
    check(MediaAdapter.setupFailureCode("start", java.net.SocketTimeoutException()) == "network-timeout")
    check(MediaAdapter.setupFailureCode("start", IllegalStateException()) == "player-error")
    check(MediaAdapter.completionCode(false, 60_000, 60_000) == "stream-ended")
    check(MediaAdapter.completionCode(true, -1, 59_950) == "stream-ended")
    check(MediaAdapter.completionCode(true, 60_000, 12_000) == "stream-ended")
    check(MediaAdapter.completionCode(true, 60_000, 59_950) == "stream-complete")
    println("PASS 403/404/410 classification, origin isolation, query-only redirect, 200 -> 302 -> 404, timeout retry, request correlation, redaction, 19 releases, single snapshot, MediaPlayer codes, PID fallback")
}
