package local.beck.iptv;

import static android.view.KeyEvent.*;

/** Only accept keys delivered to the app. Keep navigation, digits and system controls free. */
final class SnapshotShortcut {
    static boolean allowed(int key) {
        return allowed(key, getMaxKeyCode());
    }

    static boolean allowed(int key, int systemMax) {
        return key == KEYCODE_MEDIA_PLAY_PAUSE || key == KEYCODE_MEDIA_PLAY || key == KEYCODE_MEDIA_PAUSE
                || key == KEYCODE_MEDIA_NEXT || key == KEYCODE_MEDIA_PREVIOUS || key == KEYCODE_MEDIA_STOP
                || key == KEYCODE_MEDIA_FAST_FORWARD || key == KEYCODE_MEDIA_REWIND
                || key == KEYCODE_CAPTIONS || key == KEYCODE_BOOKMARK || key == KEYCODE_TV_AUDIO_DESCRIPTION
                || (key >= KEYCODE_PROG_RED && key <= KEYCODE_PROG_BLUE)
                || (key >= KEYCODE_F1 && key <= KEYCODE_F12)
                || (key >= KEYCODE_BUTTON_1 && key <= KEYCODE_BUTTON_16)
                || (key >= KEYCODE_BUTTON_X && key <= KEYCODE_BUTTON_Z)
                || (key >= KEYCODE_STEM_1 && key <= KEYCODE_STEM_3)
                || key > systemMax;
    }

    private int held;

    enum Action { PASS, CONSUME, TOGGLE }

    Action handle(int key, int action, int repeats, int binding) {
        if (key == KEYCODE_UNKNOWN) return Action.PASS;
        if (key == held) {
            if (action == ACTION_UP) {
                held = 0;
                return Action.CONSUME;
            }
            if (repeats > 0) return Action.CONSUME;
            held = 0;
        }
        if (binding != key || action != ACTION_DOWN || repeats != 0) return Action.PASS;
        held = key;
        return Action.TOGGLE;
    }
}
