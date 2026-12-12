#!/usr/bin/env python3
"""PTY smoke for migrate-tui-template via tmux capture-pane.

Boots `monoharness tui` at 120x30 in an isolated HOME, dismisses the setup
wizard, types a composer draft, then exercises: left-edge hover reveal/hide,
Ctrl+Left pinned toggle (with 20 ms frame polling during the animation), and
composer restoration. Captures land next to this script.
"""
import subprocess, time, os, sys, shutil

SESS = "mono-pty-smoke"
BIN = os.path.abspath("target/debug/monoharness")
HOME = "/tmp/mono-pty-home"
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)))

def tmux(*args):
    return subprocess.run(["tmux", *args], capture_output=True, text=True)

def capture():
    r = tmux("capture-pane", "-t", SESS, "-p")
    return r.stdout if r.returncode == 0 else ""

def send(*keys):
    tmux("send-keys", "-t", SESS, *keys)

def send_literal(text):
    tmux("send-keys", "-t", SESS, "-l", text)

def wait_for(needle, timeout=20.0):
    end = time.time() + timeout
    while time.time() < end:
        if needle in capture():
            return True
        time.sleep(0.25)
    return False

def save(name, text):
    with open(os.path.join(OUT, name), "w") as f:
        f.write(text)

def find_line(text, needle):
    for i, line in enumerate(text.splitlines()):
        if needle in line:
            return i
    return -1

def click_sgr(button, col1, row1):
    send_literal(f"\x1b[<{button};{col1};{row1}M")

def main_col(text):
    # Column of the sidebar separator on the CHATS header row == width - 1.
    for line in text.splitlines():
        if "CHATS" in line:
            return line.find("│")
    return -1

