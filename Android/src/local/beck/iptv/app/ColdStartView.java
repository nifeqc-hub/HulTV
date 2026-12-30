package local.beck.iptv;

import android.animation.ValueAnimator;
import android.content.Context;
import android.content.res.AssetFileDescriptor;
import android.graphics.*;
import android.media.AudioAttributes;
import android.media.SoundPool;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;

import java.io.IOException;
import java.io.InputStream;

/** A short-lived cover. The live surface underneath never moves or waits for the animation. */
final class ColdStartView extends View {
    private static final String TAG = "IPTVStartup";
    private static final float WIDTH = 768f * 16 / 9;
    private static final float X = 201.5f, Y = X * 9 / 16;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Paint brush = new Paint(Paint.ANTI_ALIAS_FLAG | Paint.FILTER_BITMAP_FLAG);
    private final Matrix pose = new Matrix();
    private final float[] transform = {1,0,0, 0,1,0, 0,0,1};
    private final RectF family = new RectF(-360,-177,360,177);
    private final RectF raster = new RectF();
    private final LinearGradient wall = new LinearGradient(-546,0,546,768,
            0xfff9fafc,0xffe8edf4,Shader.TileMode.CLAMP);
    private final LinearGradient bezel = new LinearGradient(0,-Y-22,0,Y+14,
            new int[]{0xff818c96,0xff526070,0xff384451},null,Shader.TileMode.CLAMP);
    private final LinearGradient sweep = new LinearGradient(0,0,0,58,
            new int[]{0,0x14000000,0x1effffff,0x00ffffff},new float[]{0,.38f,.53f,1},Shader.TileMode.CLAMP);
    private final Path reflection = new Path();
    private static final float TV_LEFT = -X - 16f, TV_TOP = -Y - 26f, TV_RIGHT = X + 16f, TV_BOTTOM = Y + 56f;
    private final RectF tvBounds = new RectF(TV_LEFT, TV_TOP, TV_RIGHT, TV_BOTTOM);
    private final boolean animateMotion = android.os.Build.VERSION.SDK_INT < 26 || ValueAnimator.areAnimatorsEnabled();
    private final boolean lowRam;
    private final Runnable introFinished;
    private Bitmap people, signal, tvChassis;
    private final Object soundLock = new Object();
    private SoundPool pool;
    private int stream;
    private long startTime, firstPaint, lastFrameMs, elapsedMs;
    private volatile boolean done, revealing;
    private boolean introComplete;

    ColdStartView(Context context, RetroSignalArtwork artwork, Runnable introFinished) {
        super(context);
        this.lowRam = artwork.lowRam;
        this.introFinished = introFinished;
        reflection.moveTo(-X,-Y);
        reflection.lineTo(.72f*X,-Y);
        reflection.lineTo(-X,Y);
        reflection.close();
        final Context appContext = context.getApplicationContext();
        new Thread(() -> {
            try {
                Bitmap bars = artwork.load(appContext);
                Bitmap chassis = buildTvChassis();
                Bitmap room = decodeSampled("RetroRoom.png", artwork.lowRam ? 4 : 2);
                int rw = room.getWidth(), rh = room.getHeight();
                int cx = Math.round(rw * 280f / 1280f);
                int cy = Math.round(rh * 390f / 768f);
                int cw = Math.min(rw - cx, Math.round(rw * 720f / 1280f));
                int ch = Math.min(rh - cy, Math.round(rh * 354f / 768f));
                Bitmap sofa = Bitmap.createBitmap(room, cx, cy, cw, ch);
                // Feather the downscaled crop once, outside the render loop (4x fewer pixels & GC).
                int[] pixels = new int[cw * ch];
                sofa.getPixels(pixels, 0, cw, 0, 0, cw, ch);
                float xEdge = cw * (47f / 720f);
                float yEdge = ch * (35f / 354f);
                for (int y = 0; y < ch; y++) {
                    float fy = smooth(Math.min(y, ch - 1 - y) / yEdge);
                    int row = y * cw;
                    for (int x = 0; x < cw; x++) {
                        float alpha = smooth(Math.min(x, cw - 1 - x) / xEdge) * fy;
                        if (alpha >= 0.999f) continue;
                        int i = row + x;
                        pixels[i] = (pixels[i] & 0xffffff) | ((int)(255 * alpha) << 24);
                    }
                }
                Bitmap cutout = Bitmap.createBitmap(pixels, cw, ch, Bitmap.Config.ARGB_8888);
                sofa.recycle();
                room.recycle();
                if (bars != null) bars.prepareToDraw();
                chassis.prepareToDraw();
                cutout.prepareToDraw();
                main.post(() -> {
                    if (done || revealing) {
                        cutout.recycle();
                        chassis.recycle();
                        return;
                    }
                    people = cutout;
                    signal = bars;
                    tvChassis = chassis;
                    invalidate();
                });
            } catch (IOException | RuntimeException e) {
                Log.w(TAG,"Skipping unavailable startup art");
                main.post(this::finishIntro);
            }
        }, "IPTVStartupArt").start();
    }

