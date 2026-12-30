package tve.engine.android

import android.graphics.Bitmap
import android.graphics.drawable.BitmapDrawable
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.PixelCopy
import android.view.Surface
import android.view.SurfaceView
import android.view.View
import tve.engine.core.playbackQueue
import kotlin.math.roundToInt

/** Best-effort, in-memory cover for a video-only codec handoff. */
internal class TVEVideoHandoffCover(private val view: SurfaceView) {
    class Capture(val surface: Surface, val afterFrame: Long) {
        private val createdNs = System.nanoTime()
        @Volatile var revealDeadlineNs = 0L
        @Volatile var complete = false
        @Volatile var cancelled = false
        val fresh: Boolean get() = !cancelled && System.nanoTime() - createdNs < 1_000_000_000L
        val waiting: Boolean get() = !complete && fresh && System.nanoTime() < revealDeadlineNs
        // Main-looper state. After a drawable owns the bitmap, it is no longer recycled here.
        var frame: Frame? = null
    }

    data class Frame(val bitmap: Bitmap, val width: Int, val height: Int)

    private companion object {
        val worker = playbackQueue("TVEngine.android.handoffCopy")
    }

    private val main = Handler(Looper.getMainLooper())
    private var copying = false
    private var visible: Pair<Capture, BitmapDrawable>? = null

    fun capture(surface: Surface, afterFrame: Long): Capture = Capture(surface, afterFrame).also { request ->
        main.post {
            val width = view.width
            val height = view.height
            if (!usable(request) || copying || width <= 0 || height <= 0) {
                request.complete = true
                return@post
            }
            val scale = minOf(1.0, 960.0 / maxOf(width, height))
            copying = true
            worker.execute {
                var allocated: Bitmap? = null
                fun fail() {
                    allocated?.recycle()
                    main.post {
                        copying = false
                        request.complete = true
                    }
                }
                if (!request.fresh || Build.VERSION.SDK_INT < 24) {
                    fail()
                    return@execute
                }
                try {
                    val bitmap = Bitmap.createBitmap(maxOf(1, (width * scale).roundToInt()),
                        maxOf(1, (height * scale).roundToInt()), Bitmap.Config.ARGB_8888)
                    allocated = bitmap
                    PixelCopy.request(surface, bitmap, { result ->
                        copying = false
                        if (result != PixelCopy.SUCCESS || !usable(request)) {
                            bitmap.recycle()
                            request.complete = true
                        } else {
                            request.frame = Frame(bitmap, width, height)
                            show(request)
                        }
                    }, main)
                } catch (_: IllegalArgumentException) {
                    fail()
                } catch (_: OutOfMemoryError) {
                    fail()
                }
            }
        }
    }

    fun reveal(request: Capture) {
        if (request.revealDeadlineNs != 0L || request.complete) return
        request.revealDeadlineNs = System.nanoTime() + 96_000_000L
        main.post { show(request) }
    }

    private fun show(request: Capture) {
        val frame = request.frame ?: return
        if (request.revealDeadlineNs == 0L) return
        request.frame = null
        if (!request.waiting || !usable(request) || view.width != frame.width || view.height != frame.height) {
            frame.bitmap.recycle()
            request.complete = true
            return
        }
        visible?.let { remove(it.first) }
        val drawable = BitmapDrawable(view.resources, frame.bitmap).apply {
            gravity = Gravity.FILL
            setBounds(0, 0, frame.width, frame.height)
        }
        visible = request to drawable
        val observer = view.viewTreeObserver
        if (Build.VERSION.SDK_INT >= 29 && view.isHardwareAccelerated && observer.isAlive) {
            observer.registerFrameCommitCallback { request.complete = true }
        } else {
            view.postOnAnimation { request.complete = true }
        }
        view.overlay.add(drawable)
        android.util.Log.i("TVEngine", "video handoff cover shown")
        // A valid new frame normally removes the cover first.
        main.postDelayed({ remove(request) }, 750)
    }

    fun clear(request: Capture) {
        request.cancelled = true
        main.post {
            request.frame?.bitmap?.recycle()
            request.frame = null
            remove(request)
        }
    }

    private fun usable(request: Capture): Boolean = request.fresh && view.isAttachedToWindow &&
        view.windowVisibility == View.VISIBLE && view.isShown &&
        request.surface === view.holder.surface && request.surface.isValid

    private fun remove(request: Capture) {
        val (owner, drawable) = visible ?: return
        if (owner !== request) return
        view.overlay.remove(drawable)
        visible = null
    }
}
