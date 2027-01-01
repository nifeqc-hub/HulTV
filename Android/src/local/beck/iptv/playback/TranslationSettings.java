package local.beck.iptv;

import android.app.AlertDialog;
import android.text.InputType;
import android.view.View;
import android.view.KeyEvent;
import android.widget.*;
import java.util.*;
import java.util.concurrent.FutureTask;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.IntConsumer;
import org.json.*;
import local.beck.iptv.TranslationService.Backend;
import static local.beck.iptv.Core.fields;

final class TranslationSettings {
    private final LiveActivity activity;
    private final TranslationVault store;
    private final CaptionTranslation captions;
    private final LinearLayout form, settings, options, servicePage;
    private final SettingRow mode, service, shortcut;
    private LinearLayout subpage;
    private final SettingRow feature;
    private final SourceCaptions source;
    private final AlertDialog dialog;
    private final View saveAction;
    private final ScrollView settingsScroll;
    private final boolean embedded;
    private AlertDialog editor;
    private Backend backend;
    private AtomicBoolean download;
    private OfflineTranslator.Tier downloadingTier;
    private int downloadPercent;
    private SettingRow downloadAction, testAction;
    private Test test;
    private Backend testedBackend;
    private String testMessage = "";
    private TextView testStatus;
    private boolean ready;
    AlertDialog dialog() { return dialog; }
    View view() { return settingsScroll; }

