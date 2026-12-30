"""Create isolated loopback-only probe sources. Never modify the shipping app."""
from pathlib import Path
from shutil import copytree
import sys

out = Path(sys.argv[1])
copytree('Android/src', out / 'src')
p = out / 'src/local/beck/iptv/playback/SpeechCaptions.java'
s = p.read_text()
def change(before, after):
    global s
    if s.count(before) != 1:
        raise ValueError(before)
    s = s.replace(before, after)

change('    private static native long frontend', '''    private static native long streaming(String path);
    private static native long frontend''')
change('                handle = frontend(modelLanguage(language), previewEnabled);', '''                long before = System.nanoTime();
                if (Probe.modelPath == null) handle = frontend(modelLanguage(language), previewEnabled);
                else {
                    handle = streaming(Probe.modelPath);
                    loaded = handle != 0;
                    convert = ChineseScript.convert(assets, language);
                }
                android.util.Log.i("AudioPath", "frontendMs="+(System.nanoTime()-before)/1000000+" active="+(handle!=0));''')
change('} catch (LinkageError | RuntimeException e)', '} catch (LinkageError | RuntimeException | java.io.IOException e)')
change('            if (!loadFile(handle, custom.', '''            long before = System.nanoTime();
            if (!loadFile(handle, custom.''')
change('                    || stopped) return false;', '''                    || stopped) return false;
            android.util.Log.i("AudioPath","openMs="+(System.nanoTime()-before)/1000000);''')
change('            byte[] text = push(', '''            long before = System.nanoTime();
            byte[] text = push(''')
change('            decoded += f.getFrameCount();', '''            long work = (System.nanoTime()-before)/1000;
            busyUs += work;
            peakUs = Math.max(peakUs, work);
            decoded += f.getFrameCount();''')
change('    private int bytes, discarded, packets;', '    private int bytes, discarded, packets;\n    private volatile long busyUs, peakUs;')
change(' + " results=" + results;', ' + " results=" + results + " busyUs="+busyUs+" peakUs="+peakUs;')
change('            results++;\n            // A provisional language', '''            results++;
            android.util.Log.i("AudioPath","ASR pts="+engine.currentRenderClock().getRenderTimeUs()
                    +" from="+span[0]+" to="+span[1]+" final="+span[3]+" text="+new String(text,StandardCharsets.UTF_8));
            // A provisional language''')
change('                    draw.accept(reply);\n                }', '''                    draw.accept(reply);
                    android.util.Log.i("AudioPath","HUD pts="+engine.currentRenderClock().getRenderTimeUs()
                            +" lag="+lag+" rows="+reply.optJSONArray("rows"));
                }''')
change('            if (handle != 0) close(handle);', '            if (handle != 0) close(handle);\n            android.util.Log.i("AudioPath","closed");')
if '--warm' in sys.argv:
    change('    private volatile long handle;', '''    private volatile long handle;
    // One isolated process per case. Transfer a single prepared model on AUDIO.
    private static long ready;
    static void prime(Probe owner, String language, Runnable start) {
        AUDIO.execute(() -> {
            long before = System.nanoTime();
            System.loadLibrary("speech");
            if (Probe.modelPath != null) ready = streaming(Probe.modelPath);
            else {
                ready = frontend(modelLanguage(language), false);
                attachAudioAssets(ready, owner.getAssets());
                java.io.File vad = ensureVadModel(owner);
                if (vad != null) loadVadFile(ready, vad.getAbsolutePath().getBytes(StandardCharsets.UTF_8));
                SpeechModelStore.Tier tier = SpeechModelStore.active(owner);
                byte[] path = tier.file(owner).getAbsolutePath().getBytes(StandardCharsets.UTF_8);
                if (ready != 0 && !loadFile(ready, path, tier.preset)) {
                    close(ready);
                    ready = 0;
                }
            }
            android.util.Log.i("AudioPath","primeMs="+(System.nanoTime()-before)/1000000);
            if (ready == 0) {
                android.util.Log.e("IPTVCaptionProbe","FAIL prime");
                owner.runOnUiThread(owner::finish);
            } else owner.runOnUiThread(() -> {
                if (!owner.isFinishing() && !owner.isDestroyed()) start.run();
            });
        });
    }
    static void releaseUnused() {
        AUDIO.execute(() -> {
            if (ready != 0) close(ready);
            ready = 0;
        });
    }''')
    change('                if (Probe.modelPath == null) handle = frontend(modelLanguage(language), previewEnabled);',
           '''                if (ready != 0) {
                    handle = ready;
                    ready = 0;
                    loaded = true;
                    convert = ChineseScript.convert(assets, language);
                } else if (Probe.modelPath == null) handle = frontend(modelLanguage(language), previewEnabled);''')
p.write_text(s)
p = out / 'src/local/beck/iptv/playback/SourceCaptions.java'
s = p.read_text()
change('    private boolean speechModelReady(String language) {', '''    private boolean speechModelReady(String language) {
        if (Probe.modelPath != null) return true;''')
p.write_text(s)
p = out / 'src/local/beck/iptv/playback/EngineSession.java'
s = p.read_text()
change('                failure.accept(code);', '''                android.util.Log.i("AudioPath","playerFailure state="+state);
                failure.accept(code);''')
