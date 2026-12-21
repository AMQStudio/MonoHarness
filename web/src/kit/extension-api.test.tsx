import { describe, expect, it, vi } from "vitest";
import { screen } from "@testing-library/react";
import { PluginMessagePartCard, openPluginPanelById } from "./PluginWebviewHost";
import { renderWithStore } from "../test-utils/render";
import { useStore } from "../store";
import { setMonoApiBasePrefix } from "../api/http";

describe("Extension API web shell wiring", () => {
  it("renders a sandboxed PluginWebviewHost when message_parts matches", () => {
    renderWithStore(
      <PluginMessagePartCard
        partType="plugin:demo/card"
        pluginId="demo"
        partKind="card"
        data={{ title: "Summary" }}
      />,
      {
        contributions: {
          sidebar_views: [],
          right_panels: [],
          chat_panels: [],
          message_parts: [
            { id: "card", plugin_id: "demo", title: "Card", entry: "card.html" },
          ],
          composer_actions: [],
          status_bar: [],
          settings_sections: [],
          commands: [],
        },
      },
    );
    expect(screen.getByTestId("plugin-part-webview")).toHaveAttribute("data-part-type", "plugin:demo/card");
    const frame = screen.getByTestId("plugin-webview-frame");
    expect(frame).toHaveAttribute("sandbox", "allow-scripts");
    expect(frame).toHaveAttribute("referrerpolicy", "no-referrer");
  });

  it("renders a host fallback card with title, mime, and blob link when no renderer exists", () => {
    renderWithStore(
      <PluginMessagePartCard
        partType="plugin:demo/missing"
        pluginId="demo"
        partKind="missing"
        data={{ title: "Report.pdf", mime: "application/pdf", blob_handle: "ws/alice/report.pdf" }}
      />,
      {
        contributions: {
          sidebar_views: [],
          right_panels: [],
          chat_panels: [],
          message_parts: [],
          composer_actions: [],
          status_bar: [],
          settings_sections: [],
          commands: [],
        },
      },
    );
    expect(screen.getByTestId("plugin-part-fallback")).toBeInTheDocument();
    expect(screen.getByText("Report.pdf")).toBeInTheDocument();
    expect(screen.getByText("application/pdf")).toBeInTheDocument();
    expect(screen.getByTestId("plugin-part-fallback-link")).toHaveAttribute(
      "href",
      "/api/plugins/demo/blob/ws%2Falice%2Freport.pdf",
    );
  });

  it("prefixes plugin iframe and blob URLs with the hosted API base path", () => {
    const contributions = {
      sidebar_views: [],
      right_panels: [],
      chat_panels: [],
      message_parts: [{ id: "card", plugin_id: "demo", title: "Card", entry: "card.html" }],
      composer_actions: [],
      status_bar: [],
      settings_sections: [],
      commands: [],
    };
    setMonoApiBasePrefix("/api/harness");
    try {
      const { unmount } = renderWithStore(
        <PluginMessagePartCard partType="plugin:demo/card" pluginId="demo" partKind="card" data={{}} />,
        { contributions },
      );
      expect(screen.getByTestId("plugin-webview-frame").getAttribute("src")).toMatch(
        /^\/api\/harness\/api\/plugins\/demo\/ui\/card\.html/,
      );
      unmount();
      renderWithStore(
        <PluginMessagePartCard
          partType="plugin:demo/missing"
          pluginId="demo"
          partKind="missing"
          data={{ title: "a.pdf", blob_handle: "ws/a.pdf" }}
        />,
        { contributions: { ...contributions, message_parts: [] } },
      );
      expect(screen.getByTestId("plugin-part-fallback-link")).toHaveAttribute(
        "href",
        "/api/harness/api/plugins/demo/blob/ws%2Fa.pdf",
      );
    } finally {
      setMonoApiBasePrefix("");
    }
  });

  it("openPluginPanelById resolves declared panels and sets activePluginPanel", () => {
    const panel = { id: "files", plugin_id: "demo", title: "Files", entry: "files.html" };
    useStore.setState({
      activePluginPanel: null,
      contributions: {
        sidebar_views: [],
        right_panels: [],
        chat_panels: [panel],
        message_parts: [],
        composer_actions: [],
        status_bar: [],
        settings_sections: [],
        commands: [],
      },
    });
    openPluginPanelById("files");
    expect(useStore.getState().activePluginPanel).toEqual(panel);
    vi.restoreAllMocks();
  });
});