    /** Pre-render the static TV stand and layered bezels once off the UI thread. */
    private Bitmap buildTvChassis() {
        int bw = Math.round(TV_RIGHT - TV_LEFT);
        int bh = Math.round(TV_BOTTOM - TV_TOP);
        Bitmap bmp = Bitmap.createBitmap(bw, bh, Bitmap.Config.ARGB_8888);
        Canvas c = new Canvas(bmp);
        c.translate(-TV_LEFT, -TV_TOP);
        Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        p.setColor(0xff354453);
        c.drawRoundRect(-82, Y - 4, 82, Y + 53, 7, 7, p);
        p.setShader(bezel);
        c.drawRoundRect(-X - 13, -Y - 23, X + 13, Y + 14, 14, 14, p);
        p.setShader(null);
        p.setColor(0xff344251);
        c.drawRoundRect(-X - 13, -Y - 14, X + 13, Y + 14, 13, 13, p);
        p.setColor(0xff19232f);
        c.drawRoundRect(-X - 3, -Y - 3, X + 3, Y + 3, 6, 6, p);
        return bmp;
    }

    private Bitmap decodeSampled(String name, int sampleSize) throws IOException {
        BitmapFactory.Options options = new BitmapFactory.Options();
        options.inSampleSize = sampleSize;
        if (RetroSignalArtwork.isLowMemoryDevice(getContext())) options.inPreferredConfig = Bitmap.Config.RGB_565;
        try (InputStream in = getContext().getAssets().open(name)) {
            Bitmap bitmap = BitmapFactory.decodeStream(in, null, options);
            if (bitmap == null) throw new IOException(name);
            return bitmap;
        }
    }