    TranslationSettings(LiveActivity a, SourceCaptions source, boolean embedded) {
        activity=a;
        this.embedded = embedded;
        this.source=source;
        captions=source.translation;
        store=captions.store(a);
        backend=Backend.OFFLINE;
        for(Backend b:Backend.values()) if(b.id().equals(store.prefs.getString("lastChoice","offline"))) backend=b;
        if(captions.service()!=null) backend=captions.service().backend;
        form=column();
        feature = button(form, R.string.translation_feature, this::toggleFeature);
        settings = column();
        form.addView(settings);
        mode = button(settings, R.string.tr_mode, this::chooseMode);
        service = button(settings, R.string.tr_current_service, this::openService);
        shortcut = button(settings, R.string.snapshot_shortcut, this::chooseShortcut);
        shortcut.setVisibility(BuildFlags.LOCAL_AI && android.os.Build.VERSION.SDK_INT >= 24 ? View.VISIBLE : View.GONE);
        updateShortcut();
        servicePage = column();
        form.addView(servicePage);
        servicePage.setVisibility(View.GONE);
        options = column();
        servicePage.addView(options);
        settingsScroll = scroll(form);
        settingsScroll.setFocusable(false);
        settingsScroll.setDescendantFocusability(android.view.ViewGroup.FOCUS_AFTER_DESCENDANTS);
        if (!embedded) {
            dialog=MenuDialogs.builder(a).setTitle(R.string.caption_translate)
                    .setView(settingsScroll).setNegativeButton(android.R.string.cancel,null)
                    .setPositiveButton(R.string.caption_save,null).show();
            saveAction=dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        } else {
            dialog=null;
            form.setPadding(a.dp(10),0,a.dp(10),a.dp(10));
            settingsScroll.setVerticalScrollBarEnabled(false);
            settingsScroll.setVerticalFadingEdgeEnabled(true);
            settingsScroll.setFadingEdgeLength(a.dp(18));
            saveAction=button(servicePage,R.string.caption_save,this::save);
        }
        form.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener(){
            public void onViewAttachedToWindow(View v){}
            public void onViewDetachedFromWindow(View v){
                if(download!=null) download.set(true);
                resetTest();
                if(editor!=null) editor.dismiss();
            }
        });
        if (dialog != null) saveAction.setOnClickListener(v -> save());
        render();
        if (dialog != null) feature.requestFocus();
    }

    private String[] modes() {
        return new String[]{str(R.string.tr_free), str(R.string.tr_local), "API", "AI"};
    }

    private void updateShortcut() {
        int key = source.snapshotKey();
        String name = key == 0 ? str(R.string.disabled)
                : key == KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE ? str(R.string.snapshot_play)
                : KeyEvent.keyCodeToString(key).replace("KEYCODE_", "").replace('_', ' ');
        shortcut.setContent(str(R.string.snapshot_shortcut), name, true);
    }

    private void chooseShortcut() {
        int key = source.snapshotKey();
        choose(R.string.snapshot_shortcut, new String[]{str(R.string.disabled), str(R.string.snapshot_play),
                str(R.string.snapshot_learn)}, key == 0 ? 0 : key == KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE ? 1 : 2,
                shortcut, index -> {
            if (index == 2) { shortcut.post(this::learnShortcut); return; }
            source.setSnapshotKey(index == 0 ? 0 : KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE);
            updateShortcut();
        });
    }

    private void learnShortcut() {
        if (!shortcut.isShown() || activity.isFinishing()) return;
        AlertDialog prompt = MenuDialogs.builder(activity).setTitle(R.string.snapshot_learn)
                .setMessage(R.string.snapshot_press).setNegativeButton(android.R.string.cancel, null).create();
        editor = prompt;
        prompt.setOnKeyListener((dialog, key, event) -> {
            if (key == KeyEvent.KEYCODE_BACK || key == KeyEvent.KEYCODE_ESCAPE || key == KeyEvent.KEYCODE_ENTER
                    || key == KeyEvent.KEYCODE_DPAD_CENTER || key == KeyEvent.KEYCODE_VOLUME_UP
                    || key == KeyEvent.KEYCODE_VOLUME_DOWN || key == KeyEvent.KEYCODE_VOLUME_MUTE) return false;
            if (!SnapshotShortcut.allowed(key)) {
                prompt.setMessage(str(R.string.snapshot_reserved));
            } else if (event.getAction() == KeyEvent.ACTION_UP && !event.isCanceled()) {
                source.setSnapshotKey(key);
                updateShortcut();
                dialog.dismiss();
            }
            return true;
        });
        prompt.setOnDismissListener(d -> shortcut.requestFocus());
        prompt.show();
    }

    private void chooseMode() {
        int[] hints = {R.string.translation_help_0, R.string.translation_help_1,
                R.string.translation_help_2, R.string.translation_help_3};
        String[] titles = modes();
        LinearLayout rows = column();
        AlertDialog choice = MenuDialogs.builder(activity).setTitle(R.string.tr_mode).setView(scroll(rows))
                .setNegativeButton(android.R.string.cancel, null).create();
        for (int i = 0; i < titles.length; i++) {
            final int index = i;
            String name = titles[i] + (i == backend.group ? "    ✓" : "");
            android.text.SpannableString text = new android.text.SpannableString(name + "\n" + str(hints[i]));
            text.setSpan(new android.text.style.RelativeSizeSpan(.82f), name.length() + 1, text.length(),
                    android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE);
            SettingRow row = button(rows, name, () -> {
                choice.dismiss();
                if (backend.group == index) return;
                for (Backend entry : Backend.values()) {
                    if (entry.group != index) continue;
                    backend = entry;
                    break;
                }
                render();
            });
            row.setMultiline(text);
        }
        choice.setOnDismissListener(d -> restoreFocus(mode));
        editor = choice;
        choice.show();
        rows.getChildAt(backend.group).requestFocus();
    }

    private void choose(int title, String[] choices, int selected, View opener, IntConsumer picked) {
        AlertDialog choice = MenuDialogs.options(activity, title, choices, selected, picked);
        choice.setOnDismissListener(d -> restoreServiceFocus(opener));
        editor = choice;
        choice.show();
    }

    private void openService() {
        subpage = servicePage;
        render();
        focusSubpage(options);
    }

    private void focusSubpage(LinearLayout page) {
        for (int i = 0; i < page.getChildCount(); i++) {
            View child = page.getChildAt(i);
            if (child.isFocusable() && child.isEnabled()) {
                restoreFocus(child);
                return;
            }
        }
    }

    boolean back() {
        if (subpage == null) return false;
        subpage = null;
        applyFeatureState();
        restoreFocus(service);
        return true;
    }

    private void restoreFocus(View opener) {
        opener.post(() -> {
            if (isOpen() && opener.isShown()) opener.requestFocus();
        });
    }


    private View mirrorAnchor;
    private Runnable mirrorSaved;

    void configureSpeechMirror(View anchor, Runnable saved) {
        mirrorAnchor = anchor;
        mirrorSaved = saved;
        configure(Backend.SPEECH_MIRROR, anchor);
    }

    void closeSpeechMirror() {
        mirrorAnchor = null;
        mirrorSaved = null;
        if (editor != null) editor.dismiss();
    }

    private boolean isOpen() {
        if (mirrorAnchor != null) return activity.isForeground() && mirrorAnchor.isShown();
        return activity.isForeground() &&
                (dialog != null ? dialog.isShowing() : form.isAttachedToWindow() && form.isShown());
    }

    private void persistIfReady() {
        if (!source.translationFeatureEnabled() || !ready || !methodChanged()) return;
        if (captions.service() != null && captions.service().backend != backend) source.turnOff();
        store.prefs.edit().putString("lastChoice", backend.id()).commit();
        source.needsSetup = false;
    }

    private void save() {
        if (!source.translationFeatureEnabled() || (!ready && methodChanged()) || !activity.isForeground()) return;
        if (captions.service()!=null && captions.service().backend!=backend) source.turnOff();
        store.prefs.edit().putString("lastChoice",backend.id()).commit();
        source.needsSetup = false;
        render();
        back();
    }

    private void toggleFeature() {
        boolean enabled = !source.translationFeatureEnabled();
        source.setFeatureEnabled(enabled, true);
        if (!enabled) {
            if (download != null) download.set(true);
            resetTest();
        }
        render();
        feature.requestFocus();
    }

    private void applyFeatureState() {
        boolean enabled = source.translationFeatureEnabled();
        feature.setContent(str(R.string.translation_feature), str(enabled ? R.string.enabled : R.string.disabled), false);
        int title = subpage == servicePage ? R.string.tr_current_service : R.string.caption_translate;
        if (embedded) activity.setTranslationHeading(title);
        else dialog.setTitle(title);
        feature.setVisibility(subpage == null ? View.VISIBLE : View.GONE);
        settings.setVisibility(enabled && subpage == null ? View.VISIBLE : View.GONE);
        servicePage.setVisibility(enabled && subpage == servicePage ? View.VISIBLE : View.GONE);
        saveAction.setVisibility(enabled && subpage == servicePage && methodChanged() ? View.VISIBLE : View.GONE);
    }

    private boolean methodChanged() {
        return !backend.id().equals(store.prefs.getString("lastChoice","offline"));
    }
    private void render() {
        View previousFocus = options.findFocus();
        Object focusKey = previousFocus == null ? null : previousFocus.getTag();
        downloadAction = null;
        if(backend!=Backend.OFFLINE && download!=null) download.set(true);
        if(backend != testedBackend) resetTest();
        options.removeAllViews();
        ready = false;
        if (!source.translationFeatureEnabled()) {
            applyFeatureState();
            return;
        }
        if (backend == Backend.OFFLINE && !local.beck.iptv.BuildFlags.LOCAL_AI) {
            backend = Backend.FREE;
        }
        mode.setContent(str(R.string.tr_mode), modes()[backend.group], true);
        service.setContent(str(R.string.tr_current_service), title(backend), true);
        ArrayList<Backend> entries = new ArrayList<>();
        for (Backend entry : Backend.values()) {
            if (entry == Backend.OFFLINE && !local.beck.iptv.BuildFlags.LOCAL_AI) continue;
            if (entry.group == backend.group) entries.add(entry);
        }
        if (entries.size() > 1) {
            SettingRow providers = button(options, R.string.tr_provider, () -> choose(R.string.tr_provider,
                    entries.stream().map(this::title).toArray(String[]::new), entries.indexOf(backend),
                    options.findViewWithTag(R.string.tr_provider), index -> {
                        backend = entries.get(index);
                        render();
                    }));
            providers.setContent(str(R.string.tr_provider), title(backend), true);
        }
        TextView serviceStatus = label(options, "");
        if (backend == Backend.FREE) label(options, R.string.tr_auto_note);
        if(backend==Backend.OFFLINE) {
            OfflineTranslator.Tier active = OfflineTranslator.activeTier(activity);
            OfflineTranslator.Tier recommended = OfflineTranslator.recommendedTier(activity);
            ready = active != null;
            label(options,R.string.speech_model_note);
            for (OfflineTranslator.Tier tier : OfflineTranslator.Tier.values()) {
                if (download != null && downloadingTier == tier) {
                    downloadAction = button(options, R.string.tr_cancel_download, () -> {
                        if (download != null) download.set(true);
                    });
                    downloadAction.setTag(tier);
                    updateDownloadProgress();
                } else {
                    boolean supported = tier.supported(activity);
                    boolean installed = active == tier && (tier != OfflineTranslator.Tier.NMT
                            || NmtTranslator.starterReady(activity));
                    String status;
                    if (installed) status = str(R.string.speech_model_active);
                    else if (tier.installed(activity)) status = str(R.string.speech_model_select);
                    else if (!supported) status = tier.minRamGB + "GB+ / " + str(R.string.speech_model_install);
                    else if (tier == recommended) status = str(R.string.model_recommended);
                    else status = str(R.string.speech_model_install);
                    String title = tier == OfflineTranslator.Tier.OPUS
                            ? tier.title + " / " + str(R.string.tr_model_pair_size) : tier.title;
                    SettingRow b = button(options, title, () -> {
                        if (download == null && !installed) install(tier);
                    });
                    b.setContent(title, status, false);
                    b.setTag(tier);
                    if (download != null) b.setEnabled(false);
                }
            }
        } else {
            try {
                String vault=store.read();
                ready=new JSONObject(vault).has(backend.id());
                JSONObject report=store.call("info","","vault",vault,"meter",store.meter());
                JSONArray all=new JSONArray(report.getString("service_text"));
                List<JSONObject> rows=new ArrayList<>();
                for(int i=0;i<all.length();i++) rows.add(all.getJSONObject(i));
                rows.sort(Comparator.comparingInt(r->r.optInt("priority")));
                for(JSONObject row:rows){
                    String id=row.getString("provider");
                    if(backend==Backend.FREE?row.optBoolean("auto"):backend.id().equals(id)){
                        if(backend==Backend.FREE && row.optLong("remaining")>0) ready=true;
                        String marker=backend==Backend.FREE&&id.equals(report.optString("service_provider"))?"● ":"";
                        label(options,marker+title(Backend.valueOf(id.toUpperCase(Locale.ROOT)))+"  "+
                                str(R.string.tr_remaining)+" "+row.optLong("remaining"));
                    }
                }
            } catch(Exception failure){error();}
            if (backend == Backend.FREE) {
                button(options, R.string.tr_manage, this::chooseFreeProvider).setDisclosure(true);
            } else {
                button(options, R.string.tr_setup, () -> configure(backend, options.findViewWithTag(R.string.tr_setup))).setDisclosure(true);
                label(options, R.string.translation_notice);
            }
        }
        if (captions.service() != null && captions.service().backend == backend) {
            serviceStatus.setText(R.string.speech_model_active);
        } else {
            serviceStatus.setText(ready ? R.string.tr_configured : R.string.tr_not_configured);
        }
        testAction = button(options, test == null ? R.string.tr_test : R.string.tr_testing, this::testTranslation);
        // Preserve the height across retries, in-flight requests, and success or error text.
        testStatus = label(options, testMessage);
        testStatus.setLines(3);
        testStatus.setEllipsize(android.text.TextUtils.TruncateAt.END);
        testStatus.setVisibility(testMessage.isEmpty() ? View.INVISIBLE : View.VISIBLE);
        testStatus.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        if (ready && backend == Backend.OFFLINE) {
            SettingRow remove = button(options, R.string.tr_remove_model, () -> new MenuDialogs(activity).confirm(
                    str(R.string.tr_remove_model), str(R.string.delete), () -> {
                        if (captions.service() != null && captions.service().backend == Backend.OFFLINE) source.turnOff();
                        if (!OfflineTranslator.removeAll(activity, null)) error();
                        render();
                        restoreFocus(testAction);
                    }));
            remove.setEnabled(download == null);
        }
        persistIfReady();
        saveAction.setEnabled(ready || !methodChanged());
        applyFeatureState();
        if (focusKey != null && source.translationFeatureEnabled()) {
            View row = options.findViewWithTag(focusKey);
            View target = row != null && row.isEnabled() && row.isFocusable() ? row : testAction;
            View replacementFocus = form.getRootView().findFocus();
            options.post(() -> {
                if (!isOpen() || form.getRootView().findFocus() != replacementFocus) return;
                if (target.getParent() == options) target.requestFocus();
            });
        }
    }

    private void chooseFreeProvider() {
        List<Backend> entries = Arrays.stream(Backend.values()).filter(b -> b.group == 2 && b.cloud())
                .collect(java.util.stream.Collectors.toList());
        View opener = options.findViewWithTag(R.string.tr_manage);
        AlertDialog chooser = MenuDialogs.options(activity, R.string.tr_manage,
                entries.stream().map(this::title).toArray(String[]::new), -1,
                index -> configure(entries.get(index), opener));
        chooser.setOnDismissListener(d -> restoreFocus(opener));
        editor = chooser;
        chooser.show();
    }

    private void resetTest() {
        if (test!=null) test.cancel();
        test=null;
        testedBackend=null;
        testMessage="";
    }

    private void testTranslation() {
        if (test!=null || !activity.isForeground()) return;
        testedBackend=backend;
        showTestResult("");
        test=new Test(backend,source.effectiveTarget());
        if (testAction != null) testAction.setTitle(R.string.tr_testing);
        Core.ASYNC.execute(test.task);
    }

    private void showTestResult(String message) {
        testMessage=message;
        if (testStatus!=null) {
            testStatus.setText(message);
            testStatus.setVisibility(message.isEmpty() ? View.INVISIBLE : View.VISIBLE);
        }
    }

    private final class Test {
        private volatile TranslationService service;
        final FutureTask<Void> task;

        Test(Backend selected, String target) {
            task=new FutureTask<>(() -> {
                String result=null;
                int failure = R.string.tr_test_failed;
                try {
                    service=TranslationService.configured(store,selected,target);
                    if (!Thread.currentThread().isInterrupted()) {
                        OfflineTranslator.Tier tier = OfflineTranslator.activeTier(store.context);
                        boolean japanese = selected == Backend.OFFLINE && tier != null && tier.family() != null
                                && (target.startsWith("zh") || target.startsWith("en"));
                        boolean english=!target.startsWith("en");
                        String sample = japanese ? store.context.getString(R.string.translation_sample_ja) :
                                (english ? "The train arrives at noon." : "El tren llega al mediodía.");
                        result=service.translate(sample, japanese ? "ja" : (english ? "en" : "es"), target);
                    }
                } catch (TranslationService.AuthenticationRejected rejected) {
                    failure = R.string.tr_auth_rejected;
                } catch (Exception | LinkageError unavailable) {
                    // The displayed result deliberately excludes provider credentials and addresses.
                } finally {
                    if (service!=null) service.retire();
                }
                String output=result;
                int failureMessage = failure;
                activity.runOnUiThread(() -> {
                    if (test!=this || !isOpen()) return;
                    test=null;
                    if (testAction != null) testAction.setTitle(R.string.tr_test);
                    showTestResult(output==null || output.trim().isEmpty()?str(failureMessage)
                            :str(R.string.tr_test_success)+"\n"+output);
                });
                return null;
            });
        }

        void cancel() {
            task.cancel(true);
            TranslationService active=service;
            if (active!=null) active.cancel();
        }
    }
    private void updateDownloadProgress() {
        if (downloadAction == null) return;
        String status = downloadPercent >= 100 ? str(R.string.wait_verify_model)
                : java.text.NumberFormat.getPercentInstance(activity.interfaceLocale()).format(downloadPercent / 100.0);
        String prefix = downloadingTier == null ? str(R.string.tr_cancel_download) : downloadingTier.title;
        downloadAction.setContent(prefix, status, false);
    }

    private void install(OfflineTranslator.Tier tier){
        AtomicBoolean token=new AtomicBoolean();
        download=token;
        downloadingTier=tier;
        downloadPercent=0;
        render();
        Core.ASYNC.execute(()->{
            Throwable failure = null;
            try {
                OfflineTranslator.install(store.context, tier, token, percent -> activity.runOnUiThread(() -> {
                    if (download != token || token.get() || !isOpen()) return;
                    downloadPercent = percent;
                    updateDownloadProgress();
                }));
            } catch (Throwable e) {
                failure = e;
            }
            final Throwable resultFailure = failure;
            activity.runOnUiThread(()->{
                download=null;
                downloadingTier=null;
                if(!isOpen()) return;
                if(resultFailure!=null&&!token.get()) error();
                else if(resultFailure==null && !token.get() && captions.service()!=null && captions.service().backend==Backend.OFFLINE)
                    source.turnOff();
                render();
            });
        });
    }
    private void commit(Backend selected, String value) throws Exception {
        if (!activity.isForeground() || !isOpen()) return;
        if (selected == Backend.SPEECH_MIRROR) {
            store.write(value);
            if (mirrorSaved != null) mirrorSaved.run();
            return;
        }
        resetTest();
        store.write(value);
        TranslationService current = captions.service();
        if (current != null && (current.backend == selected || current.backend == Backend.FREE && selected.cloud()))
            source.turnOff();
        try { store.call("updated", selected.id()); } catch (IllegalStateException ignored) {}
        render();
    }

    private void configure(Backend selected, View opener) {
        LinearLayout page = column();
        AlertDialog setup = MenuDialogs.builder(activity).setTitle(title(selected)).setView(scroll(page))
                .setNegativeButton(android.R.string.cancel, null).create();
        button(page, R.string.tr_scan, () -> {
            setup.dismiss();
            scan(selected, opener);
        }).setDisclosure(true);
        button(page, R.string.tr_manual, () -> {
            setup.dismiss();
            manual(selected, opener);
        }).setDisclosure(true);
        setup.setOnDismissListener(d -> restoreFocus(opener));
        editor = setup;
        setup.show();
        page.findViewWithTag(R.string.tr_scan).requestFocus();
    }

    private void scan(Backend selected, View opener) {
        LinearLayout page = column();
        TextView status = label(page, R.string.tr_wait_phone);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        AlertDialog qr = MenuDialogs.builder(activity).setTitle(title(selected)).setView(scroll(page))
                .setNegativeButton(android.R.string.cancel, null).create();
        editor = qr;
        qr.show();
        qr.getButton(AlertDialog.BUTTON_NEGATIVE).requestFocus();
        qr.setOnDismissListener(d -> restoreFocus(opener));
        try {
            String vault = store.read();
            JSONObject session = store.call("pair", selected.id());
            String id = session.getString("service_session");
            long expires = android.os.SystemClock.elapsedRealtime() + 120_000L;
            ImageView image = new ImageView(activity);
            image.setBackgroundColor(android.graphics.Color.WHITE);
            int size = activity.dp(210), padding = activity.dp(12);
            image.setPadding(padding, padding, padding, padding);
            image.setImageBitmap(SourceTransferDialog.QrCode.render(session.getString("service_url"), size));
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(size, size);
            lp.gravity = android.view.Gravity.CENTER_HORIZONTAL;
            page.addView(image, 0, lp);
            label(page, R.string.tr_trusted);
            Runnable poll = new Runnable() {
                @Override public void run() {
                    if (!qr.isShowing() || !activity.isForeground()) { qr.dismiss(); return; }
                    try {
                        JSONObject reply = store.call("receive", selected.id(), "vault", vault, "session", id);
                        if (!reply.has("service_vault")) { page.postDelayed(this, 800); return; }
                        String pending = reply.getString("service_vault");
                        JSONObject config = new JSONObject(pending).getJSONObject(selected.id());
                        page.removeAllViews();
                        label(page, R.string.tr_confirm);
                        if (selected.cloud()) {
                            label(page, str(R.string.tr_limit) + "  ·  " + config.optLong("limit"));
                            label(page, str(R.string.tr_rank) + "  ·  " + config.optInt("priority"));
                            if (config.optBoolean("auto")) label(page, R.string.tr_allow);
                        } else if (selected == Backend.LINGDONG) {
                            reviewField(page, R.string.tr_confirm_endpoint, "ldfy.cc");
                            reviewField(page, R.string.tr_lingdong_engine, lingdongEngineName(config.optString("model")));
                            label(page, R.string.tr_lingdong_note);
                        } else {
                            reviewField(page, R.string.tr_confirm_endpoint, reviewAddress(selected, config));
                            String model = config.optString("model");
                            if (!model.isEmpty())
                                reviewField(page, R.string.translation_model,
                                        selected == Backend.SPEECH_MIRROR ? mirrorModelName(model) : model);
                            if (selected == Backend.GENERIC) {
                                String header = config.optString("auth_header");
                                String auth = config.optString("key").isEmpty() ? str(R.string.tr_confirm_no_auth)
                                        : header.isEmpty() ? "Bearer" : header;
                                reviewField(page, R.string.tr_confirm_auth, auth);
                                String path = config.optString("result_path");
                                reviewField(page, R.string.tr_confirm_result, path.isEmpty() ? "translation" : path);
                            }
                        }
                        TextView error = label(page, "");
                        error.setLines(2);
                        error.setVisibility(View.INVISIBLE);
                        SettingRow save = button(page, R.string.tr_save, () -> {
                            try { commit(selected, pending); qr.dismiss(); }
                            catch (Exception failure) {
                                error.setText(R.string.tr_save_failed);
                                error.setVisibility(View.VISIBLE);
                            }
                        });
                        save.requestFocus();
                    } catch (Exception failure) {
                        showScanError(page, qr, selected, opener,
                                android.os.SystemClock.elapsedRealtime() + 800L >= expires
                                        ? R.string.tr_pair_expired : R.string.tr_pair_invalid);
                    }
                }
            };
            qr.setOnDismissListener(d -> {
                page.removeCallbacks(poll);
                try { store.call("unpair", selected.id(), "session", id); } catch (Exception ignored) {}
                restoreServiceFocus(opener);
            });
            page.postDelayed(poll, 800);
        } catch (Exception failure) {
            showScanError(page, qr, selected, opener, R.string.tr_pair_start_failed);
        }
    }

    private void showScanError(LinearLayout page, AlertDialog dialog, Backend selected, View opener, int message) {
        page.removeAllViews();
        label(page, message).setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        SettingRow retry = button(page, R.string.tr_scan, () -> { dialog.dismiss(); scan(selected, opener); });
        retry.requestFocus();
    }

    private void restoreServiceFocus(View opener) {
        if (opener == null) return;
        View replacement = opener.getTag() == null ? null : options.findViewWithTag(opener.getTag());
        restoreFocus(replacement == null ? opener : replacement);
    }

    private void reviewField(LinearLayout page, int title, String value) {
        if (value != null && !value.isEmpty()) label(page, str(title) + "\n" + value);
    }

    private static String reviewAddress(Backend backend, JSONObject profile) {
        android.net.Uri url = android.net.Uri.parse(profile.optString("origin"));
        if (backend != Backend.GENERIC && backend != Backend.SPEECH_MIRROR) return url.getHost();
        String authority = url.getEncodedAuthority();
        if (authority == null) return "";
        authority = authority.substring(authority.lastIndexOf('@') + 1);
        android.net.Uri.Builder display = new android.net.Uri.Builder().scheme(url.getScheme())
                .encodedAuthority(authority);
        String key = profile.optString("key");
        String path = url.getPath();
        if (!key.isEmpty() && path != null && path.contains(key)) return display.path("/…").build().toString();
        return display.encodedPath(url.getEncodedPath()).build().toString();
    }

    private static String mirrorModelName(String tier) {
        return switch (tier) {
            case "tiny" -> "Tiny";
            case "small" -> "Small";
            case "turbo" -> "Large-v3-Turbo";
            default -> "Base";
        };
    }

    private android.widget.RadioGroup mirrorModels(LinearLayout page, String current) {
        label(page, R.string.translation_model);
        android.widget.RadioGroup models = new android.widget.RadioGroup(activity);
        page.addView(models);
        int selected = View.NO_ID;
        for (String tier : new String[]{"tiny", "base", "small", "turbo"}) {
            android.widget.RadioButton option = new android.widget.RadioButton(activity);
            option.setId(View.generateViewId());
            option.setTag(tier);
            option.setText(mirrorModelName(tier));
            MenuDialogs.styleCompoundRow(activity, option);
            LinearLayout.LayoutParams optLp = new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
            optLp.bottomMargin = activity.dp(6);
            models.addView(option, optLp);
            if (tier.equals(current)) selected = option.getId();
        }
        models.check(selected == View.NO_ID ? models.getChildAt(1).getId() : selected);
        return models;
    }

    private String lingdongEngineName(String engine) {
        return "youdao".equals(engine) ? str(R.string.tr_lingdong_youdao) : "Google";
    }

    private android.widget.RadioGroup lingdongEngines(LinearLayout page, String current) {
        label(page, R.string.tr_lingdong_engine);
        android.widget.RadioGroup engines = new android.widget.RadioGroup(activity);
        page.addView(engines);
        String configuredEngine = "youdao".equals(current) ? "youdao" : "google";
        for (String engine : new String[]{"youdao", "google"}) {
            android.widget.RadioButton option = new android.widget.RadioButton(activity);
            option.setId(View.generateViewId());
            option.setTag(engine);
            option.setText(lingdongEngineName(engine));
            MenuDialogs.styleCompoundRow(activity, option);
            LinearLayout.LayoutParams optLp = new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
            optLp.bottomMargin = activity.dp(6);
            engines.addView(option, optLp);
            if (engine.equals(configuredEngine)) engines.check(option.getId());
        }
        return engines;
    }

    private void manual(Backend selected, View opener){
        try{
            String vault=store.read();
            JSONObject old=new JSONObject(vault).optJSONObject(selected.id());
            boolean bound=old!=null;
            if(old==null) old=new JSONObject();
            LinearLayout page=column();
            boolean aiCloud = selected.aiCloud();
            boolean metered = selected.meteredCloud();
            EditText address=input(page,str(R.string.translation_address),old.optString("origin"),selected != Backend.LINGDONG && (!selected.cloud() || aiCloud));
            boolean mirror = selected == Backend.SPEECH_MIRROR;
            boolean generic = selected == Backend.GENERIC;
            EditText model = input(
                    page,
                    str(R.string.translation_model),
                    old.optString("model", selected.defaultModel()),
                    selected.needsModel() || aiCloud
            );
            android.widget.RadioGroup modelOptions;
            if (mirror) {
                modelOptions = mirrorModels(page, old.optString("model", "base"));
            } else if (selected == Backend.LINGDONG) {
                modelOptions = lingdongEngines(page, bound ? old.optString("model") : "youdao");
            } else {
                modelOptions = null;
            }
            EditText identifier = input(
                    page,
                    selected == Backend.ALIYUN ? "AccessKey ID" : "APP ID",
                    old.optString("id"),
                    selected == Backend.ALIYUN || selected == Backend.BAIDU
            );
            int keyHintId = bound
                    ? R.string.tr_reuse
                    : (generic ? R.string.tr_generic_optional_key : R.string.translation_api_key);
            EditText key = input(page, str(keyHintId), "", selected.cloud() || selected.usesProfileRequest());
            key.setInputType(
                    InputType.TYPE_CLASS_TEXT
                            | InputType.TYPE_TEXT_VARIATION_PASSWORD
                            | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            );
            if (android.os.Build.VERSION.SDK_INT >= 26) {
                key.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
            }
            key.setImeOptions(
                    key.getImeOptions() | android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
            );
            EditText region = input(
                    page,
                    str(R.string.translation_region),
                    old.optString("region"),
                    selected == Backend.AZURE
            );

            CheckBox auto = new CheckBox(activity);
            auto.setText(R.string.tr_allow);
            auto.setChecked(old.optBoolean("auto"));
            MenuDialogs.styleCompoundRow(activity, auto);

            int max = 500_000;
            int rank = 2;
            switch (selected) {
                case AZURE:
                    label(page, R.string.translation_azure_notice);
                    max = 2_000_000;
                    rank = 1;
                    break;
                case ALIYUN:
                    label(page, R.string.tr_ali);
                    max = 1_000_000;
                    rank = 3;
                    break;
                case BAIDU:
                    label(page, R.string.tr_baidu);
                    max = 50_000;
                    rank = 4;
                    break;
                case DEEPL:
                    label(page, R.string.tr_deepl);
                    rank = 5;
                    break;
                case GOOGLE:
                    label(page, R.string.translation_google_notice);
                    break;
                case HUNYUAN:
                    label(page, R.string.translation_hunyuan_notice);
                    break;
                case LINGDONG:
                    label(page, R.string.tr_lingdong_note);
                    break;
                default:
                    break;
            }

            LinearLayout advanced = column();
            EditText textField = input(advanced, str(R.string.tr_generic_text_field), old.optString("text_field", "text"), generic);
            EditText sourceField = input(advanced, str(R.string.tr_generic_source_field), old.optString("source_field", "source"), generic);
            EditText targetField = input(advanced, str(R.string.tr_generic_target_field), old.optString("target_field", "target"), generic);
            EditText resultPath = input(advanced, str(R.string.tr_generic_result_path), old.optString("result_path", "translation"), generic);
            EditText authHeader = input(advanced, str(R.string.tr_generic_auth_header), old.optString("auth_header"), generic);
            EditText limit = number(advanced, R.string.tr_limit, old.optInt("limit", max));
            EditText priority = number(advanced, R.string.tr_rank, old.optInt("priority", rank));
            if (metered) {
                LinearLayout.LayoutParams autoLp = new LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
                autoLp.bottomMargin = activity.dp(6);
                page.addView(auto, autoLp);
                button(page, R.string.tr_advanced, () -> advanced.setVisibility(
                        advanced.getVisibility() == View.GONE ? View.VISIBLE : View.GONE));
                advanced.setVisibility(View.GONE);
                page.addView(advanced);
                label(page, R.string.tr_budget);
            }
            if (generic) {
                button(page, R.string.tr_generic_mapping, () -> advanced.setVisibility(
                        advanced.getVisibility() == View.GONE ? View.VISIBLE : View.GONE));
                limit.setVisibility(View.GONE);
                priority.setVisibility(View.GONE);
                advanced.setVisibility(View.GONE);
                page.addView(advanced);
                label(page, R.string.tr_generic_note);
            }
            if (mirror) {
                label(page, R.string.tr_speech_mirror_note);
            }

            TextView problem = label(page, "");
            problem.setLines(2);
            problem.setVisibility(View.INVISIBLE);
            problem.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);

            ArrayList<PhoneInputRelay.Field> relayFields = new ArrayList<>();
            if (address.getParent() != null) relayFields.add(new PhoneInputRelay.Field(str(R.string.translation_address), address, false));
            if (model.getParent() != null) relayFields.add(new PhoneInputRelay.Field(str(R.string.translation_model), model, false));
            if (identifier.getParent() != null) {
                relayFields.add(new PhoneInputRelay.Field(selected == Backend.ALIYUN ? "AccessKey ID" : "APP ID", identifier, false));
            }
            if (key.getParent() != null) relayFields.add(new PhoneInputRelay.Field(str(keyHintId), key, true));
            if (region.getParent() != null) relayFields.add(new PhoneInputRelay.Field(str(R.string.translation_region), region, false));

            final AlertDialog[] holder = new AlertDialog[1];
            PhoneInputRelay.Session relay = PhoneInputRelay.start(activity, title(selected), relayFields, values -> {
                for (int i = 0; i < relayFields.size() && i < values.size(); i++) {
                    PhoneInputRelay.Field f = relayFields.get(i);
                    String v = values.get(i).trim();
                    if (!f.secret || !v.isEmpty()) f.input.setText(v);
                }
                AlertDialog active = holder[0];
                if (active != null && active.isShowing()) {
                    active.getButton(AlertDialog.BUTTON_POSITIVE).requestFocus();
                }
            });
            View content = relay != null ? PhoneInputRelay.compose(activity, scroll(page), relay) : scroll(page);

            AlertDialog.Builder builder = MenuDialogs.builder(activity)
                    .setTitle(title(selected))
                    .setView(content)
                    .setNegativeButton(android.R.string.cancel, null)
                    .setPositiveButton(R.string.tr_save, null);
            if (bound) {
                builder.setNeutralButton(R.string.tr_remove, null);
            }
            AlertDialog edit = builder.show();
            holder[0] = edit;
            editor = edit;
            PhoneInputRelay.widenForQr(activity, edit, relay);
            edit.setOnDismissListener(d -> {
                if (relay != null) relay.close();
                key.setText("");
                restoreServiceFocus(opener);
            });
            if (bound) {
                edit.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(v ->
                        new MenuDialogs(activity).confirm(str(R.string.tr_remove), str(R.string.tr_remove), () -> {
                            try {
                                String nextVault = store.call("remove", selected.id(), "vault", vault)
                                        .getString("service_vault");
                                commit(selected, nextVault);
                                edit.dismiss();
                            } catch (Exception failure) {
                                problem.setText(R.string.tr_save_failed);
                                problem.setVisibility(View.VISIBLE);
                            }
                        }));
            }
            edit.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
                try {
                    String modelValue = modelOptions == null
                            ? text(model)
                            : (String) modelOptions.findViewById(modelOptions.getCheckedRadioButtonId()).getTag();
                    JSONObject profile = fields(
                            "id", metered ? text(identifier) : "",
                            "key", text(key),
                            "region", metered ? text(region) : "",
                            "origin", text(address),
                            "model", modelValue,
                            "auto", metered && auto.isChecked(),
                            "limit", metered ? Integer.parseInt(text(limit)) : 0,
                            "priority", metered ? Integer.parseInt(text(priority)) : 0
                    );
                    if (generic) {
                        profile.put("text_field", text(textField))
                                .put("source_field", text(sourceField))
                                .put("target_field", text(targetField))
                                .put("result_path", text(resultPath))
                                .put("auth_header", text(authHeader));
                    }
                    String validated = store.call("save", selected.id(), "vault", vault, "profile", profile)
                            .getString("service_vault");
                    try {
                        commit(selected, validated);
                        edit.dismiss();
                    } catch (Exception failure) {
                        problem.setText(R.string.tr_save_failed);
                        problem.setVisibility(View.VISIBLE);
                    }
                } catch (Exception failure) {
                    problem.setText(R.string.tr_fields_invalid);
                    problem.setVisibility(View.VISIBLE);
                }
            });
        } catch (Exception e) {
            error();
        }
    }

    private String title(Backend backend) {
        if (backend == Backend.FREE) return str(R.string.tr_auto);
        if (backend == Backend.OFFLINE) return str(R.string.tr_offline);
        if (backend == Backend.HUNYUAN) return str(R.string.translation_hunyuan);
        if (backend == Backend.GENERIC) return str(R.string.tr_generic_api);
        if (backend == Backend.LINGDONG) return str(R.string.tr_lingdong);
        if (backend == Backend.SPEECH_MIRROR) return str(R.string.tr_speech_mirror);
        return backend.title;
    }

    private String str(int id) {
        return activity.getString(id);
    }

    private String text(EditText view) {
        return view.getText().toString().trim();
    }

    private void error() {
        Toast.makeText(activity, R.string.tr_error, Toast.LENGTH_LONG).show();
    }

    private LinearLayout column() {
        LinearLayout layout = new LinearLayout(activity);
        layout.setOrientation(LinearLayout.VERTICAL);
        return layout;
    }

    private ScrollView scroll(LinearLayout content) {
        ScrollView scroll = new ScrollView(activity);
        int pad = activity.dp(20);
        content.setPadding(pad, 0, pad, pad);
        scroll.addView(content);
        return scroll;
    }

    private TextView label(LinearLayout form, int id) {
        return label(form, str(id));
    }

    private TextView label(LinearLayout form, String value) {
        TextView view = new TextView(activity);
        view.setText(value);
        view.setPaddingRelative(activity.dp(14), activity.dp(6), activity.dp(14), activity.dp(8));
        view.setTextSize(13);
        view.setTextColor(MenuMaterial.secondaryInk(activity));
        view.setIncludeFontPadding(false);
        form.addView(view);
        return view;
    }

    private SettingRow button(LinearLayout parent, int title, Runnable action) {
        SettingRow row = button(parent, str(title), action);
        row.setTag(title);
        return row;
    }

    private SettingRow button(LinearLayout parent, String title, Runnable action) {
        SettingRow row = new SettingRow(title, action);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
        );
        lp.bottomMargin = activity.dp(6);
        parent.addView(row, lp);
        return row;
    }

    private final class SettingRow extends LinearLayout {
        private final TextView titleView;
        private final TextView detailView;
        private String valueText = "";
        private boolean disclosure;

        SettingRow(String title, Runnable action) {
            super(activity);
            setOrientation(HORIZONTAL);
            setGravity(android.view.Gravity.CENTER_VERTICAL);
            setFocusable(true);
            setFocusableInTouchMode(true);
            setClickable(true);
            if (android.os.Build.VERSION.SDK_INT >= 26) setDefaultFocusHighlightEnabled(false);
            setMinimumHeight(activity.rowHeight());
            setPaddingRelative(activity.dp(14), activity.dp(10), activity.dp(14), activity.dp(10));
            android.graphics.drawable.StateListDrawable bg = new android.graphics.drawable.StateListDrawable();
            bg.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.selection(this, true));
            bg.addState(new int[]{android.R.attr.state_pressed}, MenuMaterial.selection(this, true));
            bg.addState(new int[0], MenuMaterial.rowSurface(this, 12));
            setBackground(bg);

            titleView = new TextView(activity);
            titleView.setText(title);
            titleView.setTextSize(15.5f);
            titleView.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
            titleView.setTextColor(MenuMaterial.rowPrimaryColor(this));
            titleView.setIncludeFontPadding(false);
            titleView.setSingleLine(true);
            titleView.setMaxLines(1);
            titleView.setEllipsize(android.text.TextUtils.TruncateAt.END);
            titleView.setDuplicateParentStateEnabled(true);
            addView(titleView, new LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f));

            detailView = new TextView(activity);
            detailView.setTextSize(14f);
            detailView.setTextColor(MenuMaterial.rowSecondaryColor(this));
            detailView.setIncludeFontPadding(false);
            detailView.setSingleLine(true);
            detailView.setMaxLines(1);
            detailView.setMaxWidth(activity.dp(220));
            detailView.setEllipsize(android.text.TextUtils.TruncateAt.END);
            detailView.setGravity(android.view.Gravity.END | android.view.Gravity.CENTER_VERTICAL);
            detailView.setDuplicateParentStateEnabled(true);
            detailView.setVisibility(View.GONE);
            LayoutParams rightLp = new LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.WRAP_CONTENT);
            rightLp.setMarginStart(activity.dp(12));
            addView(detailView, rightLp);

            setOnClickListener(v -> action.run());
        }

        void setTitle(int resId) {
            titleView.setText(resId);
        }

        void setDisclosure(boolean show) {
            this.disclosure = show;
            updateDetail();
        }

        void setContent(String title, String value, boolean showDisclosure) {
            titleView.setText(title);
            this.valueText = value == null ? "" : value;
            this.disclosure = showDisclosure;
            updateDetail();
        }

        void setMultiline(CharSequence text) {
            titleView.setSingleLine(false);
            titleView.setMaxLines(4);
            titleView.setText(text);
            valueText = "";
            disclosure = false;
            updateDetail();
        }

        private void updateDetail() {
            String right = valueText;
            if (disclosure) {
                right = right.isEmpty() ? "\u203a" : right + "  \u203a";
            }
            detailView.setText(right);
            detailView.setVisibility(right.isEmpty() ? View.GONE : View.VISIBLE);
        }

        @Override public void setEnabled(boolean enabled) {
            super.setEnabled(enabled);
            setAlpha(enabled ? 1f : 0.45f);
        }
    }

    private EditText number(LinearLayout panel, int hint, int value) {
        EditText field = input(panel, str(hint), String.valueOf(value), true);
        field.setInputType(InputType.TYPE_CLASS_NUMBER);
        return field;
    }

    private EditText input(LinearLayout form, String hint, String value, boolean show) {
        EditText field = new EditText(activity);
        field.setSingleLine(true);
        field.setInputType(
                InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_VARIATION_URI
                        | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        );
        field.setHint(hint);
        field.setText(value);
        field.setSaveEnabled(false);
        MenuDialogs.styleInput(activity, field);
        if (show) {
            field.setId(View.generateViewId());
            TextView caption = label(form, hint);
            caption.setLabelFor(field.getId());
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT
            );
            lp.bottomMargin = activity.dp(8);
            form.addView(field, lp);
        }
        return field;
    }
}
