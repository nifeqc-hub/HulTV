package local.beck.iptv;

import android.app.Activity;
import android.app.Dialog;
import android.graphics.*;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.GradientDrawable;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.util.TypedValue;
import android.view.*;
import android.widget.*;
import java.nio.charset.StandardCharsets;
import org.json.JSONObject;

/**
 * Compact native Android TV modal for Subscription Import & Export:
 * shows both a scannable QR code and the full LAN URL, and lets the user
 * confirm a single uploaded M3U file directly on TV.
 */
final class SourceTransferDialog {
    interface OnConfirmImport {
        void accept(String name, String text);
    }

    private static SourceTransferDialog activeInstance;

    static void dismissActive() {
        SourceTransferDialog current = activeInstance;
        activeInstance = null;
        if (current != null && current.dialog != null && current.dialog.isShowing()) {
            try { current.dialog.dismiss(); } catch (Exception ignored) {}
        }
    }

    private final Activity activity;
    private final Core core;
    private final int nextSlot;
    private final int exportableCount;
    private final OnConfirmImport onConfirm;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private Dialog dialog;
    private Runnable pollTask;
    private boolean serverRunning;

    SourceTransferDialog(Activity activity, Core core, int nextSlot, int exportableCount, OnConfirmImport onConfirm) {
        this.activity = activity;
        this.core = core;
        this.nextSlot = nextSlot;
        this.exportableCount = exportableCount;
        this.onConfirm = onConfirm;
    }

    void show() {
        String url;
        try {
            String lang = InterfaceLanguage.primaryLocale(activity.getResources()).toLanguageTag();
            url = core.request("kind", "startUpload", "mode", "subscription", "language", lang).optString("upload_url", "");
            if (url.isEmpty()) throw new IllegalStateException();
            serverRunning = true;
        } catch (IllegalStateException e) {
            Toast.makeText(activity, R.string.update_failed, Toast.LENGTH_SHORT).show();
            return;
        }

        float d = activity.getResources().getDisplayMetrics().density;
        int dp24 = Math.round(24 * d);
        int dp20 = Math.round(20 * d);
        int dp16 = Math.round(16 * d);
        int dp12 = Math.round(12 * d);
        int dp8 = Math.round(8 * d);

        LinearLayout root = new LinearLayout(activity);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(dp24, dp24, dp24, dp24);
        root.setBackground(MenuMaterial.panel(root, 24));

        // Header row
        LinearLayout header = new LinearLayout(activity);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);

