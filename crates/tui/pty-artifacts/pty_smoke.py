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
                and "offline" in hover_text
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

    # --- greeting hero: empty chat shows it, first message removes it ---
    send("Escape")
    time.sleep(0.5)
    hero_text = capture()
    save("20-greeting-hero.txt", hero_text)
    hero_ok = "⣿" in hero_text
    print("greeting hero on empty chat:", hero_ok)
    concierge_ok = "Lanjutkan setup" in hero_text and "[1]" in hero_text
    print("concierge chips on hero:", concierge_ok)
    send_literal("3")
    time.sleep(0.6)
    prefill_text = capture()
    save("24-concierge-prefill.txt", prefill_text)
    starters = ["Bantu saya mulai hari ini", "Ada yang bisa saya layani?", "Mau mulai dari mana hari ini?", "Ada yang ingin kamu bereskan dulu?"]
    prefill_ok = any(s in prefill_text for s in starters)
    print("concierge chip 3 prefills starter:", prefill_ok)
    send_literal("hi hero check")
    send("Enter")
    time.sleep(1.2)
    after_text2 = capture()
    save("21-hero-gone.txt", after_text2)
    hero_gone_ok = "hi hero check" in after_text2 and "⣿" not in after_text2
    print("hero gone after first message:", hero_gone_ok)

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
        menu_ok = "Export Conversation" in menu_text and "Delete chat" in menu_text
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

    # --- boxed menu: Export (toast+path) then Fork (new row) ---
    boxed_ok = exported_ok = forked_ok = False
    send("Escape")
    time.sleep(0.4)
    text_now = capture()
    if "CHATS" not in text_now:
        send("C-Left")
        time.sleep(0.9)
        text_now = capture()
    chats_idx = find_line(text_now, "CHATS")
    third_row = -1
    for i in range(chats_idx + 1, len(text_now.splitlines())):
        if "Third" in text_now.splitlines()[i]:
            third_row = i
            break
    if third_row >= 0:
        click_sgr(2, 6, third_row + 1)
        time.sleep(0.7)
        boxed_text = capture()
        save("12-boxed-menu.txt", boxed_text)
        boxed_ok = (
            "╭" in boxed_text
            and "Export Conversation" in boxed_text
            and "Copy Conversation" in boxed_text
            and "Enter select" in boxed_text
            and "Third" in boxed_text
        )
        print("boxed menu:", boxed_ok)
        exp_idx = find_line(boxed_text, "Export Conversation")
        if exp_idx >= 0:
            click_sgr(0, 8, exp_idx + 1)
            time.sleep(1.0)
            exported_text = capture()
            save("13-exported.txt", exported_text)
            exported_ok = "Exported to" in exported_text and "exports" in exported_text
            print("export toast+path:", exported_ok)
        text_now = capture()
        chats_idx = find_line(text_now, "CHATS")
        third_row = -1
        for i in range(chats_idx + 1, len(text_now.splitlines())):
            if "Third" in text_now.splitlines()[i] and "fork" not in text_now.splitlines()[i]:
                third_row = i
                break
        if third_row >= 0:
            click_sgr(2, 6, third_row + 1)
            time.sleep(0.7)
            fork_idx = find_line(capture(), "Fork")
            if fork_idx >= 0:
                click_sgr(0, 8, fork_idx + 1)
                time.sleep(1.0)
                forked_text = capture()
                save("14-forked.txt", forked_text)
                forked_ok = "Third (fork)" in forked_text
                print("fork row appears:", forked_ok)

    # --- /reset in a second isolated session with a scripted provider ---
    reset_ok = reset_done_ok = False
    HOME2 = "/tmp/mono-pty-home2"
    shutil.rmtree(HOME2, ignore_errors=True)
    cfg_dir = os.path.join(HOME2, ".config", "monoharness")
    os.makedirs(cfg_dir, exist_ok=True)
    with open(os.path.join(cfg_dir, "monoharness.toml"), "w") as f:
        f.write('version = 1\n\n[model]\nprovider = "scripted"\nmodel = "scripted-smoke"\n')
    with open(os.path.join(cfg_dir, "tui.toml"), "w") as f:
        f.write('[conv]\nconcierge_level = "off"\n')
    tmux("kill-session", "-t", "mono-pty-smoke2")
    r = tmux("new-session", "-d", "-s", "mono-pty-smoke2", "-x", "120", "-y", "30",
             "-e", f"HOME={HOME2}", "-e", "NO_COLOR=", "-e", "TERM=xterm-256color",
             f"{BIN} tui")
    assert r.returncode == 0, r.stderr
    globals()["SESS"] = "mono-pty-smoke2"
    booted2 = wait_for("enter send", 25)
    print("second session booted:", booted2)
    level_off_text = capture()
    level_off_ok = "Aktifkan plugin" not in level_off_text and "⣿" in level_off_text
    print("concierge level off hides chips:", level_off_ok)
    # --- sidebar generation spinner (A11): pinned sidebar + live turn ---
    send("C-Left")
    time.sleep(0.8)
    send_literal("spinner smoke turn")
    send("Enter")
    spin_frames = []
    for _ in range(8):
        time.sleep(0.05)
        spin_frames.append(capture())
        if any(ch in "\n".join(line[:30] for line in spin_frames[-1].split("\n")[:14]) for ch in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"):
            break
    save("22-sidebar-spinner-a.txt", spin_frames[0])
    save("23-sidebar-spinner-b.txt", spin_frames[-1])
    spinner_ok = any(
        any(ch in "\n".join(line[:30] for line in t.split("\n")[:14]) for ch in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏")
        for t in spin_frames
    )
    print("sidebar spinner (informational; scripted turn is instant):", spinner_ok)
    spin_row_ok = any("Spinner Smoke Turn" in t for t in spin_frames)
    print("sidebar turn row:", spin_row_ok)
    time.sleep(1.5)
    # --- RBAC screen (A7+A8): You vs editing, grouped rail, filled matrix ---
    rbac_ok = rbac_narrow_ok = False
    send_literal("/settings")
    send("Enter")
    time.sleep(1.2)
    for _ in range(4):
        send("Right")
        time.sleep(0.35)
    time.sleep(0.8)
    rbac_text = capture()
    save("18-rbac-wide.txt", rbac_text)
    rbac_ok = (
        "editing role:" in rbac_text
        and "You:" in rbac_text
        and "Tier templates" in rbac_text
        and "All in" in rbac_text
        and "pick a domain, then Space toggles" in rbac_text
    )
    print("rbac wide:", rbac_ok)
    tmux("set-window-option", "-t", "mono-pty-smoke2", "window-size", "manual")
    tmux("resize-window", "-t", "mono-pty-smoke2", "-x", "80", "-y", "24")
    time.sleep(1.0)
    rbac80_text = capture()
    save("19-rbac-narrow.txt", rbac80_text)
    rbac_narrow_ok = "Tier templates" in rbac80_text and "All in" in rbac80_text
    print("rbac narrow stacked:", rbac_narrow_ok)
    tmux("resize-window", "-t", "mono-pty-smoke2", "-x", "120", "-y", "30")
    time.sleep(0.8)
    send("Escape")
    time.sleep(0.5)
    send("Escape")
    time.sleep(0.5)

    # --- RBAC screen (A7+A8): You vs editing, grouped rail, filled matrix ---
    send_literal("/reset")
    send("Enter")
    time.sleep(2.5)
    reset_text = capture()
    save("15-reset-modal.txt", reset_text)
    reset_ok = booted2 and "Reset memory" in reset_text and "Your Data" in reset_text and "events" in reset_text
    print("reset modal + counts:", reset_ok)
    send("Escape")
    time.sleep(0.6)
    cancel_text = capture()
    reset_ok = reset_ok and "Reset memory" not in cancel_text and "Memory erased" not in cancel_text
    print("reset Esc cancels, no wipe:", "Memory erased" not in cancel_text)
    send("Escape")
    time.sleep(0.3)
    send_literal("/reset")
    send("Enter")
    time.sleep(2.5)
    send("Up")
    send("Enter")
    time.sleep(0.8)
    confirm_text = capture()
    save("16-reset-confirm.txt", confirm_text)
    send_literal("RESET")
    time.sleep(0.4)
    send("Enter")
    time.sleep(3.0)
    done_text = capture()
    save("17-reset-done.txt", done_text)
    reset_done_ok = "Memory erased" in done_text
    print("reset All wipe completed:", reset_done_ok)
    tmux("kill-session", "-t", "mono-pty-smoke2")
    globals()["SESS"] = "mono-pty-smoke"

    send("C-q")
    time.sleep(1.0)
    tmux("kill-session", "-t", SESS)
    ok = booted and hover_ok and away_ok and pinned_ok and closed_ok and menu_ok and confirm_ok and deleted_ok and kb_switch_ok and kb_deleted_ok and boxed_ok and exported_ok and forked_ok and reset_ok and reset_done_ok and rbac_ok and rbac_narrow_ok and hero_ok and hero_gone_ok and spin_row_ok and concierge_ok and prefill_ok and level_off_ok
    print("SMOKE:", "PASS" if ok else "FAIL")
    return 0 if ok else 1

if __name__ == "__main__":
    sys.exit(main())
