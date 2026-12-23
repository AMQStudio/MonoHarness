import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "./client";
import { contributionVisibilityKey, expandDottedPatch, flattenContributions } from "./types";
import { filterHiddenContributions } from "../store";

/** Exact live `GET /api/plugins/contributions` grouped shape (fixture plugin). */
const groupedFixture = {
  contributions: [
    {
      plugin_id: "e2eplug",
      plugin_name: "E2E Plug",
      sidebar_views: [{ id: "side-main", title: "Main", entry: "main.html" }],
      chat_panels: [{ id: "panel-preview", title: "Preview", entry: "preview.html" }],
      status_bar: [{ id: "status-pill", title: "Ready" }],
      settings_sections: [{ id: "cfg-main", title: "Config", entry: "settings.html" }],
      commands: [{ id: "hello", title: "Hello" }],
    },
    {
      plugin_id: "plugin-workspace",
      plugin_name: "Workspace",
      sidebar_views: [{ id: "ws-explorer", title: "Workspace Explorer", entry: "explorer.html" }],
      chat_panels: [{ id: "ws-preview", title: "Workspace Preview", entry: "preview.html" }],
      status_bar: [],
      settings_sections: [],
      commands: [{ id: "ws-search", title: "Workspace: Search files" }],
    },
  ],
};

describe("flattenContributions (grouped server contract)", () => {
  it("flattens every surface and stamps plugin_id/plugin_name per item", () => {
    const flat = flattenContributions(groupedFixture);
    expect(flat.sidebar_views).toEqual([
      { id: "side-main", plugin_id: "e2eplug", plugin_name: "E2E Plug", title: "Main", entry: "main.html", icon: undefined },
      { id: "ws-explorer", plugin_id: "plugin-workspace", plugin_name: "Workspace", title: "Workspace Explorer", entry: "explorer.html", icon: undefined },
    ]);
    expect(flat.chat_panels.map((c) => c.id)).toEqual(["panel-preview", "ws-preview"]);
    expect(flat.status_bar.map((c) => `${c.plugin_id}:${c.id}`)).toEqual(["e2eplug:status-pill"]);
    expect(flat.settings_sections).toHaveLength(1);
    expect(flat.commands.map((c) => c.id)).toEqual(["hello", "ws-search"]);
  });

  it("hidden filter removes only the named contribution", () => {
    const flat = flattenContributions(groupedFixture);
    const hidden = [
      contributionVisibilityKey("plugin-workspace", "sidebar_views", "ws-explorer"),
      contributionVisibilityKey("e2eplug", "commands", "hello"),
    ];
    const visible = filterHiddenContributions(flat, hidden);
    expect(visible.sidebar_views.map((c) => c.id)).toEqual(["side-main"]);
    expect(visible.commands.map((c) => c.id)).toEqual(["ws-search"]);
    expect(visible.chat_panels).toHaveLength(2);
  });
});

describe("expandDottedPatch (valve preset contract)", () => {
  it("expands flat dotted valve keys into the nested section the server accepts", () => {
    expect(
      expandDottedPatch({
        "valve.mode": "partial",
        "valve.pending_approval": false,
        "valve.quiet_hours": true,
      }),
    ).toEqual({ valve: { mode: "partial", pending_approval: false, quiet_hours: true } });
  });

  it("merges dotted keys with an already-nested section and keeps scalar keys", () => {
    expect(
      expandDottedPatch({
        valve: { quiet_hours_start: "22:00" },
        "valve.quiet_hours_end": "07:00",
        theme: "dark",
      }),
    ).toEqual({
      valve: { quiet_hours_start: "22:00", quiet_hours_end: "07:00" },
      theme: "dark",
    });
  });
});

describe("api.getPeople and api.resolveApproval contracts", () => {
  afterEach(() => {
    localStorage.clear();
    vi.restoreAllMocks();
  });

  it("normalizes /api/people { configured_persons, active_links } payload", async () => {
    localStorage.removeItem("mono_mock_api");
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({
          configured_persons: [
            {
              actor_id: "per_owner",
              name: "Owner",
              is_owner: true,
              accounts: [{ body_id: "telegram", account_id: "42" }],
            },
          ],
          active_links: [
            { body_id: "whatsapp", account_id: "99", from_actor: "per_owner", to_actor: "per_owner" },
          ],
          fallback_role: "guest",
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      ),
    );
    const people = await api.getPeople();
    expect(fetchSpy).toHaveBeenCalledWith("/api/people", expect.anything());
    expect(people).toHaveLength(1);
    expect(people[0]).toMatchObject({
      id: "per_owner",
      name: "Owner",
      linked: true,
      places: ["telegram:42", "whatsapp:99"],
    });
  });

  it("sends { approved, decision, status } from resolveApproval", async () => {
    localStorage.removeItem("mono_mock_api");
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify({ applied: true }), { status: 200 }),
    );
    await api.resolveApproval("act-1", "approve");
    const init = fetchSpy.mock.calls[0]?.[1] as RequestInit;
    expect(JSON.parse(String(init.body))).toEqual({
      approved: true,
      decision: "approve",
      status: "approved",
    });
  });

  it("does not list deleted assistants", async () => {
    localStorage.removeItem("mono_mock_api");
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify({ souls: [
        { soul_id: "soul", display_name: "Mono", is_default: true, state: "active" },
        { soul_id: "bot-2", display_name: "Travel", state: "tombstoned" },
      ] }), { status: 200 }),
    );
    expect((await api.listSouls()).map((x) => x.id)).toEqual(["soul"]);
  });
});