        TextView title = new TextView(activity);
        title.setText(R.string.subscription_transfer);
        title.setTextColor(MenuMaterial.primaryInk(activity));
        title.setTextSize(TypedValue.COMPLEX_UNIT_SP, 22);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        header.addView(title, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));

        TextView statusPill = new TextView(activity);
        statusPill.setText("●  " + activity.getString(R.string.waiting_for_phone));
        statusPill.setTextColor(0xFF38CC7A);
        statusPill.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        statusPill.setTypeface(Typeface.DEFAULT_BOLD);
        statusPill.setPadding(dp12, dp8 / 2, dp12, dp8 / 2);
        statusPill.setBackground(rounded(0x2838CC7A, 999 * d));
        header.addView(statusPill);
        root.addView(header);

        // Two-column body
        LinearLayout body = new LinearLayout(activity);
        body.setOrientation(LinearLayout.HORIZONTAL);
        body.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams bodyLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        bodyLp.topMargin = dp20;

        // Left: QR code card
        LinearLayout qrCol = new LinearLayout(activity);
        qrCol.setOrientation(LinearLayout.VERTICAL);
        qrCol.setGravity(Gravity.CENTER_HORIZONTAL);
        int qrBoxSize = Math.round(196 * d);
        FrameLayout qrCard = new FrameLayout(activity);
        qrCard.setBackground(rounded(0xFFFFFFFF, 18 * d));
        int qrPad = Math.round(14 * d);
        qrCard.setPadding(qrPad, qrPad, qrPad, qrPad);
        ImageView qrView = new ImageView(activity);
        Bitmap qrBitmap = QrCode.render(url, Math.round(168 * d));
        if (qrBitmap != null) {
            qrView.setImageBitmap(qrBitmap);
        }
        qrCard.addView(qrView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        qrCol.addView(qrCard, new LinearLayout.LayoutParams(qrBoxSize, qrBoxSize));

        TextView qrCaption = new TextView(activity);
        qrCaption.setText(R.string.scan_qr_to_open);
        qrCaption.setTextColor(MenuMaterial.primaryInk(activity));
        qrCaption.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        qrCaption.setTypeface(Typeface.DEFAULT_BOLD);
        LinearLayout.LayoutParams capLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        capLp.topMargin = dp8;
        qrCol.addView(qrCaption, capLp);
        body.addView(qrCol);

        // Right: LAN address + live confirmation area
        LinearLayout rightCol = new LinearLayout(activity);
        rightCol.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams rightLp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        rightLp.leftMargin = dp24;

        TextView addrLabel = new TextView(activity);
        addrLabel.setText(R.string.lan_address);
        addrLabel.setTextColor(MenuMaterial.primaryInk(activity));
        addrLabel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        addrLabel.setTypeface(Typeface.DEFAULT_BOLD);
        rightCol.addView(addrLabel);

        boolean light = MenuMaterial.isLight(activity);
        TextView addrBox = new TextView(activity);
        addrBox.setText(url);
        addrBox.setTextColor(MenuMaterial.primaryInk(activity));
        addrBox.setTypeface(Typeface.MONOSPACE);
        addrBox.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
        addrBox.setSingleLine(true);
        addrBox.setPadding(dp12, dp12, dp12, dp12);
        addrBox.setBackground(rounded(light ? 0xFFD9DFE8 : 0x1CFFFFFF, 12 * d));
        LinearLayout.LayoutParams addrLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        addrLp.topMargin = dp8;
        rightCol.addView(addrBox, addrLp);

        TextView hint = new TextView(activity);
        hint.setText(R.string.transfer_hint);
        hint.setTextColor(MenuMaterial.secondaryInk(activity));
        hint.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        LinearLayout.LayoutParams hintLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        hintLp.topMargin = dp8;
        rightCol.addView(hint, hintLp);

        // Dynamic bottom section (waiting summary vs received confirmation)
        FrameLayout stateContainer = new FrameLayout(activity);
        LinearLayout.LayoutParams stateLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        stateLp.topMargin = dp16;

        TextView waitingBox = new TextView(activity);
        waitingBox.setText(exportableCount > 0
                ? "●  " + activity.getString(R.string.subscription_transfer) + " (" + exportableCount + ")"
                : "●  " + activity.getString(R.string.waiting_for_phone));
        waitingBox.setTextColor(MenuMaterial.primaryInk(activity));
        waitingBox.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13);
        waitingBox.setPadding(dp16, dp12, dp16, dp12);
        waitingBox.setBackground(rounded(light ? 0xFFD9DFE8 : 0x14FFFFFF, 12 * d));
        stateContainer.addView(waitingBox);
        rightCol.addView(stateContainer, stateLp);

        body.addView(rightCol, rightLp);
        root.addView(body, bodyLp);

        dialog = new Dialog(activity);
        dialog.requestWindowFeature(Window.FEATURE_NO_TITLE);
        dialog.setContentView(root);
        dialog.setCancelable(true);
        dialog.setOnDismissListener(w -> {
            if (activeInstance == this) activeInstance = null;
            stopServer();
        });
        dismissActive();
        activeInstance = this;
        Window window = dialog.getWindow();
        if (window != null) {
            window.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
            int maxWidth = Math.min(Math.round(700 * d),
                    Math.round(activity.getResources().getDisplayMetrics().widthPixels * 0.88f));
            window.setLayout(maxWidth, ViewGroup.LayoutParams.WRAP_CONTENT);
        }
        dialog.show();

        pollTask = new Runnable() {
            @Override
            public void run() {
                if (!serverRunning || dialog == null || !dialog.isShowing()) return;
                try {
                    JSONObject reply = core.request("kind", "pollUpload");
                    if (!reply.isNull("upload")) {
                        String text = reply.optString("upload", "");
                        String uploadedName = reply.optString("upload_name", "").trim();
                        int count;
                        try {
                            count = core.request("kind", "inspectPlaylist", "text", text).optInt("entries", 0);
                        } catch (IllegalStateException invalid) {
                            Toast.makeText(activity, R.string.check_the_url_and_content, Toast.LENGTH_SHORT).show();
                            handler.postDelayed(this, 500);
                            return;
                        }
                        if (count > 0) {
                            showReceivedUI(stateContainer, statusPill, uploadedName, text, count, d, dp12, dp8);
                        }
                    }
                    handler.postDelayed(this, 500);
                } catch (IllegalStateException closed) {
                    stopServer();
                }
            }
        };
        handler.postDelayed(pollTask, 500);
    }

    private void showReceivedUI(FrameLayout container, TextView statusPill, String uploadedName,
                                String text, int count, float d, int dp12, int dp8) {
        statusPill.setText("●  " + activity.getResources().getQuantityString(R.plurals.channel_count_unit, count, count));
        container.removeAllViews();

        LinearLayout box = new LinearLayout(activity);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp12, dp12, dp12, dp12);
        box.setBackground(rounded(0x2238CC7A, 14 * d));

        boolean light = MenuMaterial.isLight(activity);
        EditText nameInput = new EditText(activity);
        nameInput.setHint(R.string.source_name);
        nameInput.setText(uploadedName.isEmpty() ? "M3U " + nextSlot : uploadedName);
        nameInput.setSingleLine(true);
        nameInput.setTextColor(MenuMaterial.primaryInk(activity));
        nameInput.setHintTextColor(MenuMaterial.secondaryInk(activity));
        android.graphics.drawable.StateListDrawable inputBg = new android.graphics.drawable.StateListDrawable();
        inputBg.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.inputField(nameInput, true));
        inputBg.addState(new int[0], MenuMaterial.inputField(nameInput, false));
        nameInput.setBackground(inputBg);
        nameInput.setPadding(dp12, dp8, dp12, dp8);
        nameInput.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        box.addView(nameInput);

        LinearLayout actions = new LinearLayout(activity);
        actions.setOrientation(LinearLayout.HORIZONTAL);
        LinearLayout.LayoutParams actLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        actLp.topMargin = dp12;

        Button ignoreBtn = new Button(activity);
        ignoreBtn.setText(R.string.ignore);
        ignoreBtn.setAllCaps(false);
        ignoreBtn.setStateListAnimator(null);
        ignoreBtn.setElevation(0);
        ignoreBtn.setTextColor(MenuMaterial.rowPrimaryColor(ignoreBtn));
        android.graphics.drawable.StateListDrawable ignoreBg = new android.graphics.drawable.StateListDrawable();
        ignoreBg.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.selection(ignoreBtn, true));
        ignoreBg.addState(new int[]{android.R.attr.state_pressed}, MenuMaterial.selection(ignoreBtn, true));
        ignoreBg.addState(new int[0], MenuMaterial.actionSurface(ignoreBtn, false));
        ignoreBtn.setBackground(ignoreBg);
        ignoreBtn.setOnClickListener(v -> {
            statusPill.setText("●  " + activity.getString(R.string.waiting_for_phone));
            container.removeAllViews();
            TextView waiting = new TextView(activity);
            waiting.setText("●  " + activity.getString(R.string.waiting_for_phone));
            waiting.setTextColor(MenuMaterial.primaryInk(activity));
            waiting.setPadding(dp12, dp12, dp12, dp12);
            waiting.setBackground(rounded(light ? 0xFFD9DFE8 : 0x14FFFFFF, 12 * d));
            container.addView(waiting);
        });
        LinearLayout.LayoutParams btnLp1 = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        btnLp1.rightMargin = dp8;
        actions.addView(ignoreBtn, btnLp1);

        Button confirmBtn = new Button(activity);
        confirmBtn.setText(R.string.confirm_import);
        confirmBtn.setAllCaps(false);
        confirmBtn.setStateListAnimator(null);
        confirmBtn.setElevation(0);
        confirmBtn.setTextColor(MenuMaterial.rowPrimaryColor(confirmBtn));
        android.graphics.drawable.StateListDrawable confirmBg = new android.graphics.drawable.StateListDrawable();
        confirmBg.addState(new int[]{android.R.attr.state_focused}, MenuMaterial.selection(confirmBtn, true));
        confirmBg.addState(new int[]{android.R.attr.state_pressed}, MenuMaterial.selection(confirmBtn, true));
        confirmBg.addState(new int[0], MenuMaterial.actionSurface(confirmBtn, true));
        confirmBtn.setBackground(confirmBg);
        confirmBtn.setOnClickListener(v -> {
            String label = nameInput.getText().toString().trim();
            if (label.isEmpty()) label = "M3U " + nextSlot;
            stopServer();
            if (dialog != null) dialog.dismiss();
            onConfirm.accept(label, text);
        });
        LinearLayout.LayoutParams btnLp2 = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        btnLp2.leftMargin = dp8;
        actions.addView(confirmBtn, btnLp2);

        box.addView(actions, actLp);
        container.addView(box);
        confirmBtn.requestFocus();
    }

    private void stopServer() {
        if (pollTask != null) {
            handler.removeCallbacks(pollTask);
            pollTask = null;
        }
        if (serverRunning) {
            serverRunning = false;
            try { core.request("kind", "stopUpload"); } catch (IllegalStateException ignored) {}
        }
    }

    private static GradientDrawable rounded(int fill, float radius) {
        GradientDrawable gd = new GradientDrawable();
        gd.setColor(fill);
        gd.setCornerRadius(radius);
        return gd;
    }

    /** Minimal ISO 18004 QR Code (Versions 1-6, Byte mode, ECC Level L, Mask 0). */
    static final class QrCode {
        private static final int[] DATA_CODEWORDS = {0, 19, 34, 55, 80, 108, 136};
        private static final int[] ECC_CODEWORDS = {0, 7, 10, 15, 20, 26, 18};
        private static final int[] BLOCKS = {0, 1, 1, 1, 1, 1, 2};
        private static final int[] ALIGN_POS = {0, 0, 18, 22, 26, 30, 34};

        static Bitmap render(String text, int sizePx) {
            byte[] data = text.getBytes(StandardCharsets.UTF_8);
            int ver = 0;
            for (int v = 1; v <= 6; v++) {
                if (data.length + 2 <= DATA_CODEWORDS[v]) { ver = v; break; }
            }
            if (ver == 0) return null;

            int dim = 17 + ver * 4;
            int totalData = DATA_CODEWORDS[ver];
            int eccPerBlock = ECC_CODEWORDS[ver];
            int numBlocks = BLOCKS[ver];
            int dataPerBlock = totalData / numBlocks;

            // Build bit stream: mode 0100 (Byte) + 8-bit length + bytes + terminator + pad
            byte[] buf = new byte[totalData];
            int bitPos = 0;
            bitPos = putBits(buf, bitPos, 0b0100, 4);
            bitPos = putBits(buf, bitPos, data.length, 8);
            for (byte b : data) bitPos = putBits(buf, bitPos, b & 0xFF, 8);
            int maxBits = totalData * 8;
            int term = Math.min(4, maxBits - bitPos);
            bitPos = putBits(buf, bitPos, 0, term);
            if ((bitPos & 7) != 0) bitPos = (bitPos + 7) & ~7;
            int padIdx = 0;
            while (bitPos < maxBits) {
                bitPos = putBits(buf, bitPos, (padIdx++ & 1) == 0 ? 0xEC : 0x11, 8);
            }

            // Reed-Solomon per block and interleave
            byte[][] dBlocks = new byte[numBlocks][dataPerBlock];
            byte[][] eBlocks = new byte[numBlocks][eccPerBlock];
            for (int b = 0; b < numBlocks; b++) {
                System.arraycopy(buf, b * dataPerBlock, dBlocks[b], 0, dataPerBlock);
                eBlocks[b] = rsCompute(dBlocks[b], eccPerBlock);
            }
            byte[] codewords = new byte[totalData + numBlocks * eccPerBlock];
            int idx = 0;
            for (int i = 0; i < dataPerBlock; i++)
                for (int b = 0; b < numBlocks; b++) codewords[idx++] = dBlocks[b][i];
            for (int i = 0; i < eccPerBlock; i++)
                for (int b = 0; b < numBlocks; b++) codewords[idx++] = eBlocks[b][i];

            boolean[][] modules = new boolean[dim][dim];
            boolean[][] isFunc = new boolean[dim][dim];

            // Finder patterns + separators
            placeFinder(modules, isFunc, 0, 0, dim);
            placeFinder(modules, isFunc, dim - 7, 0, dim);
            placeFinder(modules, isFunc, 0, dim - 7, dim);
            // Timing patterns
            for (int i = 8; i < dim - 8; i++) {
                setFunc(modules, isFunc, i, 6, (i & 1) == 0);
                setFunc(modules, isFunc, 6, i, (i & 1) == 0);
            }
            // Alignment pattern for v2..6
            if (ver >= 2) {
                int c = ALIGN_POS[ver];
                for (int dy = -2; dy <= 2; dy++) {
                    for (int dx = -2; dx <= 2; dx++) {
                        int m = Math.max(Math.abs(dx), Math.abs(dy));
                        setFunc(modules, isFunc, c + dx, c + dy, m != 1);
                    }
                }
            }
            // Reserve format info & dark module
            for (int i = 0; i <= 8; i++) {
                if (i != 6) {
                    isFunc[8][i] = true;
                    isFunc[i][8] = true;
                }
            }
            for (int i = dim - 8; i < dim; i++) {
                isFunc[8][i] = true;
                isFunc[i][8] = true;
            }
            setFunc(modules, isFunc, 8, dim - 8, true);

            // Place data bits with Mask 0: (row + col) % 2 == 0
            int bitIdx = 0;
            int totalBits = codewords.length * 8;
            boolean upward = true;
            for (int col = dim - 1; col >= 1; col -= 2) {
                if (col == 6) col = 5;
                for (int i = 0; i < dim; i++) {
                    int row = upward ? (dim - 1 - i) : i;
                    for (int dx = 0; dx < 2; dx++) {
                        int x = col - dx;
                        if (!isFunc[row][x]) {
                            boolean bit = bitIdx < totalBits && (((codewords[bitIdx >>> 3] >>> (7 - (bitIdx & 7))) & 1) != 0);
                            bitIdx++;
                            modules[row][x] = bit ^ (((row + x) & 1) == 0);
                        }
                    }
                }
                upward = !upward;
            }

            // Write format bits for ECC-L (01) + Mask 0 (000) => 0x77C4 (15 bits, MSB first)
            int fmt = 0x77C4;
            int[] fRow1 = {0, 1, 2, 3, 4, 5, 7, 8, 8, 8, 8, 8, 8, 8, 8};
            int[] fCol1 = {8, 8, 8, 8, 8, 8, 8, 8, 7, 5, 4, 3, 2, 1, 0};
            for (int i = 0; i < 15; i++) {
                boolean bit = ((fmt >>> i) & 1) != 0;
                modules[fRow1[i]][fCol1[i]] = bit;
                if (i < 8) modules[8][dim - 1 - i] = bit;
                else modules[dim - 15 + i][8] = bit;
            }

            // Render crisp bitmap with 4-module quiet zone
            int quiet = 4;
            int full = dim + quiet * 2;
            int scale = Math.max(1, sizePx / full);
            int bmpSize = full * scale;
            int[] pixels = new int[bmpSize * bmpSize];
            for (int y = 0; y < bmpSize; y++) {
                int my = y / scale - quiet;
                for (int x = 0; x < bmpSize; x++) {
                    int mx = x / scale - quiet;
                    boolean dark = mx >= 0 && mx < dim && my >= 0 && my < dim && modules[my][mx];
                    pixels[y * bmpSize + x] = dark ? 0xFF000000 : 0xFFFFFFFF;
                }
            }
            Bitmap bmp = Bitmap.createBitmap(bmpSize, bmpSize, Bitmap.Config.ARGB_8888);
            bmp.setPixels(pixels, 0, bmpSize, 0, 0, bmpSize, bmpSize);
            return bmp;
        }

        private static void setFunc(boolean[][] mod, boolean[][] fn, int x, int y, boolean dark) {
            mod[y][x] = dark;
            fn[y][x] = true;
        }

        private static void placeFinder(boolean[][] mod, boolean[][] fn, int ox, int oy, int dim) {
            for (int dy = -1; dy <= 7; dy++) {
                for (int dx = -1; dx <= 7; dx++) {
                    int x = ox + dx, y = oy + dy;
                    if (x < 0 || x >= dim || y < 0 || y >= dim) continue;
                    boolean dark = dx >= 0 && dx <= 6 && dy >= 0 && dy <= 6 &&
                            (dx == 0 || dx == 6 || dy == 0 || dy == 6 || (dx >= 2 && dx <= 4 && dy >= 2 && dy <= 4));
                    setFunc(mod, fn, x, y, dark);
                }
            }
        }

        private static int putBits(byte[] out, int pos, int val, int len) {
            for (int i = len - 1; i >= 0; i--) {
                if (((val >>> i) & 1) != 0) out[pos >>> 3] |= (byte) (1 << (7 - (pos & 7)));
                pos++;
            }
            return pos;
        }

        private static byte[] rsCompute(byte[] data, int eccLen) {
            int[] gen = new int[eccLen];
            gen[eccLen - 1] = 1;
            int root = 1;
            for (int i = 0; i < eccLen; i++) {
                for (int j = 0; j < eccLen; j++) {
                    gen[j] = gfMul(gen[j], root);
                    if (j + 1 < eccLen) gen[j] ^= gen[j + 1];
                }
                root = gfMul(root, 2);
            }
            int[] rem = new int[eccLen];
            for (byte b : data) {
                int factor = (b & 0xFF) ^ rem[0];
                System.arraycopy(rem, 1, rem, 0, eccLen - 1);
                rem[eccLen - 1] = 0;
                for (int j = 0; j < eccLen; j++) rem[j] ^= gfMul(gen[j], factor);
            }
            byte[] out = new byte[eccLen];
            for (int i = 0; i < eccLen; i++) out[i] = (byte) rem[i];
            return out;
        }

        private static int gfMul(int x, int y) {
            int z = 0;
            for (int i = 7; i >= 0; i--) {
                z = (z << 1) ^ ((z >>> 7) * 0x11D);
                z ^= ((y >>> i) & 1) * x;
            }
            return z;
        }
    }
}
