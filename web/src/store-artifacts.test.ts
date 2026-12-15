import { beforeEach, describe, expect, it } from "vitest";
import { useStore } from "./store";
import type { Artifact } from "./api/types";

const artifact: Artifact = {
  id: "a1",
  title: "Notes",
  kind: "markdown",
  content: "# hi",
  current_version: 1,
};

beforeEach(() => {
  useStore.setState({
    artifactOpen: false,
    selectedArtifact: null,
    drawer: null,
    workspaceArtifactsEnabled: true,
    artifacts: [artifact],
  });
});

describe("single right surface (artifact pane vs drawer)", () => {
  it("opening the artifact library clears selection and drawer", () => {
    useStore.setState({ selectedArtifact: artifact, drawer: "delegations" });
    useStore.getState().setArtifactOpen(true);
    const s = useStore.getState();
    expect(s.artifactOpen).toBe(true);
    expect(s.selectedArtifact).toBeNull();
    expect(s.drawer).toBeNull();
  });

  it("opening a drawer closes the artifact pane; closing drawer leaves pane state", () => {
    useStore.setState({ artifactOpen: true, selectedArtifact: artifact });
    useStore.getState().setDrawer("approvals");
    expect(useStore.getState().drawer).toBe("approvals");
    expect(useStore.getState().artifactOpen).toBe(false);
    useStore.getState().setDrawer(null);
    expect(useStore.getState().artifactOpen).toBe(false);
    expect(useStore.getState().selectedArtifact).toEqual(artifact);
  });

  it("openArtifact clears the drawer", () => {
    useStore.setState({ drawer: "approvals" });
    useStore.getState().openArtifact(artifact);
    const s = useStore.getState();
    expect(s.drawer).toBeNull();
    expect(s.artifactOpen).toBe(true);
    expect(s.selectedArtifact).toEqual(artifact);
  });

  it("createArtifactFromCode dedupes identical kind+content", async () => {
    const result = await useStore.getState().createArtifactFromCode("# hi", "markdown", "Other title");
    expect(result?.id).toBe("a1");
    expect(useStore.getState().selectedArtifact?.id).toBe("a1");
    expect(useStore.getState().artifactOpen).toBe(true);
  });
});
