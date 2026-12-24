# Change: Files, code, background work and proactive messages in one conversation

## Why

- A coding turn ends with file names only. There is no diff, no output view and no way to review a change before trusting it.
- Scheduled work is hidden behind a bell in the header, called "scheduled promises".
- Proactive messages look like replies to something the user never asked.
- Browser notification permission is only found by opening Settings.

## What Changes

- **Typed results**: a tool result may carry `display` items of type `diff`, `terminal` or `file`. The shell renders the type; it does not know the plugin. Without `display`, the raw result shows as today.
- **Changed files card** at the end of a turn, from `diff` items: count, added and removed lines, one row per file.
- **Changes tab** in the side panel: unified diff, line numbers, next and previous change, copy and download. Plugin `chat_panels` are tabs beside it.
- **Working folder**: "Work in a folder" in the add menu; the folder is a removable chip in the composer and is named in every approval ("In ~/projects/shop"). It uses one small generic addition that any plugin can use.
- **Terminal view** in the opened step: command, output, exit state; long output is windowed and opens in the panel.
- **Background work** stays in its conversation. The row shows "working", the status line names the job, and Stop works after leaving and returning.
- **Scheduled** is one page, shown once something is scheduled: what, when next, which conversation, pause, change, remove.
- **Proactive messages** arrive in the conversation that asked for them, with a line naming the schedule and a Change button.
- **Notifications** are offered once, in the conversation, when work first moves to the background.

**BREAKING**: the `changed_files` derivation from tool arguments is replaced by `display` items.

## Impact

- New: `Changes.tsx`, `TerminalOutput.tsx`, `Scheduled.tsx`. Deleted: `SchedulesMenu.tsx` (222), the header bell, `TurnChangesCard` path guessing.
- Official plugins that write files or run commands add `display` in their repositories.
- Expected size: about −450 +850 lines in `web/src`, +120 in Rust.
- Needs the side panel from `ui-foundation` and the step list from `ui-turn`.
