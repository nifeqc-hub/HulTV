package local.beck.iptv;

import static android.view.KeyEvent.*;
import static local.beck.iptv.SnapshotShortcut.Action.*;

public final class SnapshotShortcutTest {
    private static void check(boolean condition) {
        if (!condition) throw new AssertionError();
    }

    public static void main(String[] args) {
        for (int key : new int[]{KEYCODE_DPAD_CENTER, KEYCODE_DPAD_UP, KEYCODE_BACK, KEYCODE_0,
                KEYCODE_HOME, KEYCODE_ENTER, KEYCODE_UNKNOWN, KEYCODE_VOLUME_UP, KEYCODE_CHANNEL_UP,
                KEYCODE_GUIDE, KEYCODE_MENU, KEYCODE_INFO, KEYCODE_POWER})
            check(!SnapshotShortcut.allowed(key, 350));
        for (int key : new int[]{KEYCODE_MEDIA_PLAY_PAUSE, KEYCODE_MEDIA_PLAY, KEYCODE_PROG_GREEN,
                KEYCODE_F2, KEYCODE_BUTTON_2, 701})
            check(SnapshotShortcut.allowed(key, 350));
        SnapshotShortcut shortcut = new SnapshotShortcut();
        int key = KEYCODE_MEDIA_PLAY_PAUSE;
        check(shortcut.handle(key, ACTION_DOWN, 0, 0) == PASS);
        check(shortcut.handle(key, ACTION_UP, 0, 0) == PASS);
        check(shortcut.handle(KEYCODE_BACK, ACTION_DOWN, 0, key) == PASS);
        check(shortcut.handle(key, ACTION_DOWN, 0, key) == TOGGLE);
        check(shortcut.handle(key, ACTION_DOWN, 1, key) == CONSUME);
        check(shortcut.handle(key, ACTION_DOWN, 2, 0) == CONSUME);
        check(shortcut.handle(key, ACTION_UP, 0, 0) == CONSUME);
        check(shortcut.handle(key, ACTION_DOWN, 0, key) == TOGGLE);
        check(shortcut.handle(key, ACTION_UP, 0, key) == CONSUME);
        check(shortcut.handle(KEYCODE_UNKNOWN, ACTION_DOWN, 0, 0) == PASS);
    }
}