    void start(boolean sound) {
        startTime = SystemClock.uptimeMillis();
        if (!sound || done) return;
        final Context appContext = getContext().getApplicationContext();
        final long startedAt = startTime;
        new Thread(() -> {
            SoundPool created = null;
            try (AssetFileDescriptor file = appContext.getAssets().openFd("PowerOn.wav")) {
                if (done || revealing) return;
                created = new SoundPool.Builder().setMaxStreams(1).setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build()).build();
                final SoundPool target = created;
                synchronized (soundLock) {
                    if (done || revealing) {
                        target.release();
                        return;
                    }
                    pool = target;
                }
                target.setOnLoadCompleteListener((player, sample, status) -> {
                    synchronized (soundLock) {
                        if (player != pool || revealing || done) return;
                        if (status == 0 && SystemClock.uptimeMillis() - startedAt < 400) {
                            stream = player.play(sample, 1, 1, 1, 0, 1);
                            if (stream != 0) Log.i(TAG, "Cue started");
                        }
                    }
                });
                target.load(file, 1);
                main.postDelayed(this::releaseSound, 1150);
            } catch (IOException | RuntimeException e) {
                if (created != null) {
                    synchronized (soundLock) {
                        if (pool == created) pool = null;
                    }
                    created.release();
                }
                Log.w(TAG, "Skipping unavailable startup sound");
            }
        }, "IPTVStartupSound").start();
    }

    private void releaseSound() {
        SoundPool toRelease;
        synchronized (soundLock) {
            toRelease = pool;
            pool = null;
        }
        if (toRelease != null) toRelease.release();
    }

    void reveal(Runnable finish) {
        if (done || revealing) return;
        revealing = true;
        Log.i(TAG,"Playback ready after " + (SystemClock.uptimeMillis()-startTime) + " ms");
        if (signal == null || !animateMotion) { finish.run(); return; }
        final int activeStream;
        synchronized (soundLock) {
            activeStream = (pool != null) ? stream : 0;
        }
        if (activeStream != 0) {
            for (int i=1; i<=4; i++) {
                float gain = 1-i*.25f;
                main.postDelayed(() -> {
                    synchronized (soundLock) {
                        if (pool != null) pool.setVolume(activeStream, gain, gain);
                    }
                },15L*i);
            }
        }
        animate().alpha(0).setDuration(190).withLayer().withEndAction(finish).start();
    }

    void dismiss() {
        if (done) return;
        done = true;
        main.removeCallbacksAndMessages(null);
        animate().cancel();
        releaseSound();
        if (getParent() instanceof ViewGroup) ((ViewGroup)getParent()).removeView(this);
        if (tvChassis != null) tvChassis.recycle();
        if (people != null) people.recycle();
        people = signal = tvChassis = null;
        Log.i(TAG,"Cover removed");
    }

    @Override protected void onDetachedFromWindow() {
        dismiss();
        super.onDetachedFromWindow();
    }

    private static float smooth(float x) {
        float t = Math.min(1,Math.max(0,x));
        return t*t*(3-2*t);
    }

    private void finishIntro() {
        if (!done && !revealing) introFinished.run();
    }

    @Override protected void onDraw(Canvas c) {
        if (done) return;
        if (signal == null) { c.drawColor(0xffeff3f8); return; }
        long now = SystemClock.uptimeMillis();
        if (firstPaint == 0) {
            firstPaint = now;
            lastFrameMs = now;
            Log.i(TAG,"First animation frame after " + (now-startTime) + " ms");
        } else {
            long dt = Math.max(0, Math.min(now - lastFrameMs, 34));
            lastFrameMs = now;
            elapsedMs += dt;
        }
        long ms = elapsedMs;
        float t = animateMotion ? Math.min(1,Math.max(0,(ms-200)/1600f)) : 1;
        float p = t*t*t*(10+t*(6*t-15));
        float fit = Math.max(getWidth()/WIDTH,getHeight()/768f);
        c.translate(getWidth()/2f,getHeight()/2f);
        c.scale(fit,fit);
        c.translate(0,-384);
        if (p < 1) {
            brush.setShader(wall);
            c.drawRect(-WIDTH/2,0,WIDTH/2,768,brush);
            brush.setShader(null);
        }
        // End at the same aspect-fill bounds as the waiting screen.
        double angle = .63*(1-smooth(p/.75f));
        float scale = 1+(WIDTH/(2*X)-1)*p;
        transform[0] = scale;
        transform[4] = scale*(float)Math.cos(angle);
        transform[7] = (float)Math.sin(angle)/790;
        pose.setValues(transform);
        c.save();
        c.translate(0,195+189*p);
        c.concat(pose);
        if (p < 1 && tvChassis != null) {
            c.drawBitmap(tvChassis, null, tvBounds, brush);
        }
        c.clipRect(-X,-Y,X,Y);
        float effects = 1-smooth((p-.65f)/.35f);
        float overscan = 7*effects;
        raster.set(-X-overscan,-Y,X+overscan,Y);
        c.drawBitmap(signal,null,raster,brush);
        if (animateMotion && effects > 0) {
            brush.setAlpha(Math.round(255*effects));
            if (!lowRam) {
                float pulse = (ms%2600)/460f;
                if (pulse < 1) {
                    c.save();
                    c.clipRect(-X,-.28f*Y,X,-.186f*Y);
                    c.translate((float)Math.sin(pulse*12)*6*(1-pulse),0);
                    c.drawBitmap(signal,null,raster,brush);
                    c.restore();
                }
            }
            c.save();
            c.translate(0,-Y-58+(2*Y+58)*(ms%2600)/2600f);
            brush.setShader(sweep);
            c.drawRect(-X,0,X,58,brush);
            brush.setShader(null);
            c.restore();
        }
        brush.setColor(Color.argb(Math.round(RetroSignalArtwork.SHADE_ALPHA*smooth(p)),0,0,0));
        c.drawRect(-X,-Y,X,Y,brush);
        brush.setColor(Color.argb((int)(36*(1-smooth(p))),255,255,255));
        c.drawPath(reflection,brush);
        c.restore();
        brush.setColor(Color.WHITE);
        if (p < .38f) {
            c.save();
            c.translate(0,567+1690*p);
            c.scale(1+3.8f*p,1+3.8f*p);
            c.drawBitmap(people,null,family,brush);
            c.restore();
        }
        if (!revealing) {
            if (t < 1) postInvalidateOnAnimation();
            else if (!introComplete) {
                introComplete = true;
                post(this::finishIntro);
            }
        }
    }
}
