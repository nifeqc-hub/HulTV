"""After android_language_choice.py, an empty backup slot and Region focused."""
from android_remote import keys, expect, screen, DOWN, UP, OK, BACK


def preview(first):
    keys(UP, UP, UP, OK)
    expect("Create Backup")
    if first:
        keys(OK)
        expect("Preview Restore")
    else:
        keys(DOWN)
    keys(OK)
    title = screen()[0][0]
    assert title.startswith("Restore Preview"), title
    keys(BACK)
    expect("Preview Restore")
    keys(BACK)
    keys(DOWN, DOWN, DOWN, OK)
    return title


expect("地区  ·  跟随系统")
keys(UP, OK)
keys(DOWN, DOWN, DOWN, OK)
keys(BACK)
keys(DOWN, OK)
keys(*[DOWN] * 7, OK)
expect("United States  ✓")
keys(BACK)
us = preview(True)
keys(DOWN, OK)
expect("United Kingdom  ✓")
keys(BACK)
gb = preview(False)
assert us != gb, (us, gb)
keys(*[UP] * 8, OK)
keys(BACK)
keys(UP, OK)
keys(UP, UP, UP, OK)
expect("跟随系统  ✓")
print("PASS identical backup, different formats", us, gb)
