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

    send("C-q")
    time.sleep(1.0)
    tmux("kill-session", "-t", SESS)
    ok = booted and hover_ok and away_ok and pinned_ok and closed_ok
    print("SMOKE:", "PASS" if ok else "FAIL")
    return 0 if ok else 1

if __name__ == "__main__":
    sys.exit(main())