change('            failure.accept("surface-lost");', '''            android.util.Log.i("AudioPath","playerFailure surfaceDestroyed");
            failure.accept("surface-lost");''')
p.write_text(s)
s = Path('Android/tests/Probe.java').read_text()
change('    @Override public void onCreate', '''    static volatile String modelPath;
    private static long cpu;
    private void benchmark() {
        String language = getIntent().getStringExtra("speechLanguage");
        if (!SpeechCaptions.LANGUAGES.contains(language)) { finish(); return; }
        new Thread(() -> {
            try {
                String[] names = getAssets().list("a8");
                if (names != null && names.length > 0) {
                    String key = java.util.Arrays.asList(names).contains("zip") ? "zip" :
                            language.startsWith("zh") ? "zh" : language;
                    String prefix = "a8/"+key;
                    File dir = new File(getFilesDir(), prefix);
                    dir.mkdirs();
                    for (String name : getAssets().list(prefix)) {
                        File dest = new File(dir, name);
                        if (dest.isFile()) continue;
                        File temp = new File(dir, name+".part");
                        try (InputStream in = getAssets().open(prefix+"/"+name)) {
                            Files.copy(in, temp.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING);
                        }
                        Files.move(temp.toPath(), dest.toPath());
                    }
                    modelPath = dir.getAbsolutePath();
                } else {
                    SpeechModelStore.Tier tier = SpeechModelStore.Tier.TINY;
                    File dest = tier.file(this);
                    if (!tier.installed(this)) {
                        File temp = new File(dest + ".part");
                        try (InputStream in = getAssets().open("tiny.bin")) {
                            Files.copy(in, temp.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING);
                        }
                        if (temp.length() != tier.size) throw new IOException("invalid speech fixture");
                        Files.move(temp.toPath(), dest.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING);
                    }
                }
                runOnUiThread(this::verifyEngineCaptions);
            } catch (Exception e) {
                android.util.Log.e("IPTVCaptionProbe","FAIL stage",e);
                runOnUiThread(this::finish);
            }
        }).start();
    }
    @Override public void onCreate''')
change('        if (getIntent().getBooleanExtra("tveCaptionFixture", false) || getIntent().getBooleanExtra("speechFixture", false)) {\n            verifyEngineCaptions();', '''        if (!getIntent().getBooleanExtra("speechFixture",false)) { finish(); return; }
        if (getIntent().getBooleanExtra("speechFixture",false)) {
            benchmark();''')
change('                initialGeneration = session.player().getSessionGeneration();','''                initialGeneration = session.player().getSessionGeneration();
                cpu = android.os.Process.getElapsedCpuTime();''')
change('captions.recognize("en");','captions.recognize(language);')
change('"en".equals(captions.speechLanguage())','language.equals(captions.speechLanguage())')
change('            long start, firstSession, attempt;', '''            long start, firstSession, attempt;
            final int seconds = getIntent().getBooleanExtra("sustained",false) ? 60 : 10;
            int checkpoint = 10;''')
change('if (++ticks > (prerollMs > 0 ? 600 : 360))',
       'if (++ticks > Math.max(prerollMs > 0 ? 600 : 360, 20 * (seconds + 8)))')
change('position >= 5_000_000L', 'position >= seconds * 500_000L')
change('>= 10L * 48_000L', '>= seconds * 48_000L')
change('                        if (playing && position >= 10_000_000L && delivered) {',
       '''                        if (checkpoint < seconds && position >= checkpoint * 1_000_000L) {
                            android.util.Log.i("AudioPath","checkpoint="+checkpoint+" pts="+position+
                                    " video="+stats.getVideoFrames()+" audio="+stats.getAudioSamples()+
                                    " late="+stats.getLateVideoFrames()+" cpuMs="+
                                    (android.os.Process.getElapsedCpuTime()-cpu)+" "+captions.speechMetrics());
                            checkpoint += 10;
                        }
                        if (playing && position >= seconds * 1_000_000L && delivered) {''')
change('                            android.util.Log.i("IPTVAudioProbe", "finish clock="', '''                            android.util.Log.i("AudioPath","cpuMs="+(android.os.Process.getElapsedCpuTime()-cpu));
                            try (BufferedReader br = new BufferedReader(new FileReader("/proc/self/status"))) {
                                for (String line; (line=br.readLine())!=null;)
                                    if (line.startsWith("VmHWM:")) android.util.Log.i("AudioPath",line);
                            } catch (IOException e) { android.util.Log.i("AudioPath", "no peak"); }
                            android.util.Log.i("IPTVAudioProbe", "finish clock="''')
if '--warm' in sys.argv:
    change('                runOnUiThread(this::verifyEngineCaptions);',
           '''                if ("asr".equals(getIntent().getStringExtra("audioTrial")))
                    SpeechCaptions.prime(this, language, this::verifyEngineCaptions);
                else runOnUiThread(this::verifyEngineCaptions);''')
    change('    static volatile String modelPath;', '''    @Override protected void onDestroy() {
        SpeechCaptions.releaseUnused();
        super.onDestroy();
    }
    static volatile String modelPath;''')
(out/'Probe.java').write_text(s)