def main():
    tmux("kill-session", "-t", SESS)
    shutil.rmtree(HOME, ignore_errors=True)
    os.makedirs(HOME, exist_ok=True)
    r = tmux("new-session", "-d", "-s", SESS, "-x", "120", "-y", "30",
             "-e", f"HOME={HOME}", "-e", "NO_COLOR=", "-e", "TERM=xterm-256color",
             f"{BIN} tui")
    assert r.returncode == 0, r.stderr
    booted = wait_for("enter send", 25) or wait_for("skip setup", 5) or wait_for("Mono", 5)
    print("booted:", booted)
    # Dismiss setup wizard if present (Esc walks back to a skip/exit path).
    for _ in range(10):
        text = capture()
        if "enter send" in text and "skip setup" not in text and "finish setup" not in text:
            break
        send("Escape")
        time.sleep(0.4)
    time.sleep(0.8)
    save("00-boot.txt", capture())
    send_literal("pty draft")
    time.sleep(0.5)
    save("01-draft-closed.txt", capture())
    assert "(none installed)" not in capture(), "sidebar must start closed"

    # --- hover reveal at left edge (SGR mouse motion, buttonless = 35) ---
    send_literal("\x1b[<35;1;16M")
    time.sleep(0.6)
    hover_text = capture()
    save("02-hover-reveal.txt", hover_text)
    hover_ok = ("(none installed)" in hover_text
                and "(none installed)offline" not in hover_text
                and "Providers to connect" in hover_text
                and "pty draft" in hover_text)
    print("hover reveal:", hover_ok)
    send_literal("\x1b[<35;81;16M")
    time.sleep(0.6)
    away_text = capture()
    save("03-hover-away.txt", away_text)
    away_ok = "(none installed)" not in away_text and "pty draft" in away_text
    print("hover away hides, draft kept:", away_ok)

    # --- Ctrl+Left pinned toggle with frame polling ---
    send("C-Left")
    frames = []
    start = time.time()
    for _ in range(30):
        text = capture()
        frames.append((round((time.time() - start) * 1000), main_col(text),
                       "CHATS" in text, "pty draft" in text))
        time.sleep(0.02)
    time.sleep(0.4)
    pinned_text = capture()
    save("04-pinned-open.txt", pinned_text)
    with open(os.path.join(OUT, "animation-frames.txt"), "w") as f:
        f.write("ms_since_toggle main_col chats_visible draft_visible\n")
        for row in frames:
            f.write(f"{row[0]} {row[1]} {row[2]} {row[3]}\n")
    pinned_ok = "CHATS" in pinned_text and "pty draft" in pinned_text
    print("pinned open:", pinned_ok)
    print("frame main_col progression:", [r[1] for r in frames])

    send("C-Left")
    time.sleep(0.7)
    closed_text = capture()
    save("05-pinned-closed.txt", closed_text)
    closed_ok = "pty draft" in closed_text and "(none installed)" not in closed_text
    print("pinned closed, draft restored:", closed_ok)

    # --- context menu: right-click Second chat -> Delete -> confirm ---
    send("Escape")
    time.sleep(0.4)
    send_literal("/new")
    send("Enter")
    time.sleep(0.8)
    send_literal("/rename Second")
    send("Enter")
    time.sleep(0.8)
    send("C-Left")
    time.sleep(0.9)
    sidebar_text = capture()
    chats_idx = find_line(sidebar_text, "CHATS")
    row_idx = -1
    for i in range(chats_idx + 1, len(sidebar_text.splitlines())):
        if "Second" in sidebar_text.splitlines()[i]:
            row_idx = i
            break
    print("second chat row:", row_idx)
    menu_ok = confirm_ok = deleted_ok = False
    if row_idx >= 0:
        click_sgr(2, 6, row_idx + 1)
        time.sleep(0.7)
        menu_text = capture()
        save("06-context-menu.txt", menu_text)
        menu_ok = "Rename chat" in menu_text and "Delete chat" in menu_text
        print("context menu open:", menu_ok)
        del_idx = find_line(menu_text, "Delete chat")
        if del_idx >= 0:
            click_sgr(0, 8, del_idx + 1)
            time.sleep(0.7)
            confirm_text = capture()
            save("07-context-menu-confirm.txt", confirm_text)
            confirm_ok = 'Delete "Second"?' in confirm_text
            print("delete confirm shown:", confirm_ok)
            conf_idx = -1
            for i, line in enumerate(confirm_text.splitlines()):
                if "Delete" in line and "Delete chat" not in line and '"Second"' not in line:
                    conf_idx = i
                    break
            if conf_idx >= 0:
                click_sgr(0, 8, conf_idx + 1)
                time.sleep(1.0)
                deleted_text = capture()
                save("08-chat-deleted.txt", deleted_text)
                deleted_ok = "Second" not in deleted_text and "CHATS" in deleted_text
                print("chat deleted via menu:", deleted_ok)

    # --- keyboard: Shift+Down switch (wrap), Shift+Delete confirm flow ---
    kb_switch_ok = kb_deleted_ok = False
    if "CHATS" not in capture():
        send("C-Left")
        time.sleep(0.9)
    send_literal("/new")
    send("Enter")
    time.sleep(0.8)
    send_literal("/rename Third")
    send("Enter")
    time.sleep(0.8)
    send_literal("nav draft")
    time.sleep(0.4)
    send("S-Down")
    time.sleep(0.7)
    save("09-two-chats.txt", capture())
    send("S-Delete")
    time.sleep(0.7)
    kb_text = capture()
    save("10-shift-delete-confirm.txt", kb_text)
    kb_switch_ok = "Delete chat 'New Chat'?" in kb_text and "nav draft" in kb_text
    print("Shift+Down wrap + Shift+Delete prompt + draft kept:", kb_switch_ok)
    send_literal("n")
    time.sleep(0.6)
    send("S-Delete")
    time.sleep(0.7)
    send_literal("y")
    time.sleep(1.0)
    kb_deleted_text = capture()
    save("11-keyboard-deleted.txt", kb_deleted_text)
    chats_idx = find_line(kb_deleted_text, "CHATS")
    below = kb_deleted_text.splitlines()[chats_idx + 1:] if chats_idx >= 0 else []
    kb_deleted_ok = (
        chats_idx >= 0
        and not any("New Chat" in line for line in below[:6])
        and any("Third" in line for line in below[:6])
    )
    print("y deleted New Chat via Shift+Delete:", kb_deleted_ok)

    send("C-q")
    time.sleep(1.0)
    tmux("kill-session", "-t", SESS)
    ok = booted and hover_ok and away_ok and pinned_ok and closed_ok and menu_ok and confirm_ok and deleted_ok and kb_switch_ok and kb_deleted_ok
    print("SMOKE:", "PASS" if ok else "FAIL")
    return 0 if ok else 1

if __name__ == "__main__":
    sys.exit(main())
